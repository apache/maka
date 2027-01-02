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

//! Compiled API provider policies use explicit definitions and credential contracts.
use crate::facts::{self, AuthKind, ProviderFacts};
use futures_util::future::BoxFuture;
use maka_agent_facts::configuration::ApiProtocol as Wire;
use maka_agent_facts::configuration::ModelInfo;
use maka_agent_facts::configuration::ModelOverride;
use maka_agent_ports::model::RequestCompression;
use maka_agent_ports::provider::Connection;
use maka_agent_ports::provider::Definition;
use maka_agent_ports::provider::Descriptor;
use maka_agent_ports::provider::Error;
use maka_agent_ports::provider::Model;
use maka_agent_ports::provider::Policy;
use maka_agent_ports::provider::Provider;
use maka_agent_ports::provider::Resolve;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;
mod authentication;
mod discovery;
mod effects;
mod inventory;
mod options;
mod output;
mod route;
pub(crate) use route::responses_base;
mod usage;

pub use output::fixed_thinking_tokens;

pub const ID: &str = "maka.providers";

/// Strips legacy saved custom headers that are now managed per-request or
/// per-session by an API provider (currently Command Code's
/// `CommandCode-Session-Id`), so the provider-generated value takes precedence
/// without triggering a header-merge conflict.
pub fn strip_managed_request_headers(
    provider_id: &str,
    headers: &mut std::collections::BTreeMap<String, String>,
) {
    if provider_id == "commandcode" {
        headers.retain(|name, _| {
            !name.eq_ignore_ascii_case(authentication::COMMANDCODE_SESSION_ID_HEADER)
        });
    }
}

/// OpenCode Go rejects requests that do not carry a routing session.
pub const OPENCODE_SESSION_HEADER: &str = "x-opencode-session";

/// Adds the stable session identity OpenCode Go needs for routing to the
/// prepared authentication, unless the connection already configures it. It is
/// not a custom header: a primary Responses conversation rejects those.
pub fn with_session_credentials(
    provider: &str,
    kind: &maka_agent_ports::model::ProviderKind,
    session: &str,
    configured: &std::collections::BTreeMap<String, String>,
    credentials: maka_agent_ports::model::Credentials,
) -> maka_agent_ports::model::Credentials {
    use maka_agent_ports::model::{Credentials, ProviderKind};
    let session = session.trim();
    if provider != "opencode-go"
        || session.is_empty()
        || session.chars().any(char::is_control)
        || configured
            .keys()
            .any(|name| name.eq_ignore_ascii_case(OPENCODE_SESSION_HEADER))
    {
        return credentials;
    }
    let mut headers = match credentials {
        Credentials::RequestHeaders(headers) => headers,
        Credentials::ApiKey(key) if key.is_empty() => Default::default(),
        Credentials::ApiKey(key) if *kind == ProviderKind::Anthropic => {
            [("x-api-key".into(), key)].into()
        }
        Credentials::ApiKey(key) => [("authorization".into(), format!("Bearer {key}"))].into(),
    };
    headers.insert(OPENCODE_SESSION_HEADER.into(), session.into());
    Credentials::RequestHeaders(headers)
}

/// Catalog metadata and configured execution choices remain distinct: `info`
/// contains model facts; thinking policy includes the user's overrides.
pub struct ModelMetadata {
    pub info: ModelInfo,
    pub thinking_levels: Vec<maka_agent_facts::execution::ThinkingLevel>,
    pub default_thinking_level: Option<maka_agent_facts::execution::ThinkingLevel>,
}

pub struct ApiProviders;
impl ApiProviders {
    /// A compiled API implementation for a native application owner. Availability
    /// does not activate legacy contributions or grant execution authority.
    pub fn definition(
        id: &str,
        snapshot: Arc<crate::catalog::Snapshot>,
    ) -> Result<Definition, String> {
        Self::provider(id, snapshot)?.definition()
    }

