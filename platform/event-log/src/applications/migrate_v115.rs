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

//! Atomic forward migration (v115) renaming Baka's legacy `bot` terminology in
//! persisted application packages, sources, launch grants, operation contracts,
//! operation records, and caller intents.

use super::invalid;
use crate::StoreError;
use base64::{Engine, engine::general_purpose::STANDARD};
use maka_packages::Package;
use maka_plugin_core::{
    composition::{Input, InstanceId, Node, Override, PackageUse},
    deployment::DeploymentRef,
    operation::OperationResult,
    package::{PackageRef, PackageSelection},
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Duration,
};
use uuid::Uuid;

const BASELINE_ID: &str = "maka.product.installation";
const SETTINGS_DATABASE: &str = "configuration-rust.sqlite";
const IMPL_AGENT: &str = "maka.agent.api";

pub fn rename_agent_method(method: &str) -> Option<&'static str> {
    match method {
        "openBot" => Some("openBaka"),
        "markBotRead" => Some("markBakaRead"),
        "respondBotChoice" => Some("respondBakaChoice"),
        "dismissBotChoice" => Some("dismissBakaChoice"),
        "botOutbox" => Some("bakaOutbox"),
        "watchBotOutbox" => Some("watchBakaOutbox"),
        _ => None,
    }
}

pub fn rewrite_bot_quote_id(value: &str) -> Option<String> {
    let rest = value.strip_prefix("bot/")?;
    if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
        Some(format!("baka/{rest}"))
    } else {
        None
    }
}

/// Rewrites structured Baka fields inside an RPC request input or returned value.
/// Never touches arbitrary user text, code, attachments, or third-party channel data.
pub fn transform_rpc_payload(value: &mut Value) -> bool {
    match value {
        Value::Object(map) => {
            let mut changed = false;

            // Settings preference mutation: kind = "bot_choice_auto_expire"
            if map.get("kind").and_then(Value::as_str) == Some("bot_choice_auto_expire") {
                map.insert(
                    "kind".to_owned(),
                    Value::String("baka_choice_auto_expire".to_owned()),
                );
                changed = true;
            }
            // MessageOrigin::BotWorker -> BakaWorker
            if map.get("kind").and_then(Value::as_str) == Some("bot_worker")
                && map.contains_key("sessionId")
            {
                map.insert("kind".to_owned(), Value::String("baka_worker".to_owned()));
                changed = true;
            }
            // Continuation::Unavailable { reason: "bot" }
            if map.get("kind").and_then(Value::as_str) == Some("unavailable")
                && map.get("reason").and_then(Value::as_str) == Some("bot")
            {
                map.insert("reason".to_owned(), Value::String("baka".to_owned()));
                changed = true;
            }
            // BakaChoiceResolution.dismissedBy == "bot"
            if map.get("dismissedBy").and_then(Value::as_str) == Some("bot") {
                map.insert("dismissedBy".to_owned(), Value::String("baka".to_owned()));
                changed = true;
            }
            // TaskPlan.pauseSource == "bot"
            if map.get("pauseSource").and_then(Value::as_str) == Some("bot") {
                map.insert("pauseSource".to_owned(), Value::String("baka".to_owned()));
                changed = true;
            }
            // QuoteRef.sourceMessageId == "bot/{seq}"
            if let Some(Value::String(id)) = map.get("sourceMessageId")
                && let Some(next) = rewrite_bot_quote_id(id)
            {
                map.insert("sourceMessageId".to_owned(), Value::String(next));
                changed = true;
            }
            // Structured field renames
            for (old_k, new_k) in [
                ("isBot", "isBaka"),
                ("botChoiceAutoExpire", "bakaChoiceAutoExpire"),
                ("botOutboxSequence", "bakaOutboxSequence"),
                ("botOpenChoicesDigest", "bakaOpenChoicesDigest"),
            ] {
                if let Some(v) = map.remove(old_k) {
                    map.entry(new_k.to_owned()).or_insert(v);
                    changed = true;
                }
            }
            // Recurse only into structured child fields (skipping raw text/body/markdown/content strings)
            for (k, v) in map.iter_mut() {
                if matches!(
                    k.as_str(),
                    "text" | "body" | "markdown" | "prompt" | "summary" | "diagnostic"
                ) {
                    continue;
                }
                changed |= transform_rpc_payload(v);
            }
            changed
        }
        Value::Array(items) => {
            let mut changed = false;
            for item in items.iter_mut() {
                changed |= transform_rpc_payload(item);
            }
            changed
        }
        _ => false,
    }
}

