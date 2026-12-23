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
use maka_event_log::{
    ROOT_MIGRATIONS,
    root::{RootNamespaces, RootOwner, private_directory},
    root_store::RootStore,
};
use maka_plugin_core::{
    composition::{Input, RootComposition, Template},
    deployment::management::{DeploymentInstances, ManagedInstancesPage},
};
use serde_json::json;
use uuid::Uuid;

fn backend_contract() -> Value {
    json!({
        "name": "test.upgrade.Backend",
        "version": 1,
        "transport": "remote",
        "interface": {
            "kind": "service",
            "methods": {
                "ping": {
                    "mode": "query",
                    "input": { "type": "object" },
                    "output": { "type": "object" },
                    "resources": {}
                }
            }
        }
    })
}

fn backend_package() -> Package {
    custom_host_package(
        "maka.builtin.backend",
        "1.0.0",
        json!({
            "type": "object",
            "properties": {
                "note": { "type": "string", "default": "init" }
            },
            "additionalProperties": false
        }),
        json!({}),
        json!({
            "backend": { "contract": backend_contract(), "availability": "required" }
        }),
    )
}

fn custom_host_package(
    id: &str,
    version: &str,
    configuration_schema: Value,
    host_imports: Value,
    host_exports: Value,
) -> Package {
    Package::new(BTreeMap::from([
        (
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": id,
                "version": version,
                "displayName": "Custom Plugin",
                "application": {
                    "host": {
                        "implementation": { "kind": "javascript", "module": "host.js", "realm": "dedicated" },
                        "configuration": configuration_schema,
                        "imports": host_imports,
                        "exports": host_exports
                    }
                }
            }))
            .unwrap(),
        ),
        (
            "host.js".into(),
            format!("export const version = {version:?};").into_bytes(),
        ),
    ]))
    .unwrap()
}

fn demo_package(
    id: &str,
    version: &str,
    include_host: bool,
    include_legacy_import: bool,
    ui_body: &str,
) -> Package {
    let mut host_imports = serde_json::Map::new();
    host_imports.insert(
        "backend".into(),
        json!({ "contract": backend_contract(), "cardinality": { "kind": "one" } }),
    );
    if include_legacy_import {
        host_imports.insert(
            "legacy".into(),
            json!({ "contract": backend_contract(), "cardinality": { "kind": "optional" } }),
        );
    }

    let mut app = serde_json::Map::new();
    if include_host {
        app.insert(
            "host".into(),
            json!({
                "implementation": { "kind": "javascript", "module": "host.js", "realm": "dedicated" },
                "configuration": {
                    "type": "object",
                    "properties": {
                        "label": { "type": "string", "default": "default-label" },
                        "count": { "type": "integer", "default": 1 }
                    },
                    "additionalProperties": false
                },
                "imports": Value::Object(host_imports),
                "exports": {}
            }),
        );
    }
    app.insert(
        "ui".into(),
        json!({
            "module": "ui.js",
            "configuration": {
                "type": "object",
                "properties": {
                    "theme": { "type": "string", "default": "auto" }
                },
                "additionalProperties": false
            },
            "imports": {},
            "contributions": {}
        }),
    );

    let mut files = BTreeMap::new();
    files.insert(
        "maka.extension.json".into(),
        serde_json::to_vec(&json!({
            "schemaVersion": 1,
            "id": id,
            "version": version,
            "displayName": "Demo Plugin",
            "application": Value::Object(app)
        }))
        .unwrap(),
    );
    files.insert("ui.js".into(), ui_body.as_bytes().to_vec());
    if include_host {
        files.insert(
            "host.js".into(),
            format!("export const version = {version:?};").into_bytes(),
        );
    }
    Package::new(files).unwrap()
}

