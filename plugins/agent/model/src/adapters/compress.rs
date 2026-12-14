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
