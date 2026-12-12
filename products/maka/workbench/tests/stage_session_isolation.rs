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
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct StageIsolationHost;

#[nsh_core::element::class]
impl StageIsolationHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }

    pub fn refresh_directory(&self) {}

    pub fn notify_network_change(&self) {}

    pub fn list_roots(&self) -> Vec<maka_workbench::bindings::RootInfo> {
        vec![]
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

fn stage_isolation_app() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(StageIsolationHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/stage-session-isolation.tsx")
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
        viewport: Size::new(px(720.0), px(720.0)),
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
fn explicit_unadmitted_stage_session_is_rejected_and_active_context_is_session_scoped() {
    let mut app = stage_isolation_app();
    app.wait_for(
        "text:state:opened=none:shown=false:full=false:tabs=0:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Explicit background sessionId must not hijack an admitted session's Stage.
    app.press("role:button[Open Background Stage]").unwrap();
    app.wait_for(
        "text:state:opened=false:shown=false:full=false:tabs=0:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Omitted sessionId falls back cleanly to the admitted session (docked, not fullscreen).
    app.press("role:button[Open Default Stage]").unwrap();
    app.wait_for(
        "text:state:opened=true:shown=true:full=false:tabs=1:owner=session-a:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Stage activeContext published on session-a must not leak to split-screen session-b.
    app.press("role:button[Publish Context A]").unwrap();
    app.wait_for(
        "text:state:opened=true:shown=true:full=false:tabs=1:owner=session-a:ctxA=secret-from-a:ctxB=null:ctxAny=secret-from-a",
    )
    .unwrap();
}

#[test]
fn root_scoped_stage_opens_without_session_while_workspace_stage_remains_blocked() {
    let mut app = stage_isolation_app();
    app.wait_for(
        "text:state:opened=none:shown=false:full=false:tabs=0:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Clear all admitted sessions (e.g. blank new-conversation screen).
    app.press("role:button[Clear Sessions]").unwrap();
    app.wait_for(
        "text:state:opened=cleared:shown=false:full=false:tabs=0:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Explicit background sessionId must still be rejected even when no sessions are admitted.
    app.press("role:button[Open Background Stage]").unwrap();
    app.wait_for(
        "text:state:opened=false:shown=false:full=false:tabs=0:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Workspace-owned Stage (files/changes/terminals) remains blocked without a session.
    app.press("role:button[Open Workspace Stage]").unwrap();
    app.wait_for(
        "text:state:opened=false:shown=false:full=false:tabs=0:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Non-workspace plugin Stage opens fullscreen in root scope (owner=none), publishes context
    // only for unscoped readers (never leaking into session-a/session-b).
    app.press("role:button[Open Default Stage]").unwrap();
    app.wait_for(
        "text:state:opened=true:shown=true:full=true:tabs=1:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    app.press("role:button[Publish Context A]").unwrap();
    app.wait_for(
        "text:state:opened=true:shown=true:full=true:tabs=1:owner=none:ctxA=null:ctxB=null:ctxAny=secret-from-a",
    )
    .unwrap();

    // Opening a second root tab keeps both tabs in root scope.
    app.press("role:button[Open Second Stage]").unwrap();
    app.wait_for(
        "text:state:opened=true:shown=true:full=true:tabs=2:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Selecting a session exits fullscreen so the conversation becomes visible beside the root tabs.
    app.press("role:button[Restore Session A]").unwrap();
    app.wait_for(
        "text:state:opened=restored:shown=true:full=false:tabs=2:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Opening another card from inside the root pane stays in root scope and preserves existing root tabs.
    app.press("role:button[Open Third Root Stage]").unwrap();
    app.wait_for(
        "text:state:opened=true:shown=true:full=false:tabs=3:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Going Back in history stays in root scope and keeps all root tabs instead of switching to session-a.
    app.press("role:button[Go Back]").unwrap();
    app.wait_for(
        "text:state:opened=back:shown=true:full=false:tabs=3:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();
    app.press("role:button[Go Back]").unwrap();
    app.wait_for(
        "text:state:opened=back:shown=true:full=false:tabs=3:owner=none:ctxA=null:ctxB=null:ctxAny=secret-from-a",
    )
    .unwrap();

    // Toggling Stage from session-a hides the shown root Stage cleanly instead of wiping its tabs.
    app.press("role:button[Toggle Session A Stage]").unwrap();
    app.wait_for(
        "text:state:opened=toggled:shown=false:full=false:tabs=3:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();
}

#[test]
fn stage_handoff_isolates_prompt_delivery_and_opens_attachments_and_remote_images() {
    let mut app = stage_isolation_app();
    app.wait_for("text:handoff:scope=none:active=none:none:ro=none:ext=none:delivered=none")
        .unwrap();

    // Open session-a Stage, then prompt session-a: delivery succeeds for the active scope.
    app.press("role:button[Open Default Stage]").unwrap();
    app.wait_for(
        "text:handoff:scope=session-a:active=stage:Artideck:ro=none:ext=none:delivered=none",
    )
    .unwrap();
    app.press("role:button[Prompt Session A]").unwrap();
    app.wait_for(
        "text:handoff:scope=session-a:active=stage:Artideck:ro=none:ext=none:delivered=session-a:README.md#L2",
    )
    .unwrap();

    // Unadmitted background session attachment must be rejected without changing active scope.
    app.press("role:button[Open Background Attachment]")
        .unwrap();
    app.wait_for(
        "text:handoff:scope=session-a:active=stage:Artideck:ro=none:ext=none:delivered=session-a:README.md#L2",
    )
    .unwrap();

    // Opening a session-b non-image attachment switches Stage to session-b with a read-only file tab.
    app.press("role:button[Open Attachment B]").unwrap();
    app.wait_for(
        "text:handoff:scope=session-b:active=file:notes.md:ro=true:ext=none:delivered=session-a:README.md#L2",
    )
    .unwrap();

    // Stale prompt delivery targeting session-a must be rejected while Stage is scoped to session-b.
    app.press("role:button[Prompt Session A]").unwrap();
    app.wait_for(
        "text:state:opened=promptA=false:shown=true:full=false:tabs=1:owner=none:ctxA=null:ctxB=null:ctxAny=null",
    )
    .unwrap();

    // Opening a safe HTTPS remote image link in session-b opens an image preview tab with externalUrl fallback.
    app.press("role:button[Open Remote Image B]").unwrap();
    app.wait_for(
        "text:handoff:scope=session-b:active=image:chart.png:ro=none:ext=https://cdn.example.com/chart.png:delivered=session-a:README.md#L2",
    )
    .unwrap();

    // Non-image attachment:<opaque-id> Markdown link resolves real filename via attachmentDescriptor
    // and opens the real DocxDocumentView (never falling back to Binary with an opaque ID title).
    app.press("role:button[Open Docx Attachment Link]").unwrap();
    app.wait_for(
        "text:handoff:scope=session-b:active=file:architecture.docx:ro=true:ext=none:delivered=session-a:README.md#L2",
    )
    .unwrap();
    app.wait_for("text:Rendered from opaque attachment link.")
        .unwrap();
    app.press("role:button[Ask about this file]").unwrap();
    app.wait_for(
        "text:handoff:scope=session-b:active=file:architecture.docx:ro=true:ext=none:delivered=session-b:Attachment",
    )
    .unwrap();

    // Viewer error state (encrypted .docx) must not show the Ask button.
    app.press("role:button[Open Encrypted Docx Attachment Link]")
        .unwrap();
    app.wait_for(
        "text:handoff:scope=session-b:active=file:locked.docx:ro=true:ext=none:delivered=session-b:Attachment",
    )
    .unwrap();
    app.wait_for(
        "text:This Word document is password-protected or encrypted and cannot be previewed.",
    )
    .unwrap();
    assert!(
        app.press("role:button[Ask about this file]").is_err(),
        "Ask button must be hidden in docx_error state"
    );
}
