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

//! Token-gated loopback HTTP/1.1 server for streaming audio and video in Workbench Stage.
//!
//! Serves a minimal HTML5 player page and streams media bytes via authorized Host RPCs
//! (agent.readFileRange for workspace/external files, agent.attachmentImage for
//! session attachments) with full RFC 9110 Range / 206 Partial Content support and
//! O(1) memory per stream.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use maka_app_client::Client;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const MEDIA_VIEWER_CSP: &str = "default-src 'none'; media-src 'self'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'; object-src 'none'";
const MAX_REQUEST_HEAD_BYTES: usize = 8 * 1024;
const HEADER_TIMEOUT: Duration = Duration::from_secs(5);
const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(50);
const FILE_RANGE_CHUNK: usize = 256 * 1024;
const ATTACHMENT_CHUNK: u64 = 32 * 1024;

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(super) enum MediaRequest {
    File {
        #[serde(rename = "sessionId")]
        session_id: String,
        path: Value,
    },
    Attachment {
        #[serde(rename = "sessionId")]
        session_id: String,
        source: Value,
    },
}

#[derive(Clone)]
enum MediaSource {
    File {
        session_id: String,
        path: Value,
        version: String,
    },
    Attachment {
        session_id: String,
        source: Value,
    },
    #[cfg(test)]
    Memory {
        bytes: Arc<Vec<u8>>,
    },
}

struct MediaEntry {
    client: Option<Client>,
    source: MediaSource,
    mime_type: String,
    total_bytes: u64,
    cancel: CancellationToken,
}

pub(super) struct MediaServer {
    port: u16,
    entries: Mutex<HashMap<String, Arc<MediaEntry>>>,
}

impl MediaServer {
    pub(super) async fn bind() -> Result<(Arc<Self>, TcpListener), String> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|err| format!("Could not start media viewer server: {err}"))?;
        let port = listener
            .local_addr()
            .map_err(|err| format!("Could not resolve media viewer port: {err}"))?
            .port();
        Ok((
            Arc::new(Self {
                port,
                entries: Mutex::new(HashMap::new()),
            }),
            listener,
        ))
    }

    pub(super) async fn serve(self: Arc<Self>, listener: TcpListener, cancel: CancellationToken) {
        loop {
            let accepted = tokio::select! {
                _ = cancel.cancelled() => break,
                res = listener.accept() => res,
            };
            let Ok((stream, _peer)) = accepted else {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = tokio::time::sleep(ACCEPT_ERROR_BACKOFF) => continue,
                }
            };
            let server = self.clone();
            let conn_cancel = cancel.clone();
            tokio::spawn(async move {
                let _ = handle_connection(stream, server, conn_cancel).await;
            });
        }
        let active: Vec<Arc<MediaEntry>> = self
            .entries
            .lock()
            .expect("media entries")
            .drain()
            .map(|(_, entry)| entry)
            .collect();
        for entry in active {
            entry.cancel.cancel();
        }
    }

    pub(super) async fn open(
        &self,
        client: Client,
        request: MediaRequest,
    ) -> Result<(String, String), String> {
        let (source, mime_type, total_bytes) = match request {
            MediaRequest::File { session_id, path } => {
                if session_id.is_empty() {
                    return Err("Invalid media session".into());
                }
                let probe = client
                    .query(
                        "agent",
                        "readFileRange",
                        json!({
                            "sessionId": session_id,
                            "path": path,
                            "offset": 0,
                            "limit": 64 * 1024,
                        }),
                    )
                    .await?;
                if probe["kind"] != "ready" {
                    return Err("Media file is unavailable".into());
                }
                let mime = probe["mimeType"]
                    .as_str()
                    .ok_or("Missing media MIME type")?
                    .to_owned();
                let total = probe["totalBytes"]
                    .as_u64()
                    .filter(|n| *n > 0)
                    .ok_or("Empty or invalid media file")?;
                let version = probe["version"]
                    .as_str()
                    .ok_or("Missing media file version")?
                    .to_owned();
                let Some(mime) = sanitize_playable_mime(&mime) else {
                    return Err(format!("Unsupported media MIME type: {mime}"));
                };
                (
                    MediaSource::File {
                        session_id,
                        path,
                        version,
                    },
                    mime,
                    total,
                )
            }
            MediaRequest::Attachment { session_id, source } => {
                if session_id.is_empty() {
                    return Err("Invalid media session".into());
                }
                let probe = client
                    .query(
                        "agent",
                        "attachmentImage",
                        json!({
                            "sessionId": session_id,
                            "source": source,
                            "offset": 0,
                        }),
                    )
                    .await?;
                if probe["kind"] != "ready" {
                    return Err("Media attachment is unavailable".into());
                }
                let mime = probe["mimeType"]
                    .as_str()
                    .ok_or("Missing attachment MIME type")?
                    .to_owned();
                let total = probe["totalBytes"]
                    .as_u64()
                    .filter(|n| *n > 0)
                    .ok_or("Empty or invalid media attachment")?;
                let Some(mime) = sanitize_playable_mime(&mime) else {
                    return Err(format!("Unsupported attachment media MIME type: {mime}"));
                };
                (MediaSource::Attachment { session_id, source }, mime, total)
            }
        };

        let token = Uuid::new_v4().simple().to_string();
        let entry = Arc::new(MediaEntry {
            client: Some(client),
            source,
            mime_type,
            total_bytes,
            cancel: CancellationToken::new(),
        });
        self.entries
            .lock()
            .expect("media entries")
            .insert(token.clone(), entry);
        let url = format!("http://127.0.0.1:{}/m/{token}/index.html", self.port);
        Ok((token, url))
    }

    pub(super) fn close(&self, token: &str) {
        if let Some(entry) = self.entries.lock().expect("media entries").remove(token) {
            entry.cancel.cancel();
        }
    }

    fn get(&self, token: &str) -> Option<Arc<MediaEntry>> {
        self.entries
            .lock()
            .expect("media entries")
            .get(token)
            .cloned()
    }
}