fn composition_package(id: &str, children: BTreeMap<String, Node>) -> Package {
    let template = Template {
        ui: None,
        parameters: BTreeMap::new(),
        imports: BTreeMap::new(),
        exports: BTreeMap::new(),
        children,
    };
    Package::new(BTreeMap::from([(
        "maka.extension.json".into(),
        serde_json::to_vec(&json!({
            "schemaVersion": 1,
            "id": id,
            "version": "1.0.0",
            "displayName": id,
            "application": { "composition": template }
        }))
        .unwrap(),
    )]))
    .unwrap()
}

fn default_node(package: &Package, use_package: PackageUse) -> Node {
    Node {
        key: Uuid::new_v4(),
        package: package.application_ref().into(),
        use_package,
        configuration: Values::default(),
        parameters: Values::default(),
        bindings: BTreeMap::new(),
        disabled: false,
        overrides: vec![],
    }
}

async fn open_test_store() -> (tempfile::TempDir, Arc<RootStore>) {
    let dir = tempfile::tempdir().unwrap();
    private_directory(dir.path()).unwrap();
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
    let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
    (dir, store)
}

async fn commit_manager(store: Arc<RootStore>, input: Input, packages: Vec<Package>) -> Manager {
    let source = store
        .commit_application(Uuid::new_v4(), 0, input, vec![], packages)
        .await
        .unwrap();
    Manager {
        source,
        store,
        writes: Arc::new(tokio::sync::Mutex::new(())),
        read_cache: Arc::new(ReadCache::default()),
    }
}

async fn install_pkg(manager: &Manager, pkg: Package) -> (PackageRef, u64) {
    let reference = pkg.application_ref();
    let meta = manager.metadata().await.unwrap();
    let installed = manager
        .install_package(meta.source.reference.revision, pkg, meta)
        .await
        .unwrap();
    assert_eq!(installed["status"], json!("committed"), "{installed}");
    let rev = installed["value"]["source"]["revision"].as_u64().unwrap();
    (reference, rev)
}

async fn setup_manager_with_baseline() -> (tempfile::TempDir, Manager, Package, Package, Uuid, Uuid)
{
    let (dir, store) = open_test_store().await;
    let backend = backend_package();
    let demo_v1 = demo_package("community.demo", "0.2.0", true, true, "export default 1;");
    let baseline = composition_package(
        "maka.product.installation",
        BTreeMap::from([("backend".into(), default_node(&backend, PackageUse::Host))]),
    );

    let mut host_node = default_node(&demo_v1, PackageUse::Host);
    host_node.configuration.values = BTreeMap::from([
        ("label".into(), json!("my-custom-label")),
        ("count".into(), json!(42)),
    ]);
    host_node.bindings = BTreeMap::from([
        (
            "backend".into(),
            vec![Target::Instance {
                path: vec!["backend".into()],
                export: "backend".into(),
            }],
        ),
        (
            "legacy".into(),
            vec![Target::Instance {
                path: vec!["backend".into()],
                export: "backend".into(),
            }],
        ),
    ]);
    let host_key = host_node.key;

    let mut ui_node = default_node(&demo_v1, PackageUse::Ui);
    ui_node.configuration.values = BTreeMap::from([("theme".into(), json!("dark"))]);
    ui_node.disabled = true;
    let ui_key = ui_node.key;

    let input = Input {
        base: Some(RootComposition {
            package: baseline.application_ref(),
            parameters: BTreeMap::new(),
            overrides: vec![],
            ui: None,
        }),
        instances: BTreeMap::from([
            ("community-acme--demo".into(), host_node),
            ("community-acme--demo-ui".into(), ui_node),
        ]),
        ui: None,
    };
    let manager = commit_manager(
        store,
        input,
        vec![baseline, backend.clone(), demo_v1.clone()],
    )
    .await;
    (dir, manager, backend, demo_v1, host_key, ui_key)
}

async fn list_instances(manager: &Manager) -> ManagedInstancesPage {
    serde_json::from_value(
        manager
            .instances(serde_json::to_value(DeploymentInstances::Start {}).unwrap())
            .await
            .unwrap(),
    )
    .unwrap()
}

