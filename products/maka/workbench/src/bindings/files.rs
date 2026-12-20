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

//! Native transport validation for a current file. No filesystem reads or resource cache.
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use maka_agent_api::contract::{FileContent, FileRead, FileReadPart, WorkspacePath};
use maka_agent_facts::artifact::content_digest;
use maka_app_client::{Client, Subscription, SubscriptionEvent};
use nsh_core::JsonValue;
use nsh_core::prelude::*;
use serde_json::json;

pub(super) const PREFIX: &str = "asset:/workspace-file/";

pub(super) struct Capture {
    version: String,
    digest: String,
    total: u64,
    pub(super) content: FileContent,
    pub(super) bytes: Vec<u8>,
}
pub(super) enum Outcome {
    Ready(Capture),
    Unavailable(FileReadPart),
}

/// One immutable, verified file capture; line text is materialized only for readers.
#[class(interface)]
pub struct CapturedFile {
    metadata: JsonValue,
    text: Option<TextSource>,
}

struct TextSource {
    text: String,
    starts: Vec<usize>,
}

impl CapturedFile {
    pub(super) fn route_image(&mut self, client: &super::ApplicationClient) -> Result<(), String> {
        if self.metadata["kind"] == "image" {
            let uri = self.metadata["uri"]
                .as_str()
                .ok_or("The image capture has no URI")?;
            self.metadata["uri"] = client.asset_uri(uri.to_owned())?.into();
        }
        Ok(())
    }
}

/// One original source line, including its original line ending.
#[derive(Debug, Clone, JsObject)]
pub struct FileLine {
    /// Byte offset in the verified UTF-8 source.
    pub offset: usize,
    /// One-based source line number.
    pub line: usize,
    /// Original text; soft wrapping belongs to the native Text engine.
    pub text: String,
}

#[class]
impl CapturedFile {
    /// The original capture outcome, version, digest and byte count.
    pub fn metadata(&self) -> JsonValue {
        self.metadata.clone()
    }

    /// Number of natural source lines; an empty text file has one empty line.
    #[getter]
    pub fn length(&self) -> usize {
        self.text.as_ref().map_or(0, |source| source.starts.len())
    }

    /// Read one natural source line from this capture, without a new filesystem read.
    pub fn at(&self, index: usize) -> Result<FileLine, String> {
        let source = self.text.as_ref().ok_or("The capture is not text")?;
        let start = *source
            .starts
            .get(index)
            .ok_or("Source line is out of range")?;
        let end = source
            .starts
            .get(index + 1)
            .copied()
            .unwrap_or(source.text.len());
        Ok(FileLine {
            offset: start,
            line: index + 1,
            text: source.text[start..end].to_owned(),
        })
    }

    /// Complete original text for an explicit copy; readers do not retain a second full source.
    pub fn original_text(&self) -> Result<String, String> {
        self.text
            .as_ref()
            .map(|source| source.text.clone())
            .ok_or_else(|| "The capture is not text".into())
    }
}

pub(super) fn path_label(path: &WorkspacePath) -> Result<String, String> {
    let bytes = STANDARD
        .decode(&path.bytes_base64)
        .map_err(|_| "Invalid workspace path")?;
    Ok(String::from_utf8_lossy(&bytes)
        .chars()
        .map(|ch| if ch.is_control() { '�' } else { ch })
        .collect())
}

pub(super) async fn read_image(
    client: &Client,
    source: &FileRead,
    max_bytes: Option<u64>,
) -> Result<Vec<u8>, String> {
    let subscription = client
        .subscribe(
            "agent",
            "readFile",
            serde_json::to_value(source).map_err(|_| "Invalid file selector")?,
        )
        .await?;
    match collect(&subscription, source, max_bytes).await? {
        Outcome::Ready(capture) if matches!(capture.content, FileContent::Image { .. }) => {
            Ok(capture.bytes)
        }
        _ => Err("The current image changed or is unavailable; refresh the file preview".into()),
    }
}

pub(super) async fn read_remote_image(
    client: &Client,
    source: &maka_agent_api::contract::RemoteImageRead,
) -> Result<Outcome, String> {
    let subscription = client
        .subscribe(
            "agent",
            "readRemoteImage",
            serde_json::to_value(source).map_err(|_| "Invalid remote image selector")?,
        )
        .await?;
    let result = collect_inner(&subscription, None, None).await;
    let closed = subscription.close().await;
    closed?;
    result
}

pub(super) async fn collect(
    subscription: &Subscription,
    source: &FileRead,
    max_bytes: Option<u64>,
) -> Result<Outcome, String> {
    let result = collect_inner(subscription, source.expected_version.as_deref(), max_bytes).await;
    // This is the original request even on malformed/truncated streams. Dropping
    // an Arc is not cleanup, and a received End does not replace final settlement.
    let closed = subscription.close().await;
    closed?;
    result
}

