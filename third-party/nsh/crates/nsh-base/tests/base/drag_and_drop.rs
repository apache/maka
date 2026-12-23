//! Drag and drop inside the app with the core's view props, from Rust
//! components (`drag_value`, `drag_preview`, `can_drop`, `on_drop`, ...):
//! a drag past the slop carries its value to the destination under the
//! pointer that takes it (`on_drop`, with where in it), a destination whose
//! `can_drop` refuses the value hears nothing and the drag ends undropped,
//! Escape cancels a drag in flight, and a click is still a press. The
//! destination hears its enter, moves and
//! leave; the preview shows while it drags. A held drag scrolls the scroll
//! view near whose edge it is.

use nsh_core::{Size, geometry::point, platform::Os, prelude::*};
use nsh_engine::EngineConfig;
use nsh_testing::{DragOptions, Headless};

/// A bot that can be dragged, a group that takes it and one that refuses
/// it; a line of text says what happened.
#[component]
fn Board() -> impl IntoElement {
    let log = signal(Vec::<String>::new());
    let say = move |line: String| log.update(|l| l.push(line));
    let group = move |name: &'static str, takes: bool| {
        view()
            .test_id(name)
            .h(px(100.0))
            .can_drop(move |v: &DragValue| takes && v.downcast_ref::<&str>() == Some(&"bot"))
            .on_drag_enter(move |_: &DragEvent| say(format!("enter {name}")))
            .on_drag_leave(move |_: &DragEvent| say(format!("leave {name}")))
            .on_drag_over(move |e: &DragEvent| {
                let half = if e.position.y < e.size.height * 0.5 {
                    "top"
                } else {
                    "bottom"
                };
                say(format!("over {name} {half}"));
            })
            .on_drop(move |e: &DragEvent| {
                let what = e.value.downcast_ref::<&str>().copied().unwrap_or("?");
                say(format!("dropped {what} on {name}"));
            })
            .child(text(name))
    };
    view()
        .child(
            view()
                .test_id("bot")
                .h(px(40.0))
                .drag_value(DragValue::new("bot"))
                .drag_preview(view().test_id("preview").child(text("Moving bot")))
                .child(
                    view()
                        .on_press(move || say("pressed".into()))
                        .child(text("Bot")),
                ),
        )
        .child(group("accepting", true))
        .child(group("refusing", false))
        .child(text(move || format!("Log: {}", log.get().join(", "))))
}

fn start() -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(600.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Board>())
    };
    config.environment.os = Os::MacOs;
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    app
}

/// How far from `from`'s middle to `to`'s, moved down by `dy` from it.
fn offset(app: &Headless, from: &str, to: &str, dy: f32) -> Point<Points> {
    let center = |s: &str| {
        let b = app.screen().layout(s).unwrap().unwrap().bounds;
        point(
            b.origin.x + b.size.width * 0.5,
            b.origin.y + b.size.height * 0.5,
        )
    };
    let (a, b) = (center(from), center(to));
    point(b.x - a.x, b.y - a.y + px(dy))
}

fn log(app: &Headless) -> String {
    app.screen()
        .texts()
        .into_iter()
        .find(|t| t.starts_with("Log: "))
        .unwrap()
        .to_owned()
}

#[test]
fn a_drag_onto_a_target_that_takes_it_drops_there() {
    let mut app = start();
    let by = offset(&app, "id:bot", "id:accepting", -20.0);
    app.drag("id:bot", by, DragOptions::default()).unwrap();
    app.wait_for("text:/dropped bot on accepting/").unwrap();
    let log = log(&app);
    assert!(
        log.starts_with("Log: enter accepting, over accepting top"),
        "{log}"
    );
    assert!(log.ends_with("dropped bot on accepting"), "{log}");
    assert!(app.screen().layout("id:preview").unwrap().is_none());
    assert!(!log.contains("pressed"), "{log}");
}