pub fn migrate_bot_to_baka(c: &Connection) -> Result<(), StoreError> {
    migrate_packages_sources_and_launch(c)?;
    migrate_operations_and_intents(c)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HostGrant {
    methods: BTreeSet<String>,
    recovery: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HostEndpointSpec {
    consumer: InstanceId,
    import: String,
    grant: HostGrant,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum LaunchConfiguration {
    PublicHost {
        endpoints: BTreeMap<String, HostEndpointSpec>,
        #[serde(
            default,
            rename = "productMethods",
            skip_serializing_if = "BTreeSet::is_empty"
        )]
        product_methods: BTreeSet<String>,
    },
}

type RevisionMap = BTreeMap<(String, String), String>;
type AgentPackageTargets = BTreeSet<(String, String, Option<String>)>;
type CompositionChildTargets = BTreeSet<(String, String, String)>;
type CompositionChildPackages = BTreeMap<(String, String, String), (String, String)>;

struct PackageFile {
    path: String,
    content_id: Option<i64>,
    bytes: Vec<u8>,
}

struct UpgradedPackage {
    id: String,
    orig_rev: String,
    new_rev: String,
    files: Vec<PackageFile>,
}

fn record_rewrite(rewritten: &mut RevisionMap, id: String, orig_rev: String, new_rev: String) {
    for ((k_id, _), v_rev) in rewritten.iter_mut() {
        if *k_id == id && *v_rev == orig_rev {
            *v_rev = new_rev.clone();
        }
    }
    rewritten.insert((id, orig_rev), new_rev);
}

fn migrate_packages_sources_and_launch(c: &Connection) -> Result<(), StoreError> {
    let (mut rewritten, mut agent_targets, mut all_upgraded) = migrate_native_packages(c)?;
    let (mut comp_child_targets, mut comp_child_packages) =
        migrate_composition_packages(c, &mut rewritten, &agent_targets, &mut all_upgraded)?;
    rewrite_source_packages(c, &rewritten)?;
    rewrite_application_sources(
        c,
        &rewritten,
        &agent_targets,
        &comp_child_targets,
        &comp_child_packages,
    )?;
    delete_unreferenced_old_packages(c, &all_upgraded)?;
    migrate_launch_configuration(c)?;
    if let Some(pending) = c
        .query_row(
            "SELECT pending FROM application_launch WHERE singleton = 1 AND pending IS NOT NULL",
            [],
            |row| row.get::<_, Vec<u8>>(0),
        )
        .optional()?
    {
        migrate_pending_launch(
            c,
            &pending,
            &rewritten,
            &mut agent_targets,
            &mut comp_child_targets,
            &mut comp_child_packages,
        )?;
    }
    Ok(())
}

fn replace_standalone_word(input: &str, needle: &str, replacement: &str) -> String {
    let bytes = input.as_bytes();
    let nbytes = needle.as_bytes();
    let mut out = String::with_capacity(input.len() + 8);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(nbytes) {
            let prev_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            let after = i + nbytes.len();
            let next_ok = after == bytes.len() || !bytes[after].is_ascii_alphanumeric();
            if prev_ok && next_ok {
                out.push_str(replacement);
                i = after;
                continue;
            }
        }
        let ch = input[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn transform_contract_description(s: &str) -> Option<String> {
    if !s.contains("Bot") && !s.contains("bot") {
        return None;
    }
    let mut next = s
        .replace("created by the Bot ", "created by Baka ")
        .replace("for the Bot to review.", "for Baka to review.")
        .replace("openBot", "openBaka")
        .replace("markBotRead", "markBakaRead")
        .replace("respondBotChoice", "respondBakaChoice")
        .replace("dismissBotChoice", "dismissBakaChoice")
        .replace("watchBotOutbox", "watchBakaOutbox")
        .replace("botOutboxSequence", "bakaOutboxSequence")
        .replace("botOutbox", "bakaOutbox")
        .replace("botChoiceAutoExpire", "bakaChoiceAutoExpire")
        .replace("BotChoice", "BakaChoice")
        .replace("BotMessage", "BakaMessage")
        .replace("BotOutbox", "BakaOutbox")
        .replace("BotSession", "BakaSession")
        .replace("BotWorker", "BakaWorker");
    next = replace_standalone_word(&next, "Bot", "Baka");
    (next != s).then_some(next)
}

fn rename_schema_string(s: &str, in_agent_enum: bool) -> Option<String> {
    if let Some(rest) = s.strip_prefix("#/$defs/AgentBot") {
        return Some(format!("#/$defs/AgentBaka{rest}"));
    }
    if let Some(rest) = s.strip_prefix("#/definitions/AgentBot") {
        return Some(format!("#/definitions/AgentBaka{rest}"));
    }
    if s == "#/$defs/BotChoiceAutoExpire" {
        return Some("#/$defs/BakaChoiceAutoExpire".to_owned());
    }
    if s == "#/definitions/BotChoiceAutoExpire" {
        return Some("#/definitions/BakaChoiceAutoExpire".to_owned());
    }
    if let Some(rest) = s.strip_prefix("AgentBot") {
        return Some(format!("AgentBaka{rest}"));
    }
    match s {
        "BotChoiceAutoExpire" => Some("BakaChoiceAutoExpire".to_owned()),
        "botChoiceAutoExpire" => Some("bakaChoiceAutoExpire".to_owned()),
        "bot_choice_auto_expire" => Some("baka_choice_auto_expire".to_owned()),
        "botOutboxSequence" => Some("bakaOutboxSequence".to_owned()),
        "botSessionId" => Some("bakaSessionId".to_owned()),
        "bot_session_id" => Some("baka_session_id".to_owned()),
        "isBot" => Some("isBaka".to_owned()),
        "bot_worker" => Some("baka_worker".to_owned()),
        "bot" if in_agent_enum => Some("baka".to_owned()),
        _ => None,
    }
}

fn is_bot_enum_type_name(name: &str) -> bool {
    matches!(
        name,
        "AgentBotChoiceDismissActor"
            | "AgentBakaChoiceDismissActor"
            | "AgentCheckpointContinuationRejection"
            | "PauseSource"
    )
}

fn transform_json_schema(value: &mut Value, in_agent_enum: bool) -> bool {
    match value {
        Value::Object(map) => {
            let mut changed = false;
            let title_is_bot_enum = map
                .get("title")
                .and_then(Value::as_str)
                .is_some_and(is_bot_enum_type_name);
            let next_enum_ctx = in_agent_enum || title_is_bot_enum;

            // Rename keys inside object maps ($defs, definitions, properties)
            let keys: Vec<String> = map.keys().cloned().collect();
            for key in keys {
                let renamed = if let Some(rest) = key.strip_prefix("AgentBot") {
                    Some(format!("AgentBaka{rest}"))
                } else {
                    match key.as_str() {
                        "BotChoiceAutoExpire" => Some("BakaChoiceAutoExpire".to_owned()),
                        "botChoiceAutoExpire" => Some("bakaChoiceAutoExpire".to_owned()),
                        "botOutboxSequence" => Some("bakaOutboxSequence".to_owned()),
                        "botSessionId" => Some("bakaSessionId".to_owned()),
                        "isBot" => Some("isBaka".to_owned()),
                        _ => None,
                    }
                };
                if let Some(new_key) = renamed
                    && let Some(val) = map.remove(&key)
                {
                    map.insert(new_key, val);
                    changed = true;
                }
            }

            // Detect both $defs type-key names and inline property enum contexts.
            for (k, v) in map.iter_mut() {
                if k == "description" {
                    if let Value::String(desc) = v
                        && let Some(next_desc) = transform_contract_description(desc)
                    {
                        *desc = next_desc;
                        changed = true;
                    }
                    continue;
                }
                let child_ctx = next_enum_ctx
                    || is_bot_enum_type_name(k)
                    || matches!(k.as_str(), "dismissedBy" | "pauseSource" | "reason");
                changed |= transform_json_schema(v, child_ctx);
            }
            changed
        }
        Value::Array(items) => {
            let mut changed = false;
            for item in items.iter_mut() {
                changed |= transform_json_schema(item, in_agent_enum);
            }
            changed
        }
        Value::String(s) => {
            if let Some(next) = rename_schema_string(s, in_agent_enum) {
                *s = next;
                true
            } else {
                false
            }
        }
        _ => false,
    }
}

fn transform_contract_value(contract: &mut Value) -> bool {
    let Some(name) = contract
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return false;
    };
    let is_agent = name == "maka.agent.Agent";
    let is_settings = name.starts_with("maka.settings.");
    if !is_agent && !is_settings {
        return false;
    }
    let Some(methods) = contract
        .pointer_mut("/interface/methods")
        .and_then(Value::as_object_mut)
    else {
        return false;
    };
    let mut changed = false;
    if is_agent {
        let keys: Vec<String> = methods.keys().cloned().collect();
        for key in keys {
            if let Some(new_key) = rename_agent_method(&key)
                && let Some(val) = methods.remove(&key)
            {
                methods.insert(new_key.to_owned(), val);
                changed = true;
            }
        }
    }
    for method in methods.values_mut() {
        if let Some(input) = method.get_mut("input") {
            changed |= transform_json_schema(input, false);
        }
        if let Some(output) = method.get_mut("output") {
            changed |= transform_json_schema(output, false);
        }
    }
    changed
}

fn rename_agent_config_schema(entry: &mut Value) -> bool {
    let Some(cfg) = entry
        .get_mut("configuration")
        .and_then(Value::as_object_mut)
    else {
        return false;
    };
    let mut changed = false;
    if let Some(props) = cfg.get_mut("properties").and_then(Value::as_object_mut)
        && let Some(mut bot_schema) = props.remove("bot")
    {
        transform_json_schema(&mut bot_schema, false);
        props.entry("baka".to_owned()).or_insert(bot_schema);
        changed = true;
    }
    if let Some(req) = cfg.get_mut("required").and_then(Value::as_array_mut) {
        for item in req.iter_mut() {
            if item.as_str() == Some("bot") {
                *item = Value::String("baka".to_owned());
                changed = true;
            }
        }
    }
    changed
}

fn transform_host_entry(entry: &mut Value) -> (bool, bool) {
    let is_agent = entry
        .pointer("/implementation/kind")
        .and_then(Value::as_str)
        == Some("native")
        && entry
            .pointer("/implementation/implementation")
            .and_then(Value::as_str)
            == Some(IMPL_AGENT);
    let mut changed = false;
    if is_agent {
        changed |= rename_agent_config_schema(entry);
    }
    if let Some(exports) = entry.get_mut("exports").and_then(Value::as_object_mut) {
        for export in exports.values_mut() {
            if let Some(contract) = export.get_mut("contract") {
                changed |= transform_contract_value(contract);
            }
        }
    }
    if let Some(imports) = entry.get_mut("imports").and_then(Value::as_object_mut) {
        for import in imports.values_mut() {
            if let Some(contract) = import.get_mut("contract") {
                changed |= transform_contract_value(contract);
            }
        }
    }
    (is_agent, changed)
}

fn inspect_and_transform_native_manifest(manifest: &mut Value) -> (Vec<Option<String>>, bool) {
    let mut agent_entries = Vec::new();
    let mut changed = false;
    let Some(app) = manifest
        .get_mut("application")
        .and_then(Value::as_object_mut)
    else {
        return (agent_entries, false);
    };
    if let Some(host) = app.get_mut("host") {
        let (is_agent, entry_changed) = transform_host_entry(host);
        if is_agent {
            agent_entries.push(None);
        }
        changed |= entry_changed;
    }
    if let Some(hosts) = app.get_mut("hosts").and_then(Value::as_object_mut) {
        for (name, entry) in hosts.iter_mut() {
            let (is_agent, entry_changed) = transform_host_entry(entry);
            if is_agent {
                agent_entries.push(Some(name.clone()));
            }
            changed |= entry_changed;
        }
    }
    // Also update any package importing maka.agent.Agent or maka.settings.* contracts
    if let Some(ui) = app.get_mut("ui").and_then(Value::as_object_mut)
        && let Some(imports) = ui.get_mut("imports").and_then(Value::as_object_mut)
    {
        for import in imports.values_mut() {
            if let Some(contract) = import.get_mut("contract") {
                changed |= transform_contract_value(contract);
            }
        }
    }
    (agent_entries, changed)
}

fn migrate_native_packages(
    c: &Connection,
) -> Result<(RevisionMap, AgentPackageTargets, Vec<UpgradedPackage>), StoreError> {
    let rows: Vec<(String, String)> = {
        let mut stmt = c.prepare(
            "SELECT id, revision FROM application_packages WHERE id <> ?1 ORDER BY id, revision",
        )?;
        stmt.query_map(params![BASELINE_ID], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<Vec<_>, _>>()?
    };

    let mut rewritten = RevisionMap::new();
    let mut agent_targets = AgentPackageTargets::new();
    let mut upgraded = Vec::new();

    maka_plugin_core::with_validation_cache(|| -> Result<(), StoreError> {
        for (pkg_id, orig_rev) in rows {
            let mut files = load_package_files(c, &pkg_id, &orig_rev)?;
            let mut entries = Vec::new();
            let mut changed = false;
            for file in &mut files {
                if file.path == maka_packages::MANIFEST_FILE
                    && let Ok(mut manifest) = serde_json::from_slice::<Value>(&file.bytes)
                {
                    let (found, m_changed) = inspect_and_transform_native_manifest(&mut manifest);
                    entries.extend(found);
                    if m_changed {
                        file.bytes = serde_json::to_vec(&manifest)?;
                        file.content_id = None;
                        changed = true;
                    }
                }
            }
            for entry_name in &entries {
                agent_targets.insert((pkg_id.clone(), orig_rev.clone(), entry_name.clone()));
            }
            if !changed {
                continue;
            }
            let file_map: BTreeMap<String, Vec<u8>> = files
                .iter()
                .map(|f| (f.path.clone(), f.bytes.clone()))
                .collect();
            let package = Package::new(file_map).map_err(|error| {
                invalid(format!("invalid v115 migrated package {pkg_id}: {error}"))
            })?;
            let new_rev = package.digest().to_owned();
            if new_rev != orig_rev {
                for entry_name in &entries {
                    agent_targets.insert((pkg_id.clone(), new_rev.clone(), entry_name.clone()));
                }
                rewritten.insert((pkg_id.clone(), orig_rev.clone()), new_rev.clone());
                upgraded.push(UpgradedPackage {
                    id: pkg_id,
                    orig_rev,
                    new_rev,
                    files,
                });
            }
        }
        Ok(())
    })?;

    if !upgraded.is_empty() {
        persist_upgraded_packages(c, &upgraded)?;
    }

    Ok((rewritten, agent_targets, upgraded))
}

fn host_entry_from_json(use_package: Option<&Value>) -> Option<Option<String>> {
    match use_package {
        None => Some(None),
        Some(Value::String(s)) if s == "host" => Some(None),
        Some(Value::Object(map)) => map
            .get("hostEntry")
            .and_then(Value::as_str)
            .map(|name| Some(name.to_owned())),
        _ => None,
    }
}

type CompositionRewrite = (Vec<String>, Vec<(String, (String, String))>, bool);

fn rewrite_composition_manifest(
    manifest: &mut Value,
    rewritten: &RevisionMap,
    agent_targets: &AgentPackageTargets,
) -> CompositionRewrite {
    let mut child_targets = Vec::new();
    let mut child_packages = Vec::new();
    let Some(comp) = manifest
        .get_mut("application")
        .and_then(Value::as_object_mut)
        .and_then(|a| a.get_mut("composition"))
        .and_then(Value::as_object_mut)
    else {
        return (child_targets, child_packages, false);
    };
    let mut changed = false;
    for section in ["imports", "exports"] {
        if let Some(map) = comp.get_mut(section).and_then(Value::as_object_mut) {
            for item in map.values_mut() {
                if let Some(contract) = item.get_mut("contract") {
                    changed |= transform_contract_value(contract);
                }
            }
        }
    }
    let Some(children) = comp.get_mut("children").and_then(Value::as_object_mut) else {
        return (child_targets, child_packages, changed);
    };
    for (child_name, node) in children.iter_mut() {
        let Some(node_obj) = node.as_object_mut() else {
            continue;
        };
        let entry_name = host_entry_from_json(node_obj.get("usePackage"));
        let mut is_agent = false;
        if let Some(pkg_sel) = node_obj.get_mut("package").and_then(Value::as_object_mut)
            && pkg_sel.get("source").and_then(Value::as_str) == Some("pinned")
            && let Some(pkg_ref) = pkg_sel.get_mut("package").and_then(Value::as_object_mut)
            && let (Some(id), Some(rev)) = (
                pkg_ref.get("id").and_then(Value::as_str).map(str::to_owned),
                pkg_ref
                    .get("revision")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            )
        {
            let effective_rev = if let Some(new_rev) = rewritten.get(&(id.clone(), rev.clone())) {
                if *new_rev != rev {
                    pkg_ref.insert("revision".to_owned(), Value::String(new_rev.clone()));
                    changed = true;
                }
                new_rev.clone()
            } else {
                rev
            };
            child_packages.push((child_name.clone(), (id.clone(), effective_rev.clone())));
            if let Some(host_entry) = entry_name {
                is_agent = agent_targets.contains(&(id, effective_rev, host_entry));
            }
        }
        if is_agent {
            child_targets.push(child_name.clone());
            if let Some(cfg) = node_obj
                .get_mut("configuration")
                .and_then(Value::as_object_mut)
            {
                if let Some(values) = cfg.get_mut("values").and_then(Value::as_object_mut)
                    && let Some(v) = values.remove("bot")
                {
                    values.entry("baka".to_owned()).or_insert(v);
                    changed = true;
                }
                if let Some(parameters) = cfg.get_mut("parameters").and_then(Value::as_object_mut)
                    && let Some(v) = parameters.remove("bot")
                {
                    parameters.entry("baka".to_owned()).or_insert(v);
                    changed = true;
                }
            }
        }
        if let Some(overrides) = node_obj.get_mut("overrides").and_then(Value::as_array_mut) {
            for patch in overrides {
                if let Some(pkg_ref) = patch
                    .as_object_mut()
                    .and_then(|p| p.get_mut("package"))
                    .and_then(Value::as_object_mut)
                    && let (Some(id), Some(rev)) = (
                        pkg_ref.get("id").and_then(Value::as_str).map(str::to_owned),
                        pkg_ref
                            .get("revision")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    )
                    && let Some(new_rev) = rewritten.get(&(id, rev.clone()))
                    && *new_rev != rev
                {
                    pkg_ref.insert("revision".to_owned(), Value::String(new_rev.clone()));
                    changed = true;
                }
                if let Some(cfg) = patch
                    .get_mut("configuration")
                    .and_then(Value::as_object_mut)
                    && let Some(v) = cfg.remove("bot")
                {
                    cfg.entry("baka".to_owned()).or_insert(v);
                    changed = true;
                }
                if let Some(fields) = patch
                    .get_mut("configurationFields")
                    .and_then(Value::as_array_mut)
                {
                    for field in fields {
                        if field.get("path") == Some(&serde_json::json!(["bot"])) {
                            field["path"] = serde_json::json!(["baka"]);
                            changed = true;
                        }
                    }
                }
            }
        }
    }
    (child_targets, child_packages, changed)
}

fn migrate_composition_packages(
    c: &Connection,
    rewritten: &mut RevisionMap,
    agent_targets: &AgentPackageTargets,
    all_upgraded: &mut Vec<UpgradedPackage>,
) -> Result<(CompositionChildTargets, CompositionChildPackages), StoreError> {
    let mut comp_child_targets = CompositionChildTargets::new();
    let mut comp_child_packages = CompositionChildPackages::new();
    let mut processed_orig: BTreeSet<(String, String)> = BTreeSet::new();

    maka_plugin_core::with_validation_cache(|| -> Result<(), StoreError> {
        loop {
            let rows: Vec<(String, String)> = {
                let mut stmt = c.prepare(
                    "SELECT id, revision FROM application_packages ORDER BY id, revision",
                )?;
                stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<Result<Vec<_>, _>>()?
            };
            let mut round_upgraded = Vec::new();
            for (pkg_id, orig_rev) in rows {
                if processed_orig.contains(&(pkg_id.clone(), orig_rev.clone())) {
                    continue;
                }
                let mut files = load_package_files(c, &pkg_id, &orig_rev)?;
                let mut changed = false;
                let mut children_targets = Vec::new();
                let mut children_pkgs = Vec::new();
                for file in &mut files {
                    if file.path == maka_packages::MANIFEST_FILE
                        && let Ok(mut manifest) = serde_json::from_slice::<Value>(&file.bytes)
                    {
                        let (ct, cp, m_changed) =
                            rewrite_composition_manifest(&mut manifest, rewritten, agent_targets);
                        children_targets.extend(ct);
                        children_pkgs.extend(cp);
                        if m_changed {
                            file.bytes = serde_json::to_vec(&manifest)?;
                            file.content_id = None;
                            changed = true;
                        }
                    }
                }
                for child_name in &children_targets {
                    comp_child_targets.insert((
                        pkg_id.clone(),
                        orig_rev.clone(),
                        child_name.clone(),
                    ));
                }
                for (child_name, child_pkg) in &children_pkgs {
                    comp_child_packages.insert(
                        (pkg_id.clone(), orig_rev.clone(), child_name.clone()),
                        child_pkg.clone(),
                    );
                }
                if !changed {
                    continue;
                }
                let file_map: BTreeMap<String, Vec<u8>> = files
                    .iter()
                    .map(|f| (f.path.clone(), f.bytes.clone()))
                    .collect();
                let package = Package::new(file_map).map_err(|error| {
                    invalid(format!(
                        "invalid v115 migrated composition package {pkg_id}: {error}"
                    ))
                })?;
                let new_rev = package.digest().to_owned();
                processed_orig.insert((pkg_id.clone(), orig_rev.clone()));
                if new_rev != orig_rev {
                    for child_name in &children_targets {
                        comp_child_targets.insert((
                            pkg_id.clone(),
                            new_rev.clone(),
                            child_name.clone(),
                        ));
                    }
                    for (child_name, child_pkg) in &children_pkgs {
                        comp_child_packages.insert(
                            (pkg_id.clone(), new_rev.clone(), child_name.clone()),
                            child_pkg.clone(),
                        );
                    }
                    record_rewrite(rewritten, pkg_id.clone(), orig_rev.clone(), new_rev.clone());
                    round_upgraded.push(UpgradedPackage {
                        id: pkg_id,
                        orig_rev,
                        new_rev,
                        files,
                    });
                }
            }
            if round_upgraded.is_empty() {
                break;
            }
            persist_upgraded_packages(c, &round_upgraded)?;
            all_upgraded.extend(round_upgraded);
        }
        Ok(())
    })?;

    Ok((comp_child_targets, comp_child_packages))
}

fn load_package_files(
    c: &Connection,
    pkg_id: &str,
    pkg_rev: &str,
) -> Result<Vec<PackageFile>, StoreError> {
    let entries: Vec<(String, i64)> = {
        let mut stmt = c.prepare(
            "SELECT path, content_id
             FROM application_package_files
             WHERE id = ?1 AND revision = ?2
             ORDER BY path",
        )?;
        stmt.query_map(params![pkg_id, pkg_rev], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?
    };
    let mut rows = Vec::with_capacity(entries.len());
    for (path, cid) in entries {
        let bytes = read_content_bytes_by_id(c, cid)?;
        rows.push(PackageFile {
            path,
            content_id: Some(cid),
            bytes,
        });
    }
    Ok(rows)
}

fn persist_upgraded_packages(
    c: &Connection,
    upgraded: &[UpgradedPackage],
) -> Result<(), StoreError> {
    let mut exists_stmt = c.prepare(
        "SELECT EXISTS(SELECT 1 FROM application_packages WHERE id = ?1 AND revision = ?2)",
    )?;
    let mut insert_pkg =
        c.prepare("INSERT INTO application_packages(id, revision) VALUES (?1, ?2)")?;
    let mut insert_file = c.prepare(
        "INSERT INTO application_package_files(id, revision, path, content_id) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for entry in upgraded {
        let exists: bool =
            exists_stmt.query_row(params![&entry.id, &entry.new_rev], |row| row.get(0))?;
        if exists {
            continue;
        }
        insert_pkg.execute(params![&entry.id, &entry.new_rev])?;
        for file in &entry.files {
            let content_id = match file.content_id {
                Some(id) => id,
                None => {
                    let digest = format!("sha256:{}", hex::encode(Sha256::digest(&file.bytes)));
                    crate::content::put(c, &digest, &file.bytes)?
                }
            };
            insert_file.execute(params![&entry.id, &entry.new_rev, &file.path, content_id])?;
        }
    }
    Ok(())
}

fn rewrite_source_packages(c: &Connection, rewritten: &RevisionMap) -> Result<(), StoreError> {
    if rewritten.is_empty() {
        return Ok(());
    }
    let rows: Vec<(String, i64, String, String)> = {
        let mut stmt = c.prepare(
            "SELECT deployment, source_revision, id, revision FROM application_source_packages",
        )?;
        stmt.query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<Vec<_>, _>>()?
    };
    let mut insert_new = c.prepare(
        "INSERT OR IGNORE INTO application_source_packages(deployment, source_revision, id, revision)
         VALUES (?1, ?2, ?3, ?4)",
    )?;
    let mut delete_old = c.prepare(
        "DELETE FROM application_source_packages
         WHERE deployment = ?1 AND source_revision = ?2 AND id = ?3 AND revision = ?4",
    )?;
    for (deployment, source_revision, id, old_rev) in rows {
        let Some(new_rev) = rewritten.get(&(id.clone(), old_rev.clone())) else {
            continue;
        };
        insert_new.execute(params![&deployment, source_revision, &id, new_rev])?;
        delete_old.execute(params![&deployment, source_revision, &id, &old_rev])?;
    }
    Ok(())
}

fn rewrite_package_ref(reference: &mut PackageRef, rewritten: &RevisionMap) -> bool {
    let Some(new_rev) = rewritten.get(&(reference.id.clone(), reference.revision.clone())) else {
        return false;
    };
    if reference.revision == *new_rev {
        return false;
    }
    reference.revision = new_rev.clone();
    true
}

fn node_is_agent(node: &Node, agent_targets: &AgentPackageTargets) -> bool {
    let PackageSelection::Pinned { package } = &node.package else {
        return false;
    };
    let host_entry = match &node.use_package {
        PackageUse::Host => None,
        PackageUse::HostEntry(name) => Some(name.clone()),
        PackageUse::Ui | PackageUse::Composition => return false,
    };
    agent_targets.contains(&(package.id.clone(), package.revision.clone(), host_entry))
        || package.id == "maka.agent"
}

fn override_targets_agent(
    patch: &Override,
    root_comp: Option<(&str, &str)>,
    agent_targets: &AgentPackageTargets,
    comp_child_targets: &CompositionChildTargets,
    comp_child_packages: &CompositionChildPackages,
) -> bool {
    if let Some(pkg) = &patch.package {
        let host_entry = match &patch.use_package {
            None | Some(PackageUse::Host) => None,
            Some(PackageUse::HostEntry(name)) => Some(name.clone()),
            Some(PackageUse::Ui | PackageUse::Composition) => return false,
        };
        return agent_targets.contains(&(pkg.id.clone(), pkg.revision.clone(), host_entry))
            || pkg.id == "maka.agent";
    }
    if matches!(
        patch.use_package,
        Some(PackageUse::Ui | PackageUse::Composition)
    ) {
        return false;
    }
    if patch.path.last().map(String::as_str) == Some("agent") {
        return true;
    }
    let Some((mut cur_id, mut cur_rev)) =
        root_comp.map(|(id, rev)| (id.to_owned(), rev.to_owned()))
    else {
        return false;
    };
    if patch.path.is_empty() {
        return false;
    }
    for segment in &patch.path[..patch.path.len() - 1] {
        let Some((next_id, next_rev)) =
            comp_child_packages.get(&(cur_id, cur_rev, segment.clone()))
        else {
            return false;
        };
        cur_id = next_id.clone();
        cur_rev = next_rev.clone();
    }
    let Some(leaf) = patch.path.last() else {
        return false;
    };
    comp_child_targets.contains(&(cur_id, cur_rev, leaf.clone()))
}

fn rewrite_overrides(
    overrides: &mut [Override],
    root_comp: Option<(&str, &str)>,
    rewritten: &RevisionMap,
    agent_targets: &AgentPackageTargets,
    comp_child_targets: &CompositionChildTargets,
    comp_child_packages: &CompositionChildPackages,
) -> bool {
    let mut changed = false;
    for patch in overrides.iter_mut() {
        if let Some(pkg) = patch.package.as_mut() {
            changed |= rewrite_package_ref(pkg, rewritten);
        }
        if override_targets_agent(
            patch,
            root_comp,
            agent_targets,
            comp_child_targets,
            comp_child_packages,
        ) {
            if let Some(val) = patch.configuration.remove("bot") {
                patch.configuration.entry("baka".to_owned()).or_insert(val);
                changed = true;
            }
            for field in &mut patch.configuration_fields {
                if field.path == ["bot"] {
                    field.path = vec!["baka".to_owned()];
                    changed = true;
                }
            }
        }
    }
    changed
}

fn rewrite_input(
    input: &mut Input,
    rewritten: &RevisionMap,
    agent_targets: &AgentPackageTargets,
    comp_child_targets: &CompositionChildTargets,
    comp_child_packages: &CompositionChildPackages,
) -> bool {
    let mut changed = false;
    if let Some(base) = input.base.as_mut() {
        changed |= rewrite_package_ref(&mut base.package, rewritten);
        let root_comp = Some((base.package.id.as_str(), base.package.revision.as_str()));
        changed |= rewrite_overrides(
            &mut base.overrides,
            root_comp,
            rewritten,
            agent_targets,
            comp_child_targets,
            comp_child_packages,
        );
    }
    for node in input.instances.values_mut() {
        if let PackageSelection::Pinned { package } = &mut node.package {
            changed |= rewrite_package_ref(package, rewritten);
        }
        if node_is_agent(node, agent_targets) {
            if let Some(val) = node.configuration.values.remove("bot") {
                node.configuration
                    .values
                    .entry("baka".to_owned())
                    .or_insert(val);
                changed = true;
            }
            if let Some(val) = node.configuration.parameters.remove("bot") {
                node.configuration
                    .parameters
                    .entry("baka".to_owned())
                    .or_insert(val);
                changed = true;
            }
        }
        let node_comp = match (&node.use_package, &node.package) {
            (PackageUse::Composition, PackageSelection::Pinned { package }) => {
                Some((package.id.as_str(), package.revision.as_str()))
            }
            _ => None,
        };
        changed |= rewrite_overrides(
            &mut node.overrides,
            node_comp,
            rewritten,
            agent_targets,
            comp_child_targets,
            comp_child_packages,
        );
    }
    changed
}

fn rewrite_application_sources(
    c: &Connection,
    rewritten: &RevisionMap,
    agent_targets: &AgentPackageTargets,
    comp_child_targets: &CompositionChildTargets,
    comp_child_packages: &CompositionChildPackages,
) -> Result<(), StoreError> {
    let mut select = c.prepare(
        "SELECT rowid, input_json FROM application_sources WHERE rowid > ?1 ORDER BY rowid LIMIT 1",
    )?;
    let mut update =
        c.prepare("UPDATE application_sources SET input_json = ?1 WHERE rowid = ?2")?;
    let mut after = 0i64;
    while let Some(row) = select.query([after])?.next()? {
        after = row.get(0)?;
        let raw: String = row.get(1)?;
        let mut input: Input = serde_json::from_str(&raw)?;
        if rewrite_input(
            &mut input,
            rewritten,
            agent_targets,
            comp_child_targets,
            comp_child_packages,
        ) {
            update.execute(params![serde_json::to_string(&input)?, after])?;
        }
    }
    Ok(())
}

fn delete_unreferenced_old_packages(
    c: &Connection,
    all_upgraded: &[UpgradedPackage],
) -> Result<(), StoreError> {
    if all_upgraded.is_empty() {
        return Ok(());
    }
    let mut delete_pkg = c.prepare(
        "DELETE FROM application_packages
         WHERE id = ?1 AND revision = ?2
           AND NOT EXISTS(
               SELECT 1 FROM application_source_packages s
               WHERE s.id = application_packages.id AND s.revision = application_packages.revision
           )",
    )?;
    for entry in all_upgraded {
        if entry.orig_rev != entry.new_rev {
            delete_pkg.execute(params![&entry.id, &entry.orig_rev])?;
        }
    }
    Ok(())
}

fn migrate_launch_configuration(c: &Connection) -> Result<(), StoreError> {
    let Some((deployment_str, config_raw, pending)) = c
        .query_row(
            "SELECT deployment, configuration, pending FROM application_launch WHERE singleton = 1",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<Vec<u8>>>(2)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(());
    };
    let mut config: Value = serde_json::from_str(&config_raw)?;
    let mut changed = false;
    if let Some(endpoints) = config.get_mut("endpoints").and_then(Value::as_object_mut) {
        for ep in endpoints.values_mut() {
            if let Some(methods) = ep
                .get_mut("grant")
                .and_then(Value::as_object_mut)
                .and_then(|g| g.get_mut("methods"))
                .and_then(Value::as_array_mut)
            {
                for m in methods.iter_mut() {
                    if let Some(old) = m.as_str()
                        && let Some(new_name) = rename_agent_method(old)
                    {
                        *m = Value::String(new_name.to_owned());
                        changed = true;
                    }
                }
            }
        }
    }
    if changed {
        upgrade_legacy_peer_grants_in_place(c, &deployment_str, &config_raw, pending.as_deref())?;
        c.execute(
            "UPDATE application_launch SET configuration = ?1 WHERE singleton = 1",
            params![serde_json::to_string(&config)?],
        )?;
    }
    Ok(())
}

fn upgrade_legacy_peer_grants_in_place(
    c: &Connection,
    deployment_str: &str,
    config_raw: &str,
    pending: Option<&[u8]>,
) -> Result<(), StoreError> {
    let Some(db_path) = c.path().filter(|path| !path.is_empty()) else {
        return Ok(());
    };
    let Some(root_dir) = Path::new(db_path).parent() else {
        return Ok(());
    };
    let cfg_path = root_dir.join(SETTINGS_DATABASE);
    match std::fs::symlink_metadata(&cfg_path) {
        Ok(meta) if meta.file_type().is_file() => {}
        Ok(_) => return Err(invalid("settings database path is not a regular file")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    let Some(current_revision) = c
        .query_row(
            "SELECT revision FROM application_deployments WHERE id = ?1",
            params![deployment_str],
            |row| row.get::<_, i64>(0),
        )
        .optional()?
    else {
        return Ok(());
    };
    let current_revision =
        u64::try_from(current_revision).map_err(|_| invalid("negative deployment revision"))?;
    let deployment = Uuid::parse_str(deployment_str)
        .map_err(|_| invalid("invalid application_launch deployment id"))?;
    let resolved = crate::root::resolve(root_dir)?;
    let Ok(legacy_config) = serde_json::from_str::<LaunchConfiguration>(config_raw) else {
        return Ok(());
    };

    let mut revisions = vec![current_revision];
    if let Some(pending_bytes) = pending
        && let Ok(pending_val) = serde_json::from_slice::<Value>(pending_bytes)
        && let Some(expected_rev) = pending_val.get("expected_revision").and_then(Value::as_u64)
        && !revisions.contains(&expected_rev)
    {
        revisions.push(expected_rev);
    }

    let device_grant = format!("host.peer.v1:{}:{deployment}", resolved.root_id());
    let mut legacy_grants = Vec::with_capacity(revisions.len());
    for revision in revisions {
        let source = DeploymentRef {
            state_domain: resolved.root_id().to_owned(),
            deployment,
            revision,
        };
        let publication = serde_json::to_vec(&(&source, &legacy_config))?;
        legacy_grants.push(format!(
            "application.owner:{}",
            hex::encode(Sha256::digest(publication))
        ));
    }

    let mut settings = Connection::open_with_flags(
        &cfg_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    settings.busy_timeout(Duration::from_secs(5))?;
    let tx = settings.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let has_table: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'host_peer_access')",
        [],
        |row| row.get(0),
    )?;
    if has_table {
        let mut update =
            tx.prepare_cached("UPDATE host_peer_access SET host_grant = ?1 WHERE host_grant = ?2")?;
        for legacy_grant in &legacy_grants {
            update.execute(params![&device_grant, legacy_grant])?;
        }
    }
    tx.commit().map_err(StoreError::CommitUnknown)?;
    Ok(())
}

fn decode_pending_files(
    file_map: &serde_json::Map<String, Value>,
) -> Result<Option<BTreeMap<String, Vec<u8>>>, StoreError> {
    let mut files = BTreeMap::new();
    for (path, b64) in file_map.iter() {
        let Some(encoded) = b64.as_str() else {
            return Ok(None);
        };
        let bytes = STANDARD
            .decode(encoded)
            .map_err(|error| invalid(format!("invalid v115 pending package base64: {error}")))?;
        files.insert(path.clone(), bytes);
    }
    Ok(Some(files))
}

fn migrate_pending_launch(
    c: &Connection,
    pending_bytes: &[u8],
    rewritten: &RevisionMap,
    agent_targets: &mut AgentPackageTargets,
    comp_child_targets: &mut CompositionChildTargets,
    comp_child_packages: &mut CompositionChildPackages,
) -> Result<(), StoreError> {
    let Ok(mut pending) = serde_json::from_slice::<Value>(pending_bytes) else {
        return Ok(());
    };
    let mut local_rewritten = rewritten.clone();
    let mut changed = false;

    if let Some(packages) = pending.get_mut("packages").and_then(Value::as_array_mut) {
        maka_plugin_core::with_validation_cache(|| -> Result<(), StoreError> {
            // Pass 1: native packages (non-baseline)
            for raw_pkg in packages.iter_mut() {
                let Some(file_map) = raw_pkg.as_object_mut() else {
                    continue;
                };
                let Some(orig_files) = decode_pending_files(file_map)? else {
                    continue;
                };
                let Some(manifest_bytes) = orig_files.get(maka_packages::MANIFEST_FILE) else {
                    continue;
                };
                let Ok(mut manifest) = serde_json::from_slice::<Value>(manifest_bytes) else {
                    continue;
                };
                let Some(pkg_id) = manifest
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                else {
                    continue;
                };
                if pkg_id == BASELINE_ID {
                    continue;
                }
                let orig_rev = maka_packages::content_digest(
                    orig_files.iter().map(|(p, b)| (p.as_str(), b.as_slice())),
                );
                let (found_agent, m_changed) = inspect_and_transform_native_manifest(&mut manifest);
                for entry in &found_agent {
                    agent_targets.insert((pkg_id.clone(), orig_rev.clone(), entry.clone()));
                }
                if !m_changed {
                    continue;
                }
                let updated_bytes = serde_json::to_vec(&manifest)?;
                let mut next_files = orig_files;
                next_files.insert(
                    maka_packages::MANIFEST_FILE.to_owned(),
                    updated_bytes.clone(),
                );
                let checked = Package::new(next_files).map_err(|error| {
                    invalid(format!(
                        "invalid v115 migrated pending native package {pkg_id}: {error}"
                    ))
                })?;
                let new_rev = checked.digest().to_owned();
                for entry in &found_agent {
                    agent_targets.insert((pkg_id.clone(), new_rev.clone(), entry.clone()));
                }
                record_rewrite(&mut local_rewritten, pkg_id, orig_rev, new_rev);
                file_map.insert(
                    maka_packages::MANIFEST_FILE.to_owned(),
                    Value::String(STANDARD.encode(updated_bytes)),
                );
                changed = true;
            }

            // Pass 2: fixed-point rewrite of all pending composition packages (baseline + custom)
            loop {
                let mut round_changed = false;
                for raw_pkg in packages.iter_mut() {
                    let Some(file_map) = raw_pkg.as_object_mut() else {
                        continue;
                    };
                    let Some(orig_files) = decode_pending_files(file_map)? else {
                        continue;
                    };
                    let Some(manifest_bytes) = orig_files.get(maka_packages::MANIFEST_FILE) else {
                        continue;
                    };
                    let Ok(mut manifest) = serde_json::from_slice::<Value>(manifest_bytes) else {
                        continue;
                    };
                    let Some(pkg_id) = manifest
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                    else {
                        continue;
                    };
                    let orig_rev = maka_packages::content_digest(
                        orig_files.iter().map(|(p, b)| (p.as_str(), b.as_slice())),
                    );
                    let (ct, cp, c_changed) = rewrite_composition_manifest(
                        &mut manifest,
                        &local_rewritten,
                        agent_targets,
                    );
                    for child in &ct {
                        comp_child_targets.insert((
                            pkg_id.clone(),
                            orig_rev.clone(),
                            child.clone(),
                        ));
                    }
                    for (child, child_pkg) in &cp {
                        comp_child_packages.insert(
                            (pkg_id.clone(), orig_rev.clone(), child.clone()),
                            child_pkg.clone(),
                        );
                    }
                    if !c_changed {
                        continue;
                    }
                    let updated_bytes = serde_json::to_vec(&manifest)?;
                    let mut next_files = orig_files;
                    next_files.insert(
                        maka_packages::MANIFEST_FILE.to_owned(),
                        updated_bytes.clone(),
                    );
                    let checked = Package::new(next_files).map_err(|error| {
                        invalid(format!(
                            "invalid v115 migrated pending composition {pkg_id}: {error}"
                        ))
                    })?;
                    let new_rev = checked.digest().to_owned();
                    for child in &ct {
                        comp_child_targets.insert((pkg_id.clone(), new_rev.clone(), child.clone()));
                    }
                    for (child, child_pkg) in &cp {
                        comp_child_packages.insert(
                            (pkg_id.clone(), new_rev.clone(), child.clone()),
                            child_pkg.clone(),
                        );
                    }
                    record_rewrite(&mut local_rewritten, pkg_id, orig_rev, new_rev);
                    file_map.insert(
                        maka_packages::MANIFEST_FILE.to_owned(),
                        Value::String(STANDARD.encode(updated_bytes)),
                    );
                    changed = true;
                    round_changed = true;
                }
                if !round_changed {
                    break;
                }
            }
            Ok(())
        })?;
    }

    if let Some(input_val) = pending.get_mut("input") {
        let mut input: Input = serde_json::from_value(input_val.clone())?;
        if rewrite_input(
            &mut input,
            &local_rewritten,
            agent_targets,
            comp_child_targets,
            comp_child_packages,
        ) {
            *input_val = serde_json::to_value(input)?;
            changed = true;
        }
    }

    if changed {
        c.execute(
            "UPDATE application_launch SET pending = ?1 WHERE singleton = 1",
            params![serde_json::to_vec(&pending)?],
        )?;
    }
    Ok(())
}

fn migrate_operations_and_intents(c: &Connection) -> Result<(), StoreError> {
    // RecoveryRef (contract digest, method, fingerprint) is immutable original-submission identity
    // evidence shared across Host, Desktop client journal, and Remote client journal. We therefore
    // preserve application_operation_contracts, application_operations.{request_json,contract_digest},
    // and application_intents.reference_json verbatim so in-flight recovery matches without conflict,
    // and only upgrade returned Baka payloads (outcome_content_id) and caller-local recovery_json.

    // 1. Identify affected contracts read-only so we only inspect operations under those contracts.
    let mut affected_contracts: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    {
        let mut stmt = c.prepare(
            "SELECT digest, contract_json, contract_encoding FROM application_operation_contracts",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let digest: String = row.get(0)?;
            let enc: i64 = row.get(2)?;
            let raw = crate::content::decode_inline_text_with_conn(c, row.get_ref(1)?, enc)?;
            if !raw.contains("Bot") && !raw.contains("bot") {
                continue;
            }
            if let Ok(mut val) = serde_json::from_str::<Value>(&raw)
                && transform_contract_value(&mut val)
            {
                affected_contracts.insert(digest);
            }
        }
    }

    // 2. Cursor over returned application_operations under affected contracts in batches of 1000.
    if !affected_contracts.is_empty() {
        c.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS v115_affected_contracts (digest TEXT PRIMARY KEY);
             DELETE FROM v115_affected_contracts;",
        )?;
        {
            let mut ins =
                c.prepare("INSERT OR IGNORE INTO v115_affected_contracts(digest) VALUES (?1)")?;
            for digest in &affected_contracts {
                ins.execute([digest])?;
            }
        }

        let mut select_ops = c.prepare(
            r#"SELECT rowid, outcome_content_id
             FROM application_operations
             WHERE rowid > ?1
               AND outcome_content_id IS NOT NULL
               AND instr(outcome_json, '"returned"') > 0
               AND contract_digest IN (SELECT digest FROM v115_affected_contracts)
             ORDER BY rowid LIMIT 1000"#,
        )?;
        let mut update_op_outcome = c.prepare(
            "UPDATE application_operations SET outcome_content_id = ?1 WHERE rowid = ?2",
        )?;
        let mut release_content =
            c.prepare("INSERT OR IGNORE INTO pending_content_releases(content_id) VALUES (?1)")?;

        let mut after = 0i64;
        loop {
            let batch: Vec<(i64, i64)> = select_ops
                .query_map([after], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<_, _>>()?;
            if batch.is_empty() {
                break;
            }
            for (rowid, cid) in batch {
                after = rowid;
                let bytes = read_content_bytes_by_id(c, cid)?;
                if !bytes_might_contain_bot(&bytes) {
                    continue;
                }
                let Ok(mut result) = serde_json::from_slice::<OperationResult>(&bytes) else {
                    continue;
                };
                let mut mutated = false;
                if let OperationResult::Success { value } = &mut result {
                    mutated |= transform_rpc_payload(value);
                }
                if mutated {
                    let encoded = serde_json::to_vec(&result)?;
                    let digest = format!("sha256:{}", hex::encode(Sha256::digest(&encoded)));
                    let new_cid = crate::content::put(c, &digest, &encoded)?;
                    if new_cid != cid {
                        update_op_outcome.execute(params![new_cid, rowid])?;
                        release_content.execute([cid])?;
                    }
                }
            }
        }
    }

    // 3. Cursor over non-null caller-local recovery_json in application_intents (reference_json
    //    stays immutable).
    let mut select_intents = c.prepare(
        "SELECT cursor, recovery_json, recovery_encoding
         FROM application_intents
         WHERE cursor > ?1
           AND NOT (recovery_encoding = 0 AND recovery_json = X'6e756c6c')
         ORDER BY cursor LIMIT 2000",
    )?;
    let mut update_intent = c.prepare(
        "UPDATE application_intents
         SET recovery_json = ?1, recovery_encoding = ?2
         WHERE cursor = ?3",
    )?;

    let mut after_cursor = 0i64;
    loop {
        let mut batch: Vec<(i64, String)> = Vec::new();
        let mut fetched = 0usize;
        {
            let mut rows = select_intents.query([after_cursor])?;
            while let Some(row) = rows.next()? {
                fetched += 1;
                let cursor: i64 = row.get(0)?;
                after_cursor = cursor;
                let rec_enc: i64 = row.get(2)?;
                let rec_raw =
                    crate::content::decode_inline_text_with_conn(c, row.get_ref(1)?, rec_enc)?;
                if rec_raw == "null" || (!rec_raw.contains("Bot") && !rec_raw.contains("bot")) {
                    continue;
                }
                batch.push((cursor, rec_raw));
            }
        }
        if fetched == 0 {
            break;
        }
        for (cursor, rec_raw) in batch {
            let Ok(mut recovery) = serde_json::from_str::<Value>(&rec_raw) else {
                continue;
            };
            if transform_rpc_payload(&mut recovery) {
                let new_rec_json = serde_json::to_string(&recovery)?;
                let rec_encoded = crate::content::encode(new_rec_json.as_bytes())?;
                update_intent.execute(params![
                    rec_encoded.payload.as_ref(),
                    rec_encoded.encoding,
                    cursor
                ])?;
            }
        }
    }

    Ok(())
}

fn bytes_might_contain_bot(bytes: &[u8]) -> bool {
    bytes
        .windows(3)
        .any(|w| w == b"bot" || w == b"Bot" || w == b"BOT")
}

fn read_content_bytes_by_id(c: &Connection, content_id: i64) -> Result<Vec<u8>, StoreError> {
    use std::io::Read;
    let mut reader = crate::content::open_by_id(c, content_id)?;
    let mut buf = Vec::with_capacity(usize::try_from(reader.len()).unwrap_or(0));
    reader.read_to_end(&mut buf)?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migration;
    use serde_json::json;

    fn store_pkg(db: &Connection, pkg: &Package) {
        let id = pkg.manifest().id.as_str();
        let rev = pkg.digest();
        db.execute(
            "INSERT INTO application_packages(id, revision) VALUES (?1, ?2)",
            params![id, rev],
        )
        .unwrap();
        for (path, bytes) in pkg.files() {
            let digest = format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
            let cid = crate::content::put(db, &digest, bytes).unwrap();
            db.execute(
                "INSERT INTO application_package_files(id, revision, path, content_id) VALUES (?1, ?2, ?3, ?4)",
                params![id, rev, path, cid],
            )
            .unwrap();
        }
    }

    fn pkg_to_pending_map(pkg: &Package) -> Value {
        let mut map = serde_json::Map::new();
        for (path, bytes) in pkg.files() {
            map.insert(path.clone(), Value::String(STANDARD.encode(bytes)));
        }
        Value::Object(map)
    }

    #[test]
    fn v115_migrates_maka_extension_json_baseline_composition_and_pending_launch() {
        let db = Connection::open_in_memory().unwrap();
        crate::content::register_sql_functions(&db).unwrap();
        let pre: Vec<_> = crate::ROOT_MIGRATIONS
            .iter()
            .filter(|m| m.version < 115)
            .copied()
            .collect();
        migration::run(&db, &pre).unwrap();

        let legacy_agent_contract = json!({
            "name": "maka.agent.Agent",
            "version": 1,
            "transport": "remote",
            "interface": {
                "kind": "service",
                "methods": {
                    "openBot": {
                        "mode": "mutation",
                        "input": { "type": "object" },
                        "output": { "type": "object", "properties": { "isBot": { "type": "boolean" } } },
                        "resources": {}
                    },
                    "botOutbox": {
                        "mode": "query",
                        "input": { "type": "object" },
                        "output": { "type": "object" },
                        "resources": {}
                    }
                }
            }
        });

        let agent_pkg = Package::new(BTreeMap::from([(
            maka_packages::MANIFEST_FILE.to_owned(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "maka.agent.agent",
                "displayName": "Agent",
                "application": {
                    "host": {
                        "implementation": { "kind": "native", "implementation": IMPL_AGENT },
                        "configuration": {
                            "type": "object",
                            "properties": {
                                "bot": { "type": "boolean" }
                            },
                            "additionalProperties": false
                        },
                        "imports": {},
                        "exports": {
                            "agent": { "contract": legacy_agent_contract, "availability": "required" }
                        }
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();
        let old_agent_rev = agent_pkg.digest().to_owned();

        let baseline_pkg = Package::new(BTreeMap::from([(
            maka_packages::MANIFEST_FILE.to_owned(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": BASELINE_ID,
                "displayName": "Maka installation baseline",
                "application": {
                    "composition": {
                        "parameters": {},
                        "imports": {},
                        "exports": {},
                        "children": {
                            "agent": {
                                "key": Uuid::new_v4(),
                                "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                                "usePackage": "host",
                                "configuration": {
                                    "values": { "bot": true },
                                    "parameters": {}
                                },
                                "parameters": { "values": {}, "parameters": {} },
                                "bindings": {},
                                "disabled": false,
                                "overrides": []
                            }
                        }
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();
        let old_baseline_rev = baseline_pkg.digest().to_owned();

        store_pkg(&db, &agent_pkg);
        store_pkg(&db, &baseline_pkg);

        let dep_id = Uuid::new_v4();
        let pending_prep = json!({
            "packages": [
                pkg_to_pending_map(&agent_pkg),
                pkg_to_pending_map(&baseline_pkg)
            ],
            "plan": {
                "deployment": { "package": BASELINE_ID, "revision": old_baseline_rev }
            }
        });
        db.execute(
            "INSERT INTO application_launch(singleton, deployment, configuration, pending) VALUES (1, ?1, '{}', ?2)",
            params![dep_id.to_string(), serde_json::to_vec(&pending_prep).unwrap()],
        )
        .unwrap();

        migrate_bot_to_baka(&db).unwrap();

        // 1. Native package manifest (maka.extension.json) upgraded and re-hashed
        let (new_agent_rev, new_agent_cid): (String, i64) = db
            .query_row(
                "SELECT revision, content_id FROM application_package_files WHERE id = 'maka.agent.agent' AND path = ?1",
                [maka_packages::MANIFEST_FILE],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_ne!(new_agent_rev, old_agent_rev);
        let new_agent_manifest: Value =
            serde_json::from_slice(&read_content_bytes_by_id(&db, new_agent_cid).unwrap()).unwrap();
        assert!(
            new_agent_manifest
                .pointer("/application/host/exports/agent/contract/interface/methods/openBaka")
                .is_some()
        );
        assert!(
            new_agent_manifest
                .pointer("/application/host/exports/agent/contract/interface/methods/openBot")
                .is_none()
        );
        assert!(
            new_agent_manifest
                .pointer("/application/host/configuration/properties/baka")
                .is_some()
        );

        // 2. Baseline composition (maka.product.installation) upgraded to pin new agent revision & baka config
        let (new_baseline_rev, new_baseline_cid): (String, i64) = db
            .query_row(
                "SELECT revision, content_id FROM application_package_files WHERE id = ?1 AND path = ?2",
                params![BASELINE_ID, maka_packages::MANIFEST_FILE],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_ne!(new_baseline_rev, old_baseline_rev);
        let new_baseline_manifest: Value =
            serde_json::from_slice(&read_content_bytes_by_id(&db, new_baseline_cid).unwrap())
                .unwrap();
        assert_eq!(
            new_baseline_manifest
                .pointer("/application/composition/children/agent/package/package/revision")
                .and_then(Value::as_str),
            Some(new_agent_rev.as_str())
        );
        assert_eq!(
            new_baseline_manifest
                .pointer("/application/composition/children/agent/configuration/values/baka"),
            Some(&Value::Bool(true))
        );

        // 3. Pending launch packages (Vec<BTreeMap<String, String>>) upgraded for BOTH native and baseline
        let pending_raw: Vec<u8> = db
            .query_row(
                "SELECT pending FROM application_launch WHERE singleton = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let prep: Value = serde_json::from_slice(&pending_raw).unwrap();
        let pending_agent_b64 = prep["packages"][0][maka_packages::MANIFEST_FILE]
            .as_str()
            .unwrap();
        let pending_agent: Value =
            serde_json::from_slice(&STANDARD.decode(pending_agent_b64).unwrap()).unwrap();
        assert!(
            pending_agent
                .pointer("/application/host/exports/agent/contract/interface/methods/openBaka")
                .is_some()
        );
        let pending_base_b64 = prep["packages"][1][maka_packages::MANIFEST_FILE]
            .as_str()
            .unwrap();
        let pending_base: Value =
            serde_json::from_slice(&STANDARD.decode(pending_base_b64).unwrap()).unwrap();
        assert_eq!(
            pending_base
                .pointer("/application/composition/children/agent/package/package/revision")
                .and_then(Value::as_str),
            Some(new_agent_rev.as_str())
        );

        // 4. Idempotent on second run (terminates without re-processing)
        migrate_bot_to_baka(&db).unwrap();
    }
}