    /// Selectable model metadata, checked by the same preparation policy as
    /// execution. No credentials or network access are needed. An invalid
    /// configured default is an error, never silently replaced by another level.
    pub fn model_metadata(
        id: &str,
        snapshot: Arc<crate::catalog::Snapshot>,
        connection: Connection,
        model: ModelInfo,
        overrides: Option<ModelOverride>,
    ) -> Result<ModelMetadata, String> {
        let provider = Self::provider(id, snapshot)?;
        let mut metadata = provider.model_metadata(model.clone(), overrides.as_ref());
        let mut request = Resolve {
            service_tier: None,
            connection,
            model,
            overrides,
            thinking_level: None,
        };
        let prepared = provider
            .prepare(request.clone())
            .map_err(|error| error.to_string())?;
        if matches!(
            prepared.protocol,
            maka_agent_ports::model::ProviderKind::Anthropic
        ) {
            metadata.info.service_tiers.clear();
        }
        metadata.thinking_levels.retain(|level| {
            request.thinking_level = Some(*level);
            provider.prepare(request.clone()).is_ok()
        });
        Ok(metadata)
    }

    fn provider(id: &str, snapshot: Arc<crate::catalog::Snapshot>) -> Result<ApiProvider, String> {
        let (id, facts) = facts::all()
            .map_err(|error| error.to_string())?
            .iter()
            .find(|(name, facts)| {
                name.as_str() == id && !facts.retired && facts.auth_kind != AuthKind::OauthToken
            })
            .ok_or("API provider is unavailable")?;
        Ok(ApiProvider {
            id: id.as_str(),
            facts,
            snapshot,
        })
    }

    /// Available compiled API policies, without activating legacy contributions.
    pub fn names() -> Result<Vec<String>, String> {
        Ok(facts::all()
            .map_err(|error| error.to_string())?
            .iter()
            .filter(|(_, facts)| !facts.retired && facts.auth_kind != AuthKind::OauthToken)
            .map(|(name, _)| name.clone())
            .collect())
    }
}

#[derive(Clone)]
struct ApiProvider {
    id: &'static str,
    facts: &'static ProviderFacts,
    snapshot: Arc<crate::catalog::Snapshot>,
}

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Configuration {
    #[schemars(length(min = 1))]
    base_url: String,
    #[serde(default)]
    request_compression: RequestCompression,
}
impl Configuration {
    fn read(
        value: &serde_json::Value,
        default_compression: RequestCompression,
        realtime: bool,
    ) -> Result<Self, Error> {
        let mut raw = value.clone();
        if default_compression != RequestCompression::None
            && let Some(object) = raw.as_object_mut()
            && !object.contains_key("requestCompression")
        {
            object.insert(
                "requestCompression".into(),
                serde_json::to_value(default_compression)
                    .map_err(|_| Error::InvalidConfiguration)?,
            );
        }
        let mut configuration: Self =
            serde_json::from_value(raw).map_err(|_| Error::InvalidConfiguration)?;
        use maka_agent_facts::configuration::validation;
        configuration.base_url = if realtime {
            validation::normalize_endpoint_url(&configuration.base_url)
        } else {
            validation::normalize_base_url(&configuration.base_url)
        }
        .map_err(|_| Error::InvalidConfiguration)?;
        Ok(configuration)
    }
}

/// Pure policy input, not a Host catalog or a credential handle.
struct Selection<'a> {
    provider: &'a str,
    connection: &'a Connection,
    base_url: &'a str,
    model: &'a ModelInfo,
    overrides: Option<&'a ModelOverride>,
}

impl ApiProvider {
    fn default_request_compression(&self) -> RequestCompression {
        if self.id == "magpie" {
            RequestCompression::Zstd
        } else {
            RequestCompression::None
        }
    }

    pub(super) fn configuration(&self, value: &serde_json::Value) -> Result<Configuration, Error> {
        Configuration::read(
            value,
            self.default_request_compression(),
            !self.facts.realtime.is_empty(),
        )
    }

    fn configuration_defaults(&self) -> serde_json::Value {
        let mut defaults = serde_json::Map::new();
        if !self.facts.base_url.is_empty() {
            defaults.insert("baseUrl".into(), json!(self.facts.base_url));
        }
        if let Some(encoding) = self.default_request_compression().header_value() {
            defaults.insert("requestCompression".into(), json!(encoding));
        }
        serde_json::Value::Object(defaults)
    }

    fn definition(&self) -> Result<Definition, String> {
        let policy = self
            .facts
            .policy
            .get_or_init(|| self.compile_policy())
            .clone()?;
        Ok(Definition::new(policy, Arc::new(self.clone())))
    }

