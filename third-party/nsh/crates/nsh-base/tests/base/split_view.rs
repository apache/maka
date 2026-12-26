//! `SplitView` outside iOS: its columns are a dock area's, the sidebar
//! beside the content and the detail at fixed widths; which show is the
//! app's `columnVisibility`; at compact width one column shows, the first
//! the visibility shows, and every column's stack keeps its pages and its
//! state across both presentations.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use nsh_base::{
    ColumnVisibility, SplitColumnWidth, h_resizable, nav_page, nav_stack, resizable_panel,
    split_view,
};
use nsh_core::{
    MountItem, PointerEvents, Size,
    element::Root,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::{DragOptions, Headless};

#[derive(Clone, PartialEq, Props)]
struct MailProps {
    /// With a content column (three columns).
    triple: bool,
}

/// A page titled `title` showing it.
fn page(title: &'static str) -> impl IntoElement {
    nav_page()
        .title(title)
        .test_id(format!("column-{title}").as_str())
        .child(view().flex_1().child(text(title)))
}

/// A button setting the visibility, `id:<name>`.
fn show(name: &str, visibility: Signal<ColumnVisibility>, next: ColumnVisibility) -> View {
    view()
        .test_id(name)
        .w(px(20.0))
        .h(px(20.0))
        .on_press(move || visibility.set(next))
}

/// A split view of mailboxes, (an inbox) and a message, whose detail stack
/// can push a reply page and counts presses: what the visibility shows,
/// and that a column keeps its state.
#[component]
fn Mail(props: MailProps) -> impl IntoElement {
    let visibility = signal(ColumnVisibility::All);
    let replies = signal(Vec::<u32>::new());
    let presses = signal(0_u32);
    let detail = nav_stack()
        .child(
            nav_page().title("Message").child(
                view()
                    .flex_1()
                    .child(text("Message"))
                    .child(text(move || format!("Presses {}", presses.get())))
                    .child(
                        view()
                            .test_id("press")
                            .w(px(20.0))
                            .h(px(20.0))
                            .on_press(move || presses.update(|n| *n += 1)),
                    )
                    .child(
                        view()
                            .test_id("reply")
                            .w(px(20.0))
                            .h(px(20.0))
                            .on_press(move || replies.update(|r| r.push(1))),
                    ),
            ),
        )
        .child(each(
            move || replies.get(),
            |&reply: &u32| reply,
            move |_, _| {
                nav_page()
                    .title("Reply")
                    .on_dismiss(move |_: &()| replies.set(Vec::new()))
                    .child(view().flex_1().child(text("Reply")))
            },
        ));
    let mut split = split_view()
        .flex_1()
        .column_visibility(move || Some(visibility.get()))
        .on_column_visibility_change(move |next: &ColumnVisibility| visibility.set(*next))
        .sidebar(nav_stack().child(page("Mailboxes")))
        .detail(detail);
    if props.triple {
        split = split.content(nav_stack().child(page("Inbox")));
    }
    view()
        .size_full()
        .child(
            view()
                .flex_row()
                .child(show("all", visibility, ColumnVisibility::All))
                .child(show("double", visibility, ColumnVisibility::DoubleColumn))
                .child(show("detail", visibility, ColumnVisibility::DetailOnly))
                .child(show("automatic", visibility, ColumnVisibility::Automatic)),
        )
        .child(split)
}

/// Three columns whose detail page holds panels of the app's own, which
/// the user resizes.
#[component]
fn Panes() -> impl IntoElement {
    view().size_full().child(
        split_view()
            .flex_1()
            .sidebar(nav_stack().child(page("Mailboxes")))
            .content(nav_stack().child(page("Inbox")))
            .detail(
                nav_stack().child(
                    nav_page().title("Message").child(
                        h_resizable()
                            .child(resizable_panel().child(text("Source")))
                            .child(resizable_panel().child(text("Preview"))),
                    ),
                ),
            ),
    )
}

/// The mail on a desktop's headless surface, `width` wide.
fn start(triple: bool, width: f32) -> Headless {
    on_desktop(
        nsh_testing::windowed_root_with::<Mail>(move || MailProps { triple }),
        width,
    )
}

/// `root` on a desktop's headless surface, `width` wide.
fn on_desktop(root: Root, width: f32) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(width), px(800.0)),
        ..EngineConfig::new(root)
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.first_render().unwrap();
    app
}

