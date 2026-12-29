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
use crate::{
    composition::{Parameter, Template},
    contract::{Cardinality, Contract, Interface},
    package::{Declaration, Implementation, Realm},
};
use serde_json::json;
use uuid::Uuid;

fn package(id: &str, revision: u8) -> PackageRef {
    PackageRef {
        id: id.into(),
        revision: format!("sha256-{revision:064x}"),
    }
}

fn contract() -> Contract {
    Contract {
        name: "example.Content".into(),
        version: 1,
        transport: Transport::Local,
        interface: Interface::Value {
            schema: json!({"type":"object"}).into(),
        },
    }
}

fn entry() -> EntryDeclaration {
    EntryDeclaration {
        implementation: Implementation::JavaScript {
            module: "index.mjs".into(),
            realm: Realm::Dedicated,
        },
        configuration: json!({"type":"object","properties":{"title":{"type":"string"}},"required":["title"],"additionalProperties":false}).into(),
        imports: BTreeMap::new(),
        exports: BTreeMap::from([(
            "Content".into(),
            Export {
                contract: contract(),
                availability: Availability::Required,
            },
        )]),
    }
}

fn node(key: u128, package: PackageRef, use_package: PackageUse) -> Node {
    Node {
        key: Uuid::from_u128(key),
        package: package.into(),
        use_package,
        configuration: Configuration::default(),
        parameters: Configuration::default(),
        bindings: BTreeMap::new(),
        disabled: false,
        overrides: Vec::new(),
    }
}

fn local(path: &[&str], export: &str) -> Target {
    Target::Instance {
        path: path.iter().map(|part| (*part).into()).collect(),
        export: export.into(),
    }
}

fn template(default: &str) -> Template {
    let mut content = node(10, package("content", 1), PackageUse::Host);
    content
        .configuration
        .parameters
        .insert("title".into(), "title".into());
    Template {
        ui: None,
        parameters: BTreeMap::from([(
            "title".into(),
            Parameter {
                schema: json!({"type":"string"}).into(),
                default: Some(json!(default)),
            },
        )]),
        imports: BTreeMap::new(),
        exports: BTreeMap::from([("App".into(), local(&["content"], "Content"))]),
        children: BTreeMap::from([("content".into(), content)]),
    }
}

fn fixture() -> (Input, Packages) {
    let mut packages = Packages::default();
    packages
        .insert(
            package("content", 1),
            Declaration {
                host: Some(entry()),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        )
        .unwrap();
    packages
        .insert(
            package("product", 1),
            Declaration {
                host: None,
                hosts: BTreeMap::new(),
                ui: None,
                composition: Some(template("default")),
            },
        )
        .unwrap();
    let input = Input {
        base: None,
        ui: None,
        instances: BTreeMap::from([
            (
                "a".into(),
                node(1, package("product", 1), PackageUse::Composition),
            ),
            (
                "b".into(),
                node(2, package("product", 1), PackageUse::Composition),
            ),
        ]),
    };
    (input, packages)
}

fn instance<'a>(plan: &'a Plan, path: &[&str]) -> &'a Instance {
    plan.instances()
        .values()
        .find(|instance| {
            instance
                .path
                .iter()
                .map(String::as_str)
                .eq(path.iter().copied())
        })
        .unwrap()
}

