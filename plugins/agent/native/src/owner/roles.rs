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
use cap_std::fs::Dir;
use maka_agent_api::role::*;
use maka_agent_facts::executor::{
    Effort, Selection as ExecutorSelection, Settings as ExecutorSettings,
};
use maka_agent_facts::{configuration::ConnectionCatalogEntry, execution::ThinkingLevel};
use maka_capabilities::call::Scope;
use maka_event_log::{
    StoreError,
    connection::Query,
    writeback::{Notification, Prepared, Statement},
};
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use yaml_rust2::{Yaml, YamlLoader};

const MAX_ROLE_FILE_BYTES: u64 = 256 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ParsedRole {
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub backend: Option<RoleBackend>,
    pub permissions: RolePermissions,
    pub host_capability_ceiling: Option<HostCapabilities>,
    pub workspace: RoleWorkspace,
    pub skills: Vec<String>,
    pub instruction: String,
}

#[derive(Clone, Debug)]
struct DiscoveredRoleFile {
    slug: RoleSlug,
    location: RoleLocation,
    digest: String,
    parsed: Result<ParsedRole, String>,
}

pub(crate) struct ResolvedRoleCreation {
    pub applied: AppliedRole,
    pub backend: Option<BackendPreference>,
    pub permissions: RolePermissions,
    pub host_capability_ceiling: Option<HostCapabilities>,
}

fn content_digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn parse_thinking_level(raw: &str) -> Result<ThinkingLevel, String> {
    serde_json::from_value(serde_json::Value::String(raw.trim().to_ascii_lowercase()))
        .map_err(|_| format!("invalid thinking level '{raw}'"))
}

fn thinking_level_str(level: ThinkingLevel) -> &'static str {
    match level {
        ThinkingLevel::Off => "off",
        ThinkingLevel::Minimal => "minimal",
        ThinkingLevel::Low => "low",
        ThinkingLevel::Medium => "medium",
        ThinkingLevel::High => "high",
        ThinkingLevel::Xhigh => "xhigh",
        ThinkingLevel::Max => "max",
        ThinkingLevel::Ultra => "ultra",
    }
}

fn yaml_string(value: &Yaml, field: &str) -> Result<Option<String>, String> {
    match value {
        Yaml::Null | Yaml::BadValue => Ok(None),
        Yaml::String(text) => Ok(Some(text.clone())),
        Yaml::Integer(n) => Ok(Some(n.to_string())),
        _ => Err(format!("field '{field}' must be a string")),
    }
}

fn yaml_bool(value: &Yaml, field: &str) -> Result<Option<bool>, String> {
    match value {
        Yaml::Null | Yaml::BadValue => Ok(None),
        Yaml::Boolean(flag) => Ok(Some(*flag)),
        _ => Err(format!("field '{field}' must be a boolean")),
    }
}

fn normalize_host_root_id(raw: Option<String>) -> Result<Option<String>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 128 || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("invalid backend host_root_id".to_owned());
    }
    Ok(Some(trimmed.to_owned()))
}

fn is_builtin_external_shorthand(runtime: &str) -> bool {
    matches!(runtime, "claude" | "codex" | "antigravity")
}

fn parse_backend_yaml(value: &Yaml) -> Result<Option<RoleBackend>, String> {
    match value {
        Yaml::Null | Yaml::BadValue => Ok(None),
        Yaml::Hash(map) => {
            let get = |k: &str| map.get(&Yaml::String(k.to_owned()));
            let host_root_id = normalize_host_root_id(
                get("host_root_id")
                    .or_else(|| get("hostRootId"))
                    .map(|v| yaml_string(v, "backend.host_root_id"))
                    .transpose()?
                    .flatten(),
            )?;
            let executor = get("executor")
                .map(|v| yaml_string(v, "backend.executor"))
                .transpose()?
                .flatten()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let runtime = get("runtime")
                .map(|v| yaml_string(v, "backend.runtime"))
                .transpose()?
                .flatten()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let connection = get("connection")
                .or_else(|| get("connectionId"))
                .or_else(|| get("connection_id"))
                .map(|v| yaml_string(v, "backend.connection"))
                .transpose()?
                .flatten()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let model = get("model")
                .or_else(|| get("modelId"))
                .or_else(|| get("model_id"))
                .map(|v| yaml_string(v, "backend.model"))
                .transpose()?
                .flatten()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let thinking = get("thinking")
                .or_else(|| get("thinkingLevel"))
                .or_else(|| get("thinking_level"))
                .map(|v| yaml_string(v, "backend.thinking"))
                .transpose()?
                .flatten()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let service_tier = get("service_tier")
                .or_else(|| get("serviceTier"))
                .map(|v| yaml_string(v, "backend.service_tier"))
                .transpose()?
                .flatten()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());

            if let Some(exec_raw) = executor {
                if connection.is_some() {
                    return Err("backend cannot specify both 'executor' and 'connection'".into());
                }
                // Support shorthand `executor: codex` (maps to external runtime) as well as explicit `executor: external` + `runtime: codex`.
                let (executor_name, runtime_name) = if exec_raw == "external" {
                    (exec_raw, runtime)
                } else if is_builtin_external_shorthand(exec_raw.as_str()) && runtime.is_none() {
                    ("external".to_owned(), Some(exec_raw))
                } else {
                    (exec_raw, runtime)
                };
                let thinking_effort = thinking
                    .map(Effort::try_from)
                    .transpose()
                    .map_err(|_| "invalid backend executor thinking level".to_owned())?;
                let settings = ExecutorSettings {
                    runtime: runtime_name,
                    model,
                    thinking_level: thinking_effort,
                };
                settings
                    .validate()
                    .map_err(|_| "invalid backend executor settings".to_owned())?;
                return Ok(Some(RoleBackend::Executor {
                    selection: ExecutorSelection {
                        host_root_id,
                        executor: executor_name,
                        settings,
                    },
                }));
            }

            if let Some(connection) = connection {
                let Some(model_id) = model else {
                    return Err("backend.model is required when backend.connection is set".into());
                };
                let thinking_level = thinking.as_deref().map(parse_thinking_level).transpose()?;
                return Ok(Some(RoleBackend::Model {
                    host_root_id,
                    connection,
                    model_id,
                    service_tier,
                    thinking_level,
                }));
            }

            if map.is_empty() {
                return Ok(None);
            }
            Err("backend must specify either 'connection' + 'model' or 'executor'".into())
        }
        _ => Err("field 'backend' must be a YAML mapping".into()),
    }
}