/// The columns' titles that show, of the three.
fn shown(app: &Headless) -> Vec<&'static str> {
    ["Mailboxes", "Inbox", "Message"]
        .into_iter()
        .filter(|title| app.shows(title))
        .collect()
}

#[test]
fn every_column_shows_beside_the_others_where_there_is_room() {
    let mut app = start(true, 1200.0);
    app.wait_for("Message").unwrap();
    assert_eq!(shown(&app), ["Mailboxes", "Inbox", "Message"]);
    app.press("id:double").unwrap();
    app.wait_for_gone("Mailboxes", Duration::from_secs(2))
        .unwrap();
    assert_eq!(shown(&app), ["Inbox", "Message"]);
    app.press("id:detail").unwrap();
    app.wait_for_gone("Inbox", Duration::from_secs(2)).unwrap();
    assert_eq!(shown(&app), ["Message"]);
    // `automatic` shows them all where there is room.
    app.press("id:automatic").unwrap();
    app.wait_for("Mailboxes").unwrap();
    assert_eq!(shown(&app), ["Mailboxes", "Inbox", "Message"]);
}

#[test]
fn the_columns_resize() {
    // The sidebar's edge and the boundary between the content and the
    // detail are handles: a pointer drags them, a screen reader adjusts
    // them, as a desktop's split view does.
    for (triple, handles) in [(true, 2), (false, 1)] {
        let mut app = start(triple, 1200.0);
        app.wait_for("Message").unwrap();
        app.idle(Duration::from_millis(100)).unwrap();
        assert_eq!(
            app.screen().count("role:adjustable").unwrap(),
            handles,
            "triple: {triple}"
        );
        app.drag(
            "role:adjustable >> nth=0",
            point(px(60.0), px(0.0)),
            DragOptions::default(),
        )
        .unwrap();
        app.idle(Duration::from_millis(100)).unwrap();
        assert_eq!(shown(&app).len(), handles + 1, "triple: {triple}");
    }
    // At compact width one column shows: nothing to drag.
    let mut app = start(true, 400.0);
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(app.screen().count("role:adjustable").unwrap(), 0);
    // Panels of the app's in a column keep their handle.
    let mut app = on_desktop(nsh_testing::windowed_root::<Panes>(), 1200.0);
    app.wait_for("role:adjustable").unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(app.screen().count("role:adjustable").unwrap(), 3);
}

/// The width column `title` shows at.
fn width(app: &Headless, title: &str) -> f32 {
    app.screen()
        .layout(&format!("id:column-{title}"))
        .unwrap()
        .unwrap_or_else(|| panic!("{title} is laid out"))
        .bounds
        .size
        .width
        .0
}

