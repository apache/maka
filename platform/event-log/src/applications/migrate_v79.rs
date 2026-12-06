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

//! Atomic forward migration (v79) upgrading persisted `UiContribution` kind
//! `"panel"` to `"stage"` in stored plugin manifests, recomputing affected
//! package digests across transitive compositions, and updating all references
//! in `application_packages`, `application_package_files`,
//! `application_source_packages`, `application_sources`, and any in-flight
//! `application_launch.pending` preparation.

use super::invalid;
use crate::StoreError;
use base64::{Engine, engine::general_purpose::STANDARD};
use maka_packages::{MANIFEST_FILE, Package};
use maka_plugin_core::{
    composition::Input,
    package::{PackageRef, PackageSelection},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

struct PackageEntry {
    id: String,
    orig_rev: String,
    current_rev: String,
    manifest: Value,
    changed: bool,
}

type PackageKey = (String, String);
type RevisionMap = BTreeMap<PackageKey, String>;

struct PackageFile {
    path: String,
    content_id: i64,
    bytes: Vec<u8>,
}

/// Upgrades all stored `"kind": "panel"` UI contributions to `"kind": "stage"`
/// inside the migration runner's atomic savepoint.
pub(crate) fn migrate_ui_contribution_panel_to_stage(c: &Connection) -> Result<(), StoreError> {
    let mut entries = load_stored_manifests(c)?;
    let pending: Option<Vec<u8>> = c
        .query_row(
            "SELECT pending FROM application_launch WHERE singleton = 1 AND pending IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .optional()?;

    if entries.is_empty() && pending.is_none() {
        return Ok(());
    }

    let mut rewritten: RevisionMap = BTreeMap::new();
    let mut non_manifest_files: BTreeMap<PackageKey, Vec<PackageFile>> = BTreeMap::new();

    if !entries.is_empty() {
        maka_plugin_core::with_validation_cache(|| -> Result<(), StoreError> {
            let max_passes = entries.len().saturating_add(2);
            for _ in 0..max_passes {
                let mut any_changed = false;
                for entry in &mut entries {
                    let mut mutated = rewrite_panel_contributions(&mut entry.manifest);
                    mutated |= rewrite_composition_refs(&mut entry.manifest, &rewritten);
                    if !mutated {
                        continue;
                    }
                    let key = (entry.id.clone(), entry.orig_rev.clone());
                    let extras = match non_manifest_files.entry(key) {
                        std::collections::btree_map::Entry::Occupied(occ) => occ.into_mut(),
                        std::collections::btree_map::Entry::Vacant(vac) => {
                            vac.insert(load_non_manifest_files(c, &entry.id, &entry.orig_rev)?)
                        }
                    };
                    let manifest_bytes = serde_json::to_vec(&entry.manifest)?;
                    let mut files = BTreeMap::new();
                    for file in extras.iter() {
                        files.insert(file.path.clone(), file.bytes.clone());
                    }
                    files.insert(MANIFEST_FILE.to_owned(), manifest_bytes);
                    let package = Package::new(files).map_err(|error| {
                        invalid(format!("invalid migrated package {}: {error}", entry.id))
                    })?;
                    if package.manifest().id != entry.id {
                        return Err(invalid(format!(
                            "migrated package id mismatch: expected {}, got {}",
                            entry.id,
                            package.manifest().id
                        )));
                    }
                    let new_rev = package.digest().to_owned();
                    if new_rev != entry.current_rev {
                        let prev_rev = std::mem::replace(&mut entry.current_rev, new_rev.clone());
                        rewritten.insert((entry.id.clone(), prev_rev), new_rev);
                        entry.changed = true;
                        any_changed = true;
                    }
                }
                if !any_changed {
                    break;
                }
            }
            Ok(())
        })?;
    }

    if !rewritten.is_empty() {
        persist_upgraded_packages(c, &entries, &non_manifest_files)?;
        rewrite_source_packages(c, &rewritten)?;
        rewrite_application_sources(c, &rewritten)?;
        delete_unreferenced_replaced_packages(c, &entries)?;
    }

    if let Some(pending_bytes) = pending {
        migrate_pending_launch(c, &pending_bytes, &rewritten)?;
    }

    Ok(())
}

fn load_stored_manifests(c: &Connection) -> Result<Vec<PackageEntry>, StoreError> {
    let mut stmt = c.prepare(
        "SELECT f.id, f.revision, maka_content_bytes(c.payload, c.encoding)
         FROM application_package_files f
         JOIN contents c ON c.id = f.content_id
         WHERE f.path = ?1
         ORDER BY f.id, f.revision",
    )?;
    let mut rows = stmt.query(params![MANIFEST_FILE])?;
    let mut entries = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let revision: String = row.get(1)?;
        let bytes: Vec<u8> = row.get(2)?;
        let manifest: Value = serde_json::from_slice(&bytes)?;
        entries.push(PackageEntry {
            id,
            orig_rev: revision.clone(),
            current_rev: revision,
            manifest,
            changed: false,
        });
    }
    Ok(entries)
}

fn load_non_manifest_files(
    c: &Connection,
    id: &str,
    revision: &str,
) -> Result<Vec<PackageFile>, StoreError> {
    let mut stmt = c.prepare(
        "SELECT f.path, f.content_id, maka_content_bytes(c.payload, c.encoding)
         FROM application_package_files f
         JOIN contents c ON c.id = f.content_id
         WHERE f.id = ?1 AND f.revision = ?2 AND f.path <> ?3
         ORDER BY f.path",
    )?;
    let rows = stmt
        .query_map(params![id, revision, MANIFEST_FILE], |row| {
            Ok(PackageFile {
                path: row.get(0)?,
                content_id: row.get(1)?,
                bytes: row.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn resolve_revision<'a>(rewritten: &'a RevisionMap, id: &str, rev: &'a str) -> &'a str {
    let mut current = rev;
    let limit = rewritten.len();
    for _ in 0..limit {
        match rewritten.get(&(id.to_owned(), current.to_owned())) {
            Some(next) if next != current => current = next.as_str(),
            _ => break,
        }
    }
    current
}

fn rewrite_panel_contributions(manifest: &mut Value) -> bool {
    let Some(contributions) = manifest
        .get_mut("application")
        .and_then(Value::as_object_mut)
        .and_then(|app| app.get_mut("ui"))
        .and_then(Value::as_object_mut)
        .and_then(|ui| ui.get_mut("contributions"))
        .and_then(Value::as_object_mut)
    else {
        return false;
    };
    let mut changed = false;
    for contribution in contributions.values_mut() {
        let Some(obj) = contribution.as_object_mut() else {
            continue;
        };
        if obj.get("kind").and_then(Value::as_str) == Some("panel") {
            obj.insert("kind".to_owned(), Value::String("stage".to_owned()));
            changed = true;
        }
    }
    changed
}

fn rewrite_package_ref_value(value: &mut Value, rewritten: &RevisionMap) -> bool {
    let Some(obj) = value.as_object_mut() else {
        return false;
    };
    let (Some(id), Some(rev)) = (
        obj.get("id").and_then(Value::as_str),
        obj.get("revision").and_then(Value::as_str),
    ) else {
        return false;
    };
    let resolved = resolve_revision(rewritten, id, rev);
    if resolved == rev {
        return false;
    }
    obj.insert("revision".to_owned(), Value::String(resolved.to_owned()));
    true
}

fn rewrite_composition_refs(manifest: &mut Value, rewritten: &RevisionMap) -> bool {
    if rewritten.is_empty() {
        return false;
    }
    let Some(children) = manifest
        .get_mut("application")
        .and_then(Value::as_object_mut)
        .and_then(|app| app.get_mut("composition"))
        .and_then(Value::as_object_mut)
        .and_then(|comp| comp.get_mut("children"))
        .and_then(Value::as_object_mut)
    else {
        return false;
    };
    let mut changed = false;
    for child in children.values_mut() {
        let Some(child_obj) = child.as_object_mut() else {
            continue;
        };
        if let Some(pkg_sel) = child_obj.get_mut("package").and_then(Value::as_object_mut)
            && pkg_sel.get("source").and_then(Value::as_str) == Some("pinned")
            && let Some(pkg_ref) = pkg_sel.get_mut("package")
        {
            changed |= rewrite_package_ref_value(pkg_ref, rewritten);
        }
        if let Some(overrides) = child_obj.get_mut("overrides").and_then(Value::as_array_mut) {
            for patch in overrides {
                if let Some(pkg_ref) = patch.as_object_mut().and_then(|o| o.get_mut("package")) {
                    changed |= rewrite_package_ref_value(pkg_ref, rewritten);
                }
            }
        }
    }
    changed
}

fn persist_upgraded_packages(
    c: &Connection,
    entries: &[PackageEntry],
    non_manifest_files: &BTreeMap<PackageKey, Vec<PackageFile>>,
) -> Result<(), StoreError> {
    let mut exists_stmt = c.prepare(
        "SELECT EXISTS(SELECT 1 FROM application_packages WHERE id = ?1 AND revision = ?2)",
    )?;
    let mut insert_pkg =
        c.prepare("INSERT INTO application_packages(id, revision) VALUES (?1, ?2)")?;
    let mut insert_file = c.prepare(
        "INSERT INTO application_package_files(id, revision, path, content_id) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for entry in entries.iter().filter(|entry| entry.changed) {
        let exists: bool =
            exists_stmt.query_row(params![&entry.id, &entry.current_rev], |row| row.get(0))?;
        if exists {
            continue;
        }
        insert_pkg.execute(params![&entry.id, &entry.current_rev])?;
        let manifest_bytes = serde_json::to_vec(&entry.manifest)?;
        let digest = format!("sha256:{}", hex::encode(Sha256::digest(&manifest_bytes)));
        let manifest_content_id = crate::content::put(c, &digest, &manifest_bytes)?;
        insert_file.execute(params![
            &entry.id,
            &entry.current_rev,
            MANIFEST_FILE,
            manifest_content_id
        ])?;
        if let Some(extras) = non_manifest_files.get(&(entry.id.clone(), entry.orig_rev.clone())) {
            for file in extras {
                insert_file.execute(params![
                    &entry.id,
                    &entry.current_rev,
                    &file.path,
                    file.content_id
                ])?;
            }
        }
    }
    Ok(())
}

fn rewrite_source_packages(c: &Connection, rewritten: &RevisionMap) -> Result<(), StoreError> {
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
        let new_rev = resolve_revision(rewritten, &id, &old_rev);
        if new_rev == old_rev {
            continue;
        }
        insert_new.execute(params![&deployment, source_revision, &id, new_rev])?;
        delete_old.execute(params![&deployment, source_revision, &id, &old_rev])?;
    }
    Ok(())
}

fn rewrite_package_ref(reference: &mut PackageRef, rewritten: &RevisionMap) -> bool {
    let resolved = resolve_revision(rewritten, &reference.id, &reference.revision);
    if resolved == reference.revision {
        return false;
    }
    reference.revision = resolved.to_owned();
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

fn delete_unreferenced_replaced_packages(
    c: &Connection,
    entries: &[PackageEntry],
) -> Result<(), StoreError> {
    let mut delete_pkg = c.prepare(
        "DELETE FROM application_packages
         WHERE id = ?1 AND revision = ?2
           AND NOT EXISTS(
               SELECT 1 FROM application_source_packages s
               WHERE s.id = application_packages.id AND s.revision = application_packages.revision
           )",
    )?;
    for entry in entries.iter().filter(|entry| entry.changed) {
        if entry.orig_rev != entry.current_rev {
            delete_pkg.execute(params![&entry.id, &entry.orig_rev])?;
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
        struct PendingPkg {
            id: String,
            current_rev: String,
            manifest: Value,
            other_files: BTreeMap<String, Vec<u8>>,
            changed: bool,
        }
        let mut decoded = Vec::with_capacity(packages_val.len());
        for raw_pkg in packages_val.iter() {
            let Some(file_map) = raw_pkg.as_object() else {
                return Ok(());
            };
            let mut other_files = BTreeMap::new();
            let mut manifest_bytes = None;
            for (path, b64) in file_map {
                let Some(encoded) = b64.as_str() else {
                    return Ok(());
                };
                let bytes = STANDARD
                    .decode(encoded)
                    .map_err(|error| invalid(format!("invalid pending package base64: {error}")))?;
                if path == MANIFEST_FILE {
                    manifest_bytes = Some(bytes);
                } else {
                    other_files.insert(path.clone(), bytes);
                }
            }
            let Some(manifest_bytes) = manifest_bytes else {
                return Ok(());
            };
            let manifest: Value = serde_json::from_slice(&manifest_bytes)?;
            let Some(id) = manifest
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_owned)
            else {
                return Ok(());
            };
            let current_rev = maka_packages::content_digest(
                other_files
                    .iter()
                    .map(|(p, b)| (p.as_str(), b.as_slice()))
                    .chain(std::iter::once((MANIFEST_FILE, manifest_bytes.as_slice()))),
            );
            decoded.push(PendingPkg {
                id,
                current_rev,
                manifest,
                other_files,
                changed: false,
            });
        }

        maka_plugin_core::with_validation_cache(|| -> Result<(), StoreError> {
            let max_passes = decoded.len().saturating_add(2);
            for _ in 0..max_passes {
                let mut any_changed = false;
                for pkg in &mut decoded {
                    let mut mutated = rewrite_panel_contributions(&mut pkg.manifest);
                    mutated |= rewrite_composition_refs(&mut pkg.manifest, &combined_rewritten);
                    if !mutated {
                        continue;
                    }
                    let manifest_bytes = serde_json::to_vec(&pkg.manifest)?;
                    let mut files = pkg.other_files.clone();
                    files.insert(MANIFEST_FILE.to_owned(), manifest_bytes);
                    let checked = Package::new(files).map_err(|error| {
                        invalid(format!(
                            "invalid migrated pending package {}: {error}",
                            pkg.id
                        ))
                    })?;
                    let new_rev = checked.digest().to_owned();
                    if new_rev != pkg.current_rev {
                        let prev_rev = std::mem::replace(&mut pkg.current_rev, new_rev.clone());
                        combined_rewritten.insert((pkg.id.clone(), prev_rev), new_rev);
                        pkg.changed = true;
                        any_changed = true;
                    }
                }
                if !any_changed {
                    break;
                }
            }
            Ok(())
        })?;

        for (raw_pkg, pkg) in packages_val.iter_mut().zip(decoded.iter()) {
            if !pkg.changed {
                continue;
            }
            let manifest_bytes = serde_json::to_vec(&pkg.manifest)?;
            if let Some(file_map) = raw_pkg.as_object_mut() {
                file_map.insert(
                    MANIFEST_FILE.to_owned(),
                    Value::String(STANDARD.encode(manifest_bytes)),
                );
                changed = true;
            }
        }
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
    use crate::root::{ROOT_DATABASE, RootNamespaces, RootOwner};
    use crate::root_store::RootStore;
    use maka_plugin_core::package::UiContribution;
    use serde_json::json;
    use std::sync::Arc;
    use tempfile::tempdir;
    use uuid::Uuid;

    fn insert_raw_package(c: &Connection, id: &str, files: &BTreeMap<String, Vec<u8>>) -> String {
        let revision = maka_packages::content_digest(
            files
                .iter()
                .map(|(path, bytes)| (path.as_str(), bytes.as_slice())),
        );
        c.execute(
            "INSERT INTO application_packages(id, revision) VALUES (?1, ?2)",
            params![id, &revision],
        )
        .unwrap();
        for (path, bytes) in files {
            let digest = format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
            let content_id = crate::content::put(c, &digest, bytes).unwrap();
            c.execute(
                "INSERT INTO application_package_files(id, revision, path, content_id)
                 VALUES (?1, ?2, ?3, ?4)",
                params![id, &revision, path, content_id],
            )
            .unwrap();
        }
        revision
    }

    #[tokio::test]
    async fn migrates_legacy_panel_manifests_and_transitive_compositions_in_place() {
        let dir = tempdir().unwrap();
        let namespaces = RootNamespaces {
            ownership: dir.path().join("owners"),
            control: dir.path().join("control"),
        };
        let root_path = dir.path().join("root");

        // Initialize a Root up to v77 (all ROOT_MIGRATIONS before v79).
        let pre_v79: Vec<_> = crate::schema::ROOT_MIGRATIONS
            .iter()
            .filter(|m| m.version < 79)
            .copied()
            .collect();
        let deployment = Uuid::new_v4();
        let leaf_js = b"export default function mount() { return null; }".to_vec();
        let db_path = root_path.join(ROOT_DATABASE);

        let (old_leaf_rev, old_comp_rev, old_js_content_id) = {
            let owner = Arc::new(RootOwner::create(&root_path, &namespaces).unwrap());
            let store = RootStore::open(owner, &pre_v79).await.unwrap();
            store.close().await.unwrap();

            let conn = Connection::open(&db_path).unwrap();
            crate::content::register_sql_functions(&conn).unwrap();

            // 1. Legacy UI package with "kind": "panel" contribution + JS module file.
            let leaf_manifest = json!({
                "schemaVersion": 1,
                "id": "example.legacy.panel",
                "displayName": "Legacy Panel",
                "application": {
                    "ui": {
                        "module": "ui.mjs",
                        "configuration": { "type": "object" },
                        "imports": {},
                        "contributions": {
                            "inspector": {
                                "kind": "panel",
                                "title": { "fallback": "Inspector" }
                            }
                        }
                    }
                }
            });
            let leaf_files = BTreeMap::from([
                (
                    MANIFEST_FILE.to_owned(),
                    serde_json::to_vec(&leaf_manifest).unwrap(),
                ),
                ("ui.mjs".to_owned(), leaf_js.clone()),
            ]);
            let old_leaf_rev = insert_raw_package(&conn, "example.legacy.panel", &leaf_files);
            let old_js_content_id: i64 = conn
                .query_row(
                    "SELECT content_id FROM application_package_files
                     WHERE id = ?1 AND revision = ?2 AND path = 'ui.mjs'",
                    params!["example.legacy.panel", &old_leaf_rev],
                    |row| row.get(0),
                )
                .unwrap();

            // 2. Composition package pinning the legacy UI package by old digest.
            let comp_manifest = json!({
                "schemaVersion": 1,
                "id": "example.legacy.baseline",
                "displayName": "Baseline",
                "application": {
                    "composition": {
                        "children": {
                            "panel_ui": {
                                "key": Uuid::new_v4().to_string(),
                                "package": {
                                    "source": "pinned",
                                    "package": {
                                        "id": "example.legacy.panel",
                                        "revision": old_leaf_rev
                                    }
                                },
                                "usePackage": "ui",
                                "configuration": { "values": {}, "parameters": {} },
                                "parameters": { "values": {}, "parameters": {} },
                                "bindings": {},
                                "disabled": false,
                                "overrides": []
                            }
                        }
                    }
                }
            });
            let comp_files = BTreeMap::from([(
                MANIFEST_FILE.to_owned(),
                serde_json::to_vec(&comp_manifest).unwrap(),
            )]);
            let old_comp_rev = insert_raw_package(&conn, "example.legacy.baseline", &comp_files);

            // 3. Deployment source pinning the baseline composition + override referencing the leaf.
            let input = json!({
                "base": {
                    "package": {
                        "id": "example.legacy.baseline",
                        "revision": old_comp_rev
                    },
                    "parameters": {},
                    "overrides": [
                        {
                            "path": ["panel_ui"],
                            "package": {
                                "id": "example.legacy.panel",
                                "revision": old_leaf_rev
                            }
                        }
                    ]
                },
                "instances": {}
            });
            conn.execute(
                "INSERT INTO application_sources(deployment, revision, input_json, remote_exports_json)
                 VALUES (?1, 1, ?2, '[]')",
                params![deployment.to_string(), serde_json::to_string(&input).unwrap()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO application_deployments(id, revision) VALUES (?1, 1)",
                params![deployment.to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO application_source_packages(deployment, source_revision, id, revision)
                 VALUES (?1, 1, 'example.legacy.panel', ?2), (?1, 1, 'example.legacy.baseline', ?3)",
                params![deployment.to_string(), &old_leaf_rev, &old_comp_rev],
            )
            .unwrap();

            // 4. Also seed an in-flight application_launch.pending preparation referencing the same legacy packages.
            let pending = json!({
                "expected_revision": 1,
                "input": input,
                "packages": [
                    {
                        "maka.extension.json": STANDARD.encode(leaf_files[MANIFEST_FILE].as_slice()),
                        "ui.mjs": STANDARD.encode(&leaf_js)
                    },
                    {
                        "maka.extension.json": STANDARD.encode(comp_files[MANIFEST_FILE].as_slice())
                    }
                ]
            });
            conn.execute(
                "INSERT INTO application_launch(singleton, deployment, configuration, pending)
                 VALUES (1, ?1, '{}', ?2)",
                params![
                    deployment.to_string(),
                    serde_json::to_vec(&pending).unwrap()
                ],
            )
            .unwrap();

            (old_leaf_rev, old_comp_rev, old_js_content_id)
        };

        // Reopen with full ROOT_MIGRATIONS (applies v79).
        let owner = Arc::new(RootOwner::open(&root_path, &namespaces).unwrap());
        let upgraded = RootStore::open(owner, crate::schema::ROOT_MIGRATIONS)
            .await
            .unwrap();
        let loaded = upgraded
            .load_application(deployment)
            .await
            .expect("migrated deployment must load cleanly")
            .expect("deployment must exist");

        let leaf_pkg = loaded
            .packages()
            .iter()
            .find(|pkg| pkg.manifest().id == "example.legacy.panel")
            .expect("migrated leaf package present");
        let comp_pkg = loaded
            .packages()
            .iter()
            .find(|pkg| pkg.manifest().id == "example.legacy.baseline")
            .expect("migrated composition package present");

        assert_ne!(leaf_pkg.digest(), old_leaf_rev);
        assert_ne!(comp_pkg.digest(), old_comp_rev);
        assert_eq!(leaf_pkg.file("ui.mjs"), Some(leaf_js.as_slice()));

        let ui = leaf_pkg
            .manifest()
            .application
            .as_ref()
            .unwrap()
            .ui
            .as_ref()
            .unwrap();
        assert!(matches!(
            ui.contributions.get("inspector"),
            Some(UiContribution::Stage { title, .. }) if title.fallback == "Inspector"
        ));

        let base = loaded.source().input.base.as_ref().unwrap();
        assert_eq!(base.package.revision, comp_pkg.digest());
        assert_eq!(
            base.overrides[0].package.as_ref().unwrap().revision,
            leaf_pkg.digest()
        );

        // Verify pending launch blob was upgraded too and matches the new revisions.
        let launch = upgraded.application_launch().await.unwrap().unwrap();
        let pending_val: Value = serde_json::from_slice(launch.pending.as_ref().unwrap()).unwrap();
        assert_eq!(
            pending_val
                .pointer("/input/base/package/revision")
                .and_then(Value::as_str),
            Some(comp_pkg.digest())
        );
        assert_eq!(
            pending_val
                .pointer("/input/base/overrides/0/package/revision")
                .and_then(Value::as_str),
            Some(leaf_pkg.digest())
        );
        let pending_leaf_b64 = pending_val["packages"][0][MANIFEST_FILE].as_str().unwrap();
        let pending_leaf_manifest: Value =
            serde_json::from_slice(&STANDARD.decode(pending_leaf_b64).unwrap()).unwrap();
        assert_eq!(
            pending_leaf_manifest
                .pointer("/application/ui/contributions/inspector/kind")
                .and_then(Value::as_str),
            Some("stage")
        );

        // Verify old unreferenced package rows are gone and unchanged JS content_id was reused.
        upgraded.close().await.unwrap();
        let conn = Connection::open(&db_path).unwrap();
        let old_rows: i64 = conn
            .query_row(
                "SELECT count(*) FROM application_packages WHERE revision IN (?1, ?2)",
                params![&old_leaf_rev, &old_comp_rev],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(old_rows, 0);
        let reused_js_content_id: i64 = conn
            .query_row(
                "SELECT content_id FROM application_package_files
                 WHERE id = 'example.legacy.panel' AND revision = ?1 AND path = 'ui.mjs'",
                params![leaf_pkg.digest()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(reused_js_content_id, old_js_content_id);
    }
}
