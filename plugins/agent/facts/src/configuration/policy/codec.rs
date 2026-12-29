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
use crate::configuration::validation::{revision, text};
use serde_json::Value;
use std::collections::BTreeSet;

pub fn normalize_mutation(mut input: Value) -> Result<RuntimePolicyMutationInput, String> {
    integer_field(&mut input, "expectedRevision");
    if let Some(operation) = input.get_mut("operation") {
        match operation.get("kind").and_then(Value::as_str) {
            Some("set_network_proxy") => {
                if let Some(value) = operation.get_mut("value") {
                    integer_field(value, "port");
                }
            }
            Some("set_prompt_templates") => {
                if let Some(items) = operation.get_mut("value").and_then(Value::as_array_mut) {
                    for item in items {
                        integer_field(item, "updatedAt");
                    }
                }
            }
            Some("set_storage_lifecycle") => {
                if let Some(value) = operation.get_mut("value") {
                    integer_field(value, "coldArchiveAfterDays");
                    integer_field(value, "pruneStaleTracesAfterDays");
                }
            }
            _ => {}
        }
    }
    let mut input: RuntimePolicyMutationInput =
        serde_json::from_value(input).map_err(|e| e.to_string())?;
    revision(input.expected_revision, false)?;
    normalize_operation(&mut input.operation)?;
    Ok(input)
}

pub fn decode_canonical_snapshot(mut input: Value) -> Result<RuntimePolicySnapshot, String> {
    integer_field(&mut input, "revision");
    if let Some(policy) = input.get_mut("policy") {
        if let Some(value) = policy.get_mut("networkProxy") {
            integer_field(value, "port");
        }
        if let Some(items) = policy
            .get_mut("promptTemplates")
            .and_then(Value::as_array_mut)
        {
            for item in items {
                integer_field(item, "updatedAt");
            }
        }
        if let Some(value) = policy.get_mut("storageLifecycle") {
            integer_field(value, "coldArchiveAfterDays");
            integer_field(value, "pruneStaleTracesAfterDays");
        }
    }
    let mut snapshot: RuntimePolicySnapshot =
        serde_json::from_value(input.clone()).map_err(|e| e.to_string())?;
    revision(snapshot.revision, false)?;
    normalize_policy(&mut snapshot.policy)?;
    // Object key order is not semantic, including with serde_json/preserve_order.
    // Only integer spellings are normalized in the original comparison value;
    // dropped fields, trimming and subagent normalization must remain detectable.
    if serde_json::to_value(&snapshot).map_err(|e| e.to_string())? != input {
        return Err("runtime policy snapshot must be canonical".into());
    }
    Ok(snapshot)
}

pub(super) fn integer_field(value: &mut Value, key: &str) {
    if let Some(number) = value.get_mut(key)
        && let Some(float) = number.as_f64()
        && float >= 0.0
        && float <= crate::configuration::validation::MAX_SAFE_INTEGER as f64
        && float.fract() == 0.0
    {
        *number = Value::from(float as u64);
    }
}

fn normalize_policy(policy: &mut RuntimePolicy) -> Result<(), String> {
    policy.predictions.validate()?;
    proxy(&mut policy.network_proxy)?;
    shell(&mut policy.shell)?;
    external_agents(&policy.external_agents)?;
    prompt_templates(&mut policy.prompt_templates)?;
    image_generation(&policy.image_generation)?;
    dictation(&mut policy.dictation)?;
    policy.storage_lifecycle.validate()?;
    Ok(())
}

