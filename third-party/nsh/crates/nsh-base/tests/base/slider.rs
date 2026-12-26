//! `Slider`: dragging a thumb reports each new value, snapped to the step,
//! then the end of the change once; a range's thumbs never cross, and two
//! at one value part the way a drag starting on them goes; the keyboard moves the
//! focused thumb by WAI-ARIA's slider keys, and a screen reader's
//! increment and decrement step it; a disabled slider takes none of it; the
//! app owns a controlled value, and an uncontrolled slider keeps its own. In
//! a right-to-left layout a horizontal slider runs from the right: its
//! `min` at the right, drags and Left raising it. Content drawn in a thumb
//! follows that thumb's hover, drag and keyboard focus through its
//! `group-*:` classes.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use nsh_base::{Slider, SliderApi, SliderThumb, SliderThumbContext, SliderValue, slider};
use nsh_core::{
    Command, EventKind, EventPayload, MountItem, NodeId, PayloadValue, PointerType, ROOT_ID, Size,
    TouchEvent, TouchPhase, TouchPoint,
    geometry::{Axis, point},
    keymap::When,
    platform::Os,
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::{DragOptions, Headless, TouchAction, TouchPointer};

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    /// The value at first.
    value: SliderValue,
    /// The app keeps its value whatever the user asks.
    refusing: bool,
    /// The slider owns the value, from `defaultValue`.
    uncontrolled: bool,
    /// The app hears the slider's changes (and their ends).
    listens: bool,
    disabled: bool,
    vertical: bool,
}

/// The app owns `value` and sets the one `onChange` reports.
fn controlled(value: impl Into<SliderValue>) -> HarnessProps {
    HarnessProps {
        value: value.into(),
        refusing: false,
        uncontrolled: false,
        listens: true,
        disabled: false,
        vertical: false,
    }
}

/// `40`, `20-60`.
fn show(value: SliderValue) -> String {
    match value {
        SliderValue::Single(v) => format!("{v}"),
        SliderValue::Range(a, b) => format!("{a}-{b}"),
    }
}

/// A slider from 0 to 100 by 5 on a track 200 long (its thumb 10 square,
/// its indicator 4 thick), labelled `Volume` (a range's start `Low`, its end
/// `High`); the app's value, the values `onChange` reported and the ends
/// `onChangeEnd` reported.
#[component]
fn Harness(props: HarnessProps) -> impl IntoElement {
    let value = signal(props.value);
    let changes = signal(Vec::<String>::new());
    let ends = signal(Vec::<String>::new());
    let follows = !props.refusing && !props.uncontrolled;
    let axis = if props.vertical {
        Axis::Vertical
    } else {
        Axis::Horizontal
    };
    let range = props.value.is_range();
    let control = component_ref::<Slider>();
    for (key, thumb) in [
        ("f5", None),
        ("f6", Some(SliderThumb::Start)),
        ("f7", Some(SliderThumb::End)),
    ] {
        on_key(key, move |_| {
            control.api::<SliderApi>().unwrap().focus(thumb)
        });
    }
    let el = slider()
        .component_ref(&control)
        .step(5.0)
        .axis(axis)
        .disabled(props.disabled)
        .accessibility_label(if range { "High" } else { "Volume" })
        .start_accessibility_label("Low")
        .track_style(move |s| match axis {
            Axis::Horizontal => s.w(px(200.0)).h(px(20.0)).justify_center(),
            Axis::Vertical => s.h(px(200.0)).w(px(20.0)).items_center(),
        })
        .indicator_style(move |s| match axis {
            Axis::Horizontal => s.h(px(4.0)),
            Axis::Vertical => s.w(px(4.0)).h_full(),
        })
        .thumb_style(|s| s.size(px(10.0)));
    let el = if props.listens {
        el.on_change(move |v: &SliderValue| {
            changes.update(|c| c.push(show(*v)));
            if follows {
                value.set(*v);
            }
        })
        .on_change_end(move |v: &SliderValue| ends.update(|e| e.push(show(*v))))
    } else {
        el
    };
    let el = if props.uncontrolled {
        el.default_value(props.value)
    } else {
        el.value(move || value.get())
    };
    view()
        .child(view().p(px(20.0)).child(el))
        .child(text(move || format!("Value {}", show(value.get()))))
        .child(text(move || {
            format!("Changes {}", changes.get().join(", "))
        }))
        .child(text(move || format!("Ends {}", ends.get().join(", "))))
}

/// The harness of `props` on a headless Linux surface (Tab stops at the
/// thumbs there, and a key's release reaches the focused thumb).
fn start(props: HarnessProps) -> Headless {
    start_in(props, false)
}

/// [`start`] in a right-to-left layout with `rtl`.
fn start_in(props: HarnessProps, rtl: bool) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            props.clone()
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.rtl = rtl;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ends").unwrap();
    app
}

/// A screen reader's `action` (`increment`, `decrement`) on the thumb
/// `selector` names.
fn accessibility_action(app: &mut Headless, selector: &str, action: &str) {
    let thumb = app
        .screen()
        .press_target(selector)
        .unwrap()
        .expect("a thumb");
    app.engine().control().dispatch_event(
        thumb,
        EventKind::AccessibilityAction,
        EventPayload::Map(vec![("actionName", PayloadValue::Str(action.into()))]),
    );
}