#[test]
fn a_target_that_refuses_the_value_hears_nothing() {
    let mut app = start();
    let by = offset(&app, "id:bot", "id:refusing", 0.0);
    app.drag("id:bot", by, DragOptions::default()).unwrap();
    app.wait_for("text:/leave accepting/").unwrap();
    // It crossed the accepting group on the way down, and the refusing one
    // heard nothing.
    let log = log(&app);
    assert!(log.starts_with("Log: enter accepting"), "{log}");
    assert!(log.ends_with("leave accepting"), "{log}");
    assert!(app.screen().layout("id:preview").unwrap().is_none());
    assert!(!log.contains("refusing"), "{log}");
    assert!(!log.contains("dropped bot"), "{log}");
}

#[test]
fn escape_cancels_a_drag_in_flight() {
    let mut app = start();
    let by = offset(&app, "id:bot", "id:accepting", 0.0);
    app.drag_and_hold("id:bot", by, DragOptions::default())
        .unwrap();
    app.wait_for("text:/enter accepting/").unwrap();
    // The preview shows while it drags.
    assert!(app.screen().layout("id:preview").unwrap().is_some());
    app.press_key("escape").unwrap();
    app.wait_for("text:/leave accepting/").unwrap();
    assert!(app.screen().layout("id:preview").unwrap().is_none());
    app.drop_held().unwrap();
    let log = log(&app);
    assert!(log.ends_with("leave accepting"), "{log}");
    assert!(!log.contains("dropped bot"), "{log}");
}

#[test]
fn a_click_is_a_press_and_no_drag() {
    let mut app = start();
    app.press("text:Bot").unwrap();
    app.wait_for("text:/pressed/").unwrap();
    assert_eq!(log(&app), "Log: pressed");
}

/// A bot above a scroll view 200 high holding rows past its end, the last
/// a group that takes the bot.
#[component]
fn LongList() -> impl IntoElement {
    let log = signal(String::from("none"));
    view()
        .child(
            view()
                .test_id("bot")
                .h(px(40.0))
                .drag_value(DragValue::new("bot"))
                .drag_preview(text("Moving bot"))
                .child(text("Bot")),
        )
        .child(
            scroll()
                .test_id("list")
                .h(px(200.0))
                .child(view().h(px(560.0)).child(text("Rows")))
                .child(
                    view()
                        .test_id("last")
                        .h(px(40.0))
                        .on_drop(move |_: &DragEvent| log.set("dropped on last".into()))
                        .child(text("Last")),
                ),
        )
        .child(text(move || format!("Log: {}", log.get())))
}

#[test]
fn a_drag_held_near_a_scroll_view_s_edge_scrolls_it_to_what_is_past_it() {
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(600.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<LongList>())
    };
    config.environment.os = Os::MacOs;
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    let top = |app: &Headless| {
        app.screen()
            .layout("id:last")
            .unwrap()
            .unwrap()
            .bounds
            .origin
            .y
    };
    let before = top(&app);
    // The list's viewport is 40 to 240: hold the bot 8 points above its
    // bottom edge, in the edge's zone.
    let bot = app.screen().layout("id:bot").unwrap().unwrap().bounds;
    let from = bot.origin.y + bot.size.height * 0.5;
    app.drag_and_hold(
        "id:bot",
        point(px(0.0), px(232.0) - from),
        DragOptions::default(),
    )
    .unwrap();
    // The list scrolls on its own until the last row is under the pointer
    // (its end: 600 of content in 200 of viewport).
    app.wait_until(
        "the list at its end",
        std::time::Duration::from_secs(5),
        |screen| {
            let last = screen.layout("id:last").unwrap().unwrap().bounds;
            last.origin.y + last.size.height <= px(240.5)
        },
    )
    .unwrap();
    assert!(top(&app) < before);
    app.drop_held().unwrap();
    app.wait_for("text:Log: dropped on last").unwrap();
}
