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

use crate::Error;
use bytes::{Bytes, BytesMut};
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use reqwest::header::{self, HeaderMap};
use std::io;
use tokio_tungstenite::tungstenite::error::{CapacityError, Error as WsError};

pub const OFFER_HEADER: &str = "permessage-deflate; client_no_context_takeover; server_no_context_takeover; client_max_window_bits";
pub const MIN_COMPRESS_BYTES: usize = 256;

const EXTENSION_NAME: &str = "permessage-deflate";
const DEFAULT_WINDOW_BITS: u8 = 15;
const MIN_ZLIB_WINDOW_BITS: u8 = 9;
const TAIL: [u8; 4] = [0x00, 0x00, 0xff, 0xff];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeflateConfig {
    pub client_no_context_takeover: bool,
    pub server_no_context_takeover: bool,
    pub client_max_window_bits: u8,
    pub server_max_window_bits: u8,
}

impl Default for DeflateConfig {
    fn default() -> Self {
        Self {
            client_no_context_takeover: false,
            server_no_context_takeover: false,
            client_max_window_bits: DEFAULT_WINDOW_BITS,
            server_max_window_bits: DEFAULT_WINDOW_BITS,
        }
    }
}

pub fn parse_negotiated_extensions(headers: &HeaderMap) -> Result<Option<DeflateConfig>, Error> {
    let mut saw_header = false;
    let mut negotiated: Option<DeflateConfig> = None;
    for raw in headers.get_all(header::SEC_WEBSOCKET_EXTENSIONS) {
        saw_header = true;
        let value = raw.to_str().map_err(|_| Error::InvalidUpgrade)?;
        if value.trim().is_empty() {
            return Err(Error::InvalidUpgrade);
        }
        for element in split_outside_quotes(value, ',')? {
            let trimmed = element.trim();
            if trimmed.is_empty() || negotiated.is_some() {
                return Err(Error::InvalidUpgrade);
            }
            negotiated = Some(parse_permessage_deflate(trimmed)?);
        }
    }
    if saw_header && negotiated.is_none() {
        return Err(Error::InvalidUpgrade);
    }
    Ok(negotiated)
}

fn parse_permessage_deflate(element: &str) -> Result<DeflateConfig, Error> {
    let mut parts = split_outside_quotes(element, ';')?.into_iter();
    let Some(name) = parts.next() else {
        return Err(Error::InvalidUpgrade);
    };
    if !name.trim().eq_ignore_ascii_case(EXTENSION_NAME) {
        return Err(Error::InvalidUpgrade);
    }

    let mut config = DeflateConfig::default();
    let mut seen_client_no_ctx = false;
    let mut seen_server_no_ctx = false;
    let mut seen_client_bits = false;
    let mut seen_server_bits = false;

    for param in parts {
        let param = param.trim();
        if param.is_empty() {
            return Err(Error::InvalidUpgrade);
        }
        let (key, value) = match param.split_once('=') {
            Some((key, value)) => (key.trim(), Some(value.trim())),
            None => (param, None),
        };
        if key.eq_ignore_ascii_case("client_no_context_takeover") {
            if seen_client_no_ctx || value.is_some() {
                return Err(Error::InvalidUpgrade);
            }
            seen_client_no_ctx = true;
            config.client_no_context_takeover = true;
        } else if key.eq_ignore_ascii_case("server_no_context_takeover") {
            if seen_server_no_ctx || value.is_some() {
                return Err(Error::InvalidUpgrade);
            }
            seen_server_no_ctx = true;
            config.server_no_context_takeover = true;
        } else if key.eq_ignore_ascii_case("client_max_window_bits") {
            if seen_client_bits {
                return Err(Error::InvalidUpgrade);
            }
            seen_client_bits = true;
            config.client_max_window_bits = parse_window_bits(value)?;
        } else if key.eq_ignore_ascii_case("server_max_window_bits") {
            if seen_server_bits {
                return Err(Error::InvalidUpgrade);
            }
            seen_server_bits = true;
            config.server_max_window_bits = parse_window_bits(value)?;
        } else {
            return Err(Error::InvalidUpgrade);
        }
    }

    Ok(config)
}

