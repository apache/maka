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
use maka_host_runtime::application::transport::Grant;
use maka_plugin_core::composition::InstanceId;
use serde_json::json;
use uuid::Uuid;

fn endpoint(consumer: u128, import: &str, methods: &[&str], recovery: bool) -> HostEndpoint {
    HostEndpoint {
        consumer: InstanceId(vec![Uuid::from_u128(consumer)]),
        import: import.into(),
        grant: Grant {
            methods: methods.iter().map(|name| (*name).into()).collect(),
            recovery,
        },
    }
}

#[test]
fn rebase_updates_default_routes_without_restoring_or_expanding_grants() {
    let previous = BTreeMap::from([
        (
            "service".into(),
            endpoint(1, "old", &["read", "write"], true),
        ),
        ("retired".into(), endpoint(1, "retired", &["read"], true)),
        ("opted-out".into(), endpoint(1, "optional", &["read"], true)),
        ("redirected".into(), endpoint(1, "default", &["read"], true)),
    ]);
    let target = BTreeMap::from([
        (
            "service".into(),
            endpoint(2, "current", &["read", "write", "erase"], true),
        ),
        ("replacement".into(), endpoint(2, "new", &["read"], true)),
        ("opted-out".into(), endpoint(1, "optional", &["read"], true)),
        ("redirected".into(), endpoint(2, "default", &["read"], true)),
    ]);
    let mut selection: Selection = serde_json::from_value(json!({
        "kind":"public_host",
        "endpoints":{
            "service":endpoint(1, "old", &["read"], false),
            "retired":endpoint(1, "retired", &["read"], false),
            "redirected":endpoint(3, "private", &["read"], false),
            "user-api":endpoint(4, "custom", &["write"], false)
        },
        "productMethods":["retired"],
        "native":[
            {
                "origin":["00000000-0000-0000-0000-000000000001"],
                "consumer":["00000000-0000-0000-0000-000000000001"],
                "provider":["00000000-0000-0000-0000-000000000006"],
                "export":"skills",
                "methods":["prepare","search"],
                "recovery":false
            },
            {
                "origin":["00000000-0000-0000-0000-000000000001"],
                "consumer":["00000000-0000-0000-0000-000000000005"],
                "provider":["00000000-0000-0000-0000-000000000001"],
                "export":"retired-native",
                "methods":["read"],
                "recovery":true
            },
            {
                "origin":["00000000-0000-0000-0000-000000000001"],
                "consumer":["00000000-0000-0000-0000-000000000007"],
                "provider":["00000000-0000-0000-0000-000000000001"],
                "export":"customized-retired",
                "methods":["read"],
                "recovery":false
            },
            {
                "origin":["00000000-0000-0000-0000-000000000001"],
                "consumer":["00000000-0000-0000-0000-000000000001"],
                "provider":["00000000-0000-0000-0000-000000000004"],
                "export":"custom",
                "methods":["write"],
                "recovery":false
            }
        ]
    }))
    .unwrap();
    let previous_native: Vec<NativeGrant> = serde_json::from_value(json!([
        {
            "origin":["00000000-0000-0000-0000-000000000001"],
            "consumer":["00000000-0000-0000-0000-000000000001"],
            "provider":["00000000-0000-0000-0000-000000000006"],
            "export":"skills",
            "methods":["prepare","search"],
            "recovery":false
        },
        {
            "origin":["00000000-0000-0000-0000-000000000001"],
            "consumer":["00000000-0000-0000-0000-000000000005"],
            "provider":["00000000-0000-0000-0000-000000000001"],
            "export":"retired-native",
            "methods":["read"],
            "recovery":true
        },
        {
            "origin":["00000000-0000-0000-0000-000000000001"],
            "consumer":["00000000-0000-0000-0000-000000000007"],
            "provider":["00000000-0000-0000-0000-000000000001"],
            "export":"customized-retired",
            "methods":["read","write"],
            "recovery":true
        },
        {
            "origin":["00000000-0000-0000-0000-000000000001"],
            "consumer":["00000000-0000-0000-0000-000000000008"],
            "provider":["00000000-0000-0000-0000-000000000001"],
            "export":"opted-out-native",
            "methods":["read"],
            "recovery":false
        }
    ]))
    .unwrap();
    let target_native: Vec<NativeGrant> = serde_json::from_value(json!([
        {
            "origin":["00000000-0000-0000-0000-000000000001"],
            "consumer":["00000000-0000-0000-0000-000000000001"],
            "provider":["00000000-0000-0000-0000-000000000006"],
            "export":"skills",
            "methods":["candidates","prepare","search"],
            "recovery":false
        },
        {
            "origin":["00000000-0000-0000-0000-000000000001"],
            "consumer":["00000000-0000-0000-0000-000000000008"],
            "provider":["00000000-0000-0000-0000-000000000001"],
            "export":"opted-out-native",
            "methods":["read","write"],
            "recovery":false
        },
        {
            "origin":["00000000-0000-0000-0000-000000000001"],
            "consumer":["00000000-0000-0000-0000-000000000009"],
            "provider":["00000000-0000-0000-0000-000000000001"],
            "export":"new-default",
            "methods":["read"],
            "recovery":false
        }
    ]))
    .unwrap();

    assert_eq!(
        rebase_endpoints(&mut selection, &previous, &target),
        [
            "/publication/endpoints/retired: remove obsolete product endpoint",
            "/publication/endpoints/service: follow current product binding",
        ]
    );
    assert_eq!(
        rebase_native(&mut selection, &previous_native, &target_native),
        [
            "/publication/native/skills: follow current product grant",
            "/publication/native/retired-native: remove obsolete product grant",
        ]
    );
    selection.validate().unwrap();
    assert_eq!(
        serde_json::to_value(&selection).unwrap(),
        json!({
            "kind":"public_host",
            "endpoints":{
                "service":{
                    "consumer":["00000000-0000-0000-0000-000000000002"],
                    "import":"current","grant":{"methods":["read"],"recovery":false}
                },
                "redirected":{
                    "consumer":["00000000-0000-0000-0000-000000000003"],
                    "import":"private","grant":{"methods":["read"],"recovery":false}
                },
                "user-api":{
                    "consumer":["00000000-0000-0000-0000-000000000004"],
                    "import":"custom","grant":{"methods":["write"],"recovery":false}
                }
            },
            "native":[
                {
                    "origin":["00000000-0000-0000-0000-000000000001"],
                    "consumer":["00000000-0000-0000-0000-000000000001"],
                    "provider":["00000000-0000-0000-0000-000000000006"],
                    "export":"skills",
                    "methods":["candidates","prepare","search"],
                    "recovery":false
                },
                {
                    "origin":["00000000-0000-0000-0000-000000000001"],
                    "consumer":["00000000-0000-0000-0000-000000000007"],
                    "provider":["00000000-0000-0000-0000-000000000001"],
                    "export":"customized-retired",
                    "methods":["read"],
                    "recovery":false
                },
                {
                    "origin":["00000000-0000-0000-0000-000000000001"],
                    "consumer":["00000000-0000-0000-0000-000000000001"],
                    "provider":["00000000-0000-0000-0000-000000000004"],
                    "export":"custom",
                    "methods":["write"],
                    "recovery":false
                }
            ]
        })
    );
}

