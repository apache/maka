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

use std::{path::Path, time::Duration};

use nsh_core::{
    Point, Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct DocxViewerTestHost;

#[nsh_core::element::class]
impl DocxViewerTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start_docx_viewer_app(idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(DocxViewerTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/docx-document-viewer.tsx")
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
    let viewport = Size::new(px(720.0), px(540.0));
    nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport,
        environment: Environment {
            os: Os::MacOs,
            idiom,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

#[test]
fn docx_opens_with_native_markdown_headings_table_truncation_and_error_states() {
    let mut app = start_docx_viewer_app(Idiom::Desktop);

    app.wait_for("text:Ada Lovelace · 42 words · 6 paragraphs")
        .unwrap();
    app.wait_for("text:/Q4 Architecture Plan/").unwrap();
    app.wait_for(r"text:/\$100 to \$200/").unwrap();
    app.wait_for(r#"text:/<img src="https://evil/p.png">/"#)
        .unwrap();
    app.wait_for("text:/OOXML Parser/").unwrap();
    app.wait_for("text:/Stage Preview/").unwrap();

    app.press("role:button[Reload DOCX]").unwrap();
    app.wait_for("text:Ada Lovelace · 55 words · 7 paragraphs")
        .unwrap();
    app.wait_for("text:/Updated after external edit in Word/")
        .unwrap();

    app.press("role:button[Open Truncated DOCX]").unwrap();
    app.wait_for("text:Grace Hopper · 52,000 words · 420 paragraphs · Truncated")
        .unwrap();
    app.wait_for("text:This Word document was truncated for preview.")
        .unwrap();
    app.wait_for("text:/Executive summary excerpt/").unwrap();

    app.press("role:button[Open Empty DOCX]").unwrap();
    app.wait_for("text:This Word document has no readable text.")
        .unwrap();

    app.press("role:button[Open Encrypted DOCX]").unwrap();
    app.wait_for(
        "text:This Word document is password-protected or encrypted and cannot be previewed.",
    )
    .unwrap();

    app.press("role:button[Open Corrupt DOCX]").unwrap();
    app.wait_for("text:This Word document appears to be corrupted or unreadable.")
        .unwrap();

    app.press("role:button[Open Oversize XML DOCX]").unwrap();
    app.wait_for("text:This Word document is too large to preview safely.")
        .unwrap();
}

#[test]
fn docx_renders_safely_in_terminal_idiom() {
    let mut app = start_docx_viewer_app(Idiom::Terminal);

    app.wait_for("text:Ada Lovelace · 42 words · 6 paragraphs")
        .unwrap();
    app.wait_for("text:/Q4 Architecture Plan/").unwrap();
    app.wait_for("text:/OOXML Parser/").unwrap();

    app.press("role:button[Open Truncated DOCX]").unwrap();
    app.wait_for("text:This Word document was truncated for preview.")
        .unwrap();
}

const ASK: &str = "role:button[Ask about selection]";
const FILE: &str = "role:button[Ask about this file]";
const FLOATING: &str = "role:button[Ask about selected text in Agreement.docx]";
const INPUT: &str = "label:Ask about this text…";
const SECOND: &str = "text:Second term: 30 days.";

fn contract() -> nsh_testing::Headless {
    let mut app = start_docx_viewer_app(Idiom::Desktop);
    app.wait_for("text:Open contract").unwrap();
    app.press("text:Open contract").unwrap();
    app.wait_for(SECOND).unwrap();
    app
}

fn select_line(app: &mut nsh_testing::Headless, line: &str) {
    let bounds = app.screen().layout(line).unwrap().unwrap().bounds;
    app.drag(
        line,
        Point::new(-bounds.size.width / 2.0, px(0.)),
        Default::default(),
    )
    .unwrap();
}

fn marked(app: &nsh_testing::Headless, span: &str) -> bool {
    app.screen()
        .span_style(&format!("label:Word document preview >> {span}"))
        .unwrap()
        .background
        .is_some()
}

#[test]
fn docx_keeps_file_actions_independent_of_the_text_question() {
    let mut app = contract();
    app.wait_for("text:Ask about this file").unwrap();
    assert!(!app.screen().matches(ASK).unwrap());
    select_line(&mut app, SECOND);
    app.wait_for(FLOATING).unwrap();
    assert!(!app.screen().matches(ASK).unwrap());
    app.set_viewport(Size::new(px(704.), px(540.))).unwrap();
    app.wait_for(ASK).unwrap();
    app.wait_for("text:Ask about selection").unwrap();
    assert!(!app.screen().matches(FLOATING).unwrap());
    let center = |target| {
        app.screen()
            .layout(target)
            .unwrap()
            .unwrap()
            .bounds
            .center()
    };
    assert!(center(ASK).x < center(FILE).x);
    assert_eq!(center(ASK).y, center(FILE).y);
    assert!(center(FILE).x < center("role:button[Copy document text]").x);
    app.press("text:Ask about this file").unwrap();
    app.wait_for("text:File /tmp/Agreement.docx").unwrap();
    assert!(!app.screen().matches(INPUT).unwrap());
    select_line(&mut app, SECOND);
    app.set_viewport(Size::new(px(312.), px(540.))).unwrap();
    app.wait_for(ASK).unwrap();
    let selection = app.screen().layout(ASK).unwrap().unwrap().bounds;
    let file = app.screen().layout(FILE).unwrap().unwrap().bounds;
    assert!(selection.origin.x >= px(0.));
    assert!(selection.origin.x + selection.size.width <= file.origin.x);
    assert!(file.origin.x + file.size.width <= px(312.));
    app.press(ASK).unwrap();
    app.type_text(INPUT, "Compare").unwrap();
    app.set_viewport(Size::new(px(720.), px(540.))).unwrap();
    app.press(FILE).unwrap();
    app.wait_for("text:Compare").unwrap();
    assert!(marked(&app, "text:Second term"));
    app.press("role:button[Add to draft]").unwrap();
    app.wait_for("text:insert / Compare / Agreement.docx / Second term: 30 days.")
        .unwrap();
    app.press(FILE).unwrap();
    app.wait_for("text:File /tmp/Agreement.docx").unwrap();
}

#[test]
fn docx_enter_opens_the_question_and_escape_clears_only_the_active_selection() {
    let mut app = contract();
    let timeout = Duration::from_secs(2);
    select_line(&mut app, SECOND);
    app.wait_for("text:Ask").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone(FLOATING, timeout).unwrap();
    assert!(!app.screen().matches(ASK).unwrap());
    assert!(app.screen().matches(FILE).unwrap());
    select_line(&mut app, SECOND);
    app.press_key("enter").unwrap();
    app.wait_for(INPUT).unwrap();
    assert!(marked(&app, "text:Second term"));
    app.press_key("escape").unwrap();
    app.wait_for_gone(INPUT, timeout).unwrap();
    assert!(!marked(&app, "text:Second term"));
    assert!(app.screen().shows("Idle"));
}

#[test]
fn docx_freezes_a_settled_selection_across_ime_reselection_and_rejection() {
    let mut app = contract();
    app.drag_and_hold(SECOND, Point::new(px(-340.), px(0.)), Default::default())
        .unwrap();
    assert!(!app.screen().matches(ASK).unwrap());
    assert!(!app.screen().matches(FLOATING).unwrap());
    app.drop_held().unwrap();
    app.wait_for(FLOATING).unwrap();
    app.drag(FLOATING, Point::new(px(180.), px(0.)), Default::default())
        .unwrap();
    app.wait_for_gone(FLOATING, Duration::from_secs(2)).unwrap();
    assert!(app.screen().matches(FILE).unwrap());
    assert!(!app.screen().matches(INPUT).unwrap());
    assert!(app.screen().shows("Idle"));
    select_line(&mut app, SECOND);
    app.press(FLOATING).unwrap();
    app.wait_for(INPUT).unwrap();
    assert!(!marked(&app, "text:First term"));
    assert!(marked(&app, "text:Second term"));
    app.compose(INPUT, "qi").unwrap();
    app.compose(INPUT, "").unwrap();
    app.type_text(INPUT, "When").unwrap();
    app.press_key("enter").unwrap();
    app.type_text(INPUT, "due?").unwrap();
    assert!(app.screen().shows("Idle"));
    app.drag(
        "text:Service agreement",
        Point::new(px(-340.), px(0.)),
        Default::default(),
    )
    .unwrap();
    assert!(marked(&app, "text:Second term"));
    assert!(!marked(&app, "text:Service agreement"));
    app.press("text:Reject").unwrap();
    app.press("role:button[Send]").unwrap();
    app.wait_for("text:Could not submit this question. Check the conversation and try again.")
        .unwrap();
    assert!(marked(&app, "text:Second term"));
    app.press("text:Reject").unwrap();
    app.press("role:button[Send]").unwrap();
    app.wait_for("text:send / When\ndue? / Agreement.docx / Second term: 30 days.")
        .unwrap();
    assert!(!marked(&app, "text:Second term"));
}

#[test]
fn docx_marks_only_the_copied_text_in_title_link_table_and_following_paragraph() {
    let mut app = contract();
    app.press("text:Room").unwrap();
    for text in [
        "Service agreement",
        "See clause 3.",
        "Party",
        "Amount",
        "Vendor",
        "250",
        "End of contract.",
    ] {
        let line = format!("text:{text}");
        select_line(&mut app, &line);
        app.press(FLOATING).unwrap();
        app.wait_for("role:button[Add to Room draft]").unwrap();
        assert!(!app.screen().shows("Send"));
        assert!(marked(&app, &line), "{line}");
        app.press("role:button[Add to Room draft]").unwrap();
        app.wait_for(&format!("text:insert /  / Agreement.docx / {text}"))
            .unwrap();
        assert!(!marked(&app, &line));
    }
}

#[test]
fn docx_checks_both_ends_when_scrolling_recycles_repeated_paragraphs() {
    let mut app = start_docx_viewer_app(Idiom::Desktop);
    let row =
        |n: usize| format!("text:Pay the full amount within thirty days under contract {n:03}");
    app.wait_for("text:Long contract").unwrap();
    app.press("text:Long contract").unwrap();
    app.wait_for(&row(3)).unwrap();
    select_line(&mut app, &row(3));
    app.wait_for(FLOATING).unwrap();
    app.scroll("label:Word document preview", px(2400.))
        .unwrap();
    app.wait_for(&row(74)).unwrap();
    app.wait_for(ASK).unwrap();
    assert!(!app.screen().matches(FLOATING).unwrap());
    app.hold_keys("shift", true).unwrap();
    select_line(&mut app, &row(74));
    app.hold_keys("shift", false).unwrap();
    app.press(FLOATING).unwrap();
    app.wait_for("text:Could not verify the entire selection. Select less text.")
        .unwrap();
    assert!(!app.screen().matches(INPUT).unwrap());
    assert!(app.screen().shows("Idle"));

    select_line(&mut app, &row(74));
    app.press(ASK).unwrap();
    app.wait_for(INPUT).unwrap();
    assert!(marked(&app, &row(74)));
    app.scroll("label:Word document preview", px(-2400.))
        .unwrap();
    assert!(!marked(&app, &row(3)));
    app.scroll("label:Word document preview", px(2400.))
        .unwrap();
    assert!(marked(&app, &row(74)));
    app.press("role:button[Add to draft]").unwrap();
    app.wait_for("text:/insert .*Pay the full amount/").unwrap();
}

#[test]
fn docx_rechecks_content_when_a_directory_hint_arrives_during_draft_insertion() {
    for changed in [false, true] {
        let mut app = start_docx_viewer_app(Idiom::Desktop);
        app.wait_for("text:Workspace contract").unwrap();
        app.press("text:Workspace contract").unwrap();
        app.wait_for(SECOND).unwrap();
        select_line(&mut app, SECOND);
        app.press(FLOATING).unwrap();
        app.type_text(INPUT, "Compare").unwrap();
        app.press("text:Hold").unwrap();
        app.press("role:button[Add to draft]").unwrap();
        app.wait_for("text:Release").unwrap();
        app.press(if changed {
            "text:Replace file"
        } else {
            "text:Hint"
        })
        .unwrap();
        app.wait_for("text:Hints 1").unwrap();
        assert!(marked(&app, "text:Second term"));
        app.press("text:Release").unwrap();
        if changed {
            app.wait_for("text:Select text again to use your unsent question.")
                .unwrap();
            assert!(app.screen().shows("Compare"));
            assert!(app.screen().shows("Idle"));
        } else {
            app.wait_for("text:insert / Compare / Agreement.docx / Second term: 30 days.")
                .unwrap();
        }
    }
}

#[test]
fn docx_cross_paragraph_quote_stops_on_replacement_and_preserves_unsent_text() {
    let mut app = contract();
    let center = |line| app.screen().layout(line).unwrap().unwrap().bounds.center();
    let dy = center("text:First term: 30 days.").y - center(SECOND).y;
    app.drag(SECOND, Point::new(px(-340.), dy), Default::default())
        .unwrap();
    app.press(FLOATING).unwrap();
    app.press("role:button[Show excerpt]").unwrap();
    app.wait_for("text:First term: 30 days.\n\nSecond term: 30 days.")
        .unwrap();
    assert!(marked(&app, "text:First term"));
    assert!(marked(&app, "text:Second term"));
    assert!(!marked(&app, "text:See clause"));
    app.type_text(INPUT, "Compare").unwrap();
    app.press("text:Replace file").unwrap();
    app.press("role:button[Send]").unwrap();
    app.wait_for("text:Select text again to use your unsent question.")
        .unwrap();
    app.wait_for("text:Compare").unwrap();
    assert!(app.screen().shows("Idle"));
    assert!(!marked(&app, "text:First term"));
    app.press("role:button[Discard]").unwrap();
    app.wait_for("text:Idle").unwrap();
}
