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

use maka_agent_facts::configuration::ApiProtocol;
use maka_agent_facts::configuration::ModelInfo;
use maka_agent_facts::configuration::ModelOverride;
use maka_agent_facts::execution::ThinkingLevel::High;
use maka_agent_facts::execution::ThinkingLevel::Low;
use maka_agent_facts::execution::ThinkingLevel::Max;
use maka_agent_facts::execution::ThinkingLevel::Medium;
use maka_agent_facts::execution::ThinkingLevel::Off;
use maka_agent_facts::execution::ThinkingLevel::Xhigh;
use maka_agent_facts::model::request::ProviderKind;
use maka_agent_ports::provider::Connection;
use maka_agent_ports::provider::Definition;
use maka_agent_ports::provider::Resolve;
use maka_providers::api::ApiProviders;
use serde_json::json;

mod policy;

#[tokio::test]
async fn magpie_discovery_preserves_advertised_model_capabilities() {
    use super::DiscoveryTransport;
    use maka_agent_facts::configuration::ModelModality::{Audio, Image, Pdf, Text, Video};
    use maka_agent_facts::execution::ThinkingLevel::Ultra;
    use maka_agent_ports::provider::{Context, Discovery};
    use std::sync::{Arc, Mutex};
    use tokio_util::sync::CancellationToken;

    let binding = binding("magpie");
    let transport = Arc::new(DiscoveryTransport {
        requests: Mutex::new(vec![]),
        response: json!({"data":[
            {
                "id":"codex/gpt-6.2-sol","display_name":"GPT-6.2-Sol",
                "context_length":500000,"context_window":500000,
                "max_input_tokens":500000,"max_output_tokens":128000,
                "modalities":{"input":["text","image"]},
                "reasoning":true,"reasoning_levels":["low","medium","high","xhigh","max","ultra"],
                "supported_parameters":["tools","tool_choice","reasoning"],
                "tool_call":true,"web_search":"native"
            },
            {"id":"gemini/gemini-3.1-pro-preview","modalities":{"input":["text","image","audio","video","pdf"]}},
            {"id":"fixture/text","modalities":{"input":["text"],"output":["text"]}},
            {"id":"fixture/unknown"},
            {"id":"fixture/generator","kind":"image"}
        ]}),
    });
    let discovered = binding
        .discover(
            Discovery {
                connection: request(&binding, "unused", ModelOverride::default()).connection,
                credential: None,
                request_headers: Default::default(),
            },
            Context {
                transport: transport.clone(),
                cancellation: CancellationToken::new(),
                interaction: None,
            },
        )
        .await
        .unwrap();
    let [sol, gemini, text, unknown, generator] = discovered.as_slice() else {
        panic!("unexpected model inventory: {discovered:?}");
    };
    assert_eq!(sol.id, "codex/gpt-6.2-sol");
    assert_eq!(sol.display_name.as_deref(), Some("GPT-6.2-Sol"));
    assert_eq!(sol.context_window, Some(500_000));
    assert_eq!(sol.input_limit, Some(500_000));
    assert_eq!(sol.max_output_tokens, Some(128_000));
    let capabilities = sol.capabilities.unwrap();
    assert_eq!(capabilities.vision, Some(true));
    assert_eq!(capabilities.reasoning, Some(true));
    assert_eq!(capabilities.function_calling, Some(true));
    assert_eq!(capabilities.web_search, Some(true));
    assert_eq!(sol.modalities.as_ref().unwrap().input, [Text, Image]);
    assert_eq!(
        sol.thinking_levels.as_deref(),
        Some([Low, Medium, High, Xhigh, Max, Ultra].as_slice())
    );
    assert_eq!(gemini.id, "gemini/gemini-3.1-pro-preview");
    assert_eq!(gemini.capabilities.unwrap().vision, Some(true));
    assert_eq!(
        gemini.modalities.as_ref().unwrap().input,
        [Text, Image, Audio, Video, Pdf]
    );
    assert_eq!(text.capabilities.unwrap().vision, Some(false));
    assert_eq!(text.modalities.as_ref().unwrap().output, [Text]);
    assert_eq!(unknown.capabilities.unwrap().vision, None);
    assert_eq!(unknown.modalities, None);
    assert_eq!(generator.id, "fixture/generator");
    let gen_caps = generator.capabilities.unwrap();
    assert_eq!(gen_caps.image_generation, Some(true));
    assert_eq!(gen_caps.chat, Some(false));
    assert_eq!(gen_caps.web_search, None);

    let requests = transport.requests.lock().unwrap();
    let [request] = requests.as_slice() else {
        panic!("expected one discovery request");
    };
    assert_eq!(request.url, "https://relay.test/v1/models");
    assert!(
        request
            .headers
            .iter()
            .any(|(name, value)| name == "x-magpie-drawers" && value == "1")
    );
}

#[test]
fn image_generation_routing_prefers_active_connection_and_falls_back_deterministically() {
    use maka_agent_facts::configuration::policy::ImageGenerationPolicy;
    use maka_agent_facts::configuration::{
        ConnectionCatalogEntry, ModelCapabilities, ModelModalities, ModelModality,
    };
    use maka_agent_facts::provider::Identity;
    use maka_plugin_core::scope::Scope;
    use maka_providers::image_generation::{ImageWire, resolve};

    let codex_conn = ConnectionCatalogEntry {
        connection_id: "conn-codex".into(),
        revision: 1,
        slug: "chatgpt".into(),
        name: "ChatGPT".into(),
        provider: Identity {
            package_id: maka_providers::codex::ID.into(),
            entry_id: maka_providers::codex::ID.into(),
            scope: Scope::Profile,
            name: "chatgpt".into(),
        },
        configuration: json!({}),
        enabled: true,
        models: vec![ModelInfo::new("gpt-6-astra")],
        enabled_model_ids: vec!["gpt-6-astra".into()],
        model_overrides: None,
        request_body_overlay: None,
        model_source: None,
        models_fetched_at: None,
        last_test: None,
    };
    let mut magpie_img = ModelInfo::new("codex/gpt-image-2");
    magpie_img.capabilities = Some(ModelCapabilities {
        chat: Some(false),
        image_generation: Some(true),
        ..Default::default()
    });
    let magpie_conn = ConnectionCatalogEntry {
        connection_id: "conn-magpie".into(),
        revision: 1,
        slug: "magpie".into(),
        name: "Magpie".into(),
        provider: Identity {
            package_id: maka_providers::api::ID.into(),
            entry_id: maka_providers::api::ID.into(),
            scope: Scope::Profile,
            name: "magpie".into(),
        },
        configuration: json!({"baseUrl": "https://magpie.example/v1"}),
        enabled: true,
        models: vec![ModelInfo::new("claude/sonnet"), magpie_img],
        enabled_model_ids: vec!["claude/sonnet".into()],
        model_overrides: None,
        request_body_overlay: None,
        model_source: None,
        models_fetched_at: None,
        last_test: None,
    };
    let mut or_chat_img = ModelInfo::new("google/gemini-3-pro-image");
    or_chat_img.capabilities = Some(ModelCapabilities {
        image_generation: Some(true),
        ..Default::default()
    });
    or_chat_img.modalities = Some(ModelModalities {
        input: vec![ModelModality::Text, ModelModality::Image],
        output: vec![ModelModality::Text, ModelModality::Image],
    });
    let mut or_only_img = ModelInfo::new("black-forest-labs/flux.2-pro");
    or_only_img.capabilities = Some(ModelCapabilities {
        chat: Some(false),
        image_generation: Some(true),
        ..Default::default()
    });
    or_only_img.modalities = Some(ModelModalities {
        input: vec![ModelModality::Text],
        output: vec![ModelModality::Image],
    });
    let openrouter_conn = ConnectionCatalogEntry {
        connection_id: "conn-or".into(),
        revision: 1,
        slug: "openrouter".into(),
        name: "OpenRouter".into(),
        provider: Identity {
            package_id: maka_providers::api::ID.into(),
            entry_id: maka_providers::api::ID.into(),
            scope: Scope::Profile,
            name: "openrouter".into(),
        },
        configuration: json!({}),
        enabled: true,
        models: vec![or_only_img, or_chat_img],
        enabled_model_ids: vec![],
        model_overrides: None,
        request_body_overlay: None,
        model_source: None,
        models_fetched_at: None,
        last_test: None,
    };
    let connections = vec![openrouter_conn, magpie_conn, codex_conn];

    // Active connection wins when it provides an image model.
    let active_magpie = resolve(
        &ImageGenerationPolicy::Auto,
        &connections,
        Some("conn-magpie"),
        None,
    )
    .unwrap();
    assert_eq!(active_magpie.connection_id, "conn-magpie");
    assert_eq!(active_magpie.model_id, "codex/gpt-image-2");
    assert_eq!(active_magpie.wire, ImageWire::OpenAiImages);

    // Cross-connection fallback prefers ChatGPT subscription (built-in gpt-image-2 even without discovered image models).
    let fallback = resolve(
        &ImageGenerationPolicy::Auto,
        &connections,
        Some("conn-anthropic"),
        None,
    )
    .unwrap();
    assert_eq!(fallback.connection_id, "conn-codex");
    assert_eq!(
        fallback.model_id,
        maka_providers::codex::DEFAULT_IMAGE_MODEL
    );
    assert_eq!(fallback.wire, ImageWire::CodexImages);

    // OpenRouter splits chat-multimodal vs image-only wires.
    let or_chat = resolve(
        &ImageGenerationPolicy::Target {
            host_root_id: None,
            connection_id: "conn-or".into(),
            model_id: "google/gemini-3-pro-image".into(),
        },
        &connections,
        None,
        None,
    )
    .unwrap();
    assert_eq!(or_chat.wire, ImageWire::OpenRouterChat);
    let or_img = resolve(
        &ImageGenerationPolicy::Target {
            host_root_id: None,
            connection_id: "conn-or".into(),
            model_id: "black-forest-labs/flux.2-pro".into(),
        },
        &connections,
        None,
        None,
    )
    .unwrap();
    assert_eq!(or_img.wire, ImageWire::OpenRouterImages);

    assert!(
        resolve(
            &ImageGenerationPolicy::Disabled,
            &connections,
            Some("conn-magpie"),
            None,
        )
        .is_none()
    );
}

