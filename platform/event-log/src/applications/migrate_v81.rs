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

//! Atomic forward migration (v81) backfilling the built-in `"notes"` Host
//! endpoint into `application_launch.configuration` for product-managed Roots
//! that already upgraded to a `maka.product.installation` baseline containing
//! `notes` before `publication::rebase` began admitting new first-party
//! product endpoints.

use crate::StoreError;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::collections::BTreeSet;

const BASELINE_ID: &str = "maka.product.installation";
const BASELINE_METADATA_PATH: &str = "installation.json";
const NOTES_ENDPOINT: &str = "notes";

pub(crate) fn migrate_publish_notes_endpoint(c: &Connection) -> Result<(), StoreError> {
    let Some((deployment, config_raw)) = c
        .query_row(
            "SELECT deployment, configuration FROM application_launch WHERE singleton = 1",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?
    else {
        return Ok(());
    };

    let mut config: Value = serde_json::from_str(&config_raw)?;
    let Some(obj) = config.as_object_mut() else {
        return Ok(());
    };
    if obj.get("kind").and_then(Value::as_str) != Some("public_host") {
        return Ok(());
    }
    let has_product_methods = obj
        .get("productMethods")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty());
    if !has_product_methods {
        return Ok(());
    }
    let Some(endpoints) = obj.get("endpoints").and_then(Value::as_object) else {
        return Ok(());
    };
    if endpoints.contains_key(NOTES_ENDPOINT) {
        return Ok(());
    }

    let Some(input_raw) = c
        .query_row(
            "SELECT s.input_json
             FROM application_deployments d
             JOIN application_sources s
               ON s.deployment = d.id AND s.revision = d.revision
             WHERE d.id = ?1",
            params![&deployment],
            |row| row.get::<_, String>(0),
        )
        .optional()?
    else {
        return Ok(());
    };

    let input: Value = serde_json::from_str(&input_raw)?;
    let Some(base) = input.get("base") else {
        return Ok(());
    };
    if base.pointer("/package/id").and_then(Value::as_str) != Some(BASELINE_ID) {
        return Ok(());
    }
    let Some(base_rev) = base.pointer("/package/revision").and_then(Value::as_str) else {
        return Ok(());
    };

    // Respect explicit baseline overrides that remove, disable, replace, or
    // rebind/unbind notes or gateway so backfilling never violates refresh_from_plan.
    if let Some(overrides) = base.get("overrides").and_then(Value::as_array) {
        let customized = overrides.iter().any(|patch| {
            let Some(slot) = patch
                .get("path")
                .and_then(Value::as_array)
                .filter(|path| path.len() == 1)
                .and_then(|path| path[0].as_str())
            else {
                return false;
            };
            if !matches!(slot, NOTES_ENDPOINT | "gateway") {
                return false;
            }
            if patch.get("remove").and_then(Value::as_bool) == Some(true)
                || patch.get("disabled").and_then(Value::as_bool) == Some(true)
                || patch.get("package").is_some_and(|v| !v.is_null())
                || patch.get("usePackage").is_some_and(|v| !v.is_null())
            {
                return true;
            }
            slot == "gateway"
                && patch
                    .get("bindings")
                    .and_then(Value::as_object)
                    .is_some_and(|bindings| bindings.contains_key(NOTES_ENDPOINT))
        });
        if customized {
            return Ok(());
        }
    }

    let Some(meta_bytes) = c
        .query_row(
            "SELECT maka_content_bytes(c.payload, c.encoding)
             FROM application_package_files f
             JOIN contents c ON c.id = f.content_id
             WHERE f.id = ?1 AND f.revision = ?2 AND f.path = ?3",
            params![BASELINE_ID, base_rev, BASELINE_METADATA_PATH],
            |row| row.get::<_, Vec<u8>>(0),
        )
        .optional()?
    else {
        return Ok(());
    };

    let metadata: Value = serde_json::from_slice(&meta_bytes)?;
    let Some(notes_endpoint) = metadata
        .pointer("/endpoints/notes")
        .filter(|value| value.is_object())
        .cloned()
    else {
        return Ok(());
    };

    obj.get_mut("endpoints")
        .and_then(Value::as_object_mut)
        .expect("endpoints object verified above")
        .insert(NOTES_ENDPOINT.to_owned(), notes_endpoint);

    if let Some(methods) = obj.get_mut("productMethods").and_then(Value::as_array_mut) {
        let mut names: BTreeSet<String> = methods
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        names.insert(NOTES_ENDPOINT.to_owned());
        *methods = names.into_iter().map(Value::String).collect();
    }

    let updated = serde_json::to_string(&config)?;
    c.execute(
        "UPDATE application_launch SET configuration = ?1 WHERE singleton = 1",
        params![updated],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::root::{ROOT_DATABASE, RootNamespaces, RootOwner};
    use crate::root_store::RootStore;
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use std::sync::Arc;
    use tempfile::tempdir;
    use uuid::Uuid;

    fn up_to_v81() -> Vec<crate::migration::Migration> {
        crate::schema::ROOT_MIGRATIONS
            .iter()
            .filter(|m| m.version <= 81)
            .copied()
            .collect()
    }

    async fn setup_pre_v81_root(
        launch_config: Value,
        input: Value,
        baseline_rev: &str,
        installation_json: Value,
    ) -> (tempfile::TempDir, RootNamespaces, std::path::PathBuf) {
        let dir = tempdir().unwrap();
        let namespaces = RootNamespaces {
            ownership: dir.path().join("owners"),
            control: dir.path().join("control"),
        };
        let root_path = dir.path().join("root");
        let pre_v81: Vec<_> = crate::schema::ROOT_MIGRATIONS
            .iter()
            .filter(|m| m.version < 81)
            .copied()
            .collect();
        let owner = Arc::new(RootOwner::create(&root_path, &namespaces).unwrap());
        let store = RootStore::open(owner, &pre_v81).await.unwrap();
        store.close().await.unwrap();

        let deployment = Uuid::new_v4().to_string();
        let conn = Connection::open(root_path.join(ROOT_DATABASE)).unwrap();
        crate::content::register_sql_functions(&conn).unwrap();

        let meta_bytes = serde_json::to_vec(&installation_json).unwrap();
        let digest = format!("sha256:{}", hex::encode(Sha256::digest(&meta_bytes)));
        let content_id = crate::content::put(&conn, &digest, &meta_bytes).unwrap();
        conn.execute(
            "INSERT INTO application_packages(id, revision) VALUES (?1, ?2)",
            params![BASELINE_ID, baseline_rev],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO application_package_files(id, revision, path, content_id)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                BASELINE_ID,
                baseline_rev,
                BASELINE_METADATA_PATH,
                content_id
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO application_sources(deployment, revision, input_json, remote_exports_json)
             VALUES (?1, 1, ?2, '[]')",
            params![&deployment, serde_json::to_string(&input).unwrap()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO application_deployments(id, revision) VALUES (?1, 1)",
            params![&deployment],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO application_source_packages(deployment, source_revision, id, revision)
             VALUES (?1, 1, ?2, ?3)",
            params![&deployment, BASELINE_ID, baseline_rev],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO application_launch(singleton, deployment, configuration, pending)
             VALUES (1, ?1, ?2, NULL)",
            params![&deployment, serde_json::to_string(&launch_config).unwrap()],
        )
        .unwrap();

        (dir, namespaces, root_path)
    }

    #[tokio::test]
    async fn backfills_missing_notes_endpoint_on_upgraded_product_host() {
        let base_rev = format!("sha256-{}", "a".repeat(64));
        let notes_ep = json!({
            "consumer": ["00000000-0000-0000-0000-000000000001"],
            "import": "notes",
            "grant": { "methods": ["list", "read", "create"], "recovery": true }
        });
        let (_dir, namespaces, root_path) = setup_pre_v81_root(
            json!({
                "kind": "public_host",
                "endpoints": {
                    "agent": {
                        "consumer": ["00000000-0000-0000-0000-000000000001"],
                        "import": "agent",
                        "grant": { "methods": ["list"], "recovery": true }
                    }
                },
                "productMethods": ["agent", "settings"],
                "native": []
            }),
            json!({
                "base": {
                    "package": { "id": BASELINE_ID, "revision": &base_rev },
                    "parameters": {},
                    "overrides": []
                },
                "instances": {}
            }),
            &base_rev,
            json!({ "endpoints": { "notes": notes_ep } }),
        )
        .await;

        let owner = Arc::new(RootOwner::open(&root_path, &namespaces).unwrap());
        let store = RootStore::open(owner, &up_to_v81())
            .await
            .unwrap();
        let launch = store.application_launch().await.unwrap().unwrap();
        assert_eq!(launch.configuration["endpoints"]["notes"], notes_ep);
        assert_eq!(
            launch.configuration["productMethods"],
            json!(["agent", "notes", "settings"])
        );
        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn skips_generic_hosts_and_removed_notes_overrides() {
        let base_rev = format!("sha256-{}", "b".repeat(64));
        let notes_ep = json!({
            "consumer": ["00000000-0000-0000-0000-000000000001"],
            "import": "notes",
            "grant": { "methods": ["list"], "recovery": true }
        });

        // 1. Explicit generic Host (empty productMethods) stays untouched.
        let (_dir1, ns1, root1) = setup_pre_v81_root(
            json!({
                "kind": "public_host",
                "endpoints": {},
                "productMethods": [],
                "native": []
            }),
            json!({
                "base": {
                    "package": { "id": BASELINE_ID, "revision": &base_rev },
                    "parameters": {},
                    "overrides": []
                },
                "instances": {}
            }),
            &base_rev,
            json!({ "endpoints": { "notes": notes_ep } }),
        )
        .await;
        let owner1 = Arc::new(RootOwner::open(&root1, &ns1).unwrap());
        let store1 = RootStore::open(owner1, &up_to_v81())
            .await
            .unwrap();
        let launch1 = store1.application_launch().await.unwrap().unwrap();
        assert!(launch1.configuration["endpoints"].get("notes").is_none());
        store1.close().await.unwrap();

        // 2. Product Host with explicit override removing notes stays untouched.
        let (_dir2, ns2, root2) = setup_pre_v81_root(
            json!({
                "kind": "public_host",
                "endpoints": {},
                "productMethods": ["agent"],
                "native": []
            }),
            json!({
                "base": {
                    "package": { "id": BASELINE_ID, "revision": &base_rev },
                    "parameters": {},
                    "overrides": [{ "path": ["notes"], "remove": true }]
                },
                "instances": {}
            }),
            &base_rev,
            json!({ "endpoints": { "notes": notes_ep } }),
        )
        .await;
        let owner2 = Arc::new(RootOwner::open(&root2, &ns2).unwrap());
        let store2 = RootStore::open(owner2, &up_to_v81())
            .await
            .unwrap();
        let launch2 = store2.application_launch().await.unwrap().unwrap();
        assert!(launch2.configuration["endpoints"].get("notes").is_none());
        store2.close().await.unwrap();

        // 3. Product Host with gateway.bindings.notes unbound stays untouched.
        let (_dir3, ns3, root3) = setup_pre_v81_root(
            json!({
                "kind": "public_host",
                "endpoints": {},
                "productMethods": ["agent"],
                "native": []
            }),
            json!({
                "base": {
                    "package": { "id": BASELINE_ID, "revision": &base_rev },
                    "parameters": {},
                    "overrides": [{ "path": ["gateway"], "bindings": { "notes": [] } }]
                },
                "instances": {}
            }),
            &base_rev,
            json!({ "endpoints": { "notes": notes_ep } }),
        )
        .await;
        let owner3 = Arc::new(RootOwner::open(&root3, &ns3).unwrap());
        let store3 = RootStore::open(owner3, &up_to_v81())
            .await
            .unwrap();
        let launch3 = store3.application_launch().await.unwrap().unwrap();
        assert!(launch3.configuration["endpoints"].get("notes").is_none());
        store3.close().await.unwrap();

        // 4. Product Host with notes disabled stays untouched.
        let (_dir4, ns4, root4) = setup_pre_v81_root(
            json!({
                "kind": "public_host",
                "endpoints": {},
                "productMethods": ["agent"],
                "native": []
            }),
            json!({
                "base": {
                    "package": { "id": BASELINE_ID, "revision": &base_rev },
                    "parameters": {},
                    "overrides": [{ "path": ["notes"], "disabled": true }]
                },
                "instances": {}
            }),
            &base_rev,
            json!({ "endpoints": { "notes": notes_ep } }),
        )
        .await;
        let owner4 = Arc::new(RootOwner::open(&root4, &ns4).unwrap());
        let store4 = RootStore::open(owner4, &up_to_v81())
            .await
            .unwrap();
        let launch4 = store4.application_launch().await.unwrap().unwrap();
        assert!(launch4.configuration["endpoints"].get("notes").is_none());
        store4.close().await.unwrap();
    }
}
