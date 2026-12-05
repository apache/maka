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
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};
use nsh_testing::Headless;

#[nsh_core::element::class]
struct RoleHost;
#[nsh_core::element::class]
impl RoleHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start(idiom: Idiom) -> Headless {
    let mut registry = crate::bindings::ui_registry();
    registry.value("host", || Instance::new(RoleHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: std::path::Path::new("tests/fixtures/role-settings.tsx")
            .canonicalize()
            .unwrap(),
        minify: false,
        split: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")),
        ..Default::default()
    })
    .unwrap();
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(520.0), px(900.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    config.host.handle("fixture.outcome", |call| {
        call.resolve(serde_json::Value::Null);
    });
    Headless::start(config).unwrap()
}

#[test]
fn role_settings_has_no_manual_refresh_and_saves_follow_default_roles() {
    let mut app = start(Idiom::Desktop);
    app.wait_for("text:No roles yet.").unwrap();
    assert!(!app.screen().shows("Refresh"));
    assert!(!app.screen().shows("Refresh models"));

    app.press("id:new").unwrap();
    app.wait_for("text:Follow default").unwrap();
    app.type_text("label:Role name", "Reviewer").unwrap();
    app.type_text("label:Description", "Review Rust").unwrap();
    app.type_text(
        "label:Role instruction",
        "# Review\nPreserve complete instructions",
    )
    .unwrap();
    app.press("role:button[Save role]").unwrap();
    app.wait_for("text:Reviewer").unwrap();
    app.wait_for("text:/Review Rust · Follow default/").unwrap();
}

#[test]
fn role_settings_desktop_and_terminal_keep_conflicting_drafts_and_localize() {
    for idiom in [Idiom::Desktop, Idiom::Terminal] {
        let mut app = start(idiom);
        app.wait_for("text:No roles yet.").unwrap();
        app.press("id:new").unwrap();
        app.type_text("label:Role name", "Reviewer").unwrap();
        app.type_text("label:Description", "Review Rust").unwrap();
        app.type_text(
            "label:Role instruction",
            "# Review\nPreserve complete instructions",
        )
        .unwrap();
        app.press("role:button[Choose model]").unwrap();
        app.wait_for("label:Search models and sources").unwrap();
        app.press("role:button[Test model]").unwrap();
        assert!(!app.screen().shows("Search models and sources"));
        app.press("role:button[Save role]").unwrap();
        app.wait_for("text:Reviewer").unwrap();
        app.press("role:button[Reviewer]").unwrap();
        app.wait_for("label:Role instruction").unwrap();
        assert_eq!(
            app.screen().input_text("label:Role instruction").unwrap(),
            Some("# Review\nPreserve complete instructions".into())
        );
        app.press("id:conflict").unwrap();
        app.type_text("label:Description", " locally edited")
            .unwrap();
        app.press("role:button[Save role]").unwrap();
        app.wait_for("text:This role changed on disk. Reload it before saving again.")
            .unwrap();
        assert!(
            app.screen()
                .input_text("label:Description")
                .unwrap()
                .unwrap()
                .contains("locally edited")
        );
        app.press("id:zh").unwrap();
        app.wait_for("label:角色名称").unwrap();
        app.press("id:tw").unwrap();
        app.wait_for("label:角色名稱").unwrap();
    }
}

#[test]
fn applied_role_details_render_human_labels_boundaries_and_keep_snapshot_after_deletion() {
    let mut app = start(Idiom::Desktop);
    app.wait_for("text:No roles yet.").unwrap();
    app.host()
        .send("fixture.details", serde_json::json!({}))
        .unwrap();
    app.wait_for("text:/Role backend: Test model · Local · high/")
        .unwrap();
    app.wait_for("text:/Current model: switched · low/")
        .unwrap();
    app.wait_for("text:/Read-only · Worktree · Skills: deep-code-review/")
        .unwrap();
    app.wait_for("text:/保留完整的角色指令/").unwrap();
    assert!(app.screen().shows("Reviewer (@reviewer)"));
}

#[test]
fn role_settings_selects_installed_and_custom_skills_and_removes_chips() {
    let mut app = start(Idiom::Desktop);
    app.wait_for("text:No roles yet.").unwrap();
    app.press("id:new").unwrap();
    app.wait_for("role:button[Choose skills]").unwrap();
    app.type_text("label:Role name", "Skill Reviewer").unwrap();

    app.press("role:button[Choose skills]").unwrap();
    app.wait_for("label:Search skills").unwrap();
    app.wait_for("text:deep-code-review").unwrap();
    assert!(!app.screen().shows("Shadowed duplicate"));

    app.press("role:button[deep-code-review]").unwrap();
    app.press("role:button[simplify-audit]").unwrap();
    app.type_text("label:Search skills", "team-playbook")
        .unwrap();
    app.wait_for(r#"text:Add "team-playbook""#).unwrap();
    app.press(r#"role:button[Add "team-playbook"]"#).unwrap();
    // Dismiss the popover before removing a chip and saving.
    app.press("role:button[Choose skills]").unwrap();

    app.wait_for("label:Remove skill deep-code-review").unwrap();
    app.wait_for("text:· Disabled").unwrap();
    app.wait_for("text:· Unavailable").unwrap();
    app.press("label:Remove skill simplify-audit").unwrap();
    assert!(!app.screen().shows("· Disabled"));

    app.press("role:button[Save role]").unwrap();
    app.wait_for("text:Skill Reviewer").unwrap();
    app.wait_for("text:/deep-code-review, team-playbook/")
        .unwrap();
}