#[test]
fn a_resized_column_keeps_its_width() {
    let mut app = start(true, 1200.0);
    app.wait_for("Message").unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    let (sidebar, inbox) = (width(&app, "Mailboxes"), width(&app, "Inbox"));
    // The sidebar's edge, then the content's: each keeps the width it is
    // released at (they did spring back, #3943).
    app.drag(
        "role:adjustable >> nth=0",
        point(px(80.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(width(&app, "Mailboxes"), sidebar + 80.0);
    app.drag(
        "role:adjustable >> nth=1",
        point(px(60.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(width(&app, "Mailboxes"), sidebar + 80.0);
    assert_eq!(width(&app, "Inbox"), inbox + 60.0);
    // Hiding and showing the sidebar keeps both.
    app.press("id:detail").unwrap();
    app.wait_for_gone("Mailboxes", Duration::from_secs(2))
        .unwrap();
    app.press("id:all").unwrap();
    app.wait_for("Mailboxes").unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(width(&app, "Mailboxes"), sidebar + 80.0);
    assert_eq!(width(&app, "Inbox"), inbox + 60.0);
    // So does going compact and back.
    app.set_viewport(Size::new(px(400.0), px(800.0))).unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(shown(&app), ["Mailboxes"]);
    app.set_viewport(Size::new(px(1200.0), px(800.0))).unwrap();
    app.wait_for("Message").unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(width(&app, "Mailboxes"), sidebar + 80.0);
    assert_eq!(width(&app, "Inbox"), inbox + 60.0);
}

#[test]
fn two_columns_keep_the_sidebar_for_double_column() {
    let mut app = start(false, 1200.0);
    app.wait_for("Message").unwrap();
    assert_eq!(shown(&app), ["Mailboxes", "Message"]);
    app.press("id:double").unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(shown(&app), ["Mailboxes", "Message"]);
    app.press("id:detail").unwrap();
    app.wait_for_gone("Mailboxes", Duration::from_secs(2))
        .unwrap();
    assert_eq!(shown(&app), ["Message"]);
}

#[test]
fn one_column_shows_at_compact_width_the_first_the_visibility_shows() {
    let mut app = start(true, 390.0);
    app.wait_for("Mailboxes").unwrap();
    assert_eq!(shown(&app), ["Mailboxes"]);
    app.press("id:double").unwrap();
    app.wait_for("Inbox").unwrap();
    assert_eq!(shown(&app), ["Inbox"]);
    app.press("id:detail").unwrap();
    app.wait_for("Message").unwrap();
    assert_eq!(shown(&app), ["Message"]);
    app.press("id:automatic").unwrap();
    app.wait_for("Mailboxes").unwrap();
    assert_eq!(shown(&app), ["Mailboxes"]);
}

#[test]
fn a_column_keeps_its_pages_and_state_across_the_presentations() {
    let mut app = start(true, 1200.0);
    app.wait_for("Presses 0").unwrap();
    app.press("id:press").unwrap();
    app.wait_for("Presses 1").unwrap();
    app.press("id:reply").unwrap();
    app.wait_for("Reply").unwrap();
    // Narrow: the detail shows alone, its reply still on top.
    app.set_viewport(Size::new(px(390.0), px(800.0))).unwrap();
    app.press("id:detail").unwrap();
    app.wait_for("Reply").unwrap();
    assert!(!app.shows("Mailboxes"));
    // Wide again, and back to the message: its count stayed.
    app.set_viewport(Size::new(px(1200.0), px(800.0))).unwrap();
    app.press("id:all").unwrap();
    app.wait_for("Mailboxes").unwrap();
    assert!(app.shows("Reply"), "the reply page is still pushed");
    app.back().unwrap();
    app.wait_for("Presses 1").unwrap();
}

#[derive(Clone, PartialEq, Props)]
struct SizedSplitProps {
    sidebar_width: SplitColumnWidth,
    content_width: SplitColumnWidth,
}

#[component]
fn SizedSplit(props: SizedSplitProps) -> impl IntoElement {
    view().size_full().child(
        split_view()
            .flex_1()
            .sidebar_width(props.sidebar_width)
            .content_width(props.content_width)
            .sidebar(nav_stack().child(page("Mailboxes")))
            .content(nav_stack().child(page("Inbox")))
            .detail(nav_stack().child(page("Message"))),
    )
}

#[test]
fn default_column_widths_match_constants_when_unset() {
    let mut app = start(true, 1200.0);
    app.wait_for("Message").unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(width(&app, "Mailboxes"), 200.0);
    assert_eq!(width(&app, "Inbox"), 320.0);
}

#[test]
fn custom_column_widths_set_initial_sizes_and_clamp_drags() {
    let mut app = on_desktop(
        nsh_testing::windowed_root_with::<SizedSplit>(|| SizedSplitProps {
            sidebar_width: SplitColumnWidth::new()
                .min(px(140.0))
                .ideal(px(240.0))
                .max(px(300.0)),
            content_width: SplitColumnWidth::new()
                .min(px(200.0))
                .ideal(px(280.0))
                .max(px(360.0)),
        }),
        1200.0,
    );
    app.wait_for("Message").unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(width(&app, "Mailboxes"), 240.0);
    assert_eq!(width(&app, "Inbox"), 280.0);

    // Drag sidebar far right -> clamped to max (300).
    app.drag(
        "role:adjustable >> nth=0",
        point(px(200.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(width(&app, "Mailboxes"), 300.0);

    // Drag sidebar far left -> clamped to min (140).
    app.drag(
        "role:adjustable >> nth=0",
        point(px(-300.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(width(&app, "Mailboxes"), 140.0);

    // Drag content far right -> clamped to max (360).
    app.drag(
        "role:adjustable >> nth=1",
        point(px(250.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(width(&app, "Inbox"), 360.0);

    // Drag content far left -> clamped to min (200).
    app.drag(
        "role:adjustable >> nth=1",
        point(px(-300.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(width(&app, "Inbox"), 200.0);

    // Compact presentation ignores configured widths and shows the single column full width.
    app.set_viewport(Size::new(px(400.0), px(800.0))).unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(width(&app, "Mailboxes"), 400.0);

    // Returning to regular width restores the clamped dragged widths.
    app.set_viewport(Size::new(px(1200.0), px(800.0))).unwrap();
    app.wait_for("Message").unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(width(&app, "Mailboxes"), 140.0);
    assert_eq!(width(&app, "Inbox"), 200.0);
}

#[test]
fn narrow_and_out_of_range_column_widths_clamp_predictably() {
    // Narrow sidebar below default PANEL_MIN_SIZE (100pt) + inverted content min > max.
    let mut app = on_desktop(
        nsh_testing::windowed_root_with::<SizedSplit>(|| SizedSplitProps {
            sidebar_width: SplitColumnWidth::new()
                .min(px(64.0))
                .ideal(px(80.0))
                .max(px(120.0)),
            content_width: SplitColumnWidth::new()
                .min(px(340.0))
                .ideal(px(280.0))
                .max(px(220.0)),
        }),
        1200.0,
    );
    app.wait_for("Message").unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(width(&app, "Mailboxes"), 80.0);
    // `min > max` shrinks `min` to `max` (220) and clamps `ideal` to 220.
    assert_eq!(width(&app, "Inbox"), 220.0);

    // Dragging the narrow sidebar below its min clamps at 64, not 100.
    app.drag(
        "role:adjustable >> nth=0",
        point(px(-50.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert_eq!(width(&app, "Mailboxes"), 64.0);
}

/// A split view whose sidebar has a button and, beside it, a strip that
/// lets touches through to what is under it.
#[component]
fn Strip() -> impl IntoElement {
    split_view()
        .column_visibility(ColumnVisibility::All)
        .sidebar(
            nav_stack().child(
                nav_page().title("Mailboxes").child(
                    view()
                        .flex_1()
                        .child(view().test_id("button").size(px(20.0)).on_press(|| {}))
                        .child(
                            view()
                                .test_id("strip")
                                .size(px(20.0))
                                .pointer_events(PointerEvents::BoxNone),
                        ),
                ),
            ),
        )
        .detail(nav_stack().child(page("Message")))
}

/// On iOS the split shows a column's views outside the wrapper that lays
/// them out (#7417): what the wrapper takes says nothing about them.
#[test]
fn a_column_on_ios_takes_touches_beside_a_view_that_lets_them_through() {
    let mut config = EngineConfig {
        viewport: Size::new(px(1200.0), px(800.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Strip>())
    };
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Pad;
    let mut app = Headless::start(config).expect("the engine starts");
    let mounted = Arc::new(Mutex::new(HashMap::new()));
    let into = mounted.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ViewProps { props, .. } = item
                && let Some(id) = &props.test_id
            {
                into.lock()
                    .unwrap()
                    .insert(id.to_string(), props.pointer_events);
            }
        }
    });
    app.first_render().unwrap();
    let mounted = mounted.lock().unwrap();
    assert_eq!(mounted["strip"], PointerEvents::BoxNone);
    assert_eq!(mounted["button"], PointerEvents::Auto);
}