#[test]
fn package_replacements_validate_nested_providers_and_consumers_atomically() {
    let (mut input, mut packages) = fixture();
    let mut next_contract = contract();
    next_contract.name = "example.UpdatedContent".into();
    let mut next_content = entry();
    next_content.exports.get_mut("Content").unwrap().contract = next_contract.clone();
    packages
        .insert(
            package("content", 2),
            Declaration {
                host: Some(next_content),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        )
        .unwrap();
    for revision in [1, 2] {
        let mut consumer = entry();
        consumer.imports.insert(
            "content".into(),
            Import {
                contract: if revision == 1 {
                    contract()
                } else {
                    next_contract.clone()
                },
                cardinality: Cardinality::One,
            },
        );
        packages
            .insert(
                package("consumer", revision),
                Declaration {
                    host: Some(consumer),
                    hosts: BTreeMap::new(),
                    ui: None,
                    composition: None,
                },
            )
            .unwrap();
    }
    let mut consumer = node(3, package("consumer", 1), PackageUse::Host);
    consumer
        .configuration
        .values
        .insert("title".into(), json!("Keep this title"));
    consumer
        .bindings
        .insert("content".into(), vec![local(&["a"], "App")]);
    input.instances.insert("consumer".into(), consumer);
    let original = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap();
    let (updated, changes) =
        Plan::prepare_replacing(&input, &packages, &RemoteExports::new(), |selected| {
            matches!(selected.id.as_str(), "content" | "consumer").then(|| package(&selected.id, 2))
        })
        .unwrap();
    assert_eq!(changes.len(), 3);
    assert_eq!(
        instance(&updated, &["a", "content"]).package,
        package("content", 2)
    );
    assert_eq!(
        instance(&updated, &["consumer"]).bindings["content"][0]
            .declaration
            .contract,
        next_contract
    );
    assert_eq!(
        Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap(),
        original
    );
    for super::PackageChange { path, package } in changes {
        let node = input.instances.get_mut(&path[0]).unwrap();
        if path.len() == 1 {
            node.package = package.into();
        } else {
            node.overrides.push(Override {
                path: path[1..].to_vec(),
                package: Some(package),
                ..Default::default()
            });
        }
    }
    assert_eq!(
        Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap(),
        updated
    );
}

#[test]
fn template_instances_keep_overrides_and_identity_through_upgrade_and_alias_change() {
    let (mut input, mut packages) = fixture();
    input
        .instances
        .get_mut("a")
        .unwrap()
        .overrides
        .push(Override {
            path: vec!["content".into()],
            configuration: BTreeMap::from([("title".into(), json!("A override"))]),
            bindings: BTreeMap::new(),
            disabled: None,
            ..Override::default()
        });
    let initial = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap();
    let identity = instance(&initial, &["a", "content"]).identity.clone();
    assert_ne!(identity, instance(&initial, &["b", "content"]).identity);
    assert_eq!(
        instance(&initial, &["a", "content"]).configuration["title"],
        "A override"
    );
    assert_eq!(
        instance(&initial, &["b", "content"]).configuration["title"],
        "default"
    );

    packages
        .insert(
            package("product", 2),
            Declaration {
                host: None,
                hosts: BTreeMap::new(),
                ui: None,
                composition: Some(template("new default")),
            },
        )
        .unwrap();
    for root in input.instances.values_mut() {
        root.package = package("product", 2).into();
    }
    let upgraded = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap();
    assert_eq!(instance(&upgraded, &["a", "content"]).identity, identity);
    assert_eq!(
        instance(&upgraded, &["a", "content"]).configuration["title"],
        "A override"
    );
    assert_eq!(
        instance(&upgraded, &["b", "content"]).configuration["title"],
        "new default"
    );
    input.instances.remove("b");
    let a = input.instances.remove("a").unwrap();
    input.instances.insert("renamed".into(), a);
    let renamed = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap();
    assert_eq!(
        instance(&renamed, &["renamed", "content"]).identity,
        identity
    );
    assert_eq!(renamed.instances().len(), 2);
    let recovered: Input = serde_json::from_slice(&serde_json::to_vec(&input).unwrap()).unwrap();
    assert_eq!(
        Plan::prepare(&recovered, &packages, &RemoteExports::new()).unwrap(),
        renamed
    );
}

#[test]
fn removed_source_or_template_child_cannot_silently_discard_other_intent() {
    let (mut input, mut packages) = fixture();
    let mut consumer = node(3, package("consumer", 1), PackageUse::Host);
    consumer
        .configuration
        .values
        .insert("title".into(), json!("consumer"));
    consumer
        .bindings
        .insert("content".into(), vec![local(&["b"], "App")]);
    let mut consumer_entry = entry();
    consumer_entry.imports.insert(
        "content".into(),
        Import {
            contract: contract(),
            cardinality: Cardinality::One,
        },
    );
    packages
        .insert(
            package("consumer", 1),
            Declaration {
                host: Some(consumer_entry),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        )
        .unwrap();
    input.instances.insert("consumer".into(), consumer);
    let prior = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap();
    let mut candidate = input.clone();
    candidate.instances.remove("b");
    assert!(Plan::prepare(&candidate, &packages, &RemoteExports::new()).is_err());
    assert_eq!(
        Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap(),
        prior
    );

    input
        .instances
        .get_mut("a")
        .unwrap()
        .overrides
        .push(Override {
            path: vec!["removed".into()],
            configuration: BTreeMap::new(),
            bindings: BTreeMap::new(),
            disabled: Some(false),
            ..Override::default()
        });
    assert!(
        Plan::prepare(&input, &packages, &RemoteExports::new())
            .unwrap_err()
            .to_string()
            .contains("override target disappeared")
    );
}

#[test]
fn structural_imports_forward_exact_capabilities_and_detect_dependency_cycles() {
    let (mut input, mut packages) = fixture();
    let mut content = entry();
    content.imports.insert(
        "base".into(),
        Import {
            contract: contract(),
            cardinality: Cardinality::One,
        },
    );
    packages
        .insert(
            package("dependent", 1),
            Declaration {
                host: Some(content),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        )
        .unwrap();
    let mut wrapper = template("dependent");
    wrapper.imports.insert(
        "base".into(),
        Import {
            contract: contract(),
            cardinality: Cardinality::One,
        },
    );
    let child = wrapper.children.get_mut("content").unwrap();
    child.package = package("dependent", 1).into();
    child.bindings.insert(
        "base".into(),
        vec![Target::Import {
            name: "base".into(),
        }],
    );
    packages
        .insert(
            package("wrapper", 1),
            Declaration {
                host: None,
                hosts: BTreeMap::new(),
                ui: None,
                composition: Some(wrapper),
            },
        )
        .unwrap();
    input.instances.get_mut("a").unwrap().package = package("wrapper", 1).into();
    input
        .instances
        .get_mut("a")
        .unwrap()
        .bindings
        .insert("base".into(), vec![local(&["b"], "App")]);
    let plan = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap();
    assert_eq!(
        instance(&plan, &["a", "content"]).bindings["base"][0].provider,
        Provider::Local {
            instance: instance(&plan, &["b", "content"]).identity.clone(),
            export: "Content".into()
        }
    );
    input
        .instances
        .get_mut("a")
        .unwrap()
        .bindings
        .insert("base".into(), vec![local(&["a"], "App")]);
    assert!(
        Plan::prepare(&input, &packages, &RemoteExports::new())
            .unwrap_err()
            .to_string()
            .contains("cyclic capability dependency")
    );
}

#[test]
fn structural_forwarding_preserves_narrowed_import_surface_and_rejects_widening() {
    use crate::contract::{Method, MethodMode};

    let query = || Method {
        mode: MethodMode::Query,
        input: json!({ "type": "object" }).into(),
        output: json!({ "type": "object" }).into(),
        progress: None,
        resources: BTreeMap::new(),
    };
    let make_contract = |methods: &[&str]| Contract {
        name: "example.Narrowable".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: methods.iter().map(|m| ((*m).into(), query())).collect(),
        },
    };
    let full = make_contract(&["read", "write"]);
    let narrow = make_contract(&["read"]);

    let (mut input, mut packages) = fixture();

    let mut provider_entry = entry();
    provider_entry.exports.insert(
        "Svc".into(),
        Export {
            contract: full.clone(),
            availability: Availability::Required,
        },
    );
    packages
        .insert(
            package("provider.full", 1),
            Declaration {
                host: Some(provider_entry),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        )
        .unwrap();

    let make_child_pkg = |import_contract: Contract| {
        let mut child = entry();
        child.imports.insert(
            "svc".into(),
            Import {
                contract: import_contract,
                cardinality: Cardinality::One,
            },
        );
        Declaration {
            host: Some(child),
            hosts: BTreeMap::new(),
            ui: None,
            composition: None,
        }
    };
    packages
        .insert(package("child.narrow", 1), make_child_pkg(narrow.clone()))
        .unwrap();
    packages
        .insert(package("child.wide", 1), make_child_pkg(full))
        .unwrap();

    let make_wrapper = |child_pkg: PackageRef| {
        let mut wrapper = template("wrapper");
        wrapper.imports.insert(
            "svc".into(),
            Import {
                contract: narrow.clone(),
                cardinality: Cardinality::One,
            },
        );
        wrapper
            .exports
            .insert("Forwarded".into(), Target::Import { name: "svc".into() });
        let child = wrapper.children.get_mut("content").unwrap();
        child.package = child_pkg.into();
        child
            .bindings
            .insert("svc".into(), vec![Target::Import { name: "svc".into() }]);
        Declaration {
            host: None,
            hosts: BTreeMap::new(),
            ui: None,
            composition: Some(wrapper),
        }
    };
    packages
        .insert(
            package("wrapper.narrow", 1),
            make_wrapper(package("child.narrow", 1)),
        )
        .unwrap();
    packages
        .insert(
            package("wrapper.widening", 1),
            make_wrapper(package("child.wide", 1)),
        )
        .unwrap();

    let mut provider_node = node(90, package("provider.full", 1), PackageUse::Host);
    provider_node
        .configuration
        .values
        .insert("title".into(), json!("p"));
    input.instances.insert("provider".into(), provider_node);
    input.instances.get_mut("a").unwrap().package = package("wrapper.narrow", 1).into();
    input
        .instances
        .get_mut("a")
        .unwrap()
        .bindings
        .insert("svc".into(), vec![local(&["provider"], "Svc")]);

    // Case 1: Wrapper declares {read}; child also declares {read} -> allowed.
    assert!(Plan::prepare(&input, &packages, &RemoteExports::new()).is_ok());

    // Case 2: Wrapper declares {read}, child tries to widen to {read, write} -> rejected.
    input.instances.get_mut("a").unwrap().package = package("wrapper.widening", 1).into();
    let err = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap_err();
    assert!(
        err.to_string().contains("does not accept its bound export"),
        "expected widening through Target::Import to be rejected, got: {err}"
    );

    // Case 3: Wrapper forwards its {read} import as a structural export; external consumer asking
    // for {read, write} through that forwarded export must also be rejected.
    input.instances.get_mut("a").unwrap().package = package("wrapper.narrow", 1).into();
    let mut external = node(91, package("child.wide", 1), PackageUse::Host);
    external
        .configuration
        .values
        .insert("title".into(), json!("ext"));
    external
        .bindings
        .insert("svc".into(), vec![local(&["a"], "Forwarded")]);
    input.instances.insert("external".into(), external);
    let err = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap_err();
    assert!(
        err.to_string().contains("does not accept its bound export"),
        "expected widening through structural export forward to be rejected, got: {err}"
    );
}

#[test]
fn compositions_select_nested_or_standalone_ui_roots_without_host_execution() {
    use crate::composition::UiTarget;
    use crate::package::{UiContribution, UiEntry, UiText};

    let (mut input, mut packages) = fixture();
    let ui_package = package("ui", 1);
    packages
        .insert(
            ui_package.clone(),
            Declaration {
                host: None,
                hosts: BTreeMap::new(),
                ui: Some(UiEntry {
                    module: "ui.js".into(),
                    configuration: entry().configuration,
                    imports: BTreeMap::new(),
                    contributions: BTreeMap::from([
                        ("app".into(), UiContribution::Root),
                        (
                            "main".into(),
                            UiContribution::Stage {
                                title: UiText {
                                    fallback: "Details".into(),
                                    translations: BTreeMap::new(),
                                },
                                icon: None,
                                shortcut: None,
                                order: None,
                                singleton: true,
                                launchpad: false,
                                schemes: Vec::new(),
                                extensions: Vec::new(),
                            },
                        ),
                    ]),
                    desktop_capabilities: Vec::new(),
                }),
                composition: None,
            },
        )
        .unwrap();
    let mut ui = node(11, ui_package.clone(), PackageUse::Ui);
    ui.configuration
        .parameters
        .insert("title".into(), "title".into());
    let mut mixed = template("shared configuration");
    mixed.children.insert("details".into(), ui);
    packages
        .insert(
            package("mixed", 1),
            Declaration {
                host: None,
                hosts: BTreeMap::new(),
                ui: None,
                composition: Some(mixed),
            },
        )
        .unwrap();
    input.instances.get_mut("a").unwrap().package = package("mixed", 1).into();
    let plan = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap();
    let ui = instance(&plan, &["a", "details"]);
    assert_eq!(
        ui.identity,
        InstanceId(vec![Uuid::from_u128(1), Uuid::from_u128(11)])
    );
    assert_eq!(ui.package, ui_package);
    assert_eq!(ui.configuration, json!({"title":"shared configuration"}));
    assert_eq!(ui.ui_entry().unwrap().module, "ui.js");
    assert!(instance(&plan, &["a", "content"]).host_entry().is_some());
    assert!(plan.ui().is_none());
    let ui_id = ui.identity.clone();
    for (path, id) in [
        (vec![], "app"),
        (vec!["missing"], "app"),
        (vec!["a"], "app"),
        (vec!["a", "content"], "app"),
        (vec!["a", "details"], "main"),
        (vec!["a", "details"], "missing"),
        (vec!["a", "details"], "invalid/id"),
    ] {
        input.ui = Some(UiTarget {
            path: path.into_iter().map(String::from).collect(),
            id: id.into(),
        });
        assert!(Plan::prepare(&input, &packages, &RemoteExports::new()).is_err());
    }
    input.ui = Some(UiTarget {
        path: vec!["a".into(), "details".into()],
        id: "app".into(),
    });
    let plan = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap();
    assert_eq!(
        plan.ui(),
        Some(&UiRoot {
            instance: ui_id.clone(),
            id: "app".into(),
        })
    );
    let (_, _, definition, binding) = plan
        .ui_instances()
        .find(|(instance, ..)| instance.identity == ui_id)
        .unwrap();
    assert_eq!(definition, plan.definition_basis(&ui_id).unwrap());
    assert_eq!(binding, plan.binding_basis(&ui_id).unwrap());
    let mut runtime = crate::runtime::Runtime::<()>::new(plan);
    assert!(matches!(
        runtime.begin(&ui_id),
        Err(Error::Lifecycle("UI instances execute in the client"))
    ));

    input.instances.get_mut("a").unwrap().disabled = true;
    assert!(Plan::prepare(&input, &packages, &RemoteExports::new()).is_err());
    input.ui = None;
    let plan = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap();
    assert!(instance(&plan, &["a", "details"]).disabled);
    assert!(!instance(&plan, &["b", "content"]).disabled);

    let mut root = node(12, ui_package, PackageUse::Ui);
    root.configuration
        .values
        .insert("title".into(), json!("standalone"));
    let input = Input {
        base: None,
        instances: BTreeMap::from([("app".into(), root)]),
        ui: Some(UiTarget {
            path: vec!["app".into()],
            id: "app".into(),
        }),
    };
    let plan = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap();
    let root = plan.ui().unwrap().instance.clone();
    let mut runtime = crate::runtime::Runtime::<()>::new(plan);
    let consumer = runtime.begin_ui_consumer(&root).unwrap();
    runtime.publish(&consumer, BTreeMap::new()).unwrap();
    assert_eq!(
        runtime.status(&consumer).unwrap().phase,
        crate::runtime::Phase::Active
    );
}

#[test]
fn incompatible_binding_missing_variant_and_optional_provider_fail_before_activation() {
    let (mut input, mut packages) = fixture();
    let mut consumer = node(3, package("consumer", 1), PackageUse::Host);
    consumer
        .configuration
        .values
        .insert("title".into(), json!("consumer"));
    consumer
        .bindings
        .insert("content".into(), vec![local(&["a"], "App")]);
    let mut entry = entry();
    let mut expected = contract();
    expected.version = 2;
    entry.imports.insert(
        "content".into(),
        Import {
            contract: expected,
            cardinality: Cardinality::One,
        },
    );
    packages
        .insert(
            package("consumer", 1),
            Declaration {
                host: Some(entry.clone()),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        )
        .unwrap();
    input.instances.insert("consumer".into(), consumer);
    assert!(matches!(
        Plan::prepare(&input, &packages, &RemoteExports::new()),
        Err(Error::Contract(_))
    ));
    entry.imports.get_mut("content").unwrap().contract = contract();
    packages
        .insert(
            package("consumer", 2),
            Declaration {
                host: Some(entry),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        )
        .unwrap();
    input.instances.get_mut("consumer").unwrap().package = package("consumer", 2).into();
    Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap();
    let mut provider = self::entry();
    provider.exports.get_mut("Content").unwrap().availability = Availability::Optional;
    packages
        .insert(
            package("content", 2),
            Declaration {
                host: Some(provider),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        )
        .unwrap();
    let mut updated = template("optional");
    updated.children.get_mut("content").unwrap().package = package("content", 2).into();
    packages
        .insert(
            package("product", 2),
            Declaration {
                host: None,
                hosts: BTreeMap::new(),
                ui: None,
                composition: Some(updated),
            },
        )
        .unwrap();
    input.instances.get_mut("a").unwrap().package = package("product", 2).into();
    assert!(matches!(
        Plan::prepare(&input, &packages, &RemoteExports::new()),
        Err(Error::Contract(_))
    ));
}

#[test]
fn remote_binding_requires_a_remotable_observed_contract() {
    let (mut input, mut packages) = fixture();
    let capability = RemoteCapability {
        deployment: "primary".into(),
        instance: InstanceId(vec![Uuid::from_u128(20)]),
        export: "Content".into(),
    };
    let mut consumer = node(3, package("consumer", 1), PackageUse::Host);
    consumer
        .configuration
        .values
        .insert("title".into(), json!("remote"));
    consumer.bindings.insert(
        "content".into(),
        vec![Target::Remote {
            deployment: capability.deployment.clone(),
            instance: capability.instance.clone(),
            export: capability.export.clone(),
        }],
    );
    let mut entry = entry();
    let mut remote_contract = contract();
    remote_contract.transport = Transport::Remote;
    entry.imports.insert(
        "content".into(),
        Import {
            contract: remote_contract.clone(),
            cardinality: Cardinality::One,
        },
    );
    packages
        .insert(
            package("consumer", 1),
            Declaration {
                host: Some(entry),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        )
        .unwrap();
    input.instances.insert("consumer".into(), consumer);
    let mut remote = RemoteExports::new();
    assert!(Plan::prepare(&input, &packages, &remote).is_err());
    remote.insert(
        capability.clone(),
        Export {
            contract: contract(),
            availability: Availability::Required,
        },
    );
    assert!(Plan::prepare(&input, &packages, &remote).is_err());
    remote.insert(
        capability,
        Export {
            contract: remote_contract,
            availability: Availability::Required,
        },
    );
    let plan = Plan::prepare(&input, &packages, &remote).unwrap();
    assert!(matches!(
        instance(&plan, &["consumer"]).bindings["content"][0].provider,
        Provider::Remote { .. }
    ));
}

#[test]
fn recursive_template_expansion_rejects_cycles_and_duplicate_source_keys() {
    let (mut input, mut packages) = fixture();
    input.instances.get_mut("b").unwrap().key = input.instances["a"].key;
    assert!(Plan::prepare(&input, &packages, &RemoteExports::new()).is_err());
    input.instances.remove("b");
    packages
        .insert(
            package("recursive", 1),
            Declaration {
                host: None,
                hosts: BTreeMap::new(),
                ui: None,
                composition: Some(Template {
                    ui: None,
                    parameters: BTreeMap::new(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::new(),
                    children: BTreeMap::from([(
                        "child".into(),
                        node(42, package("recursive", 1), PackageUse::Composition),
                    )]),
                }),
            },
        )
        .unwrap();
    input.instances.get_mut("a").unwrap().package = package("recursive", 1).into();
    assert!(
        Plan::prepare(&input, &packages, &RemoteExports::new())
            .unwrap_err()
            .to_string()
            .contains("cyclic composition expansion")
    );
}

#[test]
fn template_can_use_its_own_package_without_a_self_referential_revision() {
    let (mut input, mut packages) = fixture();
    let reference = package("integrated", 1);
    let mut own = template("integrated");
    own.children.get_mut("content").unwrap().package = PackageSelection::Current;
    packages
        .insert(
            reference.clone(),
            Declaration {
                host: Some(entry()),
                hosts: BTreeMap::new(),
                ui: None,
                composition: Some(own),
            },
        )
        .unwrap();
    input.instances.get_mut("a").unwrap().package = reference.clone().into();
    let plan = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap();
    assert_eq!(instance(&plan, &["a", "content"]).package, reference);
    input.instances.get_mut("a").unwrap().package = PackageSelection::Current;
    assert!(
        Plan::prepare(&input, &packages, &RemoteExports::new())
            .unwrap_err()
            .to_string()
            .contains("roots require a pinned")
    );
}

#[test]
fn forwarding_rejects_a_real_import_export_cycle() {
    let (mut input, mut packages) = fixture();
    packages
        .insert(
            package("forwarding-cycle", 1),
            Declaration {
                host: None,
                hosts: BTreeMap::new(),
                ui: None,
                composition: Some(Template {
                    ui: None,
                    parameters: BTreeMap::new(),
                    imports: BTreeMap::from([(
                        "base".into(),
                        Import {
                            contract: contract(),
                            cardinality: Cardinality::One,
                        },
                    )]),
                    exports: BTreeMap::from([(
                        "App".into(),
                        Target::Import {
                            name: "base".into(),
                        },
                    )]),
                    children: BTreeMap::new(),
                }),
            },
        )
        .unwrap();
    input.instances.remove("b");
    let root = input.instances.get_mut("a").unwrap();
    root.package = package("forwarding-cycle", 1).into();
    root.bindings
        .insert("base".into(), vec![local(&["a"], "App")]);
    assert!(
        Plan::prepare(&input, &packages, &RemoteExports::new())
            .unwrap_err()
            .to_string()
            .contains("cyclic import forwarding")
    );
}

fn root_baselines() -> (Input, Packages) {
    let (_, mut packages) = fixture();
    for revision in [1, 2] {
        let mut baseline = template(if revision == 1 {
            "Old default"
        } else {
            "New default"
        });
        baseline.exports.clear();
        let mut inherited = node(20, package("content", 1), PackageUse::Host);
        inherited
            .configuration
            .parameters
            .insert("title".into(), "title".into());
        baseline.children.insert("inherited".into(), inherited);
        if revision == 2 {
            let mut added = node(30, package("content", 1), PackageUse::Host);
            added
                .configuration
                .values
                .insert("title".into(), json!("New component"));
            baseline.children.insert("added".into(), added);
        }
        packages
            .insert(
                package("root-product", revision),
                Declaration {
                    host: None,
                    hosts: BTreeMap::new(),
                    ui: None,
                    composition: Some(baseline),
                },
            )
            .unwrap();
    }
    let input: Input = serde_json::from_value(json!({
        "base": {"package":package("root-product", 1)}, "instances":{}
    }))
    .unwrap();
    (input, packages)
}

#[test]
fn root_baseline_does_not_change_instance_identities_or_activation_bases() {
    let (input, packages) = root_baselines();
    let flattened = input.materialize(&packages).unwrap();
    let flat_plan = Plan::prepare(&flattened, &packages, &RemoteExports::new()).unwrap();
    let inherited_plan = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap();
    assert_eq!(
        instance(&inherited_plan, &["content"]).identity,
        InstanceId(vec![Uuid::from_u128(10)])
    );
    assert_eq!(instance(&inherited_plan, &["content"]).parent, None);
    assert_eq!(
        instance(&inherited_plan, &["content"]).configuration,
        json!({"title":"Old default"})
    );
    assert_eq!(inherited_plan.instances(), flat_plan.instances());
    for id in inherited_plan.instances().keys() {
        assert_eq!(
            inherited_plan.binding_basis(id).unwrap(),
            flat_plan.binding_basis(id).unwrap()
        );
    }
    assert!(input.instances.is_empty());
    assert!(input.base.is_some());
}

#[test]
fn root_baseline_upgrade_inherits_new_defaults_and_keeps_explicit_user_differences() {
    let (mut input, packages) = root_baselines();
    input.base.as_mut().unwrap().overrides.push(Override {
        path: vec!["content".into()],
        configuration: BTreeMap::from([("title".into(), json!("User title"))]),
        ..Override::default()
    });
    let mut extra = node(40, package("content", 1), PackageUse::Host);
    extra
        .configuration
        .values
        .insert("title".into(), json!("User component"));
    input.instances.insert("extra".into(), extra);
    let (plan, changes) =
        Plan::prepare_replacing(&input, &packages, &RemoteExports::new(), |old| {
            (old == &package("root-product", 1)).then(|| package("root-product", 2))
        })
        .unwrap();
    assert_eq!(changes.len(), 1);
    assert!(changes[0].path.is_empty());
    assert_eq!(
        instance(&plan, &["content"]).configuration,
        json!({"title":"User title"})
    );
    assert_eq!(
        instance(&plan, &["inherited"]).configuration,
        json!({"title":"New default"})
    );
    assert_eq!(
        instance(&plan, &["added"]).configuration,
        json!({"title":"New component"})
    );
    assert_eq!(
        instance(&plan, &["extra"]).configuration,
        json!({"title":"User component"})
    );
    assert_eq!(
        instance(&plan, &["content"]).identity,
        InstanceId(vec![Uuid::from_u128(10)])
    );
    input.base.as_mut().unwrap().package = changes[0].package.clone();
    let checked = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap();
    assert_eq!(plan.instances(), checked.instances());
}

#[test]
fn root_deletions_persist_and_cannot_discard_conflicting_user_edits() {
    let (mut input, packages) = root_baselines();
    input.base.as_mut().unwrap().overrides.push(Override {
        path: vec!["content".into()],
        remove: true,
        ..Override::default()
    });
    input.base.as_mut().unwrap().package = package("root-product", 2);
    let plan = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap();
    assert_eq!(
        plan.instances()
            .values()
            .map(|i| i.path.clone())
            .collect::<Vec<_>>(),
        vec![vec!["inherited".to_string()], vec!["added".to_string()]]
    );
    input.base.as_mut().unwrap().overrides.push(Override {
        path: vec!["content".into(), "child".into()],
        disabled: Some(true),
        ..Override::default()
    });
    assert!(
        Plan::prepare(&input, &packages, &RemoteExports::new())
            .unwrap_err()
            .to_string()
            .contains("deletion conflicts")
    );
}

#[test]
fn root_overrides_fail_on_disappeared_targets_and_cannot_shadow_inherited_roots() {
    let (mut input, packages) = root_baselines();
    input.base.as_mut().unwrap().overrides.push(Override {
        path: vec!["missing".into()],
        configuration: BTreeMap::from([("title".into(), json!("User"))]),
        ..Override::default()
    });
    assert!(
        Plan::prepare(&input, &packages, &RemoteExports::new())
            .unwrap_err()
            .to_string()
            .contains("override target disappeared")
    );
    input.base.as_mut().unwrap().overrides.clear();
    input.instances.insert(
        "content".into(),
        node(99, package("content", 1), PackageUse::Host),
    );
    assert!(
        Plan::prepare(&input, &packages, &RemoteExports::new())
            .unwrap_err()
            .to_string()
            .contains("shadows baseline")
    );
}

#[test]
fn field_overrides_preserve_nested_intent_without_freezing_sibling_defaults() {
    let mut packages = Packages::default();
    let mut leaf = entry();
    leaf.configuration = json!({"type":"object","properties":{"agent":{"type":"object"}},
        "required":["agent"],"additionalProperties":false})
    .into();
    packages
        .insert(
            package("nested", 1),
            Declaration {
                host: Some(leaf),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        )
        .unwrap();
    let mut child = node(77, package("nested", 1), PackageUse::Host);
    child
        .configuration
        .parameters
        .insert("agent".into(), "agent".into());
    packages.insert(package("field-product", 2), Declaration {
        host: None, hosts: BTreeMap::new(), ui: None, composition: Some(Template {
            ui: None, imports: BTreeMap::new(), exports: BTreeMap::new(),
            parameters: BTreeMap::from([("agent".into(), Parameter {
                schema: json!({"type":"object"}).into(),
                default: Some(json!({"goals":true,"tools":["new-default"],"label":"default","obsolete":true})),
            })]),
            children: BTreeMap::from([("coordinator".into(),child)]),
        }),
    }).unwrap();
    let input: Input = serde_json::from_value(json!({
        "base":{"package":package("field-product", 2),"overrides":[{
            "path":["coordinator"],"configurationFields":[
                {"path":["agent","goals"],"value":false},
                {"path":["agent","label"],"value":null},
                {"path":["agent","obsolete"]}
            ]
        }]},"instances":{}
    }))
    .unwrap();
    let plan = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap();
    assert_eq!(
        instance(&plan, &["coordinator"]).configuration,
        json!({"agent":{"goals":false,"tools":["new-default"],"label":null}})
    );
    let roundtrip: Input = serde_json::from_value(serde_json::to_value(&input).unwrap()).unwrap();
    assert_eq!(input, roundtrip);
    let mut conflict = input;
    conflict.base.as_mut().unwrap().overrides[0]
        .configuration_fields
        .push(composition::ConfigurationField {
            path: vec!["agent".into()],
            value: Some(json!({})),
        });
    assert!(
        Plan::prepare(&conflict, &packages, &RemoteExports::new())
            .unwrap_err()
            .to_string()
            .contains("overlapping configuration field edits")
    );
}

#[test]
fn disabled_provider_omitted_for_optional_many_and_rejected_for_required_one() {
    let mut packages = Packages::default();
    let provider_contract = contract();
    let mut provider_entry = entry();
    provider_entry.configuration = json!({"type": "object"}).into();
    provider_entry.exports.insert(
        "tools".into(),
        Export {
            contract: provider_contract.clone(),
            availability: Availability::Required,
        },
    );
    packages
        .insert(
            package("provider", 1),
            Declaration {
                host: Some(provider_entry),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        )
        .unwrap();

    let mut optional_consumer = entry();
    optional_consumer.configuration = json!({"type": "object"}).into();
    optional_consumer.imports.insert(
        "toolProviders".into(),
        Import {
            contract: provider_contract.clone(),
            cardinality: Cardinality::Many { min: 0, max: 32 },
        },
    );
    packages
        .insert(
            package("agent", 1),
            Declaration {
                host: Some(optional_consumer),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        )
        .unwrap();

    let mut required_consumer = entry();
    required_consumer.configuration = json!({"type": "object"}).into();
    required_consumer.imports.insert(
        "required".into(),
        Import {
            contract: provider_contract,
            cardinality: Cardinality::One,
        },
    );
    packages
        .insert(
            package("ui", 1),
            Declaration {
                host: Some(required_consumer),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        )
        .unwrap();

    // Disabling a provider wired into Many { min: 0 } omits it without losing the wiring.
    let disabled_many: Input = serde_json::from_value(json!({
        "instances": {
            "p": {
                "key": Uuid::from_u128(10),
                "package": { "source": "pinned", "package": package("provider", 1) },
                "usePackage": "host",
                "disabled": true
            },
            "agent": {
                "key": Uuid::from_u128(11),
                "package": { "source": "pinned", "package": package("agent", 1) },
                "usePackage": "host",
                "bindings": {
                    "toolProviders": [{ "kind": "instance", "path": ["p"], "export": "tools" }]
                }
            }
        }
    }))
    .unwrap();
    let plan = Plan::prepare(&disabled_many, &packages, &RemoteExports::new()).unwrap();
    assert!(instance(&plan, &["agent"]).bindings["toolProviders"].is_empty());

    // Re-enabling restores the binding.
    let mut reenabled = disabled_many;
    reenabled.instances.get_mut("p").unwrap().disabled = false;
    let plan = Plan::prepare(&reenabled, &packages, &RemoteExports::new()).unwrap();
    assert_eq!(
        instance(&plan, &["agent"]).bindings["toolProviders"].len(),
        1
    );

    // Required Cardinality::One still fails with the exact disabled-provider error.
    let disabled_required: Input = serde_json::from_value(json!({
        "instances": {
            "p": {
                "key": Uuid::from_u128(10),
                "package": { "source": "pinned", "package": package("provider", 1) },
                "usePackage": "host",
                "disabled": true
            },
            "ui": {
                "key": Uuid::from_u128(12),
                "package": { "source": "pinned", "package": package("ui", 1) },
                "usePackage": "host",
                "bindings": {
                    "required": [{ "kind": "instance", "path": ["p"], "export": "tools" }]
                }
            }
        }
    }))
    .unwrap();
    let err = Plan::prepare(&disabled_required, &packages, &RemoteExports::new())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("binding selects a disabled provider"),
        "unexpected error: {err}"
    );
}

#[test]
fn named_host_entries_form_acyclic_dag_and_reject_reserved_names() {
    let tools_contract = Contract {
        name: "test.Tools".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::new(),
        },
    };
    let agent_contract = Contract {
        name: "test.Agent".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::new(),
        },
    };
    let bridge_contract = Contract {
        name: "test.Bridge".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::new(),
        },
    };

    // Reserved named host keys are rejected at declaration validation.
    for reserved in ["host", "ui", "composition"] {
        let mut bad_entry = entry();
        bad_entry.configuration = json!({"type": "object"}).into();
        let bad = Declaration {
            host: None,
            hosts: BTreeMap::from([(reserved.into(), bad_entry)]),
            ui: None,
            composition: None,
        };
        let err = bad.validate().unwrap_err().to_string();
        assert!(
            err.contains("reserved"),
            "expected reserved-name error for {reserved}, got: {err}"
        );
    }

    let mut tools_entry = entry();
    tools_entry.configuration = json!({"type": "object"}).into();
    tools_entry.exports.insert(
        "tools".into(),
        Export {
            contract: tools_contract.clone(),
            availability: Availability::Required,
        },
    );

    let mut bridge_entry = entry();
    bridge_entry.configuration = json!({"type": "object"}).into();
    bridge_entry.imports.insert(
        "agent".into(),
        Import {
            contract: agent_contract.clone(),
            cardinality: Cardinality::One,
        },
    );
    bridge_entry.imports.insert(
        "tools".into(),
        Import {
            contract: tools_contract.clone(),
            cardinality: Cardinality::One,
        },
    );
    bridge_entry.exports.insert(
        "bridge".into(),
        Export {
            contract: bridge_contract.clone(),
            availability: Availability::Required,
        },
    );

    let ui_entry = UiEntry {
        module: "ui.js".into(),
        configuration: json!({"type": "object"}).into(),
        imports: BTreeMap::from([
            (
                "bridge".into(),
                Import {
                    contract: bridge_contract.clone(),
                    cardinality: Cardinality::One,
                },
            ),
            (
                "tools".into(),
                Import {
                    contract: tools_contract.clone(),
                    cardinality: Cardinality::One,
                },
            ),
        ]),
        contributions: BTreeMap::new(),
        desktop_capabilities: Vec::new(),
    };

    let mut agent_entry = entry();
    agent_entry.configuration = json!({"type": "object"}).into();
    agent_entry.imports.insert(
        "toolProviders".into(),
        Import {
            contract: tools_contract.clone(),
            cardinality: Cardinality::Many { min: 0, max: 32 },
        },
    );
    agent_entry.exports.insert(
        "agent".into(),
        Export {
            contract: agent_contract,
            availability: Availability::Required,
        },
    );

    let mut packages = Packages::default();
    packages
        .insert(
            package("multi-plugin", 1),
            Declaration {
                host: None,
                hosts: BTreeMap::from([
                    ("tools".into(), tools_entry),
                    ("bridge".into(), bridge_entry),
                ]),
                ui: Some(ui_entry),
                composition: None,
            },
        )
        .unwrap();
    packages
        .insert(
            package("agent", 1),
            Declaration {
                host: Some(agent_entry),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        )
        .unwrap();

    // Strict DAG: ui -> bridge -> agent -> tools (plus bridge -> tools, ui -> tools).
    let input: Input = serde_json::from_value(json!({
        "instances": {
            "tools": {
                "key": Uuid::from_u128(100),
                "package": { "source": "pinned", "package": package("multi-plugin", 1) },
                "usePackage": { "hostEntry": "tools" }
            },
            "agent": {
                "key": Uuid::from_u128(101),
                "package": { "source": "pinned", "package": package("agent", 1) },
                "usePackage": "host",
                "bindings": {
                    "toolProviders": [{ "kind": "instance", "path": ["tools"], "export": "tools" }]
                }
            },
            "bridge": {
                "key": Uuid::from_u128(102),
                "package": { "source": "pinned", "package": package("multi-plugin", 1) },
                "usePackage": { "hostEntry": "bridge" },
                "bindings": {
                    "agent": [{ "kind": "instance", "path": ["agent"], "export": "agent" }],
                    "tools": [{ "kind": "instance", "path": ["tools"], "export": "tools" }]
                }
            },
            "ui": {
                "key": Uuid::from_u128(103),
                "package": { "source": "pinned", "package": package("multi-plugin", 1) },
                "usePackage": "ui",
                "bindings": {
                    "bridge": [{ "kind": "instance", "path": ["bridge"], "export": "bridge" }],
                    "tools": [{ "kind": "instance", "path": ["tools"], "export": "tools" }]
                }
            }
        }
    }))
    .unwrap();

    let plan = Plan::prepare(&input, &packages, &RemoteExports::new()).unwrap();
    assert!(instance(&plan, &["tools"]).host_entry().is_some());
    assert!(instance(&plan, &["bridge"]).host_entry().is_some());
    assert_eq!(
        instance(&plan, &["agent"]).bindings["toolProviders"].len(),
        1
    );
    assert_eq!(instance(&plan, &["bridge"]).bindings["agent"].len(), 1);
    assert_eq!(instance(&plan, &["bridge"]).bindings["tools"].len(), 1);
    assert_eq!(instance(&plan, &["ui"]).bindings["bridge"].len(), 1);
    assert_eq!(instance(&plan, &["ui"]).bindings["tools"].len(), 1);

    // Unknown named host entry fails cleanly.
    let mut bad_input = input;
    bad_input.instances.get_mut("tools").unwrap().use_package =
        PackageUse::HostEntry("missing".into());
    let err = Plan::prepare(&bad_input, &packages, &RemoteExports::new())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("missing"),
        "expected missing host entry diagnostic, got: {err}"
    );
}

#[test]
fn upgraded_consumer_accepts_legacy_provider_with_omitted_optional_output_field() {
    use crate::contract::{Method, MethodMode};

    let tool_provider_contract = |with_presentation: bool| {
        let mut props = json!({
            "name": { "type": "string", "minLength": 1 },
            "description": { "type": "string", "minLength": 1 },
            "inputSchema": true,
            "nestable": { "type": "boolean", "default": true }
        });
        if with_presentation {
            props["presentation"] = json!({ "type": ["string", "null"] });
        }
        Contract {
            name: "maka.agent.ToolProvider".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([(
                    "listTools".into(),
                    Method {
                        mode: MethodMode::Query,
                        progress: None,
                        input: json!({ "type": "object", "additionalProperties": false }).into(),
                        output: json!({
                            "$defs": {
                                "AgentToolProviderTool": {
                                    "type": "object",
                                    "properties": props,
                                    "additionalProperties": false,
                                    "required": ["name", "description", "inputSchema"]
                                }
                            },
                            "type": "object",
                            "properties": {
                                "tools": {
                                    "type": "array",
                                    "items": { "$ref": "#/$defs/AgentToolProviderTool" }
                                }
                            },
                            "additionalProperties": false,
                            "required": ["tools"]
                        })
                        .into(),
                        resources: BTreeMap::new(),
                    },
                )]),
            },
        }
    };

    let make_host =
        |id: &str, imports: BTreeMap<String, Import>, exports: BTreeMap<String, Export>| {
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: id.into(),
                    },
                    configuration: json!({ "type": "object" }).into(),
                    imports,
                    exports,
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            }
        };
    let make_agent = |c: Contract| {
        make_host(
            "maka.agent.agent",
            BTreeMap::from([(
                "toolProviders".into(),
                Import {
                    contract: c,
                    cardinality: Cardinality::Many { min: 0, max: 32 },
                },
            )]),
            BTreeMap::new(),
        )
    };
    let make_provider = |c: Contract| {
        make_host(
            "community.legacy-plugin",
            BTreeMap::new(),
            BTreeMap::from([(
                "tools".into(),
                Export {
                    contract: c,
                    availability: Availability::Required,
                },
            )]),
        )
    };

    let input: Input = serde_json::from_value(json!({
        "instances": {
            "agent": {
                "key": Uuid::from_u128(201),
                "package": { "source": "pinned", "package": package("agent", 2) },
                "usePackage": "host",
                "bindings": {
                    "toolProviders": [{ "kind": "instance", "path": ["legacy-plugin"], "export": "tools" }]
                }
            },
            "legacy-plugin": {
                "key": Uuid::from_u128(202),
                "package": { "source": "pinned", "package": package("legacy-plugin", 1) },
                "usePackage": "host"
            }
        }
    }))
    .unwrap();

    // Upgraded Agent (accepts optional `presentation`) cleanly plans existing legacy ToolProvider@1 binding.
    let mut upgraded = Packages::default();
    upgraded
        .insert(
            package("agent", 2),
            make_agent(tool_provider_contract(true)),
        )
        .unwrap();
    upgraded
        .insert(
            package("legacy-plugin", 1),
            make_provider(tool_provider_contract(false)),
        )
        .unwrap();
    let plan = Plan::prepare(&input, &upgraded, &RemoteExports::new()).unwrap();
    assert_eq!(
        instance(&plan, &["agent"]).bindings["toolProviders"].len(),
        1
    );

    // Open-world output evolution: legacy consumer snapshot (with additionalProperties: false)
    // accepts a newer provider adding an optional output field like `presentation`.
    let mut reverse = Packages::default();
    reverse
        .insert(
            package("agent", 2),
            make_agent(tool_provider_contract(false)),
        )
        .unwrap();
    reverse
        .insert(
            package("legacy-plugin", 1),
            make_provider(tool_provider_contract(true)),
        )
        .unwrap();
    assert!(Plan::prepare(&input, &reverse, &RemoteExports::new()).is_ok());

    // Breaking output change (wrong type for an existing required field) is still rejected
    // with consumer/provider/method context.
    let mut broken_contract = tool_provider_contract(false);
    if let Interface::Service { methods } = &mut broken_contract.interface {
        methods.get_mut("listTools").unwrap().output = json!({
            "type": "object",
            "properties": { "tools": { "type": "string" } },
            "required": ["tools"],
            "additionalProperties": false
        })
        .into();
    }
    let mut broken = Packages::default();
    broken
        .insert(
            package("agent", 2),
            make_agent(tool_provider_contract(false)),
        )
        .unwrap();
    broken
        .insert(package("legacy-plugin", 1), make_provider(broken_contract))
        .unwrap();
    let diag = Plan::prepare_diagnosed(&input, &broken, &RemoteExports::new()).unwrap_err();
    assert!(matches!(diag.error, Error::Contract(_)));
    assert_eq!(
        diag.instance.as_ref().map(|n| n.path.as_slice()),
        Some(&["agent".to_string()][..])
    );
    assert_eq!(
        diag.provider.as_ref().map(|n| n.path.as_slice()),
        Some(&["legacy-plugin".to_string()][..])
    );
    let msg = diag.error.to_string();
    assert!(
        msg.contains("listTools")
            && msg.contains("output")
            && msg.contains("agent")
            && msg.contains("legacy-plugin"),
        "expected full edge diagnostic, got: {msg}"
    );

    // Disabling the incompatible provider omits it from Many { min: 0 } without deleting wiring.
    let mut disabled_broken = input.clone();
    disabled_broken
        .instances
        .get_mut("legacy-plugin")
        .unwrap()
        .disabled = true;
    let plan = Plan::prepare(&disabled_broken, &broken, &RemoteExports::new()).unwrap();
    assert!(instance(&plan, &["agent"]).bindings["toolProviders"].is_empty());
}

#[test]
fn missing_export_on_forwarded_chain_attributes_immediate_referrer_independent_of_key_order() {
    let mut packages = Packages::default();
    let empty_entry = || {
        let mut host = entry();
        host.configuration = json!({ "type": "object" }).into();
        host
    };
    let mut gateway_host = empty_entry();
    gateway_host.imports.insert(
        "upstream".into(),
        Import {
            contract: contract(),
            cardinality: Cardinality::Optional,
        },
    );
    packages
        .insert(
            package("builtin.gateway", 1),
            Declaration {
                host: Some(gateway_host),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        )
        .unwrap();
    packages
        .insert(
            package("thirdparty.forward", 1),
            Declaration {
                host: None,
                hosts: BTreeMap::new(),
                ui: None,
                composition: Some(Template {
                    ui: None,
                    parameters: BTreeMap::new(),
                    imports: BTreeMap::from([(
                        "upstream".into(),
                        Import {
                            contract: contract(),
                            cardinality: Cardinality::One,
                        },
                    )]),
                    exports: BTreeMap::from([(
                        "api".into(),
                        Target::Import {
                            name: "upstream".into(),
                        },
                    )]),
                    children: BTreeMap::new(),
                }),
            },
        )
        .unwrap();
    // Agent no longer exports 'api'.
    packages
        .insert(
            package("builtin.agent", 2),
            Declaration {
                host: Some(empty_entry()),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        )
        .unwrap();

    for (gateway_key, forward_key) in [(1u128, 2u128), (2u128, 1u128)] {
        let mut gateway = node(gateway_key, package("builtin.gateway", 1), PackageUse::Host);
        gateway
            .bindings
            .insert("upstream".into(), vec![local(&["forward"], "api")]);
        let mut forward = node(
            forward_key,
            package("thirdparty.forward", 1),
            PackageUse::Composition,
        );
        forward
            .bindings
            .insert("upstream".into(), vec![local(&["agent"], "api")]);
        let agent = node(3, package("builtin.agent", 2), PackageUse::Host);
        let input = Input {
            base: None,
            ui: None,
            instances: BTreeMap::from([
                ("gateway".into(), gateway),
                ("forward".into(), forward),
                ("agent".into(), agent),
            ]),
        };
        let diag = Plan::prepare_diagnosed(&input, &packages, &RemoteExports::new()).unwrap_err();
        assert_eq!(
            diag.instance.as_ref().map(|n| n.path.as_slice()),
            Some(&["forward".to_string()][..]),
            "immediate referrer must be forward regardless of UUID order ({gateway_key}, {forward_key}): {}",
            diag.error
        );
        assert_eq!(
            diag.provider.as_ref().map(|n| n.path.as_slice()),
            Some(&["agent".to_string()][..])
        );
    }
}

#[test]
fn dependency_cycle_diagnostic_reports_all_cycle_participants_with_packages() {
    let make_service = |import_name: &str, export_name: &str, card: Cardinality| {
        let mut host = entry();
        host.configuration = json!({ "type": "object" }).into();
        host.imports.insert(
            import_name.into(),
            Import {
                contract: contract(),
                cardinality: card,
            },
        );
        host.exports.insert(
            export_name.into(),
            Export {
                contract: contract(),
                availability: Availability::Required,
            },
        );
        Declaration {
            host: Some(host),
            hosts: BTreeMap::new(),
            ui: None,
            composition: None,
        }
    };
    let mut packages = Packages::default();
    packages
        .insert(
            package("builtin.a", 1),
            make_service("ext", "a", Cardinality::Optional),
        )
        .unwrap();
    packages
        .insert(
            package("thirdparty.x", 1),
            make_service("b", "x", Cardinality::One),
        )
        .unwrap();
    packages
        .insert(
            package("builtin.b", 1),
            make_service("a", "b", Cardinality::One),
        )
        .unwrap();

    let mut a = node(1, package("builtin.a", 1), PackageUse::Host);
    a.bindings.insert("ext".into(), vec![local(&["x"], "x")]);
    let mut x = node(2, package("thirdparty.x", 1), PackageUse::Host);
    x.bindings.insert("b".into(), vec![local(&["b"], "b")]);
    let mut b = node(3, package("builtin.b", 1), PackageUse::Host);
    b.bindings.insert("a".into(), vec![local(&["a"], "a")]);
    let input = Input {
        base: None,
        ui: None,
        instances: BTreeMap::from([("a".into(), a), ("x".into(), x), ("b".into(), b)]),
    };
    let diag = Plan::prepare_diagnosed(&input, &packages, &RemoteExports::new()).unwrap_err();
    assert!(
        diag.error
            .to_string()
            .contains("cyclic capability dependency")
    );
    // x has an optional incoming edge from a, so it is ranked first ahead of required nodes.
    let paths: Vec<String> = diag.cycle.iter().map(|n| n.path.join("/")).collect();
    assert_eq!(paths, vec!["x", "a", "b"]);
    assert_eq!(
        diag.cycle[0].package.as_ref().map(|p| p.id.as_str()),
        Some("thirdparty.x")
    );
}