fn instance_by_name<'a>(
    page: &'a ManagedInstancesPage,
    name: &str,
) -> &'a maka_plugin_core::deployment::management::ManagedInstance {
    page.instances
        .iter()
        .find(|item| item.path == [name])
        .unwrap()
}

#[tokio::test]
async fn in_place_package_upgrade_preserves_key_enabled_configuration_and_bindings() {
    let (_dir, manager, _backend, _demo_v1, host_key, ui_key) = setup_manager_with_baseline().await;

    let before = list_instances(&manager).await;
    let backend_before = instance_by_name(&before, "backend");
    let host_before = instance_by_name(&before, "community-acme--demo");
    let ui_before = instance_by_name(&before, "community-acme--demo-ui");

    assert!(!backend_before.removable);
    assert_eq!(backend_before.version.as_deref(), Some("1.0.0"));
    assert!(host_before.removable);
    assert!(ui_before.removable);
    assert_eq!(host_before.version.as_deref(), Some("0.2.0"));
    assert_eq!(ui_before.version.as_deref(), Some("0.2.0"));
    assert_eq!(host_before.instance.0, vec![host_key]);
    assert_eq!(ui_before.instance.0, vec![ui_key]);
    assert!(!host_before.disabled);
    assert!(ui_before.disabled);

    let (v2_ref, rev_after_install) = install_pkg(
        &manager,
        demo_package("community.demo", "0.3.0", true, false, "export default 2;"),
    )
    .await;

    let edited = manager
        .edit_composition(json!({
            "expectedRevision": rev_after_install,
            "edits": [
                { "kind": "update", "name": "community-acme--demo", "package": v2_ref },
                { "kind": "update", "name": "community-acme--demo-ui", "package": v2_ref }
            ]
        }))
        .await
        .unwrap();
    assert_eq!(edited["status"], json!("committed"), "{edited}");

    let after = list_instances(&manager).await;
    let host_after = instance_by_name(&after, "community-acme--demo");
    let ui_after = instance_by_name(&after, "community-acme--demo-ui");

    assert_eq!(host_after.instance, host_before.instance);
    assert_eq!(ui_after.instance, ui_before.instance);
    assert_eq!(host_after.package, v2_ref);
    assert_eq!(ui_after.package, v2_ref);
    assert_eq!(host_after.version.as_deref(), Some("0.3.0"));
    assert_eq!(ui_after.version.as_deref(), Some("0.3.0"));
    assert!(!host_after.disabled);
    assert!(ui_after.disabled);

    let loaded = manager.source_at(Some(after.source)).await.unwrap();
    let host_node = loaded
        .source()
        .input
        .instances
        .get("community-acme--demo")
        .unwrap();
    let ui_node = loaded
        .source()
        .input
        .instances
        .get("community-acme--demo-ui")
        .unwrap();
    assert_eq!(host_node.key, host_key);
    assert_eq!(
        host_node.configuration.values.get("label"),
        Some(&json!("my-custom-label"))
    );
    assert_eq!(
        host_node.configuration.values.get("count"),
        Some(&json!(42))
    );
    assert!(host_node.bindings.contains_key("backend"));
    assert!(!host_node.bindings.contains_key("legacy"));
    assert_eq!(ui_node.key, ui_key);
    assert_eq!(
        ui_node.configuration.values.get("theme"),
        Some(&json!("dark"))
    );
}

