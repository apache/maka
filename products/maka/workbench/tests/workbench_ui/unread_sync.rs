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

use std::path::Path;

use nsh_core::{
    Size,
    element::Instance,
    geometry::px,
    platform::{Environment, Idiom, Os},
};

#[nsh_core::element::class]
struct UnreadSyncHost;

#[nsh_core::element::class]
impl UnreadSyncHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }
}

fn unread_sync_app() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(UnreadSyncHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/unread-sync.tsx")
            .canonicalize()
            .unwrap(),
        minify: false,
        split: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(manifest_dir.join("../../..")),
        ..Default::default()
    })
    .unwrap();
    nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport: Size::new(px(400.0), px(300.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

#[test]
fn browsing_and_active_or_unread_sync_optimistically_commit_authoritatively_and_reject_stale_regression()
 {
    let mut app = unread_sync_app();
    app.wait_for("text:main=true:5:m-1 badge=1 merged=true:5:m-2 markers=v1/v1")
        .unwrap();

    // 1. Optimistic clear clears browsing, badge, and merged sidebar projection immediately.
    app.send_host_event("start-optimistic-mark-read", serde_json::json!(null))
        .unwrap();
    app.wait_for("text:main=false:5:m-1 badge=0 merged=false:5:m-2 markers=v1/v1")
        .unwrap();

    // 2. Rollback on RPC failure/rejection restores the unread indicator immediately.
    app.send_host_event("rollback-optimistic-mark-read", serde_json::json!(null))
        .unwrap();
    app.wait_for("text:main=true:5:m-1 badge=1 merged=true:5:m-2 markers=v1/v1")
        .unwrap();

    // 3. Re-dispatch optimistic clear, then commit authoritative markRead result.session at the
    // real unchanged revision 5 (lastReadMessageId advances m-1 -> m-2).
    app.send_host_event("start-optimistic-mark-read", serde_json::json!(null))
        .unwrap();
    app.wait_for("text:main=false:5:m-1 badge=0 merged=false:5:m-2 markers=v1/v1")
        .unwrap();
    app.send_host_event("commit-authoritative-read", serde_json::json!(null))
        .unwrap();
    app.wait_for("text:main=false:5:m-2 badge=0 merged=false:5:m-2 markers=v1/v1")
        .unwrap();

    // 4. Stale in-flight catalog push at the exact same revision 5 (hasUnread: true, m-2) arrives
    // on both streams (v2/v2) and must never bounce unread back.
    app.send_host_event("push-stale-catalog", serde_json::json!(null))
        .unwrap();
    app.wait_for("text:main=false:5:m-2 badge=0 merged=false:5:m-2 markers=v2/v2")
        .unwrap();

    // 5. A genuinely new unread reply m-3 at the same revision 5 surfaces immediately (v3/v3).
    app.send_host_event("push-new-unread", serde_json::json!(null))
        .unwrap();
    app.wait_for("text:main=true:5:m-2 badge=1 merged=true:5:m-3 markers=v3/v3")
        .unwrap();

    // 6. A late markRead(m-2) reply arriving after m-3 at the same revision 5 must not swallow m-3.
    app.send_host_event("apply-late-stale-mark-read", serde_json::json!(null))
        .unwrap();
    app.wait_for("text:main=true:5:m-2 badge=1 merged=true:5:m-3 markers=v4/v4")
        .unwrap();
}
