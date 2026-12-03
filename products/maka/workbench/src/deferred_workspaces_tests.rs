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

use nsh_core::{
    JsonValue, Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};
use nsh_testing::Headless;
use serde_json::json;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime},
};

#[nsh_core::element::class]
struct DeferredHost(Option<Arc<AtomicUsize>>);

#[nsh_core::element::class]
impl DeferredHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
    #[getter]
    pub fn initial_session(&self) -> JsonValue {
        JsonValue::Null
    }
    #[getter]
    pub fn root_id(&self) -> String {
        "test".into()
    }
    pub fn refresh(&self) {}
    pub fn refresh_directory(&self) {}
    pub fn notify_network_change(&self) {}
    pub fn list_roots(&self) -> Vec<crate::bindings::RootInfo> {
        let Some(admission) = &self.0 else {
            return vec![];
        };
        let generation = admission.load(Ordering::Relaxed);
        vec![crate::bindings::RootInfo {
            root_id: "remote".into(),
            name: "Remote computer".into(),
            kind: crate::bindings::RootKind::Remote,
            state: if generation != 0 {
                crate::bindings::RootConnectionState::Direct
            } else {
                crate::bindings::RootConnectionState::Offline
            },
            rtt_ms: (generation != 0).then_some(12),
            last_error: None,
            connected: generation != 0,
            connecting: false,
            mirrored: true,
            admission: (generation != 0).then(|| generation.to_string()),
            host_fs: false,
            endpoints: vec![],
        }]
    }
    pub fn root_pending_writes(&self, _root: String) -> JsonValue {
        json!([])
    }
    pub async fn scope_root(this: Instance<Self>, root: String) -> Instance<RoomScope> {
        drop(this);
        assert_eq!(root, "remote");
        Instance::new(RoomScope)
    }
    pub fn read_mirror(&self, request: JsonValue) -> JsonValue {
        assert_eq!(request["rootId"], "remote");
        assert_eq!(request["kind"], "transcript");
        let session = request["sessionId"].as_str().unwrap();
        json!({"kind":"ready","value":{
            "rootId":"remote","sessionId":session,"kind":"room","title":"Offline Room",
            "lastSyncedAtMs":1,"nextCursor":null,
            "messages":[{
                "messageId":"offline-message","role":"assistant","createdAtMs":1,
                "bodyText":format!("Offline transcript: {session}")
            }],
            "pendingApprovals":[{
                "requestId":"waiting","summary":"Allow changes to workspace","createdAtMs":1
            }],
        }})
    }
}

#[nsh_core::element::class]
struct RoomScope;

#[nsh_core::element::class]
impl RoomScope {
    pub fn refresh(&self) {}
    pub fn read_ui(&self, _input: JsonValue) -> JsonValue {
        json!({
            "source":{"stateDomain":"remote","deployment":"remote","revision":1},
            "instances":[{
                "instance":["00000000-0000-0000-0000-000000000001"],
                "path":["conv"],"definitionBasis":"fixture","module":"index.js",
                "package":{"id":"fixture.rooms","revision":"sha256-remote-rooms"},
                "configuration":{},"contributions":{
                    "rooms":{"kind":"view","contract":"maka.conversations.rooms"}
                }
            }]
        })
    }
    pub fn subscribe(
        &self,
        _endpoint: String,
        _method: String,
        _input: JsonValue,
    ) -> Instance<RoomScopeStream> {
        Instance::new(RoomScopeStream)
    }
    pub fn bind_ui(
        &self,
        _source: JsonValue,
        _instance: JsonValue,
        _basis: JsonValue,
    ) -> Instance<RoomScopeBindings> {
        Instance::new(RoomScopeBindings)
    }
}

#[nsh_core::element::class]
struct RoomScopeStream;

#[nsh_core::element::class]
impl RoomScopeStream {
    pub async fn next(this: Instance<Self>) -> JsonValue {
        drop(this);
        std::future::pending().await
    }
    pub async fn close(this: Instance<Self>) {
        drop(this);
    }
}

#[nsh_core::element::class]
struct RoomScopeBindings;

#[nsh_core::element::class]
impl RoomScopeBindings {
    #[getter]
    pub fn imports(&self) -> JsonValue {
        json!({})
    }
    pub fn application(&self) -> Instance<RoomScope> {
        Instance::new(RoomScope)
    }
    pub async fn close(this: Instance<Self>) {
        drop(this);
    }
}