#[test]
fn openai_and_xai_bare_discovered_ids_enrich_from_public_snapshot_and_strip_responses_base() {
    use maka_agent_facts::configuration::{ConnectionCatalogEntry, ModelInfo};
    use maka_agent_facts::provider::Identity;
    use maka_plugin_core::scope::Scope;
    use maka_providers::image_generation::{ImageWire, base_url_for, candidates};

    let snap = snapshot();
    let openai_conn = ConnectionCatalogEntry {
        connection_id: "conn-openai".into(),
        revision: 1,
        slug: "openai".into(),
        name: "OpenAI".into(),
        enabled: true,
        provider: Identity {
            package_id: maka_providers::api::ID.into(),
            entry_id: maka_providers::api::ID.into(),
            scope: Scope::Profile,
            name: "openai".into(),
        },
        configuration: json!({ "baseUrl": "https://proxy.example.com/v1/responses" }),
        models: vec![ModelInfo::new("gpt-5.5"), ModelInfo::new("gpt-image-2")],
        enabled_model_ids: vec!["gpt-5.5".into()],
        model_overrides: None,
        request_body_overlay: None,
        model_source: None,
        models_fetched_at: None,
        last_test: None,
    };
    let xai_conn = ConnectionCatalogEntry {
        connection_id: "conn-xai".into(),
        revision: 1,
        slug: "xai".into(),
        name: "xAI".into(),
        enabled: true,
        provider: Identity {
            package_id: maka_providers::api::ID.into(),
            entry_id: maka_providers::api::ID.into(),
            scope: Scope::Profile,
            name: "xai".into(),
        },
        configuration: json!({ "baseUrl": "https://api.x.ai/v1" }),
        models: vec![ModelInfo::new("grok-imagine-image-2.0")],
        enabled_model_ids: vec![],
        model_overrides: None,
        request_body_overlay: None,
        model_source: None,
        models_fetched_at: None,
        last_test: None,
    };

    // Without snapshot, bare IDs have no capabilities; with snapshot, discovered IDs resolve.
    assert!(candidates(&[openai_conn.clone(), xai_conn.clone()], None).is_empty());
    let found = candidates(&[openai_conn.clone(), xai_conn], Some(&snap));
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].model_id, "gpt-image-2");
    assert_eq!(found[0].wire, ImageWire::OpenAiImages);
    assert_eq!(found[1].model_id, "grok-imagine-image-2.0");
    assert_eq!(found[1].wire, ImageWire::XaiImages);
    assert_eq!(found[1].display_name, "Grok Imagine Image 2.0");

    // Undiscovered OpenAI image models (e.g. gpt-image-1.5) are NOT fabricated from snapshot.
    assert!(!found.iter().any(|c| c.model_id == "gpt-image-1.5"));

    // Responses-style base URL reduces to the API base before appending /images/*.
    assert_eq!(
        base_url_for(&openai_conn).unwrap(),
        "https://proxy.example.com/v1"
    );
}

