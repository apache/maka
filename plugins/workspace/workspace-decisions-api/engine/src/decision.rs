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

use crate::settings::{Protocol, Repository, Secrets, Settings};
use maka_capabilities::{call, http};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc, time::Duration};

mod gemini;
mod jev;
mod openai;

pub const QUICK_JUDGMENT_TIMEOUT: Duration = Duration::from_millis(4_000);
pub const YES_NO_QUESTION: &str = "yes";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct YesNoDecision {
    pub yes: bool,
    pub probability: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "DecisionsEvaluation")]
pub struct Evaluation {
    pub input: Value,
    pub questions: BTreeMap<String, Question>,
}
impl Evaluation {
    pub fn yes_no(
        input: Value,
        instructions: impl Into<String>,
        when_true: impl Into<String>,
        when_false: impl Into<String>,
    ) -> Self {
        Self {
            input,
            questions: BTreeMap::from([(
                YES_NO_QUESTION.into(),
                Question::Predicate {
                    instructions: Value::String(instructions.into()),
                    criteria: Some(BTreeMap::from([
                        ("true".into(), Value::String(when_true.into())),
                        ("false".into(), Value::String(when_false.into())),
                    ])),
                },
            )]),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "DecisionsQuestion")]
pub enum Question {
    Predicate {
        instructions: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        criteria: Option<BTreeMap<String, Value>>,
    },
    Choice {
        instructions: Value,
        choices: Vec<Choice>,
    },
    Score {
        instructions: Value,
        levels: Vec<Level>,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
#[schemars(rename = "DecisionsChoiceValue")]
pub enum ChoiceValue {
    Text(String),
    Boolean(bool),
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "DecisionsChoice")]
pub struct Choice {
    pub value: ChoiceValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<Value>,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "DecisionsLevel")]
pub struct Level {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<Value>,
}
fn structured(v: &Value) -> bool {
    v.is_string() || v.is_object() || v.is_array()
}
impl Evaluation {
    pub fn validate(&self) -> Result<(), Error> {
        if !structured(&self.input) || self.questions.is_empty() {
            return Err(Error::Input);
        }
        for (id, question) in &self.questions {
            let valid = match question {
                Question::Predicate {
                    instructions,
                    criteria,
                } => {
                    structured(instructions)
                        && criteria.as_ref().is_none_or(|c| {
                            c.iter().all(|(k, v)| {
                                matches!(k.as_str(), "true" | "false") && structured(v)
                            })
                        })
                }
                Question::Choice {
                    instructions,
                    choices,
                } => {
                    structured(instructions)
                        && !choices.is_empty()
                        && choices
                            .iter()
                            .all(|c| c.description.as_ref().is_none_or(structured))
                        && choices
                            .iter()
                            .map(|c| &c.value)
                            .collect::<std::collections::BTreeSet<_>>()
                            .len()
                            == choices.len()
                }
                Question::Score {
                    instructions,
                    levels,
                } => {
                    structured(instructions)
                        && levels.len() >= 2
                        && levels
                            .iter()
                            .all(|l| l.description.as_ref().is_none_or(structured))
                }
            };
            if id.is_empty() || !valid {
                return Err(Error::Input);
            }
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "DecisionsEvaluationResult")]
pub struct EvaluationResult {
    pub model: String,
    pub answers: BTreeMap<String, Answer>,
    pub usage: Usage,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "DecisionsUsage")]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "DecisionsAnswer")]
pub enum Answer {
    Predicate {
        probability: f64,
    },
    Choice {
        choice: ChoiceValue,
        confidence: f64,
        probabilities: Vec<ChoiceProbability>,
    },
    Score {
        score: f64,
        confidence: f64,
        probabilities: Vec<ScoreProbability>,
        legend: BTreeMap<String, Value>,
    },
    Refusal,
}
impl Answer {
    pub fn choice_str(&self) -> Option<&str> {
        match self {
            Self::Choice {
                choice: ChoiceValue::Text(value),
                ..
            } => Some(value.as_str()),
            _ => None,
        }
    }