#[test]
fn a_drag_reports_each_value_on_the_step_then_its_end_once() {
    let mut app = start(controlled(40.0));
    assert!(app.shows("Value 40"));
    assert_eq!(app.screen().count("role:adjustable").unwrap(), 1);
    // 40 points of 200: a fifth of the range, by steps of 5.
    app.drag(
        "label:Volume",
        point(px(40.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("text:Value 60").unwrap();
    app.wait_for("text:Changes 45, 50, 55, 60").unwrap();
    app.wait_for("text:Ends 60").unwrap();
    // Past the end: held at the maximum, each value reported once.
    app.drag(
        "label:Volume",
        point(px(150.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("text:Value 100").unwrap();
    app.wait_for("text:Ends 60, 100").unwrap();
    assert!(app.shows("Changes 45, 50, 55, 60, 65, 70, 75, 80, 85, 90, 95, 100"));
}

#[test]
fn a_vertical_slider_has_its_minimum_at_the_bottom() {
    let mut props = controlled(40.0);
    props.vertical = true;
    let mut app = start(props);
    app.drag(
        "label:Volume",
        point(px(0.0), px(-40.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("text:Value 60").unwrap();
    app.wait_for("text:Ends 60").unwrap();
}

#[test]
fn a_vertical_thumb_reports_its_axis_to_screen_readers() {
    let mut props = controlled(40.0);
    props.vertical = true;
    let app = start(props);
    assert_eq!(
        app.screen().accessibility_orientation("role:adjustable"),
        Ok(Some(Axis::Vertical))
    );
}

#[test]
fn a_ranges_thumbs_never_cross_and_part_the_way_the_pointer_goes() {
    let mut app = start(controlled((20.0, 60.0)));
    assert_eq!(app.screen().count("role:adjustable").unwrap(), 2);
    // The start stops at the end.
    app.drag(
        "label:Low",
        point(px(100.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("text:Value 60-60").unwrap();
    app.wait_for("text:Ends 60-60").unwrap();
    // Two thumbs at one value: dragging the end's toward the minimum moves
    // the start, which can go there.
    app.drag(
        "label:High",
        point(px(-40.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("text:Value 40-60").unwrap();
    // And the start's toward the maximum moves itself, up to the end.
    app.drag(
        "label:Low",
        point(px(60.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("text:Value 60-60").unwrap();
    app.drag(
        "label:Low",
        point(px(30.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("text:Value 60-75").unwrap();
}

#[test]
fn the_ref_focuses_the_only_thumb_without_changing_the_value() {
    let mut app = start(controlled(40.0));
    app.press_key("f5").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:Value 45").unwrap();
    assert!(app.shows("Changes 45"));
    assert!(app.shows("Ends 45"));
}

#[test]
fn the_ref_focuses_either_endpoint_even_when_they_coincide() {
    let mut app = start(controlled((40.0, 40.0)));
    app.press_key("f7").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:Value 40-45").unwrap();
    app.press_key("f6").unwrap();
    app.press_key("left").unwrap();
    app.wait_for("text:Value 35-45").unwrap();
    // Re-entering without an endpoint follows Tab order.
    app.press_key("f7").unwrap();
    app.press_key("f5").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:Value 40-45").unwrap();
    assert!(app.shows("Changes 40-45, 35-45, 40-45"));
}

#[test]
fn keys_move_the_focused_thumb_and_each_is_a_whole_change() {
    let mut app = start(controlled((20.0, 60.0)));
    // Tab reaches the start thumb, then the end's.
    app.press_key("tab").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:Value 25-60").unwrap();
    app.wait_for("text:Ends 25-60").unwrap();
    app.press_key("up").unwrap();
    app.wait_for("text:Value 30-60").unwrap();
    app.press_key("down").unwrap();
    app.press_key("left").unwrap();
    app.wait_for("text:Value 20-60").unwrap();
    // A page is a tenth of the range.
    app.press_key("pageup").unwrap();
    app.wait_for("text:Value 30-60").unwrap();
    app.press_key("pagedown").unwrap();
    app.wait_for("text:Value 20-60").unwrap();
    // Home and End go as far as the thumb can: the start up to the end.
    app.press_key("end").unwrap();
    app.wait_for("text:Value 60-60").unwrap();
    app.press_key("home").unwrap();
    app.wait_for("text:Value 0-60").unwrap();
    assert!(app.shows("Ends 25-60, 30-60, 25-60, 20-60, 30-60, 20-60, 60-60, 0-60"));

    app.press_key("tab").unwrap();
    app.press_key("end").unwrap();
    app.wait_for("text:Value 0-100").unwrap();
    // Nothing changes at the maximum: nothing reported.
    app.press_key("right").unwrap();
    app.press_key("home").unwrap();
    app.wait_for("text:Value 0-0").unwrap();
    assert!(app.shows("Ends 25-60, 30-60, 25-60, 20-60, 30-60, 20-60, 60-60, 0-60, 0-100, 0-0"));
}

#[test]
fn a_held_key_is_one_change_that_ends_on_its_release() {
    let mut app = start(controlled(20.0));
    app.press_key("tab").unwrap();
    // Each auto-repeat steps the thumb; the release ends the change once.
    app.hold_key("right", 9).unwrap();
    app.wait_for("text:Value 70").unwrap();
    assert!(app.shows("Changes 25, 30, 35, 40, 45, 50, 55, 60, 65, 70"));
    assert!(app.shows("Ends 70"));
    // Held past the maximum: the end is the last value it set.
    app.hold_key("pageup", 5).unwrap();
    app.wait_for("text:Value 100").unwrap();
    assert!(app.shows("Ends 70, 100"));
    // A key that does not repeat (Home) fires once however long it is held.
    app.hold_key("home", 4).unwrap();
    app.wait_for("text:Value 0").unwrap();
    assert!(app.shows("Ends 70, 100, 0"));
}

#[test]
fn right_to_left_left_raises_a_horizontal_slider() {
    let mut app = start_in(controlled(40.0), true);
    app.press_key("tab").unwrap();
    app.press_key("left").unwrap();
    app.wait_for("text:Value 45").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:Value 40").unwrap();
    // Up and Down, Home and End keep their meaning.
    app.press_key("up").unwrap();
    app.wait_for("text:Value 45").unwrap();
    app.press_key("down").unwrap();
    app.wait_for("text:Value 40").unwrap();
    app.press_key("end").unwrap();
    app.wait_for("text:Value 100").unwrap();
    assert!(app.shows("Ends 45, 40, 45, 40, 100"));
}

#[test]
fn right_to_left_a_vertical_slider_keeps_its_keys() {
    let mut props = controlled(40.0);
    props.vertical = true;
    let mut app = start_in(props, true);
    app.press_key("tab").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:Value 45").unwrap();
    app.press_key("left").unwrap();
    app.wait_for("text:Value 40").unwrap();
    // A drag up raises it, as in a left-to-right layout.
    app.drag(
        "label:Volume",
        point(px(0.0), px(-40.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("text:Value 60").unwrap();
}

#[test]
fn a_screen_reader_steps_each_thumb() {
    let mut app = start(controlled((20.0, 60.0)));
    accessibility_action(&mut app, "label:Low", "increment");
    app.wait_for("text:Value 25-60").unwrap();
    app.wait_for("text:Ends 25-60").unwrap();
    accessibility_action(&mut app, "label:High", "decrement");
    app.wait_for("text:Value 25-55").unwrap();
    app.wait_for("text:Ends 25-60, 25-55").unwrap();
}

#[test]
fn a_disabled_slider_takes_no_drag_key_or_step() {
    let mut props = controlled(40.0);
    props.disabled = true;
    let mut app = start(props);
    assert!(!app.screen().enabled("label:Volume").unwrap());
    app.drag(
        "label:Volume",
        point(px(40.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    // Neither Tab nor the ref takes the focus into a disabled slider.
    app.press_key("tab").unwrap();
    app.press_key("right").unwrap();
    app.clear_commands();
    app.press_key("f5").unwrap();
    app.press_key("right").unwrap();
    app.idle(std::time::Duration::from_millis(100)).unwrap();
    assert!(
        !app.screen()
            .commands()
            .iter()
            .any(|(_, c)| *c == Command::Focus)
    );
    assert!(app.shows("Value 40"));
    assert!(app.shows("Changes"));
    assert!(app.shows("Ends"));
}

#[test]
fn a_controlled_slider_shows_the_apps_value() {
    let mut props = controlled(40.0);
    props.refusing = true;
    let mut app = start(props);
    app.drag(
        "label:Volume",
        point(px(40.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    // What the user asked for is reported, the app's value stays.
    app.wait_for("text:Ends 60").unwrap();
    assert!(app.shows("Changes 45, 50, 55, 60"));
    assert!(app.shows("Value 40"));
    // A key steps from the value shown.
    app.press_key("tab").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:Ends 60, 45").unwrap();
}

#[test]
fn an_uncontrolled_slider_keeps_its_own_value() {
    let mut props = controlled(40.0);
    props.uncontrolled = true;
    let mut app = start(props);
    app.drag(
        "label:Volume",
        point(px(40.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("text:Ends 60").unwrap();
    // The next drag starts where the last ended.
    app.drag(
        "label:Volume",
        point(px(20.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("text:Ends 60, 70").unwrap();
    app.press_key("tab").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:Ends 60, 70, 75").unwrap();
}

#[test]
fn an_unlistened_uncontrolled_slider_still_moves_without_reporting() {
    let mut props = controlled(40.0);
    props.uncontrolled = true;
    props.listens = false;
    let (mut app, sent) = start_watching(props);
    app.drag(
        "label:Volume",
        point(px(40.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    // No change was reported (the Changes text stays empty) …
    assert!(!app.shows("Changes 45"));
    // … but the thumb moved along the track and keeps its own value for
    // the next drag, as an unlistened slider must.
    let first = sent.lock().unwrap().lefts.first().copied();
    let rose = sent
        .lock()
        .unwrap()
        .lefts
        .iter()
        .max_by(|a, b| a.partial_cmp(b).unwrap())
        .copied();
    assert!(rose > first, "thumb lefts rose from {first:?} to {rose:?}");
    app.drag(
        "label:Volume",
        point(px(20.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    assert!(!app.shows("Changes 45"));
}

/// What the thumb `Volume` was sent: where its frame starts along the
/// track, and the values screen readers were given, in order.
#[derive(Default)]
struct Sent {
    lefts: Vec<f32>,
    said: Vec<Option<f32>>,
}

/// The harness of `props`, recording what its thumb is sent.
fn start_watching(props: HarnessProps) -> (Headless, Arc<Mutex<Sent>>) {
    start_watching_in(props, false)
}

/// [`start_watching`] in a right-to-left layout with `rtl`.
fn start_watching_in(props: HarnessProps, rtl: bool) -> (Headless, Arc<Mutex<Sent>>) {
    let mut app = start_in(props, rtl);
    let thumb = app
        .screen()
        .press_target("label:Volume")
        .unwrap()
        .expect("a thumb");
    let sent = Arc::new(Mutex::new(Sent::default()));
    let into = sent.clone();
    app.observe(move |_, batch| {
        let mut sent = into.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::Frame { id, frame } if *id == thumb => sent.lefts.push(frame.origin.x.0),
                MountItem::ViewProps { id, props } if *id == thumb => sent
                    .said
                    .push(props.accessibility.value.as_ref().and_then(|v| v.now)),
                _ => {}
            }
        }
    });
    (app, sent)
}

#[test]
fn a_drag_moves_the_thumb_natively_before_the_app_answers() {
    // An app that keeps 40: the thumb still follows the pointer during the
    // drag (no wait for `onChange` to come back as `value`), and goes back
    // to the app's value when the drag ends.
    let mut props = controlled(40.0);
    props.refusing = true;
    let (mut app, sent) = start_watching(props);
    // 40 points of 200 from 40%: 60%, 120 points along the indicator.
    app.drag_and_hold(
        "label:Volume",
        point(px(40.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("text:Changes 45, 50, 55, 60").unwrap();
    assert_eq!(sent.lock().unwrap().lefts.last(), Some(&120.0));
    assert!(app.shows("Value 40"));
    app.drop_held().unwrap();
    app.wait_for("text:Ends 60").unwrap();
    assert_eq!(sent.lock().unwrap().lefts.last(), Some(&80.0));
}

#[test]
fn a_local_rtl_track_places_min_at_the_right_and_left_raises_value() {
    #[derive(Clone, PartialEq, Props)]
    struct DirectionProps {
        rtl: bool,
    }
    #[component]
    fn DirectedSlider(props: DirectionProps) -> impl IntoElement {
        let value = signal(0.0);
        view()
            .test_id("track-container")
            .w(px(200.0))
            .direction(if props.rtl {
                LayoutDirection::Rtl
            } else {
                LayoutDirection::Ltr
            })
            .child(
                slider()
                    .accessibility_label("Volume")
                    .value(move || SliderValue::Single(value.get()))
                    .step(5.0)
                    .track_style(|style| style.w(px(200.0)).h(px(20.0)))
                    .thumb_style(|style| style.size(px(10.0)))
                    .on_change(move |next: &SliderValue| {
                        if let SliderValue::Single(next) = next {
                            value.set(*next);
                        }
                    }),
            )
            .child(text(move || format!("Value {}", value.get())))
    }
    let mut creates = Vec::new();
    for rtl in [false, true] {
        let mut config = EngineConfig::new(nsh_testing::windowed_root_with::<DirectedSlider>(
            move || DirectionProps { rtl },
        ));
        config.environment.os = Os::MacOs;
        config.environment.rtl = false;
        let mut app = Headless::start(config).unwrap();
        let batches = Arc::new(Mutex::new(Vec::new()));
        let observed = batches.clone();
        app.observe(move |_, batch| {
            let count = batch
                .items
                .iter()
                .filter(|item| matches!(item, MountItem::Create { .. }))
                .count();
            if count > 0 {
                observed.lock().unwrap().push(count);
            }
        });
        app.first_render().unwrap();
        app.wait_for("text:Value 0").unwrap();
        creates.push(batches.lock().unwrap().clone());
        let bounds = |selector| app.screen().layout(selector).unwrap().unwrap().bounds;
        let track = bounds("id:track-container");
        assert_eq!(
            bounds("label:Volume").left(),
            if rtl { track.right() } else { track.left() }
        );
        app.press_key("tab").unwrap();
        app.press_key(if rtl { "left" } else { "right" }).unwrap();
        app.wait_for("text:Value 5").unwrap();
    }
    assert!(!creates[0].is_empty());
    assert_eq!(
        creates[0], creates[1],
        "mirroring must not mount any view twice"
    );
    eprintln!(
        "Slider creates per mount batch: LTR {:?}, local RTL {:?}",
        creates[0], creates[1]
    );
}

#[test]
fn right_to_left_the_thumb_sits_from_the_right_and_a_drag_left_raises_it() {
    let mut props = controlled(40.0);
    props.refusing = true;
    let (mut app, sent) = start_watching_in(props, true);
    // 40% from the right end of 200: 80 from it, 120 from the left.
    app.drag_and_hold(
        "label:Volume",
        point(px(-40.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("text:Changes 45, 50, 55, 60").unwrap();
    // 60% from the right: 80 from the left.
    assert_eq!(sent.lock().unwrap().lefts.last(), Some(&80.0));
    app.drop_held().unwrap();
    app.wait_for("text:Ends 60").unwrap();
    assert_eq!(sent.lock().unwrap().lefts.last(), Some(&120.0));
}

#[test]
fn screen_readers_hear_a_drags_value_at_its_end() {
    let (mut app, sent) = start_watching(controlled(40.0));
    app.drag_and_hold(
        "label:Volume",
        point(px(40.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("text:Value 60").unwrap();
    // No screen reader runs: the moves send the thumb no value.
    assert!(
        sent.lock()
            .unwrap()
            .said
            .iter()
            .all(|now| *now == Some(40.0)),
    );
    app.drop_held().unwrap();
    app.wait_for("text:Ends 60").unwrap();
    assert_eq!(sent.lock().unwrap().said.last(), Some(&Some(60.0)));
}

/// How many times each run of [`Bubbles`] drew its thumbs' content, by
/// its `run`.
static DRAWN: Mutex<Vec<Arc<AtomicUsize>>> = Mutex::new(Vec::new());

#[derive(Clone, PartialEq, Props)]
struct BubblesProps {
    /// Its counter in [`DRAWN`].
    run: u32,
}

/// The states a thumb's content follows, by the `group-*:` variant that
/// marks each.
const STATES: &[(&str, &str)] = &[
    ("hover", "group-hover"),
    ("dragging", "group-data-dragging"),
    ("focus", "group-focus-visible"),
];

/// A range slider from 0 to 100 by 5 on a track 200 long (thumbs `Low` and
/// `High`, 10 square), each thumb drawing a mark per state its `group-*:`
/// class colors (`start-hover`, `end-dragging`, ...); the app's value.
#[component]
fn Bubbles(props: BubblesProps) -> impl IntoElement {
    let value = signal(SliderValue::Range(20.0, 60.0));
    let drawn = DRAWN.lock().unwrap()[props.run as usize].clone();
    let el = slider()
        .step(5.0)
        .accessibility_label("High")
        .start_accessibility_label("Low")
        .track_style(|s| s.w(px(200.0)).h(px(20.0)).justify_center())
        .indicator_style(|s| s.h(px(4.0)))
        .thumb_style(|s| s.size(px(10.0)))
        .value(move || value.get())
        .on_change(move |v: &SliderValue| value.set(*v))
        .render_thumb(move |thumb: &SliderThumbContext| {
            drawn.fetch_add(1, Ordering::Relaxed);
            let name = if thumb.start { "start" } else { "end" };
            let mut content = view();
            for (state, variant) in STATES {
                content = content.child(
                    view()
                        .test_id(&format!("{name}-{state}"))
                        .size(px(2.0))
                        .app_class(SharedString::from(format!("{variant}:bg-[#0000ff]"))),
                );
            }
            content
        });
    view()
        .child(view().p(px(20.0)).child(el))
        .child(text(move || format!("Value {}", show(value.get()))))
}

/// [`Bubbles`] on a headless surface of `os`, and how many times it drew
/// its thumbs' content.
fn start_bubbles(os: Os) -> (Headless, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let run = {
        let mut drawn = DRAWN.lock().unwrap();
        drawn.push(count.clone());
        drawn.len() as u32 - 1
    };
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Bubbles>(move || {
            BubblesProps { run }
        }))
    };
    config.environment.os = os;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Value 20-60").unwrap();
    (app, count)
}

/// The thumbs' marks their states color now, as `start-hover`, ...
fn marked(app: &mut Headless) -> Vec<String> {
    app.wait(Duration::from_millis(50)).unwrap();
    let mut on = Vec::new();
    for thumb in ["start", "end"] {
        for (state, _) in STATES {
            let id = format!("{thumb}-{state}");
            let style = app.screen().view_style(&format!("id:{id}")).unwrap();
            if style.and_then(|s| s.background_color).is_some() {
                on.push(id);
            }
        }
    }
    on
}

#[test]
fn a_thumbs_content_follows_the_pointer_over_it_and_its_drag() {
    let (mut app, drawn) = start_bubbles(Os::MacOs);
    assert!(marked(&mut app).is_empty());
    // The mouse over the start thumb: its content alone.
    app.hover("label:Low").unwrap();
    assert_eq!(marked(&mut app), ["start-hover"]);
    app.hover("text:Value 20-60").unwrap();
    assert!(marked(&mut app).is_empty());
    // Pressed on the end thumb: dragging from the press, before it moves.
    app.drag_and_hold(
        "label:High",
        point(px(0.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    assert!(marked(&mut app).contains(&"end-dragging".to_owned()));
    assert!(!marked(&mut app).contains(&"start-dragging".to_owned()));
    app.drop_held().unwrap();
    assert!(!marked(&mut app).iter().any(|m| m.ends_with("-dragging")));
    // Drawn once per thumb: the states are classes, nothing drawn again.
    app.drag(
        "label:High",
        point(px(20.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("text:Value 20-70").unwrap();
    assert_eq!(drawn.load(Ordering::Relaxed), 2);
}

/// A finger's `phase` on the track, `x` along it. A selector's drag goes to
/// the view it names and the views around it, so naming the slider never
/// reaches the track inside it: the track is the view around the
/// indicator around the thumbs.
fn touch_track(app: &mut Headless, phase: TouchPhase, x: f32) {
    touch_track_at(app, phase, x, 0.0);
}

fn touch_track_at(app: &mut Headless, phase: TouchPhase, x: f32, timestamp: f64) {
    let nodes = app.screen().layout_nodes();
    let parent = |id: NodeId| {
        nodes
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.parent)
            .expect("on screen")
    };
    let thumb = app.screen().id("label:High").unwrap();
    let track = parent(parent(thumb));
    let bounds = nodes
        .iter()
        .find(|n| n.id == track)
        .expect("on screen")
        .bounds;
    // The view found is the track [`Bubbles`] makes 200 long: the slider's
    // parts were laid out otherwise.
    assert_eq!(bounds.size.width, px(200.0), "the track");
    let origin = bounds.origin;
    let location = point(px(x), px(10.0));
    let payload = EventPayload::Touch(Box::new(TouchEvent {
        phase,
        timestamp,
        modifiers: Default::default(),
        activated: None,
        points: vec![TouchPoint {
            id: 1,
            target: track,
            path: if phase == TouchPhase::Start {
                vec![track]
            } else {
                Vec::new()
            },
            page: origin + location,
            location,
            changed: true,
            pointer_type: PointerType::Touch,
            pressure: 0.5,
            tilt_x: 0.0,
            tilt_y: 0.0,
            coalesced: Vec::new(),
            eraser: false,
            barrel: false,
        }],
    }));
    app.engine()
        .control()
        .dispatch_event(ROOT_ID, EventKind::Touch, payload);
}

#[test]
fn a_press_on_the_track_marks_the_thumb_it_moves() {
    let (mut app, _) = start_bubbles(Os::Ios);
    // At 75% of the track: past the middle of the two thumbs (40%), so the
    // end's thumb jumps there, dragging until the finger lifts.
    touch_track(&mut app, TouchPhase::Start, 150.0);
    app.wait_for("text:Value 20-75").unwrap();
    assert_eq!(marked(&mut app), ["end-dragging"]);
    touch_track(&mut app, TouchPhase::End, 150.0);
    assert!(marked(&mut app).is_empty());
}

#[test]
fn a_finger_on_a_thumb_marks_it_before_it_moves() {
    let (mut app, _) = start_bubbles(Os::Ios);
    app.drag_and_hold("label:Low", point(px(0.0), px(0.0)), DragOptions::default())
        .unwrap();
    assert_eq!(marked(&mut app), ["start-dragging"]);
    assert!(app.shows("Value 20-60"));
    app.drop_held().unwrap();
    assert!(marked(&mut app).is_empty());
}

#[test]
fn a_ranges_content_shows_the_focus_of_the_thumb_the_keyboard_is_on() {
    let (mut app, _) = start_bubbles(Os::MacOs);
    // Tab reaches the start thumb, then the end's: one shows the focus.
    app.press_key("tab").unwrap();
    assert_eq!(marked(&mut app), ["start-focus"]);
    app.press_key("tab").unwrap();
    assert_eq!(marked(&mut app), ["end-focus"]);
    app.press_key("right").unwrap();
    app.wait_for("text:Value 20-65").unwrap();
    assert_eq!(marked(&mut app), ["end-focus"]);
}

/// A range the app describes by its help line.
#[component]
fn DescribedRange() -> impl IntoElement {
    let help = element_ref();
    view()
        .child(
            slider()
                .test_id("price")
                .default_value(SliderValue::Range(20.0, 60.0))
                .accessibility_label("High")
                .start_accessibility_label("Low")
                .accessibility_described_by(help)
                .track_style(|s| s.w(px(200.0)).h(px(20.0)))
                .thumb_style(|s| s.size(px(10.0))),
        )
        .child(text("Prices in dollars.").element_ref(&help))
}

#[test]
fn its_help_line_is_read_on_each_thumb() {
    let config = EngineConfig {
        viewport: Size::new(px(400.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<DescribedRange>())
    };
    let mut app = Headless::start(config).expect("the engine starts");
    app.first_render().unwrap();
    let screen = app.screen();
    let help = screen.id("text:Prices in dollars.").unwrap();
    for thumb in ["role:adjustable[Low]", "role:adjustable[High]"] {
        assert_eq!(screen.accessibility_described_by(thumb), Ok(Some(help)));
        assert_eq!(
            screen.accessibility_description(thumb),
            Ok(Some("Prices in dollars.".to_owned()))
        );
    }
    // The thumbs take the focus: the slider around them is not described.
    assert_eq!(screen.accessibility_described_by("id:price"), Ok(None));
}

#[derive(Clone, PartialEq, Props)]
struct DynamicDisabledProps {
    value: SliderValue,
    refusing: bool,
    disabled: bool,
}

/// A slider whose `disabled` flips on `f8`, with thumb state marks
/// (`start-dragging`, `end-dragging`, `start-focus`, `end-focus`), ref
/// focus shortcuts (`f5`/`f6`/`f7`), and outer key listeners to verify when
/// slider keys are unbound.
#[component]
fn DynamicDisabledHarness(props: DynamicDisabledProps) -> impl IntoElement {
    let value = signal(props.value);
    let disabled = signal(props.disabled);
    let changes = signal(Vec::<String>::new());
    let ends = signal(Vec::<String>::new());
    let outer_keys = signal(Vec::<String>::new());
    let range = props.value.is_range();
    let control = component_ref::<Slider>();
    on_key("f8", move |_| disabled.update(|d| *d = !*d));
    on_key("f9", move |_| {
        value.update(|v| {
            *v = match *v {
                SliderValue::Range(_, end) => SliderValue::Single(end),
                SliderValue::Single(end) => SliderValue::Range(20.0, end),
            };
        });
    });
    for (key, thumb) in [
        ("f5", None),
        ("f6", Some(SliderThumb::Start)),
        ("f7", Some(SliderThumb::End)),
    ] {
        on_key(key, move |_| {
            control.api::<SliderApi>().unwrap().focus(thumb)
        });
    }
    for key in [
        "right", "left", "up", "down", "pageup", "pagedown", "home", "end",
    ] {
        let name = key.to_owned();
        on_key_with(
            key,
            KeyOptions {
                when: When::Always,
                ..Default::default()
            },
            move |_| outer_keys.update(|keys| keys.push(name.clone())),
        );
    }
    let refusing = props.refusing;
    let el = slider()
        .component_ref(&control)
        .step(5.0)
        .disabled(move || disabled.get())
        .accessibility_label(if range { "High" } else { "Volume" })
        .start_accessibility_label("Low")
        .track_style(|s| s.w(px(200.0)).h(px(20.0)).justify_center())
        .indicator_style(|s| s.h(px(4.0)))
        .thumb_style(|s| s.size(px(10.0)))
        .value(move || value.get())
        .on_change(move |v: &SliderValue| {
            changes.update(|c| c.push(show(*v)));
            if !refusing {
                value.set(*v);
            }
        })
        .on_change_end(move |v: &SliderValue| ends.update(|e| e.push(show(*v))))
        .render_thumb(move |thumb: &SliderThumbContext| {
            let name = if thumb.start { "start" } else { "end" };
            let mut content = view();
            for (state, variant) in STATES {
                content = content.child(
                    view()
                        .test_id(&format!("{name}-{state}"))
                        .size(px(2.0))
                        .app_class(SharedString::from(format!("{variant}:bg-[#0000ff]"))),
                );
            }
            content
        });
    view()
        .child(view().p(px(20.0)).child(el))
        .child(text(move || format!("Disabled {}", disabled.get())))
        .child(text(move || format!("Value {}", show(value.get()))))
        .child(text(move || {
            format!("Changes [{}]", changes.get().join(", "))
        }))
        .child(text(move || format!("Ends [{}]", ends.get().join(", "))))
        .child(text(move || {
            format!("OuterKeys [{}]", outer_keys.get().join(", "))
        }))
}

fn start_dynamic(props: DynamicDisabledProps) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<DynamicDisabledHarness>(
            move || props.clone(),
        ))
    };
    config.environment.os = Os::MacOs;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:OuterKeys []").unwrap();
    app
}

#[test]
fn disabling_during_thumb_drag_cancels_drag_and_blocks_subsequent_moves() {
    // 1. Normal controlled single slider: disabling mid-drag clears dragging
    //    and ignores subsequent moves and release (no Change or ChangeEnd).
    let mut app = start_dynamic(DynamicDisabledProps {
        value: SliderValue::Single(40.0),
        refusing: false,
        disabled: false,
    });
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down {
                target: "label:Volume".into(),
                position: Some(point(px(5.0), px(5.0))),
            },
            TouchAction::Move {
                position: point(px(25.0), px(5.0)),
            },
        ],
    )])
    .unwrap();
    app.wait_for("text:Value 50").unwrap();
    assert!(app.shows("Changes [50]"));
    assert!(app.shows("Ends []"));
    assert!(marked(&mut app).contains(&"end-dragging".to_owned()));

    // Flip `disabled = true` while the finger is still down.
    app.press_key("f8").unwrap();
    app.wait_for("text:Disabled true").unwrap();
    assert!(
        !marked(&mut app).iter().any(|m| m.ends_with("-dragging")),
        "dragging state must clear immediately when disabled"
    );

    // Further moves and release on the active touch must not change the value
    // or emit Change / ChangeEnd.
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Move {
                position: point(px(65.0), px(5.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    assert!(app.shows("Value 50"));
    assert!(app.shows("Changes [50]"));
    assert!(app.shows("Ends []"));

    // Re-enabling restores normal dragging.
    app.press_key("f8").unwrap();
    app.wait_for("text:Disabled false").unwrap();
    app.drag(
        "label:Volume",
        point(px(20.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("text:Value 60").unwrap();
    app.wait_for("text:Ends [60]").unwrap();

    // 2. Refusing controlled slider: disabling mid-drag clears `pending` so
    //    the thumb snaps back to the app's value immediately.
    let mut app = start_dynamic(DynamicDisabledProps {
        value: SliderValue::Single(40.0),
        refusing: true,
        disabled: false,
    });
    let thumb = app
        .screen()
        .press_target("label:Volume")
        .unwrap()
        .expect("a thumb");
    let lefts = Arc::new(Mutex::new(Vec::<f32>::new()));
    let into = lefts.clone();
    app.observe(move |_, batch| {
        let mut lefts = into.lock().unwrap();
        for item in &batch.items {
            if let MountItem::Frame { id, frame } = item
                && *id == thumb
            {
                lefts.push(frame.origin.x.0);
            }
        }
    });
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down {
                target: "label:Volume".into(),
                position: Some(point(px(5.0), px(5.0))),
            },
            TouchAction::Move {
                position: point(px(25.0), px(5.0)),
            },
        ],
    )])
    .unwrap();
    app.wait_for("text:Changes [50]").unwrap();
    assert_eq!(lefts.lock().unwrap().last(), Some(&100.0));

    app.press_key("f8").unwrap();
    app.wait_for("text:Disabled true").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    assert_eq!(
        lefts.lock().unwrap().last(),
        Some(&80.0),
        "pending drag value must clear so thumb returns to controlled value"
    );
    assert!(!marked(&mut app).iter().any(|m| m.ends_with("-dragging")));

    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Move {
                position: point(px(65.0), px(5.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    assert!(app.shows("Changes [50]"));
    assert!(app.shows("Ends []"));
    assert_eq!(lefts.lock().unwrap().last(), Some(&80.0));
}

#[test]
fn disabling_during_track_drag_cancels_drag_for_range_slider() {
    let mut app = start_dynamic(DynamicDisabledProps {
        value: SliderValue::Range(20.0, 60.0),
        refusing: false,
        disabled: false,
    });
    // Press the track at 75%: the end thumb jumps to 75 and begins dragging.
    touch_track_at(&mut app, TouchPhase::Start, 150.0, 10.0);
    app.wait_for("text:Value 20-75").unwrap();
    assert!(app.shows("Changes [20-75]"));
    assert!(app.shows("Ends []"));
    assert_eq!(marked(&mut app), ["end-dragging"]);

    // Disable while the track drag is active.
    app.press_key("f8").unwrap();
    app.wait_for("text:Disabled true").unwrap();
    assert!(
        marked(&mut app).is_empty(),
        "track drag state must clear immediately when disabled"
    );

    // Continued movement and release on the track must do nothing.
    touch_track_at(&mut app, TouchPhase::Move, 190.0, 26.0);
    touch_track_at(&mut app, TouchPhase::End, 190.0, 42.0);
    app.idle(Duration::from_millis(50)).unwrap();
    assert!(app.shows("Value 20-75"));
    assert!(app.shows("Changes [20-75]"));
    assert!(app.shows("Ends []"));

    // Starting a new track or thumb press while disabled must also be ignored.
    touch_track_at(&mut app, TouchPhase::Start, 20.0, 60.0);
    touch_track_at(&mut app, TouchPhase::Move, 60.0, 76.0);
    touch_track_at(&mut app, TouchPhase::End, 60.0, 92.0);
    app.touch(&[TouchPointer::new(
        2,
        vec![
            TouchAction::Down {
                target: "label:Low".into(),
                position: Some(point(px(5.0), px(5.0))),
            },
            TouchAction::Move {
                position: point(px(35.0), px(5.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    assert!(marked(&mut app).is_empty());
    assert!(app.shows("Value 20-75"));
    assert!(app.shows("Changes [20-75]"));
    assert!(app.shows("Ends []"));
}

#[test]
fn disabling_drops_focus_unbinds_keys_and_rejects_focus_while_disabled() {
    let mut app = start_dynamic(DynamicDisabledProps {
        value: SliderValue::Range(20.0, 60.0),
        refusing: false,
        disabled: false,
    });
    let start_thumb = app.screen().id("label:Low").unwrap();
    let end_thumb = app.screen().id("label:High").unwrap();

    // Focus the start thumb via Tab: keys step it and are consumed.
    app.press_key("tab").unwrap();
    assert_eq!(marked(&mut app), ["start-focus"]);
    app.press_key("right").unwrap();
    app.wait_for("text:Value 25-60").unwrap();
    assert!(app.shows("OuterKeys []"));

    // Disable while start thumb is focused: blur is sent, focus clears, and
    // slider keys unbind so outer handlers receive them.
    app.clear_commands();
    app.press_key("f8").unwrap();
    app.wait_for("text:Disabled true").unwrap();
    assert!(
        app.screen()
            .commands()
            .iter()
            .any(|(id, cmd)| *id == start_thumb && *cmd == Command::Blur),
        "disabling must blur the focused start thumb"
    );
    assert!(marked(&mut app).is_empty());

    for key in ["right", "left", "pageup", "home", "end"] {
        app.press_key(key).unwrap();
    }
    app.wait_for("text:OuterKeys [right, left, pageup, home, end]")
        .unwrap();
    assert!(app.shows("Value 25-60"));
    assert!(app.shows("Changes [25-60]"));
    assert!(app.shows("Ends [25-60]"));

    // While disabled, ref focus and stray native focus events are rejected.
    app.clear_commands();
    app.press_key("f5").unwrap();
    app.press_key("f6").unwrap();
    app.press_key("f7").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    assert!(
        !app.screen()
            .commands()
            .iter()
            .any(|(_, cmd)| *cmd == Command::Focus)
    );

    app.clear_commands();
    app.engine()
        .control()
        .dispatch_event(start_thumb, EventKind::Focus, EventPayload::None);
    app.engine()
        .control()
        .dispatch_event(end_thumb, EventKind::Focus, EventPayload::None);
    app.idle(Duration::from_millis(50)).unwrap();
    assert!(
        app.screen()
            .commands()
            .iter()
            .any(|(id, cmd)| *id == start_thumb && *cmd == Command::Blur),
        "stray Focus on disabled start thumb must blur"
    );
    assert!(
        app.screen()
            .commands()
            .iter()
            .any(|(id, cmd)| *id == end_thumb && *cmd == Command::Blur),
        "stray Focus on disabled end thumb must blur"
    );
    app.press_key("right").unwrap();
    app.wait_for("text:OuterKeys [right, left, pageup, home, end, right]")
        .unwrap();
    assert!(app.shows("Value 25-60"));

    // Re-enable: remains unfocused until focused again; then focusing the end
    // thumb and disabling drops focus on the end thumb too.
    app.press_key("f8").unwrap();
    app.wait_for("text:Disabled false").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:OuterKeys [right, left, pageup, home, end, right, right]")
        .unwrap();
    assert!(app.shows("Value 25-60"));

    app.press_key("f7").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:Value 25-65").unwrap();

    app.clear_commands();
    app.press_key("f8").unwrap();
    app.wait_for("text:Disabled true").unwrap();
    assert!(
        app.screen()
            .commands()
            .iter()
            .any(|(id, cmd)| *id == end_thumb && *cmd == Command::Blur),
        "disabling must blur the focused end thumb"
    );
    assert!(marked(&mut app).is_empty());
    app.press_key("left").unwrap();
    app.wait_for("text:OuterKeys [right, left, pageup, home, end, right, right, left]")
        .unwrap();
    assert!(app.shows("Value 25-65"));
}

/// A slider styled by its track alone, as most apps do (the rail's
/// height and color on `trackClass`, no `indicatorClass`): the indicator
/// takes the track's box, so a thumb taller than the rail is still
/// centered on it, not hung from its top edge (Nex, POBT).
#[test]
fn a_thumb_is_centered_on_a_track_styled_without_an_indicator() {
    #[derive(Clone, PartialEq, Props)]
    struct RailProps {
        indicator: bool,
    }
    #[component]
    fn Rail(props: RailProps) -> impl IntoElement {
        let s = slider()
            .accessibility_label("Volume")
            .default_value(SliderValue::Single(50.0))
            .test_id("rail")
            .thumb_style(|style| style.w(px(10.0)).h(px(18.0)));
        let s = if props.indicator {
            s.track_style(|style| style.w(px(200.0)).h(px(20.0)).justify_center())
                .indicator_style(|style| style.h(px(4.0)))
        } else {
            s.track_style(|style| style.w(px(200.0)).h(px(4.0)))
        };
        view().p(px(20.0)).child(s)
    }
    for indicator in [false, true] {
        let mut config = EngineConfig::new(nsh_testing::windowed_root_with::<Rail>(move || {
            RailProps { indicator }
        }));
        config.environment.os = Os::MacOs;
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();
        let bounds = |selector| app.screen().layout(selector).unwrap().unwrap().bounds;
        let thumb = bounds("label:Volume");
        let root = bounds("id:rail");
        // The thumb's frame is placed at its anchor, the indicator's middle,
        // and moved up by half its height with a transform layout ignores.
        let thumb_mid = thumb.top().0;
        let root_mid = root.top().0 + root.size.height.0 / 2.0;
        assert!(
            (thumb_mid - root_mid).abs() < 0.5,
            "indicator {indicator}: thumb middle {thumb_mid}, track middle {root_mid}"
        );
    }
}

#[test]
fn off_grid_value_in_a_short_last_step_decrements_to_the_last_grid_value() {
    #[derive(Clone, PartialEq, Props)]
    struct ShortLastStepProps {
        initial: f64,
    }
    #[component]
    fn ShortLastStep(props: ShortLastStepProps) -> impl IntoElement {
        let value = signal(SliderValue::Single(props.initial));
        let changes = signal(Vec::<String>::new());
        let ends = signal(Vec::<String>::new());
        view()
            .child(
                view().p(px(20.0)).child(
                    slider()
                        .min(0.0)
                        .max(10.0)
                        .step(3.0)
                        .accessibility_label("Volume")
                        .track_style(|s| s.w(px(200.0)).h(px(20.0)).justify_center())
                        .indicator_style(|s| s.h(px(4.0)))
                        .thumb_style(|s| s.size(px(10.0)))
                        .value(move || value.get())
                        .on_change(move |v: &SliderValue| {
                            changes.update(|c| c.push(show(*v)));
                            value.set(*v);
                        })
                        .on_change_end(move |v: &SliderValue| ends.update(|e| e.push(show(*v)))),
                ),
            )
            .child(text(move || format!("Value {}", show(value.get()))))
            .child(text(move || {
                format!("Changes {}", changes.get().join(", "))
            }))
            .child(text(move || format!("Ends {}", ends.get().join(", "))))
    }
    let start_short = |initial: f64| {
        let mut config = EngineConfig {
            viewport: Size::new(px(400.0), px(844.0)),
            ..EngineConfig::new(nsh_testing::windowed_root_with::<ShortLastStep>(
                move || ShortLastStepProps { initial },
            ))
        };
        config.environment.os = Os::Linux;
        let mut app = Headless::start(config).expect("the engine starts");
        app.wait_for("text:Ends").unwrap();
        app
    };

    // Keyboard down from 9.8 lands on 9, not 6, then steps to 6.
    let mut app = start_short(9.8);
    app.press_key("tab").unwrap();
    app.press_key("down").unwrap();
    app.wait_for("text:Value 9").unwrap();
    assert!(app.shows("Changes 9"));
    assert!(app.shows("Ends 9"));
    app.press_key("down").unwrap();
    app.wait_for("text:Value 6").unwrap();
    assert!(app.shows("Changes 9, 6"));
    assert!(app.shows("Ends 9, 6"));

    // Screen reader decrement from 9.8 also lands on 9, then 6.
    let mut app = start_short(9.8);
    accessibility_action(&mut app, "label:Volume", "decrement");
    app.wait_for("text:Value 9").unwrap();
    assert!(app.shows("Changes 9"));
    assert!(app.shows("Ends 9"));
    accessibility_action(&mut app, "label:Volume", "decrement");
    app.wait_for("text:Value 6").unwrap();
    assert!(app.shows("Changes 9, 6"));
    assert!(app.shows("Ends 9, 6"));

    // Stepping up from 7.0 lands on 9, not 10, then reaches 10.
    let mut app = start_short(7.0);
    app.press_key("tab").unwrap();
    app.press_key("up").unwrap();
    app.wait_for("text:Value 9").unwrap();
    assert!(app.shows("Changes 9"));
    assert!(app.shows("Ends 9"));
    app.press_key("up").unwrap();
    app.wait_for("text:Value 10").unwrap();
    assert!(app.shows("Changes 9, 10"));
    assert!(app.shows("Ends 9, 10"));

    // Screen reader increment from 7.0 also lands on 9, then 10.
    let mut app = start_short(7.0);
    accessibility_action(&mut app, "label:Volume", "increment");
    app.wait_for("text:Value 9").unwrap();
    assert!(app.shows("Changes 9"));
    assert!(app.shows("Ends 9"));
    accessibility_action(&mut app, "label:Volume", "increment");
    app.wait_for("text:Value 10").unwrap();
    assert!(app.shows("Changes 9, 10"));
    assert!(app.shows("Ends 9, 10"));
}

#[test]
fn switching_from_range_to_single_drops_start_thumb_focus_and_drag() {
    let mut app = start_dynamic(DynamicDisabledProps {
        value: SliderValue::Range(20.0, 60.0),
        refusing: false,
        disabled: false,
    });

    // 1. Focus the start thumb, then switch the controlled value to Single.
    app.press_key("tab").unwrap();
    assert_eq!(marked(&mut app), ["start-focus"]);
    app.press_key("right").unwrap();
    app.wait_for("text:Value 25-60").unwrap();
    assert!(app.shows("OuterKeys []"));

    app.press_key("f9").unwrap();
    app.wait_for("text:Value 60").unwrap();
    assert!(marked(&mut app).is_empty());

    // Slider keys must be unbound so outer handlers receive them and the
    // single slider value is not mutated by the unmounted start thumb.
    for key in ["right", "left", "home", "end"] {
        app.press_key(key).unwrap();
    }
    app.wait_for("text:OuterKeys [right, left, home, end]")
        .unwrap();
    assert!(app.shows("Value 60"));
    assert!(app.shows("Changes [25-60]"));
    assert!(app.shows("Ends [25-60]"));

    // Switching back to Range must not resurrect stale start-thumb focus.
    app.press_key("f9").unwrap();
    app.wait_for("text:Value 20-60").unwrap();
    assert!(marked(&mut app).is_empty());
    app.press_key("right").unwrap();
    app.wait_for("text:OuterKeys [right, left, home, end, right]")
        .unwrap();
    assert!(app.shows("Value 20-60"));

    // 2. Pressing the start thumb (setting `drag`/`dragging` before any move)
    //    and switching to Single must cancel that drag so no stale dragging
    //    state survives when switching back to Range.
    app.touch(&[TouchPointer::new(
        1,
        vec![TouchAction::Down {
            target: "label:Low".into(),
            position: Some(point(px(5.0), px(5.0))),
        }],
    )])
    .unwrap();
    app.idle(Duration::from_millis(20)).unwrap();
    assert!(marked(&mut app).contains(&"start-dragging".to_owned()));

    app.press_key("f9").unwrap();
    app.wait_for("text:Value 60").unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("text:Value 20-60").unwrap();
    assert!(
        !marked(&mut app).iter().any(|m| m.ends_with("-dragging")),
        "unmounting the start thumb must clear its drag state"
    );
}