fn sanitize_playable_mime(mime: &str) -> Option<String> {
    let base = mime.split(';').next().unwrap_or(mime).trim();
    let valid = (base.starts_with("audio/") || base.starts_with("video/"))
        && !base
            .bytes()
            .any(|b| b < 32 || b == 127 || b == b'"' || b == b'\'' || b == b'<' || b == b'>');
    valid.then(|| base.to_ascii_lowercase())
}

fn player_html(mime_type: &str) -> String {
    let tag = if mime_type.starts_with("video/") {
        "<video controls preload=\"metadata\" playsinline><source src=\"./stream\"></video>"
    } else {
        "<audio controls preload=\"metadata\"><source src=\"./stream\"></audio>"
    };
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>html,body{{margin:0;padding:0;width:100%;height:100%;background:#111;display:flex;align-items:center;justify-content:center;overflow:hidden;}}video{{max-width:100%;max-height:100%;width:100%;height:100%;object-fit:contain;background:#000;outline:none;}}audio{{width:min(520px,90%);outline:none;}}</style></head><body>{tag}</body></html>"
    )
}

#[derive(Debug, PartialEq, Eq)]
enum ParsedRange {
    Range(u64, u64),
    Unsatisfiable,
}

fn parse_byte_range(header: &str, total: u64) -> Option<ParsedRange> {
    if total == 0 {
        return Some(ParsedRange::Unsatisfiable);
    }
    let spec = header.trim().strip_prefix("bytes=")?;
    let first = spec.split(',').next()?.trim();
    let (start_str, end_str) = first.split_once('-')?;
    if start_str.is_empty() {
        let suffix: u64 = end_str.trim().parse().ok()?;
        if suffix == 0 {
            return Some(ParsedRange::Unsatisfiable);
        }
        let start = total.saturating_sub(suffix);
        return Some(ParsedRange::Range(start, total - 1));
    }
    let start: u64 = start_str.trim().parse().ok()?;
    if start >= total {
        return Some(ParsedRange::Unsatisfiable);
    }
    let end = if end_str.trim().is_empty() {
        total - 1
    } else {
        let parsed: u64 = end_str.trim().parse().ok()?;
        if parsed < start {
            return Some(ParsedRange::Unsatisfiable);
        }
        parsed.min(total - 1)
    };
    Some(ParsedRange::Range(start, end))
}

async fn handle_connection(
    mut stream: TcpStream,
    server: Arc<MediaServer>,
    server_cancel: CancellationToken,
) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(1024);
    let mut byte = [0u8; 512];
    let head = tokio::time::timeout(HEADER_TIMEOUT, async {
        loop {
            let n = stream.read(&mut byte).await?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "eof",
                ));
            }
            buf.extend_from_slice(&byte[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
            if buf.len() > MAX_REQUEST_HEAD_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "request headers too large",
                ));
            }
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    })
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "header timeout"))??;

    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("").split('?').next().unwrap_or("");
    if method != "GET" && method != "HEAD" {
        return write_status(&mut stream, "405 Method Not Allowed", b"").await;
    }

    let mut range_header = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("range")
        {
            range_header = Some(v.trim().to_owned());
        }
    }

    let Some(rest) = path.strip_prefix("/m/") else {
        return write_status(&mut stream, "404 Not Found", b"").await;
    };
    let Some((token, resource)) = rest.split_once('/') else {
        return write_status(&mut stream, "404 Not Found", b"").await;
    };
    let Some(entry) = server.get(token) else {
        return write_status(&mut stream, "404 Not Found", b"").await;
    };

    if resource == "index.html" {
        let html = player_html(&entry.mime_type);
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nContent-Security-Policy: {MEDIA_VIEWER_CSP}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            html.len()
        );
        stream.write_all(resp.as_bytes()).await?;
        if method == "GET" {
            stream.write_all(html.as_bytes()).await?;
        }
        return Ok(());
    }

    if resource != "stream" {
        return write_status(&mut stream, "404 Not Found", b"").await;
    }

    let total = entry.total_bytes;
    let (status_line, start, end) = match range_header.as_deref() {
        Some(hdr) => match parse_byte_range(hdr, total) {
            Some(ParsedRange::Range(s, e)) => ("206 Partial Content", s, e),
            Some(ParsedRange::Unsatisfiable) => {
                let resp = format!(
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                stream.write_all(resp.as_bytes()).await?;
                return Ok(());
            }
            None => ("200 OK", 0, total - 1),
        },
        None => ("200 OK", 0, total - 1),
    };

    let content_len = end - start + 1;
    let mut header = format!(
        "HTTP/1.1 {status_line}\r\nContent-Type: {}\r\nAccept-Ranges: bytes\r\nContent-Length: {content_len}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        entry.mime_type
    );
    if status_line.starts_with("206") {
        header.push_str(&format!("Content-Range: bytes {start}-{end}/{total}\r\n"));
    }
    header.push_str("\r\n");
    stream.write_all(header.as_bytes()).await?;
    if method == "HEAD" {
        return Ok(());
    }

    let mut cursor = start;
    while cursor <= end {
        let want = end - cursor + 1;
        let chunk = tokio::select! {
            biased;
            _ = server_cancel.cancelled() => return Ok(()),
            _ = entry.cancel.cancelled() => return Ok(()),
            res = read_chunk(&entry, cursor, want) => match res {
                Ok(bytes) if !bytes.is_empty() => bytes,
                _ => return Ok(()),
            },
        };
        let take = chunk
            .len()
            .min(usize::try_from(want).unwrap_or(chunk.len()));
        tokio::select! {
            biased;
            _ = server_cancel.cancelled() => return Ok(()),
            _ = entry.cancel.cancelled() => return Ok(()),
            res = stream.write_all(&chunk[..take]) => res?,
        }
        cursor += take as u64;
    }
    Ok(())
}

