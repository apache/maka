/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use super::*;
use maka_agent_facts::{
    durable::{ExternalTaskId, RunId},
    input::MessageInput,
};
use std::{
    path::Path,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::AsyncWrite;

pub(super) const DEFAULT_INLINE_HISTORY_MAX_BYTES: usize = 64 * 1024;
const READ_TOOL_NAME: &str = "Read";
const INLINE_TRUNCATION_NOTICE: &str = "[Earlier conversation context was truncated to fit the inline budget; use SessionRead or Recall when available if you need older messages.]";

/// The Agent owner supplies canonical history and the actual queue consumer.
/// A runtime ID, transcript or restored Request cannot recreate this capability.
pub(crate) trait Inputs: Send + Sync {
    fn artifacts(
        &self,
    ) -> (
        maka_agent_state::artifacts::ArtifactStore,
        maka_agent_state::artifacts::SessionScope,
    );
    fn write_history<'a>(
        &'a self,
        task: ExternalTaskId,
        last_delivered: Option<RunId>,
        writer: &'a mut (dyn tokio::io::AsyncWrite + Unpin + Send),
    ) -> BoxFuture<'a, Result<(), Error>>;
    /// Observation only: dropping this future must not consume a queue entry.
    fn steering_ready(&self, task: ExternalTaskId) -> BoxFuture<'_, Result<(), Error>>;
    /// Atomically consume the ordered original queue prefix, close superseded
    /// interactions and return attributed input. Called outside select!.
    fn take_steering(
        &self,
        task: ExternalTaskId,
    ) -> BoxFuture<'_, Result<Option<MessageInput>, Error>>;
}

/// How unsynchronized canonical conversation history is delivered to an external executor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HistoryDelivery {
    /// Materialize `canonical-history.md` in the turn's private input directory and instruct
    /// the model to read it. Used when the session authorizes the `Read` tool.
    File,
    /// Inline the most recent incremental history directly into the prompt without writing
    /// `canonical-history.md`. Used when the session does not authorize `Read` (for example,
    /// Bot sessions narrowed to coordination tools).
    Inline { max_bytes: usize },
}

impl HistoryDelivery {
    pub fn for_tools(tools: &tools::Tools) -> Self {
        Self::for_read_capability(tools.has_tool(READ_TOOL_NAME))
    }

    pub fn for_read_capability(has_read: bool) -> Self {
        if has_read {
            Self::File
        } else {
            Self::Inline {
                max_bytes: DEFAULT_INLINE_HISTORY_MAX_BYTES,
            }
        }
    }

    #[cfg(test)]
    pub fn for_catalog(catalog: Option<&maka_tools::ToolCatalog>) -> Self {
        Self::for_read_capability(catalog.is_some_and(|catalog| catalog.contains(READ_TOOL_NAME)))
    }

    pub async fn apply(
        self,
        inputs: &dyn Inputs,
        task: ExternalTaskId,
        last_delivered: Option<RunId>,
        material_root: &Path,
        message: &mut String,
    ) -> Result<(), Error> {
        match self {
            Self::File => {
                let history_path = material_root.join(maka_agent_authority::executor::HISTORY_FILE);
                let mut options = tokio::fs::OpenOptions::new();
                options.create_new(true).write(true);
                #[cfg(unix)]
                options.mode(0o600);
                let mut history = options.open(&history_path).await.map_err(|e| {
                    Error::Provider(format!("Canonical history file creation failed: {e}"))
                })?;
                inputs
                    .write_history(task, last_delivered, &mut history)
                    .await?;
                tokio::io::AsyncWriteExt::flush(&mut history)
                    .await
                    .map_err(|e| {
                        Error::Provider(format!("Canonical history file flush failed: {e}"))
                    })?;
                if history
                    .metadata()
                    .await
                    .map_err(|error| Error::Provider(error.to_string()))?
                    .len()
                    != 0
                {
                    let history_path = history_path.to_str().ok_or_else(|| {
                        Error::Invalid("Private canonical history path must be UTF-8".into())
                    })?;
                    *message = format!(
                        "Read the prior conversation context from this file before answering: {}\n\n--- Current user message ---\n{}",
                        serde_json::to_string(history_path).expect("history path is JSON"),
                        message
                    );
                }
            }
            Self::Inline { max_bytes } => {
                let mut buffer = TailBuffer::new(max_bytes);
                inputs
                    .write_history(task, last_delivered, &mut buffer)
                    .await?;
                tokio::io::AsyncWriteExt::flush(&mut buffer)
                    .await
                    .map_err(|e| {
                        Error::Provider(format!("Inline canonical history flush failed: {e}"))
                    })?;
                if let Some(inlined) = format_inline_history(buffer.finish(), message) {
                    *message = inlined;
                }
            }
        }
        Ok(())
    }
}

