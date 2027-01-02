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

use super::*;
use maka_agent_facts::configuration::ModelOverrideCapabilities;

#[tokio::test]
async fn anthropic_alias_override_and_alternate_use_the_selected_protocol_policy() {
    // These inputs distinguish direct aliases, model adapter overrides and an
    // explicit protocol alternate. Account endpoints must retain precedence.
    for (provider, id, protocol, level, options, budget) in [
        (
            "minimax-coding-plan",
            "MiniMax-M2.5",
            None,
            High,
            json!({"anthropic":{"cacheControl":{"type":"ephemeral"},"effort":"high"}}),
            4000,
        ),
        (
            "opencode",
            "claude-opus-4-6",
            None,
            High,
            json!({"anthropic":{"cacheControl":{"type":"ephemeral"},"thinking":{"type":"adaptive","display":"summarized"},"effort":"high"}}),
            4000,
        ),
        (
            "zenmux",
            "anthropic/claude-opus-4.5",
            None,
            High,
            json!({"anthropic":{"cacheControl":{"type":"ephemeral"},"thinking":{"type":"enabled","budgetTokens":1024},"effort":"high"}}),
            2976,
        ),
        (
            "opencode",
            "custom-model",
            Some(ApiProtocol::AnthropicMessages),
            High,
            json!({"anthropic":{"cacheControl":{"type":"ephemeral"},"effort":"high"}}),
            4000,
        ),
        (
            "anthropic",
            "claude-opus-4-6",
            None,
            High,
            json!({"anthropic":{"cacheControl":{"type":"ephemeral"},"thinking":{"type":"adaptive","display":"summarized"},"effort":"high"}}),
            4000,
        ),
        (
            "anthropic",
            "claude-sonnet-4-5",
            None,
            Off,
            json!({"anthropic":{"cacheControl":{"type":"ephemeral"},"thinking":{"type":"disabled"}}}),
            4000,
        ),
    ] {
        let binding = binding(provider);
        let mut input = request(
            &binding,
            id,
            ModelOverride {
                api_protocol: protocol,
                thinking_levels: Some(vec![level]),
                max_output_tokens: Some(4000),
                ..Default::default()
            },
        );
        input.thinking_level = Some(level);
        let model = binding.prepare(input).await.unwrap();
        assert!(
            matches!(model.protocol, ProviderKind::Anthropic),
            "{provider}/{id}"
        );
        assert_eq!(model.adapter, "anthropic-messages");
        assert_eq!(model.base_url, "https://relay.test/v1");
        assert_eq!(model.info.id, id);
        assert_eq!(model.provider_options, options, "{provider}/{id}");
        assert_eq!(model.main_output_limit, Some(budget), "{provider}/{id}");
    }
    // With the catalog endpoint unchanged, the model's endpoint override owns
    // routing; a custom account endpoint above deliberately takes precedence.
    let binding = binding("zenmux");
    let mut input = request(
        &binding,
        "anthropic/claude-opus-4.5",
        ModelOverride {
            max_output_tokens: Some(4000),
            ..Default::default()
        },
    );
    input.connection.configuration = binding
        .configure(json!({"baseUrl":"https://zenmux.ai/api/v1"}))
        .unwrap();
    let model = binding.prepare(input).await.unwrap();
    assert!(matches!(model.protocol, ProviderKind::Anthropic));
    assert_eq!(model.base_url, "https://zenmux.ai/api/anthropic/v1");
    assert_eq!(
        model.provider_options,
        json!({"anthropic":{"cacheControl":{"type":"ephemeral"},"thinking":{"type":"enabled","budgetTokens":1024}}})
    );
    assert_eq!(model.main_output_limit, Some(2976));
}