fn start(remote: Option<Arc<AtomicUsize>>) -> Headless {
    let mut registry = crate::bindings::ui_registry();
    registry.value("host", {
        let remote = remote.clone();
        move || Instance::new(DeferredHost(remote.clone()))
    });
    let sets = vec![nsh_base::registry(), registry];
    let compile = |entry: &str| {
        nsh_bundler::bundle(&nsh_bundler::BundleOptions {
            entry: std::path::Path::new(entry).canonicalize().unwrap(),
            minify: false,
            split: false,
            ui_sets: sets
                .iter()
                .flat_map(nsh_core::element::Registry::sets)
                .map(Into::into)
                .collect(),
            asset_root_from: Some(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."),
            ),
            ..Default::default()
        })
        .unwrap()
        .code
    };
    let mut capabilities = nsh_engine::Capabilities::all();
    capabilities.host = vec!["*".into()];
    let mut bundle = nsh_engine::Bundle::source(compile("tests/fixtures/deferred-workspaces.tsx"))
        .with_policy(nsh_engine::Policy {
            declared: Some(capabilities),
            ..nsh_engine::Policy::development()
        });
    if remote.is_some() {
        bundle = bundle.with_chunks([nsh_engine::Chunk::source(
            "maka-ui-remote-rooms.js",
            compile("tests/fixtures/remote-rooms.tsx"),
        )]);
    }
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(1080.0), px(800.0)),
        environment: Environment {
            os: Os::Linux,
            idiom: Idiom::Desktop,
            native_focus_scopes: true,
            ..Environment::default()
        },
        clock: nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH),
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(bundle)
    };
    if remote.is_some() {
        let mut params = config.host.params();
        params.insert("remoteRooms".into(), JsonValue::Bool(true));
        config.host.set_params(params);
    }
    Headless::start(config).unwrap()
}

#[test]
fn hidden_workspaces_mount_on_demand_and_serialize_pending_room_opens() {
    let mut app = start(None);

    // Initial empty conversation render must not mount rooms or settings.
    app.wait_for("text:/rooms=0 settings=0 init=none opened= selected=none/")
        .unwrap();

    // Aborted workspace switch (conversation leave() returns false) must not mount rooms.
    app.host()
        .send("openRoom", serde_json::json!("room-aborted"))
        .unwrap();
    app.wait_for(
        "text:/rooms=0 settings=0 init=none opened= selected=none res=room-aborted:false/",
    )
    .unwrap();

    // Allow leaving: first openSession mounts rooms directly on room-a (not saved room-saved),
    // and a second open before attach supersedes the first.
    app.host()
        .send("allowLeave", serde_json::json!(true))
        .unwrap();
    app.host()
        .send("openRoom", serde_json::json!("room-a"))
        .unwrap();
    app.wait_for("text:/rooms=1 settings=0 init=room-a/")
        .unwrap();
    app.host()
        .send("openRoom", serde_json::json!("room-b"))
        .unwrap();
    app.wait_for("text:/res=room-aborted:false,room-a:false/")
        .unwrap();

    // Attaching rooms consumes the latest pending room once and resolves its caller.
    app.host()
        .send("attachRooms", serde_json::json!(null))
        .unwrap();
    app.wait_for("text:/rooms=1 settings=0 init=room-a opened=room-b selected=room-b res=room-aborted:false,room-a:false,room-b:true/")
        .unwrap();

    // Settings mounts on first open and stays resident across close/reopen.
    app.host()
        .send("openSettings", serde_json::json!(null))
        .unwrap();
    app.wait_for("text:/rooms=1 settings=1/").unwrap();
    app.host()
        .send("closeSettings", serde_json::json!(null))
        .unwrap();
    app.host()
        .send("openSettings", serde_json::json!(null))
        .unwrap();
    assert!(app.settle());
    assert!(
        app.screen().matches("text:/rooms=1 settings=1/").unwrap(),
        "unexpected screen texts: {:?}",
        app.screen().texts()
    );
}

#[test]
fn remote_room_selected_from_the_list_stays_open_across_disconnect_and_reconnect() {
    let admission = Arc::new(AtomicUsize::new(1));
    let mut app = start(Some(admission.clone()));
    app.wait_for("text:Live Room: room-a").unwrap();
    app.press("label:Room B").unwrap();
    app.wait_for("text:Live Room: room-b").unwrap();

    admission.store(0, Ordering::Relaxed);
    app.fast_forward(Duration::from_secs(15)).unwrap();
    app.wait_for("text:Offline transcript: room-b").unwrap();
    app.wait_for("text:Allow changes to workspace").unwrap();
    app.wait_for("text:Pending approvals").unwrap();
    assert!(
        !app.screen()
            .enabled("label:Remote computer is offline")
            .unwrap()
    );

    admission.store(2, Ordering::Relaxed);
    app.fast_forward(Duration::from_secs(15)).unwrap();
    app.wait_for("text:Live Room: room-b").unwrap();
}
