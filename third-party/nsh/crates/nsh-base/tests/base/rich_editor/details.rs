//! `details`: a block whose content folds away behind a summary line. The
//! summary is a block of its own, edited in place; the fold is the view's,
//! so it is not an edit, undo does not take it back, and a read-only
//! editor folds too. A caret never stays where nothing is drawn.

use super::*;

fn details(summary: &str, open: bool, text: &str) -> Value {
    json!({
        "type": "details",
        "attrs": { "open": open },
        "content": [
            {
                "type": "detailsSummary",
                "content": [{ "type": "text", "text": summary }]
            },
            {
                "type": "detailsContent",
                "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": text }] }]
            }
        ]
    })
}

fn details_doc(summary: &str, open: bool, text: &str) -> Value {
    json!({ "type": "doc", "content": [details(summary, open, text)] })
}

fn details_then_paragraph() -> Value {
    json!({
        "type": "doc",
        "content": [details("标题", true, "里"), { "type": "paragraph", "content": [{ "type": "text", "text": "后" }] }]
    })
}

#[test]
fn an_open_details_shows_its_summary_and_its_content() {
    let mut app = start(details_doc("标题", true, "里"));
    see(&mut app, "标题");
    assert!(app.shows("里"), "the content of an open details shows");
}

#[test]
fn a_closed_details_shows_its_summary_only() {
    let mut app = start(details_doc("标题", false, "里"));
    see(&mut app, "标题");
    assert!(!app.shows("里"), "a closed details hides its content");
}

#[test]
fn a_press_on_the_marker_closes_it_and_another_opens_it_again() {
    let mut app = start(details_doc("标题", true, "里"));
    assert!(app.shows("里"));
    app.press("label:标题").unwrap();
    app.wait_for_gone("text:里", Duration::from_secs(2))
        .expect("the content goes away when the marker is pressed");
    app.press("label:标题").unwrap();
    see(&mut app, "里");
}

#[test]
fn the_summary_is_edited_in_place() {
    let mut app = start(details_doc("标题", true, "里"));
    // The first press puts the caret in the summary, as in any text block.
    app.type_text("id:editor", "").unwrap();
    see(&mut app, "Sel 2-2");
    app.type_text("id:editor", "字").unwrap();
    see(&mut app, "字标题");
}

#[test]
fn a_fold_is_not_an_edit() {
    let mut app = start(details_doc("标题", true, "里"));
    app.press("label:标题").unwrap();
    app.wait_for_gone("text:里", Duration::from_secs(2))
        .expect("the content goes away");
    // Nothing to undo: the fold made no transaction. The document still
    // holds the content, and undo leaves the fold where it is.
    keys(&mut app, &["ctrl+z"]);
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(!app.shows("里"), "undo does not unfold it");
    see(&mut app, "Doc \"标题|里\"");
}

#[test]
fn a_read_only_editor_folds_too() {
    let mut app = start_read_only(details_doc("标题", true, "里"));
    assert!(app.shows("里"));
    app.press("label:标题").unwrap();
    app.wait_for_gone("text:里", Duration::from_secs(2))
        .expect("a read-only editor folds");
}

#[test]
fn closing_takes_the_caret_to_the_summary_line() {
    let mut app = start(details_then_paragraph());
    app.press("text:里").expect("the content takes a press");
    see(&mut app, "Sel 8-8");
    app.press("label:标题").unwrap();
    app.wait_for_gone("text:里", Duration::from_secs(2))
        .expect("the content goes away");
    // The end of the summary line, which is drawn, not the content it hides.
    see(&mut app, "Sel 4-4");
}

#[test]
fn closing_the_last_details_keeps_the_caret_drawn() {
    let mut app = start(details_doc("标题", true, "里"));
    app.press("text:里").expect("the content takes a press");
    app.press("label:标题").unwrap();
    app.wait_for_gone("text:里", Duration::from_secs(2))
        .expect("the content goes away");
    see(&mut app, "Sel 4-4");
}

#[test]
fn a_closed_details_after_another_keeps_the_caret_drawn() {
    let mut app = start(json!({
        "type": "doc",
        "content": [details("一", true, "藏"), details("二", false, "隐")]
    }));
    app.press("text:藏").expect("the content takes a press");
    // Closing the first: the caret would land in the second's hidden text.
    app.press("label:一").unwrap();
    app.wait_for_gone("text:藏", Duration::from_secs(2))
        .expect("the content goes away");
    see(&mut app, "Sel 3-3");
}

#[test]
fn keys_do_not_put_the_caret_into_closed_content() {
    let mut app = start(json!({
        "type": "doc",
        "content": [
            { "type": "paragraph", "content": [{ "type": "text", "text": "前" }] },
            details("标题", false, "里")
        ]
    }));
    app.press("text:前").expect("the paragraph takes a press");
    see(&mut app, "Sel 2-2");
    // Off the end of the paragraph the summary line comes first, then the
    // closed block's hidden content: the caret stops at the line's end and
    // goes no further in.
    keys(&mut app, &["ArrowRight"; 6]);
    see(&mut app, "Sel 7-7");
}

#[test]
fn a_caret_deep_in_a_closed_details_goes_to_the_outer_summary() {
    let mut app = start(json!({
        "type": "doc",
        "content": [{
            "type": "details",
            "attrs": { "open": true },
            "content": [
                { "type": "detailsSummary", "content": [{ "type": "text", "text": "外" }] },
                { "type": "detailsContent", "content": [details("内", true, "深")] }
            ]
        }]
    }));
    app.press("text:深")
        .expect("the inner content takes a press");
    see(&mut app, "Sel 12-12");
    // Closing the outer hides the inner one too: the caret goes to the
    // outer summary line, the nearest place that is drawn.
    app.press("label:外").unwrap();
    app.wait_for_gone("text:深", Duration::from_secs(2))
        .expect("both contents go away");
    see(&mut app, "Sel 3-3");
}