fn normalize_operation(operation: &mut RuntimePolicyMutation) -> Result<(), String> {
    match operation {
        RuntimePolicyMutation::SetNetworkProxy { value } => proxy(value),
        RuntimePolicyMutation::SetShell { value } => shell(value),
        RuntimePolicyMutation::SetExternalAgents { value } => external_agents(value),
        RuntimePolicyMutation::SetPromptTemplates { value } => prompt_templates(value),
        RuntimePolicyMutation::SetImageGeneration { value } => image_generation(value),
        RuntimePolicyMutation::SetDictation { value } => dictation(value),
        RuntimePolicyMutation::SetStorageLifecycle { value } => value.validate(),
        RuntimePolicyMutation::SetRemoteModelSharing { .. }
        | RuntimePolicyMutation::SetBakaChoiceAutoExpire { .. }
        | RuntimePolicyMutation::SetPersonalization { .. }
        | RuntimePolicyMutation::PatchAgentSettings { .. }
        | RuntimePolicyMutation::SetMemory { .. }
        | RuntimePolicyMutation::SetWorkspaceInstructions { .. }
        | RuntimePolicyMutation::SetChatDefaults { .. }
        | RuntimePolicyMutation::SetDecisions { .. } => Ok(()),
    }
}
fn image_generation(value: &ImageGenerationPolicy) -> Result<(), String> {
    if let ImageGenerationPolicy::Target {
        host_root_id,
        connection_id,
        model_id,
    } = value
    {
        if let Some(root_id) = host_root_id {
            text(root_id).map_err(|e| e.to_string())?;
            if root_id.is_empty() || root_id.trim() != root_id {
                return Err(
                    "imageGeneration hostRootId requires non-empty trimmed identifier".into(),
                );
            }
        }
        text(connection_id).map_err(|e| e.to_string())?;
        text(model_id).map_err(|e| e.to_string())?;
        if connection_id.is_empty()
            || model_id.is_empty()
            || connection_id.trim() != connection_id
            || model_id.trim() != model_id
        {
            return Err("imageGeneration target requires non-empty trimmed identifiers".into());
        }
    }
    Ok(())
}

pub fn normalize_dictation_optional_value(
    field: &str,
    value: Option<String>,
    max_chars: usize,
) -> Result<Option<String>, String> {
    let Some(raw) = value else {
        return Ok(None);
    };
    if controls(&raw) {
        return Err(format!("dictation.{field} contains control characters"));
    }
    let trimmed = trim(&raw);
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > max_chars {
        return Err(format!("dictation.{field} exceeds {max_chars} characters"));
    }
    if trimmed == raw {
        Ok(Some(raw))
    } else {
        Ok(Some(trimmed.to_owned()))
    }
}

fn normalize_dictation_optional(
    field: &str,
    value: &mut Option<String>,
    max_chars: usize,
) -> Result<(), String> {
    let normalized = normalize_dictation_optional_value(field, value.take(), max_chars)?;
    *value = normalized;
    Ok(())
}

fn dictation(value: &mut DictationPolicy) -> Result<(), String> {
    match &mut value.target {
        Some(DictationTarget::Connection {
            connection_id,
            protocol,
            model,
        }) => {
            if controls(connection_id) {
                return Err("dictation.target.connectionId contains control characters".into());
            }
            let trimmed_id = trim(connection_id);
            if trimmed_id.is_empty() {
                return Err("dictation.target.connectionId requires a non-empty identifier".into());
            }
            if trimmed_id != connection_id {
                *connection_id = trimmed_id.to_owned();
            }
            normalize_dictation_optional("target.model", model, MAX_DICTATION_MODEL_CHARS)?;
            if *protocol == DictationProtocol::DeepseekToolsAsr {
                *model = None;
            }
        }
        Some(DictationTarget::LocalNative { model_id }) => {
            normalize_dictation_optional(
                "target.modelId",
                model_id,
                MAX_DICTATION_LOCAL_MODEL_ID_CHARS,
            )?;
            if let Some(id) = model_id.as_deref()
                && !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            {
                return Err(
                    "dictation.target.modelId may contain only ASCII letters, digits, '-', '_', or '.'"
                        .into(),
                );
            }
        }
        None => {}
    }
    normalize_dictation_optional(
        "language",
        &mut value.language,
        MAX_DICTATION_LANGUAGE_CHARS,
    )?;
    normalize_dictation_optional("prompt", &mut value.prompt, MAX_DICTATION_PROMPT_CHARS)?;
    dictation_polish(&mut value.polish)?;
    Ok(())
}

const MAX_RAW_DICTATION_POLISH_DICTIONARY_INPUT: usize = 1000;