    /// Raw probability assigned to the selected choice (`probabilities[choice]`),
    /// independent of vendor-specific `confidence` formulas such as normalized margins.
    pub fn choice_probability(&self) -> Option<f64> {
        match self {
            Self::Choice {
                choice,
                probabilities,
                ..
            } => probabilities
                .iter()
                .find(|entry| &entry.value == choice)
                .map(|entry| entry.probability)
                .filter(|value| value.is_finite()),
            _ => None,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "DecisionsChoiceProbability")]
pub struct ChoiceProbability {
    pub value: ChoiceValue,
    pub probability: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "DecisionsScoreProbability")]
pub struct ScoreProbability {
    pub value: usize,
    pub label: String,
    pub probability: f64,
}
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Decision request is outside the evaluation contract")]
    Input,
    #[error("Decision request is not supported by the selected protocol: {0}")]
    Unsupported(&'static str),
    #[error("Decisions API is disabled or its endpoint credential is not configured")]
    Unavailable,
    #[error("Decisions API custom {0} header conflicts with the configured API key")]
    CredentialConflict(&'static str),
    #[error("Decisions API network access is not authorized")]
    Denied,
    #[error("Decision request cancelled")]
    Cancelled,
    #[error("Decision request timed out; the provider may have processed it")]
    Timeout,
    #[error("Decision network request failed; the provider may have processed it")]
    Network,
    #[error("Decisions API returned HTTP {0}")]
    Status(u16),
    #[error("Decisions API returned an invalid response")]
    Response,
    #[error("Decision resource settlement is unconfirmed")]
    Settlement,
}
impl Error {
    pub fn outcome_unknown(&self) -> bool {
        matches!(
            self,
            Self::Network | Self::Timeout | Self::Cancelled | Self::Settlement
        )
    }
}
fn encode(protocol: Protocol, model: &str, input: &Evaluation) -> Result<Vec<u8>, Error> {
    let value = match protocol {
        Protocol::Jev => jev::encode(model, input)?,
        Protocol::OpenAiDecisions => openai::encode(model, input)?,
        Protocol::GeminiDecisions => gemini::encode(model, input)?,
    };
    serde_json::to_vec(&value).map_err(|_| Error::Input)
}
fn decode(
    protocol: Protocol,
    model: &str,
    bytes: &[u8],
    input: &Evaluation,
) -> Result<EvaluationResult, Error> {
    let result = match protocol {
        Protocol::Jev => jev::decode(model, bytes, input)?,
        Protocol::OpenAiDecisions => openai::decode(bytes, input)?,
        Protocol::GeminiDecisions => gemini::decode(model, bytes, input)?,
    };
    validate_result(&result, input)?;
    Ok(result)
}
fn validate_result(result: &EvaluationResult, input: &Evaluation) -> Result<(), Error> {
    if result.model.is_empty()
        || result.answers.len() != input.questions.len()
        || result.usage.input_tokens >= (1 << 53)
        || result.usage.output_tokens >= (1 << 53)
    {
        return Err(Error::Response);
    }
    for (id, q) in &input.questions {
        let valid = match (q, result.answers.get(id)) {
            (_, Some(Answer::Refusal)) => true,
            (Question::Predicate { .. }, Some(Answer::Predicate { probability: p })) => {
                probability(*p)
            }
            (
                Question::Choice { choices, .. },
                Some(Answer::Choice {
                    choice,
                    confidence,
                    probabilities,
                }),
            ) => {
                let expected: std::collections::BTreeSet<_> =
                    choices.iter().map(|c| &c.value).collect();
                let actual: std::collections::BTreeSet<_> =
                    probabilities.iter().map(|p| &p.value).collect();
                expected.contains(choice)
                    && probability(*confidence)
                    && expected == actual
                    && actual.len() == probabilities.len()
                    && distribution(probabilities.iter().map(|p| p.probability))
            }
            (
                Question::Score { levels, .. },
                Some(Answer::Score {
                    score,
                    confidence,
                    probabilities,
                    legend,
                }),
            ) => {
                let actual: std::collections::BTreeSet<_> =
                    probabilities.iter().map(|p| p.value).collect();
                let weighted: f64 = probabilities
                    .iter()
                    .map(|p| p.value as f64 * p.probability)
                    .sum();
                score.is_finite()
                    && *score >= 0.0
                    && *score <= (levels.len() - 1) as f64
                    && probability(*confidence)
                    && actual.len() == levels.len()
                    && probabilities.len() == levels.len()
                    && probabilities
                        .iter()
                        .all(|p| levels.get(p.value).is_some_and(|l| l.label == p.label))
                    && distribution(probabilities.iter().map(|p| p.probability))
                    && (weighted - score).abs() <= 0.02
                    && legend.len() == levels.len()
                    && (0..levels.len()).all(|i| legend.get(&i.to_string()).is_some_and(structured))
            }
            _ => false,
        };
        if !valid {
            return Err(Error::Response);
        }
    }
    Ok(())
}
fn probability(n: f64) -> bool {
    n.is_finite() && (0.0..=1.0).contains(&n)
}
fn distribution(p: impl Iterator<Item = f64>) -> bool {
    let mut sum = 0.0;
    for v in p {
        if !probability(v) {
            return false;
        }
        sum += v;
    }
    (0.99..=1.01).contains(&sum)
}
#[derive(Clone)]
pub struct DecisionsApi {
    pub settings: Repository,
    pub http: Arc<dyn http::Client>,
}
impl DecisionsApi {
    pub async fn evaluate(
        &self,
        parent: &call::Scope,
        input: Evaluation,
    ) -> Result<EvaluationResult, Error> {
        let (_, settings) = self
            .settings
            .settings()
            .await
            .map_err(|_| Error::Unavailable)?;
        self.configured(parent, input, settings).await
    }
    pub async fn configured(
        &self,
        parent: &call::Scope,
        input: Evaluation,
        settings: Settings,
    ) -> Result<EvaluationResult, Error> {
        self.configured_with_timeout(parent, input, settings, None)
            .await
    }
    pub async fn configured_with_timeout(
        &self,
        parent: &call::Scope,
        input: Evaluation,
        settings: Settings,
        timeout_cap: Option<Duration>,
    ) -> Result<EvaluationResult, Error> {
        input.validate()?;
        settings.validate().map_err(|_| Error::Input)?;
        if !settings.enabled {
            return Err(Error::Unavailable);
        }
        let key = self
            .settings
            .credentials
            .read(settings.credential_key())
            .await
            .map_err(|_| Error::Unavailable)?
            .and_then(|r| r.secret)
            .filter(|s| !s.is_empty())
            .ok_or(Error::Unavailable)?;
        let secrets: Secrets = serde_json::from_str(&key).map_err(|_| Error::Unavailable)?;
        self.execute_with_timeout(parent, &input, &settings, &secrets, timeout_cap)
            .await
    }
    pub async fn judge_yes_no(
        &self,
        parent: &call::Scope,
        input: Value,
        instructions: impl Into<String>,
        when_true: impl Into<String>,
        when_false: impl Into<String>,
        timeout_cap: Option<Duration>,
    ) -> Result<Option<YesNoDecision>, Error> {
        let (_, settings) = self
            .settings
            .settings()
            .await
            .map_err(|_| Error::Unavailable)?;
        if !settings.enabled {
            return Ok(None);
        }
        let Some(key) = self
            .settings
            .credentials
            .read(settings.credential_key())
            .await
            .map_err(|_| Error::Unavailable)?
            .and_then(|r| r.secret)
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };
        let secrets: Secrets = serde_json::from_str(&key).map_err(|_| Error::Unavailable)?;
        let evaluation = Evaluation::yes_no(input, instructions, when_true, when_false);
        evaluation.validate()?;
        let cap = timeout_cap.unwrap_or(QUICK_JUDGMENT_TIMEOUT);
        let result = self
            .execute_with_timeout(parent, &evaluation, &settings, &secrets, Some(cap))
            .await?;
        let Some(Answer::Predicate { probability }) = result.answers.get(YES_NO_QUESTION) else {
            return Ok(None);
        };
        if !probability.is_finite() {
            return Ok(None);
        }
        Ok(Some(YesNoDecision {
            yes: *probability >= 0.5,
            probability: *probability,
        }))
    }
    async fn execute_with_timeout(
        &self,
        parent: &call::Scope,
        input: &Evaluation,
        settings: &Settings,
        secrets: &Secrets,
        timeout_cap: Option<Duration>,
    ) -> Result<EvaluationResult, Error> {
        secrets.validate().map_err(|_| Error::Unavailable)?;
        if let Some(header) = secrets.auth_header_conflict(settings.protocol) {
            return Err(Error::CredentialConflict(header));
        }
        let configured_timeout = Duration::from_millis(settings.timeout_ms);
        let timeout = timeout_cap.map_or(configured_timeout, |cap| configured_timeout.min(cap));
        let owned = call::Owned::new(parent.child().map_err(|_| Error::Denied)?);
        let scope = owned.scope();
        let result = tokio::select! {
            biased;
            _ = scope.cancellation.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(timeout, self.request(&scope, settings, secrets, input)) => result.unwrap_or(Err(Error::Timeout)),
        };
        scope.cancellation.cancel();
        owned.finish().await.map_err(|_| Error::Settlement)?;
        result
    }
    async fn request(
        &self,
        scope: &call::Scope,
        settings: &Settings,
        secrets: &Secrets,
        input: &Evaluation,
    ) -> Result<EvaluationResult, Error> {
        let response = self
            .http
            .request(
                scope.clone(),
                http::Request {
                    url: settings.url.clone(),
                    method: maka_plugin_core::http::Method::Post,
                    headers: secrets
                        .request_headers(settings.protocol)
                        .map_err(|_| Error::Input)?,
                    body: encode(settings.protocol, &settings.model, input)?.into(),
                },
            )
            .await
            .map_err(network)?;
        let result = async {
            if !(200..300).contains(&response.head.status) {
                return Err(Error::Status(response.head.status));
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.body.next().await.map_err(network)? {
                bytes.extend_from_slice(&chunk);
            }
            decode(settings.protocol, &settings.model, &bytes, input)
        }
        .await;
        // A redirect is a response, never permission to forward this endpoint's key.
        response.body.close().await.map_err(network)?;
        result
    }
}
fn network(e: http::Error) -> Error {
    match e {
        http::Error::Denied => Error::Denied,
        http::Error::CleanupUnconfirmed => Error::Settlement,
        _ => Error::Network,
    }
}

// Absent fields select the variant; explicit null is never a valid field value.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::future::BoxFuture;
    use maka_capabilities::credentials;
    use maka_plugin_core::storage::{self, Data, Mutation, Page, Record, Scan, StoreError};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Mutex;

    struct MemoryStore(Option<Value>);
    impl storage::Store for MemoryStore {
        fn scan(&self, _query: Scan) -> BoxFuture<'_, Result<Page, StoreError>> {
            Box::pin(async {
                Ok(Page {
                    entries: Vec::new(),
                    next_after: None,
                })
            })
        }
        fn read(&self, key: String) -> BoxFuture<'_, Result<Option<Record>, StoreError>> {
            let value = (key == "settings").then(|| self.0.clone()).flatten();
            Box::pin(async move {
                Ok(value.map(|v| Record {
                    revision: 1,
                    data: Data::Present(v),
                }))
            })
        }
        fn batch(
            &self,
            _mutations: Vec<Mutation>,
        ) -> BoxFuture<'_, Result<Vec<Record>, StoreError>> {
            Box::pin(async { Err(StoreError::Unavailable("read-only test store".into())) })
        }
    }

    struct MemoryCredentials(Option<String>);
    impl credentials::Credentials for MemoryCredentials {
        fn read(
            &self,
            _key: String,
        ) -> BoxFuture<'_, Result<Option<credentials::Record>, StoreError>> {
            let secret = self.0.clone();
            Box::pin(async move {
                Ok(secret.map(|secret| credentials::Record {
                    revision: 1,
                    secret: Some(secret),
                }))
            })
        }
        fn write(
            &self,
            _input: credentials::Write,
        ) -> BoxFuture<'_, Result<credentials::WriteResult, StoreError>> {
            Box::pin(async { Err(StoreError::Unavailable("read-only test credentials".into())) })
        }
    }

    struct OneShotBody(Mutex<Option<Vec<u8>>>);
    impl http::Body for OneShotBody {
        fn next(&self) -> BoxFuture<'_, Result<Option<Vec<u8>>, http::Error>> {
            Box::pin(async { Ok(self.0.lock().await.take()) })
        }
        fn cancel(&self) {}
        fn close(&self) -> BoxFuture<'_, Result<(), http::Error>> {
            Box::pin(async { Ok(()) })
        }
    }

    struct FakeHttp {
        calls: AtomicUsize,
        delay: Duration,
        body: Vec<u8>,
    }
    impl http::Client for FakeHttp {
        fn request(
            &self,
            _call: call::Scope,
            input: http::Request,
        ) -> BoxFuture<'_, Result<http::Response, http::Error>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let delay = self.delay;
            let body = self.body.clone();
            Box::pin(async move {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                Ok(http::Response {
                    head: http::Head {
                        status: 200,
                        url: input.url,
                        headers: Vec::new(),
                    },
                    body: Arc::new(OneShotBody(Mutex::new(Some(body)))),
                })
            })
        }
    }

    fn test_scope() -> call::Scope {
        call::Issuer::default()
            .issue(call::Identity::Native, Default::default())
            .expect("test scope")
    }

    fn test_api(
        settings: Settings,
        api_key: Option<&str>,
        delay: Duration,
        body: Value,
    ) -> (DecisionsApi, Arc<FakeHttp>) {
        let http = Arc::new(FakeHttp {
            calls: AtomicUsize::new(0),
            delay,
            body: serde_json::to_vec(&body).expect("response body"),
        });
        let secret = api_key.map(|key| {
            serde_json::to_string(&Secrets {
                api_key: Some(key.into()),
                headers: BTreeMap::new(),
            })
            .expect("secret json")
        });
        let api = DecisionsApi {
            settings: Repository {
                store: Arc::new(MemoryStore(Some(
                    serde_json::to_value(&settings).expect("settings json"),
                ))),
                credentials: Arc::new(MemoryCredentials(secret)),
            },
            http: http.clone(),
        };
        (api, http)
    }

    #[tokio::test]
    async fn judge_yes_no_skips_when_disabled_or_unconfigured() {
        let scope = test_scope();
        let disabled = Settings {
            enabled: false,
            ..Settings::default()
        };
        let (api, http) = test_api(disabled, Some("sk-test"), Duration::ZERO, json!({}));
        let res = api
            .judge_yes_no(&scope, json!("hello"), "Check", "yes", "no", None)
            .await
            .expect("disabled skips");
        assert_eq!(res, None);
        assert_eq!(http.calls.load(Ordering::SeqCst), 0);

        let enabled = Settings {
            enabled: true,
            ..Settings::default()
        };
        let (api, http) = test_api(enabled, None, Duration::ZERO, json!({}));
        let res = api
            .judge_yes_no(&scope, json!("hello"), "Check", "yes", "no", None)
            .await
            .expect("missing credential skips");
        assert_eq!(res, None);
        assert_eq!(http.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn judge_yes_no_supports_all_protocols() {
        let scope = test_scope();

        let jev_settings = Settings {
            protocol: Protocol::Jev,
            enabled: true,
            ..Settings::default()
        };
        let (api, http) = test_api(
            jev_settings,
            Some("sk-jev"),
            Duration::ZERO,
            json!({
                "model": "jev-latest",
                "answers": { "yes": { "type": "noul", "noul": 0.91 } },
                "usage": { "input_tokens": 10, "output_tokens": 2 }
            }),
        );
        let verdict = api
            .judge_yes_no(&scope, json!("evidence"), "Is true?", "yes", "no", None)
            .await
            .expect("jev verdict")
            .expect("some verdict");
        assert!(verdict.yes);
        assert!((verdict.probability - 0.91).abs() < 1e-6);
        assert_eq!(http.calls.load(Ordering::SeqCst), 1);

        let openai_settings = Settings {
            protocol: Protocol::OpenAiDecisions,
            enabled: true,
            url: "https://api.openai.com/v1/decisions".into(),
            model: "gpt-4.1-mini".into(),
            timeout_ms: 8000,
        };
        let (api, _) = test_api(
            openai_settings,
            Some("sk-openai"),
            Duration::ZERO,
            json!({
                "model": "gpt-4.1-mini",
                "answers": [{ "type": "predicate", "name": "yes", "probability": 0.12 }],
                "usage": { "input_tokens": 10, "output_tokens": 2 }
            }),
        );
        let verdict = api
            .judge_yes_no(&scope, json!("evidence"), "Is true?", "yes", "no", None)
            .await
            .expect("openai verdict")
            .expect("some verdict");
        assert!(!verdict.yes);
        assert!((verdict.probability - 0.12).abs() < 1e-6);

        let gemini_settings = Settings {
            protocol: Protocol::GeminiDecisions,
            enabled: true,
            url: "https://generativelanguage.googleapis.com/v1beta/decisions".into(),
            model: "gemini-2.5-flash".into(),
            timeout_ms: 8000,
        };
        let (api, _) = test_api(
            gemini_settings,
            Some("sk-gemini"),
            Duration::ZERO,
            json!({
                "model": "gemini-2.5-flash",
                "answers": { "yes": { "type": "noul", "noul": 0.84, "confidence": 0.9 } },
                "usage": { "total_input_tokens": 10, "total_output_tokens": 2 }
            }),
        );
        let verdict = api
            .judge_yes_no(&scope, json!("evidence"), "Is true?", "yes", "no", None)
            .await
            .expect("gemini verdict")
            .expect("some verdict");
        assert!(verdict.yes);
    }

    #[tokio::test]
    async fn judge_yes_no_enforces_short_timeout_cap() {
        let scope = test_scope();
        let settings = Settings {
            protocol: Protocol::Jev,
            enabled: true,
            timeout_ms: 8000,
            ..Settings::default()
        };
        let (api, _) = test_api(
            settings,
            Some("sk-jev"),
            Duration::from_millis(250),
            json!({
                "model": "jev-latest",
                "answers": { "yes": { "type": "noul", "noul": 0.9 } },
                "usage": { "input_tokens": 10, "output_tokens": 2 }
            }),
        );
        let err = api
            .judge_yes_no(
                &scope,
                json!("evidence"),
                "Is true?",
                "yes",
                "no",
                Some(Duration::from_millis(40)),
            )
            .await
            .expect_err("must time out under cap");
        assert!(matches!(err, Error::Timeout));
    }

    #[tokio::test]
    async fn configured_permission_predicate_behavior_is_unchanged() {
        let scope = test_scope();
        let settings = Settings {
            protocol: Protocol::Jev,
            enabled: true,
            ..Settings::default()
        };
        let (api, _) = test_api(
            settings.clone(),
            Some("sk-jev"),
            Duration::ZERO,
            json!({
                "model": "jev-latest",
                "answers": { "confirm": { "type": "noul", "noul": 0.96 } },
                "usage": { "input_tokens": 12, "output_tokens": 3 }
            }),
        );
        let eval = Evaluation {
            input: json!({
                "action": "click",
                "controlRole": "button",
                "controlSemantics": "Delete account"
            }),
            questions: BTreeMap::from([(
                "confirm".into(),
                Question::Predicate {
                    instructions: Value::String("Needs confirmation?".into()),
                    criteria: Some(BTreeMap::from([
                        ("true".into(), Value::String("destructive".into())),
                        ("false".into(), Value::String("navigation".into())),
                    ])),
                },
            )]),
        };
        let res = api
            .configured(&scope, eval, settings)
            .await
            .expect("permission eval");
        assert!(matches!(
            res.answers.get("confirm"),
            Some(Answer::Predicate { probability }) if (*probability - 0.96).abs() < 1e-6
        ));
    }

    #[tokio::test]
    async fn jev_decodes_systemone_response_and_reads_raw_choice_probability() {
        let scope = test_scope();
        let settings = Settings {
            protocol: Protocol::Jev,
            enabled: true,
            url: "https://example.invalid/v1/systemone".into(),
            model: "decision-model".into(),
            timeout_ms: 8000,
        };
        let eval = Evaluation {
            input: json!({ "user_message": "Fix a typo in README.md line 10" }),
            questions: BTreeMap::from([
                (
                    "effort_tier".into(),
                    Question::Choice {
                        instructions: Value::String("Select reasoning effort tier".into()),
                        choices: vec![
                            Choice {
                                value: ChoiceValue::Text("low".into()),
                                description: Some(Value::String("Simple typo".into())),
                            },
                            Choice {
                                value: ChoiceValue::Text("medium".into()),
                                description: Some(Value::String("Standard edit".into())),
                            },
                            Choice {
                                value: ChoiceValue::Text("high".into()),
                                description: Some(Value::String("Complex debugging".into())),
                            },
                        ],
                    },
                ),
                (
                    "needs_deep".into(),
                    Question::Predicate {
                        instructions: Value::String("Needs deep reasoning?".into()),
                        criteria: None,
                    },
                ),
                (
                    "complexity".into(),
                    Question::Score {
                        instructions: Value::String("Rate complexity".into()),
                        levels: vec![
                            Level {
                                label: "trivial".into(),
                                description: None,
                            },
                            Level {
                                label: "standard".into(),
                                description: None,
                            },
                            Level {
                                label: "complex".into(),
                                description: None,
                            },
                        ],
                    },
                ),
            ]),
        };

        // Some JEV /v1/systemone servers return normalized margin confidence alongside raw
        // probabilities, plus extra top-level metadata (`request_id`, `latency_ms`, `usage.total_tokens`).
        let (api, _) = test_api(
            settings.clone(),
            Some("sk-systemone"),
            Duration::ZERO,
            json!({
                "model": "decision-model",
                "answers": {
                    "effort_tier": {
                        "type": "choice",
                        "choice": "low",
                        "confidence": 0.9109,
                        "probabilities": {
                            "low": 0.9406,
                            "medium": 0.0588,
                            "high": 0.0006
                        },
                        "margin": 0.8818
                    },
                    "needs_deep": {
                        "type": "noul",
                        "noul": 0.0015,
                        "confidence": 0.997
                    },
                    "complexity": {
                        "type": "score",
                        "score": 0.034,
                        "confidence": 0.966,
                        "legend": { "0": "trivial", "1": "standard", "2": "complex" },
                        "probabilities": { "0": 0.966, "1": 0.034, "2": 0.0 }
                    }
                },
                "usage": { "input_tokens": 305, "output_tokens": 0, "total_tokens": 305 },
                "request_id": "req-systemone-1",
                "latency_ms": 150.0
            }),
        );
        let res = api
            .configured(&scope, eval.clone(), settings.clone())
            .await
            .expect("systemone eval");
        let effort = res.answers.get("effort_tier").expect("effort answer");
        assert_eq!(effort.choice_str(), Some("low"));
        assert!((effort.choice_probability().unwrap() - 0.9406).abs() < 1e-6);

        // Omitted `model`, `output_tokens`, `confidence`, and `legend` fall back cleanly.
        let (api_minimal, _) = test_api(
            settings.clone(),
            Some("sk-systemone"),
            Duration::ZERO,
            json!({
                "answers": {
                    "effort_tier": {
                        "type": "choice",
                        "choice": "medium",
                        "probabilities": {
                            "low": 0.1,
                            "medium": 0.8,
                            "high": 0.1
                        }
                    },
                    "needs_deep": {
                        "type": "refusal"
                    },
                    "complexity": {
                        "type": "score",
                        "score": 1.0,
                        "probabilities": { "0": 0.0, "1": 1.0, "2": 0.0 }
                    }
                },
                "usage": { "input_tokens": 200 }
            }),
        );
        let res_min = api_minimal
            .configured(&scope, eval.clone(), settings.clone())
            .await
            .expect("minimal jev eval");
        assert_eq!(res_min.model, "decision-model");
        assert_eq!(res_min.usage.output_tokens, 0);
        let effort_min = res_min.answers.get("effort_tier").expect("effort");
        assert_eq!(effort_min.choice_str(), Some("medium"));
        assert!((effort_min.choice_probability().unwrap() - 0.8).abs() < 1e-6);
        assert!(matches!(
            res_min.answers.get("needs_deep"),
            Some(Answer::Refusal)
        ));
        assert!(matches!(
            res_min.answers.get("complexity"),
            Some(Answer::Score { confidence, legend, .. })
                if (*confidence - 1.0).abs() < 1e-6 && legend.len() == 3
        ));

        // Cross-variant fields remain rejected.
        let (api_bad, _) = test_api(
            settings.clone(),
            Some("sk-systemone"),
            Duration::ZERO,
            json!({
                "answers": {
                    "effort_tier": {
                        "type": "choice",
                        "choice": "low",
                        "noul": 0.5,
                        "probabilities": { "low": 0.8, "medium": 0.1, "high": 0.1 }
                    },
                    "needs_deep": { "type": "noul", "noul": 0.1 },
                    "complexity": {
                        "type": "score",
                        "score": 0.0,
                        "probabilities": { "0": 1.0, "1": 0.0, "2": 0.0 }
                    }
                },
                "usage": { "input_tokens": 100 }
            }),
        );
        assert!(matches!(
            api_bad
                .configured(&scope, eval.clone(), settings.clone())
                .await,
            Err(Error::Response)
        ));

        let (api_refusal_conf, _) = test_api(
            settings.clone(),
            Some("sk-systemone"),
            Duration::ZERO,
            json!({
                "answers": {
                    "effort_tier": {
                        "type": "refusal",
                        "confidence": 0.91
                    },
                    "needs_deep": { "type": "noul", "noul": 0.1 },
                    "complexity": {
                        "type": "score",
                        "score": 0.0,
                        "probabilities": { "0": 1.0, "1": 0.0, "2": 0.0 }
                    }
                },
                "usage": { "input_tokens": 100 }
            }),
        );
        let res_refusal = api_refusal_conf
            .configured(&scope, eval, settings)
            .await
            .expect("jev refusal with confidence");
        assert!(matches!(
            res_refusal.answers.get("effort_tier"),
            Some(Answer::Refusal)
        ));
    }
}