#[tokio::test]
async fn in_place_package_upgrade_rejects_cross_id_unknown_revision_and_missing_component() {
    let (_dir, manager, _backend, _demo_v1, _host_key, _ui_key) =
        setup_manager_with_baseline().await;

    let (other_ref, _) = install_pkg(
        &manager,
        demo_package("community.other", "0.3.0", true, false, "export default 9;"),
    )
    .await;
    let (ui_only_ref, rev) = install_pkg(
        &manager,
        demo_package("community.demo", "0.4.0", false, false, "export default 4;"),
    )
    .await;

    let cross_id = manager
        .edit_composition(json!({
            "expectedRevision": rev,
            "edits": [{ "kind": "update", "name": "community-acme--demo", "package": other_ref }]
        }))
        .await
        .unwrap();
    assert_eq!(cross_id["status"], json!("rejected"));
    assert!(
        cross_id["diagnostic"]
            .as_str()
            .unwrap_or_default()
            .contains("cannot change package id")
    );

    let unknown_rev = manager
        .edit_composition(json!({
            "expectedRevision": rev,
            "edits": [{
                "kind": "update",
                "name": "community-acme--demo",
                "package": {
                    "id": "community.demo",
                    "revision": "sha256-ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
                }
            }]
        }))
        .await
        .unwrap();
    assert_eq!(unknown_rev["status"], json!("rejected"));

    let missing_component = manager
        .edit_composition(json!({
            "expectedRevision": rev,
            "edits": [{ "kind": "update", "name": "community-acme--demo", "package": ui_only_ref }]
        }))
        .await
        .unwrap();
    assert_eq!(missing_component["status"], json!("rejected"));
    assert!(
        missing_component["diagnostic"]
            .as_str()
            .unwrap_or_default()
            .contains("Host entry unavailable")
    );
    assert_eq!(
        manager.metadata().await.unwrap().source.reference.revision,
        rev
    );
}

#[tokio::test]
async fn in_place_upgrade_rejects_baseline_instance_package_replacement() {
    let (_dir, manager, _backend, _demo_v1, _host_key, _ui_key) =
        setup_manager_with_baseline().await;

    let backend_v2 = custom_host_package(
        "maka.builtin.backend",
        "2.0.0",
        json!({
            "type": "object",
            "properties": {
                "note": { "type": "string", "default": "init" }
            },
            "additionalProperties": false
        }),
        json!({}),
        json!({
            "backend": { "contract": backend_contract(), "availability": "required" }
        }),
    );
    let (v2_ref, rev) = install_pkg(&manager, backend_v2).await;

    let rejected = manager
        .edit_composition(json!({
            "expectedRevision": rev,
            "edits": [{ "kind": "update", "name": "backend", "package": v2_ref }]
        }))
        .await
        .unwrap();
    assert_eq!(rejected["status"], json!("rejected"), "{rejected}");
    assert!(
        rejected["diagnostic"]
            .as_str()
            .unwrap_or_default()
            .contains("baseline instance")
    );
    assert_eq!(
        manager.metadata().await.unwrap().source.reference.revision,
        rev
    );

    // Configuration-only updates to baseline instances remain permitted.
    let configured = manager
        .edit_composition(json!({
            "expectedRevision": rev,
            "edits": [{
                "kind": "update",
                "name": "backend",
                "configuration": { "note": "updated" }
            }]
        }))
        .await
        .unwrap();
    assert_eq!(configured["status"], json!("committed"), "{configured}");
}

#[tokio::test]
async fn edit_composition_allows_atomic_remove_and_same_name_insert() {
    let (_dir, manager, _backend, _demo_v1, _host_key, _ui_key) =
        setup_manager_with_baseline().await;

    let (ui_only_ref, rev) = install_pkg(
        &manager,
        demo_package("community.demo", "0.3.0", false, false, "export default 3;"),
    )
    .await;

    let edited = manager
        .edit_composition(json!({
            "expectedRevision": rev,
            "edits": [
                { "kind": "remove", "name": "community-acme--demo" },
                { "kind": "remove", "name": "community-acme--demo-ui" },
                {
                    "kind": "insert",
                    "name": "community-acme--demo",
                    "package": ui_only_ref,
                    "usePackage": "ui",
                    "settings": [],
                    "bindings": {}
                }
            ]
        }))
        .await
        .unwrap();
    assert_eq!(edited["status"], json!("committed"), "{edited}");

    let after = list_instances(&manager).await;
    let matching: Vec<_> = after
        .instances
        .iter()
        .filter(|item| item.package.id == "community.demo")
        .collect();
    assert_eq!(matching.len(), 1);
    assert_eq!(matching[0].path, vec!["community-acme--demo"]);
    assert_eq!(matching[0].use_package, PackageUse::Ui);
    assert_eq!(matching[0].package, ui_only_ref);
    assert_eq!(matching[0].version.as_deref(), Some("0.3.0"));
}