fn dictation_polish(value: &mut DictationPolishPolicy) -> Result<(), String> {
    normalize_dictation_optional(
        "polish.connectionId",
        &mut value.connection_id,
        MAX_DICTATION_POLISH_CONNECTION_ID_CHARS,
    )?;
    normalize_dictation_optional(
        "polish.modelId",
        &mut value.model_id,
        MAX_DICTATION_POLISH_MODEL_ID_CHARS,
    )?;
    if value.connection_id.is_some() != value.model_id.is_some() {
        return Err(
            "dictation.polish.connectionId and dictation.polish.modelId must be set together"
                .into(),
        );
    }
    if value.dictionary_terms.len() > MAX_RAW_DICTATION_POLISH_DICTIONARY_INPUT {
        return Err(format!(
            "dictation.polish.dictionaryTerms accepts at most {MAX_RAW_DICTATION_POLISH_DICTIONARY_INPUT} raw entries"
        ));
    }
    let mut seen = BTreeSet::new();
    let mut normalized = Vec::with_capacity(
        value
            .dictionary_terms
            .len()
            .min(MAX_DICTATION_POLISH_DICTIONARY_TERMS),
    );
    for raw in std::mem::take(&mut value.dictionary_terms) {
        if controls(&raw) {
            return Err("dictation.polish.dictionaryTerms contains control characters".into());
        }
        let trimmed = trim(&raw);
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().count() > MAX_DICTATION_POLISH_TERM_CHARS {
            return Err(format!(
                "dictation.polish.dictionaryTerms entries may be at most {MAX_DICTATION_POLISH_TERM_CHARS} characters"
            ));
        }
        if seen.insert(trimmed.to_owned()) {
            if normalized.len() >= MAX_DICTATION_POLISH_DICTIONARY_TERMS {
                return Err(format!(
                    "dictation.polish.dictionaryTerms accepts at most {MAX_DICTATION_POLISH_DICTIONARY_TERMS} terms"
                ));
            }
            normalized.push(trimmed.to_owned());
        }
    }
    value.dictionary_terms = normalized;
    Ok(())
}

fn external_agents(value: &ExternalAgents) -> Result<(), String> {
    let executable = &value.antigravity.executable;

    if !executable.is_empty()
        && (!executable.starts_with('/') || executable.chars().any(|c| c <= '\u{1f}'))
    {
        return Err("Antigravity executable must be an absolute macOS path".into());
    }
    Ok(())
}
fn controls(value: &str) -> bool {
    value
        .chars()
        .any(|c| c <= '\u{1f}' || ('\u{7f}'..='\u{9f}').contains(&c))
}
pub(super) fn trim(value: &str) -> &str {
    // ECMAScript WhiteSpace + LineTerminator; Rust additionally trims U+0085.
    value.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}
