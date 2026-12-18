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

//! Protected Layer-1 composition planner & boundary invariants for `maka-plugin-core`.

use maka_plugin_core::{
    Error,
    authorization::SessionBoundary,
    composition::{Configuration, Input, Node, PackageUse, Target},
    contract::{Availability, Cardinality, Contract, Export, Import, Interface, Transport},
    package::{Declaration, EntryDeclaration, Implementation, PackageRef, Packages, Realm},
    plan::Plan,
};
use maka_sandbox::{Approval, Mode, workspace::WorkspaceOrigin};
use proptest::prelude::*;
use serde_json::json;
use std::collections::BTreeMap;
use uuid::Uuid;

fn pkg_ref(idx: usize) -> PackageRef {
    PackageRef {
        id: format!("inv.node.{idx}"),
        revision: format!("sha256-{:064x}", idx + 1),
    }
}

fn shared_contract() -> Contract {
    Contract {
        name: "inv.Signal".into(),
        version: 1,
        transport: Transport::Local,
        interface: Interface::Value {
            schema: json!({"type": "object"}).into(),
        },
    }
}

fn has_cycle(n: usize, edges: &[(usize, usize)]) -> bool {
    let mut state = vec![0u8; n];
    fn dfs(u: usize, edges: &[(usize, usize)], state: &mut [u8]) -> bool {
        state[u] = 1;
        for &(src, dst) in edges {
            if src == u {
                if state[dst] == 1 {
                    return true;
                }
                if state[dst] == 0 && dfs(dst, edges, state) {
                    return true;
                }
            }
        }
        state[u] = 2;
        false
    }
    for u in 0..n {
        if state[u] == 0 && dfs(u, edges, &mut state) {
            return true;
        }
    }
    false
}

fn build_graph_input(n: usize, edges: &[(usize, usize)]) -> (Input, Packages) {
    let mut packages = Packages::default();
    let mut instances = BTreeMap::new();

    for i in 0..n {
        let mut imports = BTreeMap::new();
        let mut bindings = BTreeMap::new();
        for (edge_idx, &(src, dst)) in edges.iter().enumerate() {
            if src == i {
                let imp_name = format!("dep_{edge_idx}");
                imports.insert(
                    imp_name.clone(),
                    Import {
                        contract: shared_contract(),
                        cardinality: Cardinality::One,
                    },
                );
                bindings.insert(
                    imp_name,
                    vec![Target::Instance {
                        path: vec![format!("n{dst}")],
                        export: "out".into(),
                    }],
                );
            }
        }
        let decl = Declaration {
            host: Some(EntryDeclaration {
                implementation: Implementation::JavaScript {
                    module: "index.mjs".into(),
                    realm: Realm::Dedicated,
                },
                configuration: json!({"type": "object"}).into(),
                imports,
                exports: BTreeMap::from([(
                    "out".into(),
                    Export {
                        contract: shared_contract(),
                        availability: Availability::Required,
                    },
                )]),
            }),
            hosts: BTreeMap::new(),
            ui: None,
            composition: None,
        };
        packages.insert(pkg_ref(i), decl).expect("insert package");
        instances.insert(
            format!("n{i}"),
            Node {
                key: Uuid::from_u128((i as u128) + 1),
                package: pkg_ref(i).into(),
                use_package: PackageUse::Host,
                configuration: Configuration::default(),
                parameters: Configuration::default(),
                bindings,
                disabled: false,
                overrides: Vec::new(),
            },
        );
    }

    (
        Input {
            base: None,
            ui: None,
            instances,
        },
        packages,
    )
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn composition_planner_accepts_every_dag_and_rejects_every_cycle(
        n in 2usize..7,
        raw_edges in prop::collection::vec((0usize..6, 0usize..6), 0..10),
    ) {
        let edges: Vec<(usize, usize)> = raw_edges
            .into_iter()
            .map(|(a, b)| (a % n, b % n))
            .collect();
        let cyclic = has_cycle(n, &edges);
        let (input, packages) = build_graph_input(n, &edges);

        let planned = Plan::prepare(&input, &packages, &BTreeMap::new());
        if cyclic {
            prop_assert!(
                matches!(planned, Err(Error::Composition(_))),
                "expected cyclic graph (n={n}, edges={edges:?}) to fail with Composition error, got {planned:?}"
            );
        } else {
            let plan = planned.expect("acyclic graph must plan cleanly");
            prop_assert_eq!(plan.instances().len(), n);
            // Every resolved binding must point at an existing planned provider instance.
            for instance in plan.instances().values() {
                for targets in instance.bindings.values() {
                    for binding in targets {
                        match &binding.provider {
                            maka_plugin_core::plan::Provider::Local { instance: provider_id, export } => {
                                prop_assert!(plan.instances().contains_key(provider_id));
                                prop_assert_eq!(export, "out");
                            }
                            maka_plugin_core::plan::Provider::Remote { .. } => {
                                prop_assert!(false, "unexpected remote provider in local DAG");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn session_boundary_rejects_control_whitespace_nul_and_js_unsafe_revisions(
        session_id in r"[a-zA-Z0-9_\- \t\n\r\x00]{0,24}",
        boundary_revision in prop_oneof![0u64..(1u64 << 53), (1u64 << 53)..u64::MAX],
        cwd in "[/a-zA-Z0-9_.\x00]{0,24}",
    ) {
        let boundary = SessionBoundary {
            workspace_origin: WorkspaceOrigin::Selected,
            session_id: session_id.clone(),
            boundary_revision,
            sandbox_mode: Mode::WorkspaceWrite,
            approval_policy: Approval::OnRequest,
            cwd: cwd.clone(),
        };

        let expected_ok = !session_id.is_empty()
            && !session_id
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
            && boundary_revision < (1u64 << 53)
            && !cwd.is_empty()
            && !cwd.contains('\0');

        prop_assert_eq!(boundary.validate().is_ok(), expected_ok);
    }
}
