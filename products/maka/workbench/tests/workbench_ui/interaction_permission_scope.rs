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
use std::time::Duration;

use nsh_core::{
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct PermissionScopeTestHost;

#[nsh_core::element::class]
impl PermissionScopeTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start_permission_scope_app(width: f32, height: f32) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(PermissionScopeTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/interaction-permission-scope.tsx")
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
        viewport: Size::new(px(width), px(height)),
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
fn permission_grant_scope_stays_pinned_and_clickable_with_long_command_in_narrow_column() {
    let viewport_width = 340.0;
    let viewport_height = 620.0;
    let mut app = start_permission_scope_app(viewport_width, viewport_height);
    app.wait_for("id:approval-grant-scope").unwrap();
    app.wait(Duration::from_millis(400)).unwrap();

    let scroll = app
        .screen()
        .layout("id:interaction-request-scroll")
        .unwrap()
        .expect("request scroll container should be laid out")
        .bounds;
    let scope = app
        .screen()
        .layout("id:approval-grant-scope")
        .unwrap()
        .expect("grant scope selector should be laid out")
        .bounds;
    let once = app
        .screen()
        .layout("id:approval-grant-scope-once")
        .unwrap()
        .expect("This call segment should be laid out")
        .bounds;
    let run = app
        .screen()
        .layout("id:approval-grant-scope-run")
        .unwrap()
        .expect("This run segment should be laid out")
        .bounds;
    let session = app
        .screen()
        .layout("id:approval-grant-scope-session")
        .unwrap()
        .expect("This session segment should be laid out")
        .bounds;
    let allow = app
        .screen()
        .layout("role:button[Allow]")
        .unwrap()
        .expect("Allow button should be laid out")
        .bounds;

    // Scroll body stays capped at 336pt and grant scope sits pinned below it inside the viewport.
    assert!(
        scroll.size.height <= px(336.5),
        "scroll container should respect 336pt cap, got {:?}",
        scroll
    );
    assert!(
        scope.origin.y >= scroll.origin.y + scroll.size.height - px(0.5),
        "grant scope ({scope:?}) must sit below the scrollable body ({scroll:?})"
    );
    assert!(
        scope.origin.x >= px(0.0) && scope.origin.x + scope.size.width <= px(viewport_width),
        "grant scope ({scope:?}) must stay horizontally inside {viewport_width}pt narrow viewport"
    );
    assert!(
        scope.origin.y + scope.size.height <= px(viewport_height),
        "grant scope ({scope:?}) must stay vertically inside {viewport_height}pt viewport"
    );
    assert!(
        allow.origin.y + allow.size.height <= px(viewport_height),
        "Allow button ({allow:?}) must stay inside {viewport_height}pt viewport"
    );

    // All three scope segments remain on one readable row without overflowing the card.
    assert!(
        once.size.width > px(30.0) && run.size.width > px(30.0) && session.size.width > px(30.0)
    );
    assert!(once.origin.x + once.size.width <= run.origin.x + px(1.0));
    assert!(run.origin.x + run.size.width <= session.origin.x + px(1.0));
    assert!((once.origin.y - session.origin.y).abs() <= px(1.0));

    // Scrolling the long command body must not shift the pinned grant scope selector.
    let scope_y_before_scroll = scope.origin.y;
    app.scroll("id:interaction-request-scroll", px(220.0))
        .unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    let scope_after_scroll = app
        .screen()
        .layout("id:approval-grant-scope")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        (scope_after_scroll.origin.y - scope_y_before_scroll).abs() <= px(0.5),
        "pinned grant scope should not move when scrolling body: before={scope_y_before_scroll:?}, after={:?}",
        scope_after_scroll.origin.y
    );

    // Default selection is 'once'; switching directly to 'session' submits scope='session'.
    assert!(
        app.screen()
            .selected("id:approval-grant-scope-once")
            .unwrap()
    );
    app.press("id:approval-grant-scope-session").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(
        app.screen()
            .selected("id:approval-grant-scope-session")
            .unwrap()
    );
    app.press("role:button[Allow]").unwrap();
    app.wait_for("text:Access allowed · This session").unwrap();
    let submitted = app
        .screen()
        .match_texts("id:submitted-answer")
        .unwrap()
        .join("");
    assert!(
        submitted.contains("\"scope\":\"session\""),
        "expected submitted payload to contain scope=session, got {submitted}"
    );
    assert!(!app.screen().matches("id:approval-grant-scope").unwrap());
}

#[test]
fn permission_grant_scope_aligns_inline_on_wide_column_and_respects_variants() {
    let mut app = start_permission_scope_app(760.0, 640.0);
    app.wait_for("id:approval-grant-scope").unwrap();
    app.wait(Duration::from_millis(400)).unwrap();

    // On a wide column, the segmented scope control shares one clean row with Deny/Allow.
    let scope = app
        .screen()
        .layout("id:approval-grant-scope")
        .unwrap()
        .unwrap()
        .bounds;
    let deny = app
        .screen()
        .layout("role:button[Deny]")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        scope.origin.x + scope.size.width <= deny.origin.x,
        "wide footer should place scope ({scope:?}) to the left of Deny ({deny:?})"
    );
    assert!(
        (scope.center().y - deny.center().y).abs() <= px(2.0),
        "wide footer should vertically align scope ({scope:?}) and Deny ({deny:?})"
    );

    // Without a toolUseId, 'once' is omitted and default scope falls back to 'run'.
    app.press("role:button[Scenario no_tool]").unwrap();
    app.wait_for("id:approval-grant-scope-run").unwrap();
    assert!(
        !app.screen()
            .matches("id:approval-grant-scope-once")
            .unwrap()
    );
    assert!(
        app.screen()
            .selected("id:approval-grant-scope-run")
            .unwrap()
    );
    app.press("role:button[Allow]").unwrap();
    app.wait_for("text:Access allowed · This run").unwrap();
    let submitted = app
        .screen()
        .match_texts("id:submitted-answer")
        .unwrap()
        .join("");
    assert!(
        submitted.contains("\"scope\":\"run\""),
        "expected submitted payload to contain scope=run, got {submitted}"
    );

    // Child decision approvals (session_approval) keep the grant scope selector hidden.
    app.press("role:button[Scenario child]").unwrap();
    app.wait_for("role:button[Approve child decision]").unwrap();
    assert!(!app.screen().matches("id:approval-grant-scope").unwrap());
    assert!(
        !app.screen()
            .matches("id:approval-grant-scope-label")
            .unwrap()
    );
}