#[tokio::test]
async fn openrouter_discovery_requests_text_and_image_modalities() {
    use super::DiscoveryTransport;
    use maka_agent_facts::provider::Credential;
    use maka_agent_ports::provider::{Context, Discovery};
    use std::sync::{Arc, Mutex};
    use tokio_util::sync::CancellationToken;

    let provider = binding("openrouter");
    let configuration = provider
        .configure(json!({"baseUrl":"https://openrouter.test/api/v1"}))
        .unwrap();
    let transport = Arc::new(DiscoveryTransport {
        requests: Mutex::new(vec![]),
        response: json!({
            "data": [
                {
                    "id": "black-forest-labs/flux.2-pro",
                    "name": "FLUX.2 Pro",
                    "endpoints": ["/api/v1/images"],
                    "architecture": {
                        "input_modalities": ["text", "image"],
                        "output_modalities": ["image"]
                    }
                },
                {
                    "id": "openai/gpt-image-2.6-flare:batch",
                    "name": "GPT Image 2.6 Flare (batch)",
                    "endpoints": ["/api/v1/batches"],
                    "architecture": {
                        "input_modalities": ["text", "image"],
                        "output_modalities": ["image"]
                    }
                },
                {
                    "id": "google/gemini-3-pro-image",
                    "name": "Nano Banana Pro",
                    "endpoints": ["/api/v1/chat/completions"],
                    "architecture": {
                        "input_modalities": ["text", "image"],
                        "output_modalities": ["text", "image"]
                    }
                }
            ]
        }),
    });
    let discovered = provider
        .discover(
            Discovery {
                connection: Connection {
                    id: "conn-or".into(),
                    revision: 1,
                    configuration,
                },
                credential: Some(Credential {
                    secret: "sk-or-test".into(),
                    refresh_at: None,
                }),
                request_headers: Default::default(),
            },
            Context {
                transport: transport.clone(),
                cancellation: CancellationToken::new(),
                interaction: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(discovered.len(), 3);
    let flux = discovered
        .iter()
        .find(|m| m.id == "black-forest-labs/flux.2-pro")
        .unwrap();
    assert_eq!(flux.capabilities.unwrap().image_generation, Some(true));
    assert_eq!(flux.capabilities.unwrap().chat, Some(false));

    let batch = discovered
        .iter()
        .find(|m| m.id == "openai/gpt-image-2.6-flare:batch")
        .unwrap();
    assert_eq!(batch.capabilities.unwrap().image_generation, Some(false));
    assert_eq!(batch.capabilities.unwrap().chat, Some(false));

    let requests = transport.requests.lock().unwrap();
    let [request] = requests.as_slice() else {
        panic!("expected one discovery request");
    };
    assert_eq!(
        request.url,
        "https://openrouter.test/api/v1/models?output_modalities=text%2Cimage"
    );
}

fn fireworks_account_route(
    url: &str,
) -> Option<Result<(u16, Vec<u8>), maka_agent_ports::model::Error>> {
    match url {
        "https://api.fireworks.ai/v1/accounts?pageSize=200" => Some(Ok((
            200,
            serde_json::to_vec(&json!({
                "accounts": [{"name": "accounts/acme"}]
            }))
            .unwrap(),
        ))),
        "https://api.fireworks.ai/v1/accounts/acme/models?filter=supports_serverless%3Dtrue&pageSize=200" => {
            Some(Ok((
                200,
                serde_json::to_vec(&json!({
                    "models": [{
                        "name": "accounts/acme/models/custom-ft",
                        "displayName": "Acme FT"
                    }]
                }))
                .unwrap(),
            )))
        }
        "https://api.fireworks.ai/v1/accounts/fireworks/models?filter=supports_serverless%3Dtrue&pageSize=200" => {
            Some(Ok((
                200,
                serde_json::to_vec(&json!({
                    "models": [{
                        "name": "accounts/fireworks/models/deepseek-v4p1-flash",
                        "displayName": "DeepSeek V4.1 Flash",
                        "contextLength": 1_000_000,
                        "supportsImageInput": false,
                        "supportsTools": true
                    }]
                }))
                .unwrap(),
            )))
        }
        _ => None,
    }
}

#[tokio::test]
async fn fireworks_discovery_supplements_account_models_with_inference_catalog() {
    use super::RoutedTransport;
    use maka_agent_facts::provider::Credential;
    use maka_agent_ports::model::Error as ModelError;
    use maka_agent_ports::provider::{Context, Discovery, Error};
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    let provider = binding("fireworks-ai");
    let connection = Connection {
        id: "conn-fireworks".into(),
        revision: 1,
        configuration: provider.configure(json!({})).unwrap(),
    };
    let credential = Some(Credential {
        secret: "fw-test-key".into(),
        refresh_at: None,
    });

    let transport = Arc::new(RoutedTransport::new(move |req| {
        if let Some(response) = fireworks_account_route(&req.url) {
            return response;
        }
        if req.url == "https://api.fireworks.ai/inference/v1/models" {
            return Ok((
                200,
                serde_json::to_vec(&json!({
                    "object": "list",
                    "data": [
                        {
                            "id": "accounts/fireworks/models/deepseek-v4p1-flash",
                            "object": "model",
                            "display_name": "Inference Name Should Not Replace Account Metadata",
                            "context_length": 12_345
                        },
                        {
                            "id": "accounts/fireworks/routers/deepseek-v4p1-flash-1214-ultrafast",
                            "object": "model",
                            "context_length": 131_072
                        }
                    ]
                }))
                .unwrap(),
            ));
        }
        panic!("unexpected Fireworks discovery URL: {}", req.url);
    }));
    let discovery = || Discovery {
        connection: connection.clone(),
        credential: credential.clone(),
        request_headers: Default::default(),
    };
    let discovered = provider
        .discover(
            discovery(),
            Context {
                transport: transport.clone(),
                cancellation: CancellationToken::new(),
                interaction: None,
            },
        )
        .await
        .unwrap();
    let [custom, base, router] = discovered.as_slice() else {
        panic!("unexpected Fireworks inventory: {discovered:?}");
    };
    assert_eq!(custom.id, "accounts/acme/models/custom-ft");
    assert_eq!(custom.display_name.as_deref(), Some("Acme FT"));
    assert_eq!(base.id, "accounts/fireworks/models/deepseek-v4p1-flash");
    assert_eq!(base.display_name.as_deref(), Some("DeepSeek V4.1 Flash"));
    assert_eq!(base.context_window, Some(1_000_000));
    let base_caps = base.capabilities.unwrap();
    assert_eq!(base_caps.vision, Some(false));
    assert_eq!(base_caps.function_calling, Some(true));
    assert_eq!(
        router.id,
        "accounts/fireworks/routers/deepseek-v4p1-flash-1214-ultrafast"
    );
    assert_eq!(router.context_window, Some(131_072));
    {
        let requests = transport.requests.lock().unwrap();
        let urls: Vec<_> = requests.iter().map(|req| req.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://api.fireworks.ai/v1/accounts?pageSize=200",
                "https://api.fireworks.ai/v1/accounts/acme/models?filter=supports_serverless%3Dtrue&pageSize=200",
                "https://api.fireworks.ai/v1/accounts/fireworks/models?filter=supports_serverless%3Dtrue&pageSize=200",
                "https://api.fireworks.ai/inference/v1/models",
            ]
        );
        assert!(
            requests
                .last()
                .unwrap()
                .headers
                .iter()
                .any(|(name, value)| name == "authorization" && value == "Bearer fw-test-key")
        );
    }
    let prepared = provider
        .prepare(Resolve {
            service_tier: None,
            connection: connection.clone(),
            model: router.clone(),
            overrides: None,
            thinking_level: None,
        })
        .await
        .unwrap();
    assert_eq!(prepared.info.id, router.id);

    for unavailable in [
        Ok((403, Vec::new())),
        Ok((404, Vec::new())),
        Ok((200, b"<html>proxy error</html>".to_vec())),
        Err(ModelError::Adapter("inference catalog unreachable".into())),
    ] {
        let transport = Arc::new(RoutedTransport::new(move |req| {
            if let Some(response) = fireworks_account_route(&req.url) {
                return response;
            }
            if req.url == "https://api.fireworks.ai/inference/v1/models" {
                return match &unavailable {
                    Ok((status, body)) => Ok((*status, body.clone())),
                    Err(_) => Err(ModelError::Adapter("inference catalog unreachable".into())),
                };
            }
            panic!("unexpected Fireworks discovery URL: {}", req.url);
        }));
        let fallback = provider
            .discover(
                discovery(),
                Context {
                    transport,
                    cancellation: CancellationToken::new(),
                    interaction: None,
                },
            )
            .await
            .unwrap();
        let ids: Vec<_> = fallback.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "accounts/acme/models/custom-ft",
                "accounts/fireworks/models/deepseek-v4p1-flash",
            ]
        );
    }

    let cancellation = CancellationToken::new();
    let cancel_on_inference = cancellation.clone();
    let cancelled_transport = Arc::new(RoutedTransport::new(move |req| {
        if let Some(response) = fireworks_account_route(&req.url) {
            return response;
        }
        if req.url == "https://api.fireworks.ai/inference/v1/models" {
            cancel_on_inference.cancel();
            return Err(ModelError::Adapter("cancelled".into()));
        }
        panic!("unexpected Fireworks discovery URL: {}", req.url);
    }));
    assert!(matches!(
        provider
            .discover(
                discovery(),
                Context {
                    transport: cancelled_transport,
                    cancellation,
                    interaction: None,
                },
            )
            .await,
        Err(Error::Cancelled)
    ));

    let failed_accounts = Arc::new(RoutedTransport::new(|req| {
        if req.url == "https://api.fireworks.ai/v1/accounts?pageSize=200" {
            return Ok((401, Vec::new()));
        }
        panic!("unexpected Fireworks discovery URL: {}", req.url);
    }));
    assert!(matches!(
        provider
            .discover(
                discovery(),
                Context {
                    transport: failed_accounts.clone(),
                    cancellation: CancellationToken::new(),
                    interaction: None,
                },
            )
            .await,
        Err(Error::Http(401))
    ));
    assert_eq!(failed_accounts.requests.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn fireworks_discovery_bounds_stalled_inference_catalog_while_preserving_cancellation() {
    use super::Body;
    use futures_util::future::BoxFuture;
    use maka_agent_facts::provider::Credential;
    use maka_agent_ports::model::{Connect, Error as ModelError, Socket, TextStream, Transport};
    use maka_agent_ports::provider::{Context, Discovery, Error};
    use maka_capabilities::http;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::Duration;
    use tokio::sync::Notify;
    use tokio_util::sync::CancellationToken;

    #[derive(Clone, Copy)]
    enum InferenceBehavior {
        DelayedSuccess(Duration),
        StallHeaders,
        StallBody,
    }

    struct StalledBody {
        entered: Arc<Notify>,
        cancelled: Arc<AtomicBool>,
        closed: Arc<AtomicBool>,
    }

    impl http::Body for StalledBody {
        fn next(&self) -> BoxFuture<'_, Result<Option<Vec<u8>>, http::Error>> {
            let entered = self.entered.clone();
            Box::pin(async move {
                entered.notify_one();
                std::future::pending().await
            })
        }

        fn cancel(&self) {
            self.cancelled.store(true, Ordering::SeqCst);
        }

        fn close(&self) -> BoxFuture<'_, Result<(), http::Error>> {
            let closed = self.closed.clone();
            Box::pin(async move {
                closed.store(true, Ordering::SeqCst);
                Ok(())
            })
        }
    }

    struct StallingTransport {
        behavior: InferenceBehavior,
        entered: Arc<Notify>,
        request_cancelled: Arc<AtomicBool>,
        body_cancelled: Arc<AtomicBool>,
        body_closed: Arc<AtomicBool>,
    }

    impl Transport for StallingTransport {
        fn identity(&self) -> u64 {
            1
        }

        fn request(
            &self,
            request: http::Request,
            cancellation: CancellationToken,
        ) -> BoxFuture<'_, Result<http::Response, ModelError>> {
            let url = request.url;
            if let Some(outcome) = fireworks_account_route(&url) {
                return Box::pin(async move {
                    let (status, payload) = outcome?;
                    Ok(http::Response {
                        head: http::Head {
                            status,
                            url,
                            headers: vec![],
                        },
                        body: Arc::new(Body(Mutex::new(Some(payload)))),
                    })
                });
            }
            assert_eq!(url, "https://api.fireworks.ai/inference/v1/models");
            let behavior = self.behavior;
            let entered = self.entered.clone();
            let request_cancelled = self.request_cancelled.clone();
            let body_cancelled = self.body_cancelled.clone();
            let body_closed = self.body_closed.clone();
            Box::pin(async move {
                match behavior {
                    InferenceBehavior::DelayedSuccess(delay) => {
                        tokio::time::sleep(delay).await;
                        let payload = serde_json::to_vec(&json!({
                            "object": "list",
                            "data": [{
                                "id": "accounts/fireworks/routers/deepseek-v4p1-flash-1214-ultrafast",
                                "object": "model"
                            }]
                        }))
                        .unwrap();
                        Ok(http::Response {
                            head: http::Head {
                                status: 200,
                                url,
                                headers: vec![],
                            },
                            body: Arc::new(Body(Mutex::new(Some(payload)))),
                        })
                    }
                    InferenceBehavior::StallHeaders => {
                        entered.notify_one();
                        cancellation.cancelled().await;
                        request_cancelled.store(true, Ordering::SeqCst);
                        Err(ModelError::Cancelled)
                    }
                    InferenceBehavior::StallBody => Ok(http::Response {
                        head: http::Head {
                            status: 200,
                            url,
                            headers: vec![],
                        },
                        body: Arc::new(StalledBody {
                            entered,
                            cancelled: body_cancelled,
                            closed: body_closed,
                        }),
                    }),
                }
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

    let provider = binding("fireworks-ai");
    let connection = Connection {
        id: "conn-fireworks".into(),
        revision: 1,
        configuration: provider.configure(json!({})).unwrap(),
    };
    let credential = Some(Credential {
        secret: "fw-test-key".into(),
        refresh_at: None,
    });
    let discovery = || Discovery {
        connection: connection.clone(),
        credential: credential.clone(),
        request_headers: Default::default(),
    };
    let expected_account_ids = [
        "accounts/acme/models/custom-ft",
        "accounts/fireworks/models/deepseek-v4p1-flash",
    ];

    let delayed = Arc::new(StallingTransport {
        behavior: InferenceBehavior::DelayedSuccess(Duration::from_secs(1)),
        entered: Arc::new(Notify::new()),
        request_cancelled: Arc::new(AtomicBool::new(false)),
        body_cancelled: Arc::new(AtomicBool::new(false)),
        body_closed: Arc::new(AtomicBool::new(false)),
    });
    let discovered = provider
        .discover(
            discovery(),
            Context {
                transport: delayed,
                cancellation: CancellationToken::new(),
                interaction: None,
            },
        )
        .await
        .unwrap();
    let ids: Vec<_> = discovered.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "accounts/acme/models/custom-ft",
            "accounts/fireworks/models/deepseek-v4p1-flash",
            "accounts/fireworks/routers/deepseek-v4p1-flash-1214-ultrafast",
        ]
    );

    for behavior in [
        InferenceBehavior::StallHeaders,
        InferenceBehavior::StallBody,
    ] {
        let request_cancelled = Arc::new(AtomicBool::new(false));
        let body_cancelled = Arc::new(AtomicBool::new(false));
        let body_closed = Arc::new(AtomicBool::new(false));
        let transport = Arc::new(StallingTransport {
            behavior,
            entered: Arc::new(Notify::new()),
            request_cancelled: request_cancelled.clone(),
            body_cancelled: body_cancelled.clone(),
            body_closed: body_closed.clone(),
        });
        let cancellation = CancellationToken::new();
        let started = tokio::time::Instant::now();
        let fallback = provider
            .discover(
                discovery(),
                Context {
                    transport,
                    cancellation: cancellation.clone(),
                    interaction: None,
                },
            )
            .await
            .unwrap();
        let elapsed = started.elapsed();
        assert!(elapsed > Duration::ZERO && elapsed <= Duration::from_secs(15));
        assert!(!cancellation.is_cancelled());
        let ids: Vec<_> = fallback.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, expected_account_ids);
        match behavior {
            InferenceBehavior::StallHeaders => {
                assert!(request_cancelled.load(Ordering::SeqCst));
            }
            InferenceBehavior::StallBody => {
                assert!(body_cancelled.load(Ordering::SeqCst));
                assert!(body_closed.load(Ordering::SeqCst));
            }
            InferenceBehavior::DelayedSuccess(_) => unreachable!(),
        }
    }

    for behavior in [
        InferenceBehavior::StallHeaders,
        InferenceBehavior::StallBody,
    ] {
        let entered = Arc::new(Notify::new());
        let request_cancelled = Arc::new(AtomicBool::new(false));
        let body_cancelled = Arc::new(AtomicBool::new(false));
        let body_closed = Arc::new(AtomicBool::new(false));
        let transport = Arc::new(StallingTransport {
            behavior,
            entered: entered.clone(),
            request_cancelled: request_cancelled.clone(),
            body_cancelled: body_cancelled.clone(),
            body_closed: body_closed.clone(),
        });
        let cancellation = CancellationToken::new();
        let started = tokio::time::Instant::now();
        let (result, ()) = tokio::join!(
            provider.discover(
                discovery(),
                Context {
                    transport,
                    cancellation: cancellation.clone(),
                    interaction: None,
                },
            ),
            async {
                entered.notified().await;
                cancellation.cancel();
            }
        );
        assert!(matches!(result, Err(Error::Cancelled)));
        assert_eq!(started.elapsed(), Duration::ZERO);
        match behavior {
            InferenceBehavior::StallHeaders => {
                assert!(request_cancelled.load(Ordering::SeqCst));
            }
            InferenceBehavior::StallBody => {
                assert!(body_cancelled.load(Ordering::SeqCst));
                assert!(body_closed.load(Ordering::SeqCst));
            }
            InferenceBehavior::DelayedSuccess(_) => unreachable!(),
        }
    }
}