#[tokio::test]
async fn in_place_upgrade_reconciles_schema_evolution_and_rejects_type_breakage() {
    let (_dir, manager, _backend, _demo_v1, host_key, _ui_key) =
        setup_manager_with_baseline().await;
    let base_imports = json!({
        "backend": { "contract": backend_contract(), "cardinality": { "kind": "one" } }
    });

    let (v2_ref, rev) = install_pkg(
        &manager,
        custom_host_package(
            "community.demo",
            "0.3.0",
            json!({
                "type": "object",
                "properties": {
                    "label": { "type": "string", "default": "fallback-label" },
                    "mode": { "type": "string", "default": "balanced" }
                },
                "required": ["label", "mode"],
                "additionalProperties": false
            }),
            base_imports.clone(),
            json!({}),
        ),
    )
    .await;

    let upgraded = manager
        .edit_composition(json!({
            "expectedRevision": rev,
            "edits": [{ "kind": "update", "name": "community-acme--demo", "package": v2_ref }]
        }))
        .await
        .unwrap();
    assert_eq!(upgraded["status"], json!("committed"), "{upgraded}");

    let loaded = manager.source_at(None).await.unwrap();
    let host_node = loaded
        .source()
        .input
        .instances
        .get("community-acme--demo")
        .unwrap();
    assert_eq!(host_node.key, host_key);
    assert_eq!(
        host_node.configuration.values.get("label"),
        Some(&json!("my-custom-label"))
    );
    assert_eq!(
        host_node.configuration.values.get("mode"),
        Some(&json!("balanced"))
    );
    assert!(!host_node.configuration.values.contains_key("count"));

    let (v3_ref, rev_before_reject) = install_pkg(
        &manager,
        custom_host_package(
            "community.demo",
            "0.4.0",
            json!({
                "type": "object",
                "properties": {
                    "label": { "type": "integer", "default": 7 },
                    "mode": { "type": "string", "default": "balanced" }
                },
                "required": ["label", "mode"],
                "additionalProperties": false
            }),
            base_imports,
            json!({}),
        ),
    )
    .await;

    let rejected = manager
        .edit_composition(json!({
            "expectedRevision": rev_before_reject,
            "edits": [{ "kind": "update", "name": "community-acme--demo", "package": v3_ref }]
        }))
        .await
        .unwrap();
    assert_eq!(rejected["status"], json!("rejected"), "{rejected}");
    assert_eq!(
        manager.metadata().await.unwrap().source.reference.revision,
        rev_before_reject
    );
}

#[tokio::test]
async fn in_place_upgrade_rejects_unprovided_new_required_import() {
    let (_dir, manager, _backend, _demo_v1, _host_key, _ui_key) =
        setup_manager_with_baseline().await;

    let (v2_ref, rev) = install_pkg(
        &manager,
        custom_host_package(
            "community.demo",
            "0.3.0",
            json!({
                "type": "object",
                "properties": {
                    "label": { "type": "string" },
                    "count": { "type": "integer" }
                },
                "additionalProperties": false
            }),
            json!({
                "backend": { "contract": backend_contract(), "cardinality": { "kind": "one" } },
                "extra": { "contract": backend_contract(), "cardinality": { "kind": "one" } }
            }),
            json!({}),
        ),
    )
    .await;

    let missing_binding = manager
        .edit_composition(json!({
            "expectedRevision": rev,
            "edits": [{ "kind": "update", "name": "community-acme--demo", "package": v2_ref }]
        }))
        .await
        .unwrap();
    assert_eq!(missing_binding["status"], json!("rejected"));
    assert_eq!(
        manager.metadata().await.unwrap().source.reference.revision,
        rev
    );
}