fn parse_window_bits(raw: Option<&str>) -> Result<u8, Error> {
    let raw = raw.ok_or(Error::InvalidUpgrade)?;
    let unquoted = if raw.starts_with('"') {
        if raw.len() < 2 || !raw.ends_with('"') {
            return Err(Error::InvalidUpgrade);
        }
        &raw[1..raw.len() - 1]
    } else {
        raw
    };
    if unquoted.is_empty()
        || (unquoted.len() > 1 && unquoted.starts_with('0'))
        || !unquoted.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(Error::InvalidUpgrade);
    }
    let bits: u8 = unquoted.parse().map_err(|_| Error::InvalidUpgrade)?;
    if !(8..=15).contains(&bits) {
        return Err(Error::InvalidUpgrade);
    }
    Ok(bits)
}

fn split_outside_quotes(input: &str, delimiter: char) -> Result<Vec<&str>, Error> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in input.char_indices() {
        if in_quotes {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quotes = false;
            }
        } else if ch == '"' {
            in_quotes = true;
        } else if ch == delimiter {
            parts.push(&input[start..idx]);
            start = idx + ch.len_utf8();
        }
    }
    if in_quotes {
        return Err(Error::InvalidUpgrade);
    }
    parts.push(&input[start..]);
    Ok(parts)
}

fn invalid_data(message: &'static str) -> WsError {
    WsError::Io(io::Error::new(io::ErrorKind::InvalidData, message))
}

pub struct DeflateCompressor {
    // zlib-rs raw deflate requires window_bits in 9..=15. If a peer demands
    // client_max_window_bits=8, skip outbound compression rather than emit
    // back-references that exceed an 8-bit window.
    compress: Option<Compress>,
    no_context_takeover: bool,
}

impl DeflateCompressor {
    pub fn new(config: DeflateConfig) -> Self {
        let compress = (config.client_max_window_bits >= MIN_ZLIB_WINDOW_BITS).then(|| {
            Compress::new_with_window_bits(
                Compression::default(),
                false,
                config.client_max_window_bits,
            )
        });
        Self {
            compress,
            no_context_takeover: config.client_no_context_takeover,
        }
    }

    pub fn can_compress(&self) -> bool {
        self.compress.is_some()
    }

    pub fn push(&mut self, input: &[u8], out: &mut BytesMut) -> Result<(), WsError> {
        let Some(compress) = self.compress.as_mut() else {
            return Err(invalid_data("outbound deflate compressor unavailable"));
        };
        if input.is_empty() {
            return Ok(());
        }
        let mut scratch = [0u8; 4096];
        let mut offset = 0;
        loop {
            let before_in = compress.total_in();
            let before_out = compress.total_out();
            let status = compress
                .compress(&input[offset..], &mut scratch, FlushCompress::None)
                .map_err(|_| invalid_data("permessage-deflate compression failed"))?;
            let consumed = (compress.total_in() - before_in) as usize;
            let written = (compress.total_out() - before_out) as usize;
            offset += consumed;
            if written > 0 {
                out.extend_from_slice(&scratch[..written]);
            }
            match status {
                Status::Ok if offset == input.len() && written < scratch.len() => break,
                Status::Ok | Status::BufError if consumed == 0 && written == 0 => break,
                Status::StreamEnd => break,
                _ => {}
            }
        }
        if offset != input.len() {
            return Err(invalid_data(
                "permessage-deflate compressor did not consume full input",
            ));
        }
        Ok(())
    }

    pub fn finish(&mut self, out: &mut BytesMut) -> Result<(), WsError> {
        let Some(compress) = self.compress.as_mut() else {
            return Err(invalid_data("outbound deflate compressor unavailable"));
        };
        let mut scratch = [0u8; 4096];
        loop {
            let before_out = compress.total_out();
            let status = compress
                .compress(&[], &mut scratch, FlushCompress::Sync)
                .map_err(|_| invalid_data("permessage-deflate sync flush failed"))?;
            let written = (compress.total_out() - before_out) as usize;
            if written > 0 {
                out.extend_from_slice(&scratch[..written]);
            }
            match status {
                Status::Ok if written < scratch.len() => break,
                Status::BufError if written == 0 => break,
                Status::StreamEnd => break,
                _ => {}
            }
        }
        if !out.ends_with(&TAIL) {
            return Err(invalid_data(
                "permessage-deflate output missing sync-flush trailer",
            ));
        }
        out.truncate(out.len() - TAIL.len());
        if self.no_context_takeover {
            compress.reset();
        }
        Ok(())
    }