fn snapshot() -> std::sync::Arc<maka_providers::catalog::Snapshot> {
    std::sync::Arc::new(maka_providers::catalog::Snapshot::bundled().unwrap())
}

fn binding(name: &str) -> Definition {
    ApiProviders::definition(name, snapshot()).unwrap()
}
fn request(binding: &Definition, id: &str, overrides: ModelOverride) -> Resolve {
    let configuration = binding
        .configure(json!({"baseUrl":"https://relay.test/v1"}))
        .unwrap();
    Resolve {
        service_tier: None,
        connection: Connection {
            id: "test-account".into(),
            revision: 1,
            configuration,
        },
        model: ModelInfo::new(id),
        overrides: Some(overrides),
        thinking_level: None,
    }
}

#[test]
fn configuration_admission_checks_provider_constraints() {
    let api = binding("openai");
    assert_eq!(
        api.configure(json!({})).unwrap()["baseUrl"],
        "https://api.openai.com/v1"
    );
    let gateway = "https://relay.test/v1?api-version=preview&model=voice";
    assert_eq!(
        api.configure(json!({"baseUrl":gateway})).unwrap()["baseUrl"],
        gateway
    );
    for base_url in [
        "ftp://relay.test/v1",
        "https://user:private-secret@relay.test/v1",
        "https://relay.test/v1?key=private-secret",
    ] {
        assert!(api.configure(json!({"baseUrl":base_url})).is_err());
    }
    let subscription = maka_providers::codex::Codex::new(snapshot())
        .definition()
        .unwrap();
    assert_eq!(
        subscription.configure(json!({})).unwrap()["baseUrl"],
        "https://chatgpt.com/backend-api/codex"
    );
    assert!(
        subscription
            .configure(json!({"baseUrl":"https://relay.test/v1"}))
            .is_err()
    );
}

