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

use maka_capabilities::http;

pub(super) fn at(head: &http::Head) -> Option<u64> {
    at_headers(head.headers.iter().filter_map(|(key, value)| {
        std::str::from_utf8(value)
            .ok()
            .map(|value| (key.as_str(), value))
    }))
}

pub(super) fn at_headers<'a>(headers: impl IntoIterator<Item = (&'a str, &'a str)>) -> Option<u64> {
    parse_headers(headers, jiff::Timestamp::now().as_millisecond())
}

fn parse_headers<'a>(
    headers: impl IntoIterator<Item = (&'a str, &'a str)>,
    now_ms: i64,
) -> Option<u64> {
    let mut retry_after_ms = None;
    let mut retry_after = None;
    for (key, value) in headers {
        if retry_after_ms.is_none() && key.eq_ignore_ascii_case("retry-after-ms") {
            retry_after_ms = Some(value);
        } else if retry_after.is_none() && key.eq_ignore_ascii_case("retry-after") {
            retry_after = Some(value);
        }
    }
    let positive = |delay: f64| {
        (delay.is_finite() && delay >= 0.0)
            .then_some((now_ms.max(0) as u64).saturating_add(delay.ceil() as u64))
    };
    retry_after_ms
        .and_then(|value| value.parse().ok())
        .and_then(positive)
        .or_else(|| {
            let value = retry_after?;
            if let Ok(seconds) = value.parse::<f64>() {
                positive(seconds * 1000.0)
            } else {
                let reset_ms = jiff::fmt::rfc2822::parse(value)
                    .ok()?
                    .timestamp()
                    .as_millisecond();
                u64::try_from(reset_ms).ok()
            }
        })
}

#[cfg(test)]
mod tests {
    use super::parse_headers;

    #[test]
    fn parse_headers_prefers_retry_after_ms_and_supports_seconds_case_insensitively() {
        assert_eq!(
            parse_headers([("Retry-After", "5"), ("Retry-After-Ms", "250")], 1_000),
            Some(1_250)
        );
        assert_eq!(parse_headers([("RETRY-AFTER", "2.5")], 1_000), Some(3_500));
        assert_eq!(parse_headers([("x-other", "1")], 1_000), None);
    }
}