/// Bounded streaming writer that retains at most the trailing `max_bytes + 1` bytes
/// so peak memory stays `O(max_bytes)` regardless of total history size.
struct TailBuffer {
    max_bytes: usize,
    keep_bytes: usize,
    buf: Vec<u8>,
    total_written: u64,
    #[cfg(test)]
    peak_len: usize,
}

impl TailBuffer {
    fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            keep_bytes: max_bytes.saturating_add(1),
            buf: Vec::new(),
            total_written: 0,
            #[cfg(test)]
            peak_len: 0,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        if chunk.is_empty() {
            return;
        }
        self.total_written = self.total_written.saturating_add(chunk.len() as u64);
        if self.max_bytes == 0 {
            return;
        }
        if chunk.len() >= self.keep_bytes {
            self.buf.clear();
            self.buf
                .extend_from_slice(&chunk[chunk.len() - self.keep_bytes..]);
        } else {
            let next_len = self.buf.len().saturating_add(chunk.len());
            if next_len > self.keep_bytes.saturating_mul(2) {
                let overflow = next_len - self.keep_bytes;
                self.buf.drain(..overflow);
            }
            self.buf.extend_from_slice(chunk);
        }
        #[cfg(test)]
        {
            self.peak_len = self.peak_len.max(self.buf.len());
        }
    }

    fn finish(self) -> Option<(String, bool)> {
        if self.total_written == 0 {
            return None;
        }
        let truncated = self.total_written > self.max_bytes as u64;
        if !truncated {
            let text = String::from_utf8(self.buf)
                .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
            return Some((text, false));
        }
        if self.max_bytes == 0 {
            return Some((String::new(), true));
        }
        let window_start = self.buf.len().saturating_sub(self.keep_bytes);
        let window = &self.buf[window_start..];
        debug_assert_eq!(window.len(), self.keep_bytes);
        let prev_byte = window[0];
        let tail = &window[1..];
        let retained = slice_tail_on_utf8_and_line_boundary(prev_byte, tail);
        Some((retained, true))
    }
}

impl AsyncWrite for TailBuffer {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        self.push(buf);
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

fn is_utf8_continuation(byte: u8) -> bool {
    (byte & 0b1100_0000) == 0b1000_0000
}

fn slice_tail_on_utf8_and_line_boundary(prev_byte: u8, tail: &[u8]) -> String {
    let mut start = 0;
    while start < tail.len() && is_utf8_continuation(tail[start]) {
        start += 1;
    }
    let utf8_tail = String::from_utf8_lossy(&tail[start..]);
    let starts_on_line_boundary = start == 0 && prev_byte == b'\n';
    if !starts_on_line_boundary && let Some(newline) = utf8_tail.find('\n') {
        let after_newline = &utf8_tail[newline + 1..];
        if !after_newline.trim_matches(['\r', '\n']).is_empty() {
            return after_newline.to_owned();
        }
    }
    utf8_tail.into_owned()
}

fn format_inline_history(finished: Option<(String, bool)>, message: &str) -> Option<String> {
    let (raw_history, truncated) = finished?;
    let body = raw_history.trim_matches(['\r', '\n']);
    if !truncated && body.is_empty() {
        return None;
    }
    let mut rendered = String::from("--- Prior conversation context ---\n");
    if truncated {
        rendered.push_str(INLINE_TRUNCATION_NOTICE);
        if !body.is_empty() {
            rendered.push('\n');
            rendered.push_str(body);
        }
    } else {
        rendered.push_str(body);
    }
    rendered.push_str("\n\n--- Current user message ---\n");
    rendered.push_str(message);
    Some(rendered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::tools::{ToolDefinition, ToolHandler, ToolNesting, ToolSemantics};
    use maka_tools::{ToolCatalog, ToolRegistration};
    use serde_json::json;
    use tokio::io::AsyncWriteExt;

    struct StubInputs {
        chunks: Vec<Vec<u8>>,
    }

    impl StubInputs {
        fn from_text(text: &str) -> Self {
            Self {
                chunks: if text.is_empty() {
                    Vec::new()
                } else {
                    vec![text.as_bytes().to_vec()]
                },
            }
        }

        fn from_chunks(chunks: Vec<Vec<u8>>) -> Self {
            Self { chunks }
        }
    }

    impl Inputs for StubInputs {
        fn artifacts(
            &self,
        ) -> (
            maka_agent_state::artifacts::ArtifactStore,
            maka_agent_state::artifacts::SessionScope,
        ) {
            unreachable!("artifacts not used in history delivery tests")
        }

        fn write_history<'a>(
            &'a self,
            _task: ExternalTaskId,
            _last_delivered: Option<RunId>,
            writer: &'a mut (dyn tokio::io::AsyncWrite + Unpin + Send),
        ) -> BoxFuture<'a, Result<(), Error>> {
            Box::pin(async move {
                for chunk in &self.chunks {
                    writer
                        .write_all(chunk)
                        .await
                        .map_err(|error| Error::Provider(error.to_string()))?;
                }
                Ok(())
            })
        }

        fn steering_ready(&self, _task: ExternalTaskId) -> BoxFuture<'_, Result<(), Error>> {
            unreachable!("steering_ready not used in history delivery tests")
        }