    fn compile_policy(&self) -> Result<Arc<Policy>, String> {
        let authentication =
            authentication::methods(self.facts.auth_kind).map_err(|error| error.to_string())?;
        Policy::new(Descriptor {
            label: match self.id {
                "openai-compatible" => "Chat Completions".into(),
                "openai-responses-compatible" => "Responses".into(),
                "anthropic-compatible" => "Anthropic Messages".into(),
                _ => self.facts.label.clone(),
            },
            custom_endpoint: self.facts.base_url.is_empty(),
            configuration_schema: self.configuration_schema()?,
            configuration_defaults: self.configuration_defaults(),
            authentication,
            anonymous: true,
            discovery: self.facts.supports_model_discovery
                || !self.facts.fallback_models.is_empty(),
            usage_authentication: usage::authentication(self.id),
        })
        .map(Arc::new)
        .map_err(|error| error.to_string())
    }

    /// A custom OpenAI-family endpoint advertises a versioned example base;
    /// the configured value stays authoritative and is never rewritten.
    fn configuration_schema(&self) -> Result<serde_json::Value, String> {
        let mut schema = serde_json::to_value(schemars::schema_for!(Configuration))
            .map_err(|error| error.to_string())?;
        if self.facts.base_url.is_empty()
            && matches!(
                self.facts.model_discovery,
                facts::discovery::ModelDiscovery::Protocol { .. }
            )
            && matches!(
                self.facts.runtime_adapter,
                facts::adapter::RuntimeAdapter::OpenaiChat {}
                    | facts::adapter::RuntimeAdapter::OpenaiResponses { .. }
                    | facts::adapter::RuntimeAdapter::OpenaiCompatible { .. }
            )
        {
            schema["properties"]["baseUrl"]["examples"] = json!(["https://api.example.com/v1"]);
        }
        Ok(schema)
    }

    fn model_metadata(&self, model: ModelInfo, overrides: Option<&ModelOverride>) -> ModelMetadata {
        let info = self.snapshot.resolve(self.id, model, overrides);
        let reasoning_disabled = info.capabilities.and_then(|c| c.reasoning) == Some(false);
        let thinking_levels = if reasoning_disabled {
            Vec::new()
        } else {
            overrides
                .and_then(|o| o.thinking_levels.clone())
                .or_else(|| info.thinking_levels.clone())
                .unwrap_or_default()
        };
        let default_thinking_level = overrides.and_then(|o| o.default_thinking_level).or(info
            .default_thinking_level
            .filter(|level| thinking_levels.contains(level)));
        ModelMetadata {
            info,
            thinking_levels,
            default_thinking_level,
        }
    }

