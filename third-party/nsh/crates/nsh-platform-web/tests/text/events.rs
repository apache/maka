//! The payloads of the page's events (`event::payload`): every field
//! `web/nsh.js` sends reaches the core.

use nsh_core::{
    EventKind, EventPayload, PayloadValue,
    geometry::{bounds, point, px, size},
};
use serde_json::json;

use crate::event::payload;

/// The fields of `name`'s payload `value` as the core gets them.
fn fields(name: &str, value: serde_json::Value) -> Vec<(&'static str, PayloadValue)> {
    let kind = EventKind::from_prop(name).unwrap_or_else(|| panic!("{name} is no event"));
    match payload(kind, value).unwrap_or_else(|| panic!("{name}: no payload")) {
        EventPayload::Map(fields) => fields,
        other => panic!("{name}: {other:?}"),
    }
}

fn get(fields: &[(&'static str, PayloadValue)], key: &str) -> Option<PayloadValue> {
    fields
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v.clone())
}

#[test]
fn open_url_reports_whether_the_browser_opened_it() {
    for opened in [true, false] {
        let fields = fields("onOpenUrl", json!({ "id": 3, "opened": opened }));
        assert_eq!(get(&fields, "id"), Some(PayloadValue::Number(3.0)));
        assert_eq!(get(&fields, "opened"), Some(PayloadValue::Bool(opened)));
    }
}

#[test]
fn every_field_the_page_sends_reaches_the_core() {
    // The object payloads `nsh.js` sends, one per event.
    let sent = [
        ("onOpenUrl", json!({ "id": 1, "opened": true })),
        ("onRequestClose", json!({ "reason": "cancel" })),
        (
            "onClipboard",
            json!({ "id": 1, "has": true, "text": "a", "uri": "data:", "width": 2, "height": 3, "files": "" }),
        ),
        (
            "onImageInfo",
            json!({ "id": 1, "width": 2, "height": 3, "error": "failed" }),
        ),
        ("onScreenColor", json!({ "id": 1, "color": "#ff0000" })),
        ("onDialog", json!({ "id": 1, "index": 0 })),
        ("onKeyPress", json!({ "key": "Enter" })),
        ("onSelectionChange", json!({ "start": 1, "end": 2 })),
        (
            "onSelectionChange",
            json!({ "text": "a", "start": 0, "bounds": { "origin": { "x": 1, "y": 2 }, "size": { "width": 3, "height": 4 } } }),
        ),
        (
            "onCompositionChange",
            json!({ "composing": true, "text": "a" }),
        ),
        ("onMessage", json!({ "data": "hi" })),
        (
            "onNavigationStateChange",
            json!({ "url": "https://example.com/", "title": "", "loading": false, "canGoBack": false, "canGoForward": false }),
        ),
        ("onProgress", json!({ "currentTime": 1.5, "duration": 3 })),
        ("onBuffer", json!({ "isBuffering": true })),
        (
            "onLoad",
            json!({ "duration": 3, "width": 640, "height": 360 }),
        ),
    ];
    for (name, value) in sent {
        let got = fields(name, value.clone());
        for key in value.as_object().unwrap().keys() {
            assert!(get(&got, key).is_some(), "{name}'s `{key}` was dropped");
        }
    }
}

#[test]
fn a_field_no_event_sent_before_reaches_the_core_too() {
    // A key added to `nsh.js` needs nothing here.
    let fields = fields("onOpenUrl", json!({ "id": 1, "someFutureKey": "x" }));
    assert_eq!(
        get(&fields, "someFutureKey"),
        Some(PayloadValue::Str("x".into()))
    );
}

#[test]
fn keys_are_kept_once() {
    let first = fields("onOpenUrl", json!({ "opened": true }));
    let second = fields("onOpenUrl", json!({ "opened": false }));
    // The same static key, not one allocated per event.
    assert!(std::ptr::eq(first[0].0, second[0].0));
}

#[test]
fn a_selection_s_box_reaches_the_core_as_bounds() {
    // A selectable view's selection (`areaSelectionChanged`): the core adds
    // `pageBounds` to the box it gets.
    let selected = fields(
        "onSelectionChange",
        json!({
            "text": "beta",
            "start": 6,
            "bounds": { "origin": { "x": 12.5, "y": 0 }, "size": { "width": 40, "height": 22 } },
        }),
    );
    assert_eq!(
        get(&selected, "bounds"),
        Some(PayloadValue::Bounds(bounds(
            point(px(12.5), px(0.0)),
            size(px(40.0), px(22.0))
        )))
    );
    assert_eq!(
        get(&selected, "text"),
        Some(PayloadValue::Str("beta".into()))
    );
    // An object that is no box is left out, as other nested values.
    let partial = fields(
        "onSelectionChange",
        json!({ "text": "beta", "bounds": { "origin": { "x": 1 } } }),
    );
    assert_eq!(get(&partial, "bounds"), None);
}

#[test]
fn nested_values_are_left_out() {
    let fields = fields(
        "onOpenUrl",
        json!({ "id": 1, "nested": { "a": 1 }, "list": [1] }),
    );
    assert_eq!(fields.len(), 1);
}

#[test]
fn wheels_reach_the_core_with_their_unit() {
    let sent = |mode: &str| {
        payload(
            EventKind::Wheel,
            json!({
                "position": { "x": 1, "y": 2 },
                "pagePosition": { "x": 11, "y": 12 },
                "delta": { "x": 0, "y": -3 },
                "deltaMode": mode,
                "modifiers": { "control": true, "alt": false, "shift": false, "platform": false },
            }),
        )
    };
    let Some(EventPayload::Wheel(lines)) = sent("lines") else {
        panic!("onWheel carries a wheel");
    };
    assert_eq!(
        lines.delta,
        nsh_core::WheelDelta::Lines(nsh_core::geometry::point(0.0, -3.0))
    );
    assert!(lines.modifiers.ctrl);
    assert_eq!(lines.page_position.x.0, 11.0);
    let Some(EventPayload::Wheel(points)) = sent("points") else {
        panic!("onWheel carries a wheel");
    };
    assert!(points.delta.precise());
    assert_eq!(points.delta.xy(), (0.0, -3.0));
}

#[test]
fn pinches_reach_the_core_with_their_phase() {
    let Some(EventPayload::Pinch(pinch)) = payload(
        EventKind::Pinch,
        json!({
            "position": { "x": 1, "y": 2 },
            "pagePosition": { "x": 11, "y": 12 },
            "delta": 0.25,
            "phase": "start",
            "modifiers": { "control": false, "alt": false, "shift": true, "platform": false },
        }),
    ) else {
        panic!("onPinch carries a pinch");
    };
    assert_eq!(pinch.delta.0, 0.25);
    assert_eq!(pinch.phase, nsh_core::PinchPhase::Start);
    assert_eq!(pinch.page_position.y.0, 12.0);
    assert!(pinch.modifiers.shift);
}

#[test]
fn a_release_reports_its_button_but_not_one_it_cannot_name() {
    use nsh_core::MouseButton;

    let button = |value: serde_json::Value| match payload(EventKind::MouseUp, value) {
        Some(EventPayload::Mouse(event)) => event.button.unwrap(),
        other => panic!("{other:?}"),
    };
    // A keyboard or scripted release names no button: it is the primary one,
    // which `onPressUp` pairs with.
    assert_eq!(button(json!({})), MouseButton::Left);
    assert_eq!(button(json!({ "button": "right" })), MouseButton::Right);
    // A name this build does not know is no release at all; it must not read
    // as the primary button.
    assert!(payload(EventKind::MouseUp, json!({ "button": "side" })).is_none());
}

#[test]
fn aux_click_reports_named_and_extra_buttons_and_rejects_left_or_invalid() {
    use nsh_core::AuxClickButton;

    let aux = |value: serde_json::Value| match payload(EventKind::AuxClick, value) {
        Some(EventPayload::AuxClick(event)) => Some(event),
        None => None,
        other => panic!("{other:?}"),
    };
    let middle = aux(json!({
        "position": { "x": 4, "y": 5 },
        "pagePosition": { "x": 14, "y": 15 },
        "modifiers": { "control": false, "alt": true, "shift": false, "platform": false },
        "button": "middle",
    }))
    .expect("middle aux click");
    assert_eq!(middle.button, AuxClickButton::Middle);
    assert_eq!(middle.position, point(px(4.0), px(5.0)));
    assert_eq!(middle.page_position, point(px(14.0), px(15.0)));
    assert!(middle.modifiers.alt);

    let extra = aux(json!({
        "position": { "x": 1, "y": 2 },
        "pagePosition": { "x": 3, "y": 4 },
        "button": "other",
        "nativeButton": 5,
    }))
    .expect("extra aux click");
    assert_eq!(extra.button, AuxClickButton::Other(5));

    assert!(aux(json!({ "button": "left" })).is_none());
    assert!(aux(json!({ "button": "other" })).is_none());
    assert!(aux(json!({ "button": "other", "nativeButton": -1 })).is_none());
    assert!(aux(json!({})).is_none());
}

#[test]
fn file_drop_classifies_web_links_and_drops_unacceptable_schemes() {
    let Some((EventKind::FileDrop, EventPayload::FileContents(contents))) = crate::event::file_drop(
        false,
        &json!({
            "mimeTypes": [],
            "x": 15,
            "y": 25,
            "files": [],
            "links": [
                "HTTPS://EXAMPLE.COM/cat.png",
                "javascript:alert(1)",
                "data:text/plain,hi",
                "ftp://example.com/a",
                "file:///tmp/local.txt",
                "/relative/path",
                "http://example.org/page",
            ],
        }),
        Vec::new(),
    ) else {
        panic!("acceptable web links produce a FileDrop payload");
    };
    assert!(contents.uris.is_empty());
    assert!(contents.files.is_empty());
    assert!(contents.mime_types.is_empty());
    assert_eq!(
        contents.links,
        ["https://example.com/cat.png", "http://example.org/page"]
    );
    assert_eq!(contents.page_position, Some(point(px(15.0), px(25.0))));
}

#[test]
fn file_drop_delivers_files_only_when_both_files_and_links_arrive() {
    let Some((EventKind::FileDrop, EventPayload::FileContents(read_file))) =
        crate::event::file_drop(
            false,
            &json!({
                "mimeTypes": ["image/png"],
                "x": 10,
                "y": 20,
                "files": [{ "name": "cat.png", "type": "image/png", "size": 3, "read": true }],
                "links": ["https://example.com/cat.png"],
            }),
            vec![b"png".to_vec()],
        )
    else {
        panic!("read file drop produces a FileDrop payload");
    };
    assert!(read_file.uris.is_empty());
    assert_eq!(read_file.mime_types, ["image/png"]);
    assert_eq!(read_file.files.len(), 1);
    assert_eq!(read_file.files[0].name, "cat.png");
    assert_eq!(read_file.files[0].data.bytes(), b"png");
    assert_eq!(read_file.files[0].len, 3);
    assert!(read_file.links.is_empty());
    assert_eq!(read_file.page_position, Some(point(px(10.0), px(20.0))));

    let Some((EventKind::FileDrop, EventPayload::FileContents(too_large))) =
        crate::event::file_drop(
            false,
            &json!({
                "mimeTypes": ["application/octet-stream"],
                "x": 1,
                "y": 2,
                "files": [{ "name": "huge.bin", "type": "application/octet-stream", "size": 999999999, "read": false }],
                "links": ["https://example.com/huge.bin"],
            }),
            Vec::new(),
        )
    else {
        panic!("too-large file drop still produces a FileDrop payload");
    };
    assert_eq!(too_large.files.len(), 1);
    assert_eq!(
        too_large.files[0].status,
        nsh_core::picker::PickedStatus::TooLarge
    );
    assert_eq!(too_large.files[0].len, 999_999_999);
    assert!(too_large.links.is_empty());
}

#[test]
fn file_drop_suppresses_empty_and_rejected_only_drops() {
    for links in [
        json!(["javascript:alert(1)"]),
        json!([
            "file:///tmp/a.txt",
            "ftp://example.com/f",
            "data:text/html,x",
            "/relative"
        ]),
        json!([]),
    ] {
        assert!(
            crate::event::file_drop(
                false,
                &json!({ "mimeTypes": [], "x": 10, "y": 20, "files": [], "links": links }),
                Vec::new(),
            )
            .is_none(),
            "expected no drop event for {links}"
        );
        assert_eq!(
            crate::event::file_drop(
                false,
                &json!({
                    "mimeTypes": [],
                    "x": 10,
                    "y": 20,
                    "files": [],
                    "links": links,
                    "entered": true,
                }),
                Vec::new(),
            ),
            Some((EventKind::FileDragLeave, EventPayload::None)),
            "expected FileDragLeave for entered rejected drop {links}"
        );
    }
    let Some((EventKind::FileDrop, EventPayload::FileContents(dir))) = crate::event::file_drop(
        false,
        &json!({ "mimeTypes": [""], "x": 5, "y": 6, "files": [], "links": [] }),
        Vec::new(),
    ) else {
        panic!("directory-only drop stays dispatched");
    };
    assert_eq!(dir.mime_types, [""]);
    assert!(dir.files.is_empty());
    assert!(dir.links.is_empty());
}

#[test]
fn file_drag_enter_reports_types_only_and_no_links() {
    let Some((EventKind::FileDragEnter, EventPayload::FileContents(enter_files))) =
        crate::event::file_drop(
            true,
            &json!({
                "mimeTypes": ["image/png"],
                "files": [],
                "links": ["https://example.com/hidden"],
            }),
            Vec::new(),
        )
    else {
        panic!("drag enter always produces a FileDragEnter payload");
    };
    assert_eq!(enter_files.mime_types, ["image/png"]);
    assert!(enter_files.links.is_empty());
    assert!(enter_files.page_position.is_none());

    let Some((EventKind::FileDragEnter, EventPayload::FileContents(enter_links))) =
        crate::event::file_drop(true, &json!({ "mimeTypes": [], "files": [] }), Vec::new())
    else {
        panic!("link drag enter produces a FileDragEnter payload with empty types");
    };
    assert!(enter_links.mime_types.is_empty());
    assert!(enter_links.links.is_empty());
    assert!(enter_links.page_position.is_none());
}

#[test]
fn a_key_event_reports_altgraph_as_the_native_backends_do() {
    use crate::event::{key_event, key_modifiers};

    // AltGr is Ctrl and Alt with AltGraph: the bits `nsh.js` sends.
    let altgr = key_event(
        "@".into(),
        "KeyQ".into(),
        key_modifiers(1 | 2 | 16),
        false,
        0.0,
    );
    assert!(altgr.modifiers.alt_graph && altgr.modifiers.ctrl && altgr.modifiers.alt);
    let plain = key_event("q".into(), "KeyQ".into(), key_modifiers(4), true, 7.0);
    assert!(!plain.modifiers.alt_graph && plain.modifiers.shift);
    assert!(plain.repeat);
    assert_eq!(&*plain.key, "q");
    assert_eq!(&*plain.code, "KeyQ");
    assert_eq!(plain.timestamp, 7.0);
}