async fn read_chunk(entry: &MediaEntry, offset: u64, want: u64) -> Result<Vec<u8>, String> {
    match &entry.source {
        MediaSource::File {
            session_id,
            path,
            version,
        } => {
            let client = entry.client.as_ref().ok_or("missing client")?;
            let limit = usize::try_from(want.min(FILE_RANGE_CHUNK as u64))
                .unwrap_or(FILE_RANGE_CHUNK)
                .max(1);
            let page = client
                .query(
                    "agent",
                    "readFileRange",
                    json!({
                        "sessionId": session_id,
                        "path": path,
                        "offset": offset,
                        "limit": limit,
                        "expectedVersion": version,
                    }),
                )
                .await?;
            if page["kind"] != "ready" {
                return Err("media file changed or unavailable".into());
            }
            let b64 = page["dataBase64"]
                .as_str()
                .ok_or("missing range chunk data")?;
            STANDARD.decode(b64).map_err(|e| e.to_string())
        }
        MediaSource::Attachment { session_id, source } => {
            let client = entry.client.as_ref().ok_or("missing client")?;
            let page = client
                .query(
                    "agent",
                    "attachmentImage",
                    json!({
                        "sessionId": session_id,
                        "source": source,
                        "offset": offset,
                    }),
                )
                .await?;
            if page["kind"] != "ready" {
                return Err("media attachment unavailable".into());
            }
            let b64 = page["data"].as_str().ok_or("missing attachment chunk")?;
            let decoded = STANDARD.decode(b64).map_err(|e| e.to_string())?;
            let limit = usize::try_from(want.min(ATTACHMENT_CHUNK)).unwrap_or(decoded.len());
            Ok(decoded[..decoded.len().min(limit)].to_vec())
        }
        #[cfg(test)]
        MediaSource::Memory { bytes } => {
            let start = usize::try_from(offset).map_err(|e| e.to_string())?;
            let len = usize::try_from(want.min(64 * 1024)).unwrap_or(64 * 1024);
            let end = (start + len).min(bytes.len());
            Ok(bytes[start..end].to_vec())
        }
    }
}

