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

use crate::{ModelError, RequestCompression};
use maka_capabilities::http;
use std::collections::BTreeMap;

pub(super) fn apply_header(
    headers: &mut BTreeMap<String, String>,
    compression: RequestCompression,
) -> Result<(), ModelError> {
    let Some(encoding) = compression.header_value() else {
        return Ok(());
    };
    if let Some((_, existing)) = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-encoding"))
    {
        if !existing.trim().eq_ignore_ascii_case(encoding) {
            return Err(ModelError::Adapter(format!(
                "Custom request header conflicts with request compression: content-encoding (expected {encoding})"
            )));
        }
        return Ok(());
    }
    headers.insert("content-encoding".into(), encoding.into());
    Ok(())
}

pub(super) fn encode_body(
    body: http::RequestBody,
    compression: RequestCompression,
) -> http::RequestBody {
    match compression {
        RequestCompression::None => body,
        RequestCompression::Zstd => maka_providers::compression::zstd_request_body(body),
    }
}

pub(super) fn unsupported_encoding_error(
    compression: RequestCompression,
    status: u16,
    body: &[u8],
) -> Option<ModelError> {
    if compression != RequestCompression::Zstd || status != 415 {
        return None;
    }
    let base = "disable request compression for this connection";
    let detail = super::error::http_error(status, body).message.or_else(|| {
        std::str::from_utf8(body)
            .ok()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    });
    let message = match detail {
        Some(detail) => format!("{base}: {detail}"),
        None => base.to_owned(),
    };
    Some(ModelError::RequestEncodingRejected {
        encoding: "zstd".into(),
        status: 415,
        message: Some(message),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use futures_util::future::BoxFuture;
    use maka_capabilities::http::Bytes;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio_util::sync::CancellationToken;

    struct CountingCleanup(Arc<AtomicUsize>);

    impl http::UploadCleanup for CountingCleanup {
        fn close(&self) -> BoxFuture<'_, Result<(), http::Error>> {
            let count = self.0.clone();
            Box::pin(async move {
                count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        }
    }

    async fn collect(body: http::RequestBody) -> Vec<u8> {
        let mut stream = body.into_stream();
        let mut out = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.expect("compressed chunk");
            assert!(chunk.len() <= 16 * 1024);
            out.extend_from_slice(&chunk);
        }
        out
    }

    #[tokio::test]
    async fn streaming_zstd_roundtrips_large_multi_chunk_body_and_preserves_replay_and_cleanup() {
        let chunks: Vec<Bytes> = (0..12)
            .map(|i| Bytes::from(format!("chunk-{i:02}:{}", "abcd1234efgh5678".repeat(512))))
            .collect();
        let expected: Vec<u8> = chunks.iter().flat_map(|c| c.iter().copied()).collect();
        assert!(expected.len() > 64 * 1024);

        let closed = Arc::new(AtomicUsize::new(0));
        let cleanup: Arc<dyn http::UploadCleanup> = Arc::new(CountingCleanup(closed.clone()));
        let total_len = expected.len() as u64;
        let source_chunks = chunks.clone();
        let source_cleanup = cleanup.clone();
        let raw = http::RequestBody::replayable(move || {
            let items: Vec<Result<Bytes, http::Error>> =
                source_chunks.iter().cloned().map(Ok).collect();
            http::RequestBody::with_length(futures_util::stream::iter(items), total_len)
                .with_cleanup(source_cleanup.clone())
        });
        assert_eq!(raw.length(), Some(total_len));

        let encoded = encode_body(raw, RequestCompression::Zstd);
        assert_eq!(encoded.length(), None);
        let attached_cleanup = encoded.cleanup().expect("cleanup preserved");
        let replay = encoded.replay_source().expect("replay preserved");

        let compressed_first = collect(encoded).await;
        let decompressed_first =
            zstd::stream::decode_all(compressed_first.as_slice()).expect("valid zstd stream");
        assert_eq!(decompressed_first, expected);

        let replayed = replay
            .open(CancellationToken::new())
            .await
            .expect("reopen replay");
        assert_eq!(replayed.length(), None);
        let replayed_cleanup = replayed.cleanup().expect("replayed cleanup preserved");
        let compressed_second = collect(replayed).await;
        let decompressed_second =
            zstd::stream::decode_all(compressed_second.as_slice()).expect("valid replayed zstd");
        assert_eq!(decompressed_second, expected);

        attached_cleanup.close().await.unwrap();
        replayed_cleanup.close().await.unwrap();
        assert_eq!(closed.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn apply_header_detects_conflicts_and_sets_zstd() {
        let mut headers = BTreeMap::new();
        apply_header(&mut headers, RequestCompression::None).unwrap();
        assert!(!headers.contains_key("content-encoding"));

        apply_header(&mut headers, RequestCompression::Zstd).unwrap();
        assert_eq!(
            headers.get("content-encoding").map(String::as_str),
            Some("zstd")
        );

        let mut same_case = BTreeMap::from([("Content-Encoding".into(), "ZSTD".into())]);
        apply_header(&mut same_case, RequestCompression::Zstd).unwrap();

        let mut conflict = BTreeMap::from([("Content-Encoding".into(), "secret-gzip-val".into())]);
        let err = apply_header(&mut conflict, RequestCompression::Zstd).unwrap_err();
        match err {
            ModelError::Adapter(message) => {
                assert!(message.contains("content-encoding"));
                assert!(
                    !message.contains("secret-gzip-val"),
                    "header conflict diagnostic must not echo custom header values: {message}"
                );
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn unsupported_encoding_error_only_triggers_for_zstd_415() {
        assert!(unsupported_encoding_error(RequestCompression::None, 415, b"nope").is_none());
        assert!(unsupported_encoding_error(RequestCompression::Zstd, 400, b"bad").is_none());
        let err = unsupported_encoding_error(
            RequestCompression::Zstd,
            415,
            br#"{"error":{"message":"zstd not supported"}}"#,
        )
        .expect("415 error");
        match err {
            ModelError::RequestEncodingRejected {
                encoding,
                status,
                message,
            } => {
                assert_eq!(encoding, "zstd");
                assert_eq!(status, 415);
                let msg = message.expect("message");
                assert!(msg.contains("disable request compression"));
                assert!(msg.contains("zstd not supported"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }
}