#[tokio::test]
async fn remove_rejects_instance_depended_on_by_third_party_plugin() {
    let (_dir, manager, _backend, _demo_v1, _host_key, _ui_key) =
        setup_manager_with_baseline().await;

    let (provider_ref, _) = install_pkg(
        &manager,
        custom_host_package(
            "community.provider",
            "1.0.0",
            json!({ "type": "object", "additionalProperties": false }),
            json!({}),
            json!({
                "backend": { "contract": backend_contract(), "availability": "required" }
            }),
        ),
    )
    .await;
    let (dependent_ref, rev) = install_pkg(
        &manager,
        custom_host_package(
            "community.dependent",
            "1.0.0",
            json!({ "type": "object", "additionalProperties": false }),
            json!({
                "backend": { "contract": backend_contract(), "cardinality": { "kind": "one" } }
            }),
            json!({}),
        ),
    )
    .await;

    let inserted = manager
        .edit_composition(json!({
            "expectedRevision": rev,
            "edits": [
                {
                    "kind": "insert",
                    "name": "community-acme--provider",
                    "package": provider_ref,
                    "usePackage": "host",
                    "settings": [],
                    "bindings": {}
                },
                {
                    "kind": "insert",
                    "name": "community-acme--dependent",
                    "package": dependent_ref,
                    "usePackage": "host",
                    "settings": [],
                    "bindings": {
                        "backend": [{
                            "kind": "instance",
                            "path": ["community-acme--provider"],
                            "export": "backend"
                        }]
                    }
                }
            ]
        }))
        .await
        .unwrap();
    assert_eq!(inserted["status"], json!("committed"), "{inserted}");

    let rev_after_insert = manager.metadata().await.unwrap().source.reference.revision;
    let remove_rejected = manager
        .edit_composition(json!({
            "expectedRevision": rev_after_insert,
            "edits": [{ "kind": "remove", "name": "community-acme--provider" }]
        }))
        .await
        .unwrap();
    assert_eq!(remove_rejected["status"], json!("rejected"));
    assert_eq!(
        manager.metadata().await.unwrap().source.reference.revision,
        rev_after_insert
    );
    let page = list_instances(&manager).await;
    assert!(
        page.instances
            .iter()
            .any(|item| item.path == ["community-acme--provider"])
    );
}

fn room_space_package(ui: &[u8]) -> Package {
    let room_manifest = json!({
        "id": "m4n5ter.room-poker",
        "displayName": "Texas Hold'em Poker",
        "version": "0.1.0",
        "roomSpaces": [{
            "id": "poker",
            "displayName": "Texas Hold'em",
            "description": "Poker",
            "hostEntry": "dist/room.host.js",
            "uiEntry": "dist/room.ui.js",
            "capabilities": ["reliable", "datagram"]
        }]
    });
    Package::new(BTreeMap::from([
        (
            "maka.extension.json".to_owned(),
            serde_json::to_vec(&room_manifest).unwrap(),
        ),
        (
            "dist/room.host.js".to_owned(),
            b"export default {};".to_vec(),
        ),
        ("dist/room.ui.js".to_owned(), ui.to_vec()),
    ]))
    .unwrap()
}

#[tokio::test]
async fn room_spaces_lists_same_version_rebuilds_in_install_order() {
    let (_dir, manager, ..) = setup_manager_with_baseline().await;
    let mut builds = [
        room_space_package(b"export default 1;"),
        room_space_package(b"export default 2;"),
    ];
    builds.sort_by(|a, b| b.digest().cmp(a.digest()));
    let [first, second] = builds;
    let (first, _) = install_pkg(&manager, first).await;
    let (second, _) = install_pkg(&manager, second).await;

    let result = manager.room_spaces(json!({})).await.unwrap();
    assert_eq!(result["packages"][0]["package"], json!(first));
    assert_eq!(result["packages"][1]["package"], json!(second));
}

