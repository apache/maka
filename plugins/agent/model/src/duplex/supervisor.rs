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
use maka_agent_ports::model::{Frame, Socket, Transport};
use std::collections::VecDeque;
use tokio::time::Instant;

// A burst of reliable tool requests must not grow with the lifetime of a stalled consumer.
const MAX_PENDING: usize = 32;
const DRAIN_TIMEOUT: Duration = Duration::from_secs(3);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const AGE_PREWARM_LEAD: Duration = Duration::from_secs(5 * 60);
const AGE_SOFT_ROLL_LEAD: Duration = Duration::from_secs(90);
const AGE_FORCE_ROLL_LEAD: Duration = Duration::from_secs(10);
const PREWARM_EVERY_TURNS: u32 = 6;
const MAX_RECOVERY_RETRIES: u32 = 3;
const BACKOFF_BASE_MS: u64 = 200;
const TOOL_RESULT_MAX_CHARS: usize = 8_000;
const TOOL_RESULT_MIN_CHARS: usize = 1_024;
const TOOL_RESULT_BG_RESERVE_MIN_CHARS: usize = 256;
const TOOL_RESULT_CHARS_PER_TOKEN: u64 = 3;
const TOOL_RESULT_MIN_ARRAY_CHARS: usize = 64;
const TOOL_ERROR_PREFIX: &str = "Tool error: ";

#[derive(Clone)]
enum JsonPathSeg {
    Key(String),
    Index(usize),
}

struct ArrayCandidate {
    path: Vec<JsonPathSeg>,
    size: usize,
    len: usize,
}

fn format_json_path(path: &[JsonPathSeg]) -> String {
    let mut out = String::new();
    for seg in path {
        match seg {
            JsonPathSeg::Key(k) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(k);
            }
            JsonPathSeg::Index(i) => {
                out.push('[');
                out.push_str(&i.to_string());
                out.push(']');
            }
        }
    }
    out
}

fn find_trimmable_array(
    value: &serde_json::Value,
    path: &mut Vec<JsonPathSeg>,
) -> Option<ArrayCandidate> {
    match value {
        serde_json::Value::Object(map) => {
            let mut best: Option<ArrayCandidate> = None;
            for (k, child) in map {
                if path.is_empty() && k == "omitted" {
                    continue;
                }
                path.push(JsonPathSeg::Key(k.clone()));
                if let Some(cand) = find_trimmable_array(child, path)
                    && best.as_ref().is_none_or(|b| cand.size > b.size)
                {
                    best = Some(cand);
                }
                path.pop();
            }
            best
        }
        serde_json::Value::Array(arr) => {
            if arr.is_empty() {
                return None;
            }
            let arr_size = serde_json::to_string(value)
                .map(|s| s.chars().count())
                .unwrap_or(0);
            if arr_size <= TOOL_RESULT_MIN_ARRAY_CHARS {
                return None;
            }
            // Prefer drilling into a dominant nested array (e.g. results: [[60 windows]])
            // rather than dropping an entire outer wrapper entry.
            let mut best_child: Option<ArrayCandidate> = None;
            for (idx, child) in arr.iter().enumerate() {
                path.push(JsonPathSeg::Index(idx));
                if let Some(cand) = find_trimmable_array(child, path)
                    && best_child.as_ref().is_none_or(|b| cand.size > b.size)
                {
                    best_child = Some(cand);
                }
                path.pop();
            }
            if let Some(child) = best_child
                && (child.size * 2 >= arr_size || (arr.len() <= 4 && child.len > arr.len()))
            {
                return Some(child);
            }
            Some(ArrayCandidate {
                path: path.clone(),
                size: arr_size,
                len: arr.len(),
            })
        }
        _ => None,
    }
}

fn value_at_path_mut<'a>(
    mut current: &'a mut serde_json::Value,
    path: &[JsonPathSeg],
) -> Option<&'a mut serde_json::Value> {
    for seg in path {
        current = match (current, seg) {
            (serde_json::Value::Object(map), JsonPathSeg::Key(k)) => map.get_mut(k)?,
            (serde_json::Value::Array(arr), JsonPathSeg::Index(i)) => arr.get_mut(*i)?,
            _ => return None,
        };
    }
    Some(current)
}

fn tool_result_char_budget(effective_limit: Option<u32>, used_tokens: u32) -> usize {
    let Some(limit) = effective_limit.filter(|&n| n > 0) else {
        return TOOL_RESULT_MAX_CHARS;
    };
    let remaining = u64::from(limit.saturating_sub(used_tokens));
    // Cap a single tool result at 25% of the remaining token window.
    let dynamic =
        usize::try_from(remaining * TOOL_RESULT_CHARS_PER_TOKEN / 4).unwrap_or(usize::MAX);
    dynamic.clamp(TOOL_RESULT_MIN_CHARS, TOOL_RESULT_MAX_CHARS)
}

fn truncate_utf8_with_notice(text: &str, max_chars: usize) -> String {
    let orig_chars = text.chars().count();
    if orig_chars <= max_chars {
        return text.to_owned();
    }
    let notice = format!("\n[truncated: original {orig_chars} chars, limit {max_chars} chars]");
    let notice_chars = notice.chars().count();
    if max_chars <= notice_chars {
        return text.chars().take(max_chars).collect();
    }
    let mut out: String = text.chars().take(max_chars - notice_chars).collect();
    out.push_str(&notice);
    out
}