#[tokio::test]
async fn public_provider_binding_preserves_protocol_contracts_and_explicit_policy() {
    for name in [
        "ollama",
        "localai",
        "modelbest",
        "openai-compatible",
        "openai",
    ] {
        let binding = binding(name);
        assert!(
            binding.descriptor().anonymous,
            "{name} should allow optional API key"
        );
        let connection = request(&binding, "custom", ModelOverride::default()).connection;
        let keyless = binding
            .authorize(connection.clone(), None, "session".into())
            .await
            .unwrap();
        assert!(
            matches!(keyless, maka_agent_ports::model::Credentials::RequestHeaders(headers) if headers.is_empty()),
            "{name} keyless authorize should send no auth headers"
        );
        let keyed = binding
            .authorize(
                connection,
                Some(maka_agent_facts::provider::Credential {
                    secret: "sk-test".into(),
                    refresh_at: None,
                }),
                "session".into(),
            )
            .await
            .unwrap();
        assert!(
            matches!(keyed, maka_agent_ports::model::Credentials::ApiKey(ref key) if key == "sk-test"),
            "{name} keyed authorize should preserve API key"
        );
    }
    assert!(!binding("modelbest").descriptor().discovery);
    assert!(!binding("deepgram").descriptor().discovery);
    assert!(!binding("volcengine-speech").descriptor().discovery);
    assert!(binding("openai").descriptor().discovery);
    assert!(binding("openai-compatible").descriptor().discovery);
    assert!(binding("volcengine-agent-plan").descriptor().discovery);
    assert!(binding("volcengine-ark").descriptor().discovery);
    for (name, summary) in [
        ("deepseek", false),
        ("moonshot-global", true),
        ("alibaba-token-plan", true),
    ] {
        let binding = binding(name);
        let input = request(
            &binding,
            "custom",
            ModelOverride {
                api_protocol: Some(ApiProtocol::OpenaiResponses),
                thinking_levels: Some(vec![Off, High]),
                default_thinking_level: Some(High),
                ..Default::default()
            },
        );
        let model = binding.prepare(input.clone()).await.unwrap();
        assert!(matches!(model.protocol, ProviderKind::OpenResponses(_)));
        assert_eq!(model.adapter, "responses");
        assert_eq!(
            model.provider_options["openResponses"]["reasoningEffort"],
            "high"
        );
        assert_eq!(
            model.provider_options["openResponses"]
                .get("reasoningSummary")
                .is_some(),
            summary
        );
        let model = binding
            .prepare(Resolve {
                thinking_level: Some(Off),
                ..input
            })
            .await
            .unwrap();
        assert_eq!(
            model.provider_options,
            json!({"openResponses":{"reasoningEffort":"none"}})
        );
    }
    for (provider, expected_name) in [
        ("openai-compatible", "test-account"),
        ("openrouter", "openrouter"),
    ] {
        let binding = binding(provider);
        let model = binding
            .prepare(request(&binding, "future-model", ModelOverride::default()))
            .await
            .unwrap();
        assert!(matches!(
            model.protocol,
            ProviderKind::OpenaiCompatible { name } if name == expected_name
        ));
    }
    for (name, protocol, adapter) in [
        (
            "openai-compatible",
            ApiProtocol::OpenaiChatCompletions,
            "chat-completions",
        ),
        (
            "openai-responses-compatible",
            ApiProtocol::OpenaiResponses,
            "responses",
        ),
        (
            "anthropic-compatible",
            ApiProtocol::AnthropicMessages,
            "anthropic-messages",
        ),
    ] {
        let binding = binding(name);
        let mut input = request(
            &binding,
            "future-model",
            ModelOverride {
                api_protocol: Some(protocol),
                max_output_tokens: Some(5000),
                ..Default::default()
            },
        );
        input.model.max_output_tokens = Some(4000);
        let model = binding.prepare(input).await.unwrap();
        assert_eq!(model.adapter, adapter);
        assert_eq!(model.main_output_limit, Some(4000));
        assert_eq!(model.info.max_output_tokens, Some(4000));
    }
}

#[tokio::test]
async fn account_metadata_and_reply_capacity_survive_plugin_policy_resolution() {
    let anthropic = binding("anthropic");
    let mut input = request(
        &anthropic,
        "claude-sonnet-4-5",
        ModelOverride {
            max_output_tokens: Some(5000),
            ..Default::default()
        },
    );
    input.model.max_output_tokens = Some(4000);
    let model = anthropic.prepare(input.clone()).await.unwrap();
    assert_eq!(
        model.provider_options["anthropic"]["thinking"]["budgetTokens"],
        1024
    );
    assert_eq!(model.main_output_limit, Some(2976));
    input.overrides.as_mut().unwrap().max_output_tokens = None;
    let inherited = anthropic.prepare(input.clone()).await.unwrap();
    assert_eq!(inherited.info.max_output_tokens, Some(4000));
    assert_eq!(inherited.main_output_limit, Some(2976));
    input.overrides.as_mut().unwrap().max_output_tokens = Some(4000);
    let explicit = anthropic.prepare(input.clone()).await.unwrap();
    assert_eq!(
        explicit.main_output_limit, inherited.main_output_limit,
        "entering the inherited total budget must not subtract thinking twice"
    );
    assert_eq!(explicit.provider_options, inherited.provider_options);
    input.overrides.as_mut().unwrap().max_output_tokens = Some(1000);
    assert_eq!(
        serde_json::to_value(anthropic.prepare(input).await.unwrap_err()).unwrap(),
        json!({"kind":"insufficient_output_budget"})
    );
    let mut unknown = request(&anthropic, "claude-4.5-sonnet", ModelOverride::default());
    unknown.model.capabilities = Some(maka_agent_facts::configuration::ModelCapabilities {
        reasoning: Some(true),
        ..Default::default()
    });
    let inherited = anthropic.prepare(unknown.clone()).await.unwrap();
    assert_eq!(inherited.info.max_output_tokens, None);
    assert_eq!(
        inherited.provider_options["anthropic"]["thinking"]["budgetTokens"],
        1024
    );
    assert_eq!(
        maka_agent_facts::context::effective_output_limit(inherited.main_output_limit),
        8000
    );
    unknown.overrides.as_mut().unwrap().max_output_tokens = Some(9024);
    let explicit = anthropic.prepare(unknown).await.unwrap();
    assert_eq!(
        explicit.main_output_limit,
        Some(8000),
        "an unknown model's displayed total budget must preserve its effective reply budget"
    );
    assert_eq!(explicit.provider_options, inherited.provider_options);
    let openai = binding("openai");
    for (id, label) in [
        ("gpt-6-sol", "GPT-6 Sol"),
        ("gpt-6-luna", "GPT-6 Luna"),
        ("gpt-6.1-sol", "GPT-6.1 Sol"),
        ("gpt-6.2-sol", "GPT-6.2 Sol"),
        ("gpt-6.2-astra", "GPT-6.2 Astra"),
    ] {
        let mut input = request(&openai, id, ModelOverride::default());
        input.thinking_level = Some(Max);
        let model = openai.prepare(input).await.unwrap();
        assert!(matches!(model.protocol, ProviderKind::OpenaiResponses));
        assert_eq!(model.info.id, id);
        assert_eq!(model.info.display_name.as_deref(), Some(label));
        assert_eq!(model.thinking_levels, [Low, Medium, High, Xhigh, Max]);
        assert_eq!(model.provider_options["openai"]["reasoningEffort"], "max");
    }
    let mut terra = request(&openai, "gpt-6.1-terra", ModelOverride::default());
    terra.thinking_level = Some(Off);
    let terra = openai.prepare(terra).await.unwrap();
    assert!(matches!(terra.protocol, ProviderKind::OpenaiResponses));
    assert_eq!(terra.info.display_name.as_deref(), Some("GPT-6.1 Terra"));
    assert_eq!(terra.thinking_levels, [Off, Low, Medium, High, Xhigh, Max]);
    assert_eq!(terra.provider_options["openai"]["reasoningEffort"], "none");
    let input = request(&openai, "gpt-5.2", ModelOverride::default());
    let model = openai.prepare(input.clone()).await.unwrap();
    assert_eq!(
        model.provider_options,
        json!({"openai":{"store":false,"parallelToolCalls":true}})
    );
    let mut account = input;
    account.model.thinking_levels = Some(vec![High]);
    let model = openai.prepare(account).await.unwrap();
    assert!(
        model.provider_options["openai"]
            .get("reasoningEffort")
            .is_none()
    );
    let mut input = request(
        &openai,
        "gpt-5.2",
        ModelOverride {
            thinking_levels: Some(vec![Max]),
            default_thinking_level: Some(Max),
            ..Default::default()
        },
    );
    input.model.context_window = Some(12345);
    input.model.supports_reasoning_summary = Some(false);
    input.model.thinking_levels = Some(vec![]);
    let model = openai.prepare(input).await.unwrap();
    assert_eq!(model.info.context_window, Some(12345));
    assert_eq!(model.thinking_levels, [Max]);
    assert_eq!(model.provider_options["openai"]["reasoningEffort"], "max");
    assert!(
        model.provider_options["openai"]
            .get("reasoningSummary")
            .is_none()
    );
    assert_eq!(model.main_output_limit, Some(128000));
}