#[tokio::test]
async fn claude_requests_carry_a_thinking_mode_the_model_accepts() {
    use maka_agent_facts::configuration::ModelCapabilities;
    use maka_provider_protocol::anthropic::request::{
        Request, Sampling, options::ProviderOptions, prepare,
    };

    let adaptive = json!({"type":"adaptive","display":"summarized"});
    let budget = json!({"type":"enabled","budget_tokens":1024});
    for (provider, id, thinking) in [
        ("anthropic", "claude-opus-5-6", &adaptive),
        ("anthropic", "claude-sonnet-5-6", &adaptive),
        ("anthropic", "claude-fable-5-2", &adaptive),
        ("anthropic", "claude-haiku-5-5", &adaptive),
        ("anthropic", "claude-haiku-6", &adaptive),
        ("anthropic", "claude-opus-latest", &adaptive),
        ("anthropic", "claude-opus-4-8", &adaptive),
        ("anthropic", "claude-haiku-4-5", &budget),
        ("opencode", "claude-opus-5", &adaptive),
        ("opencode", "claude-sonnet-4", &budget),
        ("zenmux", "anthropic/claude-opus-4.8", &adaptive),
        ("zenmux", "anthropic/claude-sonnet-4.5", &budget),
        ("anthropic-compatible", "claude-opus-4-7", &adaptive),
        (
            "anthropic-compatible",
            "anthropic/claude-opus-5.5",
            &adaptive,
        ),
        ("anthropic-compatible", "claude-opus-4", &budget),
        ("anthropic-compatible", "claude-4.5-sonnet", &budget),
    ] {
        let binding = binding(provider);
        let mut input = request(&binding, id, ModelOverride::default());
        input.model.capabilities = Some(ModelCapabilities {
            reasoning: Some(true),
            ..Default::default()
        });
        let model = binding.prepare(input).await.unwrap();
        let options =
            ProviderOptions::parse(model.provider_options.get("anthropic"), None).unwrap();
        let prepared = prepare(
            Request {
                model: model.info.id,
                messages: &[],
                tools: vec![],
                choice: None,
                sampling: Sampling::default(),
                reasoning: Default::default(),
                format: Default::default(),
                options,
                custom_namespace_used: false,
                streaming: true,
                header_betas: vec![],
            },
            &Default::default(),
        )
        .unwrap();
        let body = serde_json::to_value(prepared.body).unwrap();
        assert_eq!(&body["thinking"], thinking, "{provider}/{id}");
    }
}