        fn take_steering(
            &self,
            _task: ExternalTaskId,
        ) -> BoxFuture<'_, Result<Option<MessageInput>, Error>> {
            unreachable!("take_steering not used in history delivery tests")
        }
    }

    fn catalog_with(names: &[&str]) -> ToolCatalog {
        let registrations = names.iter().map(|name| ToolRegistration {
            definition: ToolDefinition {
                provider: None,
                name: (*name).into(),
                description: format!("{name} tool"),
                input_schema: json!({"type": "object"}),
                output_schema: None,
                freeform: None,
            },
            nesting: ToolNesting::Nestable,
            semantics: ToolSemantics::Parallel,
            handler: ToolHandler::Declaration((*name).into()),
        });
        ToolCatalog::new(registrations).expect("test tool catalog")
    }

    #[tokio::test]
    async fn file_delivery_preserves_disk_file_and_path_prompt() {
        let dir = tempfile::tempdir().expect("tempdir");
        let inputs = StubInputs::from_text("\n[user]\nBody: prior question\n");
        let mut message = "current question".to_owned();

        HistoryDelivery::File
            .apply(
                &inputs,
                ExternalTaskId::new(),
                None,
                dir.path(),
                &mut message,
            )
            .await
            .expect("file delivery");

        let history_path = dir
            .path()
            .join(maka_agent_authority::executor::HISTORY_FILE);
        assert!(
            history_path.exists(),
            "canonical-history.md must be created"
        );
        let written = tokio::fs::read_to_string(&history_path)
            .await
            .expect("read history file");
        assert_eq!(written, "\n[user]\nBody: prior question\n");

        let expected_path =
            serde_json::to_string(history_path.to_str().expect("utf8 path")).expect("json path");
        assert_eq!(
            message,
            format!(
                "Read the prior conversation context from this file before answering: {expected_path}\n\n--- Current user message ---\ncurrent question"
            )
        );
    }

    #[tokio::test]
    async fn file_delivery_leaves_message_unchanged_when_history_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let inputs = StubInputs::from_text("");
        let mut message = "hello".to_owned();

        HistoryDelivery::File
            .apply(
                &inputs,
                ExternalTaskId::new(),
                None,
                dir.path(),
                &mut message,
            )
            .await
            .expect("file delivery");

        assert_eq!(message, "hello");
    }

    #[tokio::test]
    async fn inline_delivery_never_creates_file_and_keeps_empty_history_unchanged() {
        let dir = tempfile::tempdir().expect("tempdir");
        let inputs = StubInputs::from_text("");
        let mut message = "wake up".to_owned();

        HistoryDelivery::Inline {
            max_bytes: DEFAULT_INLINE_HISTORY_MAX_BYTES,
        }
        .apply(
            &inputs,
            ExternalTaskId::new(),
            None,
            dir.path(),
            &mut message,
        )
        .await
        .expect("inline empty delivery");

        assert!(
            !dir.path()
                .join(maka_agent_authority::executor::HISTORY_FILE)
                .exists(),
            "inline delivery must never create canonical-history.md"
        );
        assert_eq!(message, "wake up");
    }

    #[tokio::test]
    async fn inline_delivery_inlines_non_empty_history_without_creating_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let inputs =
            StubInputs::from_text("\n[user]\nBody: earlier note\n\n[assistant]\nBody: ack\n");
        let mut message = "latest trigger".to_owned();

        HistoryDelivery::Inline {
            max_bytes: DEFAULT_INLINE_HISTORY_MAX_BYTES,
        }
        .apply(
            &inputs,
            ExternalTaskId::new(),
            None,
            dir.path(),
            &mut message,
        )
        .await
        .expect("inline delivery");

        assert!(
            !dir.path()
                .join(maka_agent_authority::executor::HISTORY_FILE)
                .exists(),
            "inline delivery must never create canonical-history.md"
        );
        assert!(!message.contains("Read the prior conversation context from this file"));
        assert!(!message.contains("truncated"));
        assert_eq!(
            message,
            "--- Prior conversation context ---\n[user]\nBody: earlier note\n\n[assistant]\nBody: ack\n\n--- Current user message ---\nlatest trigger"
        );
    }

    #[tokio::test]
    async fn inline_delivery_truncates_multibyte_utf8_on_line_boundary_keeping_tail() {
        let dir = tempfile::tempdir().expect("tempdir");
        let history = concat!(
            "[user]\nBody: 很早以前的监控消息🚀🔥\n",
            "[assistant]\nBody: 中间回复内容测试🎉中文\n",
            "[user]\nBody: 刚刚错过的最新唤醒消息✅🔔\n",
        );
        // Split across small 7-byte chunks so multi-byte Chinese & emoji characters straddle
        // AsyncWrite::poll_write boundaries.
        let chunks: Vec<Vec<u8>> = history.as_bytes().chunks(7).map(<[u8]>::to_vec).collect();
        let inputs = StubInputs::from_chunks(chunks);

        let latest_section = "[user]\nBody: 刚刚错过的最新唤醒消息✅🔔\n";
        // Choose a budget that lands squarely inside the multi-byte characters of line 2.
        let max_bytes = latest_section.len() + 10;
        let mut message = "current check".to_owned();

        HistoryDelivery::Inline { max_bytes }
            .apply(
                &inputs,
                ExternalTaskId::new(),
                None,
                dir.path(),
                &mut message,
            )
            .await
            .expect("inline truncated delivery");

        assert!(
            !dir.path()
                .join(maka_agent_authority::executor::HISTORY_FILE)
                .exists()
        );
        assert!(!message.contains("Read the prior conversation context from this file"));
        assert!(message.contains("SessionRead"));
        assert!(message.contains("Recall"));
        assert!(
            message.contains("[user]\nBody: 刚刚错过的最新唤醒消息✅🔔"),
            "latest tail message must be preserved: {message}"
        );
        assert!(
            !message.contains("很早以前"),
            "older lines should be truncated: {message}"
        );
        assert!(
            !message.contains("中间回复"),
            "partial mid-line prefix should be dropped on line boundary: {message}"
        );
    }

    #[test]
    fn tail_buffer_handles_exact_line_boundary_and_single_long_multibyte_line() {
        // Exact budget match: not truncated.
        let exact_fit = "line1\nline2\n";
        let mut buf = TailBuffer::new(exact_fit.len());
        buf.push(exact_fit.as_bytes());
        let (retained, truncated) = buf.finish().expect("non-empty");
        assert!(!truncated);
        assert_eq!(retained, exact_fit);

        // One byte over budget: truncated cleanly.
        let one_over = format!("\n{exact_fit}");
        let mut buf = TailBuffer::new(exact_fit.len());
        buf.push(one_over.as_bytes());
        let (retained, truncated) = buf.finish().expect("non-empty");
        assert!(truncated);
        assert_eq!(retained, exact_fit);

        // Exact line boundary: prev_byte == b'\n', keep full tail without dropping first line.
        let exact = "old line\nline1\nline2\n";
        let tail_len = "line1\nline2\n".len();
        let mut buf = TailBuffer::new(tail_len);
        buf.push(exact.as_bytes());
        let (retained, truncated) = buf.finish().expect("non-empty");
        assert!(truncated);
        assert_eq!(retained, "line1\nline2\n");

        // Single huge multi-byte line ending with trailing newlines: must keep valid UTF-8 tail
        // instead of dropping everything after the only newline at the end.
        let giant = format!("{}\n\n", "中文测试🎉".repeat(40));
        let mut buf = TailBuffer::new(35);
        for chunk in giant.as_bytes().chunks(5) {
            buf.push(chunk);
        }
        let (retained, truncated) = buf.finish().expect("non-empty");
        assert!(truncated);
        assert!(retained.len() <= 35);
        assert!(retained.trim_matches('\n').ends_with("中文测试🎉"));

        // Tiny budget smaller than a single 4-byte emoji: valid empty UTF-8, no panic.
        let mut buf = TailBuffer::new(2);
        buf.push("🎉🎉".as_bytes());
        let (retained, truncated) = buf.finish().expect("non-empty");
        assert!(truncated);
        assert!(retained.is_empty());

        // Zero budget: valid empty tail with truncation notice.
        let mut buf = TailBuffer::new(0);
        buf.push(b"some history");
        let (retained, truncated) = buf.finish().expect("non-empty");
        assert!(truncated);
        assert!(retained.is_empty());
        let formatted = format_inline_history(Some((retained, truncated)), "ping").unwrap();
        assert!(formatted.contains("SessionRead"));
        assert!(formatted.contains("Recall"));
        assert!(formatted.ends_with("--- Current user message ---\nping"));
    }

    #[test]
    fn tail_buffer_bounds_peak_memory_for_large_streams() {
        let max_bytes = 4 * 1024;
        let mut buf = TailBuffer::new(max_bytes);
        let line = "log entry: 状态正常🚀\n";
        for _ in 0..20_000 {
            buf.push(line.as_bytes());
        }
        let sentinel = "FINAL_WAKEUP_EVENT_中文🔥\n";
        buf.push(sentinel.as_bytes());
        let peak = buf.peak_len;
        let (retained, truncated) = buf.finish().expect("non-empty");
        assert!(truncated);
        assert!(
            peak <= (max_bytes + 1) * 2,
            "peak buffer {peak} exceeded 2 * (max_bytes + 1)"
        );
        assert!(retained.len() <= max_bytes);
        assert!(retained.ends_with(sentinel));
    }

    #[test]
    fn tail_buffer_bounds_peak_memory_for_single_oversized_chunk() {
        let max_bytes = 4 * 1024;
        let sentinel = b"\nFINAL_LARGE_CHUNK_SENTINEL\n";
        let mut chunk = vec![b'x'; 1024 * 1024];
        chunk.extend_from_slice(sentinel);

        let mut buf = TailBuffer::new(max_bytes);
        buf.push(&chunk);
        let peak = buf.peak_len;
        let (retained, truncated) = buf.finish().expect("non-empty");
        assert!(truncated);
        assert!(
            peak <= (max_bytes + 1) * 2,
            "peak buffer {peak} exceeded 2 * (max_bytes + 1)"
        );
        assert!(retained.len() <= max_bytes);
        assert!(retained.ends_with("FINAL_LARGE_CHUNK_SENTINEL\n"));
    }

    #[test]
    fn tail_buffer_splits_between_crlf_bytes_cleanly() {
        let input = "older line\r\nkept line\r\n";
        let max_bytes = "\nkept line\r\n".len();
        let mut buf = TailBuffer::new(max_bytes);
        buf.push(input.as_bytes());
        let (retained, truncated) = buf.finish().expect("non-empty");
        assert!(truncated);
        assert_eq!(retained, "kept line\r\n");
    }

    #[test]
    fn tail_buffer_handles_invalid_utf8_without_panicking() {
        let mut untruncated = TailBuffer::new(64);
        untruncated.push(b"prefix \xff\xfe suffix\n");
        let (retained, truncated) = untruncated.finish().expect("non-empty");
        assert!(!truncated);
        assert!(retained.starts_with("prefix "));
        assert!(retained.contains('\u{FFFD}'));
        assert!(retained.ends_with(" suffix\n"));

        let mut truncated_buf = TailBuffer::new(20);
        truncated_buf.push(b"older \xff\xfe line\n\x80\x81bad \xff\nlatest \xc3\x28 ok\n");
        let (retained, truncated) = truncated_buf.finish().expect("non-empty");
        assert!(truncated);
        assert!(retained.contains('\u{FFFD}'));
        assert!(retained.ends_with("latest \u{FFFD}( ok\n"));
    }

    #[test]
    fn delivery_selection_depends_on_authoritative_read_capability() {
        let bot_catalog = catalog_with(&[
            "ScheduledTask",
            "Recall",
            "GoalStatus",
            "SessionList",
            "SessionRead",
            "SessionSend",
        ]);
        assert_eq!(
            HistoryDelivery::for_catalog(Some(&bot_catalog)),
            HistoryDelivery::Inline {
                max_bytes: DEFAULT_INLINE_HISTORY_MAX_BYTES,
            }
        );

        let normal_catalog = catalog_with(&["Read", "Edit", "Shell", "SessionRead"]);
        assert_eq!(
            HistoryDelivery::for_catalog(Some(&normal_catalog)),
            HistoryDelivery::File
        );

        assert_eq!(
            HistoryDelivery::for_catalog(None),
            HistoryDelivery::Inline {
                max_bytes: DEFAULT_INLINE_HISTORY_MAX_BYTES,
            }
        );
    }
}