async fn write_status(stream: &mut TcpStream, status: &str, body: &[u8]) -> std::io::Result<()> {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(resp.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_byte_range_handles_closed_open_suffix_and_unsatisfiable() {
        assert_eq!(
            parse_byte_range("bytes=0-9", 100),
            Some(ParsedRange::Range(0, 9))
        );
        assert_eq!(
            parse_byte_range("bytes=50-", 100),
            Some(ParsedRange::Range(50, 99))
        );
        assert_eq!(
            parse_byte_range("bytes=90-500", 100),
            Some(ParsedRange::Range(90, 99))
        );
        assert_eq!(
            parse_byte_range("bytes=-10", 100),
            Some(ParsedRange::Range(90, 99))
        );
        assert_eq!(
            parse_byte_range("bytes=100-110", 100),
            Some(ParsedRange::Unsatisfiable)
        );
        assert_eq!(
            parse_byte_range("bytes=20-10", 100),
            Some(ParsedRange::Unsatisfiable)
        );
        assert_eq!(
            parse_byte_range("bytes=-0", 100),
            Some(ParsedRange::Unsatisfiable)
        );
    }

    async fn http_get(port: u16, req: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        String::from_utf8_lossy(&out).into_owned()
    }

    #[tokio::test]
    async fn loopback_media_server_streams_206_ranges_and_revokes_on_close() {
        let (server, listener) = MediaServer::bind().await.unwrap();
        let port = server.port;
        let cancel = CancellationToken::new();
        let task = tokio::spawn(server.clone().serve(listener, cancel.clone()));

        let payload: Vec<u8> = (0..100u8).collect();
        let token = "tok123".to_owned();
        server.entries.lock().unwrap().insert(
            token.clone(),
            Arc::new(MediaEntry {
                client: None,
                source: MediaSource::Memory {
                    bytes: Arc::new(payload),
                },
                mime_type: "video/quicktime".into(),
                total_bytes: 100,
                cancel: CancellationToken::new(),
            }),
        );

        let html = http_get(
            port,
            &format!("GET /m/{token}/index.html HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        )
        .await;
        assert!(html.starts_with("HTTP/1.1 200 OK"));
        assert!(html.contains("<video controls preload=\"metadata\""));
        assert!(html.contains("<source src=\"./stream\">"));
        assert!(!html.contains("autoplay"));

        let head = http_get(
            port,
            &format!("HEAD /m/{token}/stream HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        )
        .await;
        assert!(head.starts_with("HTTP/1.1 200 OK"));
        assert!(head.contains("Accept-Ranges: bytes"));
        assert!(head.contains("Content-Type: video/quicktime"));
        assert!(head.contains("Content-Length: 100"));

        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(
            format!(
                "GET /m/{token}/stream HTTP/1.1\r\nHost: 127.0.0.1\r\nRange: bytes=10-19\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut raw = Vec::new();
        s.read_to_end(&mut raw).await.unwrap();
        let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let resp_head = String::from_utf8_lossy(&raw[..split]);
        assert!(resp_head.starts_with("HTTP/1.1 206 Partial Content"));
        assert!(resp_head.contains("Content-Range: bytes 10-19/100"));
        assert!(resp_head.contains("Content-Length: 10"));
        assert_eq!(&raw[split + 4..], &(10..20u8).collect::<Vec<_>>());

        server.close(&token);
        let gone = http_get(
            port,
            &format!("GET /m/{token}/stream HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        )
        .await;
        assert!(gone.starts_with("HTTP/1.1 404 Not Found"));

        cancel.cancel();
        task.await.unwrap();
    }
}