#[tokio::test]
async fn pure_room_space_package_coexists_with_edit_composition_and_binding_candidates() {
    let (_dir, manager, _backend, _demo_v1, _host_key, _ui_key) =
        setup_manager_with_baseline().await;
    let room_pkg = room_space_package(b"export default () => null;");
    let (_room_ref, _) = install_pkg(&manager, room_pkg).await;

    let (provider_ref, rev) = install_pkg(
        &manager,
        custom_host_package(
            "community.ordinary",
            "1.0.0",
            json!({ "type": "object", "additionalProperties": false }),
            json!({}),
            json!({
                "backend": { "contract": backend_contract(), "availability": "required" }
            }),
        ),
    )
    .await;

    let inserted = manager
        .edit_composition(json!({
            "expectedRevision": rev,
            "edits": [{
                "kind": "insert",
                "name": "community-ordinary",
                "package": provider_ref,
                "usePackage": "host",
                "settings": [],
                "bindings": {}
            }]
        }))
        .await
        .unwrap();
    assert_eq!(inserted["status"], json!("committed"), "{inserted}");

    let source = manager.metadata().await.unwrap().source.reference;
    let candidates = manager
        .binding_candidates(
            &maka_sandbox::Sandbox::Disabled,
            json!({
                "source": source,
                "consumer": { "kind": "root", "name": "community-acme--demo" },
                "import": "backend",
                "includePackages": true
            }),
        )
        .await
        .unwrap();
    assert!(
        candidates["candidates"].is_array(),
        "expected binding candidates array, got {candidates}"
    );

    let room_spaces = manager.room_spaces(json!({})).await.unwrap();
    assert_eq!(room_spaces["packages"].as_array().unwrap().len(), 1);
    assert_eq!(
        room_spaces["packages"][0]["package"]["id"],
        json!("m4n5ter.room-poker")
    );
}

#[tokio::test]
async fn removable_is_false_without_baseline_and_for_nested_composition_children() {
    let (_dir, store) = open_test_store().await;
    let backend = backend_package();

    let manager_no_base = commit_manager(
        store.clone(),
        Input {
            base: None,
            instances: BTreeMap::from([(
                "standalone".into(),
                default_node(&backend, PackageUse::Host),
            )]),
            ui: None,
        },
        vec![backend.clone()],
    )
    .await;
    assert!(!instance_by_name(&list_instances(&manager_no_base).await, "standalone").removable);

    let nested_comp_pkg = composition_package(
        "community.nested",
        BTreeMap::from([("inner".into(), default_node(&backend, PackageUse::Host))]),
    );
    let baseline = composition_package(
        "maka.product.installation",
        BTreeMap::from([("backend".into(), default_node(&backend, PackageUse::Host))]),
    );
    let manager_nested = commit_manager(
        store,
        Input {
            base: Some(RootComposition {
                package: baseline.application_ref(),
                parameters: BTreeMap::new(),
                overrides: vec![],
                ui: None,
            }),
            instances: BTreeMap::from([(
                "community-acme--nested".into(),
                default_node(&nested_comp_pkg, PackageUse::Composition),
            )]),
            ui: None,
        },
        vec![baseline, backend, nested_comp_pkg],
    )
    .await;
    let page_nested = list_instances(&manager_nested).await;
    assert!(instance_by_name(&page_nested, "community-acme--nested").removable);
    let nested_child = page_nested
        .instances
        .iter()
        .find(|item| item.path == ["community-acme--nested", "inner"])
        .unwrap();
    assert!(!nested_child.removable);
}

#[tokio::test]
async fn replacing_source_without_required_packages_preserves_the_revision() {
    let (_dir, manager, ..) = setup_manager_with_baseline().await;
    let source = manager.metadata().await.unwrap().source;
    let rejected = manager
        .replace_source(json!({
            "expectedRevision": source.reference.revision,
            "document": {"input": source.input, "remoteExports": [], "packages": []}
        }))
        .await
        .unwrap();
    assert_eq!(rejected["status"], "rejected", "{rejected}");
    assert_eq!(rejected["reason"], "invalid_source");
    assert!(
        rejected["diagnostic"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert_eq!(
        manager.metadata().await.unwrap().source.reference,
        source.reference
    );
}