async fn collect_inner(
    subscription: &Subscription,
    expected_version: Option<&str>,
    max_bytes: Option<u64>,
) -> Result<Outcome, String> {
    let invalid = || "The current file stream could not be verified".to_owned();
    let mut capture: Option<Capture> = None;
    let mut unavailable = None;
    let mut ended = false;
    loop {
        match subscription.next().await? {
            Some(SubscriptionEvent::Finished(value)) => {
                if !value.is_null() {
                    return Err(invalid());
                }
                if let Some(status) = unavailable {
                    return Ok(Outcome::Unavailable(status));
                }
                let capture = capture.filter(|_| ended).ok_or_else(invalid)?;
                return tokio::task::spawn_blocking(move || {
                    if content_digest(&capture.bytes) != capture.digest {
                        return Err("The current file digest does not match".into());
                    }
                    Ok(Outcome::Ready(capture))
                })
                .await
                .map_err(|_| "Current file verification worker failed")?;
            }
            Some(SubscriptionEvent::Item(value)) => {
                let part: FileReadPart = serde_json::from_value(value).map_err(|_| invalid())?;
                if ended || unavailable.is_some() {
                    return Err(invalid());
                }
                match part {
                    FileReadPart::Begin {
                        version,
                        digest,
                        bytes,
                        content,
                    } if capture.is_none() => {
                        if !is_digest(&version)
                            || !is_digest(&digest)
                            || expected_version.is_some_and(|expected| expected != version)
                            || matches!(&content, FileContent::Image { mime_type } if !matches!(mime_type.as_str(), "image/png"|"image/jpeg"|"image/gif"|"image/webp"))
                        {
                            return Err(invalid());
                        }
                        if max_bytes.is_some_and(|limit| bytes > limit) {
                            return Err("Image is too large to copy".into());
                        }
                        let mut data = Vec::new();
                        data.try_reserve_exact(usize::try_from(bytes).map_err(|_| invalid())?)
                            .map_err(|_| invalid())?;
                        capture = Some(Capture {
                            version,
                            digest,
                            total: bytes,
                            content,
                            bytes: data,
                        });
                    }
                    FileReadPart::Chunk { offset, data } => {
                        let capture = capture.as_mut().ok_or_else(invalid)?;
                        if offset != capture.bytes.len() as u64 || data.len() > 43692 {
                            return Err(invalid());
                        }
                        let chunk = STANDARD.decode(&data).map_err(|_| invalid())?;
                        if chunk.is_empty()
                            || chunk.len() > 32 * 1024
                            || offset + chunk.len() as u64 > capture.total
                            || matches!(capture.content, FileContent::Text)
                                && std::str::from_utf8(&chunk).is_err()
                        {
                            return Err(invalid());
                        }
                        capture.bytes.extend(chunk);
                    }
                    FileReadPart::End {
                        version,
                        digest,
                        bytes,
                    } => {
                        let capture = capture.as_ref().ok_or_else(invalid)?;
                        if capture.version != version
                            || capture.digest != digest
                            || capture.total != bytes
                            || capture.bytes.len() as u64 != bytes
                        {
                            return Err(invalid());
                        }
                        ended = true;
                    }
                    status @ (FileReadPart::Absent
                    | FileReadPart::Changed
                    | FileReadPart::Binary { .. }
                    | FileReadPart::Unsupported { .. })
                        if capture.is_none() =>
                    {
                        unavailable = Some(status)
                    }
                    _ => return Err(invalid()),
                }
            }
            None => return Err(invalid()),
        }
    }
}

fn is_digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hash| {
        hash.len() == 64
            && hash
                .bytes()
                .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
    })
}

pub(super) fn presentation(outcome: Outcome, mut source: FileRead) -> Result<CapturedFile, String> {
    let capture = match outcome {
        Outcome::Unavailable(status) => {
            return Ok(CapturedFile {
                metadata: serde_json::to_value(status).map_err(|_| "Invalid file outcome")?,
                text: None,
            });
        }
        Outcome::Ready(value) => value,
    };
    match capture.content {
        FileContent::Image { mime_type } => {
            source.expected_version = Some(capture.version.clone());
            let encoded = URL_SAFE_NO_PAD
                .encode(serde_json::to_vec(&source).map_err(|_| "Invalid file selector")?);
            Ok(CapturedFile {
                metadata: json!({"kind":"image","uri":format!("{PREFIX}{encoded}"),"version":capture.version,"digest":capture.digest,"bytes":capture.total,"mimeType":mime_type}),
                text: None,
            })
        }
        FileContent::Text => {
            // Move the verified allocation; no second full text or per-line DTO array.
            let text = String::from_utf8(capture.bytes).map_err(|_| "Current file is not UTF-8")?;
            let starts = std::iter::once(0)
                .chain(text.match_indices('\n').filter_map(|(offset, _)| {
                    let next = offset + 1;
                    (next < text.len()).then_some(next)
                }))
                .collect();
            Ok(CapturedFile {
                metadata: json!({"kind":"text","version":capture.version,"digest":capture.digest,"bytes":capture.total}),
                text: Some(TextSource { text, starts }),
            })
        }
    }
}