pub(super) fn proxy(value: &mut NetworkProxy) -> Result<(), String> {
    if controls(&value.host) {
        return Err("network proxy host contains controls".into());
    }
    value.host = trim(&value.host).into();
    if value.enabled && value.host.is_empty() {
        return Err("enabled proxy requires host".into());
    }
    if value.port == 0 {
        return Err("invalid proxy port".into());
    }

    for values in [&value.bypass_list, &value.auto_bypass_domains] {
        let mut seen = BTreeSet::new();
        for item in values {
            text(item)?;
            if !seen.insert(item) {
                return Err("duplicate proxy domain".into());
            }
        }
    }
    Ok(())
}
fn shell(value: &mut ShellPolicy) -> Result<(), String> {
    value.executable = trim(&value.executable).into();
    if controls(&value.executable)
        || (value.preference == ShellPreference::GitBash && value.executable.is_empty())
    {
        return Err("invalid shell executable".into());
    }
    Ok(())
}
fn is_valid_prompt_template_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes[1..].iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}
fn prompt_templates(values: &mut [PromptTemplate]) -> Result<(), String> {
    let mut seen_ids = BTreeSet::new();
    let mut seen_names = BTreeSet::new();
    for item in values.iter_mut() {
        if controls(&item.id) {
            return Err("prompt template id contains controls".into());
        }
        item.id = trim(&item.id).into();
        text(&item.id)?;
        if !seen_ids.insert(item.id.clone()) {
            return Err("duplicate prompt template id".into());
        }
        if controls(&item.name) {
            return Err("prompt template name contains controls".into());
        }
        item.name = trim(&item.name)
            .trim_start_matches('/')
            .to_ascii_lowercase();
        if !is_valid_prompt_template_name(&item.name) {
            return Err("invalid prompt template name".into());
        }
        if !seen_names.insert(item.name.clone()) {
            return Err("duplicate prompt template name".into());
        }
        if controls(&item.title) {
            return Err("prompt template title contains controls".into());
        }
        item.title = trim(&item.title).into();
        if trim(&item.content).is_empty() {
            return Err("prompt template content must not be empty".into());
        }
        revision(item.updated_at, false)?;
    }
    values.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_template(id: &str, name: &str, content: &str) -> Value {
        json!({
            "id": id,
            "name": name,
            "title": "  Review PR  ",
            "content": content,
            "updatedAt": 1700000000000u64,
        })
    }

    #[test]
    fn prompt_templates_mutation_normalizes_sorts_and_allows_long_slugs() {
        let long_slug = "a".repeat(80);
        let input = normalize_mutation(json!({
            "expectedRevision": 2.0,
            "operation": {
                "kind": "set_prompt_templates",
                "value": [
                    {
                        "id": "  tpl-2  ",
                        "name": format!("  ///{}  ", long_slug.to_uppercase()),
                        "title": "  Long Slug  ",
                        "content": "  Keep indentation\nline 2  ",
                        "updatedAt": 2000.0
                    },
                    sample_template("tpl-1", "/Alpha_1.0-beta", "Check diff carefully.")
                ]
            }
        }))
        .unwrap();

        let RuntimePolicyMutation::SetPromptTemplates { value } = input.operation else {
            panic!("expected set_prompt_templates");
        };
        assert_eq!(input.expected_revision, 2);
        assert_eq!(value.len(), 2);
        assert_eq!(value[0].id, "tpl-2");
        assert_eq!(value[0].name, long_slug);
        assert_eq!(value[0].title, "Long Slug");
        assert_eq!(value[0].content, "  Keep indentation\nline 2  ");
        assert_eq!(value[0].updated_at, 2000);
        assert_eq!(value[1].name, "alpha_1.0-beta");
    }

    #[test]
    fn prompt_templates_reject_invalid_ids_names_duplicates_and_blank_content() {
        let cases = [
            vec![sample_template("   ", "review", "body")],
            vec![sample_template("tpl\n1", "review", "body")],
            vec![sample_template("tpl-1", "-bad-start", "body")],
            vec![sample_template("tpl-1", "skill:review", "body")],
            vec![sample_template("tpl-1", "has space", "body")],
            vec![sample_template("tpl-1", "review", "   \n\t ")],
            vec![
                sample_template("tpl-1", "review", "one"),
                sample_template("tpl-1", "other", "two"),
            ],
            vec![
                sample_template("tpl-1", "/Review", "one"),
                sample_template("tpl-2", "review", "two"),
            ],
            vec![json!({
                "id": "tpl-1",
                "name": "review",
                "title": "bad\ntitle",
                "content": "body",
                "updatedAt": 1
            })],
            vec![json!({
                "id": "tpl-1",
                "name": "review",
                "title": "ok",
                "content": "body",
                "updatedAt": crate::configuration::validation::MAX_SAFE_INTEGER + 1
            })],
        ];
        for templates in cases {
            let result = normalize_mutation(json!({
                "expectedRevision": 0,
                "operation": {
                    "kind": "set_prompt_templates",
                    "value": templates
                }
            }));
            assert!(result.is_err(), "expected invalid prompt templates to fail");
        }
    }

    #[test]
    fn legacy_snapshot_without_prompt_templates_decodes_canonically() {
        let mut snapshot = RuntimePolicySnapshot {
            revision: 3,
            policy: RuntimePolicy::default(),
        };
        let encoded = serde_json::to_value(&snapshot).unwrap();
        assert!(encoded["policy"].get("promptTemplates").is_none());
        let decoded = decode_canonical_snapshot(encoded).unwrap();
        assert!(decoded.policy.prompt_templates.is_empty());

        snapshot.policy.prompt_templates.push(PromptTemplate {
            id: "tpl-1".into(),
            name: "review".into(),
            title: "Code review".into(),
            content: "Review carefully.".into(),
            updated_at: 42,
            pin_action: None,
        });
        let with_templates = serde_json::to_value(&snapshot).unwrap();
        let entry = &with_templates["policy"]["promptTemplates"][0];
        assert!(entry.get("pinAction").is_none());
        assert_eq!(decode_canonical_snapshot(with_templates).unwrap(), snapshot);
    }

    #[test]
    fn prompt_templates_pin_action_defaults_and_roundtrips() {
        let legacy: PromptTemplate = serde_json::from_value(json!({
            "id": "tpl-legacy",
            "name": "legacy",
            "title": "Legacy",
            "content": "Check git status.",
            "updatedAt": 100
        }))
        .unwrap();
        assert_eq!(legacy.pin_action, None);
        let legacy_json = serde_json::to_value(&legacy).unwrap();
        assert!(legacy_json.get("pinAction").is_none());

        let input = normalize_mutation(json!({
            "expectedRevision": 1,
            "operation": {
                "kind": "set_prompt_templates",
                "value": [
                    {
                        "id": "tpl-a",
                        "name": "alpha",
                        "title": "Alpha",
                        "content": "Run alpha.",
                        "updatedAt": 10,
                        "pinAction": "send"
                    },
                    {
                        "id": "tpl-b",
                        "name": "beta",
                        "title": "Beta",
                        "content": "Run beta.",
                        "updatedAt": 20,
                        "pinAction": "insert"
                    },
                    {
                        "id": "tpl-c",
                        "name": "gamma",
                        "title": "Gamma",
                        "content": "Run gamma.",
                        "updatedAt": 30
                    }
                ]
            }
        }))
        .unwrap();

        let RuntimePolicyMutation::SetPromptTemplates { value } = input.operation else {
            panic!("expected set_prompt_templates");
        };
        assert_eq!(value.len(), 3);
        assert_eq!(value[0].pin_action, Some(PromptTemplatePinAction::Send));
        assert_eq!(value[1].pin_action, Some(PromptTemplatePinAction::Insert));
        assert_eq!(value[2].pin_action, None);

        let mut snapshot = RuntimePolicySnapshot {
            revision: 2,
            policy: RuntimePolicy::default(),
        };
        snapshot.policy.prompt_templates = value;
        let encoded = serde_json::to_value(&snapshot).unwrap();
        let items = encoded["policy"]["promptTemplates"].as_array().unwrap();
        assert_eq!(items[0].get("pinAction"), Some(&json!("send")));
        assert_eq!(items[1].get("pinAction"), Some(&json!("insert")));
        assert!(items[2].get("pinAction").is_none());
        assert_eq!(decode_canonical_snapshot(encoded).unwrap(), snapshot);

        let invalid = normalize_mutation(json!({
            "expectedRevision": 1,
            "operation": {
                "kind": "set_prompt_templates",
                "value": [{
                    "id": "tpl-bad",
                    "name": "bad",
                    "title": "Bad",
                    "content": "Body",
                    "updatedAt": 1,
                    "pinAction": "run"
                }]
            }
        }));
        assert!(invalid.is_err());
    }

    #[test]
    fn dictation_policy_legacy_decode_normalizes_and_validates() {
        let mut snapshot = RuntimePolicySnapshot {
            revision: 4,
            policy: RuntimePolicy::default(),
        };
        let encoded = serde_json::to_value(&snapshot).unwrap();
        assert!(encoded["policy"].get("dictation").is_none());
        let decoded = decode_canonical_snapshot(encoded).unwrap();
        assert_eq!(decoded.policy.dictation, DictationPolicy::default());

        let normalized = normalize_mutation(json!({
            "expectedRevision": 4,
            "operation": {
                "kind": "set_dictation",
                "value": {
                    "target": {
                        "kind": "connection",
                        "connectionId": "  conn-1  ",
                        "protocol": "deepseek_tools_asr",
                        "model": "ignored-for-deepseek"
                    },
                    "allowLoopback": true,
                    "language": "  zh  ",
                    "prompt": "  Maka  "
                }
            }
        }))
        .unwrap();
        let RuntimePolicyMutation::SetDictation { value } = normalized.operation else {
            panic!("expected set_dictation");
        };
        assert_eq!(
            value,
            DictationPolicy {
                target: Some(DictationTarget::Connection {
                    connection_id: "conn-1".into(),
                    protocol: DictationProtocol::DeepseekToolsAsr,
                    model: None,
                }),
                allow_loopback: true,
                language: Some("zh".into()),
                prompt: Some("Maka".into()),
                polish: DictationPolishPolicy::default(),
            }
        );

        snapshot.policy.dictation = value;
        let roundtrip = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(decode_canonical_snapshot(roundtrip).unwrap(), snapshot);

        assert!(
            normalize_mutation(json!({
                "expectedRevision": 4,
                "operation": {
                    "kind": "set_dictation",
                    "value": {
                        "target": {
                            "kind": "connection",
                            "connectionId": "   ",
                            "protocol": "openai_audio_transcriptions"
                        }
                    }
                }
            }))
            .is_err()
        );
        assert!(
            normalize_mutation(json!({
                "expectedRevision": 4,
                "operation": {
                    "kind": "set_dictation",
                    "value": {
                        "language": "en\u{0007}"
                    }
                }
            }))
            .is_err()
        );

        // Polish settings default disabled and serialize/deserialize cleanly with dedup & trimming.
        let polish_norm = normalize_mutation(json!({
            "expectedRevision": 5,
            "operation": {
                "kind": "set_dictation",
                "value": {
                    "polish": {
                        "enabled": true,
                        "connectionId": "  conn-fast  ",
                        "modelId": "  gpt-4o-mini  ",
                        "dictionaryTerms": ["  Maka  ", "", "   ", "Qwen3-ASR", "Maka", "NSH"]
                    }
                }
            }
        }))
        .unwrap();
        let RuntimePolicyMutation::SetDictation { value: polish_val } = polish_norm.operation
        else {
            panic!("expected set_dictation");
        };
        assert_eq!(
            polish_val.polish,
            DictationPolishPolicy {
                enabled: true,
                connection_id: Some("conn-fast".into()),
                model_id: Some("gpt-4o-mini".into()),
                dictionary_terms: vec!["Maka".into(), "Qwen3-ASR".into(), "NSH".into()],
            }
        );

        // Paired connectionId/modelId requirement.
        assert!(
            normalize_mutation(json!({
                "expectedRevision": 5,
                "operation": {
                    "kind": "set_dictation",
                    "value": {
                        "polish": {
                            "enabled": true,
                            "connectionId": "conn-fast"
                        }
                    }
                }
            }))
            .is_err()
        );

        // Reject terms exceeding per-term length limit (> 64 chars).
        let long_term = "a".repeat(MAX_DICTATION_POLISH_TERM_CHARS + 1);
        assert!(
            normalize_mutation(json!({
                "expectedRevision": 5,
                "operation": {
                    "kind": "set_dictation",
                    "value": {
                        "polish": {
                            "dictionaryTerms": [long_term]
                        }
                    }
                }
            }))
            .is_err()
        );

        // Reject > 200 unique dictionary terms.
        let too_many: Vec<String> = (0..=MAX_DICTATION_POLISH_DICTIONARY_TERMS)
            .map(|i| format!("term-{i}"))
            .collect();
        assert!(
            normalize_mutation(json!({
                "expectedRevision": 5,
                "operation": {
                    "kind": "set_dictation",
                    "value": {
                        "polish": {
                            "dictionaryTerms": too_many
                        }
                    }
                }
            }))
            .is_err()
        );

        // Reject > 1000 raw input entries with accurate raw cap in error message.
        let raw_flood: Vec<String> = (0..=MAX_RAW_DICTATION_POLISH_DICTIONARY_INPUT)
            .map(|_| String::new())
            .collect();
        let flood_err = normalize_mutation(json!({
            "expectedRevision": 5,
            "operation": {
                "kind": "set_dictation",
                "value": {
                    "polish": {
                        "dictionaryTerms": raw_flood
                    }
                }
            }
        }))
        .unwrap_err();
        assert!(
            flood_err.contains(&MAX_RAW_DICTATION_POLISH_DICTIONARY_INPUT.to_string()),
            "expected raw cap 1000 in error, got: {flood_err}"
        );

        // Backward-compatibility: legacy snapshots without polish or with partial polish decode canonically.
        let mut legacy_json = serde_json::to_value(&RuntimePolicySnapshot {
            revision: 7,
            policy: RuntimePolicy::default(),
        })
        .unwrap();
        legacy_json["policy"]["dictation"] = json!({
            "target": {
                "kind": "local_native",
                "modelId": "whisper-base-int8"
            },
            "language": "zh"
        });
        let legacy_no_polish = decode_canonical_snapshot(legacy_json).unwrap();
        assert_eq!(
            legacy_no_polish.policy.dictation.polish,
            DictationPolishPolicy::default()
        );
        assert!(!legacy_no_polish.policy.dictation.polish.enabled);

        let partial_polish = normalize_mutation(json!({
            "expectedRevision": 7,
            "operation": {
                "kind": "set_dictation",
                "value": {
                    "polish": {
                        "enabled": true
                    }
                }
            }
        }))
        .unwrap();
        let RuntimePolicyMutation::SetDictation { value: partial_val } = partial_polish.operation
        else {
            panic!("expected set_dictation");
        };
        assert_eq!(
            partial_val.polish,
            DictationPolishPolicy {
                enabled: true,
                connection_id: None,
                model_id: None,
                dictionary_terms: vec![],
            }
        );

        // Reject control characters in dictionary terms.
        assert!(
            normalize_mutation(json!({
                "expectedRevision": 5,
                "operation": {
                    "kind": "set_dictation",
                    "value": {
                        "polish": {
                            "dictionaryTerms": ["Maka\nInject"]
                        }
                    }
                }
            }))
            .is_err()
        );
    }
}