#[test]
fn a_redirected_endpoint_keeps_its_route_and_reports_its_unavailable_binding() {
    let previous = BTreeMap::from([("external".into(), endpoint(1, "default", &["read"], true))]);
    let mut selection = Selection::PublicHost {
        endpoints: BTreeMap::from([(
            "external".into(),
            endpoint(3, "private-export", &["read"], false),
        )]),
        native: vec![],
        product_methods: Default::default(),
    };
    rebase_endpoints(&mut selection, &previous, &BTreeMap::new());
    let plan = Plan::prepare(
        &Input {
            base: None,
            instances: BTreeMap::new(),
            ui: None,
        },
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    let error = refresh_from_plan(&mut selection, &plan)
        .unwrap_err()
        .to_string();
    assert!(error.contains("endpoint \"external\""), "{error}");
    assert!(error.contains("import \"private-export\""), "{error}");
    assert!(
        error.contains("00000000-0000-0000-0000-000000000003"),
        "{error}"
    );
}

#[test]
fn rebase_admits_new_first_party_product_endpoints_without_overriding_opt_out_or_generic_hosts() {
    let notes = endpoint(2, "notes", &["list", "read", "create"], true);
    let previous = BTreeMap::from([("agent".into(), endpoint(1, "agent", &["list"], true))]);
    let target = BTreeMap::from([
        ("agent".into(), endpoint(1, "agent", &["list"], true)),
        ("notes".into(), notes.clone()),
    ]);

    // 1. Product-managed Host upgrading from pre-notes baseline admits "notes".
    let mut managed = Selection::PublicHost {
        endpoints: BTreeMap::from([("agent".into(), endpoint(1, "agent", &["list"], true))]),
        native: vec![],
        product_methods: ["agent".into()].into_iter().collect(),
    };
    assert_eq!(
        rebase_endpoints(&mut managed, &previous, &target),
        ["/publication/endpoints/notes: publish new product endpoint"]
    );
    let Selection::PublicHost {
        endpoints,
        product_methods,
        ..
    } = &managed;
    assert_eq!(
        serde_json::to_value(endpoints.get("notes")).unwrap(),
        serde_json::to_value(&notes).unwrap()
    );
    assert!(product_methods.contains("notes"));

    // 2. Previously present endpoint opted out by the user stays absent.
    let mut opted_out = Selection::PublicHost {
        endpoints: BTreeMap::from([("agent".into(), endpoint(1, "agent", &["list"], true))]),
        native: vec![],
        product_methods: ["agent".into()].into_iter().collect(),
    };
    assert!(rebase_endpoints(&mut opted_out, &target, &target).is_empty());
    let Selection::PublicHost { endpoints, .. } = &opted_out;
    assert!(!endpoints.contains_key("notes"));

    // 3. Explicit generic Host (empty product_methods) never auto-admits new endpoints.
    let mut generic = Selection::PublicHost {
        endpoints: BTreeMap::from([("agent".into(), endpoint(1, "agent", &["list"], true))]),
        native: vec![],
        product_methods: Default::default(),
    };
    assert!(rebase_endpoints(&mut generic, &previous, &target).is_empty());
    let Selection::PublicHost { endpoints, .. } = &generic;
    assert!(!endpoints.contains_key("notes"));
}