    fn prepare(&self, request: Resolve) -> Result<Model, Error> {
        let configuration = self.configuration(&request.connection.configuration)?;
        let ModelMetadata {
            mut info,
            thinking_levels,
            default_thinking_level,
        } = self.model_metadata(request.model, request.overrides.as_ref());
        // Public route limits describe the provider endpoint, not a model name
        // served by an arbitrary user-selected gateway.
        let canonical_endpoint =
            maka_agent_facts::configuration::validation::normalize_base_url(&self.facts.base_url)
                .ok();
        if canonical_endpoint.as_deref() != Some(configuration.base_url.as_str()) {
            info.image_input = request
                .overrides
                .as_ref()
                .and_then(|overrides| overrides.image_input.clone());
        }
        let selection = Selection {
            provider: self.id,
            connection: &request.connection,
            base_url: &configuration.base_url,
            model: &info,
            overrides: request.overrides.as_ref(),
        };
        let route = route::resolve(&selection, self.facts)?;
        route.check_execution()?;
        let level = request.thinking_level.or(default_thinking_level);
        if level.is_some_and(|level| !thinking_levels.contains(&level)) {
            return Err(Error::UnsupportedThinkingLevel);
        }
        let options = options::resolve(
            &selection,
            self.facts,
            &thinking_levels,
            level,
            &route,
            request.service_tier.as_deref(),
        )?;
        let output = output::resolve(&selection, route.wire, &options)?;
        let adapter = request
            .overrides
            .as_ref()
            .and_then(|o| o.adapter.clone())
            .unwrap_or_else(|| {
                match route.wire {
                    Wire::OpenaiChatCompletions => "chat-completions",
                    Wire::OpenaiResponses => "responses",
                    Wire::AnthropicMessages => "anthropic-messages",
                }
                .into()
            });
        if self.id == "deepseek"
            && canonical_endpoint.as_deref() == Some(configuration.base_url.as_str())
            && route.wire == Wire::OpenaiResponses
            && let Some(web_search) = self
                .facts
                .models
                .get(&info.id)
                .and_then(|model| model.metadata.capabilities)
                .and_then(|capabilities| capabilities.web_search)
        {
            info.capabilities.get_or_insert_default().web_search = request
                .overrides
                .as_ref()
                .and_then(|overrides| overrides.capabilities.as_ref())
                .and_then(|capabilities| capabilities.web_search)
                .or(Some(web_search));
        }
        let is_canonical_endpoint =
            canonical_endpoint.as_deref() == Some(configuration.base_url.as_str());
        let media_transport = match route.kind {
            maka_agent_ports::model::ProviderKind::OpenaiResponses
                if self.id == "openai" && is_canonical_endpoint =>
            {
                maka_agent_facts::configuration::MediaTransportCapabilities {
                    files_api: true,
                    server_video_read: true,
                    inline_video_file: false,
                }
            }
            maka_agent_ports::model::ProviderKind::OpenaiResponses if self.id == "magpie" => {
                maka_agent_facts::configuration::MediaTransportCapabilities {
                    files_api: false,
                    server_video_read: false,
                    inline_video_file: true,
                }
            }
            _ => maka_agent_facts::configuration::MediaTransportCapabilities::default(),
        };
        let ephemeral_effort = is_canonical_endpoint
            && info.capabilities.and_then(|c| c.reasoning) != Some(false)
            && match (self.id, &route.kind) {
                ("openai", maka_agent_ports::model::ProviderKind::OpenaiResponses) => true,
                ("anthropic", maka_agent_ports::model::ProviderKind::Anthropic) => {
                    options::accepts_effort_updates(&info.id)
                }
                _ => false,
            };
        if matches!(
            route.kind,
            maka_agent_ports::model::ProviderKind::OpenaiResponses
                | maka_agent_ports::model::ProviderKind::OpenResponses(_)
        ) && !media_transport.files_api
            && !media_transport.inline_video_file
            && let Some(modalities) = info.modalities.as_mut()
        {
            modalities
                .input
                .retain(|m| *m != maka_agent_facts::configuration::ModelModality::Video);
        }
        let model = Model {
            adapter,
            protocol: route.kind,
            base_url: route.base_url,
            info,
            thinking_levels,
            provider_options: options,
            main_output_limit: output,
            request_compression: configuration.request_compression,
            media_transport,
            ephemeral_effort,
        };
        model.validate().map_err(|_| Error::InvalidPreparedModel)?;
        Ok(model)
    }
}

impl Provider for ApiProvider {
    fn validate_configuration(&self, configuration: &serde_json::Value) -> Result<(), Error> {
        self.configuration(configuration).map(|_| ())
    }

