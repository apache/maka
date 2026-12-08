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

//! Atomic forward migration (v84) stripping retired `workspaceRoots`,
//! `projectRoots`, `workspaceLocations`, baseline `environment.roots`, and
//! retired settings endpoint methods from persisted application state.

use super::invalid;
use crate::StoreError;
use base64::{Engine, engine::general_purpose::STANDARD};
use maka_packages::Package;
use maka_plugin_core::{
    composition::{Input, Override},
    package::{PackageRef, PackageSelection},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const BASELINE_ID: &str = "maka.product.installation";
const BASELINE_METADATA_PATH: &str = "installation.json";
const RETIRED_CONFIG_KEYS: &[&str] = &["workspaceRoots", "projectRoots", "workspaceLocations"];
const RETIRED_SETTINGS_METHODS: &[&str] = &["workspaceLocations", "updateWorkspaceLocations"];

type RevisionMap = BTreeMap<(String, String), String>;

struct PackageFile {
    path: String,
    content_id: Option<i64>,
    bytes: Vec<u8>,
}

struct UpgradedBaseline {
    orig_rev: String,
    new_rev: String,
    files: Vec<PackageFile>,
}

pub(crate) fn migrate_remove_workspace_roots(c: &Connection) -> Result<(), StoreError> {
    migrate_launch_configuration(c)?;
    let rewritten = migrate_baseline_packages(c)?;
    rewrite_application_sources(c, &rewritten)?;
    if let Some(pending) = c
        .query_row(
            "SELECT pending FROM application_launch WHERE singleton = 1 AND pending IS NOT NULL",
            [],
            |row| row.get::<_, Vec<u8>>(0),
        )
        .optional()?
    {
        migrate_pending_launch(c, &pending, &rewritten)?;
    }
    Ok(())
}

fn migrate_launch_configuration(c: &Connection) -> Result<(), StoreError> {
    let Some(config_raw) = c
        .query_row(
            "SELECT configuration FROM application_launch WHERE singleton = 1",
            [],
            |row| row.get::<_, String>(0),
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
        let updated = serde_json::to_string(&config)?;
        c.execute(
            "UPDATE application_launch SET configuration = ?1 WHERE singleton = 1",
            params![updated],
        )?;
    }
    Ok(())
}

fn strip_retired_manifest_config(manifest: &mut Value) -> bool {
    let Some(children) = manifest
        .get_mut("application")
        .and_then(Value::as_object_mut)
        .and_then(|a| a.get_mut("composition"))
        .and_then(Value::as_object_mut)
        .and_then(|c| c.get_mut("children"))
        .and_then(Value::as_object_mut)
    else {
        return false;
    };
    let mut changed = false;
    for node in children.values_mut() {
        let Some(values) = node
            .get_mut("configuration")
            .and_then(Value::as_object_mut)
            .and_then(|cfg| cfg.get_mut("values"))
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        for key in RETIRED_CONFIG_KEYS {
            if values.remove(*key).is_some() {
                changed = true;
            }
        }
    }
    changed
}

fn strip_retired_baseline_metadata(metadata: &mut Value) -> bool {
    metadata
        .get_mut("environment")
        .and_then(Value::as_object_mut)
        .and_then(|env| env.remove("roots"))
        .is_some()
}

fn migrate_baseline_packages(c: &Connection) -> Result<RevisionMap, StoreError> {
    let revisions: Vec<String> = {
        let mut stmt =
            c.prepare("SELECT revision FROM application_packages WHERE id = ?1 ORDER BY revision")?;
        stmt.query_map(params![BASELINE_ID], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?
    };

    if revisions.is_empty() {
        return Ok(RevisionMap::new());
    }

    let mut rewritten = RevisionMap::new();
    let mut upgraded = Vec::new();

    maka_plugin_core::with_validation_cache(|| -> Result<(), StoreError> {
        for orig_rev in revisions {
            let mut files = load_package_files(c, &orig_rev)?;
            let mut changed = false;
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
                    if strip_retired_manifest_config(&mut manifest) {
                        file.bytes = serde_json::to_vec(&manifest)?;
                        file.content_id = None;
                        changed = true;
                    }
                }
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
                rewritten.insert((BASELINE_ID.to_owned(), orig_rev.clone()), new_rev.clone());
                upgraded.push(UpgradedBaseline {
                    orig_rev,
                    new_rev,
                    files,
                });
            }
        }
        Ok(())
    })?;

    if upgraded.is_empty() {
        return Ok(rewritten);
    }

    persist_upgraded_baselines(c, &upgraded)?;
    rewrite_source_packages(c, &rewritten)?;
    delete_unreferenced_old_baselines(c, &upgraded)?;

    Ok(rewritten)
}

