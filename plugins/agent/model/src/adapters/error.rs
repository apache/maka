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

mod overflow;

use crate::{ModelError, ProviderFailure, ProviderFailureReason};
use maka_provider_protocol::output::ProviderError;
use serde_json::Value;

#[derive(Clone, Copy, Default)]
pub(super) enum QuotaScope {
    #[default]
    Generic,
    Zai,
}
impl QuotaScope {
    pub fn endpoint(endpoint: &str) -> Self {
        match reqwest::Url::parse(endpoint)
            .ok()
            .as_ref()
            .and_then(|url| url.host_str())
        {
            Some("api.z.ai" | "open.bigmodel.cn") => Self::Zai,
            _ => Self::Generic,
        }
    }
}

/// Tells the model why the provider didn't return its response.
pub(super) fn withheld(raw_reason: &str, refused: bool) -> String {
    if refused {
        format!("the model provider refused to return this response ({raw_reason})")
    } else {
        format!(
            "the model provider ended this response with an unrecognized finish reason ({raw_reason})"
        )
    }
}

#[derive(Default)]
pub(super) struct Evidence {
    pub quota_scope: QuotaScope,
    pub observed: bool,
    pub retry_at_unix_ms: Option<u64>,
    pub unsafe_replay: bool,
}
impl Evidence {
    pub fn interrupted(
        &self,
        reason: ProviderFailureReason,
        message: impl Into<String>,
    ) -> ModelError {
        ModelError::Provider(ProviderFailure::new(
            reason,
            message,
            !self.unsafe_replay,
            self.retry_at_unix_ms,
        ))
    }
    pub fn transport(&self, error: ModelError) -> ModelError {
        match error {
            ModelError::Provider(failure) => {
                ModelError::Provider(failure.restrict_replay(!self.unsafe_replay))
            }
            error => error,
        }
    }
    pub fn provider(&self, error: ProviderError, retry_at_unix_ms: Option<u64>) -> ModelError {
        if error
            .status
            .is_some_and(|status| !(100..600).contains(&status))
        {
            return ModelError::Adapter("invalid model HTTP failure status".into());
        }
        let records = [Some(&error.data), error.data.get("error")];
        let identifiers = overflow::identifiers(&error);
        let has = |values: &[&str]| identifiers.iter().any(|id| values.contains(&id.as_str()));
        // A ChatGPT plan that is used up. The error has the time of the reset in seconds.
        let used_up_plan = has(&["usage_limit_reached"]);
        let plan_reset = records
            .iter()
            .flatten()
            .filter(|_| used_up_plan)
            .find_map(|record| record.get("resets_at")?.as_u64())
            .map(|seconds| seconds.saturating_mul(1_000));
        let retry_at_unix_ms = retry_at_unix_ms.or(self.retry_at_unix_ms).max(plan_reset);
        if overflow::explicit(&error, &identifiers) {
            return ModelError::ContextOverflow {
                observed_output: self.observed,
            };
        }
        // Z.ai documents these string codes in its error envelope, most of them
        // under HTTP 429: https://docs.z.ai/api-reference/api-code
        let zai_codes: Vec<&str> = if matches!(self.quota_scope, QuotaScope::Zai) {
            records
                .iter()
                .flatten()
                .filter_map(|record| record.get("code").and_then(Value::as_str))
                .chain(error.code.as_ref().and_then(Value::as_str))
                .collect()
        } else {
            Vec::new()
        };
        let positive_quota = has(&[
            "insufficient_quota",
            "insufficient_balance",
            "freeusagelimiterror",
            "exceeded_current_quota_error",
            "usage_not_included",
            // https://developers.openai.com/api/docs/guides/error-codes
            "credit_balance_exhausted",
            "organization_spend_limit_exceeded",
            "project_spend_limit_exceeded",
            "api_key_spend_limit_exceeded",
            "organization_usage_limit_exceeded",
        ]) || zai_codes.iter().any(|code| {
            matches!(
                *code,
                "1113" | "1308" | "1310" | "1316" | "1317" | "1318" | "1319" | "1320" | "1321"
            )
        });
        // A plan without the model, an expired package, a key bound to other use or
        // a usage policy block: waiting does not change them.
        let plan_refused = zai_codes
            .iter()
            .any(|code| matches!(*code, "1309" | "1311" | "1313" | "1314" | "1315"));
        let permanent = matches!(error.status, Some(401 | 403))
            || (error.status == Some(402) && !positive_quota)
            || plan_refused
            || has(&[
                "authentication_error",
                "permission_error",
                "invalid_api_key",
            ]);
        // An error inside a stream has no status.
        let rate_limited = used_up_plan
            || error.status == Some(429)
            || identifiers.iter().any(|code| {
                code.contains("rate_limit")
                    || matches!(
                        code.as_str(),
                        // A stream reports OpenAI's code for HTTP 429 without a status.
                        "too_many_requests" | "throttlingexception" | "slow_down"
                    )
            });
        let unavailable = matches!(error.status, Some(408 | 500..=599))
            || has(&[
                "resource-exhausted",
                "server_error",
                "overloaded_error",
                "service_unavailable",
                // The same for HTTP 503.
                "server_is_overloaded",
            ]);
        if !permanent && !positive_quota && !rate_limited && !unavailable {
            if let Some(rejection) = image_rejection(&error, &identifiers, !self.unsafe_replay) {
                return rejection;
            }
            if overflow::rejected(&error, &identifiers) {
                return ModelError::ContextOverflow {
                    observed_output: self.observed,
                };
            }
        }
        let reason = if permanent {
            None
        } else if positive_quota || (used_up_plan && retry_at_unix_ms.is_none()) {
            Some(ProviderFailureReason::QuotaExhausted)
        } else if has(&["resource-exhausted"]) {
            Some(ProviderFailureReason::ProviderUnavailable)
        } else if rate_limited {
            Some(ProviderFailureReason::RateLimit)
        } else if unavailable || has(&["api_error"]) {
            Some(ProviderFailureReason::ProviderUnavailable)
        } else {
            None
        };
        if let Some(reason) = reason {
            return ModelError::Provider(
                ProviderFailure::new(
                    reason,
                    error
                        .message
                        .unwrap_or_else(|| provider_message(error.status)),
                    !self.unsafe_replay,
                    retry_at_unix_ms,
                )
                .with_diagnostic(
                    error.status,
                    error.code.as_ref().and_then(|code| match code {
                        Value::String(value) => Some(value.clone()),
                        Value::Number(value) => Some(value.to_string()),
                        _ => None,
                    }),
                ),
            );
        }
        if let Some(status) = error
            .status
            .filter(|s| (100..600).contains(s) && !(200..300).contains(s))
        {
            return ModelError::Http {
                status,
                message: error.message,
            };
        }
        ModelError::Adapter(
            error
                .message
                .unwrap_or_else(|| provider_message(error.status)),
        )
    }
}
fn image_rejection(
    error: &ProviderError,
    identifiers: &[String],
    replay_safe: bool,
) -> Option<ModelError> {
    let records = [Some(&error.data), error.data.get("error")];
    let explicit = identifiers.iter().any(|code| {
        matches!(
            code.as_str(),
            "invalid_image"
                | "invalid_image_format"
                | "invalid_image_url"
                | "invalid_base64_image"
                | "unsupported_image"
                | "unsupported_image_format"
                | "image_too_large"
                | "image_too_small"
                | "image_parse_error"
                | "image_size_exceeded"
                | "image_dimensions_exceeded"
        )
    });
    let message = error.message.as_deref().or_else(|| {
        records
            .iter()
            .flatten()
            .find_map(|record| record.get("message").and_then(Value::as_str))
    });
    let unsupported = error.status == Some(400)
        && message.is_some_and(|message| {
            let message = message.trim();
            message.eq_ignore_ascii_case("unsupported image")
                || message
                    .strip_prefix("You have uploaded an unsupported image")
                    .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with('.'))
        });
    (explicit || unsupported).then(|| ModelError::ImageInputRejected {
        message: message.map_or_else(|| provider_message(error.status), str::to_owned),
        // A protocol content index is not an original-image index. Attribution
        // requires the common view's source mapping, which this boundary lacks.
        index: None,
        replay_safe,
        status: error.status,
        code: error
            .code
            .as_ref()
            .and_then(Value::as_str)
            .or_else(|| {
                [
                    "/code",
                    "/error/code",
                    "/error/innererror/code",
                    "/response/error/code",
                ]
                .into_iter()
                .find_map(|path| error.data.pointer(path).and_then(Value::as_str))
            })
            .map(str::to_owned),
    })
}

fn provider_message(status: Option<u16>) -> String {
    status.map_or_else(
        || "provider request failed".into(),
        |status| format!("model HTTP request failed (status {status})"),
    )
}
pub(super) fn http_body_error(status: u16, error: impl std::fmt::Display) -> ProviderError {
    ProviderError {
        message: Some(format!("response body read failed: {error}")),
        ..http_error(status, &[])
    }
}

pub(super) fn http_error(status: u16, bytes: &[u8]) -> ProviderError {
    let data: Value = serde_json::from_slice(bytes).unwrap_or_else(|_| {
        std::str::from_utf8(bytes)
            .ok()
            .filter(|text| !text.is_empty())
            .map_or(Value::Null, |text| Value::String(text.to_owned()))
    });
    let record = data.get("error").unwrap_or(&data);
    ProviderError {
        message: record
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_owned),
        kind: record
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_owned),
        code: record.get("code").cloned(),
        status: Some(status),
        retryable: None,
        data,
    }
}