    pub fn compress_message(&mut self, input: &[u8]) -> Result<Bytes, WsError> {
        let mut out = BytesMut::new();
        self.push(input, &mut out)?;
        self.finish(&mut out)?;
        Ok(out.freeze())
    }
}

pub(super) struct DeflateDecompressor {
    decompress: Decompress,
    no_context_takeover: bool,
    stream_ended: bool,
    saw_input: bool,
}

impl DeflateDecompressor {
    pub(super) fn new(config: DeflateConfig) -> Self {
        // RFC 7692 §7.1.2.1: a 9-bit inflate window is a strict superset of an
        // 8-bit window and satisfies zlib-rs's 9..=15 raw inflate constraint.
        let window_bits = config.server_max_window_bits.max(MIN_ZLIB_WINDOW_BITS);
        Self {
            decompress: Decompress::new_with_window_bits(false, window_bits),
            no_context_takeover: config.server_no_context_takeover,
            stream_ended: false,
            saw_input: false,
        }
    }

    pub(super) fn push(
        &mut self,
        chunk: &[u8],
        out: &mut Vec<u8>,
        max_bytes: usize,
    ) -> Result<(), WsError> {
        if chunk.is_empty() {
            return Ok(());
        }
        if self.stream_ended {
            return Err(invalid_data(
                "trailing bytes after completed deflate stream",
            ));
        }
        self.saw_input = true;
        let consumed = self.decompress_step(chunk, FlushDecompress::None, out, max_bytes)?;
        if consumed != chunk.len() {
            return Err(invalid_data("invalid permessage-deflate payload"));
        }
        Ok(())
    }

    pub(super) fn finish(&mut self, out: &mut Vec<u8>, max_bytes: usize) -> Result<(), WsError> {
        let saw_input = std::mem::replace(&mut self.saw_input, false);
        if !saw_input {
            self.stream_ended = false;
            return Err(invalid_data("empty permessage-deflate payload"));
        }
        if !self.stream_ended {
            let consumed = self.decompress_step(&TAIL, FlushDecompress::Sync, out, max_bytes)?;
            if !self.stream_ended && consumed != TAIL.len() {
                return Err(invalid_data("truncated permessage-deflate payload"));
            }
        }
        if self.no_context_takeover || self.stream_ended {
            self.decompress.reset(false);
        }
        self.stream_ended = false;
        Ok(())
    }