fn load_package_files(c: &Connection, revision: &str) -> Result<Vec<PackageFile>, StoreError> {
    let mut stmt = c.prepare(
        "SELECT f.path, f.content_id, maka_content_bytes(c.payload, c.encoding)
         FROM application_package_files f
         JOIN contents c ON c.id = f.content_id
         WHERE f.id = ?1 AND f.revision = ?2
         ORDER BY f.path",
    )?;
    let rows = stmt
        .query_map(params![BASELINE_ID, revision], |row| {
            Ok(PackageFile {
                path: row.get(0)?,
                content_id: Some(row.get(1)?),
                bytes: row.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn persist_upgraded_baselines(
    c: &Connection,
    upgraded: &[UpgradedBaseline],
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
            exists_stmt.query_row(params![BASELINE_ID, &entry.new_rev], |row| row.get(0))?;
        if exists {
            continue;
        }
        insert_pkg.execute(params![BASELINE_ID, &entry.new_rev])?;
        for file in &entry.files {
            let content_id = match file.content_id {
                Some(id) => id,
                None => {
                    let digest = format!("sha256:{}", hex::encode(Sha256::digest(&file.bytes)));
                    crate::content::put(c, &digest, &file.bytes)?
                }
            };
            insert_file.execute(params![BASELINE_ID, &entry.new_rev, &file.path, content_id])?;
        }
    }
    Ok(())
}

fn rewrite_source_packages(c: &Connection, rewritten: &RevisionMap) -> Result<(), StoreError> {
    let rows: Vec<(String, i64, String, String)> = {
        let mut stmt = c.prepare(
            "SELECT deployment, source_revision, id, revision
             FROM application_source_packages
             WHERE id = ?1",
        )?;
        stmt.query_map(params![BASELINE_ID], |row| {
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

fn rewrite_overrides(overrides: &mut Vec<Override>, rewritten: &RevisionMap) -> bool {
    let mut changed = false;
    for patch in overrides.iter_mut() {
        if let Some(reference) = patch.package.as_mut() {
            changed |= rewrite_package_ref(reference, rewritten);
        }
        for key in RETIRED_CONFIG_KEYS {
            if patch.configuration.remove(*key).is_some() {
                changed = true;
            }
        }
        let before = patch.configuration_fields.len();
        patch.configuration_fields.retain(|field| {
            field
                .path
                .first()
                .map(String::as_str)
                .is_none_or(|head| !RETIRED_CONFIG_KEYS.contains(&head))
        });
        if patch.configuration_fields.len() != before {
            changed = true;
        }
    }
    let before = overrides.len();
    overrides.retain(|patch| !is_empty_override(patch));
    if overrides.len() != before {
        changed = true;
    }
    changed
}

fn rewrite_input(input: &mut Input, rewritten: &RevisionMap) -> bool {
    let mut changed = false;
    if let Some(base) = input.base.as_mut() {
        changed |= rewrite_package_ref(&mut base.package, rewritten);
        changed |= rewrite_overrides(&mut base.overrides, rewritten);
    }
    for node in input.instances.values_mut() {
        if let PackageSelection::Pinned { package } = &mut node.package {
            changed |= rewrite_package_ref(package, rewritten);
        }
        for key in RETIRED_CONFIG_KEYS {
            if node.configuration.values.remove(*key).is_some() {
                changed = true;
            }
        }
        changed |= rewrite_overrides(&mut node.overrides, rewritten);
    }
    changed
}

fn rewrite_application_sources(c: &Connection, rewritten: &RevisionMap) -> Result<(), StoreError> {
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
        if rewrite_input(&mut input, rewritten) {
            let updated = serde_json::to_string(&input)?;
            update.execute(params![updated, &deployment, revision])?;
        }
    }
    Ok(())
}

fn delete_unreferenced_old_baselines(
    c: &Connection,
    upgraded: &[UpgradedBaseline],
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
            delete_pkg.execute(params![BASELINE_ID, &entry.orig_rev])?;
        }
    }
    Ok(())
}

fn migrate_pending_launch(
    c: &Connection,
    pending_bytes: &[u8],
    db_rewritten: &RevisionMap,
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
            for raw_pkg in packages_val.iter_mut() {
                let Some(file_map) = raw_pkg.as_object_mut() else {
                    continue;
                };
                let Some(manifest_b64) = file_map
                    .get(maka_packages::MANIFEST_FILE)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                else {
                    continue;
                };
                let Ok(manifest_bytes) = STANDARD.decode(&manifest_b64) else {
                    continue;
                };
                let Ok(mut manifest) = serde_json::from_slice::<Value>(&manifest_bytes) else {
                    continue;
                };
                if manifest.get("id").and_then(Value::as_str) != Some(BASELINE_ID) {
                    continue;
                }
                let mut orig_files = BTreeMap::new();
                for (path, b64) in file_map.iter() {
                    let Some(encoded) = b64.as_str() else {
                        return Ok(());
                    };
                    let bytes = STANDARD.decode(encoded).map_err(|error| {
                        invalid(format!("invalid pending package base64: {error}"))
                    })?;
                    orig_files.insert(path.clone(), bytes);
                }
                let orig_rev = maka_packages::content_digest(
                    orig_files.iter().map(|(p, b)| (p.as_str(), b.as_slice())),
                );
                let mut new_files = orig_files;
                let mut pkg_changed = false;
                if strip_retired_manifest_config(&mut manifest) {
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
                if checked.manifest().id == BASELINE_ID {
                    let new_rev = checked.digest().to_owned();
                    combined_rewritten.insert((BASELINE_ID.to_owned(), orig_rev), new_rev);
                    changed = true;
                }
            }
            Ok(())
        })?;
    }

    if let Some(input_val) = obj.get_mut("input")
        && let Ok(mut input) = serde_json::from_value::<Input>(input_val.clone())
        && rewrite_input(&mut input, &combined_rewritten)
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

    #[tokio::test]
    async fn v84_strips_workspace_roots_from_baseline_sources_and_launch() {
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
        let pre_v84: Vec<_> = ROOT_MIGRATIONS
            .iter()
            .filter(|m| m.version < 84)
            .cloned()
            .collect();
        let store = RootStore::open(root.clone(), &pre_v84).await.unwrap();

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
        let dummy_ref = |id: &str| {
            Package::new(BTreeMap::from([(
                maka_packages::MANIFEST_FILE.to_owned(),
                serde_json::to_vec(&json!({
                    "schemaVersion": 1,
                    "id": id,
                    "displayName": id,
                    "application": { "composition": { "children": {} } }
                }))
                .unwrap(),
            )]))
            .unwrap()
            .application_ref()
        };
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
                            "package": {"source": "pinned", "package": dummy_ref("p.agent")},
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
                            "package": {"source": "pinned", "package": dummy_ref("p.skills")},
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
                            "package": {"source": "pinned", "package": dummy_ref("p.settings")},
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
        let legacy_pkg = Package::new(BTreeMap::from([
            (maka_packages::MANIFEST_FILE.to_owned(), legacy_manifest),
            (BASELINE_METADATA_PATH.to_owned(), legacy_meta),
        ]))
        .unwrap();
        let legacy_rev = legacy_pkg.digest().to_owned();
        let legacy_input: Input = serde_json::from_value(json!({
            "base": {
                "package": {"id": BASELINE_ID, "revision": legacy_rev},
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
            "instances": {}
        }))
        .unwrap();
        let launch_cfg = json!({
            "kind": "public_host",
            "endpoints": {
                "settings": {
                    "consumer": [uuid::Uuid::new_v4()],
                    "import": "settings",
                    "grant": {
                        "methods": ["network", "workspaceLocations", "updateWorkspaceLocations"],
                        "recovery": true
                    }
                }
            },
            "productMethods": ["settings"]
        });

        let input_json = serde_json::to_string(&legacy_input).unwrap();
        let launch_json = serde_json::to_string(&launch_cfg).unwrap();
        let deployment_str = deployment.to_string();
        let pkg_files: Vec<(String, Vec<u8>)> = legacy_pkg
            .files()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        store.drain().await;
        {
            let conn =
                rusqlite::Connection::open(root.canonical_path().join(crate::root::ROOT_DATABASE))
                    .unwrap();
            crate::content::register_sql_functions(&conn).unwrap();
            conn.execute(
                "INSERT INTO application_packages(id, revision) VALUES (?1, ?2)",
                params![BASELINE_ID, &legacy_rev],
            )
            .unwrap();
            for (path, bytes) in &pkg_files {
                let digest = format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
                let cid = crate::content::put(&conn, &digest, bytes).unwrap();
                conn.execute(
                    "INSERT INTO application_package_files(id, revision, path, content_id) VALUES (?1, ?2, ?3, ?4)",
                    params![BASELINE_ID, &legacy_rev, path, cid],
                )
                .unwrap();
            }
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
            conn.execute(
                "INSERT INTO application_source_packages(deployment, source_revision, id, revision) VALUES (?1, 1, ?2, ?3)",
                params![&deployment_str, BASELINE_ID, &legacy_rev],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO application_launch(singleton, deployment, configuration, pending) VALUES (1, ?1, ?2, NULL)",
                params![&deployment_str, &launch_json],
            )
            .unwrap();
        }

        let upgraded = RootStore::open(root.clone(), ROOT_MIGRATIONS)
            .await
            .unwrap();
        upgraded.drain().await;
        let (
            migrated_input_raw,
            migrated_launch_raw,
            migrated_rev,
            migrated_meta,
            migrated_manifest,
        ): (String, String, String, Vec<u8>, Vec<u8>) = {
            let conn =
                rusqlite::Connection::open(root.canonical_path().join(crate::root::ROOT_DATABASE))
                    .unwrap();
            crate::content::register_sql_functions(&conn).unwrap();
            let input: String = conn
                .query_row(
                    "SELECT input_json FROM application_sources WHERE deployment = ?1 AND revision = 1",
                    params![deployment.to_string()],
                    |r| r.get(0),
                )
                .unwrap();
            let launch: String = conn
                .query_row(
                    "SELECT configuration FROM application_launch WHERE singleton = 1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let rev: String = conn
                .query_row(
                    "SELECT revision FROM application_source_packages WHERE id = ?1",
                    params![BASELINE_ID],
                    |r| r.get(0),
                )
                .unwrap();
            let meta: Vec<u8> = conn
                .query_row(
                    "SELECT maka_content_bytes(c.payload, c.encoding)
                     FROM application_package_files f JOIN contents c ON c.id = f.content_id
                     WHERE f.id = ?1 AND f.revision = ?2 AND f.path = ?3",
                    params![BASELINE_ID, &rev, BASELINE_METADATA_PATH],
                    |r| r.get(0),
                )
                .unwrap();
            let manifest: Vec<u8> = conn
                .query_row(
                    "SELECT maka_content_bytes(c.payload, c.encoding)
                     FROM application_package_files f JOIN contents c ON c.id = f.content_id
                     WHERE f.id = ?1 AND f.revision = ?2 AND f.path = ?3",
                    params![BASELINE_ID, &rev, maka_packages::MANIFEST_FILE],
                    |r| r.get(0),
                )
                .unwrap();
            (input, launch, rev, meta, manifest)
        };

        let migrated_input: Input = serde_json::from_str(&migrated_input_raw).unwrap();
        let base = migrated_input.base.unwrap();
        assert_eq!(base.package.revision, migrated_rev);
        assert!(base.overrides.is_empty());

        let meta_val: Value = serde_json::from_slice(&migrated_meta).unwrap();
        assert!(meta_val["environment"].get("roots").is_none());

        let manifest_val: Value = serde_json::from_slice(&migrated_manifest).unwrap();
        let children = &manifest_val["application"]["composition"]["children"];
        assert!(
            children["agent"]["configuration"]["values"]
                .get("workspaceRoots")
                .is_none()
        );
        assert_eq!(children["agent"]["configuration"]["values"]["recall"], true);
        assert!(
            children["skills"]["configuration"]["values"]
                .get("projectRoots")
                .is_none()
        );
        assert!(
            children["settings"]["configuration"]["values"]
                .get("workspaceLocations")
                .is_none()
        );

        let launch_val: Value = serde_json::from_str(&migrated_launch_raw).unwrap();
        assert_eq!(
            launch_val["endpoints"]["settings"]["grant"]["methods"],
            json!(["network"])
        );
    }
}
