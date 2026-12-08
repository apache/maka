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

//! Atomic forward migration (v85) stripping retired `workspaceRoots`,
//! `projectRoots`, `workspaceLocations`, baseline `environment.roots`, and
//! retired settings endpoint methods from persisted application state, while
//! updating matching stored native package schemas and legacy peer grants so
//! `load_application` and cold startup succeed before bundled packages update.

use super::invalid;
use crate::StoreError;
use base64::{Engine, engine::general_purpose::STANDARD};
use maka_packages::Package;
use maka_plugin_core::{
    composition::{Input, InstanceId, Node, Override, PackageUse},
    deployment::DeploymentRef,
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
const BASELINE_METADATA_PATH: &str = "installation.json";
const SETTINGS_DATABASE: &str = "configuration-rust.sqlite";
const RETIRED_SETTINGS_METHODS: &[&str] = &["workspaceLocations", "updateWorkspaceLocations"];

const IMPL_AGENT: &str = "maka.agent.api";
const IMPL_SKILLS: &str = "maka.skills.library";
const IMPL_SETTINGS: &str = "maka.settings";

fn retired_key_for_implementation(implementation: &str) -> Option<&'static str> {
    match implementation {
        IMPL_AGENT => Some("workspaceRoots"),
        IMPL_SKILLS => Some("projectRoots"),
        IMPL_SETTINGS => Some("workspaceLocations"),
        _ => None,
    }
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
/// Maps (package_id, package_revision, host_entry_name) -> retired config key.
type PackageTargets = BTreeMap<(String, String, Option<String>), &'static str>;
/// Maps (baseline_revision, child_name) -> retired config key.
type BaselineChildTargets = BTreeMap<(String, String), &'static str>;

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

pub(crate) fn migrate_remove_workspace_roots(c: &Connection) -> Result<(), StoreError> {
    migrate_launch_configuration(c)?;
    let (mut rewritten, mut pkg_targets) = migrate_native_packages(c)?;
    let (baseline_rewritten, mut baseline_child_targets) =
        migrate_baseline_packages(c, &rewritten, &pkg_targets)?;
    rewritten.extend(baseline_rewritten);
    rewrite_source_packages(c, &rewritten)?;
    rewrite_application_sources(c, &rewritten, &pkg_targets, &baseline_child_targets)?;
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
            &mut pkg_targets,
            &mut baseline_child_targets,
        )?;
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
    if let Some(endpoints) = config.get_mut("endpoints").and_then(Value::as_object_mut)
        && let Some(settings) = endpoints.get_mut("settings").and_then(Value::as_object_mut)
        && let Some(methods) = settings
            .get_mut("grant")
            .and_then(Value::as_object_mut)
            .and_then(|g| g.get_mut("methods"))
            .and_then(Value::as_array_mut)
    {
        let before = methods.len();
        methods.retain(|m| {
            m.as_str()
                .is_none_or(|name| !RETIRED_SETTINGS_METHODS.contains(&name))
        });
        if methods.len() != before {
            changed = true;
        }
    }
    if changed {
        // Upgrade matching legacy application.owner:* peer grants computed from
        // the pre-v85 publication before mutating application_launch.configuration.
        upgrade_legacy_peer_grants_in_place(c, &deployment_str, &config_raw, pending.as_deref())?;
        let updated = serde_json::to_string(&config)?;
        c.execute(
            "UPDATE application_launch SET configuration = ?1 WHERE singleton = 1",
            params![updated],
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

fn entry_retired_key(entry: &Value) -> Option<&'static str> {
    let imp = entry.get("implementation")?.as_object()?;
    if imp.get("kind")?.as_str()? != "native" {
        return None;
    }
    retired_key_for_implementation(imp.get("implementation")?.as_str()?)
}

fn strip_schema_property(entry: &mut Value, retired_key: &str) -> bool {
    let Some(cfg) = entry
        .get_mut("configuration")
        .and_then(Value::as_object_mut)
    else {
        return false;
    };
    let mut changed = false;
    if let Some(props) = cfg.get_mut("properties").and_then(Value::as_object_mut)
        && props.remove(retired_key).is_some()
    {
        changed = true;
    }
    if let Some(req) = cfg.get_mut("required").and_then(Value::as_array_mut) {
        let before = req.len();
        req.retain(|item| item.as_str() != Some(retired_key));
        if req.len() != before {
            changed = true;
        }
    }
    changed
}

/// Inspects a package manifest, returning all native entries matching retired keys
/// and stripping those retired keys from their configuration JSON schemas.
fn inspect_and_strip_native_manifest(
    manifest: &mut Value,
) -> (Vec<(Option<String>, &'static str)>, bool) {
    let mut entries = Vec::new();
    let mut changed = false;
    let Some(app) = manifest
        .get_mut("application")
        .and_then(Value::as_object_mut)
    else {
        return (entries, false);
    };
    if let Some(host) = app.get_mut("host")
        && let Some(key) = entry_retired_key(host)
    {
        entries.push((None, key));
        changed |= strip_schema_property(host, key);
    }
    if let Some(hosts) = app.get_mut("hosts").and_then(Value::as_object_mut) {
        for (name, entry) in hosts.iter_mut() {
            if let Some(key) = entry_retired_key(entry) {
                entries.push((Some(name.clone()), key));
                changed |= strip_schema_property(entry, key);
            }
        }
    }
    (entries, changed)
}

fn migrate_native_packages(c: &Connection) -> Result<(RevisionMap, PackageTargets), StoreError> {
    let rows: Vec<(String, String)> = {
        let mut stmt = c.prepare(
            "SELECT id, revision FROM application_packages WHERE id <> ?1 ORDER BY id, revision",
        )?;
        stmt.query_map(params![BASELINE_ID], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<Vec<_>, _>>()?
    };

    let mut rewritten = RevisionMap::new();
    let mut pkg_targets = PackageTargets::new();
    let mut upgraded = Vec::new();

    maka_plugin_core::with_validation_cache(|| -> Result<(), StoreError> {
        for (pkg_id, orig_rev) in rows {
            let mut files = load_package_files(c, &pkg_id, &orig_rev)?;
            let mut entries = Vec::new();
            let mut changed = false;
            for file in &mut files {
                if file.path == maka_packages::MANIFEST_FILE {
                    let mut manifest: Value = serde_json::from_slice(&file.bytes)?;
                    let (found, stripped) = inspect_and_strip_native_manifest(&mut manifest);
                    entries = found;
                    if stripped {
                        file.bytes = serde_json::to_vec(&manifest)?;
                        file.content_id = None;
                        changed = true;
                    }
                }
            }
            for (entry_name, key) in &entries {
                pkg_targets.insert((pkg_id.clone(), orig_rev.clone(), entry_name.clone()), *key);
            }
            if !changed {
                continue;
            }
            let file_map: BTreeMap<String, Vec<u8>> = files
                .iter()
                .map(|f| (f.path.clone(), f.bytes.clone()))
                .collect();
            let package = Package::new(file_map).map_err(|error| {
                invalid(format!("invalid migrated native package {pkg_id}: {error}"))
            })?;
            let new_rev = package.digest().to_owned();
            if new_rev != orig_rev {
                for (entry_name, key) in &entries {
                    pkg_targets.insert((pkg_id.clone(), new_rev.clone(), entry_name.clone()), *key);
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
        rewrite_source_packages(c, &rewritten)?;
        delete_unreferenced_old_packages(c, &upgraded)?;
    }

    Ok((rewritten, pkg_targets))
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

fn rewrite_baseline_manifest(
    manifest: &mut Value,
    rewritten: &RevisionMap,
    pkg_targets: &PackageTargets,
) -> (Vec<(String, &'static str)>, bool) {
    let mut child_targets = Vec::new();
    let Some(children) = manifest
        .get_mut("application")
        .and_then(Value::as_object_mut)
        .and_then(|a| a.get_mut("composition"))
        .and_then(Value::as_object_mut)
        .and_then(|c| c.get_mut("children"))
        .and_then(Value::as_object_mut)
    else {
        return (child_targets, false);
    };
    let mut changed = false;
    for (child_name, node) in children.iter_mut() {
        let Some(node_obj) = node.as_object_mut() else {
            continue;
        };
        let entry_name = host_entry_from_json(node_obj.get("usePackage"));
        let mut target_key = None;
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
            if let Some(host_entry) = entry_name {
                target_key = pkg_targets.get(&(id, effective_rev, host_entry)).copied();
            }
        }
        if let Some(key) = target_key {
            child_targets.push((child_name.clone(), key));
            if let Some(values) = node_obj
                .get_mut("configuration")
                .and_then(Value::as_object_mut)
                .and_then(|cfg| cfg.get_mut("values"))
                .and_then(Value::as_object_mut)
                && values.remove(key).is_some()
            {
                changed = true;
            }
        }
    }
    (child_targets, changed)
}

fn strip_retired_baseline_metadata(metadata: &mut Value) -> bool {
    metadata
        .get_mut("environment")
        .and_then(Value::as_object_mut)
        .and_then(|env| env.remove("roots"))
        .is_some()
}

fn migrate_baseline_packages(
    c: &Connection,
    native_rewritten: &RevisionMap,
    pkg_targets: &PackageTargets,
) -> Result<(RevisionMap, BaselineChildTargets), StoreError> {
    let revisions: Vec<String> = {
        let mut stmt =
            c.prepare("SELECT revision FROM application_packages WHERE id = ?1 ORDER BY revision")?;
        stmt.query_map(params![BASELINE_ID], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?
    };

    let mut rewritten = RevisionMap::new();
    let mut baseline_child_targets = BaselineChildTargets::new();
    if revisions.is_empty() {
        return Ok((rewritten, baseline_child_targets));
    }

    let mut upgraded = Vec::new();

    maka_plugin_core::with_validation_cache(|| -> Result<(), StoreError> {
        for orig_rev in revisions {
            let mut files = load_package_files(c, BASELINE_ID, &orig_rev)?;
            let mut changed = false;
            let mut children = Vec::new();
            for file in &mut files {
                if file.path == BASELINE_METADATA_PATH {
                    let mut metadata: Value = serde_json::from_slice(&file.bytes)?;
                    if strip_retired_baseline_metadata(&mut metadata) {
                        file.bytes = serde_json::to_vec(&metadata)?;
                        file.content_id = None;
                        changed = true;
                    }
                } else if file.path == maka_packages::MANIFEST_FILE {
                    let mut manifest: Value = serde_json::from_slice(&file.bytes)?;
                    let (found_children, manifest_changed) =
                        rewrite_baseline_manifest(&mut manifest, native_rewritten, pkg_targets);
                    children = found_children;
                    if manifest_changed {
                        file.bytes = serde_json::to_vec(&manifest)?;
                        file.content_id = None;
                        changed = true;
                    }
                }
            }
            for (child_name, key) in &children {
                baseline_child_targets.insert((orig_rev.clone(), child_name.clone()), *key);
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
                    "invalid migrated baseline package {BASELINE_ID}: {error}"
                ))
            })?;
            let new_rev = package.digest().to_owned();
            if new_rev != orig_rev {
                for (child_name, key) in &children {
                    baseline_child_targets.insert((new_rev.clone(), child_name.clone()), *key);
                }
                rewritten.insert((BASELINE_ID.to_owned(), orig_rev.clone()), new_rev.clone());
                upgraded.push(UpgradedPackage {
                    id: BASELINE_ID.to_owned(),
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
        rewrite_source_packages(c, &rewritten)?;
        delete_unreferenced_old_packages(c, &upgraded)?;
    }

    Ok((rewritten, baseline_child_targets))
}

fn load_package_files(
    c: &Connection,
    pkg_id: &str,
    revision: &str,
) -> Result<Vec<PackageFile>, StoreError> {
    let mut stmt = c.prepare(
        "SELECT f.path, f.content_id, maka_content_bytes(c.payload, c.encoding)
         FROM application_package_files f
         JOIN contents c ON c.id = f.content_id
         WHERE f.id = ?1 AND f.revision = ?2
         ORDER BY f.path",
    )?;
    let rows = stmt
        .query_map(params![pkg_id, revision], |row| {
            Ok(PackageFile {
                path: row.get(0)?,
                content_id: Some(row.get(1)?),
                bytes: row.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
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

fn is_empty_override(patch: &Override) -> bool {
    !patch.remove
        && patch.package.is_none()
        && patch.use_package.is_none()
        && patch.parameters.is_empty()
        && patch.configuration.is_empty()
        && patch.configuration_fields.is_empty()
        && patch.bindings.is_empty()
        && patch.disabled.is_none()
}

fn node_retired_key(node: &Node, pkg_targets: &PackageTargets) -> Option<&'static str> {
    let PackageSelection::Pinned { package } = &node.package else {
        return None;
    };
    let host_entry = match &node.use_package {
        PackageUse::Host => None,
        PackageUse::HostEntry(name) => Some(name.clone()),
        PackageUse::Ui | PackageUse::Composition => return None,
    };
    pkg_targets
        .get(&(package.id.clone(), package.revision.clone(), host_entry))
        .copied()
}

fn override_retired_key(
    patch: &Override,
    base_rev: Option<&str>,
    pkg_targets: &PackageTargets,
    baseline_child_targets: &BaselineChildTargets,
) -> Option<&'static str> {
    if let Some(pkg) = &patch.package {
        let host_entry = match &patch.use_package {
            None | Some(PackageUse::Host) => None,
            Some(PackageUse::HostEntry(name)) => Some(name.clone()),
            Some(PackageUse::Ui | PackageUse::Composition) => return None,
        };
        if let Some(key) = pkg_targets.get(&(pkg.id.clone(), pkg.revision.clone(), host_entry)) {
            return Some(*key);
        }
    }
    if let Some(rev) = base_rev
        && patch.path.len() == 1
        && let Some(key) = baseline_child_targets.get(&(rev.to_owned(), patch.path[0].clone()))
    {
        return Some(*key);
    }
    None
}

fn rewrite_overrides(
    overrides: &mut Vec<Override>,
    base_rev: Option<&str>,
    rewritten: &RevisionMap,
    pkg_targets: &PackageTargets,
    baseline_child_targets: &BaselineChildTargets,
) -> bool {
    let mut changed = false;
    for patch in overrides.iter_mut() {
        if let Some(reference) = patch.package.as_mut() {
            changed |= rewrite_package_ref(reference, rewritten);
        }
        if let Some(retired_key) =
            override_retired_key(patch, base_rev, pkg_targets, baseline_child_targets)
        {
            if patch.configuration.remove(retired_key).is_some() {
                changed = true;
            }
            let before = patch.configuration_fields.len();
            patch
                .configuration_fields
                .retain(|field| field.path.first().map(String::as_str) != Some(retired_key));
            if patch.configuration_fields.len() != before {
                changed = true;
            }
        }
    }
    let before = overrides.len();
    overrides.retain(|patch| !is_empty_override(patch));
    if overrides.len() != before {
        changed = true;
    }
    changed
}

fn rewrite_input(
    input: &mut Input,
    rewritten: &RevisionMap,
    pkg_targets: &PackageTargets,
    baseline_child_targets: &BaselineChildTargets,
) -> bool {
    let mut changed = false;
    if let Some(base) = input.base.as_mut() {
        changed |= rewrite_package_ref(&mut base.package, rewritten);
        let base_rev = (base.package.id == BASELINE_ID).then(|| base.package.revision.clone());
        changed |= rewrite_overrides(
            &mut base.overrides,
            base_rev.as_deref(),
            rewritten,
            pkg_targets,
            baseline_child_targets,
        );
    }
    for node in input.instances.values_mut() {
        if let PackageSelection::Pinned { package } = &mut node.package {
            changed |= rewrite_package_ref(package, rewritten);
        }
        if let Some(retired_key) = node_retired_key(node, pkg_targets)
            && node.configuration.values.remove(retired_key).is_some()
        {
            changed = true;
        }
        changed |= rewrite_overrides(
            &mut node.overrides,
            None,
            rewritten,
            pkg_targets,
            baseline_child_targets,
        );
    }
    changed
}

fn rewrite_application_sources(
    c: &Connection,
    rewritten: &RevisionMap,
    pkg_targets: &PackageTargets,
    baseline_child_targets: &BaselineChildTargets,
) -> Result<(), StoreError> {
    let rows: Vec<(String, i64, String)> = {
        let mut stmt =
            c.prepare("SELECT deployment, revision, input_json FROM application_sources")?;
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<Result<Vec<_>, _>>()?
    };
    let mut update = c.prepare(
        "UPDATE application_sources SET input_json = ?1 WHERE deployment = ?2 AND revision = ?3",
    )?;
    for (deployment, revision, raw) in rows {
        let mut input: Input = serde_json::from_str(&raw)?;
        if rewrite_input(&mut input, rewritten, pkg_targets, baseline_child_targets) {
            let updated = serde_json::to_string(&input)?;
            update.execute(params![updated, &deployment, revision])?;
        }
    }
    Ok(())
}

fn delete_unreferenced_old_packages(
    c: &Connection,
    upgraded: &[UpgradedPackage],
) -> Result<(), StoreError> {
    let mut delete_pkg = c.prepare(
        "DELETE FROM application_packages
         WHERE id = ?1 AND revision = ?2
           AND NOT EXISTS(
               SELECT 1 FROM application_source_packages s
               WHERE s.id = application_packages.id AND s.revision = application_packages.revision
           )",
    )?;
    for entry in upgraded {
        if entry.orig_rev != entry.new_rev {
            delete_pkg.execute(params![&entry.id, &entry.orig_rev])?;
        }
    }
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
            .map_err(|error| invalid(format!("invalid pending package base64: {error}")))?;
        files.insert(path.clone(), bytes);
    }
    Ok(Some(files))
}

fn migrate_pending_launch(
    c: &Connection,
    pending_bytes: &[u8],
    db_rewritten: &RevisionMap,
    pkg_targets: &mut PackageTargets,
    baseline_child_targets: &mut BaselineChildTargets,
) -> Result<(), StoreError> {
    let Ok(mut pending) = serde_json::from_slice::<Value>(pending_bytes) else {
        return Ok(());
    };
    let Some(obj) = pending.as_object_mut() else {
        return Ok(());
    };
    let mut combined_rewritten = db_rewritten.clone();
    let mut changed = false;

    if let Some(packages_val) = obj.get_mut("packages").and_then(Value::as_array_mut) {
        maka_plugin_core::with_validation_cache(|| -> Result<(), StoreError> {
            // Pass 1: native packages (updates schemas and records package targets).
            for raw_pkg in packages_val.iter_mut() {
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
                let (entries, stripped) = inspect_and_strip_native_manifest(&mut manifest);
                for (entry_name, key) in &entries {
                    pkg_targets
                        .insert((pkg_id.clone(), orig_rev.clone(), entry_name.clone()), *key);
                }
                if !stripped {
                    continue;
                }
                let bytes = serde_json::to_vec(&manifest)?;
                let mut new_files = orig_files;
                new_files.insert(maka_packages::MANIFEST_FILE.to_owned(), bytes.clone());
                let checked = Package::new(new_files).map_err(|error| {
                    invalid(format!("invalid migrated pending native package: {error}"))
                })?;
                let new_rev = checked.digest().to_owned();
                for (entry_name, key) in &entries {
                    pkg_targets.insert((pkg_id.clone(), new_rev.clone(), entry_name.clone()), *key);
                }
                combined_rewritten.insert((pkg_id, orig_rev), new_rev);
                file_map.insert(
                    maka_packages::MANIFEST_FILE.to_owned(),
                    Value::String(STANDARD.encode(bytes)),
                );
                changed = true;
            }
            // Pass 2: baseline packages (updates child refs, child configs, and metadata).
            for raw_pkg in packages_val.iter_mut() {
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
                if manifest.get("id").and_then(Value::as_str) != Some(BASELINE_ID) {
                    continue;
                }
                let orig_rev = maka_packages::content_digest(
                    orig_files.iter().map(|(p, b)| (p.as_str(), b.as_slice())),
                );
                let mut new_files = orig_files;
                let mut pkg_changed = false;
                let (children, manifest_changed) =
                    rewrite_baseline_manifest(&mut manifest, &combined_rewritten, pkg_targets);
                for (child_name, key) in &children {
                    baseline_child_targets.insert((orig_rev.clone(), child_name.clone()), *key);
                }
                if manifest_changed {
                    let bytes = serde_json::to_vec(&manifest)?;
                    new_files.insert(maka_packages::MANIFEST_FILE.to_owned(), bytes.clone());
                    file_map.insert(
                        maka_packages::MANIFEST_FILE.to_owned(),
                        Value::String(STANDARD.encode(bytes)),
                    );
                    pkg_changed = true;
                }
                if let Some(meta_bytes) = new_files.get(BASELINE_METADATA_PATH).cloned() {
                    let mut metadata: Value = serde_json::from_slice(&meta_bytes)?;
                    if strip_retired_baseline_metadata(&mut metadata) {
                        let bytes = serde_json::to_vec(&metadata)?;
                        new_files.insert(BASELINE_METADATA_PATH.to_owned(), bytes.clone());
                        file_map.insert(
                            BASELINE_METADATA_PATH.to_owned(),
                            Value::String(STANDARD.encode(bytes)),
                        );
                        pkg_changed = true;
                    }
                }
                if !pkg_changed {
                    continue;
                }
                let checked = Package::new(new_files).map_err(|error| {
                    invalid(format!("invalid migrated pending baseline: {error}"))
                })?;
                let new_rev = checked.digest().to_owned();
                for (child_name, key) in &children {
                    baseline_child_targets.insert((new_rev.clone(), child_name.clone()), *key);
                }
                combined_rewritten.insert((BASELINE_ID.to_owned(), orig_rev), new_rev);
                changed = true;
            }
            Ok(())
        })?;
    }

    if let Some(input_val) = obj.get_mut("input")
        && let Ok(mut input) = serde_json::from_value::<Input>(input_val.clone())
        && rewrite_input(
            &mut input,
            &combined_rewritten,
            pkg_targets,
            baseline_child_targets,
        )
    {
        *input_val = serde_json::to_value(&input)?;
        changed = true;
    }

    if changed {
        let updated = serde_json::to_vec(&pending)?;
        c.execute(
            "UPDATE application_launch SET pending = ?1 WHERE singleton = 1",
            params![updated],
        )?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ROOT_MIGRATIONS,
        root::{RootNamespaces, RootOwner},
        root_store::RootStore,
    };
    use serde_json::json;
    use std::sync::Arc;

    fn make_native_pkg(id: &str, implementation: &str, config_schema: Value) -> Package {
        Package::new(BTreeMap::from([(
            maka_packages::MANIFEST_FILE.to_owned(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": id,
                "displayName": id,
                "application": {
                    "host": {
                        "implementation": { "kind": "native", "implementation": implementation },
                        "configuration": config_schema,
                        "imports": {},
                        "exports": {}
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap()
    }

    #[tokio::test]
    async fn v85_migrates_native_schemas_baseline_preserves_third_party_and_loads_plan() {
        let dir = tempfile::tempdir().unwrap();
        let root = Arc::new(
            RootOwner::create(
                &dir.path().join("state"),
                &RootNamespaces {
                    ownership: dir.path().join("owners"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let pre_v85: Vec<_> = ROOT_MIGRATIONS
            .iter()
            .filter(|m| m.version < 85)
            .cloned()
            .collect();
        let store = RootStore::open(root.clone(), &pre_v85).await.unwrap();

        let agent_pkg = make_native_pkg(
            "maka.agent.agent",
            IMPL_AGENT,
            json!({
                "type": "object",
                "properties": {
                    "workspaceRoots": { "type": "array" },
                    "recall": { "type": "boolean" }
                },
                "required": ["workspaceRoots"],
                "additionalProperties": false
            }),
        );
        let skills_pkg = make_native_pkg(
            "maka.agent.skills",
            IMPL_SKILLS,
            json!({
                "type": "object",
                "properties": {
                    "projectRoots": { "type": "array" },
                    "bundled": { "type": "boolean" }
                },
                "required": [],
                "additionalProperties": false
            }),
        );
        let settings_pkg = make_native_pkg(
            "maka.settings",
            IMPL_SETTINGS,
            json!({
                "type": "object",
                "properties": {
                    "locale": { "type": "string" },
                    "workspaceLocations": { "type": "object" }
                },
                "required": [],
                "additionalProperties": false
            }),
        );
        // Third-party plugin that legitimately owns a required `projectRoots` field.
        let third_party_pkg = make_native_pkg(
            "community.custom",
            "community.custom.impl",
            json!({
                "type": "object",
                "properties": {
                    "projectRoots": { "type": "array" }
                },
                "required": ["projectRoots"],
                "additionalProperties": false
            }),
        );

        let deployment = uuid::Uuid::new_v4();
        let legacy_meta = serde_json::to_vec(&json!({
            "release": "0.3.0-test",
            "environment": {
                "workspace": "/tmp/ws",
                "roots": [{"label": "~", "path": "/tmp/ws"}],
                "home": "/tmp/ws",
                "helper": "/usr/local/bin/maka",
                "locale": "auto"
            },
            "identities": {},
            "endpoints": {}
        }))
        .unwrap();
        let legacy_manifest = serde_json::to_vec(&json!({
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
                            "key": uuid::Uuid::new_v4(),
                            "package": {"source": "pinned", "package": agent_pkg.application_ref()},
                            "usePackage": "host",
                            "configuration": {
                                "values": {
                                    "workspaceRoots": [{"label": "~", "path": "/tmp/ws"}],
                                    "recall": true
                                },
                                "parameters": {}
                            },
                            "parameters": {"values": {}, "parameters": {}},
                            "bindings": {},
                            "disabled": false,
                            "overrides": []
                        },
                        "skills": {
                            "key": uuid::Uuid::new_v4(),
                            "package": {"source": "pinned", "package": skills_pkg.application_ref()},
                            "usePackage": "host",
                            "configuration": {
                                "values": {
                                    "projectRoots": [{"label": "~", "path": "/tmp/ws"}],
                                    "bundled": true
                                },
                                "parameters": {}
                            },
                            "parameters": {"values": {}, "parameters": {}},
                            "bindings": {},
                            "disabled": false,
                            "overrides": []
                        },
                        "settings": {
                            "key": uuid::Uuid::new_v4(),
                            "package": {"source": "pinned", "package": settings_pkg.application_ref()},
                            "usePackage": "host",
                            "configuration": {
                                "values": {
                                    "locale": "auto",
                                    "workspaceLocations": {"agent": "agent", "skills": "skills", "processes": null}
                                },
                                "parameters": {}
                            },
                            "parameters": {"values": {}, "parameters": {}},
                            "bindings": {},
                            "disabled": false,
                            "overrides": []
                        }
                    }
                }
            }
        }))
        .unwrap();
        let baseline_pkg = Package::new(BTreeMap::from([
            (maka_packages::MANIFEST_FILE.to_owned(), legacy_manifest),
            (BASELINE_METADATA_PATH.to_owned(), legacy_meta),
        ]))
        .unwrap();
        let legacy_input: Input = serde_json::from_value(json!({
            "base": {
                "package": baseline_pkg.application_ref(),
                "parameters": {},
                "overrides": [
                    {
                        "path": ["agent"],
                        "configurationFields": [
                            {"path": ["workspaceRoots"], "value": [{"label": "Extra", "path": "/opt/code"}]}
                        ]
                    },
                    {
                        "path": ["skills"],
                        "configurationFields": [
                            {"path": ["projectRoots"], "value": [{"label": "Extra", "path": "/opt/code"}]}
                        ]
                    }
                ]
            },
            "instances": {
                "custom": {
                    "key": uuid::Uuid::new_v4(),
                    "package": {"source": "pinned", "package": third_party_pkg.application_ref()},
                    "usePackage": "host",
                    "configuration": {
                        "values": { "projectRoots": ["/keep/me"] },
                        "parameters": {}
                    },
                    "parameters": {"values": {}, "parameters": {}},
                    "bindings": {},
                    "disabled": false,
                    "overrides": []
                }
            }
        }))
        .unwrap();

        let launch_cfg = LaunchConfiguration::PublicHost {
            endpoints: BTreeMap::from([(
                "settings".into(),
                HostEndpointSpec {
                    consumer: InstanceId(vec![uuid::Uuid::new_v4()]),
                    import: "settings".into(),
                    grant: HostGrant {
                        methods: BTreeSet::from([
                            "network".into(),
                            "workspaceLocations".into(),
                            "updateWorkspaceLocations".into(),
                        ]),
                        recovery: true,
                    },
                },
            )]),
            product_methods: BTreeSet::from(["settings".into()]),
        };
        let source_ref = DeploymentRef {
            state_domain: root.root_id().to_owned(),
            deployment,
            revision: 1,
        };
        let legacy_owner_grant = format!(
            "application.owner:{}",
            hex::encode(Sha256::digest(
                serde_json::to_vec(&(&source_ref, &launch_cfg)).unwrap()
            ))
        );

        let all_pkgs = vec![
            agent_pkg,
            skills_pkg,
            settings_pkg,
            third_party_pkg,
            baseline_pkg,
        ];
        let input_json = serde_json::to_string(&legacy_input).unwrap();
        let launch_json = serde_json::to_string(&launch_cfg).unwrap();
        let deployment_str = deployment.to_string();
        store.drain().await;

        // Seed legacy peer grant in configuration-rust.sqlite.
        {
            let cfg_conn =
                rusqlite::Connection::open(root.canonical_path().join(SETTINGS_DATABASE)).unwrap();
            cfg_conn
                .execute_batch(
                    "CREATE TABLE host_peer_access (peer_id TEXT PRIMARY KEY, host_grant TEXT NOT NULL);",
                )
                .unwrap();
            cfg_conn
                .execute(
                    "INSERT INTO host_peer_access (peer_id, host_grant) VALUES ('peer-1', ?1)",
                    params![&legacy_owner_grant],
                )
                .unwrap();
        }

        {
            let conn =
                rusqlite::Connection::open(root.canonical_path().join(crate::root::ROOT_DATABASE))
                    .unwrap();
            crate::content::register_sql_functions(&conn).unwrap();
            conn.execute(
                "INSERT INTO application_sources(deployment, revision, input_json, remote_exports_json) VALUES (?1, 1, ?2, '[]')",
                params![&deployment_str, &input_json],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO application_deployments(id, revision) VALUES (?1, 1)",
                params![&deployment_str],
            )
            .unwrap();
            for pkg in &all_pkgs {
                let pkg_id = &pkg.manifest().id;
                let rev = pkg.digest();
                conn.execute(
                    "INSERT INTO application_packages(id, revision) VALUES (?1, ?2)",
                    params![pkg_id, rev],
                )
                .unwrap();
                for (path, bytes) in pkg.files() {
                    let digest = format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
                    let cid = crate::content::put(&conn, &digest, bytes).unwrap();
                    conn.execute(
                        "INSERT INTO application_package_files(id, revision, path, content_id) VALUES (?1, ?2, ?3, ?4)",
                        params![pkg_id, rev, path, cid],
                    )
                    .unwrap();
                }
                conn.execute(
                    "INSERT INTO application_source_packages(deployment, source_revision, id, revision) VALUES (?1, 1, ?2, ?3)",
                    params![&deployment_str, pkg_id, rev],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO application_launch(singleton, deployment, configuration, pending) VALUES (1, ?1, ?2, NULL)",
                params![&deployment_str, &launch_json],
            )
            .unwrap();
        }

        let upgraded = RootStore::open(root.clone(), ROOT_MIGRATIONS)
            .await
            .unwrap();
        // Critical: Plan::compile inside load_application MUST succeed on the upgraded DB!
        let loaded = upgraded
            .load_application(deployment)
            .await
            .unwrap()
            .expect("migrated application must load and compile cleanly");
        let agent_inst = loaded
            .plan()
            .instances()
            .values()
            .find(|i| i.path == ["agent"])
            .unwrap();
        assert!(agent_inst.configuration.get("workspaceRoots").is_none());
        assert_eq!(agent_inst.configuration.get("recall"), Some(&json!(true)));
        let custom_inst = loaded
            .plan()
            .instances()
            .values()
            .find(|i| i.path == ["custom"])
            .unwrap();
        assert_eq!(
            custom_inst.configuration.get("projectRoots"),
            Some(&json!(["/keep/me"]))
        );

        let launch = upgraded.application_launch().await.unwrap().unwrap();
        assert_eq!(
            launch.configuration["endpoints"]["settings"]["grant"]["methods"],
            json!(["network"])
        );
        upgraded.drain().await;

        let cfg_conn =
            rusqlite::Connection::open(root.canonical_path().join(SETTINGS_DATABASE)).unwrap();
        let migrated_grant: String = cfg_conn
            .query_row(
                "SELECT host_grant FROM host_peer_access WHERE peer_id = 'peer-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            migrated_grant,
            format!("host.peer.v1:{}:{deployment}", root.root_id())
        );
    }
}