    fn decompress_step(
        &mut self,
        input: &[u8],
        flush: FlushDecompress,
        out: &mut Vec<u8>,
        max_bytes: usize,
    ) -> Result<usize, WsError> {
        let mut scratch = [0u8; 8192];
        let mut offset = 0;
        loop {
            let before_in = self.decompress.total_in();
            let before_out = self.decompress.total_out();
            let status = self
                .decompress
                .decompress(&input[offset..], &mut scratch, flush)
                .map_err(|_| invalid_data("invalid permessage-deflate payload"))?;
            let consumed = (self.decompress.total_in() - before_in) as usize;
            let written = (self.decompress.total_out() - before_out) as usize;
            offset += consumed;
            if written > 0 {
                let new_len = out.len().saturating_add(written);
                if new_len > max_bytes {
                    return Err(WsError::Capacity(CapacityError::MessageTooLong {
                        size: new_len,
                        max_size: max_bytes,
                    }));
                }
                out.extend_from_slice(&scratch[..written]);
            }
            match status {
                Status::StreamEnd => {
                    self.stream_ended = true;
                    break;
                }
                Status::Ok | Status::BufError if consumed == 0 && written == 0 => break,
                Status::Ok if offset == input.len() && written < scratch.len() => break,
                _ => {}
            }
        }
        Ok(offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    #[test]
    fn parses_negotiated_permessage_deflate_variants() {
        let empty = HeaderMap::new();
        assert_eq!(parse_negotiated_extensions(&empty).unwrap(), None);

        let mut headers = HeaderMap::new();
        headers.insert(
            header::SEC_WEBSOCKET_EXTENSIONS,
            HeaderValue::from_static(
                "permessage-deflate; client_no_context_takeover; server_no_context_takeover",
            ),
        );
        assert_eq!(
            parse_negotiated_extensions(&headers).unwrap(),
            Some(DeflateConfig {
                client_no_context_takeover: true,
                server_no_context_takeover: true,
                client_max_window_bits: 15,
                server_max_window_bits: 15,
            })
        );

        let mut custom = HeaderMap::new();
        custom.insert(
            header::SEC_WEBSOCKET_EXTENSIONS,
            HeaderValue::from_static(
                r#"PerMessage-Deflate; Client_No_Context_Takeover; Server_Max_Window_Bits="12"; Client_Max_Window_Bits=10"#,
            ),
        );
        assert_eq!(
            parse_negotiated_extensions(&custom).unwrap(),
            Some(DeflateConfig {
                client_no_context_takeover: true,
                server_no_context_takeover: false,
                client_max_window_bits: 10,
                server_max_window_bits: 12,
            })
        );
    }

    #[test]
    fn rejects_invalid_or_unknown_extensions() {
        for value in [
            "",
            "   ",
            ",",
            "permessage-deflate, ",
            "unknown-ext",
            "permessage-deflate, permessage-deflate",
            "permessage-deflate; client_no_context_takeover=1",
            "permessage-deflate; server_no_context_takeover=true",
            "permessage-deflate; server_max_window_bits=7",
            "permessage-deflate; server_max_window_bits=16",
            "permessage-deflate; server_max_window_bits=09",
            "permessage-deflate; client_max_window_bits",
            "permessage-deflate; bogus=1",
            "permessage-deflate; client_no_context_takeover; client_no_context_takeover",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(
                header::SEC_WEBSOCKET_EXTENSIONS,
                HeaderValue::from_str(value).unwrap(),
            );
            assert!(
                parse_negotiated_extensions(&headers).is_err(),
                "expected error for header: {value}"
            );
        }
    }

    #[test]
    fn roundtrips_and_enforces_decompression_limit() {
        let config = DeflateConfig {
            client_no_context_takeover: true,
            server_no_context_takeover: true,
            client_max_window_bits: 15,
            server_max_window_bits: 15,
        };
        let mut compressor = DeflateCompressor::new(config);
        let mut decompressor = DeflateDecompressor::new(config);

        let payload = "repeated-json-context-payload-".repeat(2048);
        let compressed = compressor.compress_message(payload.as_bytes()).unwrap();
        assert!(
            compressed.len() * 10 < payload.len(),
            "expected >10x compression, raw={}, compressed={}",
            payload.len(),
            compressed.len()
        );

        let mut out = Vec::new();
        decompressor
            .push(&compressed, &mut out, payload.len())
            .unwrap();
        decompressor.finish(&mut out, payload.len()).unwrap();
        assert_eq!(out, payload.as_bytes());

        let mut limited = Vec::new();
        let err = decompressor
            .push(&compressed, &mut limited, 1024)
            .and_then(|()| decompressor.finish(&mut limited, 1024))
            .unwrap_err();
        assert!(matches!(
            err,
            WsError::Capacity(CapacityError::MessageTooLong { max_size: 1024, .. })
        ));
    }

    #[test]
    fn rejects_empty_compressed_payload_and_accepts_valid_empty_deflate_block() {
        let config = DeflateConfig {
            client_no_context_takeover: false,
            server_no_context_takeover: false,
            client_max_window_bits: 15,
            server_max_window_bits: 15,
        };
        let mut decompressor = DeflateDecompressor::new(config);

        let mut out = Vec::new();
        decompressor.push(&[], &mut out, 1024).unwrap();
        let err = decompressor.finish(&mut out, 1024).unwrap_err();
        assert!(matches!(
            err,
            WsError::Io(ref io) if io.kind() == io::ErrorKind::InvalidData
        ));

        // RFC 7692 valid empty compressed message (single 0x00 stored-block prefix).
        let mut empty_out = Vec::new();
        decompressor.push(&[0x00], &mut empty_out, 1024).unwrap();
        decompressor.finish(&mut empty_out, 1024).unwrap();
        assert!(empty_out.is_empty());
    }
}