#[tokio::test]
async fn resolved_openai_routes_preserve_explicit_effort_and_parallel_policy() {
    for (provider, id, wire) in [
        (
            "volcengine-agent-plan",
            "ark-code-latest",
            ApiProtocol::OpenaiResponses,
        ),
        ("xai", "grok-4.5", ApiProtocol::OpenaiResponses),
        ("opencode", "gpt-5.2", ApiProtocol::OpenaiResponses),
        ("opencode", "custom-model", ApiProtocol::OpenaiResponses),
        (
            "zenmux",
            "openai/gpt-5.2",
            ApiProtocol::OpenaiChatCompletions,
        ),
    ] {
        let binding = binding(provider);
        let mut input = request(
            &binding,
            id,
            ModelOverride {
                api_protocol: Some(wire),
                thinking_levels: Some(vec![High]),
                max_output_tokens: Some(4000),
                capabilities: Some(ModelOverrideCapabilities {
                    parallel_tool_calls: Some(false),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        input.thinking_level = Some(High);
        input.model.supports_reasoning_summary = Some(false);
        let model = binding.prepare(input).await.unwrap();
        match wire {
            ApiProtocol::OpenaiResponses => {
                assert!(matches!(model.protocol, ProviderKind::OpenaiResponses));
                assert_eq!(model.adapter, "responses");
            }
            ApiProtocol::OpenaiChatCompletions => {
                assert!(matches!(
                    model.protocol,
                    ProviderKind::OpenaiChatCompletions
                ));
                assert_eq!(model.adapter, "chat-completions");
            }
            ApiProtocol::AnthropicMessages => unreachable!(),
        }
        assert_eq!(model.base_url, "https://relay.test/v1");
        assert_eq!(model.info.id, id);
        let mut expected =
            json!({"openai":{"store":false,"parallelToolCalls":false,"reasoningEffort":"high"}});
        if provider == "xai" {
            expected["maka"] = json!({"freeformTools":false});
        }
        assert_eq!(model.provider_options, expected, "{provider}/{id}");
        assert_eq!(model.main_output_limit, Some(4000));
    }
}

#[tokio::test]
async fn custom_tools_become_functions_only_on_routes_that_reject_them() {
    for (provider, expected) in [
        ("openai", json!(null)),
        ("opencode", json!(null)),
        ("xai", json!({"freeformTools":false})),
        (
            "openai-responses-compatible",
            json!({"freeformTools":false}),
        ),
    ] {
        let binding = binding(provider);
        let input = request(
            &binding,
            "custom-model",
            ModelOverride {
                api_protocol: Some(ApiProtocol::OpenaiResponses),
                ..Default::default()
            },
        );
        let model = binding.prepare(input).await.unwrap();
        assert_eq!(model.provider_options["maka"], expected, "{provider}");
    }
}

#[tokio::test]
async fn ollama_cloud_catalog_models_are_executable() {
    let snapshot = snapshot();
    let binding = binding("ollama-cloud");
    let models: Vec<_> = snapshot
        .models(None)
        .filter(|(provider, _)| *provider == "ollama-cloud")
        .map(|(_, model)| model.clone())
        .collect();
    assert!(!models.is_empty());
    for model in models {
        let mut input = request(&binding, &model.id, ModelOverride::default());
        input.model = model;
        input.connection.configuration = binding
            .configure(json!({"baseUrl":"https://ollama.com/v1"}))
            .unwrap();
        let prepared = binding.prepare(input).await.unwrap();
        assert!(
            matches!(prepared.protocol, ProviderKind::OpenaiCompatible { ref name } if name == "ollama-cloud")
        );
        assert_eq!(prepared.base_url, "https://ollama.com/v1");
        assert_eq!(
            prepared.provider_options["maka"],
            json!({"includeUsage":true,"openAiChatReasoningField":"reasoning"})
        );
    }
}

#[tokio::test]
async fn declared_protocols_govern_defaults_precedence_and_closed_rejection() {
    for (provider, id, expected_adapter) in [
        ("openai", "gpt-5.4", "responses"),
        ("openai", "gpt-4.1", "chat-completions"),
        ("openai", "custom-unlisted", "responses"),
        ("deepseek", "deepseek-flash", "responses"),
        ("deepseek", "deepseek-chat", "chat-completions"),
        ("opencode", "grok-4.5", "responses"),
        ("opencode", "muse-spark-1.2", "responses"),
        ("opencode-go", "muse-spark-1.3-contributor", "responses"),
        ("zenmux", "openai/gpt-5.2", "chat-completions"),
    ] {
        let binding = binding(provider);
        let prepared = binding
            .prepare(request(&binding, id, ModelOverride::default()))
            .await
            .unwrap();
        assert_eq!(prepared.adapter, expected_adapter, "{provider}/{id}");
    }

    // Precedence: explicit ModelOverride > discovered ModelInfo > catalog ModelFacts > runtimeAdapter.
    let opencode = binding("opencode");
    let mut discovered = request(&opencode, "claude-discovered", ModelOverride::default());
    discovered.model.api_protocol = Some(ApiProtocol::AnthropicMessages);
    let prepared = opencode.prepare(discovered.clone()).await.unwrap();
    assert_eq!(prepared.adapter, "anthropic-messages");
    assert!(matches!(prepared.protocol, ProviderKind::Anthropic));

    discovered.overrides = Some(ModelOverride {
        api_protocol: Some(ApiProtocol::OpenaiResponses),
        ..Default::default()
    });
    let overridden = opencode.prepare(discovered).await.unwrap();
    assert_eq!(overridden.adapter, "responses");
    assert!(matches!(overridden.protocol, ProviderKind::OpenaiResponses));

    let catalog_overridden = opencode
        .prepare(request(
            &opencode,
            "grok-4.5",
            ModelOverride {
                api_protocol: Some(ApiProtocol::OpenaiChatCompletions),
                ..Default::default()
            },
        ))
        .await
        .unwrap();
    assert_eq!(catalog_overridden.adapter, "chat-completions");
    assert!(matches!(
        catalog_overridden.protocol,
        ProviderKind::OpenaiCompatible { ref name } if name == "opencode"
    ));

    for (provider, id, wire) in [
        (
            "anthropic",
            "claude-sonnet-4-5",
            Some(ApiProtocol::OpenaiResponses),
        ),
        ("openai", "gpt-5.4", Some(ApiProtocol::AnthropicMessages)),
        (
            "zenmux",
            "openai/gpt-5.2",
            Some(ApiProtocol::OpenaiResponses),
        ),
        ("opencode", "gemini-3-flash", None),
        ("google", "gemini-2.5-pro", None),
    ] {
        let binding = binding(provider);
        let err = binding
            .prepare(request(
                &binding,
                id,
                ModelOverride {
                    api_protocol: wire,
                    ..Default::default()
                },
            ))
            .await
            .unwrap_err();
        assert_eq!(
            serde_json::to_value(err).unwrap(),
            json!({"kind": "unsupported_protocol"}),
            "{provider}/{id}"
        );
    }
}