#[tokio::test]
async fn subscription_speeds_follow_account_inventory_on_the_responses_wire() {
    use maka_providers::codex::{Codex, decode_model_inventory};

    let models = decode_model_inventory(br#"{"models":[
        {"slug":"sol","service_tiers":[{"id":"priority","name":"Fast","description":"Priority processing"},{"id":"ultrafast","name":"Ultrafast"}],"supported_reasoning_levels":[{"effort":"high"}]},
        {"slug":"astra","service_tiers":[{"id":"priority","name":"Fast"}]}
    ]}"#).unwrap();
    let provider = Codex::new(snapshot()).definition().unwrap();
    let mut input = Resolve {
        connection: Connection {
            id: "sub".into(),
            revision: 1,
            configuration: provider.configure(json!({})).unwrap(),
        },
        model: models[0].clone(),
        service_tier: None,
        thinking_level: Some(High),
        overrides: None,
    };
    for tier in [None, Some("priority"), Some("ultrafast")] {
        input.service_tier = tier.map(str::to_owned);
        let model = provider.prepare(input.clone()).await.unwrap();
        let body = maka_provider_protocol::responses::request::Request {
            model: &model.info.id,
            input: &[],
            tools: &[],
            tool_choice: Default::default(),
            options: &model.provider_options,
            max_output_tokens: None,
            reasoning: maka_provider_protocol::responses::ReasoningMode::Encrypted,
        }
        .encode()
        .unwrap();
        assert_eq!(body["model"], "sol");
        assert_eq!(body["reasoning"]["effort"], "high");
        assert_eq!(body.get("service_tier"), tier.map(|id| json!(id)).as_ref());
    }
    input.model = models[1].clone();
    input.thinking_level = None;
    assert!(
        matches!(provider.prepare(input).await, Err(maka_agent_ports::provider::Error::Invalid(detail)) if detail.contains("ultrafast"))
    );
}

#[tokio::test]
async fn repeated_definitions_keep_each_captured_model_observation() {
    use maka_providers::{catalog::Snapshot, codex::Codex};
    use std::sync::Arc;

    for provider in ["openai", "chatgpt"] {
        let bindings: Vec<_> = [Some(400_000), Some(600_000), None]
            .into_iter()
            .map(|context_window| {
                let record = context_window.map(|context_window| ModelInfo {
                    context_window: Some(context_window),
                    max_output_tokens: Some(8_000),
                    ..ModelInfo::new("gpt-5.4")
                });
                let snapshot = Arc::new(Snapshot::for_model(provider, "gpt-5.4", record).unwrap());
                let binding = if provider == "chatgpt" {
                    Codex::new(snapshot).definition().unwrap()
                } else {
                    ApiProviders::definition(provider, snapshot).unwrap()
                };
                (binding, context_window)
            })
            .collect();
        for (binding, context_window) in bindings {
            let configuration = binding.configure(json!({})).unwrap();
            let model = binding
                .prepare(Resolve {
                    service_tier: None,
                    connection: Connection {
                        id: "captured-account".into(),
                        revision: 1,
                        configuration,
                    },
                    model: ModelInfo::new("gpt-5.4"),
                    overrides: None,
                    thinking_level: None,
                })
                .await
                .unwrap();
            assert_eq!(
                model.info.context_window, context_window,
                "provider {provider}"
            );
        }
    }
}

#[tokio::test]
async fn api_request_compression_defaults_to_none_and_verify_handles_zstd_and_415() {
    use futures_util::StreamExt;
    use futures_util::future::BoxFuture;
    use maka_agent_ports::model::{
        Connect, Error as ModelError, RequestCompression, Socket, TextStream, Transport,
    };
    use maka_agent_ports::provider::authentication::Credential;
    use maka_agent_ports::provider::{Context, Error, Verification};
    use maka_capabilities::http;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use tokio_util::sync::CancellationToken;

    struct CapturedRequest {
        headers: Vec<(String, String)>,
        length: Option<u64>,
        body: Vec<u8>,
    }

    struct CaptureTransport {
        status: u16,
        captured: Mutex<Vec<CapturedRequest>>,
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
            _: CancellationToken,
        ) -> BoxFuture<'_, Result<http::Response, ModelError>> {
            let status = self.status;
            Box::pin(async move {
                let length = request.body.length();
                let mut stream = request.body.into_stream();
                let mut bytes = Vec::new();
                while let Some(chunk) = stream.next().await {
                    bytes.extend_from_slice(&chunk.unwrap());
                }
                self.captured.lock().unwrap().push(CapturedRequest {
                    headers: request.headers,
                    length,
                    body: bytes,
                });
                Ok(http::Response {
                    head: http::Head {
                        status,
                        url: request.url,
                        headers: vec![],
                    },
                    body: Arc::new(EmptyBody),
                })
            })
        }
        fn connect(&self, _: Connect) -> BoxFuture<'_, Result<Arc<dyn Socket>, ModelError>> {
            Box::pin(async { Err(ModelError::Adapter("unexpected socket".into())) })
        }
        fn send_text(
            &self,
            _: Arc<dyn Socket>,
            _: TextStream,
        ) -> BoxFuture<'_, Result<(), ModelError>> {
            Box::pin(async { Err(ModelError::Adapter("unexpected socket".into())) })
        }
    }

    let openai = binding("openai");
    // Legacy config defaults to None; explicit zstd resolves to Zstd
    for (setting, expected) in [
        (None, RequestCompression::None),
        (Some("zstd"), RequestCompression::Zstd),
        (Some("none"), RequestCompression::None),
    ] {
        let mut config = json!({"baseUrl": "https://relay.test/v1"});
        if let Some(value) = setting {
            config["requestCompression"] = json!(value);
        }
        let model = openai
            .prepare(Resolve {
                service_tier: None,
                connection: Connection {
                    id: "conn".into(),
                    revision: 1,
                    configuration: config,
                },
                model: ModelInfo::new("gpt-5.2"),
                overrides: None,
                thinking_level: None,
            })
            .await
            .unwrap();
        assert_eq!(model.request_compression, expected);
    }

    let zstd_connection = Connection {
        id: "conn".into(),
        revision: 1,
        configuration: json!({
            "baseUrl": "https://relay.test/v1",
            "requestCompression": "zstd"
        }),
    };
    let cred = Some(Credential {
        secret: "sk-test".into(),
        refresh_at: None,
    });

    // verify() on legacy/uncompressed connection preserves exact Content-Length (no 411 regression)
    let plain_connection = Connection {
        id: "conn-plain".into(),
        revision: 1,
        configuration: json!({"baseUrl": "https://relay.test/v1"}),
    };
    let plain_transport = Arc::new(CaptureTransport {
        status: 200,
        captured: Mutex::new(Vec::new()),
    });
    openai
        .verify(
            Verification {
                connection: plain_connection,
                credential: cred.clone(),
                model: ModelInfo::new("gpt-5.2"),
                overrides: None,
                request_headers: BTreeMap::new(),
                request_body_overlay: None,
            },
            Context {
                transport: plain_transport.clone(),
                cancellation: CancellationToken::new(),
                interaction: None,
            },
        )
        .await
        .unwrap();
    {
        let captured = plain_transport.captured.lock().unwrap();
        assert_eq!(captured.len(), 1);
        let req = &captured[0];
        assert!(
            !req.headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("content-encoding"))
        );
        assert_eq!(
            req.length,
            Some(req.body.len() as u64),
            "uncompressed verify() must preserve exact Content-Length"
        );
    }

    // verify() with zstd sends content-encoding: zstd and valid compressed JSON
    let ok_transport = Arc::new(CaptureTransport {
        status: 200,
        captured: Mutex::new(Vec::new()),
    });
    openai
        .verify(
            Verification {
                connection: zstd_connection.clone(),
                credential: cred.clone(),
                model: ModelInfo::new("gpt-5.2"),
                overrides: None,
                request_headers: BTreeMap::new(),
                request_body_overlay: None,
            },
            Context {
                transport: ok_transport.clone(),
                cancellation: CancellationToken::new(),
                interaction: None,
            },
        )
        .await
        .unwrap();
    {
        let captured = ok_transport.captured.lock().unwrap();
        assert_eq!(captured.len(), 1);
        let req = &captured[0];
        assert!(
            req.headers
                .iter()
                .any(|(k, v)| k.eq_ignore_ascii_case("content-encoding") && v == "zstd")
        );
        let decoded =
            zstd::stream::decode_all(req.body.as_slice()).expect("valid zstd verify body");
        let json: serde_json::Value = serde_json::from_slice(&decoded).unwrap();
        assert_eq!(json["model"], "gpt-5.2");
    }

    // verify() rejects conflicting Content-Encoding custom header
    let conflict = openai
        .verify(
            Verification {
                connection: zstd_connection.clone(),
                credential: cred.clone(),
                model: ModelInfo::new("gpt-5.2"),
                overrides: None,
                request_headers: BTreeMap::from([("Content-Encoding".into(), "gzip".into())]),
                request_body_overlay: None,
            },
            Context {
                transport: ok_transport,
                cancellation: CancellationToken::new(),
                interaction: None,
            },
        )
        .await;
    assert!(matches!(conflict, Err(Error::Invalid(_))));

    // verify() maps HTTP 415 with zstd to explicit Error::Rejected
    let reject_transport = Arc::new(CaptureTransport {
        status: 415,
        captured: Mutex::new(Vec::new()),
    });
    let rejected = openai
        .verify(
            Verification {
                connection: zstd_connection,
                credential: cred,
                model: ModelInfo::new("gpt-5.2"),
                overrides: None,
                request_headers: BTreeMap::new(),
                request_body_overlay: None,
            },
            Context {
                transport: reject_transport,
                cancellation: CancellationToken::new(),
                interaction: None,
            },
        )
        .await;
    match rejected {
        Err(Error::Rejected(message)) => {
            assert!(message.contains("Content-Encoding: zstd"));
            assert!(message.contains("HTTP 415"));
        }
        other => panic!("expected Error::Rejected for HTTP 415, got {other:?}"),
    }
}

