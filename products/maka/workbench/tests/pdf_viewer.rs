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
use std::time::{Duration, SystemTime};

use nsh_core::{
    Command, EventKind, EventPayload, NodeId, Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
    time::Clock,
};

#[path = "fixtures/pdf_bridge.rs"]
mod pdf_bridge;
use pdf_bridge::{load_pdf, post, selection, wait_command};

#[nsh_core::element::class]
struct PdfViewerTestHost;

#[nsh_core::element::class]
impl PdfViewerTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start_pdf_viewer_app(
    os: Os,
    idiom: Idiom,
    web_views: bool,
    clock: Clock,
) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(PdfViewerTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/pdf-viewer.tsx")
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
    let viewport = Size::new(px(760.0), px(540.0));
    nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport,
        environment: Environment {
            os,
            idiom,
            web_views,
            ..Environment::default()
        },
        ui_sets: sets,
        clock,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

#[test]
fn pdf_routes_via_range_read_renders_toolbar_error_states_and_cleans_up_on_desktop() {
    let mut app = start_pdf_viewer_app(Os::MacOs, Idiom::Desktop, true, Clock::system());
    let gone_timeout = Duration::from_secs(5);

    app.wait_for("text:1.50 MiB").unwrap();
    app.wait_for("text:Fit width").unwrap();
    app.wait_for("text:100%").unwrap();
    app.wait_for("text:fullReads=0").unwrap();

    app.press("role:button[Open in default app]").unwrap();
    app.wait_for("text:externalOpens=1").unwrap();

    app.press("role:button[Mark Stale]").unwrap();
    app.wait_for("text:This PDF changed on disk. Reload to view the latest version.")
        .unwrap();
    app.press("role:button[Reload]").unwrap();
    app.wait_for_gone(
        "text:This PDF changed on disk. Reload to view the latest version.",
        gone_timeout,
    )
    .unwrap();

    // Refresh failure must clear the loading overlay and surface a Retry callout.
    app.press("role:button[Fail Next Reload]").unwrap();
    app.wait_for("text:This PDF changed on disk. Reload to view the latest version.")
        .unwrap();
    app.press("role:button[Reload]").unwrap();
    app.wait_for("text:/Disk read failed/").unwrap();
    app.wait_for_gone("text:Loading PDF preview…", gone_timeout)
        .unwrap();
    app.press("role:button[Retry]").unwrap();
    app.wait_for_gone("text:/Disk read failed/", gone_timeout)
        .unwrap();

    // Watch failure must surface the error callout rather than a misleading stale banner.
    app.press("role:button[Fail Watch]").unwrap();
    app.wait_for("text:/Watcher disconnected/").unwrap();
    app.wait_for_gone(
        "text:This PDF changed on disk. Reload to view the latest version.",
        gone_timeout,
    )
    .unwrap();
    app.press("role:button[Retry]").unwrap();
    app.wait_for_gone("text:/Watcher disconnected/", gone_timeout)
        .unwrap();

    app.press("role:button[Open External PDF]").unwrap();
    app.wait_for(r"text:/^/tmp/shared/manual\.pdf$/").unwrap();

    app.press("role:button[Open Broken Runtime PDF]").unwrap();
    app.wait_for("text:Viewer runtime unavailable").unwrap();
    app.press("role:button[Reload PDF]").unwrap();
    app.wait_for_gone("text:Viewer runtime unavailable", gone_timeout)
        .unwrap();
    app.wait_for("text:Loading PDF preview…").unwrap();

    app.press("role:button[Open Empty PDF]").unwrap();
    app.wait_for("text:This PDF file is empty.").unwrap();

    app.press("role:button[Open Missing PDF]").unwrap();
    app.wait_for("text:This file no longer exists.").unwrap();

    app.press("role:button[Close Stage]").unwrap();
    app.wait_for("text:Stage Closed").unwrap();
    app.wait_for("text:fullReads=0").unwrap();
}

#[test]
fn pdf_degrades_gracefully_when_webview_is_unavailable_on_desktop() {
    let mut app = start_pdf_viewer_app(Os::Linux, Idiom::Desktop, false, Clock::system());

    app.wait_for("text:report.pdf").unwrap();
    app.wait_for("text:Format: PDF 1.7").unwrap();
    app.wait_for("text:Size: 1.50 MiB (1,572,864 bytes)")
        .unwrap();
    app.wait_for("text:PDF preview runtime is unavailable in this environment.")
        .unwrap();
    app.wait_for("text:viewerUrlCalls=0").unwrap();
    app.wait_for("text:fullReads=0").unwrap();

    app.press("role:button[Open in default app]").unwrap();
    app.wait_for("text:externalOpens=1").unwrap();
}

#[test]
fn pdf_renders_graceful_summary_card_in_terminal_mode() {
    let mut app = start_pdf_viewer_app(Os::MacOs, Idiom::Terminal, false, Clock::system());

    app.wait_for("text:report.pdf").unwrap();
    app.wait_for("text:Format: PDF 1.7").unwrap();
    app.wait_for("text:Size: 1.50 MiB (1,572,864 bytes)")
        .unwrap();
    app.wait_for(
        "text:Graphical PDF preview is unavailable in terminal mode. Open this file in Maka Desktop, Web, or an external PDF viewer.",
    )
    .unwrap();
    app.wait_for("text:viewerUrlCalls=0").unwrap();
    app.wait_for("text:fullReads=0").unwrap();

    app.press("role:button[Reload PDF]").unwrap();
    app.wait_for("text:report.pdf").unwrap();
}

fn open_pdf() -> nsh_testing::Headless {
    let mut app = start_pdf_viewer_app(Os::MacOs, Idiom::Desktop, true, Clock::system());
    pdf_bridge::ready(&mut app);
    app
}

const ASK_PAGE_1: &str = "role:button[Ask about selected text in report.pdf · Page 1]";
const ASK_PAGE_2: &str = "role:button[Ask about selected text in report.pdf · Page 2]";
const ASK_PAGE_3: &str = "role:button[Ask about selected text in report.pdf · Page 3]";
const TOOLBAR_PAGE_1: &str = "role:button[Ask about selection · report.pdf · Page 1]";
const TOOLBAR_PAGE_2: &str = "role:button[Ask about selection · report.pdf · Page 2]";
const TOOLBAR_PAGE_3: &str = "role:button[Ask about selection · report.pdf · Page 3]";
const ANY_SELECTION: &str = r"role:button[/^Ask about .*report\.pdf · Page \d+$/]";
const INPUT: &str = "label:Ask about this text…";

fn only_selection_action(app: &mut nsh_testing::Headless, button: &str) -> NodeId {
    app.wait_for(button).unwrap();
    let screen = app.screen();
    assert_eq!(screen.count(ANY_SELECTION).unwrap(), 1);
    screen.press_target(button).unwrap().unwrap()
}

fn press_step(app: &mut nsh_testing::Headless, id: NodeId, kind: EventKind) {
    app.engine()
        .control()
        .dispatch_event(id, kind, EventPayload::Press(Default::default()));
    app.settle();
}

#[test]
fn pdf_ask_survives_separate_native_release_and_activation_turns() {
    let mut app = open_pdf();
    for (seq, button) in [(1, ASK_PAGE_2), (3, TOOLBAR_PAGE_2)] {
        let mut event = selection(1, seq, 2);
        if button == TOOLBAR_PAGE_2 {
            event["anchor"] = serde_json::Value::Null;
        }
        post(&mut app, event);
        let id = only_selection_action(&mut app, button);
        press_step(&mut app, id, EventKind::PressDown);
        if seq == 1 {
            post(
                &mut app,
                serde_json::json!({"type":"clear","docId":1,"seq":2,"cancelPress":false}),
            );
        }
        press_step(&mut app, id, EventKind::PressUp);
        assert!(app.screen().matches(button).unwrap());
        assert!(!app.screen().matches(INPUT).unwrap());
        press_step(&mut app, id, EventKind::Press);
        app.wait_for(INPUT).unwrap();
        wait_command(
            &mut app,
            serde_json::json!({"type":"pin","docId":1,"seq":seq}),
        );
        app.press("role:button[Cancel]").unwrap();
        app.wait_for_gone(INPUT, Duration::from_secs(2)).unwrap();
    }
}

#[test]
fn pdf_docking_on_release_hides_the_float_but_preserves_a_later_native_press() {
    let mut app = open_pdf();
    app.set_viewport(Size::new(px(1080.), px(540.))).unwrap();
    for (seq, button, activate) in [
        (1, TOOLBAR_PAGE_2, false),
        (2, ASK_PAGE_2, false),
        (3, ASK_PAGE_2, true),
    ] {
        let mut event = selection(1, seq, 2);
        if button == TOOLBAR_PAGE_2 {
            event["anchor"]["top"] = 0.0.into();
            event["anchor"]["bottom"] = 1.0.into();
        }
        post(&mut app, event);
        let id = only_selection_action(&mut app, button);
        press_step(&mut app, id, EventKind::PressDown);
        post(
            &mut app,
            serde_json::json!({"type":"dock","docId":1,"seq":seq}),
        );
        if activate {
            post(
                &mut app,
                serde_json::json!({"type":"clear","docId":1,"seq":seq+1,"cancelPress":false}),
            );
        }
        press_step(&mut app, id, EventKind::PressUp);
        assert!(!app.screen().matches(ASK_PAGE_2).unwrap());
        app.wait_for(TOOLBAR_PAGE_2).unwrap();
        app.wait_for("text:Ask about selection").unwrap();
        assert!(!app.screen().matches(INPUT).unwrap());
        if activate {
            press_step(&mut app, id, EventKind::Press);
        } else {
            app.press(TOOLBAR_PAGE_2).unwrap();
        }
        app.wait_for(INPUT).unwrap();
        wait_command(
            &mut app,
            serde_json::json!({"type":"pin","docId":1,"seq":seq}),
        );
        app.press("role:button[Cancel]").unwrap();
        app.wait_for_gone(INPUT, Duration::from_secs(2)).unwrap();
    }
}

#[test]
fn pdf_losing_the_selection_during_a_native_press_cancels_the_question() {
    let mut app = open_pdf();
    post(&mut app, selection(1, 1, 2));
    app.wait_for(ASK_PAGE_2).unwrap();
    let id = app.screen().press_target(ASK_PAGE_2).unwrap().unwrap();
    press_step(&mut app, id, EventKind::PressDown);
    post(
        &mut app,
        serde_json::json!({"type":"clear","docId":1,"seq":2}),
    );
    press_step(&mut app, id, EventKind::PressUp);
    press_step(&mut app, id, EventKind::Press);
    assert!(!app.screen().matches(ASK_PAGE_2).unwrap());
    assert!(!app.screen().matches(INPUT).unwrap());
    post(&mut app, selection(1, 3, 1));
    app.press(ASK_PAGE_1).unwrap();
    app.wait_for("text:Quoted · report.pdf · Page 1").unwrap();
}

#[test]
fn pdf_quotes_the_selected_page_and_only_releases_the_pinned_passage_after_acceptance() {
    let mut app = open_pdf();
    app.wait_for("role:button[Ask about this file]").unwrap();
    post(&mut app, selection(1, 2, 2));
    app.wait_for(ASK_PAGE_2).unwrap();
    post(
        &mut app,
        serde_json::json!({"type":"clear","docId":1,"seq":1}),
    );
    app.press(ASK_PAGE_2).unwrap();
    wait_command(
        &mut app,
        serde_json::json!({"type":"pin","docId":1,"seq":2}),
    );
    app.type_text(INPUT, "When?").unwrap();
    post(
        &mut app,
        serde_json::json!({"type":"clear","docId":1,"seq":3}),
    );
    post(&mut app, selection(1, 4, 3));
    app.wait_for("text:Quoted · report.pdf · Page 2").unwrap();
    app.wait_for("text:Idle").unwrap();
    app.wait_for("text:rangeReads=1").unwrap();
    app.press("role:button[Send]").unwrap();
    app.wait_for("text:send / When? / report.pdf · Page 2 / Notice within 30 days.")
        .unwrap();
    wait_command(
        &mut app,
        serde_json::json!({"type":"release","docId":1,"seq":2}),
    );
    app.wait_for("text:fullReads=0").unwrap();
    app.wait_for("text:rangeReads=2").unwrap();
    app.wait_for(TOOLBAR_PAGE_3).unwrap();
    assert_eq!(app.screen().count(ANY_SELECTION).unwrap(), 1);
    assert!(!app.screen().matches(INPUT).unwrap());
    app.press(TOOLBAR_PAGE_3).unwrap();
    app.wait_for("text:Quoted · report.pdf · Page 3").unwrap();
    wait_command(
        &mut app,
        serde_json::json!({"type":"pin","docId":1,"seq":4}),
    );
    app.press("role:button[Cancel]").unwrap();
    assert!(!app.screen().matches(ANY_SELECTION).unwrap());
}

#[test]
fn pdf_remount_restores_exact_passage_and_releases_it_after_acceptance() {
    let mut app = open_pdf();
    let range = serde_json::json!({
        "start": {"run": 12, "offset": 0, "left": "22.41%", "top": "63.33%"},
        "end": {"run": 12, "offset": 22, "left": "22.41%", "top": "63.33%"}
    });
    let mut passage = selection(1, 1, 2);
    passage["range"] = range.clone();
    post(&mut app, passage);
    app.press(ASK_PAGE_2).unwrap();
    app.type_text(INPUT, "Keep this").unwrap();
    wait_command(
        &mut app,
        serde_json::json!({"type":"pin","docId":1,"seq":1}),
    );
    let viewer = pdf_bridge::viewer_id(&app);
    app.press("role:button[Toggle Viewer Mount]").unwrap();
    app.wait_for("text:Stage Closed").unwrap();
    app.clear_commands();
    app.press("role:button[Toggle Viewer Mount]").unwrap();
    pdf_bridge::ready(&mut app);
    assert_ne!(pdf_bridge::viewer_id(&app), viewer);
    wait_command(
        &mut app,
        serde_json::json!({"type":"restore","docId":1,"seq":0,"page":2,
            "text":"Notice within 30 days.","range":range}),
    );
    app.wait_for("text:Quoted · report.pdf · Page 2").unwrap();
    app.wait_for("text:Keep this").unwrap();
    app.clear_commands();
    app.press("role:button[Send]").unwrap();
    app.wait_for("text:send / Keep this / report.pdf · Page 2 / Notice within 30 days.")
        .unwrap();
    wait_command(
        &mut app,
        serde_json::json!({"type":"release","docId":1,"seq":0}),
    );
}

#[test]
fn pdf_cancel_restores_only_a_still_selected_passage() {
    let mut app = open_pdf();
    post(&mut app, selection(1, 1, 2));
    app.press(ASK_PAGE_2).unwrap();
    post(&mut app, selection(1, 2, 1));
    post(
        &mut app,
        serde_json::json!({"type":"open_ask","docId":1,"seq":2}),
    );
    app.wait_for("text:Quoted · report.pdf · Page 2").unwrap();
    assert!(!app.screen().matches(ANY_SELECTION).unwrap());
    app.press("role:button[Cancel]").unwrap();
    app.wait_for(ASK_PAGE_1).unwrap();
    post(
        &mut app,
        serde_json::json!({"type":"open_ask","docId":1,"seq":2}),
    );
    app.wait_for("text:Quoted · report.pdf · Page 1").unwrap();
    wait_command(
        &mut app,
        serde_json::json!({"type":"pin","docId":1,"seq":2}),
    );
    post(&mut app, selection(1, 3, 3));
    post(
        &mut app,
        serde_json::json!({"type":"clear","docId":1,"seq":4}),
    );
    app.press("role:button[Cancel]").unwrap();
    assert!(!app.screen().matches(ANY_SELECTION).unwrap());
    app.wait_for("text:Idle").unwrap();
}

#[test]
fn pdf_invalid_selections_and_late_messages_cannot_target_a_reloaded_file() {
    let mut app = open_pdf();
    post(&mut app, selection(1, 1, 3));
    app.wait_for(ASK_PAGE_3).unwrap();
    post(&mut app, selection(1, 2, 4));
    app.wait_for_gone(ANY_SELECTION, Duration::from_secs(5))
        .unwrap();
    post(
        &mut app,
        serde_json::json!({"type":"blocked","docId":1,"seq":3,"reason":"page"}),
    );
    app.wait_for("text:Select text on a single PDF page.")
        .unwrap();
    post(&mut app, selection(1, 4, 1));
    app.press(TOOLBAR_PAGE_1).unwrap();
    app.type_text(INPUT, "Keep this").unwrap();
    post(&mut app, selection(1, 5, 2));
    app.press("text:Mark Stale").unwrap();
    wait_command(
        &mut app,
        serde_json::json!({"type":"clear_selection","docId":1,"seq":5}),
    );
    app.wait_for("text:Select text again to use your unsent question.")
        .unwrap();
    app.press("role:button[Reload]").unwrap();
    load_pdf(&mut app, 2);
    app.wait_for("text:rangeReads=3").unwrap();
    post(&mut app, selection(1, 6, 1));
    assert!(!app.screen().matches(ANY_SELECTION).unwrap());
    app.press("text:Room").unwrap();
    post(&mut app, selection(2, 1, 3));
    app.wait_for(ASK_PAGE_3).unwrap();
    post(
        &mut app,
        serde_json::json!({"type":"open_ask","docId":2,"seq":1}),
    );
    app.wait_for(INPUT).unwrap();
    assert!(!app.screen().matches("role:button[Send]").unwrap());
    app.press("role:button[Add to Room draft]").unwrap();
    app.wait_for("text:insert / Keep this / report.pdf · Page 3 / Notice within 30 days.")
        .unwrap();
}

#[test]
fn pdf_rechecks_the_source_before_delivery_and_retains_an_unsent_question() {
    let mut app = open_pdf();
    post(&mut app, selection(1, 1, 2));
    app.press(ASK_PAGE_2).unwrap();
    app.type_text(INPUT, "Check version").unwrap();
    app.press("text:Fail Next Read").unwrap();
    app.press("role:button[Send]").unwrap();
    app.wait_for("text:/Disk read failed/").unwrap();
    app.wait_for("text:Idle").unwrap();
    app.wait_for("text:Quoted · report.pdf · Page 2").unwrap();
    app.press("text:Replace File").unwrap();
    app.press("role:button[Add to draft]").unwrap();
    app.wait_for("text:Select text again to use your unsent question.")
        .unwrap();
    app.wait_for("text:Idle").unwrap();
    wait_command(
        &mut app,
        serde_json::json!({"type":"release","docId":1,"seq":1}),
    );
    app.wait_for("text:fullReads=0").unwrap();
}

fn find_commands(app: &mut nsh_testing::Headless) -> Vec<serde_json::Value> {
    app.screen()
        .commands()
        .iter()
        .filter_map(|(_, command)| match command {
            Command::PostMessage(data) => serde_json::from_str(data).ok(),
            _ => None,
        })
        .filter(|message: &serde_json::Value| {
            message["type"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("search"))
        })
        .collect()
}

fn submit_find(app: &mut nsh_testing::Headless, expected: serde_json::Value) {
    app.clear_commands();
    app.submit("label:Find in PDF").unwrap();
    assert_eq!(find_commands(app), [expected]);
    app.clear_commands();
    app.fast_forward(Duration::from_millis(200)).unwrap();
    assert!(find_commands(app).is_empty());
}

#[test]
fn pdf_find_enter_searches_an_edited_query_instead_of_stepping_through_old_matches() {
    const FIND: &str = "label:Find in PDF";
    let mut app = start_pdf_viewer_app(
        Os::MacOs,
        Idiom::Desktop,
        true,
        Clock::manual(SystemTime::UNIX_EPOCH),
    );
    pdf_bridge::ready(&mut app);
    app.press("role:button[Find in PDF]").unwrap();
    app.pause_clock().unwrap();
    app.type_text(FIND, "alpha").unwrap();
    app.fast_forward(Duration::from_millis(200)).unwrap();
    wait_command(
        &mut app,
        serde_json::json!({"type":"search","query":"alpha"}),
    );
    post(
        &mut app,
        serde_json::json!({"type":"search_state","docId":1,"query":"alpha","matchIndex":1,"matchCount":3,"searching":false}),
    );
    app.wait_for("text:1 / 3").unwrap();
    submit_find(
        &mut app,
        serde_json::json!({"type":"search_navigate","direction":"next"}),
    );

    app.clear(FIND).unwrap();
    app.type_text(FIND, "omega").unwrap();
    submit_find(
        &mut app,
        serde_json::json!({"type":"search","query":"omega"}),
    );

    post(
        &mut app,
        serde_json::json!({"type":"search_state","docId":1,"query":"alpha","matchIndex":2,"matchCount":3,"searching":false}),
    );
    assert_eq!(app.screen().count("text:2 / 3").unwrap(), 0);
    post(
        &mut app,
        serde_json::json!({"type":"search_state","docId":1,"query":"omega","matchIndex":1,"matchCount":1,"searching":false}),
    );
    app.wait_for("text:1 / 1").unwrap();
    app.clear(FIND).unwrap();
    submit_find(&mut app, serde_json::json!({"type":"search","query":""}));
}