fn compact_tool_result(text: &str, max_chars: usize) -> String {
    if text.len() <= max_chars || text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let (prefix, body) = match text.strip_prefix(TOOL_ERROR_PREFIX) {
        Some(rest) => (TOOL_ERROR_PREFIX, rest),
        None => ("", text),
    };
    let json_budget = max_chars.saturating_sub(prefix.chars().count());
    if json_budget > 0
        && let Ok(mut root) = serde_json::from_str::<serde_json::Value>(body)
        && root.is_object()
    {
        let mut omitted = serde_json::Map::new();
        loop {
            let mut path_buf = Vec::new();
            let Some(candidate) = find_trimmable_array(&root, &mut path_buf) else {
                break;
            };
            let path = candidate.path;
            let path_label = format_json_path(&path);
            let Some(serde_json::Value::Array(slot)) = value_at_path_mut(&mut root, &path) else {
                break;
            };
            let orig_items = std::mem::take(slot);
            let orig_len = orig_items.len();

            let render_with = |keep: usize,
                               root: &mut serde_json::Value,
                               omitted: &mut serde_json::Map<String, serde_json::Value>|
             -> Option<String> {
                let dropped = orig_len - keep;
                if let Some(serde_json::Value::Array(arr)) = value_at_path_mut(root, &path) {
                    *arr = orig_items[..keep].to_vec();
                }
                if dropped > 0
                    && let Some(top) = root.as_object_mut()
                {
                    omitted.insert(path_label.clone(), serde_json::json!(dropped));
                    top.insert("truncated".into(), serde_json::Value::Bool(true));
                    top.insert("omitted".into(), serde_json::Value::Object(omitted.clone()));
                }
                serde_json::to_string(root).ok()
            };

            let mut lo = 0usize;
            let mut hi = orig_len;
            let mut best: Option<String> = None;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if let Some(rendered) = render_with(mid, &mut root, &mut omitted)
                    && rendered.chars().count() <= json_budget
                {
                    best = Some(rendered);
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            if let Some(fitted) = best {
                return if prefix.is_empty() {
                    fitted
                } else {
                    format!("{prefix}{fitted}")
                };
            }
            let _ = render_with(0, &mut root, &mut omitted);
        }
    }
    truncate_utf8_with_notice(text, max_chars)
}

fn guard_tool_result(ctx: Context, tracker: &WindowTracker) -> Context {
    match ctx {
        Context::ToolResult {
            id,
            text,
            is_error,
            background,
        } => {
            let budget = tool_result_char_budget(tracker.effective_limit(), tracker.used_tokens);
            let bg = background.filter(|s| !s.is_empty());
            let (compacted_any, guarded) = match bg {
                Some(bg) => {
                    let text_chars = text.chars().count();
                    let bg_chars = bg.chars().count();
                    if text_chars + 1 + bg_chars <= budget {
                        (false, format!("{text}\n{bg}"))
                    } else {
                        let protected_body = (budget / 2).max(
                            TOOL_RESULT_MIN_CHARS
                                .min(budget.saturating_sub(TOOL_RESULT_BG_RESERVE_MIN_CHARS)),
                        );
                        let body_floor = text_chars.min(protected_body);
                        let bg_budget = budget.saturating_sub(body_floor + 1);
                        let bounded_bg = truncate_utf8_with_notice(&bg, bg_budget);
                        let body_budget = budget.saturating_sub(bounded_bg.chars().count() + 1);
                        let compacted_body = compact_tool_result(&text, body_budget);
                        let changed =
                            compacted_body.len() != text.len() || bounded_bg.len() != bg.len();
                        (changed, format!("{compacted_body}\n{bounded_bg}"))
                    }
                }
                None => {
                    let compacted_body = compact_tool_result(&text, budget);
                    (compacted_body.len() != text.len(), compacted_body)
                }
            };
            if compacted_any {
                tracing::info!(
                    tool_call_id = %id,
                    original_chars = text.chars().count(),
                    guarded_chars = guarded.chars().count(),
                    budget_chars = budget,
                    "compacted oversized duplex tool result"
                );
            }
            Context::ToolResult {
                id,
                text: guarded,
                is_error,
                background: None,
            }
        }
        other => other,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SupervisorState {
    Connecting {
        via_reattach: bool,
    },
    Active,
    Draining {
        recovery: RecoveryMode,
        deadline: Instant,
        tighten_budget: bool,
        passive: bool,
    },
    Reconnecting {
        recovery: RecoveryMode,
        tighten_budget: bool,
        passive: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProactiveAction {
    Drain { forced: bool },
}

enum DrainOutcome<T> {
    Done(T),
    Closed,
    ConsumerClosed,
}

struct WindowTracker {
    /// Tier 1: authoritative limit from server wire frames or overflow diagnostics.
    wire_limit_tokens: Option<u32>,
    /// Tier 2: explicit limit from model catalog or connection configuration.
    configured_limit_tokens: Option<u32>,
    /// Tier 3: self-calibrated limit inferred from last used_tokens before overflow.
    observed_limit_tokens: Option<u32>,
    used_tokens: u32,
    session_started_at: Instant,
    prewarmed_for_epoch: bool,
    turns_since_prewarm: u32,
    rebuilt_epoch: bool,
    made_progress_since_rebuild: bool,
    tightened_budget: bool,
}

impl WindowTracker {
    fn new(configured_limit_tokens: Option<u32>) -> Self {
        Self {
            wire_limit_tokens: None,
            configured_limit_tokens: configured_limit_tokens.filter(|&n| n > 0),
            observed_limit_tokens: None,
            used_tokens: 0,
            session_started_at: Instant::now(),
            prewarmed_for_epoch: false,
            turns_since_prewarm: 0,
            rebuilt_epoch: false,
            made_progress_since_rebuild: false,
            tightened_budget: false,
        }
    }

    fn effective_limit(&self) -> Option<u32> {
        self.wire_limit_tokens
            .or(self.configured_limit_tokens)
            .or(self.observed_limit_tokens)
            .filter(|&limit| limit > 0)
    }

    fn on_epoch_active(&mut self, now: Instant, rebuilt: bool, tightened: bool) {
        self.used_tokens = 0;
        self.session_started_at = now;
        self.prewarmed_for_epoch = false;
        self.turns_since_prewarm = 0;
        self.rebuilt_epoch = rebuilt;
        self.made_progress_since_rebuild = !rebuilt;
        self.tightened_budget = tightened;
    }

    fn record_usage(&mut self, used_tokens: u32, limit_tokens: Option<u32>) {
        if used_tokens > 0 || limit_tokens.is_none() {
            self.used_tokens = used_tokens;
        }
        if let Some(limit) = limit_tokens.filter(|&n| n > 0) {
            self.wire_limit_tokens = Some(limit);
        }
    }

    fn calibrate_overflow(&mut self, wire_limit_tokens: Option<u32>) {
        if let Some(limit) = wire_limit_tokens.filter(|&n| n > 0) {
            // Explicit server limit in overflow diagnostics is authoritative (tier 1).
            self.wire_limit_tokens = Some(limit);
            return;
        }
        if self.used_tokens > 0 {
            self.observed_limit_tokens = Some(match self.observed_limit_tokens {
                Some(prev) => prev.min(self.used_tokens),
                None => self.used_tokens,
            });
        }
    }

    fn next_age_deadline(&self, caps: &RealtimeCapabilities, now: Instant) -> Option<Instant> {
        let max_age = caps.window.max_session_age?;
        let prewarm_at = self.session_started_at + max_age.saturating_sub(AGE_PREWARM_LEAD);
        let soft_at = self.session_started_at + max_age.saturating_sub(AGE_SOFT_ROLL_LEAD);
        let force_at = self.session_started_at + max_age.saturating_sub(AGE_FORCE_ROLL_LEAD);
        if !self.prewarmed_for_epoch && now < prewarm_at {
            return Some(prewarm_at);
        }
        if now < soft_at {
            return Some(soft_at);
        }
        if now < force_at {
            return Some(force_at);
        }
        None
    }

    fn evaluate_proactive(
        &mut self,
        caps: &RealtimeCapabilities,
        now: Instant,
        silent_gap: bool,
        continuity: Option<&Arc<dyn ContinuitySource>>,
    ) -> Option<ProactiveAction> {
        if let Some(max_age) = caps.window.max_session_age {
            let elapsed = now.saturating_duration_since(self.session_started_at);
            let time_left = max_age.saturating_sub(elapsed);
            if time_left <= AGE_PREWARM_LEAD && !self.prewarmed_for_epoch {
                self.prewarmed_for_epoch = true;
                if let Some(source) = continuity {
                    source.prewarm(self.effective_limit());
                }
            }
            if time_left <= AGE_FORCE_ROLL_LEAD {
                return Some(ProactiveAction::Drain { forced: true });
            }
            if time_left <= AGE_SOFT_ROLL_LEAD && silent_gap {
                return Some(ProactiveAction::Drain { forced: false });
            }
        }

        if caps.window.policy == WindowPolicy::ClientRoll {
            if let Some(limit) = self.effective_limit() {
                let used = u64::from(self.used_tokens);
                let lim = u64::from(limit);
                if used * 100 >= lim * 65 && !self.prewarmed_for_epoch {
                    self.prewarmed_for_epoch = true;
                    if let Some(source) = continuity {
                        source.prewarm(Some(limit));
                    }
                }
                if used * 100 >= lim * 90 {
                    return Some(ProactiveAction::Drain { forced: true });
                }
                if used * 100 >= lim * 80 && silent_gap {
                    return Some(ProactiveAction::Drain { forced: false });
                }
            } else if self.turns_since_prewarm >= PREWARM_EVERY_TURNS {
                self.turns_since_prewarm = 0;
                if let Some(source) = continuity {
                    source.prewarm(None);
                }
            }
        }

        None
    }
}

fn is_overflow_reason(reason: &str) -> bool {
    matches!(
        reason,
        "context_full" | "context_length_exceeded" | "model_context_window_exceeded"
    )
}

fn tag_id(epoch: u64, id: String) -> String {
    if epoch == 0 {
        id
    } else {
        format!("e{epoch}:{id}")
    }
}

fn untag_id(epoch: u64, id: String) -> Option<String> {
    if epoch == 0 {
        if id.starts_with('e')
            && id.split_once(':').is_some_and(|(prefix, _)| {
                prefix.len() > 1 && prefix[1..].bytes().all(|b| b.is_ascii_digit())
            })
        {
            return None;
        }
        Some(id)
    } else {
        let prefix = format!("e{epoch}:");
        id.strip_prefix(&prefix).map(str::to_owned)
    }
}

fn tag_output(socket_epoch: u64, output: Output) -> Output {
    match output {
        Output::Fc { unit, .. } => Output::Fc {
            generation: socket_epoch,
            unit,
        },
        Output::Stream(stream) => Output::Stream(tag_id(socket_epoch, stream)),
    }
}

fn untag_output(socket_epoch: u64, output: Output) -> Option<Output> {
    match output {
        Output::Fc { generation, unit } => (generation == socket_epoch).then_some(Output::Fc {
            generation: 0,
            unit,
        }),
        Output::Stream(stream) => untag_id(socket_epoch, stream).map(Output::Stream),
    }
}

fn tag_event(socket_epoch: u64, tool_epoch: u64, event: Event) -> Event {
    match event {
        Event::BakaAudio { bytes, output } => Event::BakaAudio {
            bytes,
            output: tag_output(socket_epoch, output),
        },
        Event::Transcript(TranscriptEvent::Updated { id, speaker, text }) => {
            Event::Transcript(TranscriptEvent::Updated {
                id: tag_id(socket_epoch, id),
                speaker,
                text,
            })
        }
        Event::Transcript(TranscriptEvent::Finalized {
            id,
            speaker,
            start_ms,
            text,
            interrupted,
        }) => Event::Transcript(TranscriptEvent::Finalized {
            id: tag_id(socket_epoch, id),
            speaker,
            start_ms,
            text,
            interrupted,
        }),
        Event::Action(ActionRequest::ToolCall {
            interrupt,
            id,
            name,
            arguments,
        }) => Event::Action(ActionRequest::ToolCall {
            interrupt,
            id: tag_id(tool_epoch, id),
            name,
            arguments,
        }),
        Event::Action(ActionRequest::Delegation {
            id,
            offset_ms,
            message,
        }) => Event::Action(ActionRequest::Delegation {
            id: tag_id(tool_epoch, id),
            offset_ms,
            message,
        }),
        Event::ActivityHint(ActivityHint::AwaitPlayout { id, output }) => {
            Event::ActivityHint(ActivityHint::AwaitPlayout {
                id: tag_id(socket_epoch, id),
                output: tag_output(socket_epoch, output),
            })
        }
        other => other,
    }
}

fn backoff_delay(attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(4);
    let base_ms = BACKOFF_BASE_MS.saturating_mul(1u64 << shift);
    let jitter_span = (base_ms / 4).max(1);
    let jitter = (uuid::Uuid::new_v4().as_u128() as u64) % jitter_span;
    Duration::from_millis(base_ms + jitter)
}

async fn send(
    transport: &dyn Transport,
    socket: &Arc<dyn Socket>,
    message: Value,
) -> Result<(), String> {
    let bytes = serde_json::to_vec(&message).map_err(|e| e.to_string())?;
    transport
        .send_text(
            socket.clone(),
            Box::pin(futures_util::stream::once(async move { Ok(bytes.into()) })),
        )
        .await
        .map_err(|e| e.to_string())
}

fn publish(
    events: &mpsc::Sender<Event>,
    pending: &mut VecDeque<Event>,
    event: Event,
) -> Result<(), String> {
    if let Event::Transcript(
        TranscriptEvent::Updated { id, .. } | TranscriptEvent::Finalized { id, .. },
    ) = &event
    {
        pending.retain(
            |e| !matches!(e, Event::Transcript(TranscriptEvent::Updated { id: old, .. }) if old == id),
        );
    }
    if matches!(event, Event::ActivityHint(ActivityHint::Status(_))) {
        pending.retain(|e| !matches!(e, Event::ActivityHint(ActivityHint::Status(_))));
    }
    if matches!(event, Event::StopAudio) {
        pending.retain(|e| {
            !matches!(
                e,
                Event::StopAudio
                    | Event::Transcript(TranscriptEvent::Updated {
                        speaker: CallSpeaker::Baka,
                        ..
                    })
            )
        });
        pending.push_front(event);
    } else {
        pending.push_back(event);
    }
    if pending.len() == MAX_PENDING
        && let Some(i) = pending.iter().position(|e| {
            matches!(
                e,
                Event::Transcript(TranscriptEvent::Updated { .. })
                    | Event::ActivityHint(ActivityHint::Status(_))
            )
        })
    {
        pending.remove(i);
    }
    while !pending.is_empty() {
        match events.try_reserve() {
            Ok(permit) => permit.send(pending.pop_front().unwrap()),
            Err(mpsc::error::TrySendError::Full(_)) => break,
            Err(mpsc::error::TrySendError::Closed(_)) => return Err("live consumer closed".into()),
        }
    }
    Ok(())
}

/// Drive an async reconnection step while continuously draining `input` so high-rate media
/// never overflows its channel and `driver::drive` can never deadlock on `append_context`.
/// When `reattach_buf` is `Some`, in-flight tool/commentary contexts matching `tool_epoch`
/// are buffered (bounded) to be delivered once reattach succeeds; all other inputs are dropped.
fn push_bounded<T>(queue: &mut VecDeque<T>, item: T) {
    if queue.len() >= MAX_PENDING {
        queue.pop_front();
    }
    queue.push_back(item);
}

async fn while_draining_input<F, T>(
    fut: F,
    input: &mut mpsc::Receiver<Input>,
    events: &mpsc::Sender<Event>,
    tool_epoch: u64,
    mut reattach_buf: Option<&mut VecDeque<Context>>,
    deferred_user_text: &mut VecDeque<String>,
) -> DrainOutcome<T>
where
    F: Future<Output = T>,
{
    tokio::pin!(fut);
    loop {
        tokio::select! {
            biased;
            res = &mut fut => return DrainOutcome::Done(res),
            _ = events.closed() => return DrainOutcome::ConsumerClosed,
            command = input.recv() => match command {
                Some(Input::Close) | None => return DrainOutcome::Closed,
                Some(Input::Context(Context::UserText(text))) => {
                    push_bounded(deferred_user_text, text);
                }
                Some(Input::Context(ctx)) => {
                    if let Some(buf) = reattach_buf.as_deref_mut()
                        && let Some(raw) = untag_tool_context(tool_epoch, ctx)
                    {
                        push_bounded(buf, raw);
                    }
                }
                Some(
                    Input::Media(_)
                    | Input::Playout(_)
                    | Input::UserUtterance { .. }
                    | Input::CancelSpeech,
                ) => {}
            },
        }
    }
}

fn untag_tool_context(tool_epoch: u64, ctx: Context) -> Option<Context> {
    match ctx {
        Context::ToolResult {
            id,
            text,
            is_error,
            background,
        } => untag_id(tool_epoch, id).map(|raw_id| Context::ToolResult {
            id: raw_id,
            text,
            is_error,
            background,
        }),
        Context::Commentary { id, text } => {
            untag_id(tool_epoch, id).map(|raw_id| Context::Commentary { id: raw_id, text })
        }
        Context::Thinking { id, text } => {
            untag_id(tool_epoch, id).map(|raw_id| Context::Thinking { id: raw_id, text })
        }
        Context::Background(_) | Context::UserText(_) | Context::UserEndpoint { .. } => None,
    }
}

async fn flush_pending_draining(
    events: &mpsc::Sender<Event>,
    pending: &mut VecDeque<Event>,
    input: &mut mpsc::Receiver<Input>,
    tool_epoch: u64,
    mut reattach_buf: Option<&mut VecDeque<Context>>,
    deferred_user_text: &mut VecDeque<String>,
) -> DrainOutcome<Result<(), String>> {
    while let Some(event) = pending.pop_front() {
        match while_draining_input(
            events.send(event),
            input,
            events,
            tool_epoch,
            reattach_buf.as_deref_mut(),
            deferred_user_text,
        )
        .await
        {
            DrainOutcome::Done(Ok(())) => {}
            DrainOutcome::Done(Err(_)) => {
                return DrainOutcome::Done(Err("live event consumer closed".into()));
            }
            DrainOutcome::Closed => return DrainOutcome::Closed,
            DrainOutcome::ConsumerClosed => return DrainOutcome::ConsumerClosed,
        }
    }
    DrainOutcome::Done(Ok(()))
}

pub(super) async fn run(
    transport: &crate::network::Call,
    session: Session,
    stop: CancellationToken,
) -> Result<(), String> {
    let Session {
        connect,
        mut adapter,
        setup,
        mut input,
        events,
        configured_limit_tokens,
        continuity,
    } = session;
    let mut base_setup = setup.clone();
    base_setup.bootstrap = Bootstrap::default();
    let first = adapter.open(setup)?;
    let mut socket: Option<Arc<dyn Socket>> = None;

    let drive = async {
        let caps = adapter.capabilities();
        let mut tracker = WindowTracker::new(configured_limit_tokens);
        let mut pending = VecDeque::with_capacity(MAX_PENDING);
        let mut closing: Option<Instant> = None;
        let mut socket_epoch: u64 = 0;
        let mut tool_epoch: u64 = 0;
        let mut consecutive_failures: u32 = 0;
        let mut next_rebuilt = false;
        let mut next_tightened = false;
        let mut init = first;
        let mut in_flight_actions = BTreeSet::<String>::new();
        let mut reattach_deferred_ctx: VecDeque<Context> = VecDeque::new();
        let mut deferred_user_text: VecDeque<String> = VecDeque::new();
        let mut state = SupervisorState::Connecting {
            via_reattach: false,
        };

        'connect: loop {
            if let SupervisorState::Reconnecting {
                recovery,
                tighten_budget,
                passive,
            } = state
            {
                if closing.is_some() {
                    break 'connect;
                }
                let is_reattach = recovery == RecoveryMode::Reattach;
                if !is_reattach {
                    reattach_deferred_ctx.clear();
                }

                if passive {
                    consecutive_failures += 1;
                    if consecutive_failures > MAX_RECOVERY_RETRIES {
                        return Err(format!(
                            "Realtime recovery circuit breaker tripped after {MAX_RECOVERY_RETRIES} failures"
                        ));
                    }
                    let delay = backoff_delay(consecutive_failures);
                    match while_draining_input(
                        tokio::time::sleep(delay),
                        &mut input,
                        &events,
                        tool_epoch,
                        is_reattach.then_some(&mut reattach_deferred_ctx),
                        &mut deferred_user_text,
                    )
                    .await
                    {
                        DrainOutcome::Done(()) => {}
                        DrainOutcome::Closed => break 'connect,
                        DrainOutcome::ConsumerClosed => {
                            return Err("live event consumer closed".into());
                        }
                    }
                }

                // Flush any remaining events before rebuilding context so transcripts settle first.
                match flush_pending_draining(
                    &events,
                    &mut pending,
                    &mut input,
                    tool_epoch,
                    is_reattach.then_some(&mut reattach_deferred_ctx),
                    &mut deferred_user_text,
                )
                .await
                {
                    DrainOutcome::Done(Ok(())) => {}
                    DrainOutcome::Done(Err(e)) => return Err(e),
                    DrainOutcome::Closed => break 'connect,
                    DrainOutcome::ConsumerClosed => {
                        return Err("live event consumer closed".into());
                    }
                }

                let mut via_reattach = false;
                let frame = if is_reattach {
                    match adapter.reattach() {
                        Ok(Some(reattach_frame)) => {
                            via_reattach = true;
                            reattach_frame
                        }
                        Ok(None) | Err(_) => {
                            reattach_deferred_ctx.clear();
                            via_reattach = false;
                            Value::Null
                        }
                    }
                } else {
                    Value::Null
                };

                init = if via_reattach {
                    next_rebuilt = false;
                    next_tightened = false;
                    frame
                } else {
                    reattach_deferred_ctx.clear();
                    in_flight_actions.clear();
                    if continuity.is_some() {
                        match while_draining_input(
                            events.send(Event::ActivityHint(ActivityHint::EpochDrained {
                                epoch: socket_epoch,
                            })),
                            &mut input,
                            &events,
                            tool_epoch,
                            None,
                            &mut deferred_user_text,
                        )
                        .await
                        {
                            DrainOutcome::Done(Ok(())) => {}
                            DrainOutcome::Done(Err(_)) | DrainOutcome::ConsumerClosed => {
                                return Err("live event consumer closed".into());
                            }
                            DrainOutcome::Closed => break 'connect,
                        }
                    }
                    let bootstrap = match &continuity {
                        Some(source) => {
                            let budget = RollBudget {
                                effective_limit_tokens: tracker.effective_limit(),
                                tighten: tighten_budget,
                            };
                            match while_draining_input(
                                source.rebuild_bootstrap(budget),
                                &mut input,
                                &events,
                                tool_epoch,
                                None,
                                &mut deferred_user_text,
                            )
                            .await
                            {
                                DrainOutcome::Done(result) => result?,
                                DrainOutcome::Closed => break 'connect,
                                DrainOutcome::ConsumerClosed => {
                                    return Err("live event consumer closed".into());
                                }
                            }
                        }
                        None => Bootstrap::default(),
                    };
                    let mut fresh = base_setup.clone();
                    fresh.bootstrap = bootstrap;
                    next_rebuilt = true;
                    next_tightened = tighten_budget;
                    tool_epoch += 1;
                    adapter.open(fresh)?
                };
                socket_epoch += 1;
                state = SupervisorState::Connecting { via_reattach };
            }

            let connecting_via_reattach =
                matches!(state, SupervisorState::Connecting { via_reattach: true });

            // Initial connection (socket_epoch == 0) preserves pre-queued test inputs;
            // reconnections drain input concurrently to prevent channel saturation or deadlocks.
            let auth_res = if socket_epoch == 0 {
                transport.authorize_send(&stop).await
            } else {
                match while_draining_input(
                    transport.authorize_send(&stop),
                    &mut input,
                    &events,
                    tool_epoch,
                    connecting_via_reattach.then_some(&mut reattach_deferred_ctx),
                    &mut deferred_user_text,
                )
                .await
                {
                    DrainOutcome::Done(r) => r,
                    DrainOutcome::Closed => break 'connect,
                    DrainOutcome::ConsumerClosed => return Err("live event consumer closed".into()),
                }
            };
            auth_res.map_err(|e| e.to_string())?;

            let connect_res = if socket_epoch == 0 {
                transport.connect(connect.clone()).await
            } else {
                match while_draining_input(
                    transport.connect(connect.clone()),
                    &mut input,
                    &events,
                    tool_epoch,
                    connecting_via_reattach.then_some(&mut reattach_deferred_ctx),
                    &mut deferred_user_text,
                )
                .await
                {
                    DrainOutcome::Done(r) => r,
                    DrainOutcome::Closed => break 'connect,
                    DrainOutcome::ConsumerClosed => return Err("live event consumer closed".into()),
                }
            };
            let ws = match connect_res {
                Ok(ws) => ws,
                Err(error) => {
                    if socket_epoch == 0 {
                        return Err(error.to_string());
                    }
                    state = SupervisorState::Reconnecting {
                        recovery: RecoveryMode::Rebuild,
                        tighten_budget: next_tightened,
                        passive: true,
                    };
                    continue 'connect;
                }
            };
            socket = Some(ws);
            let ws = socket.as_ref().expect("connected");

            let send_init_res = if socket_epoch == 0 {
                send(transport, ws, init.clone()).await
            } else {
                match while_draining_input(
                    send(transport, ws, init.clone()),
                    &mut input,
                    &events,
                    tool_epoch,
                    connecting_via_reattach.then_some(&mut reattach_deferred_ctx),
                    &mut deferred_user_text,
                )
                .await
                {
                    DrainOutcome::Done(r) => r,
                    DrainOutcome::Closed => break 'connect,
                    DrainOutcome::ConsumerClosed => return Err("live event consumer closed".into()),
                }
            };
            if let Err(error) = send_init_res {
                if let Some(old) = socket.take() {
                    let _ = old.close().await;
                }
                if socket_epoch == 0 {
                    return Err(error);
                }
                state = SupervisorState::Reconnecting {
                    recovery: RecoveryMode::Rebuild,
                    tighten_budget: next_tightened,
                    passive: true,
                };
                continue 'connect;
            }

            let mut last = Instant::now();
            let mut pending_playouts = BTreeSet::<Output>::new();
            let mut batch = Batch::default();
            let mut stop_emitted_in_batch = false;
            let mut wire_close_sent = false;

            'session: loop {
                // Deliver events from current batch (tagged with socket_epoch / tool_epoch).
                while pending.len() < MAX_PENDING
                    && let Some(raw_event) = batch.events.pop()
                {
                    match &raw_event {
                        Event::BakaAudio { output, .. } => {
                            pending_playouts.insert(output.clone());
                            if matches!(state, SupervisorState::Active) {
                                tracker.made_progress_since_rebuild = true;
                                consecutive_failures = 0;
                            }
                        }
                        Event::StopAudio => {
                            pending_playouts.clear();
                            stop_emitted_in_batch = true;
                        }
                        Event::Transcript(TranscriptEvent::Finalized { .. }) => {
                            if matches!(state, SupervisorState::Active) {
                                tracker.made_progress_since_rebuild = true;
                                tracker.turns_since_prewarm += 1;
                                consecutive_failures = 0;
                            }
                        }
                        Event::Action(
                            ActionRequest::ToolCall { id, .. }
                            | ActionRequest::Delegation { id, .. },
                        ) => {
                            in_flight_actions.insert(id.clone());
                            if matches!(state, SupervisorState::Active) {
                                tracker.made_progress_since_rebuild = true;
                                consecutive_failures = 0;
                            }
                        }
                        _ => {}
                    }

                    let event = tag_event(socket_epoch, tool_epoch, raw_event);
                    if let Event::BakaAudio { ref output, .. } = event {
                        if pending.is_empty() && events.capacity() > 0 {
                            events
                                .try_send(event)
                                .map_err(|_| "live audio consumer closed")?;
                        } else {
                            // A gap invalidates any subsequent claim of continuous playback.
                            if let Some(raw_output) = untag_output(socket_epoch, output.clone()) {
                                pending_playouts.remove(&raw_output);
                                let cut = adapter.report_playout(Playout {
                                    output: raw_output,
                                    transcript_id: None,
                                    from_ms: 0,
                                    through_ms: 0,
                                    state: Playback::Interrupted,
                                    aligned_prefix: None,
                                });
                                for frame in cut.send {
                                    send(transport, ws, frame).await?;
                                }
                                batch.signals.extend(cut.signals);
                                batch.events.extend(cut.events.into_iter().rev());
                            }
                        }
                        continue;
                    }
                    let closed = matches!(event, Event::Closed(_));
                    publish(&events, &mut pending, event)?;
                    if closed {
                        break 'connect;
                    }
                }

                // Process lifecycle signals once events for this frame have been queued.
                if batch.events.is_empty() && !batch.signals.is_empty() {
                    let signals = std::mem::take(&mut batch.signals);
                    for signal in signals {
                        match signal {
                            LifecycleSignal::ContextUsage {
                                used_tokens,
                                limit_tokens,
                            } => {
                                tracker.record_usage(used_tokens, limit_tokens);
                            }
                            LifecycleSignal::Draining { recovery } => {
                                if closing.is_some() {
                                    break 'connect;
                                }
                                if !matches!(state, SupervisorState::Draining { .. }) {
                                    if !stop_emitted_in_batch {
                                        publish(&events, &mut pending, Event::StopAudio)?;
                                        stop_emitted_in_batch = true;
                                    }
                                    pending_playouts.clear();
                                    let drain_batch = adapter.begin_drain()?;
                                    for frame in drain_batch.send {
                                        send(transport, ws, frame).await?;
                                    }
                                    batch.events.extend(drain_batch.events.into_iter().rev());
                                    batch.signals.extend(drain_batch.signals);
                                    state = SupervisorState::Draining {
                                        recovery,
                                        deadline: Instant::now() + DRAIN_TIMEOUT,
                                        tighten_budget: false,
                                        passive: false,
                                    };
                                }
                            }
                            LifecycleSignal::Recoverable {
                                recovery,
                                reason,
                                wire_limit_tokens,
                                wait_for_eof,
                            } => {
                                if closing.is_some() {
                                    break 'connect;
                                }
                                let mut tighten_budget = false;
                                if is_overflow_reason(&reason) {
                                    tracker.calibrate_overflow(wire_limit_tokens);
                                    if tracker.rebuilt_epoch && !tracker.made_progress_since_rebuild
                                    {
                                        if tracker.tightened_budget {
                                            return Err(format!(
                                                "Realtime session exceeded context limit immediately after rebuild ({reason})"
                                            ));
                                        }
                                        tighten_budget = true;
                                    }
                                }
                                if !stop_emitted_in_batch {
                                    publish(&events, &mut pending, Event::StopAudio)?;
                                    stop_emitted_in_batch = true;
                                }
                                pending_playouts.clear();
                                if wait_for_eof {
                                    // Preserve single-slot EOF release barrier for passive overflow too.
                                    let (deadline, prev_tighten, prev_passive, already_draining) =
                                        match state {
                                            SupervisorState::Draining {
                                                deadline,
                                                tighten_budget,
                                                passive,
                                                ..
                                            } => (deadline, tighten_budget, passive, true),
                                            _ => (
                                                Instant::now() + DRAIN_TIMEOUT,
                                                false,
                                                false,
                                                false,
                                            ),
                                        };
                                    state = SupervisorState::Draining {
                                        recovery,
                                        deadline,
                                        tighten_budget: prev_tighten || tighten_budget,
                                        passive: prev_passive || !already_draining,
                                    };
                                } else {
                                    if let Some(old) = socket.take() {
                                        let _ = old.close().await;
                                    }
                                    state = SupervisorState::Reconnecting {
                                        recovery,
                                        tighten_budget,
                                        passive: true,
                                    };
                                    continue 'connect;
                                }
                            }
                            LifecycleSignal::Drained => {
                                if closing.is_some() {
                                    break 'connect;
                                }
                                let (recovery, tighten_budget, passive) = match state {
                                    SupervisorState::Draining {
                                        recovery,
                                        tighten_budget,
                                        passive,
                                        ..
                                    } => (recovery, tighten_budget, passive),
                                    _ => (RecoveryMode::Rebuild, false, false),
                                };
                                if let Some(old) = socket.take() {
                                    let _ = old.close().await;
                                }
                                state = SupervisorState::Reconnecting {
                                    recovery,
                                    tighten_budget,
                                    passive,
                                };
                                continue 'connect;
                            }
                        }
                    }
                    if !batch.events.is_empty() || !batch.signals.is_empty() {
                        continue 'session;
                    }
                }

                // Evaluate proactive L1/L2 window & age policies when Active.
                if batch.events.is_empty()
                    && matches!(state, SupervisorState::Active)
                    && closing.is_none()
                {
                    let silent_gap = in_flight_actions.is_empty() && pending_playouts.is_empty();
                    if let Some(ProactiveAction::Drain { forced }) = tracker.evaluate_proactive(
                        &caps,
                        Instant::now(),
                        silent_gap,
                        continuity.as_ref(),
                    ) {
                        // Guard against an immediate post-rebuild >=80% proactive reroll loop:
                        // tighten budget and route through the shared passive circuit breaker.
                        let immediate_reroll =
                            tracker.rebuilt_epoch && !tracker.made_progress_since_rebuild;
                        let (tighten_budget, passive) = if immediate_reroll {
                            (true, true)
                        } else {
                            (false, false)
                        };
                        if forced {
                            publish(&events, &mut pending, Event::StopAudio)?;
                            stop_emitted_in_batch = true;
                            pending_playouts.clear();
                        }
                        let drain_batch = adapter.begin_drain()?;
                        for frame in drain_batch.send {
                            send(transport, ws, frame).await?;
                        }
                        batch.events.extend(drain_batch.events.into_iter().rev());
                        batch.signals.extend(drain_batch.signals);
                        state = SupervisorState::Draining {
                            recovery: RecoveryMode::Rebuild,
                            deadline: Instant::now() + DRAIN_TIMEOUT,
                            tighten_budget,
                            passive,
                        };
                        continue 'session;
                    }
                }

                let active = matches!(state, SupervisorState::Active)
                    && adapter.ready()
                    && closing.is_none();
                let draining_deadline = match state {
                    SupervisorState::Draining { deadline, .. } => Some(deadline),
                    _ => None,
                };
                let age_deadline = if active {
                    tracker.next_age_deadline(&caps, Instant::now())
                } else {
                    None
                };
                let silence = caps.silence_interval.filter(|_| active);
                let can_read = pending.len() < MAX_PENDING;
                let accept_input = closing.is_none()
                    && can_read
                    && (active
                        || socket_epoch > 0
                        || matches!(state, SupervisorState::Draining { .. }));

                batch = tokio::select! {
                    _ = events.closed() => return Err("live event consumer closed".into()),
                    _ = async { tokio::time::sleep_until(closing.unwrap()).await }, if closing.is_some() => {
                        return Err("Realtime model did not acknowledge session close".into());
                    }
                    _ = async { tokio::time::sleep_until(draining_deadline.unwrap()).await }, if draining_deadline.is_some() => {
                        let (recovery, tighten_budget, passive) = match state {
                            SupervisorState::Draining {
                                recovery,
                                tighten_budget,
                                passive,
                                ..
                            } => (recovery, tighten_budget, passive),
                            _ => (RecoveryMode::Rebuild, false, false),
                        };
                        publish(&events, &mut pending, Event::StopAudio)?;
                        pending_playouts.clear();
                        if let Some(old) = socket.take() {
                            let _ = old.close().await;
                        }
                        state = SupervisorState::Reconnecting {
                            recovery,
                            tighten_budget,
                            passive,
                        };
                        continue 'connect;
                    }
                    _ = async { tokio::time::sleep_until(age_deadline.unwrap()).await }, if age_deadline.is_some() => {
                        continue 'session;
                    }
                    permit = events.reserve(), if !pending.is_empty() => {
                        permit.map_err(|_| "live event consumer closed")?
                            .send(pending.pop_front().unwrap());
                        continue 'session;
                    }
                    frame = ws.receive(), if can_read => {
                        let raw = match frame {
                            Ok(Some(Frame::Text(text))) => serde_json::from_str(&text).map_err(|e| e.to_string())?,
                            Ok(Some(Frame::Binary(bytes))) => serde_json::from_slice(&bytes).map_err(|e| e.to_string())?,
                            Ok(None) if closing.is_some() => {
                                publish(&events, &mut pending, Event::Closed("closed".into()))?;
                                break 'connect;
                            }
                            Ok(None) => {
                                if let SupervisorState::Draining {
                                    recovery,
                                    tighten_budget,
                                    passive,
                                    ..
                                } = state
                                {
                                    if let Some(old) = socket.take() {
                                        let _ = old.close().await;
                                    }
                                    state = SupervisorState::Reconnecting {
                                        recovery,
                                        tighten_budget,
                                        passive,
                                    };
                                    continue 'connect;
                                }
                                if let Some(old) = socket.take() {
                                    let _ = old.close().await;
                                }
                                if matches!(state, SupervisorState::Connecting { via_reattach: true }) {
                                    reattach_deferred_ctx.clear();
                                    state = SupervisorState::Reconnecting {
                                        recovery: RecoveryMode::Rebuild,
                                        tighten_budget: false,
                                        passive: true,
                                    };
                                    continue 'connect;
                                }
                                if socket_epoch == 0 && matches!(state, SupervisorState::Connecting { .. }) {
                                    return Err("live socket closed without terminal event".into());
                                }
                                publish(&events, &mut pending, Event::StopAudio)?;
                                pending_playouts.clear();
                                state = SupervisorState::Reconnecting {
                                    recovery: RecoveryMode::Rebuild,
                                    tighten_budget: false,
                                    passive: true,
                                };
                                continue 'connect;
                            }
                            Err(error) => {
                                if let Some(old) = socket.take() {
                                    let _ = old.close().await;
                                }
                                if matches!(state, SupervisorState::Connecting { via_reattach: true }) {
                                    reattach_deferred_ctx.clear();
                                    state = SupervisorState::Reconnecting {
                                        recovery: RecoveryMode::Rebuild,
                                        tighten_budget: false,
                                        passive: true,
                                    };
                                    continue 'connect;
                                }
                                if socket_epoch == 0 && matches!(state, SupervisorState::Connecting { .. }) {
                                    return Err(error.to_string());
                                }
                                publish(&events, &mut pending, Event::StopAudio)?;
                                pending_playouts.clear();
                                state = SupervisorState::Reconnecting {
                                    recovery: RecoveryMode::Rebuild,
                                    tighten_budget: false,
                                    passive: true,
                                };
                                continue 'connect;
                            }
                        };
                        let was_ready = adapter.ready();
                        let mut received = match adapter.receive(raw) {
                            Ok(batch) => batch,
                            Err(error) => {
                                if matches!(state, SupervisorState::Connecting { via_reattach: true }) {
                                    reattach_deferred_ctx.clear();
                                    if let Some(old) = socket.take() {
                                        let _ = old.close().await;
                                    }
                                    state = SupervisorState::Reconnecting {
                                        recovery: RecoveryMode::Rebuild,
                                        tighten_budget: false,
                                        passive: true,
                                    };
                                    continue 'connect;
                                }
                                return Err(error);
                            }
                        };
                        if !was_ready && adapter.ready() {
                            let now = Instant::now();
                            last = now;
                            let was_reattach = matches!(
                                state,
                                SupervisorState::Connecting { via_reattach: true }
                            );
                            state = SupervisorState::Active;
                            tracker.on_epoch_active(now, next_rebuilt, next_tightened);
                            if !next_rebuilt {
                                consecutive_failures = 0;
                            }
                            if was_reattach {
                                // Flush any in-flight tool results buffered while reattaching.
                                while let Some(deferred) = reattach_deferred_ctx.pop_front() {
                                    if let Context::ToolResult { ref id, .. }
                                    | Context::Commentary { ref id, .. } = deferred
                                    {
                                        in_flight_actions.remove(id);
                                    }
                                    let deferred = guard_tool_result(deferred, &tracker);
                                    match adapter.append_context(deferred) {
                                        Ok(ctx_batch) => {
                                            received.send.extend(ctx_batch.send);
                                            received.events.extend(ctx_batch.events);
                                            received.signals.extend(ctx_batch.signals);
                                        }
                                        Err(message) => {
                                            received.events.push(Event::ActivityHint(
                                                ActivityHint::Rejected(message),
                                            ));
                                        }
                                    }
                                }
                            } else {
                                reattach_deferred_ctx.clear();
                            }
                            while let Some(text) = deferred_user_text.pop_front() {
                                match adapter.append_context(Context::UserText(text)) {
                                    Ok(ctx_batch) => {
                                        received.send.extend(ctx_batch.send);
                                        received.events.extend(ctx_batch.events);
                                        received.signals.extend(ctx_batch.signals);
                                    }
                                    Err(message) => {
                                        received.events.push(Event::ActivityHint(
                                            ActivityHint::Rejected(message),
                                        ));
                                    }
                                }
                            }
                        }
                        received
                    }
                    command = input.recv(), if accept_input => {
                        match command {
                            Some(Input::Close) | None => {
                                if wire_close_sent {
                                    break 'connect;
                                }
                                let Some(frame) = adapter.close() else {
                                    break 'connect;
                                };
                                send(transport, ws, frame).await?;
                                wire_close_sent = true;
                                closing = Some(Instant::now() + CLOSE_TIMEOUT);
                                continue 'session;
                            }
                            Some(Input::Media(media)) => {
                                if !active {
                                    // Drop media cleanly while connecting or draining instead of rejecting the call.
                                    continue 'session;
                                }
                                adapter
                                    .push_media(media)
                                    .inspect(|_| last = Instant::now())
                                    .unwrap_or_else(|message| {
                                        Batch::event(Event::ActivityHint(ActivityHint::Rejected(message)))
                                    })
                            }
                            Some(Input::Playout(mut report)) => {
                                let Some(raw_output) = untag_output(socket_epoch, report.output) else {
                                    continue 'session;
                                };
                                report.output = raw_output.clone();
                                if let Some(tid) = report.transcript_id {
                                    let Some(raw_tid) = untag_id(socket_epoch, tid) else {
                                        continue 'session;
                                    };
                                    report.transcript_id = Some(raw_tid);
                                }
                                match report.state {
                                    Playback::Complete => {
                                        pending_playouts.remove(&raw_output);
                                    }
                                    Playback::Interrupted => {
                                        pending_playouts.clear();
                                    }
                                    Playback::Progress => {}
                                }
                                adapter.report_playout(report)
                            }
                            Some(Input::Context(update)) => {
                                if !active
                                    && let Context::UserText(text) = update
                                {
                                    push_bounded(&mut deferred_user_text, text);
                                    continue 'session;
                                }
                                if matches!(state, SupervisorState::Connecting { via_reattach: true })
                                    || matches!(
                                        state,
                                        SupervisorState::Draining {
                                            recovery: RecoveryMode::Reattach,
                                            ..
                                        }
                                    )
                                {
                                    if let Some(raw) = untag_tool_context(tool_epoch, update) {
                                        push_bounded(&mut reattach_deferred_ctx, raw);
                                    }
                                    continue 'session;
                                }
                                // Once a close frame has been sent while draining for Rebuild,
                                // never write late tool results onto the closing wire (driver already
                                // records them in ActionReceipts for the rebuilt Continuity Bootstrap).
                                if matches!(
                                    state,
                                    SupervisorState::Draining {
                                        recovery: RecoveryMode::Rebuild,
                                        ..
                                    }
                                ) && adapter.close().is_none()
                                {
                                    if let Context::ToolResult { id, .. }
                                    | Context::Commentary { id, .. } = update
                                        && let Some(raw_id) = untag_id(tool_epoch, id)
                                    {
                                        in_flight_actions.remove(&raw_id);
                                    }
                                    continue 'session;
                                }
                                let mapped = match update {
                                    Context::ToolResult {
                                        id,
                                        text,
                                        is_error,
                                        background,
                                    } => {
                                        let Some(raw_id) = untag_id(tool_epoch, id) else {
                                            continue 'session;
                                        };
                                        in_flight_actions.remove(&raw_id);
                                        Context::ToolResult {
                                            id: raw_id,
                                            text,
                                            is_error,
                                            background,
                                        }
                                    }
                                    Context::Commentary { id, text } => {
                                        let Some(raw_id) = untag_id(tool_epoch, id) else {
                                            continue 'session;
                                        };
                                        in_flight_actions.remove(&raw_id);
                                        Context::Commentary { id: raw_id, text }
                                    }
                                    Context::Thinking { id, text } => {
                                        let Some(raw_id) = untag_id(tool_epoch, id) else {
                                            continue 'session;
                                        };
                                        Context::Thinking { id: raw_id, text }
                                    }
                                    other if active => other,
                                    _ => continue 'session,
                                };
                                let mapped = guard_tool_result(mapped, &tracker);
                                adapter.append_context(mapped).unwrap_or_else(|message| {
                                    Batch::event(Event::ActivityHint(ActivityHint::Rejected(message)))
                                })
                            }
                            Some(Input::UserUtterance { .. } | Input::CancelSpeech) => {
                                continue 'session;
                            }
                        }
                    }
                    interval = async {
                        let interval = silence.expect("enabled silence clock");
                        tokio::time::sleep_until(last + interval).await;
                        interval
                    }, if silence.is_some() => {
                        let samples = caps.input_hz as usize * interval.as_millis() as usize / 1000;
                        let width = match caps.encoding {
                            Audio::Float32 => 4,
                            Audio::Pcm16 => 2,
                        };
                        last = Instant::now();
                        let quiet = adapter.push_media(Media {
                            audio: vec![0; samples * width],
                            jpeg: None,
                            force_listen: false,
                        })?;
                        for frame in quiet.send {
                            send(transport, ws, frame).await?;
                        }
                        continue 'session;
                    }
                };
                if wire_close_sent {
                    batch.send.clear();
                } else {
                    for frame in batch.send.drain(..) {
                        send(transport, ws, frame).await?;
                    }
                    if matches!(state, SupervisorState::Draining { .. })
                        && adapter.close().is_none()
                    {
                        wire_close_sent = true;
                    }
                }
                // Keep only the unread suffix of this frame while the reliable queue is full.
                batch.events.reverse();
                stop_emitted_in_batch = false;
            }
        }
        while let Some(event) = pending.pop_front() {
            events
                .send(event)
                .await
                .map_err(|_| "live event consumer closed")?;
        }
        Ok(())
    };

    let result = tokio::select! {
        biased;
        _ = stop.cancelled() => Ok(()),
        result = drive => result,
    };
    if let Some(ws) = socket {
        ws.close().await.map_err(|e| e.to_string())?;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn tool_result_budget_applies_hard_cap_and_dynamic_remaining_window() {
        assert_eq!(tool_result_char_budget(None, 0), TOOL_RESULT_MAX_CHARS);
        assert_eq!(
            tool_result_char_budget(Some(32_768), 4_000),
            TOOL_RESULT_MAX_CHARS
        );
        // Remaining 4,384 tokens -> 25% * 3 chars/token = 3,288 chars.
        assert_eq!(tool_result_char_budget(Some(16_384), 12_000), 3_288);
        // Near-full window floors at TOOL_RESULT_MIN_CHARS so errors stay readable.
        assert_eq!(
            tool_result_char_budget(Some(8_192), 7_500),
            TOOL_RESULT_MIN_CHARS
        );
        assert_eq!(
            tool_result_char_budget(Some(8_192), 9_000),
            TOOL_RESULT_MIN_CHARS
        );
    }

    #[test]
    fn compact_tool_result_trims_largest_json_array_into_valid_json_with_metadata() {
        let elements: Vec<Value> = (0..300)
            .map(|i| {
                json!({
                    "id": format!("@{i}"),
                    "role": "AXStaticText",
                    "name": format!("Item {i}: {}", "payload ".repeat(20)),
                    "point": [100.0, i as f64 * 12.0],
                    "bounds": [0, i * 12, 200, 12]
                })
            })
            .collect();
        let raw = json!({
            "target": "w99",
            "executed": 0,
            "results": [],
            "elements": elements
        })
        .to_string();
        assert!(raw.chars().count() > TOOL_RESULT_MAX_CHARS);

        let compacted = compact_tool_result(&raw, TOOL_RESULT_MAX_CHARS);
        assert!(compacted.chars().count() <= TOOL_RESULT_MAX_CHARS);

        let parsed: Value = serde_json::from_str(&compacted).expect("compacted JSON must be valid");
        assert_eq!(parsed["target"], "w99");
        assert_eq!(parsed["truncated"], true);
        let kept = parsed["elements"].as_array().unwrap().len();
        let omitted = parsed["omitted"]["elements"].as_u64().unwrap() as usize;
        assert!(kept > 0);
        assert_eq!(kept + omitted, 300);
    }

    #[test]
    fn compact_tool_result_trims_any_array_field_name_and_falls_back_to_utf8_truncation() {
        // Generic non-Desktop array field ("items").
        let items: Vec<Value> = (0..120)
            .map(|i| json!({"idx": i, "summary": "中文摘要内容测试".repeat(12)}))
            .collect();
        let raw_json = json!({"status": "ok", "items": items}).to_string();
        let compacted_json = compact_tool_result(&raw_json, 2_000);
        assert!(compacted_json.chars().count() <= 2_000);
        let parsed: Value = serde_json::from_str(&compacted_json).expect("valid JSON");
        assert_eq!(parsed["truncated"], true);
        let kept = parsed["items"].as_array().unwrap().len();
        let omitted = parsed["omitted"]["items"].as_u64().unwrap() as usize;
        assert_eq!(kept + omitted, 120);

        // Plain long UTF-8 text falls back to char-boundary truncation with notice.
        let plain = "这是一段超长的多字节中文日志输出。".repeat(200);
        let orig_chars = plain.chars().count();
        let truncated = compact_tool_result(&plain, 1_500);
        assert!(truncated.chars().count() <= 1_500);
        assert!(truncated.contains(&format!(
            "[truncated: original {orig_chars} chars, limit 1500 chars]"
        )));
    }

    #[test]
    fn compact_tool_result_trims_nested_windows_matrix_without_emptying_results() {
        let windows: Vec<Value> = (0..60)
            .map(|i| {
                json!({
                    "windowId": 100 + i,
                    "app": format!("BrowserApp{i}"),
                    "title": format!("Quarterly Planning Document Number {i} - Workspace View"),
                    "target": format!("w{}", 100 + i),
                    "visible": true,
                    "bounds": [i * 10, i * 10, 1280, 800]
                })
            })
            .collect();
        let raw = json!({
            "executed": 1,
            "results": [windows],
            "elements": []
        })
        .to_string();
        assert!(raw.chars().count() > TOOL_RESULT_MAX_CHARS);

        let compacted = compact_tool_result(&raw, TOOL_RESULT_MAX_CHARS);
        assert!(compacted.chars().count() <= TOOL_RESULT_MAX_CHARS);

        let parsed: Value = serde_json::from_str(&compacted).expect("valid JSON");
        assert_eq!(parsed["truncated"], true);
        let outer = parsed["results"].as_array().unwrap();
        assert_eq!(outer.len(), 1, "outer results wrapper must not be emptied");
        let kept = outer[0].as_array().unwrap().len();
        let omitted = parsed["omitted"]["results[0]"].as_u64().unwrap() as usize;
        assert!(kept > 0, "leading windows must be preserved");
        assert_eq!(kept + omitted, 60);
    }

    #[test]
    fn compact_tool_result_preserves_tool_error_prefix_and_error_fields() {
        let elements: Vec<Value> = (0..250)
            .map(|i| {
                json!({
                    "id": format!("@{i}"),
                    "role": "AXStaticText",
                    "name": format!("Noise {i}: {}", "detail ".repeat(15)),
                    "point": [10.0, 20.0],
                    "bounds": [0, 0, 20, 40]
                })
            })
            .collect();
        let payload = json!({
            "settlement": "returned",
            "output": {
                "executed": 0,
                "stop": { "reason": "window_unavailable", "nextStep": 0 },
                "results": [],
                "elements": elements,
                "windows": [{"id": "w42", "app": "Notes", "title": "Scratch"}],
                "error": "Window closed"
            }
        });
        let raw = format!("{TOOL_ERROR_PREFIX}{payload}");
        assert!(raw.chars().count() > TOOL_RESULT_MAX_CHARS);

        let compacted = compact_tool_result(&raw, TOOL_RESULT_MAX_CHARS);
        assert!(compacted.chars().count() <= TOOL_RESULT_MAX_CHARS);
        let body = compacted
            .strip_prefix(TOOL_ERROR_PREFIX)
            .expect("Tool error prefix must stay intact");
        let parsed: Value = serde_json::from_str(body).expect("error JSON must stay valid");
        assert_eq!(parsed["truncated"], true);
        assert_eq!(parsed["output"]["error"], "Window closed");
        assert_eq!(parsed["output"]["stop"]["reason"], "window_unavailable");
        assert_eq!(parsed["output"]["windows"][0]["id"], "w42");
        let kept = parsed["output"]["elements"].as_array().unwrap().len();
        let omitted = parsed["omitted"]["output.elements"].as_u64().unwrap() as usize;
        assert_eq!(kept + omitted, 250);
    }

    #[test]
    fn guard_tool_result_preserves_background_updates_alongside_large_json_body() {
        let tracker = WindowTracker::new(Some(32_768));
        let elements: Vec<Value> = (0..300)
            .map(|i| {
                json!({
                    "id": format!("@{i}"),
                    "role": "AXButton",
                    "name": format!("Button {i}: {}", "label ".repeat(18)),
                    "point": [10.0, 20.0],
                    "bounds": [0, 0, 20, 40]
                })
            })
            .collect();
        let body = json!({
            "target": "w7",
            "executed": 1,
            "results": [null],
            "elements": elements
        })
        .to_string();
        let bg = [
            json!({"sequence": 12, "text": "Background task finished"}).to_string(),
            json!({"worker": "w-1", "runId": "r-9", "terminal": "completed"}).to_string(),
        ]
        .join("\n");

        let Context::ToolResult {
            text: guarded,
            background,
            ..
        } = guard_tool_result(
            Context::ToolResult {
                id: "c-bg".into(),
                text: body,
                is_error: false,
                background: Some(bg.clone()),
            },
            &tracker,
        )
        else {
            panic!("expected ToolResult");
        };

        assert!(background.is_none());
        assert!(guarded.chars().count() <= TOOL_RESULT_MAX_CHARS);
        let (json_part, bg_part) = guarded
            .split_once('\n')
            .expect("background updates must follow compacted tool body");
        let parsed: Value =
            serde_json::from_str(json_part).expect("tool JSON must remain valid JSON");
        assert_eq!(parsed["truncated"], true);
        assert_eq!(parsed["target"], "w7");
        assert_eq!(bg_part, bg);
    }

    #[test]
    fn guard_tool_result_enforces_total_budget_when_background_is_oversized() {
        let tracker = WindowTracker::new(Some(32_768));
        let elements: Vec<Value> = (0..180)
            .map(|i| {
                json!({
                    "id": format!("@{i}"),
                    "role": "AXStaticText",
                    "name": format!("Item {i}: {}", "detail ".repeat(12)),
                    "point": [10.0, 20.0],
                    "bounds": [0, 0, 20, 40]
                })
            })
            .collect();
        let err_body = format!(
            "{TOOL_ERROR_PREFIX}{}",
            json!({
                "settlement": "returned",
                "output": {
                    "executed": 0,
                    "stop": { "reason": "window_unavailable", "nextStep": 0 },
                    "results": [],
                    "elements": elements,
                    "windows": [{"id": "w9", "app": "Finder", "title": "Home"}],
                    "error": "Window closed"
                }
            })
        );
        let huge_bg = json!({
            "sequence": 99,
            "text": "超长后台通知内容".repeat(1_200)
        })
        .to_string();
        assert!(huge_bg.chars().count() > TOOL_RESULT_MAX_CHARS);

        let Context::ToolResult {
            text: guarded,
            background,
            ..
        } = guard_tool_result(
            Context::ToolResult {
                id: "c-huge-bg".into(),
                text: err_body,
                is_error: true,
                background: Some(huge_bg),
            },
            &tracker,
        )
        else {
            panic!("expected ToolResult");
        };

        assert!(background.is_none());
        assert!(guarded.chars().count() <= TOOL_RESULT_MAX_CHARS);
        let (first_line, bg_tail) = guarded.split_once('\n').expect("background attached");
        let err_json = first_line
            .strip_prefix(TOOL_ERROR_PREFIX)
            .expect("Tool error prefix preserved");
        let parsed: Value = serde_json::from_str(err_json).expect("error JSON remains valid");
        assert_eq!(parsed["output"]["error"], "Window closed");
        assert_eq!(parsed["output"]["windows"][0]["id"], "w9");
        assert!(bg_tail.contains("[truncated:"));
    }

    #[test]
    fn guard_tool_result_uses_tracker_window_and_leaves_small_results_untouched() {
        let mut tracker = WindowTracker::new(Some(12_000));
        tracker.record_usage(9_000, None); // remaining 3,000 -> budget 2,250 chars

        let small = Context::ToolResult {
            id: "c1".into(),
            text: r#"{"ok":true}"#.into(),
            is_error: false,
            background: None,
        };
        let Context::ToolResult {
            text: out_small, ..
        } = guard_tool_result(small, &tracker)
        else {
            panic!("expected ToolResult");
        };
        assert_eq!(out_small, r#"{"ok":true}"#);

        let big = Context::ToolResult {
            id: "c2".into(),
            text: "x".repeat(5_000),
            is_error: false,
            background: None,
        };
        let Context::ToolResult { text: out_big, .. } = guard_tool_result(big, &tracker) else {
            panic!("expected ToolResult");
        };
        assert!(out_big.chars().count() <= 2_250);
        assert!(out_big.contains("[truncated: original 5000 chars, limit 2250 chars]"));
    }
}