pub(crate) fn parse_role_markdown(text: &str) -> Result<ParsedRole, String> {
    let source = text.strip_prefix('\u{feff}').unwrap_or(text);
    let normalized = if source.contains("\r\n") {
        std::borrow::Cow::Owned(source.replace("\r\n", "\n"))
    } else {
        std::borrow::Cow::Borrowed(source)
    };
    let mut lines = normalized.split_inclusive('\n');
    let is_delim = |line: &str| line.trim_end_matches([' ', '\t']) == "---";
    let first = lines.next().unwrap_or("");
    if !is_delim(first.strip_suffix('\n').unwrap_or(first)) {
        return Err("Role file must start with a YAML frontmatter block ('---').".into());
    }
    let start = first.len();
    let mut offset = start;
    let mut closing = None;
    for line in lines {
        if is_delim(line.strip_suffix('\n').unwrap_or(line)) {
            closing = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }
    let Some((end, body_start)) = closing else {
        return Err("Role frontmatter is missing its closing '---' delimiter.".into());
    };
    let frontmatter = &normalized[start..end];
    let body = normalized[body_start..].trim().to_owned();

    let docs = YamlLoader::load_from_str(frontmatter)
        .map_err(|e| format!("Invalid YAML frontmatter: {e}"))?;
    let Some(raw) = docs.into_iter().next() else {
        return Err("Role frontmatter must be a YAML mapping.".into());
    };
    let Some(map) = raw.as_hash() else {
        return Err("Role frontmatter must be a YAML mapping.".into());
    };
    let get = |k: &str| map.get(&Yaml::String(k.to_owned()));

    let name = get("name")
        .map(|v| yaml_string(v, "name"))
        .transpose()?
        .flatten()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Role frontmatter requires a non-empty 'name'.".to_owned())?;

    let description = get("description")
        .map(|v| yaml_string(v, "description"))
        .transpose()?
        .flatten()
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();

    let enabled = get("enabled")
        .map(|v| yaml_bool(v, "enabled"))
        .transpose()?
        .flatten()
        .unwrap_or(true);

    let backend = match get("backend") {
        Some(v) => parse_backend_yaml(v)?,
        None => None,
    };

    let permissions = match get("permissions")
        .map(|v| yaml_string(v, "permissions"))
        .transpose()?
        .flatten()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
    {
        None => RolePermissions::Inherit,
        Some(ref s) if s == "inherit" => RolePermissions::Inherit,
        Some(ref s) if s == "read_only" || s == "readonly" || s == "read-only" => {
            RolePermissions::ReadOnly
        }
        Some(ref s) if s == "workspace_write" || s == "workspace-write" => {
            RolePermissions::WorkspaceWrite
        }
        Some(other) => {
            return Err(format!(
                "Role permissions '{other}' is not allowed; use inherit, read_only, or workspace_write."
            ));
        }
    };

    let host_capability_ceiling = get("host_capability_ceiling")
        .map(|value| {
            let fields = value
                .as_hash()
                .ok_or("host_capability_ceiling must be a mapping")?;
            let mut limit = HostCapabilities::default();
            for (key, value) in fields {
                let field = match key.as_str() {
                    Some("desktop") => &mut limit.desktop,
                    Some("browser") => &mut limit.browser,
                    _ => return Err("Unknown host capability".to_owned()),
                };
                *field = value.as_bool().ok_or("Host capabilities must be boolean")?;
            }
            Ok(limit)
        })
        .transpose()?;

    let workspace = match get("workspace")
        .map(|v| yaml_string(v, "workspace"))
        .transpose()?
        .flatten()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
    {
        None => RoleWorkspace::Same,
        Some(ref s) if s == "same" => RoleWorkspace::Same,
        Some(ref s) if s == "worktree" => RoleWorkspace::Worktree,
        Some(other) => {
            return Err(format!(
                "Invalid workspace mode '{other}'; use same or worktree."
            ));
        }
    };

    let mut skills = Vec::new();
    let mut seen_skills = HashSet::new();
    if let Some(raw_skills) = get("skills") {
        match raw_skills {
            Yaml::Null | Yaml::BadValue => {}
            Yaml::Array(items) => {
                for item in items {
                    let s = yaml_string(item, "skills[]")?
                        .map(|v| v.trim().to_owned())
                        .filter(|v| !v.is_empty())
                        .ok_or_else(|| {
                            "Each entry in 'skills' must be a non-empty string.".to_owned()
                        })?;
                    if seen_skills.insert(s.clone()) {
                        skills.push(s);
                    }
                }
            }
            _ => return Err("Field 'skills' must be a YAML list of skill names.".into()),
        }
    }

    Ok(ParsedRole {
        name,
        description,
        enabled,
        backend,
        permissions,
        host_capability_ceiling,
        workspace,
        skills,
        instruction: body,
    })
}

fn yaml_scalar(value: &str) -> String {
    serde_json::to_string(value).expect("string serialization")
}

pub(crate) fn render_role_markdown(role: &ParsedRole) -> String {
    let mut out = String::from("---\n");
    out.push_str(&format!("name: {}\n", yaml_scalar(role.name.trim())));
    if !role.description.trim().is_empty() {
        out.push_str(&format!(
            "description: {}\n",
            yaml_scalar(role.description.trim())
        ));
    }
    if !role.enabled {
        out.push_str("enabled: false\n");
    }
    if let Some(backend) = &role.backend {
        out.push_str("backend:\n");
        match backend {
            RoleBackend::Model {
                host_root_id,
                connection,
                model_id,
                service_tier,
                thinking_level,
            } => {
                if let Some(root_id) = host_root_id.as_deref().filter(|s| !s.is_empty()) {
                    out.push_str(&format!("  host_root_id: {}\n", yaml_scalar(root_id)));
                }
                out.push_str(&format!("  connection: {}\n", yaml_scalar(connection)));
                out.push_str(&format!("  model: {}\n", yaml_scalar(model_id)));
                if let Some(thinking) = thinking_level {
                    out.push_str(&format!("  thinking: {}\n", thinking_level_str(*thinking)));
                }
                if let Some(tier) = service_tier.as_deref().filter(|s| !s.is_empty()) {
                    out.push_str(&format!("  service_tier: {}\n", yaml_scalar(tier)));
                }
            }
            RoleBackend::Executor { selection } => {
                if let Some(root_id) = selection.host_root_id.as_deref().filter(|s| !s.is_empty()) {
                    out.push_str(&format!("  host_root_id: {}\n", yaml_scalar(root_id)));
                }
                if selection.executor == "external"
                    && let Some(runtime) = &selection.settings.runtime
                    && is_builtin_external_shorthand(runtime)
                {
                    out.push_str(&format!("  executor: {}\n", yaml_scalar(runtime)));
                } else {
                    out.push_str(&format!(
                        "  executor: {}\n",
                        yaml_scalar(&selection.executor)
                    ));
                    if let Some(runtime) = &selection.settings.runtime {
                        out.push_str(&format!("  runtime: {}\n", yaml_scalar(runtime)));
                    }
                }
                if let Some(model) = &selection.settings.model {
                    out.push_str(&format!("  model: {}\n", yaml_scalar(model)));
                }
                if let Some(thinking) = &selection.settings.thinking_level {
                    out.push_str(&format!("  thinking: {}\n", yaml_scalar(thinking.as_str())));
                }
            }
        }
    }
    match role.permissions {
        RolePermissions::Inherit => {}
        RolePermissions::ReadOnly => out.push_str("permissions: read_only\n"),
        RolePermissions::WorkspaceWrite => out.push_str("permissions: workspace_write\n"),
    }
    if let Some(limit) = role.host_capability_ceiling {
        out.push_str(&format!(
            "host_capability_ceiling:\n  desktop: {}\n  browser: {}\n",
            limit.desktop, limit.browser
        ));
    }
    match role.workspace {
        RoleWorkspace::Same => {}
        RoleWorkspace::Worktree => out.push_str("workspace: worktree\n"),
    }
    if !role.skills.is_empty() {
        out.push_str("skills:\n");
        for skill in &role.skills {
            out.push_str(&format!("  - {}\n", yaml_scalar(skill)));
        }
    }
    out.push_str("---\n");
    let body = role.instruction.trim();
    if !body.is_empty() {
        out.push('\n');
        out.push_str(body);
        out.push('\n');
    }
    out
}

fn scan_location(root: &Dir, location: RoleLocation) -> Vec<DiscoveredRoleFile> {
    let Ok(dir) = root.open_dir(location.directory()) else {
        return Vec::new();
    };
    let Ok(entries) = dir.entries() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        let Some(stem) = name_str.strip_suffix(".md") else {
            continue;
        };
        let Ok(slug) = RoleSlug::parse(stem) else {
            continue;
        };
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.len() > MAX_ROLE_FILE_BYTES {
            found.push(DiscoveredRoleFile {
                slug,
                location,
                digest: String::new(),
                parsed: Err(format!(
                    "Role file exceeds {MAX_ROLE_FILE_BYTES} bytes limit."
                )),
            });
            continue;
        }
        let Ok(file) = dir.open(name_str) else {
            continue;
        };
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        if file
            .take(MAX_ROLE_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
        {
            continue;
        }
        let digest = content_digest(&bytes);
        let parsed = match std::str::from_utf8(&bytes) {
            Ok(text) => parse_role_markdown(text),
            Err(_) => Err("Role file is not valid UTF-8.".into()),
        };
        found.push(DiscoveredRoleFile {
            slug,
            location,
            digest,
            parsed,
        });
    }
    found.sort_by(|a, b| a.slug.cmp(&b.slug));
    found
}

fn fingerprint_location(root: &Dir, location: RoleLocation, hash: &mut Sha256) {
    hash.update(location.directory().as_bytes());
    let Ok(dir) = root.open_dir(location.directory()) else {
        hash.update(b":missing;");
        return;
    };
    let Ok(entries) = dir.entries() else {
        hash.update(b":err;");
        return;
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if !ft.is_file() {
            continue;
        }
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        if !name_str.ends_with(".md") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.into_std().duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| (d.as_secs(), d.subsec_nanos()))
            .unwrap_or((0, 0));
        items.push((name_str.to_owned(), meta.len(), mtime.0, mtime.1));
    }
    items.sort();
    for (name, len, secs, nanos) in items {
        hash.update(name.as_bytes());
        hash.update(len.to_le_bytes());
        hash.update(secs.to_le_bytes());
        hash.update(nanos.to_le_bytes());
    }
    hash.update(b";");
}

fn same_directory_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

fn discover_all_sync(
    home: Option<(&Dir, &std::path::Path)>,
    project: Option<(&Dir, &std::path::Path)>,
) -> Vec<DiscoveredRoleFile> {
    let project = match (home, project) {
        (Some((_, home_path)), Some((_, project_path)))
            if same_directory_path(home_path, project_path) =>
        {
            None
        }
        (_, project) => project,
    };
    let mut all = Vec::new();
    for location in RoleLocation::ALL {
        let root = match location.scope() {
            RoleScope::Project => project.map(|(dir, _)| dir),
            RoleScope::User => home.map(|(dir, _)| dir),
        };
        if let Some(root) = root {
            all.extend(scan_location(root, location));
        }
    }
    all
}

fn runtime_display_name(runtime: &str) -> String {
    match runtime {
        "claude" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "antigravity" => "Antigravity".into(),
        other => other.to_owned(),
    }
}

fn find_connection<'a>(
    catalog: &'a maka_agent_facts::configuration::ConnectionCatalogSnapshot,
    connection: &str,
) -> Option<&'a ConnectionCatalogEntry> {
    catalog
        .connections
        .iter()
        .find(|r| r.connection_id == connection || r.slug == connection)
}

pub async fn role_model_availability(
    row: &ConnectionCatalogEntry,
    model_id: &str,
    thinking: Option<ThinkingLevel>,
    snapshot: Arc<maka_providers::catalog::Snapshot>,
) -> RoleAvailability {
    if !row.enabled
        || !row.enabled_model_ids.iter().any(|id| id == model_id)
        || maka_providers::definition(&row.provider, snapshot.clone()).is_err()
    {
        return RoleAvailability::BackendUnavailable;
    }
    let overrides = row
        .model_overrides
        .as_ref()
        .and_then(|all| all.get(model_id))
        .cloned();
    match maka_providers::model_metadata(row, model_id, overrides, snapshot).await {
        Ok(metadata)
            if thinking.is_some_and(|level| !metadata.thinking_levels.contains(&level)) =>
        {
            RoleAvailability::ThinkingLevelUnavailable
        }
        Ok(_) => RoleAvailability::Available,
        Err(_) => RoleAvailability::BackendUnavailable,
    }
}