    fn resolve(&self, request: Resolve) -> BoxFuture<'_, Result<Model, Error>> {
        Box::pin(async move { self.prepare(request) })
    }

    fn authorize(
        &self,
        connection: Connection,
        credential: Option<maka_agent_facts::provider::Credential>,
        session_id: String,
    ) -> BoxFuture<'_, Result<maka_agent_ports::model::Credentials, Error>> {
        Box::pin(async move {
            self.configuration(&connection.configuration)?;
            if self.id == "commandcode" {
                return authentication::authorize_commandcode(credential, &session_id);
            }
            authentication::authorize(credential)
        })
    }

    fn authenticate(
        &self,
        request: maka_agent_ports::provider::authentication::Authenticate,
        _: maka_agent_ports::provider::Context,
    ) -> BoxFuture<'_, Result<maka_agent_facts::provider::Credential, Error>> {
        Box::pin(async move {
            self.configuration(&request.connection.configuration)?;
            authentication::authenticate(request)
        })
    }

    fn discover(
        &self,
        request: maka_agent_ports::provider::Discovery,
        context: maka_agent_ports::provider::Context,
    ) -> BoxFuture<'_, Result<Vec<ModelInfo>, Error>> {
        Box::pin(async move { effects::discover(self, request, context).await })
    }

    fn usage_limits(
        &self,
        request: maka_agent_ports::provider::UsageLimitsRequest,
        context: maka_agent_ports::provider::Context,
    ) -> BoxFuture<'_, Result<Vec<maka_agent_ports::provider::UsageLimit>, Error>> {
        Box::pin(usage::read(self, request, context))
    }

    fn verify(
        &self,
        request: maka_agent_ports::provider::Verification,
        context: maka_agent_ports::provider::Context,
    ) -> BoxFuture<'_, Result<(), Error>> {
        Box::pin(async move { effects::verify(self, request, context).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_ports::model::{
        Connect, Credentials, Error as ModelError, Socket, TextStream, Transport,
    };
    use maka_agent_ports::provider::{Context, Verification, authentication::Credential};
    use maka_capabilities::http;
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use tokio_util::sync::CancellationToken;

    struct CaptureTransport {
        requests: Mutex<Vec<http::Request>>,
    }

    struct EmptyBody;

    impl http::Body for EmptyBody {
        fn next(&self) -> BoxFuture<'_, Result<Option<Vec<u8>>, http::Error>> {
            Box::pin(async { Ok(None) })
        }

        fn cancel(&self) {}

        fn close(&self) -> BoxFuture<'_, Result<(), http::Error>> {
            Box::pin(async { Ok(()) })
        }
    }

    impl Transport for CaptureTransport {
        fn identity(&self) -> u64 {
            1
        }

        fn request(
            &self,
            request: http::Request,
            _cancellation: CancellationToken,
        ) -> BoxFuture<'_, Result<http::Response, ModelError>> {
            let url = request.url.clone();
            self.requests.lock().unwrap().push(request);
            Box::pin(async move {
                Ok(http::Response {
                    head: http::Head {
                        status: 200,
                        url,
                        headers: vec![],
                    },
                    body: Arc::new(EmptyBody),
                })
            })
        }

        fn connect(&self, _: Connect) -> BoxFuture<'_, Result<Arc<dyn Socket>, ModelError>> {
            Box::pin(async { Err(ModelError::Adapter("unexpected WebSocket".into())) })
        }

        fn send_text(
            &self,
            _: Arc<dyn Socket>,
            _: TextStream,
        ) -> BoxFuture<'_, Result<(), ModelError>> {
            Box::pin(async { Err(ModelError::Adapter("unexpected WebSocket".into())) })
        }
    }

    fn definition(provider: &str) -> Definition {
        let snapshot = Arc::new(crate::catalog::Snapshot::bundled().unwrap());
        ApiProviders::definition(provider, snapshot).unwrap()
    }

    #[tokio::test]
    async fn commandcode_authorize_emits_and_validates_session_id_header() {
        let commandcode = definition("commandcode");
        let connection = Connection {
            id: "commandcode-conn".into(),
            revision: 1,
            configuration: commandcode
                .configure(json!({"baseUrl": "https://api.commandcode.ai/provider/v1"}))
                .unwrap(),
        };
        let credential = Some(Credential {
            secret: "sk-cc-test".into(),
            refresh_at: None,
        });
        let maka_session = format!("ma_{}_{}", "a".repeat(64), "b".repeat(32));

        let credentials = commandcode
            .authorize(connection.clone(), credential.clone(), maka_session.clone())
            .await
            .unwrap();
        let Credentials::RequestHeaders(headers) = credentials else {
            panic!("expected Command Code authorize to return RequestHeaders");
        };
        assert_eq!(
            headers.get("authorization").map(String::as_str),
            Some("Bearer sk-cc-test")
        );
        assert_eq!(
            headers.get("commandcode-session-id").map(String::as_str),
            Some(maka_session.as_str())
        );

        let max_session = "x".repeat(256);
        let max_credentials = commandcode
            .authorize(connection.clone(), credential.clone(), max_session.clone())
            .await
            .unwrap();
        assert!(matches!(
            max_credentials,
            Credentials::RequestHeaders(ref headers)
                if headers.get("commandcode-session-id").map(String::as_str)
                    == Some(max_session.as_str())
        ));

        let keyless_auth = commandcode
            .authorize(connection.clone(), None, maka_session.clone())
            .await
            .unwrap();
        let Credentials::RequestHeaders(keyless_headers) = keyless_auth else {
            panic!("expected keyless Command Code authorize to return RequestHeaders");
        };
        assert!(!keyless_headers.contains_key("authorization"));
        assert_eq!(
            keyless_headers
                .get("commandcode-session-id")
                .map(String::as_str),
            Some(maka_session.as_str())
        );

        let overlong = "x".repeat(257);
        for invalid in [
            "",
            "   ",
            " sess",
            "sess ",
            "a\nb",
            "a\tb",
            "会话",
            overlong.as_str(),
        ] {
            let err = commandcode
                .authorize(connection.clone(), credential.clone(), invalid.into())
                .await;
            assert!(
                matches!(err, Err(Error::Invalid(_))),
                "expected invalid session id error for {invalid:?}"
            );
        }

        let openai = definition("openai");
        let openai_conn = Connection {
            id: "openai-conn".into(),
            revision: 1,
            configuration: openai
                .configure(json!({"baseUrl": "https://api.openai.com/v1"}))
                .unwrap(),
        };
        let openai_creds = openai
            .authorize(openai_conn, credential, maka_session)
            .await
            .unwrap();
        assert!(matches!(
            openai_creds,
            Credentials::ApiKey(ref key) if key == "sk-cc-test"
        ));
    }

    #[tokio::test]
    async fn commandcode_verify_attaches_session_id_and_replaces_legacy_custom_session_id_header() {
        let commandcode = definition("commandcode");
        let connection = Connection {
            id: "commandcode-conn".into(),
            revision: 1,
            configuration: commandcode
                .configure(json!({"baseUrl": "https://api.commandcode.ai/provider/v1"}))
                .unwrap(),
        };
        let credential = Some(Credential {
            secret: "sk-cc-test".into(),
            refresh_at: None,
        });
        let transport = Arc::new(CaptureTransport {
            requests: Mutex::new(vec![]),
        });
        let context = || Context {
            transport: transport.clone(),
            cancellation: CancellationToken::new(),
            interaction: None,
        };

        for _ in 0..2 {
            commandcode
                .verify(
                    Verification {
                        connection: connection.clone(),
                        credential: credential.clone(),
                        request_headers: Default::default(),
                        model: ModelInfo::new("openai/gpt-5"),
                        overrides: None,
                        request_body_overlay: None,
                    },
                    context(),
                )
                .await
                .unwrap();
        }

        // Legacy saved CommandCode-Session-Id headers (any casing) are stripped so
        // the generated per-probe session id always wins, while unrelated custom
        // headers stay intact.
        for header_name in ["CommandCode-Session-Id", "commandcode-session-id"] {
            commandcode
                .verify(
                    Verification {
                        connection: connection.clone(),
                        credential: credential.clone(),
                        request_headers: BTreeMap::from([
                            (header_name.into(), "legacy-static-id".into()),
                            ("X-Custom".into(), "keep-me".into()),
                        ]),
                        model: ModelInfo::new("openai/gpt-5"),
                        overrides: None,
                        request_body_overlay: None,
                    },
                    context(),
                )
                .await
                .unwrap();
        }

        // Conflicting authentication headers are still rejected.
        let auth_conflict = commandcode
            .verify(
                Verification {
                    connection: connection.clone(),
                    credential: credential.clone(),
                    request_headers: BTreeMap::from([(
                        "Authorization".into(),
                        "Bearer sk-other".into(),
                    )]),
                    model: ModelInfo::new("openai/gpt-5"),
                    overrides: None,
                    request_body_overlay: None,
                },
                context(),
            )
            .await;
        assert!(matches!(auth_conflict, Err(Error::Invalid(_))));

        // Other providers do not receive a generated commandcode-session-id header
        // and keep any custom headers untouched.
        let openai = definition("openai");
        let openai_conn = Connection {
            id: "openai-conn".into(),
            revision: 1,
            configuration: openai
                .configure(json!({"baseUrl": "https://api.openai.com/v1"}))
                .unwrap(),
        };
        openai
            .verify(
                Verification {
                    connection: openai_conn,
                    credential,
                    request_headers: BTreeMap::from([(
                        "CommandCode-Session-Id".into(),
                        "pass-through".into(),
                    )]),
                    model: ModelInfo::new("gpt-5.2"),
                    overrides: None,
                    request_body_overlay: None,
                },
                context(),
            )
            .await
            .unwrap();

        let requests = transport.requests.lock().unwrap();
        assert_eq!(requests.len(), 5);

        fn header<'a>(req: &'a http::Request, name: &str) -> Option<&'a str> {
            req.headers
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        }

        let first_id = header(&requests[0], "commandcode-session-id")
            .expect("verify request must include commandcode-session-id");
        let second_id = header(&requests[1], "commandcode-session-id")
            .expect("second verify request must include commandcode-session-id");
        assert!(!first_id.is_empty() && first_id.len() <= 256);
        assert!(first_id.bytes().all(|b| (0x20..=0x7e).contains(&b)));
        assert_ne!(first_id, second_id);

        let legacy_first_id = header(&requests[2], "commandcode-session-id")
            .expect("legacy verify request must include generated commandcode-session-id");
        let legacy_second_id = header(&requests[3], "commandcode-session-id")
            .expect("second legacy verify request must include generated commandcode-session-id");
        assert_ne!(legacy_first_id, "legacy-static-id");
        assert_ne!(legacy_second_id, "legacy-static-id");
        assert_ne!(legacy_first_id, legacy_second_id);
        assert!(legacy_first_id.bytes().all(|b| (0x20..=0x7e).contains(&b)));
        assert_eq!(header(&requests[2], "x-custom"), Some("keep-me"));
        assert_eq!(
            header(&requests[2], "authorization"),
            Some("Bearer sk-cc-test")
        );

        assert_eq!(
            header(&requests[4], "commandcode-session-id"),
            Some("pass-through")
        );
    }

    #[tokio::test]
    async fn magpie_defaults_to_zstd_request_compression_and_allows_opt_out() {
        let magpie = definition("magpie");
        assert_eq!(
            magpie.descriptor().configuration_defaults["requestCompression"],
            json!("zstd")
        );
        assert_eq!(
            magpie.configure(json!({})).unwrap()["requestCompression"],
            json!("zstd")
        );

        let omitted_conn = Connection {
            id: "magpie-omitted".into(),
            revision: 1,
            configuration: json!({"baseUrl": "http://127.0.0.1:3425/v1"}),
        };
        let resolved = magpie
            .prepare(Resolve {
                service_tier: None,
                connection: omitted_conn.clone(),
                model: ModelInfo::new("gpt-5.4"),
                overrides: None,
                thinking_level: None,
            })
            .await
            .unwrap();
        assert_eq!(resolved.request_compression, RequestCompression::Zstd);

        let transport = Arc::new(CaptureTransport {
            requests: Mutex::new(Vec::new()),
        });
        magpie
            .verify(
                Verification {
                    connection: omitted_conn,
                    credential: None,
                    request_headers: BTreeMap::new(),
                    model: ModelInfo::new("gpt-5.4"),
                    overrides: None,
                    request_body_overlay: None,
                },
                Context {
                    transport: transport.clone(),
                    cancellation: CancellationToken::new(),
                    interaction: None,
                },
            )
            .await
            .unwrap();
        {
            let requests = transport.requests.lock().unwrap();
            assert_eq!(requests.len(), 1);
            assert!(
                requests[0]
                    .headers
                    .iter()
                    .any(|(k, v)| k == "content-encoding" && v == "zstd"),
                "magpie verify should send content-encoding: zstd by default"
            );
        }

        let opted_out = magpie
            .prepare(Resolve {
                service_tier: None,
                connection: Connection {
                    id: "magpie-none".into(),
                    revision: 1,
                    configuration: json!({
                        "baseUrl": "http://127.0.0.1:3425/v1",
                        "requestCompression": "none",
                    }),
                },
                model: ModelInfo::new("gpt-5.4"),
                overrides: None,
                thinking_level: None,
            })
            .await
            .unwrap();
        assert_eq!(opted_out.request_compression, RequestCompression::None);

        assert!(
            magpie
                .validate_configuration(&json!({
                    "baseUrl": "http://127.0.0.1:3425/v1",
                    "requestCompression": null,
                }))
                .is_err()
        );

        let openai = definition("openai");
        assert!(
            openai
                .descriptor()
                .configuration_defaults
                .get("requestCompression")
                .is_none()
        );
        let openai_resolved = openai
            .prepare(Resolve {
                service_tier: None,
                connection: Connection {
                    id: "openai-default".into(),
                    revision: 1,
                    configuration: json!({"baseUrl": "https://api.openai.com/v1"}),
                },
                model: ModelInfo::new("gpt-5.2"),
                overrides: None,
                thinking_level: None,
            })
            .await
            .unwrap();
        assert_eq!(
            openai_resolved.request_compression,
            RequestCompression::None
        );
    }
}