#[tokio::test]
async fn responses_discovery_and_probe_share_the_configured_base() {
    use super::DiscoveryTransport;
    use maka_agent_ports::provider::authentication::Credential;
    use maka_agent_ports::provider::{Context, Discovery, Verification};
    use std::sync::{Arc, Mutex};
    use tokio_util::sync::CancellationToken;

    for (provider, configured, base, probe) in [
        (
            "openai-responses-compatible",
            "http://relay.test",
            "http://relay.test",
            "responses",
        ),
        (
            "openai-responses-compatible",
            "http://relay.test/responses",
            "http://relay.test",
            "responses",
        ),
        (
            "openai-responses-compatible",
            "http://relay.test/v1/responses/",
            "http://relay.test/v1",
            "responses",
        ),
        (
            "openai-responses-compatible",
            "http://relay.test/relay/v1",
            "http://relay.test/relay/v1",
            "responses",
        ),
        (
            "openai-responses-compatible",
            "http://relay.test/api/",
            "http://relay.test/api",
            "responses",
        ),
        (
            "openai",
            "https://relay.test/v1/responses",
            "https://relay.test/v1",
            "responses",
        ),
        (
            "openai-compatible",
            "http://relay.test",
            "http://relay.test",
            "chat/completions",
        ),
    ] {
        let binding = binding(provider);
        let connection = Connection {
            id: "relay".into(),
            revision: 1,
            configuration: binding.configure(json!({"baseUrl": configured})).unwrap(),
        };
        let credential = Some(Credential {
            secret: "sk-test".into(),
            refresh_at: None,
        });
        let transport = Arc::new(DiscoveryTransport {
            requests: Mutex::new(vec![]),
            response: json!({"data": []}),
        });
        let context = || Context {
            transport: transport.clone(),
            cancellation: CancellationToken::new(),
            interaction: None,
        };
        binding
            .discover(
                Discovery {
                    connection: connection.clone(),
                    credential: credential.clone(),
                    request_headers: Default::default(),
                },
                context(),
            )
            .await
            .unwrap();
        binding
            .verify(
                Verification {
                    connection,
                    credential,
                    request_headers: Default::default(),
                    model: ModelInfo::new("relay-model"),
                    overrides: None,
                    request_body_overlay: None,
                },
                context(),
            )
            .await
            .unwrap();
        let urls: Vec<_> = transport
            .requests
            .lock()
            .unwrap()
            .iter()
            .map(|request| request.url.clone())
            .collect();
        assert_eq!(
            urls,
            [format!("{base}/models"), format!("{base}/{probe}")],
            "{provider} at {configured}"
        );
    }
}

