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

//! Atomic forward migration (v82) stripping retired `"native"` grant lists from
//! persisted `application_launch.configuration`, stored `maka.product.installation`
//! baseline metadata (`installation.json`, recomputing package digests and updating
//! references across application tables), and any pending launch preparation.

use super::invalid;
use crate::StoreError;
use base64::{Engine, engine::general_purpose::STANDARD};
use maka_packages::Package;
use maka_plugin_core::{
    composition::{Input, InstanceId},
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

// Exact pre-v82 Host Configuration wire layout (preserving field declaration order)
// so sha256(&(source, legacy_configuration)) reproduces legacy application.owner:*
// peer grants stored in configuration-rust.sqlite and upgrades them in place.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyGrant {
    methods: BTreeSet<String>,
    recovery: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyHostEndpoint {
    consumer: InstanceId,
    import: String,
    grant: LegacyGrant,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyNativeGrant {
    origin: InstanceId,
    consumer: InstanceId,
    provider: InstanceId,
    export: String,
    methods: BTreeSet<String>,
    recovery: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum LegacyConfiguration {
    PublicHost {
        endpoints: BTreeMap<String, LegacyHostEndpoint>,
        native: Vec<LegacyNativeGrant>,
        #[serde(
            default,
            rename = "productMethods",
            skip_serializing_if = "BTreeSet::is_empty"
        )]
        product_methods: BTreeSet<String>,
    },
}

type RevisionMap = BTreeMap<(String, String), String>;

struct SiblingFile {
    path: String,
    content_id: i64,
    bytes: Vec<u8>,
}

struct UpgradedBaseline {
    orig_rev: String,
    new_rev: String,
    metadata_bytes: Vec<u8>,
    siblings: Vec<SiblingFile>,
}

/// Strips retired `"native"` fields in place inside the migration runner's atomic savepoint.
pub(crate) fn migrate_remove_native_grants(c: &Connection) -> Result<(), StoreError> {
    migrate_launch_configuration(c)?;
    let rewritten = migrate_baseline_packages(c)?;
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
    let Some(obj) = config.as_object_mut() else {
        return Ok(());
    };
    if obj.get("kind").and_then(Value::as_str) == Some("public_host")
        && obj.remove("native").is_some()
    {
        // Upgrade matching legacy application.owner:* peer grants in configuration-rust.sqlite
        // in place before stripping "native" from application_launch.configuration, so runtime
        // Host code never needs pre-v82 deserialization branches.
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
    let legacy_config: LegacyConfiguration = serde_json::from_str(config_raw)?;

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

fn migrate_baseline_packages(c: &Connection) -> Result<RevisionMap, StoreError> {
    let rows: Vec<(String, Vec<u8>)> = {
        let mut stmt = c.prepare(
            "SELECT f.revision, maka_content_bytes(c.payload, c.encoding)
             FROM application_package_files f
             JOIN contents c ON c.id = f.content_id
             WHERE f.id = ?1 AND f.path = ?2
             ORDER BY f.revision",
        )?;
        stmt.query_map(params![BASELINE_ID, BASELINE_METADATA_PATH], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?
    };

    if rows.is_empty() {
        return Ok(RevisionMap::new());
    }

    let mut rewritten = RevisionMap::new();
    let mut upgraded = Vec::new();

    maka_plugin_core::with_validation_cache(|| -> Result<(), StoreError> {
        for (orig_rev, meta_bytes) in rows {
            let mut metadata: Value = serde_json::from_slice(&meta_bytes)?;
            let Some(obj) = metadata.as_object_mut() else {
                continue;
            };
            if obj.remove("native").is_none() {
                continue;
            }
            let new_meta_bytes = serde_json::to_vec(&metadata)?;
            let siblings = load_sibling_files(c, &orig_rev)?;
            let mut files = BTreeMap::new();
            for sibling in &siblings {
                files.insert(sibling.path.clone(), sibling.bytes.clone());
            }
            files.insert(BASELINE_METADATA_PATH.to_owned(), new_meta_bytes.clone());
            let package = Package::new(files).map_err(|error| {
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
                    metadata_bytes: new_meta_bytes,
                    siblings,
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
    rewrite_application_sources(c, &rewritten)?;
    delete_unreferenced_old_baselines(c, &upgraded)?;

    Ok(rewritten)
}

fn load_sibling_files(c: &Connection, revision: &str) -> Result<Vec<SiblingFile>, StoreError> {
    let mut stmt = c.prepare(
        "SELECT f.path, f.content_id, maka_content_bytes(c.payload, c.encoding)
         FROM application_package_files f
         JOIN contents c ON c.id = f.content_id
         WHERE f.id = ?1 AND f.revision = ?2 AND f.path <> ?3
         ORDER BY f.path",
    )?;
    let rows = stmt
        .query_map(
            params![BASELINE_ID, revision, BASELINE_METADATA_PATH],
            |row| {
                Ok(SiblingFile {
                    path: row.get(0)?,
                    content_id: row.get(1)?,
                    bytes: row.get(2)?,
                })
            },
        )?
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
        let digest = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(&entry.metadata_bytes))
        );
        let meta_content_id = crate::content::put(c, &digest, &entry.metadata_bytes)?;
        insert_file.execute(params![
            BASELINE_ID,
            &entry.new_rev,
            BASELINE_METADATA_PATH,
            meta_content_id
        ])?;
        for sibling in &entry.siblings {
            insert_file.execute(params![
                BASELINE_ID,
                &entry.new_rev,
                &sibling.path,
                sibling.content_id
            ])?;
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

fn rewrite_input(input: &mut Input, rewritten: &RevisionMap) -> bool {
    let mut changed = false;
    if let Some(base) = input.base.as_mut() {
        changed |= rewrite_package_ref(&mut base.package, rewritten);
        for patch in &mut base.overrides {
            if let Some(reference) = patch.package.as_mut() {
                changed |= rewrite_package_ref(reference, rewritten);
            }
        }
    }
    for node in input.instances.values_mut() {
        if let PackageSelection::Pinned { package } = &mut node.package {
            changed |= rewrite_package_ref(package, rewritten);
        }
        for patch in &mut node.overrides {
            if let Some(reference) = patch.package.as_mut() {
                changed |= rewrite_package_ref(reference, rewritten);
            }
        }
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
                else {
                    continue;
                };
                let Ok(manifest_bytes) = STANDARD.decode(manifest_b64) else {
                    continue;
                };
                let Ok(manifest) = serde_json::from_slice::<Value>(&manifest_bytes) else {
                    continue;
                };
                if manifest.get("id").and_then(Value::as_str) != Some(BASELINE_ID) {
                    continue;
                }
                let Some(meta_b64) = file_map
                    .get(BASELINE_METADATA_PATH)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                else {
                    continue;
                };
                let meta_bytes = STANDARD.decode(&meta_b64).map_err(|error| {
                    invalid(format!("invalid pending baseline base64: {error}"))
                })?;
                let mut metadata: Value = serde_json::from_slice(&meta_bytes)?;
                let Some(meta_obj) = metadata.as_object_mut() else {
                    continue;
                };
                if meta_obj.remove("native").is_none() {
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
                let new_meta_bytes = serde_json::to_vec(&metadata)?;
                let mut new_files = orig_files;
                new_files.insert(BASELINE_METADATA_PATH.to_owned(), new_meta_bytes.clone());
                let checked = Package::new(new_files).map_err(|error| {
                    invalid(format!("invalid migrated pending baseline: {error}"))
                })?;
                if checked.manifest().id == BASELINE_ID {
                    let new_rev = checked.digest().to_owned();
                    combined_rewritten.insert((BASELINE_ID.to_owned(), orig_rev), new_rev);
                    file_map.insert(
                        BASELINE_METADATA_PATH.to_owned(),
                        Value::String(STANDARD.encode(new_meta_bytes)),
                    );
                    changed = true;
                }
            }
            Ok(())
        })?;
    }

    if !combined_rewritten.is_empty()
        && let Some(input_val) = obj.get_mut("input")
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
    use uuid::Uuid;

    #[tokio::test]
    async fn removes_native_grants_from_launch_baseline_and_pending_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let root = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let pre_v82: Vec<_> = ROOT_MIGRATIONS
            .iter()
            .filter(|m| m.version < 82)
            .copied()
            .collect();
        let store = RootStore::open(root.clone(), &pre_v82).await.unwrap();

        let baseline_manifest = json!({
            "schemaVersion": 1,
            "id": BASELINE_ID,
            "displayName": "Maka installation baseline",
            "application": {
                "composition": {
                    "parameters": {},
                    "imports": {},
                    "exports": {},
                    "children": {}
                }
            }
        });
        let legacy_meta = json!({
            "release": "0.3.0",
            "environment": {
                "workspace": "/tmp/ws",
                "roots": [],
                "home": null,
                "helper": "/tmp/maka",
                "locale": "en"
            },
            "identities": {},
            "endpoints": {},
            "native": [{
                "origin": ["00000000-0000-0000-0000-000000000001"],
                "consumer": ["00000000-0000-0000-0000-000000000001"],
                "provider": ["00000000-0000-0000-0000-000000000002"],
                "export": "skills",
                "methods": ["search"],
                "recovery": false
            }]
        });
        let legacy_pkg = Package::new(BTreeMap::from([
            (
                "maka.extension.json".to_owned(),
                serde_json::to_vec(&baseline_manifest).unwrap(),
            ),
            (
                BASELINE_METADATA_PATH.to_owned(),
                serde_json::to_vec(&legacy_meta).unwrap(),
            ),
        ]))
        .unwrap();
        let old_rev = legacy_pkg.digest().to_owned();
        let deployment = Uuid::new_v4();
        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "base": {
                        "package": legacy_pkg.application_ref(),
                        "parameters": {},
                        "overrides": []
                    },
                    "instances": {}
                }))
                .unwrap(),
                vec![],
                vec![legacy_pkg.clone()],
            )
            .await
            .unwrap();
        store
            .select_committed_application_launch(
                source,
                json!({
                    "kind": "public_host",
                    "endpoints": {
                        "agent": {
                            "consumer": ["00000000-0000-0000-0000-000000000001"],
                            "import": "agent",
                            "grant": { "methods": ["create"], "recovery": true }
                        }
                    },
                    "native": [{
                        "origin": ["00000000-0000-0000-0000-000000000001"],
                        "consumer": ["00000000-0000-0000-0000-000000000001"],
                        "provider": ["00000000-0000-0000-0000-000000000002"],
                        "export": "skills",
                        "methods": ["search"],
                        "recovery": false
                    }],
                    "productMethods": ["agent"]
                }),
            )
            .await
            .unwrap();

        let pending_json = json!({
            "expected_revision": 1,
            "input": {
                "base": {
                    "package": legacy_pkg.application_ref(),
                    "parameters": {},
                    "overrides": []
                },
                "instances": {}
            },
            "packages": [
                {
                    "maka.extension.json": STANDARD.encode(
                        serde_json::to_vec(&json!({
                            "schemaVersion": 1,
                            "id": "community.non-json-install-asset",
                            "displayName": "Community"
                        }))
                        .unwrap()
                    ),
                    "installation.json": STANDARD.encode(b"not valid json at all {{{")
                },
                {
                    "maka.extension.json": STANDARD.encode(serde_json::to_vec(&baseline_manifest).unwrap()),
                    "installation.json": STANDARD.encode(serde_json::to_vec(&legacy_meta).unwrap())
                }
            ]
        });
        store.drain().await;
        {
            let conn =
                rusqlite::Connection::open(root.canonical_path().join(crate::root::ROOT_DATABASE))
                    .unwrap();
            let pending_bytes = serde_json::to_vec(&pending_json).unwrap();
            conn.execute(
                "UPDATE application_launch SET pending = ?1 WHERE singleton = 1",
                params![pending_bytes],
            )
            .unwrap();
        }

        let upgraded = RootStore::open(root, ROOT_MIGRATIONS).await.unwrap();
        let launch = upgraded.application_launch().await.unwrap().unwrap();
        assert!(
            launch.configuration.get("native").is_none(),
            "v82 must strip native from application_launch.configuration"
        );
        assert!(launch.configuration.get("endpoints").is_some());
        assert_eq!(launch.configuration["productMethods"], json!(["agent"]));

        let loaded = upgraded
            .load_application(deployment)
            .await
            .unwrap()
            .unwrap();
        let new_rev = loaded
            .source()
            .input
            .base
            .as_ref()
            .unwrap()
            .package
            .revision
            .clone();
        assert_ne!(new_rev, old_rev);
        let base_pkg = loaded
            .packages()
            .iter()
            .find(|p| p.application_ref().id == BASELINE_ID)
            .unwrap();
        let meta: Value =
            serde_json::from_slice(base_pkg.file(BASELINE_METADATA_PATH).unwrap()).unwrap();
        assert!(
            meta.get("native").is_none(),
            "v82 must strip native from installation.json"
        );

        let pending_after: Value =
            serde_json::from_slice(launch.pending.as_ref().unwrap()).unwrap();
        assert_eq!(
            pending_after["input"]["base"]["package"]["revision"],
            json!(new_rev)
        );
        let community_b64 = pending_after["packages"][0][BASELINE_METADATA_PATH]
            .as_str()
            .unwrap();
        assert_eq!(
            STANDARD.decode(community_b64).unwrap(),
            b"not valid json at all {{{"
        );
        let pending_meta_b64 = pending_after["packages"][1][BASELINE_METADATA_PATH]
            .as_str()
            .unwrap();
        let pending_meta: Value =
            serde_json::from_slice(&STANDARD.decode(pending_meta_b64).unwrap()).unwrap();
        assert!(pending_meta.get("native").is_none());

        upgraded.drain().await;
    }
}