struct LegacyPresetRow {
    id: String,
    name: String,
    description: String,
    instruction: String,
    model_json: String,
    thinking_json: String,
    enabled: bool,
}

struct ReadLegacyPresets {
    scope: String,
}
impl Query for ReadLegacyPresets {
    type Output = Vec<LegacyPresetRow>;
    fn execute(self, connection: &Connection) -> Result<Self::Output, StoreError> {
        let mut stmt = connection.prepare(
            "SELECT id, name, description, instruction, model_json, thinking_json, enabled
             FROM agent_subagent_presets WHERE scope=?1 ORDER BY name, id",
        )?;
        let rows = stmt.query_map(params![self.scope], |r| {
            Ok(LegacyPresetRow {
                id: r.get(0)?,
                name: r.get(1)?,
                description: r.get(2)?,
                instruction: r.get(3)?,
                model_json: r.get(4)?,
                thinking_json: r.get(5)?,
                enabled: r.get(6)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }
}

struct DeleteMigratedLegacyPresets {
    scope: String,
    ids: Vec<String>,
}
impl Statement for DeleteMigratedLegacyPresets {
    type Value = ();
    type Output = ();
    fn execute(&self, connection: &Connection) -> Result<Prepared<()>, StoreError> {
        let mut changed = false;
        let mut stmt =
            connection.prepare("DELETE FROM agent_subagent_presets WHERE scope=?1 AND id=?2")?;
        for id in &self.ids {
            changed |= stmt.execute(params![self.scope, id])? > 0;
        }
        Ok(Prepared {
            value: (),
            changed,
            notification: Notification::NONE,
        })
    }
    fn committed(value: ()) {
        value
    }
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

fn write_file_atomic(
    root: &Dir,
    location: RoleLocation,
    slug: &RoleSlug,
    content: &str,
) -> Result<(), String> {
    root.create_dir_all(location.directory())
        .map_err(|e| format!("failed to create {}: {e}", location.directory()))?;
    let dir = root
        .open_dir(location.directory())
        .map_err(|e| format!("failed to open {}: {e}", location.directory()))?;
    let target = format!("{}.md", slug.as_str());
    let tmp = format!(".{}.{}.tmp", slug.as_str(), Uuid::new_v4().simple());
    dir.write(&tmp, content.as_bytes())
        .map_err(|e| format!("failed to write role file: {e}"))?;
    if let Err(e) = dir.rename(&tmp, &dir, &target) {
        let _ = dir.remove_file(&tmp);
        return Err(format!("failed to commit role file: {e}"));
    }
    Ok(())
}

impl Owner {
    pub(crate) fn role_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.roles_tx.subscribe()
    }

    pub(crate) fn notify_roles_changed(&self) {
        self.roles_tx.send_modify(|rev| *rev = rev.wrapping_add(1));
    }

    /// One-time idempotent export of legacy SQLite `agent_subagent_presets` rows
    /// into `~/.maka/agents/<slug>.md`, preserving user presets across upgrade.
    pub(crate) async fn ensure_legacy_presets_migrated(&self) -> Result<(), String> {
        self.legacy_presets_migrated
            .get_or_try_init(|| async {
                let Some(home) = self.instruction_home.clone() else {
                    return Ok(());
                };
                let rows = self
                    .store
                    .data_writer()
                    .map_err(|e| e.to_string())?
                    .query(ReadLegacyPresets {
                        scope: self.prefix.clone(),
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                if rows.is_empty() {
                    return Ok(());
                }
                let catalog = self
                    .configuration
                    .catalog()
                    .await
                    .map_err(|e| e.to_string())?;
                let mut migrated_ids = Vec::with_capacity(rows.len());
                let mut to_write: Vec<(String, String)> = Vec::with_capacity(rows.len());
                for row in rows {
                    let model: Option<ModelSelection> = serde_json::from_str(&row.model_json).ok();
                    let thinking_level: Option<ThinkingLevel> =
                        serde_json::from_str(&row.thinking_json).ok().flatten();
                    let backend = model.map(|m| {
                        let connection = if m.host_root_id.is_some() {
                            m.connection_id
                        } else {
                            catalog
                                .connections
                                .iter()
                                .find(|entry| entry.connection_id == m.connection_id)
                                .map(|entry| entry.slug.clone())
                                .unwrap_or(m.connection_id)
                        };
                        RoleBackend::Model {
                            host_root_id: m.host_root_id,
                            connection,
                            model_id: m.model_id,
                            service_tier: m.service_tier,
                            thinking_level,
                        }
                    });
                    let parsed = ParsedRole {
                        name: row.name.clone(),
                        description: row.description,
                        enabled: row.enabled,
                        backend,
                        permissions: RolePermissions::Inherit,
                        host_capability_ceiling: None,
                        workspace: RoleWorkspace::Same,
                        skills: Vec::new(),
                        instruction: row.instruction,
                    };
                    let content = render_role_markdown(&parsed);
                    // Never write an unreadable >256 KiB role file or delete its legacy DB row.
                    if content.len() as u64 > MAX_ROLE_FILE_BYTES {
                        continue;
                    }
                    migrated_ids.push(row.id);
                    to_write.push((row.name, content));
                }
                if to_write.is_empty() {
                    return Ok(());
                }
                let home_dir = home.clone();
                tokio::task::spawn_blocking(move || -> Result<(), String> {
                    let mut existing_by_slug: HashMap<RoleSlug, String> =
                        scan_location(&home_dir, RoleLocation::UserMaka)
                            .into_iter()
                            .map(|f| (f.slug, f.digest))
                            .collect();
                    let mut used_this_pass: HashSet<RoleSlug> = HashSet::new();
                    for (name, content) in to_write {
                        let content_digest = hex::encode(Sha256::digest(content.as_bytes()));
                        let base = RoleSlug::from_name(&name);
                        let mut candidate = base.clone();
                        let mut suffix = 2u32;
                        let mut already_exported = false;
                        loop {
                            if !used_this_pass.contains(&candidate) {
                                match existing_by_slug.get(&candidate) {
                                    None => break,
                                    Some(digest) if *digest == content_digest => {
                                        // Identical canonical export already on disk (crash-idempotent retry).
                                        already_exported = true;
                                        break;
                                    }
                                    Some(_) => {}
                                }
                            }
                            let next = format!("{}-{}", base.as_str(), suffix);
                            candidate = RoleSlug::parse(&next)
                                .unwrap_or_else(|_| RoleSlug(format!("role-{suffix}")));
                            suffix += 1;
                        }
                        used_this_pass.insert(candidate.clone());
                        if !already_exported {
                            write_file_atomic(
                                &home_dir,
                                RoleLocation::UserMaka,
                                &candidate,
                                &content,
                            )?;
                            existing_by_slug.insert(candidate, content_digest);
                        }
                    }
                    Ok(())
                })
                .await
                .map_err(|_| "role_migration_task_failed")??;

                self.store
                    .data_writer()
                    .map_err(|e| e.to_string())?
                    .write(DeleteMigratedLegacyPresets {
                        scope: self.prefix.clone(),
                        ids: migrated_ids,
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                self.notify_roles_changed();
                Ok(())
            })
            .await
            .copied()
    }

    pub(super) async fn model_availability(
        &self,
        model: &ModelSelection,
        thinking: Option<ThinkingLevel>,
    ) -> Result<RoleAvailability, String> {
        let snapshot = self
            .catalog
            .snapshot
            .read()
            .await
            .as_ref()
            .map_err(|_| "agent_configuration_unavailable")?
            .clone();
        let catalog = self
            .configuration
            .catalog()
            .await
            .map_err(|e| e.to_string())?;
        let Some(row) = find_connection(&catalog, &model.connection_id) else {
            return Ok(RoleAvailability::BackendUnavailable);
        };
        Ok(role_model_availability(row, &model.model_id, thinking, snapshot).await)
    }

    fn local_root_id(&self) -> Option<String> {
        self.store
            .owned_root()
            .ok()
            .map(|root| root.root_id().to_owned())
    }

    #[allow(clippy::too_many_arguments)]
    async fn resolve_remote_role_backend(
        &self,
        host_root_id: &str,
        pref: BackendPreference,
        fallback_label: String,
        fallback_source: String,
        thinking_label: Option<String>,
        service_tier: Option<String>,
        enabled: bool,
        wait_for_catalog: bool,
    ) -> (RoleAvailability, RoleBackendDisplay) {
        let peer = self
            .remote_inference
            .peers()
            .into_iter()
            .find(|p| p.root_id == host_root_id);
        let fallback_host = peer
            .as_ref()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| host_root_id.chars().take(8).collect());
        let Some(peer) = peer.filter(|p| p.online) else {
            let availability = if enabled {
                RoleAvailability::BackendUnavailable
            } else {
                RoleAvailability::Disabled
            };
            return (
                availability,
                RoleBackendDisplay {
                    label: fallback_label,
                    source_name: fallback_source,
                    host_name: Some(fallback_host),
                    thinking_level: thinking_label,
                    service_tier,
                    backend: None,
                },
            );
        };
        let matches_pref = |choice: &maka_agent_api::contract::ModelChoice| {
            super::models::same_model(&choice.selection, &pref)
                || choice
                    .aliases
                    .iter()
                    .any(|alias| super::models::same_model(alias, &pref))
        };
        let external = matches!(pref, BackendPreference::Executor { .. });
        let mut rx = self.remote_inference.catalog(self, &peer, false);
        if rx.is_none() {
            rx = self.remote_inference.catalog(self, &peer, true);
        } else if wait_for_catalog
            && external
            && let Some(existing) = &rx
            && existing.borrow().as_ref().is_some_and(|page| {
                page.discovery == crate::remote_inference::protocol::Discovery::Failed
                    && !page.choices.iter().any(matches_pref)
            })
        {
            rx = self.remote_inference.catalog(self, &peer, true);
        }
        let matched = match rx {
            Some(mut rx) if wait_for_catalog => {
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(4),
                    rx.wait_for(|snapshot| {
                        snapshot.as_ref().is_some_and(|page| {
                            !external
                                || page.discovery
                                    != crate::remote_inference::protocol::Discovery::Refreshing
                                || page.choices.iter().any(matches_pref)
                        })
                    }),
                )
                .await;
                rx.borrow()
                    .as_ref()
                    .and_then(|page| page.choices.iter().find(|c| matches_pref(c)).cloned())
            }
            Some(rx) => rx
                .borrow()
                .as_ref()
                .and_then(|page| page.choices.iter().find(|c| matches_pref(c)).cloned()),
            None => None,
        };
        let Some(choice) = matched else {
            let availability = if enabled {
                RoleAvailability::BackendUnavailable
            } else {
                RoleAvailability::Disabled
            };
            return (
                availability,
                RoleBackendDisplay {
                    label: fallback_label,
                    source_name: fallback_source,
                    host_name: Some(peer.name),
                    thinking_level: thinking_label,
                    service_tier,
                    backend: None,
                },
            );
        };
        let raw_avail = if let Some(level) = thinking_label.as_deref()
            && !choice.thinking_levels.iter().any(|l| l == level)
        {
            RoleAvailability::ThinkingLevelUnavailable
        } else {
            RoleAvailability::Available
        };
        let availability = if enabled {
            raw_avail.clone()
        } else {
            RoleAvailability::Disabled
        };
        let display = RoleBackendDisplay {
            label: choice.label,
            source_name: choice.source_name,
            host_name: choice.host_name.or(Some(peer.name)),
            thinking_level: thinking_label,
            service_tier,
            backend: matches!(raw_avail, RoleAvailability::Available).then_some(pref),
        };
        (availability, display)
    }

    async fn resolve_role_backend(
        &self,
        backend: &RoleBackend,
        enabled: bool,
        catalog: &maka_agent_facts::configuration::ConnectionCatalogSnapshot,
        snapshot: &Arc<maka_providers::catalog::Snapshot>,
        wait_for_remote: bool,
    ) -> (RoleAvailability, RoleBackendDisplay) {
        let local_root_id = self.local_root_id();
        match backend {
            RoleBackend::Model {
                host_root_id,
                connection,
                model_id,
                service_tier,
                thinking_level,
            } => {
                if let Some(root_id) = host_root_id
                    .as_deref()
                    .filter(|id| !id.is_empty() && local_root_id.as_deref() != Some(*id))
                {
                    let pref = BackendPreference::Model {
                        host_root_id: Some(root_id.to_owned()),
                        connection_id: connection.clone(),
                        model_id: model_id.clone(),
                        service_tier: service_tier.clone(),
                        thinking_level: *thinking_level,
                    };
                    return self
                        .resolve_remote_role_backend(
                            root_id,
                            pref,
                            model_id.clone(),
                            connection.clone(),
                            thinking_level.map(|t| thinking_level_str(t).to_owned()),
                            service_tier.clone(),
                            enabled,
                            wait_for_remote,
                        )
                        .await;
                }
                let Some(row) = find_connection(catalog, connection) else {
                    let display = RoleBackendDisplay {
                        label: model_id.clone(),
                        source_name: connection.clone(),
                        host_name: None,
                        thinking_level: thinking_level.map(|t| thinking_level_str(t).to_owned()),
                        service_tier: service_tier.clone(),
                        backend: None,
                    };
                    let availability = if enabled {
                        RoleAvailability::BackendUnavailable
                    } else {
                        RoleAvailability::Disabled
                    };
                    return (availability, display);
                };
                let overrides = row
                    .model_overrides
                    .as_ref()
                    .and_then(|all| all.get(model_id))
                    .cloned();
                let metadata =
                    maka_providers::model_metadata(row, model_id, overrides, snapshot.clone())
                        .await;
                let label = metadata
                    .as_ref()
                    .ok()
                    .and_then(|m| m.info.display_name.clone())
                    .unwrap_or_else(|| model_id.clone());
                let pref = BackendPreference::Model {
                    host_root_id: None,
                    connection_id: row.connection_id.clone(),
                    model_id: model_id.clone(),
                    service_tier: service_tier.clone(),
                    thinking_level: *thinking_level,
                };
                let raw_avail = if !row.enabled
                    || !row.enabled_model_ids.iter().any(|id| id == model_id)
                    || maka_providers::definition(&row.provider, snapshot.clone()).is_err()
                {
                    RoleAvailability::BackendUnavailable
                } else {
                    match metadata {
                        Ok(m)
                            if thinking_level
                                .is_some_and(|level| !m.thinking_levels.contains(&level)) =>
                        {
                            RoleAvailability::ThinkingLevelUnavailable
                        }
                        Ok(_) => RoleAvailability::Available,
                        Err(_) => RoleAvailability::BackendUnavailable,
                    }
                };
                let availability = if enabled {
                    raw_avail.clone()
                } else {
                    RoleAvailability::Disabled
                };
                let display = RoleBackendDisplay {
                    label,
                    source_name: row.name.clone(),
                    host_name: None,
                    thinking_level: thinking_level.map(|t| thinking_level_str(t).to_owned()),
                    service_tier: service_tier.clone(),
                    backend: matches!(raw_avail, RoleAvailability::Available).then_some(pref),
                };
                (availability, display)
            }
            RoleBackend::Executor { selection } => {
                let source_name = if selection.executor == "external" {
                    selection
                        .settings
                        .runtime
                        .as_deref()
                        .map(runtime_display_name)
                        .unwrap_or_else(|| "External CLI".into())
                } else {
                    selection.executor.clone()
                };
                let label = selection
                    .settings
                    .model
                    .clone()
                    .unwrap_or_else(|| source_name.clone());
                let thinking_label = selection
                    .settings
                    .thinking_level
                    .as_ref()
                    .map(|effort| effort.as_str().to_owned());
                if let Some(root_id) = selection
                    .host_root_id
                    .as_deref()
                    .filter(|id| !id.is_empty() && local_root_id.as_deref() != Some(*id))
                {
                    let pref = BackendPreference::Executor {
                        selection: selection.clone(),
                    };
                    return self
                        .resolve_remote_role_backend(
                            root_id,
                            pref,
                            label,
                            source_name,
                            thinking_label,
                            None,
                            enabled,
                            wait_for_remote,
                        )
                        .await;
                }
                let mut local_selection = selection.clone();
                local_selection.host_root_id = None;
                let ok = self.executors.select(local_selection.clone()).is_ok();
                let pref = BackendPreference::Executor {
                    selection: local_selection,
                };
                let availability = if !enabled {
                    RoleAvailability::Disabled
                } else if ok {
                    RoleAvailability::Available
                } else {
                    RoleAvailability::BackendUnavailable
                };
                let display = RoleBackendDisplay {
                    label,
                    source_name,
                    host_name: None,
                    thinking_level: thinking_label,
                    service_tier: None,
                    backend: ok.then_some(pref),
                };
                (availability, display)
            }
        }
    }

    async fn resolve_project_root(
        &self,
        session_id: Option<&str>,
        workspace_sel: Option<&WorkspaceSelection>,
        scope: &Scope,
        user_path: Option<&std::path::Path>,
    ) -> Result<Option<(Arc<Dir>, std::path::PathBuf)>, String> {
        let target_workspace = if let Some(sel) = workspace_sel {
            match sel {
                WorkspaceSelection::Directory { path }
                | WorkspaceSelection::IsolatedGit { path } => {
                    let excluded = self.private_exclusions()?;
                    match workspace::observed(path, self.home.as_deref(), &excluded)
                        .await
                        .ok()
                        .flatten()
                    {
                        Some(observed) => Some(Workspace {
                            path: observed.path,
                            project_id: None,
                            worktree: None,
                        }),
                        None => None,
                    }
                }
                WorkspaceSelection::Project { project_id, path } => self
                    .select_project(*project_id, path)
                    .await?
                    .map(|p| p.workspace),
                WorkspaceSelection::Session { session_id } => self
                    .scoped_session(scope, session_id)
                    .await
                    .ok()
                    .map(|s| s.configuration.workspace),
            }
        } else if let Some(sid) = session_id {
            self.scoped_session(scope, sid)
                .await
                .ok()
                .map(|s| s.configuration.workspace)
        } else if let Some(agent) = scope.identity.agent() {
            self.scoped_session(scope, &agent.session_id)
                .await
                .ok()
                .map(|s| s.configuration.workspace)
        } else {
            None
        };
        let Some(ws) = target_workspace else {
            return Ok(None);
        };
        self.open_distinct_project_root(&ws, user_path).await
    }

    async fn open_distinct_project_root(
        &self,
        ws: &Workspace,
        user_path: Option<&std::path::Path>,
    ) -> Result<Option<(Arc<Dir>, std::path::PathBuf)>, String> {
        let (resolved_path, dir, _obs) =
            match workspace::open_workspace_observation(ws, &self.managed_worktrees).await {
                Ok(pair) => pair,
                Err(_) => return Ok(None),
            };
        let policy_path = maka_sandbox::policy_path_from_resolved(&resolved_path)
            .map(|p| p.into_owned())
            .map_err(|e| e.to_string())?;
        if user_path.is_some_and(|home_path| same_directory_path(&policy_path, home_path)) {
            return Ok(None);
        }
        Ok(Some((Arc::new(dir), policy_path)))
    }

    async fn resolve_user_root(&self) -> Result<Option<(Arc<Dir>, std::path::PathBuf)>, String> {
        let Some(dir) = self.instruction_home.clone() else {
            return Ok(None);
        };
        let Some(raw_path) = self
            .settings
            .assistant
            .as_ref()
            .and_then(|a| a.home.as_deref())
            .map(std::path::PathBuf::from)
            .or_else(|| self.home.clone())
        else {
            return Ok(None);
        };
        let canonical = tokio::task::spawn_blocking(move || {
            let resolved = std::fs::canonicalize(&raw_path).unwrap_or(raw_path);
            maka_sandbox::policy_path_from_resolved(&resolved)
                .map(|p| p.into_owned())
                .unwrap_or(resolved)
        })
        .await
        .map_err(|_| "role_path_unavailable".to_owned())?;
        Ok(Some((dir, canonical)))
    }

    async fn build_role_details(
        &self,
        user_root: Option<(Arc<Dir>, std::path::PathBuf)>,
        project_root: Option<(Arc<Dir>, std::path::PathBuf)>,
    ) -> Result<Vec<RoleDetail>, String> {
        self.ensure_legacy_presets_migrated().await?;
        let discovered = tokio::task::spawn_blocking(move || {
            discover_all_sync(
                user_root
                    .as_ref()
                    .map(|(dir, path)| (dir.as_ref(), path.as_path())),
                project_root
                    .as_ref()
                    .map(|(dir, path)| (dir.as_ref(), path.as_path())),
            )
        })
        .await
        .map_err(|_| "role_discovery_failed")?;

        let snapshot = self
            .catalog
            .snapshot
            .read()
            .await
            .as_ref()
            .map_err(|_| "agent_configuration_unavailable")?
            .clone();
        let catalog = self
            .configuration
            .catalog()
            .await
            .map_err(|e| e.to_string())?;

        let mut seen_slugs = HashSet::new();
        let mut out = Vec::with_capacity(discovered.len());
        for file in discovered {
            let overridden = !seen_slugs.insert(file.slug.clone());
            let path = file.location.display_path(&file.slug);
            match file.parsed {
                Ok(parsed) => {
                    let (availability, backend_display) = match &parsed.backend {
                        None => (
                            if parsed.enabled {
                                RoleAvailability::Available
                            } else {
                                RoleAvailability::Disabled
                            },
                            None,
                        ),
                        Some(backend) => {
                            let (avail, disp) = self
                                .resolve_role_backend(
                                    backend,
                                    parsed.enabled,
                                    &catalog,
                                    &snapshot,
                                    false,
                                )
                                .await;
                            (avail, Some(disp))
                        }
                    };
                    out.push(RoleDetail {
                        summary: RoleSummary {
                            slug: file.slug,
                            location: file.location,
                            scope: file.location.scope(),
                            path,
                            name: parsed.name,
                            description: parsed.description,
                            enabled: parsed.enabled,
                            backend: parsed.backend,
                            backend_display,
                            permissions: parsed.permissions,
                            host_capability_ceiling: parsed.host_capability_ceiling,
                            workspace: parsed.workspace,
                            skills: parsed.skills,
                            availability,
                            overridden,
                        },
                        instruction: parsed.instruction,
                        digest: file.digest,
                    });
                }
                Err(message) => {
                    out.push(RoleDetail {
                        summary: RoleSummary {
                            slug: file.slug.clone(),
                            location: file.location,
                            scope: file.location.scope(),
                            path,
                            name: file.slug.0,
                            description: String::new(),
                            enabled: false,
                            backend: None,
                            backend_display: None,
                            permissions: RolePermissions::Inherit,
                            host_capability_ceiling: None,
                            workspace: RoleWorkspace::Same,
                            skills: Vec::new(),
                            availability: RoleAvailability::InvalidFile { message },
                            overridden,
                        },
                        instruction: String::new(),
                        digest: file.digest,
                    });
                }
            }
        }
        out.sort_by(|a, b| {
            let scope_ord = |s: RoleScope| match s {
                RoleScope::Project => 0u8,
                RoleScope::User => 1u8,
            };
            scope_ord(a.summary.scope)
                .cmp(&scope_ord(b.summary.scope))
                .then_with(|| {
                    a.summary
                        .name
                        .to_lowercase()
                        .cmp(&b.summary.name.to_lowercase())
                })
                .then_with(|| a.summary.slug.cmp(&b.summary.slug))
                .then_with(|| a.summary.location.cmp(&b.summary.location))
        });
        Ok(out)
    }

    fn sandbox_allows_role_paths(
        scope: &Scope,
        role_scope: RoleScope,
        paths: &[std::path::PathBuf],
    ) -> bool {
        if scope.identity.agent().is_none() {
            return true;
        }
        match scope.sandbox_floor() {
            maka_sandbox::Sandbox::Disabled => true,
            maka_sandbox::Sandbox::External { .. } => false,
            maka_sandbox::Sandbox::Managed { filesystem, .. } => {
                // Personal ~/.maka/agents and ~/.agents/agents are protected user config,
                // never writable by a sandboxed Agent (even when home lives under a temp dir).
                if role_scope == RoleScope::User {
                    return false;
                }
                let Ok(compiled) = filesystem.compile() else {
                    return false;
                };
                paths
                    .iter()
                    .all(|path| compiled.access(path) == maka_sandbox::filesystem::Access::Write)
            }
        }
    }

    fn sandbox_allows_role_dir(
        scope: &Scope,
        role_scope: RoleScope,
        dir: &std::path::Path,
    ) -> bool {
        if scope.identity.agent().is_none() {
            return true;
        }
        match scope.sandbox_floor() {
            maka_sandbox::Sandbox::Disabled => true,
            maka_sandbox::Sandbox::External { .. } => false,
            maka_sandbox::Sandbox::Managed { filesystem, .. } => {
                if role_scope == RoleScope::User {
                    return false;
                }
                let Ok(compiled) = filesystem.compile() else {
                    return false;
                };
                compiled.permits_subtree(dir, maka_sandbox::filesystem::Access::Write)
            }
        }
    }

    pub(crate) async fn roles_fingerprint(
        &self,
        input: &RolesRead,
        scope: &Scope,
    ) -> Result<String, String> {
        let user_root = self.resolve_user_root().await?;
        let project_dir = self
            .resolve_project_root(
                input.session_id.as_deref(),
                input.workspace.as_ref(),
                scope,
                user_root.as_ref().map(|(_, path)| path.as_path()),
            )
            .await?
            .map(|(dir, _)| dir);
        let home_dir = user_root.map(|(dir, _)| dir);
        let roles_rev = *self.roles_tx.borrow();
        let config_rev = self.configuration.change_revision();
        let remote_fp = self.remote_inference.fingerprint();
        tokio::task::spawn_blocking(move || {
            let mut hasher = Sha256::new();
            hasher.update(roles_rev.to_le_bytes());
            hasher.update(config_rev.to_le_bytes());
            hasher.update(remote_fp);
            for location in RoleLocation::ALL {
                let root = match location.scope() {
                    RoleScope::Project => project_dir.as_deref(),
                    RoleScope::User => home_dir.as_deref(),
                };
                if let Some(root) = root {
                    fingerprint_location(root, location, &mut hasher);
                }
            }
            hex::encode(hasher.finalize())
        })
        .await
        .map_err(|_| "role_fingerprint_failed".to_owned())
    }

    pub(crate) async fn roles(&self, input: RolesRead, scope: &Scope) -> Result<RolesView, String> {
        let user_root = self.resolve_user_root().await?;
        let project_root = self
            .resolve_project_root(
                input.session_id.as_deref(),
                input.workspace.as_ref(),
                scope,
                user_root.as_ref().map(|(_, path)| path.as_path()),
            )
            .await?;
        let mut writable_locations = Vec::new();
        if let Some((_, project_path)) = &project_root
            && Self::sandbox_allows_role_dir(
                scope,
                RoleScope::Project,
                &project_path.join(RoleLocation::ProjectMaka.directory()),
            )
        {
            writable_locations.push(RoleLocation::ProjectMaka);
        }
        if let Some((_, user_path)) = &user_root
            && Self::sandbox_allows_role_dir(
                scope,
                RoleScope::User,
                &user_path.join(RoleLocation::UserMaka.directory()),
            )
        {
            writable_locations.push(RoleLocation::UserMaka);
        }
        let details = self.build_role_details(user_root, project_root).await?;
        let revision = *self.roles_tx.borrow();
        Ok(RolesView {
            revision,
            roles: details.into_iter().map(|d| d.summary).collect(),
            writable_locations,
        })
    }

    pub(crate) async fn role(
        &self,
        input: RoleRead,
        scope: &Scope,
    ) -> Result<Option<RoleDetail>, String> {
        let user_root = self.resolve_user_root().await?;
        let project_root = self
            .resolve_project_root(
                input.session_id.as_deref(),
                input.workspace.as_ref(),
                scope,
                user_root.as_ref().map(|(_, path)| path.as_path()),
            )
            .await?;
        let details = self.build_role_details(user_root, project_root).await?;
        let found = if let Some(location) = input.location {
            details
                .into_iter()
                .find(|d| d.summary.slug == input.slug && d.summary.location == location)
        } else {
            details
                .into_iter()
                .find(|d| d.summary.slug == input.slug && !d.summary.overridden)
        };
        Ok(found)
    }

    /// Active, non-overridden available roles for lightweight system prompt injection.
    pub(crate) async fn available_roles_for_prompt(
        &self,
        workspace: Option<&Workspace>,
    ) -> Result<Vec<RoleSummary>, String> {
        let user_root = self.resolve_user_root().await?;
        let project_root = match workspace {
            Some(ws) => {
                self.open_distinct_project_root(
                    ws,
                    user_root.as_ref().map(|(_, path)| path.as_path()),
                )
                .await?
            }
            None => None,
        };
        let details = self.build_role_details(user_root, project_root).await?;
        Ok(details
            .into_iter()
            .filter(|d| {
                !d.summary.overridden
                    && matches!(d.summary.availability, RoleAvailability::Available)
            })
            .map(|d| d.summary)
            .collect())
    }

    /// Resolve a role during session creation.
    /// Explicit caller backend overrides are permitted (no artificial conflict wall).
    pub(crate) async fn resolve_role_for_creation(
        &self,
        slug: &RoleSlug,
        location: Option<RoleLocation>,
        workspace: Option<&Workspace>,
        has_explicit_backend: bool,
    ) -> Result<Result<ResolvedRoleCreation, Rejection>, String> {
        let user_root = self.resolve_user_root().await?;
        let project_root = match workspace {
            Some(ws) => {
                self.open_distinct_project_root(
                    ws,
                    user_root.as_ref().map(|(_, path)| path.as_path()),
                )
                .await?
            }
            None => None,
        };
        let details = self.build_role_details(user_root, project_root).await?;
        let found = if let Some(loc) = location {
            details
                .into_iter()
                .find(|d| &d.summary.slug == slug && d.summary.location == loc)
        } else {
            details
                .into_iter()
                .find(|d| &d.summary.slug == slug && !d.summary.overridden)
        };
        let Some(mut detail) = found else {
            return Ok(Err(Rejection::RoleNotFound));
        };
        if !has_explicit_backend
            && detail.summary.enabled
            && matches!(
                detail.summary.availability,
                RoleAvailability::BackendUnavailable
            )
            && let Some(backend) = detail.summary.backend.as_ref()
            && matches!(
                backend,
                RoleBackend::Model {
                    host_root_id: Some(_),
                    ..
                } | RoleBackend::Executor {
                    selection: ExecutorSelection {
                        host_root_id: Some(_),
                        ..
                    },
                }
            )
        {
            let snapshot = self
                .catalog
                .snapshot
                .read()
                .await
                .as_ref()
                .map_err(|_| "agent_configuration_unavailable")?
                .clone();
            let catalog = self
                .configuration
                .catalog()
                .await
                .map_err(|e| e.to_string())?;
            let (avail, disp) = self
                .resolve_role_backend(backend, true, &catalog, &snapshot, true)
                .await;
            detail.summary.availability = avail;
            detail.summary.backend_display = Some(disp);
        }
        let summary = detail.summary;
        match &summary.availability {
            RoleAvailability::InvalidFile { .. } => return Ok(Err(Rejection::RoleInvalid)),
            RoleAvailability::Disabled => return Ok(Err(Rejection::RoleDisabled)),
            RoleAvailability::BackendUnavailable if !has_explicit_backend => {
                return Ok(Err(Rejection::RoleBackendUnavailable));
            }
            RoleAvailability::ThinkingLevelUnavailable if !has_explicit_backend => {
                return Ok(Err(Rejection::RoleThinkingLevelUnavailable));
            }
            _ => {}
        }
        let resolved_backend = if has_explicit_backend {
            None
        } else {
            summary
                .backend_display
                .as_ref()
                .and_then(|d| d.backend.clone())
        };
        let applied = AppliedRole {
            slug: summary.slug,
            name: summary.name,
            location: Some(summary.location),
            description: summary.description,
            instruction: detail.instruction,
            backend: resolved_backend.clone(),
            backend_label: summary.backend_display.as_ref().map(|d| d.label.clone()),
            backend_source_name: summary
                .backend_display
                .as_ref()
                .map(|d| d.source_name.clone()),
            permissions: summary.permissions,
            workspace: summary.workspace,
            skills: summary.skills,
        };
        Ok(Ok(ResolvedRoleCreation {
            applied,
            backend: resolved_backend,
            permissions: summary.permissions,
            host_capability_ceiling: if summary.permissions == RolePermissions::ReadOnly {
                Some(HostCapabilities::default())
            } else {
                summary.host_capability_ceiling
            },
        }))
    }

    pub(crate) async fn save_role(
        &self,
        input: RoleSave,
        scope: &Scope,
    ) -> Result<RoleResult, String> {
        self.ensure_legacy_presets_migrated().await?;
        let Ok(slug) = RoleSlug::parse(input.slug.as_str()) else {
            return Ok(RoleResult::InvalidInput {
                field: "slug".into(),
            });
        };
        let name = input.name.trim().to_owned();
        if name.is_empty() {
            return Ok(RoleResult::InvalidInput {
                field: "name".into(),
            });
        }
        let validated_backend = match input.backend {
            Some(RoleBackend::Model {
                host_root_id,
                connection,
                model_id,
                service_tier,
                thinking_level,
            }) => {
                let Ok(host_root_id) = normalize_host_root_id(host_root_id) else {
                    return Ok(RoleResult::InvalidInput {
                        field: "backend".into(),
                    });
                };
                Some(RoleBackend::Model {
                    host_root_id,
                    connection,
                    model_id,
                    service_tier,
                    thinking_level,
                })
            }
            Some(RoleBackend::Executor { mut selection }) => {
                let Ok(host_root_id) = normalize_host_root_id(selection.host_root_id) else {
                    return Ok(RoleResult::InvalidInput {
                        field: "backend".into(),
                    });
                };
                selection.host_root_id = host_root_id;
                Some(RoleBackend::Executor { selection })
            }
            None => None,
        };
        let rename_from = match input.rename_from {
            Some(old) => match RoleSlug::parse(old.as_str()) {
                Ok(valid) => Some(valid),
                Err(_) => {
                    return Ok(RoleResult::InvalidInput {
                        field: "renameFrom".into(),
                    });
                }
            },
            None => None,
        };
        let root = match input.location.scope() {
            RoleScope::Project => {
                let user_root = self.resolve_user_root().await?;
                self.resolve_project_root(
                    input.session_id.as_deref(),
                    input.workspace.as_ref(),
                    scope,
                    user_root.as_ref().map(|(_, path)| path.as_path()),
                )
                .await?
            }
            RoleScope::User => self.resolve_user_root().await?,
        };
        let Some((root_dir, root_path)) = root else {
            return Ok(RoleResult::LocationUnavailable);
        };
        let mut required_paths = vec![
            root_path
                .join(input.location.directory())
                .join(format!("{}.md", slug.as_str())),
        ];
        if let Some(old) = &rename_from
            && old != &slug
        {
            required_paths.push(
                root_path
                    .join(input.location.directory())
                    .join(format!("{}.md", old.as_str())),
            );
        }
        if !Self::sandbox_allows_role_paths(scope, input.location.scope(), &required_paths) {
            return Ok(RoleResult::PermissionDenied);
        }

        let lookup_slug = rename_from.clone().unwrap_or_else(|| slug.clone());
        let location = input.location;

        // Normalize connection IDs to portable slugs for local native models only;
        // preserve host_root_id and connection ID verbatim when host_root_id is set
        // (including self-targeting project roles edited on the sharing host).
        let catalog = self
            .configuration
            .catalog()
            .await
            .map_err(|e| e.to_string())?;
        let normalized_backend = validated_backend.map(|b| match b {
            RoleBackend::Model {
                host_root_id,
                connection,
                model_id,
                service_tier,
                thinking_level,
            } => {
                let portable_conn = if host_root_id.is_some() {
                    connection
                } else {
                    find_connection(&catalog, &connection)
                        .map(|row| row.slug.clone())
                        .unwrap_or(connection)
                };
                RoleBackend::Model {
                    host_root_id,
                    connection: portable_conn,
                    model_id,
                    service_tier,
                    thinking_level,
                }
            }
            other => other,
        });

        // Validate changed backend availability outside role_write_lock so remote catalog
        // waits never stall concurrent local role writes.
        let pre_dir = root_dir.clone();
        let pre_old_slug = lookup_slug.clone();
        let pre_existing_old = tokio::task::spawn_blocking(move || {
            scan_location(&pre_dir, location)
                .into_iter()
                .find(|f| f.slug == pre_old_slug)
        })
        .await
        .map_err(|_| "role_read_failed")?;
        let pre_previous_backend = pre_existing_old
            .as_ref()
            .and_then(|f| f.parsed.as_ref().ok())
            .and_then(|p| p.backend.as_ref());
        let pre_backend_changed =
            pre_existing_old.is_none() || pre_previous_backend != normalized_backend.as_ref();
        if pre_backend_changed && let Some(backend) = &normalized_backend {
            let snapshot = self
                .catalog
                .snapshot
                .read()
                .await
                .as_ref()
                .map_err(|_| "agent_configuration_unavailable")?
                .clone();
            let (avail, _) = self
                .resolve_role_backend(backend, true, &catalog, &snapshot, true)
                .await;
            match avail {
                RoleAvailability::Available => {}
                RoleAvailability::ThinkingLevelUnavailable => {
                    return Ok(RoleResult::ThinkingLevelUnavailable);
                }
                _ => return Ok(RoleResult::BackendUnavailable),
            }
        }

        let _write_guard = self.role_write_lock.lock().await;

        // Re-read file state under lock to check digest and slug collisions atomically.
        let check_dir = root_dir.clone();
        let target_slug = slug.clone();
        let old_slug = lookup_slug.clone();
        let (existing_old, target_exists) = tokio::task::spawn_blocking(move || {
            let files = scan_location(&check_dir, location);
            let old = files.iter().find(|f| f.slug == old_slug).cloned();
            let target_present = files.iter().any(|f| f.slug == target_slug);
            (old, target_present)
        })
        .await
        .map_err(|_| "role_read_failed")?;

        if let Some(expected) = &input.expected_digest {
            let Some(old) = &existing_old else {
                return Ok(RoleResult::NotFound);
            };
            if &old.digest != expected {
                return Ok(RoleResult::Conflict {
                    actual_digest: old.digest.clone(),
                });
            }
        } else if rename_from.is_none() && target_exists {
            return Ok(RoleResult::SlugConflict);
        }

        if rename_from.as_ref().is_some_and(|old| old != &slug) && target_exists {
            return Ok(RoleResult::SlugConflict);
        }

        // If a concurrent unguarded write changed the prior backend while we were unlocked,
        // re-check locally/cached without holding the lock across a fresh network wait.
        let previous = existing_old.as_ref().and_then(|f| f.parsed.as_ref().ok());
        let previous_backend = previous.and_then(|p| p.backend.as_ref());
        if !pre_backend_changed
            && (existing_old.is_none() || previous_backend != normalized_backend.as_ref())
            && let Some(backend) = &normalized_backend
        {
            let snapshot = self
                .catalog
                .snapshot
                .read()
                .await
                .as_ref()
                .map_err(|_| "agent_configuration_unavailable")?
                .clone();
            let (avail, _) = self
                .resolve_role_backend(backend, true, &catalog, &snapshot, false)
                .await;
            match avail {
                RoleAvailability::Available => {}
                RoleAvailability::ThinkingLevelUnavailable => {
                    return Ok(RoleResult::ThinkingLevelUnavailable);
                }
                _ => return Ok(RoleResult::BackendUnavailable),
            }
        }

        let mut skills = Vec::new();
        let mut seen = HashSet::new();
        for s in input.skills {
            let trimmed = s.trim().to_owned();
            if !trimmed.is_empty() && seen.insert(trimmed.clone()) {
                skills.push(trimmed);
            }
        }
        let parsed = ParsedRole {
            name,
            description: input.description.trim().to_owned(),
            enabled: input.enabled,
            backend: normalized_backend,
            permissions: input.permissions,
            host_capability_ceiling: input
                .host_capability_ceiling
                .or_else(|| previous.and_then(|role| role.host_capability_ceiling)),
            workspace: input.workspace_mode,
            skills,
            instruction: input.instruction.trim().to_owned(),
        };
        let content = render_role_markdown(&parsed);
        if content.len() as u64 > MAX_ROLE_FILE_BYTES {
            return Ok(RoleResult::InvalidInput {
                field: "instruction".into(),
            });
        }
        let write_dir = root_dir.clone();
        let write_slug = slug.clone();
        let remove_old = rename_from.filter(|old| old != &slug);
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            write_file_atomic(&write_dir, location, &write_slug, &content)?;
            if let Some(old) = remove_old {
                let dir = write_dir.open_dir(location.directory()).map_err(|e| {
                    format!("failed to open {} after rename: {e}", location.directory())
                })?;
                match dir.remove_file(format!("{}.md", old.as_str())) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("failed to remove previous role file: {e}")),
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| "role_write_failed")??;

        self.notify_roles_changed();
        let saved = self
            .role(
                RoleRead {
                    slug,
                    location: Some(location),
                    session_id: input.session_id,
                    workspace: input.workspace,
                },
                scope,
            )
            .await?
            .ok_or_else(|| "saved_role_missing".to_owned())?;
        if matches!(
            saved.summary.availability,
            RoleAvailability::InvalidFile { .. }
        ) {
            return Err("saved_role_invalid".to_owned());
        }
        Ok(RoleResult::Saved {
            role: Box::new(saved),
        })
    }

    pub(crate) async fn delete_role(
        &self,
        input: RoleDelete,
        scope: &Scope,
    ) -> Result<RoleResult, String> {
        self.ensure_legacy_presets_migrated().await?;
        let Ok(slug) = RoleSlug::parse(input.slug.as_str()) else {
            return Ok(RoleResult::InvalidInput {
                field: "slug".into(),
            });
        };
        let root = match input.location.scope() {
            RoleScope::Project => {
                let user_root = self.resolve_user_root().await?;
                self.resolve_project_root(
                    input.session_id.as_deref(),
                    input.workspace.as_ref(),
                    scope,
                    user_root.as_ref().map(|(_, path)| path.as_path()),
                )
                .await?
            }
            RoleScope::User => self.resolve_user_root().await?,
        };
        let Some((root_dir, root_path)) = root else {
            return Ok(RoleResult::LocationUnavailable);
        };
        let target_path = root_path
            .join(input.location.directory())
            .join(format!("{}.md", slug.as_str()));
        if !Self::sandbox_allows_role_paths(scope, input.location.scope(), &[target_path]) {
            return Ok(RoleResult::PermissionDenied);
        }
        let _write_guard = self.role_write_lock.lock().await;
        let location = input.location;
        let expected = input.expected_digest.clone();
        let target = slug.clone();
        let outcome = tokio::task::spawn_blocking(move || -> Result<Option<RoleResult>, String> {
            let files = scan_location(&root_dir, location);
            let Some(existing) = files.into_iter().find(|f| f.slug == target) else {
                return Ok(Some(RoleResult::NotFound));
            };
            if let Some(expected_digest) = expected
                && existing.digest != expected_digest
            {
                return Ok(Some(RoleResult::Conflict {
                    actual_digest: existing.digest,
                }));
            }
            let dir = root_dir
                .open_dir(location.directory())
                .map_err(|e| format!("failed to open {}: {e}", location.directory()))?;
            dir.remove_file(format!("{}.md", target.as_str()))
                .map_err(|e| format!("failed to delete role file: {e}"))?;
            Ok(None)
        })
        .await
        .map_err(|_| "role_delete_failed")??;

        if let Some(early) = outcome {
            return Ok(early);
        }
        self.notify_roles_changed();
        Ok(RoleResult::Deleted { slug, location })
    }

    pub(crate) async fn agent_role_tool(
        &self,
        input: AgentRoleToolInput,
        scope: &Scope,
    ) -> Result<AgentRoleToolOutput, String> {
        let caller_session = scope.identity.agent().map(|e| e.session_id.clone());
        match input.action {
            AgentRoleToolAction::List => {
                let view = self
                    .roles(
                        RolesRead {
                            session_id: caller_session,
                            workspace: None,
                        },
                        scope,
                    )
                    .await?;
                Ok(AgentRoleToolOutput::Listed {
                    roles: view.roles,
                    writable_locations: view.writable_locations,
                })
            }
            AgentRoleToolAction::Read => {
                let Some(slug) = input.slug else {
                    return Ok(AgentRoleToolOutput::Result {
                        result: RoleResult::InvalidInput {
                            field: "slug".into(),
                        },
                    });
                };
                let detail = self
                    .role(
                        RoleRead {
                            slug,
                            location: input.location,
                            session_id: caller_session,
                            workspace: None,
                        },
                        scope,
                    )
                    .await?;
                Ok(AgentRoleToolOutput::Read {
                    role: detail.map(Box::new),
                })
            }
            AgentRoleToolAction::Save => {
                let Some(slug) = input.slug else {
                    return Ok(AgentRoleToolOutput::Result {
                        result: RoleResult::InvalidInput {
                            field: "slug".into(),
                        },
                    });
                };
                let Some(name) = input.name else {
                    return Ok(AgentRoleToolOutput::Result {
                        result: RoleResult::InvalidInput {
                            field: "name".into(),
                        },
                    });
                };
                let result = self
                    .save_role(
                        RoleSave {
                            slug,
                            location: input.location.unwrap_or(RoleLocation::ProjectMaka),
                            session_id: caller_session,
                            workspace: None,
                            expected_digest: input.expected_digest,
                            rename_from: input.rename_from,
                            name,
                            description: input.description,
                            instruction: input.instruction,
                            backend: input.backend,
                            permissions: input.permissions,
                            host_capability_ceiling: input.host_capability_ceiling,
                            workspace_mode: input.workspace_mode,
                            skills: input.skills,
                            enabled: input.enabled,
                        },
                        scope,
                    )
                    .await?;
                Ok(AgentRoleToolOutput::Result { result })
            }
            AgentRoleToolAction::Delete => {
                let Some(slug) = input.slug else {
                    return Ok(AgentRoleToolOutput::Result {
                        result: RoleResult::InvalidInput {
                            field: "slug".into(),
                        },
                    });
                };
                let result = self
                    .delete_role(
                        RoleDelete {
                            slug,
                            location: input.location.unwrap_or(RoleLocation::ProjectMaka),
                            session_id: caller_session,
                            workspace: None,
                            expected_digest: input.expected_digest,
                        },
                        scope,
                    )
                    .await?;
                Ok(AgentRoleToolOutput::Result { result })
            }
        }
    }
}

/// Format compact Available Roles section for system prompts (empty string when 0 roles).
pub(crate) fn format_available_roles_prompt(roles: &[RoleSummary], language: Language) -> String {
    if roles.is_empty() {
        return String::new();
    }
    let mut out = String::from(maka_agent_facts::i18n::assistant::available_roles_heading(
        language,
    ));
    for (index, role) in roles.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let mut attrs = Vec::new();
        if role.scope == RoleScope::Project {
            attrs.push("project".to_owned());
        }
        match role.permissions {
            RolePermissions::ReadOnly => attrs.push("read_only".to_owned()),
            RolePermissions::WorkspaceWrite => attrs.push("workspace_write".to_owned()),
            RolePermissions::Inherit => {}
        }
        if role.workspace == RoleWorkspace::Worktree {
            attrs.push("worktree".to_owned());
        }
        if let Some(disp) = &role.backend_display {
            let mut label = disp.label.clone();
            if let Some(thinking) = &disp.thinking_level {
                label.push('/');
                label.push_str(thinking);
            }
            if let Some(host) = &disp.host_name {
                label.push_str(" @ ");
                label.push_str(host);
            }
            attrs.push(label);
        }
        if !role.skills.is_empty() {
            attrs.push(format!("skills: {}", role.skills.join(",")));
        }
        out.push_str("- `");
        out.push_str(role.slug.as_str());
        out.push_str("` (");
        out.push_str(&role.name);
        out.push(')');
        if !attrs.is_empty() {
            out.push_str(" [");
            out.push_str(&attrs.join(", "));
            out.push(']');
        }
        if !role.description.is_empty() {
            out.push_str(": ");
            out.push_str(&role.description);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_role(root: &std::path::Path, rel: &str, name: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            path,
            format!("---\nname: {name}\ndescription: Test role\n---\nRole instructions.\n"),
        )
        .unwrap();
    }

    #[test]
    fn discover_all_sync_skips_project_scan_when_project_equals_home() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        write_role(&home, ".maka/agents/reviewer.md", "Reviewer");

        let canonical_home = std::fs::canonicalize(&home).unwrap();
        let home_dir =
            Dir::open_ambient_dir(&canonical_home, cap_std::ambient_authority()).unwrap();
        let project_dir =
            Dir::open_ambient_dir(&canonical_home, cap_std::ambient_authority()).unwrap();

        let discovered = discover_all_sync(
            Some((&home_dir, canonical_home.as_path())),
            Some((&project_dir, canonical_home.as_path())),
        );
        assert_eq!(discovered.len(), 1, "home role must not be scanned twice");
        assert_eq!(discovered[0].slug.as_str(), "reviewer");
        assert_eq!(discovered[0].location, RoleLocation::UserMaka);
        assert_eq!(discovered[0].location.scope(), RoleScope::User);

        let other = dir.path().join("project");
        std::fs::create_dir_all(&other).unwrap();
        write_role(&other, ".maka/agents/builder.md", "Builder");
        let canonical_other = std::fs::canonicalize(&other).unwrap();
        let other_dir =
            Dir::open_ambient_dir(&canonical_other, cap_std::ambient_authority()).unwrap();

        let both = discover_all_sync(
            Some((&home_dir, canonical_home.as_path())),
            Some((&other_dir, canonical_other.as_path())),
        );
        assert_eq!(both.len(), 2);
        assert!(
            both.iter()
                .any(|r| r.slug.as_str() == "builder" && r.location == RoleLocation::ProjectMaka)
        );
        assert!(
            both.iter()
                .any(|r| r.slug.as_str() == "reviewer" && r.location == RoleLocation::UserMaka)
        );
    }

    #[test]
    fn parse_and_render_role_markdown_roundtrips_remote_model_and_executor_host_root_id() {
        let remote_root = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let model_role = ParsedRole {
            name: "Remote Analyst".into(),
            description: "Uses Host B model".into(),
            enabled: true,
            backend: Some(RoleBackend::Model {
                host_root_id: Some(remote_root.into()),
                connection: "conn-host-b".into(),
                model_id: "gpt-5".into(),
                service_tier: Some("fast".into()),
                thinking_level: Some(ThinkingLevel::High),
            }),
            permissions: RolePermissions::ReadOnly,
            host_capability_ceiling: None,
            workspace: RoleWorkspace::Same,
            skills: vec![],
            instruction: "Analyze carefully.".into(),
        };
        let rendered_model = render_role_markdown(&model_role);
        assert!(rendered_model.contains("host_root_id:"), "{rendered_model}");
        let reparsed_model = parse_role_markdown(&rendered_model).expect("reparse model role");
        assert_eq!(reparsed_model, model_role);

        let exec_role = ParsedRole {
            name: "Remote Codex".into(),
            description: "Uses Host B Codex".into(),
            enabled: true,
            backend: Some(RoleBackend::Executor {
                selection: ExecutorSelection {
                    host_root_id: Some(remote_root.into()),
                    executor: "external".into(),
                    settings: ExecutorSettings {
                        runtime: Some("codex".into()),
                        model: Some("gpt-5.4".into()),
                        thinking_level: Some(Effort::try_from("high".to_owned()).unwrap()),
                    },
                },
            }),
            permissions: RolePermissions::Inherit,
            host_capability_ceiling: None,
            workspace: RoleWorkspace::Worktree,
            skills: vec![],
            instruction: "Ship clean code.".into(),
        };
        let rendered_exec = render_role_markdown(&exec_role);
        assert!(rendered_exec.contains("host_root_id:"), "{rendered_exec}");
        let reparsed_exec = parse_role_markdown(&rendered_exec).expect("reparse executor role");
        assert_eq!(reparsed_exec, exec_role);

        // Custom ACP runtime must serialize as explicit executor: "external" + runtime: "<id>"
        // so reparsing does not lose the external executor identity.
        let custom_acp_role = ParsedRole {
            name: "Custom ACP".into(),
            description: "Uses Host B custom ACP".into(),
            enabled: true,
            backend: Some(RoleBackend::Executor {
                selection: ExecutorSelection {
                    host_root_id: Some(remote_root.into()),
                    executor: "external".into(),
                    settings: ExecutorSettings {
                        runtime: Some("my-custom-acp".into()),
                        model: Some("custom-model".into()),
                        thinking_level: None,
                    },
                },
            }),
            permissions: RolePermissions::Inherit,
            host_capability_ceiling: None,
            workspace: RoleWorkspace::Same,
            skills: vec![],
            instruction: "Run custom ACP.".into(),
        };
        let rendered_acp = render_role_markdown(&custom_acp_role);
        assert!(
            rendered_acp.contains("executor: \"external\""),
            "{rendered_acp}"
        );
        assert!(
            rendered_acp.contains("runtime: \"my-custom-acp\""),
            "{rendered_acp}"
        );
        let reparsed_acp = parse_role_markdown(&rendered_acp).expect("reparse custom ACP role");
        assert_eq!(reparsed_acp, custom_acp_role);

        let invalid = "---\nname: Bad\nbackend:\n  host_root_id: \"bad root id\"\n  connection: c\n  model: m\n---\nBody\n";
        assert!(parse_role_markdown(invalid).is_err());

        let summary = RoleSummary {
            host_capability_ceiling: None,
            slug: RoleSlug::parse("remote-analyst").unwrap(),
            location: RoleLocation::UserMaka,
            scope: RoleScope::User,
            path: "/home/.maka/agents/remote-analyst.md".into(),
            name: "Remote Analyst".into(),
            description: "Uses Host B model".into(),
            enabled: true,
            backend: model_role.backend,
            backend_display: Some(RoleBackendDisplay {
                label: "GPT-5".into(),
                source_name: "OpenAI".into(),
                host_name: Some("Windows PC".into()),
                thinking_level: Some("high".into()),
                service_tier: Some("fast".into()),
                backend: None,
            }),
            permissions: RolePermissions::ReadOnly,
            workspace: RoleWorkspace::Same,
            skills: vec![],
            availability: RoleAvailability::Available,
            overridden: false,
        };
        let prompt = format_available_roles_prompt(&[summary], Language::default());
        assert!(prompt.contains("GPT-5/high @ Windows PC"), "{prompt}");
    }
}