#[tokio::test]
async fn gateway_query_survives_both_verification_and_chat_preparation() {
    use super::DiscoveryTransport;
    use maka_agent_ports::provider::{Context, Verification};
    use std::sync::{Arc, Mutex};
    let transport = Arc::new(DiscoveryTransport {
        requests: Mutex::new(vec![]),
        response: json!({}),
    });
    let provider = binding("localai");
    let mut chat = request(&provider, "voice", ModelOverride::default());
    chat.connection.configuration = provider
        .configure(json!({"baseUrl":"http://relay.test/v1/?tenant=abc&api-version=preview"}))
        .unwrap();
    provider
        .verify(
            Verification {
                connection: chat.connection.clone(),
                credential: None,
                request_headers: Default::default(),
                model: ModelInfo::new("voice"),
                overrides: None,
                request_body_overlay: None,
            },
            Context {
                transport: transport.clone(),
                cancellation: Default::default(),
                interaction: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        transport.requests.lock().unwrap()[0].url,
        "http://relay.test/v1/chat/completions?tenant=abc&api-version=preview"
    );
    let model = provider.prepare(chat).await.unwrap();
    assert_eq!(
        model.base_url,
        "http://relay.test/v1?tenant=abc&api-version=preview"
    );
}

#[test]
fn custom_openai_endpoints_advertise_a_versioned_example_base() {
    for (provider, example) in [
        ("openai-compatible", Some("https://api.example.com/v1")),
        (
            "openai-responses-compatible",
            Some("https://api.example.com/v1"),
        ),
        ("new-api", Some("https://api.example.com/v1")),
        ("sub2api", Some("https://api.example.com/v1")),
        ("cloudflare-workers-ai", None),
        ("anthropic-compatible", None),
        ("openai", None),
        ("ollama", None),
    ] {
        let binding = binding(provider);
        let schema = &binding.descriptor().configuration_schema;
        assert_eq!(
            schema["properties"]["baseUrl"]["examples"][0].as_str(),
            example,
            "{provider}"
        );
        binding
            .configure(json!({"baseUrl": "http://relay.test"}))
            .unwrap();
    }
}

#[test]
fn opencode_go_credentials_carry_the_session_without_overriding_configuration() {
    use maka_agent_facts::model::request::{Credentials, ProviderKind};
    use maka_providers::api::{OPENCODE_SESSION_HEADER, with_session_credentials};
    use std::collections::BTreeMap;

    let key = || Credentials::ApiKey("sk-test".into());
    let configured = BTreeMap::new();
    for (kind, auth, value) in [
        (ProviderKind::Anthropic, "x-api-key", "sk-test"),
        (
            ProviderKind::OpenaiResponses,
            "authorization",
            "Bearer sk-test",
        ),
    ] {
        let Credentials::RequestHeaders(headers) =
            with_session_credentials("opencode-go", &kind, " session-a ", &configured, key())
        else {
            panic!("session was not added")
        };
        assert_eq!(
            headers,
            BTreeMap::from([
                (auth.into(), value.into()),
                (OPENCODE_SESSION_HEADER.into(), "session-a".into()),
            ])
        );
    }
    let explicit = BTreeMap::from([("X-OpenCode-Session".into(), "operator".into())]);
    for (provider, session, configured) in [
        ("opencode", "session-a", &configured),
        ("openai", "session-a", &configured),
        ("opencode-go", "  ", &configured),
        ("opencode-go", "session-a", &explicit),
    ] {
        assert!(matches!(
            with_session_credentials(
                provider,
                &ProviderKind::OpenaiResponses,
                session,
                configured,
                key(),
            ),
            Credentials::ApiKey(_)
        ));
    }
}

#[tokio::test]
async fn opencode_go_probe_identifies_its_session() {
    use super::DiscoveryTransport;
    use maka_agent_ports::provider::authentication::Credential;
    use maka_agent_ports::provider::{Context, Verification};
    use maka_providers::api::OPENCODE_SESSION_HEADER;
    use std::sync::{Arc, Mutex};
    use tokio_util::sync::CancellationToken;

    for (provider, expected) in [("opencode-go", true), ("opencode", false)] {
        let binding = binding(provider);
        let transport = Arc::new(DiscoveryTransport {
            requests: Mutex::new(vec![]),
            response: json!({}),
        });
        binding
            .verify(
                Verification {
                    connection: Connection {
                        id: "conn".into(),
                        revision: 1,
                        configuration: binding.configure(json!({})).unwrap(),
                    },
                    credential: Some(Credential {
                        secret: "sk-test".into(),
                        refresh_at: None,
                    }),
                    request_headers: Default::default(),
                    model: ModelInfo::new("glm-5"),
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
        let requests = transport.requests.lock().unwrap();
        let session = requests[0]
            .headers
            .iter()
            .find(|(name, _)| name == OPENCODE_SESSION_HEADER)
            .map(|(_, value)| value.clone());
        assert_eq!(session.is_some(), expected, "{provider}");
        if let Some(session) = session {
            assert!(uuid_like(&session), "{session}");
        }
    }
}

fn uuid_like(value: &str) -> bool {
    value.len() == 36 && value.chars().filter(|c| *c == '-').count() == 4
}

#[tokio::test]
async fn ephemeral_effort_requires_canonical_official_endpoints() {
    let canonical_request = |binding: &Definition, id: &str, overrides: Option<ModelOverride>| {
        let configuration = binding.configure(json!({})).unwrap();
        Resolve {
            service_tier: None,
            connection: Connection {
                id: "canonical-account".into(),
                revision: 1,
                configuration,
            },
            model: ModelInfo::new(id),
            overrides,
            thinking_level: None,
        }
    };

    // Official OpenAI canonical Responses endpoint enables ephemeral_effort.
    let openai = binding("openai");
    let openai_canonical = openai
        .prepare(canonical_request(&openai, "gpt-5.4", None))
        .await
        .unwrap();
    assert_eq!(openai_canonical.protocol, ProviderKind::OpenaiResponses);
    assert!(openai_canonical.ephemeral_effort);

    // Explicitly disabling reasoning via model override clears thinking_levels and ephemeral_effort.
    let openai_reasoning_off = openai
        .prepare(canonical_request(
            &openai,
            "gpt-5.4",
            Some(ModelOverride {
                capabilities: Some(maka_agent_facts::configuration::ModelOverrideCapabilities {
                    reasoning: Some(false),
                    ..Default::default()
                }),
                ..Default::default()
            }),
        ))
        .await
        .unwrap();
    assert!(openai_reasoning_off.thinking_levels.is_empty());
    assert!(!openai_reasoning_off.ephemeral_effort);

    // Explicit invalid defaultThinkingLevel overrides must still fail with UnsupportedThinkingLevel
    // rather than being silently filtered down to None.
    assert!(matches!(
        openai
            .prepare(canonical_request(
                &openai,
                "gpt-5.4",
                Some(ModelOverride {
                    thinking_levels: Some(vec![Low, High]),
                    default_thinking_level: Some(Medium),
                    ..Default::default()
                }),
            ))
            .await,
        Err(maka_agent_ports::provider::Error::UnsupportedThinkingLevel)
    ));
    assert!(matches!(
        openai
            .prepare(canonical_request(
                &openai,
                "gpt-5.4",
                Some(ModelOverride {
                    capabilities: Some(
                        maka_agent_facts::configuration::ModelOverrideCapabilities {
                            reasoning: Some(false),
                            ..Default::default()
                        },
                    ),
                    default_thinking_level: Some(High),
                    ..Default::default()
                }),
            ))
            .await,
        Err(maka_agent_ports::provider::Error::UnsupportedThinkingLevel)
    ));

    // Official OpenAI routed over Chat Completions disables ephemeral_effort.
    let openai_chat = openai
        .prepare(canonical_request(
            &openai,
            "gpt-5.4",
            Some(ModelOverride {
                api_protocol: Some(ApiProtocol::OpenaiChatCompletions),
                ..Default::default()
            }),
        ))
        .await
        .unwrap();
    assert_eq!(openai_chat.protocol, ProviderKind::OpenaiChatCompletions);
    assert!(!openai_chat.ephemeral_effort);

    // Official OpenAI with a custom relay baseUrl disables ephemeral_effort.
    let openai_relay = openai
        .prepare(request(&openai, "gpt-5.4", ModelOverride::default()))
        .await
        .unwrap();
    assert_eq!(openai_relay.protocol, ProviderKind::OpenaiResponses);
    assert!(!openai_relay.ephemeral_effort);

    // Official Anthropic canonical endpoint enables ephemeral_effort.
    let anthropic = binding("anthropic");
    let anthropic_canonical = anthropic
        .prepare(canonical_request(&anthropic, "claude-opus-4-6", None))
        .await
        .unwrap();
    assert_eq!(anthropic_canonical.protocol, ProviderKind::Anthropic);
    assert!(anthropic_canonical.ephemeral_effort);

    // Official Anthropic with a custom relay baseUrl disables ephemeral_effort.
    let anthropic_relay = anthropic
        .prepare(request(
            &anthropic,
            "claude-opus-4-6",
            ModelOverride::default(),
        ))
        .await
        .unwrap();
    assert_eq!(anthropic_relay.protocol, ProviderKind::Anthropic);
    assert!(!anthropic_relay.ephemeral_effort);

    // Official ChatGPT Codex subscription enables ephemeral_effort.
    let codex = maka_providers::codex::Codex::new(snapshot())
        .definition()
        .unwrap();
    let codex_model = codex
        .prepare(canonical_request(&codex, "gpt-5.4", None))
        .await
        .unwrap();
    assert_eq!(codex_model.protocol, ProviderKind::OpenaiResponses);
    assert!(codex_model.ephemeral_effort);

    // Third-party Anthropic-compatible and OpenResponses providers never enable ephemeral_effort,
    // even at their own canonical base URLs.
    for (provider_name, model_id, overrides) in [
        ("kimi-coding-plan", "kimi-k2.5", None),
        ("minimax-coding-plan", "MiniMax-M2.5", None),
        (
            "deepseek",
            "deepseek-reasoner",
            Some(ModelOverride {
                api_protocol: Some(ApiProtocol::OpenaiResponses),
                thinking_levels: Some(vec![Low, High]),
                ..Default::default()
            }),
        ),
        (
            "moonshot-global",
            "kimi-k2.6",
            Some(ModelOverride {
                thinking_levels: Some(vec![Low, High]),
                ..Default::default()
            }),
        ),
        (
            "alibaba-token-plan",
            "qwen3.8-max",
            Some(ModelOverride {
                api_protocol: Some(ApiProtocol::OpenaiResponses),
                thinking_levels: Some(vec![Low, High]),
                ..Default::default()
            }),
        ),
    ] {
        let provider = binding(provider_name);
        let prepared = provider
            .prepare(canonical_request(&provider, model_id, overrides))
            .await
            .unwrap();
        assert!(
            !prepared.ephemeral_effort,
            "{provider_name}/{model_id} must not enable ephemeral_effort"
        );
    }

    // Generic compatible providers never enable ephemeral_effort.
    for (provider_name, overrides) in [
        (
            "anthropic-compatible",
            ModelOverride {
                thinking_levels: Some(vec![Low, Medium, High]),
                ..Default::default()
            },
        ),
        (
            "openai-responses-compatible",
            ModelOverride {
                api_protocol: Some(ApiProtocol::OpenaiResponses),
                thinking_levels: Some(vec![Low, Medium, High]),
                ..Default::default()
            },
        ),
    ] {
        let provider = binding(provider_name);
        let prepared = provider
            .prepare(request(&provider, "custom-model", overrides))
            .await
            .unwrap();
        assert!(
            !prepared.ephemeral_effort,
            "{provider_name} must not enable ephemeral_effort"
        );
    }
}
