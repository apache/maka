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

use maka_agent_ports::provider::{Context, Error};
use maka_capabilities::http;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::time::Duration;

fn parse_retry_after(headers: &[(String, Vec<u8>)]) -> Option<Duration> {
    headers.iter().find_map(|(name, value)| {
        if !name.eq_ignore_ascii_case("retry-after") {
            return None;
        }
        let text = std::str::from_utf8(value).ok()?.trim();
        if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        Some(Duration::from_secs(text.parse::<u64>().unwrap_or(u64::MAX)))
    })
}

pub(crate) fn bearer(key: &str) -> BTreeMap<String, String> {
    BTreeMap::from([("authorization".into(), format!("Bearer {key}"))])
}

pub(crate) async fn get_json<T: DeserializeOwned>(
    context: &Context,
    url: String,
    headers: BTreeMap<String, String>,
) -> Result<T, Error> {
    request_json(
        context,
        http::Request {
            url,
            method: maka_plugin_core::http::Method::Get,
            headers: headers.into_iter().collect(),
            body: Default::default(),
        },
    )
    .await
}

pub(crate) async fn request_json<T: DeserializeOwned>(
    context: &Context,
    mut request: http::Request,
) -> Result<T, Error> {
    const MAX_BYTES: usize = 1024 * 1024;
    request
        .headers
        .retain(|(name, _)| !name.eq_ignore_ascii_case("accept"));
    request
        .headers
        .push(("accept".into(), "application/json".into()));
    let response = context
        .transport
        .request(request, context.cancellation.clone())
        .await
        .map_err(|_| Error::Transport("usage request failed".into()))?;
    let result = async {
        match response.head.status {
            200..=299 => {}
            401 => return Err(Error::AuthenticationRequired),
            429 => {
                return Err(Error::RateLimited {
                    retry_after: parse_retry_after(&response.head.headers),
                });
            }
            status => return Err(Error::Http(status)),
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .body
            .next()
            .await
            .map_err(|_| Error::Transport("usage response read failed".into()))?
        {
            if bytes.len() + chunk.len() > MAX_BYTES {
                return Err(Error::Invalid("usage response is too large".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| Error::Invalid("invalid usage response".into()))
    }
    .await;
    response.body.cancel();
    response
        .body
        .close()
        .await
        .map_err(|_| Error::Transport("usage request cleanup failed".into()))?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_retry_after_handles_seconds_saturation_and_invalid_values() {
        let hdr = |k: &str, v: &str| vec![(k.into(), v.as_bytes().to_vec())];
        for (headers, expected) in [
            (hdr("Retry-After", " 600 "), Some(Duration::from_secs(600))),
            (hdr("retry-after", "7200"), Some(Duration::from_secs(7200))),
            (
                hdr("RETRY-AFTER", "99999999999999999999999"),
                Some(Duration::from_secs(u64::MAX)),
            ),
            (hdr("Retry-After", "0"), Some(Duration::ZERO)),
            (vec![], None),
            (hdr("Retry-After", ""), None),
            (hdr("Retry-After", "-5"), None),
            (hdr("Retry-After", "+60"), None),
            (hdr("Retry-After", "Wed, 21 Oct 2015 07:28:00 GMT"), None),
        ] {
            assert_eq!(parse_retry_after(&headers), expected);
        }
    }
}
