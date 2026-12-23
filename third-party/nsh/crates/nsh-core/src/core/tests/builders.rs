use super::*;
use crate::{
    element::{Listener, Root},
    prelude::*,
};

/// The mount items of `C`'s first frame and of the frames after a press
/// on each text of `taps`, in order.
fn run<C: Component>(
    props: impl Fn() -> C::Props + Send + Sync + 'static,
    taps: &[&str],
) -> Vec<String> {
    let mut c = core();
    c.mount_root(&Root::new::<C>(props));
    let mut nodes = std::collections::HashMap::new();
    let mut out = Vec::new();
    let mut batch = c.commit().unwrap();
    for tap in taps.iter().map(Some).chain([None]) {
        for item in &batch.items {
            if let MountItem::Text { id, text, .. } = item {
                nodes.insert(text.text.clone(), *id);
            }
        }
        out.push(format!("{:?}", batch.items));
        let Some(tap) = tap else { break };
        let node = *nodes
            .get(*tap)
            .unwrap_or_else(|| panic!("no text {tap:?} in {nodes:?}"));
        assert!(c.component_event(node, EventKind::Press, &EventPayload::None));
        batch = c.commit().unwrap_or_default();
    }
    out
}

/// A pressable text, through a helper that passes a listener on.
fn tap<M>(label: &'static str, on_press: impl IntoListener<crate::PressEvent, M>) -> Text {
    text(label).on_press(on_press)
}

#[component]
fn ListenersOfEvents() -> impl IntoElement {
    let n = signal(0);
    view()
        .child(text("one").on_press(move |_: &()| n.update(|n| *n += 1)))
        .child(tap("ten", move |_: &()| n.update(|n| *n += 10)))
        .child(tap(
            "hundred",
            Listener::from(move |_: &()| n.update(|n| *n += 100)),
        ))
        .child(input().on_focus(move |_: &()| n.set(0)))
        .child(text(move || format!("n {}", n.get())))
}

#[component]
fn ListenersWithout() -> impl IntoElement {
    let n = signal(0);
    view()
        .child(text("one").on_press(move || n.update(|n| *n += 1)))
        .child(tap("ten", move || n.update(|n| *n += 10)))
        .child(tap(
            "hundred",
            Listener::from(move |_: &()| n.update(|n| *n += 100)),
        ))
        .child(input().on_focus(move || n.set(0)))
        .child(text(move || format!("n {}", n.get())))
}

#[test]
fn listeners_of_events_without_data_take_closures_without_arguments() {
    let taps = ["one", "ten", "hundred", "one"];
    let of_events = run::<ListenersOfEvents>(|| (), &taps);
    assert_eq!(run::<ListenersWithout>(|| (), &taps), of_events);
    assert!(of_events[4].contains("\"n 112\""), "{}", of_events[4]);
}

#[component]
fn ChildrenOneByOne() -> impl IntoElement {
    view()
        .child(text("a"))
        .child(text("c"))
        .child(text("d"))
        .child(text("e"))
        .child(text("f"))
        .child(text("row 0"))
        .child(text("row 1"))
        .child(text("x").child("y").child("z"))
        .child(dynamic(|| vec![text("left"), text("right")]))
}

#[component]
fn ChildrenTogether() -> impl IntoElement {
    view()
        .child(Some(text("a")))
        .child(None::<Text>)
        .child(vec![text("c"), text("d")])
        .child(["e", "f"].map(text))
        .child((0..2).map(|i| text(format!("row {i}"))))
        .child(text("x").child(["y", "z"]))
        .child(dynamic(|| [text("left"), text("right")]))
}

#[test]
fn options_vecs_arrays_and_iterators_are_children() {
    let one_by_one = run::<ChildrenOneByOne>(|| (), &[]);
    assert_eq!(run::<ChildrenTogether>(|| (), &[]), one_by_one);
    assert!(one_by_one[0].contains("\"row 1\""));
    assert!(one_by_one[0].contains("\"right\""));
}

/// The setters of host elements' own options, each given a closure
/// of `flipped`.
#[component]
fn BoundOptions() -> impl IntoElement {
    let flipped = signal(false);
    let pick = move |a: &'static str, b: &'static str| move || if flipped.get() { b } else { a };
    view()
        .child(text("flip").on_press(move || flipped.set(true)))
        .child(
            text("lines")
                .number_of_lines(move || if flipped.get() { 2_u32 } else { 1 })
                .style_when(flipped, |s| s.select_text())
                .max_font_size_multiplier(move || if flipped.get() { 3.0_f32 } else { 1.5 }),
        )
        .child(
            image("a.png")
                .object_fit(move || {
                    if flipped.get() {
                        crate::ResizeMode::Contain
                    } else {
                        crate::ResizeMode::Cover
                    }
                })
                .placeholder(pick("before.png", "after.png"))
                .fade_duration(move || if flipped.get() { 300.0_f32 } else { 100.0 }),
        )
        .child(web_view(pick(
            "https://before.test/",
            "https://after.test/",
        )))
        .child(video(pick(
            "https://before.test/v.mp4",
            "https://after.test/v.mp4",
        )))
        .child(native("map").prop("zoom", move || {
            serde_json::json!(if flipped.get() { 9 } else { 4 })
        }))
}

#[test]
fn host_options_take_signals_and_closures() {
    let frames = run::<BoundOptions>(|| (), &["flip"]);
    for before in [
        "before.png",
        "https://before.test/",
        "https://before.test/v.mp4",
        "Number(4)",
        "Cover",
        "fade_ms: Some(100.0)",
        "max_lines: 1",
    ] {
        assert!(frames[0].contains(before), "{before} in {}", frames[0]);
    }
    for after in [
        "after.png",
        "https://after.test/",
        "https://after.test/v.mp4",
        "Number(9)",
        "resize_mode: Contain",
        "fade_ms: Some(300.0)",
        "max_lines: 2",
        "selectable: Some(true)",
    ] {
        assert!(frames[1].contains(after), "{after} in {}", frames[1]);
    }
    for gone in ["before.png", "before.test"] {
        assert!(!frames[1].contains(gone), "{gone} in {}", frames[1]);
    }
}

#[test]
fn a_status_bar_style_is_a_setting() {
    let setting = crate::StatusBarStyle::Light.into_reactive();
    assert_eq!(
        setting.get(),
        StatusBarSetting::default().foreground(crate::StatusBarStyle::Light)
    );
}
