//! `ResizablePanelGroup`: dragging a handle resizes the panels on either
//! side within their ranges and reports the sizes once, when it ends; a
//! panel hidden gives its space back, and the group's panels keep their
//! proportions when it resizes.

use std::time::Duration;

use nsh_base::{
    HandleEdge, ResizeHandleState, h_resizable, resizable_panel, resizable_panel_group,
    resize_handle, v_resizable,
};
use nsh_core::{
    Bounds, Command, EventKind, EventPayload, Size,
    geometry::{Along, Axis, point},
    keymap::When,
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::{DragOptions, Headless, TouchAction, TouchPointer};

#[component]
fn KeyboardDivider() -> impl IntoElement {
    let focus = signal("");
    let reports = signal(0);
    let stop = move |name: &'static str| {
        view()
            .focusable(true)
            .on_focus(move || focus.set(name))
            .child(text(name))
    };
    view()
        .child(stop("Before"))
        .child(
            h_resizable()
                .w(px(240.0))
                .h(px(50.0))
                .on_resize(move |_: &Vec<Points>| reports.update(|count| *count += 1))
                .child(
                    resizable_panel()
                        .test_id("first")
                        .size(px(100.0))
                        .size_range(px(70.0)..px(115.0)),
                )
                .child(resizable_panel()),
        )
        .child(stop("After"))
        .child(text(move || format!("{}:{}", focus.get(), reports.get())))
}

#[test]
fn desktop_divider_keys_follow_the_platform_tab_order() {
    use nsh_core::platform::{Idiom, Os};
    for os in [Os::MacOs, Os::Windows, Os::Linux, Os::Web] {
        let mut config = EngineConfig::new(nsh_testing::windowed_root::<KeyboardDivider>());
        config.environment.os = os;
        config.environment.idiom = Idiom::Desktop;
        let mut app = Headless::start(config).unwrap();
        app.wait_for("text:Before").unwrap();
        let width = |app: &Headless| {
            app.screen()
                .layout("id:first")
                .unwrap()
                .unwrap()
                .bounds
                .size
                .width
        };
        app.press_key("tab").unwrap();
        app.wait_for("text:Before:0").unwrap();
        app.press_key("tab").unwrap();
        if os == Os::MacOs {
            app.wait_for("text:After:0").unwrap();
            app.press_key("right").unwrap();
            assert_eq!(width(&app), px(100.0));
            app.press_key("shift+tab").unwrap();
            app.wait_for("text:Before:0").unwrap();
        } else {
            for (expected, reports) in [(110.0, 1), (115.0, 2), (115.0, 2)] {
                app.press_key("right").unwrap();
                assert_eq!(width(&app), px(expected));
                app.wait_for(&format!("text:Before:{reports}")).unwrap();
            }
            app.press_key("tab").unwrap();
            app.wait_for("text:After:2").unwrap();
            app.press_key("left").unwrap();
            assert_eq!(width(&app), px(115.0));
            app.press_key("shift+tab").unwrap();
            app.press_key("left").unwrap();
            assert_eq!(width(&app), px(105.0));
        }
    }
}

#[test]
fn a_terminal_divider_keeps_its_place_in_the_tab_order() {
    use nsh_core::platform::{Idiom, Os};
    let mut config = EngineConfig::new(nsh_testing::windowed_root::<KeyboardDivider>());
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Terminal;
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:Before").unwrap();
    app.press_key("tab").unwrap();
    app.wait_for("text:Before:0").unwrap();
    app.press_key("tab").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:Before:1").unwrap();
    app.press_key("tab").unwrap();
    app.wait_for("text:After:1").unwrap();
}

/// The sizes, rounded, as the app shows them.
fn shown(sizes: &[Points]) -> String {
    sizes
        .iter()
        .map(|s| format!("{}", s.0.round()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A panel's content, filling it, telling `width` how wide it is laid out.
fn content(width: Signal<f32>, axis: Axis) -> View {
    view()
        .flex_1()
        .on_layout(move |frame: &Bounds<Points>| width.set(frame.size.along(axis).0.round()))
}

/// Three panels side by side in a group 400 wide: a sidebar of 150
/// (100 to 200), a flexible middle and a third the app shows and hides;
/// what the group and the sidebar report.
#[component]
fn Columns() -> impl IntoElement {
    let widths = [signal(0.0_f32), signal(0.0), signal(0.0)];
    let reported = signal(String::from("none"));
    let sidebar = signal(String::from("none"));
    let group_reports = signal(0usize);
    let sidebar_reports = signal(0usize);
    let third = signal(false);
    let locked = signal(false);
    let [a, b, c] = widths;
    view()
        .child(
            view().w(px(400.0)).h(px(100.0)).child(
                h_resizable()
                    .handle_class("w-px")
                    .disabled(move || locked.get())
                    .on_resize(move |sizes: &Vec<Points>| {
                        reported.set(shown(sizes));
                        group_reports.update(|n| *n += 1);
                    })
                    .child(
                        resizable_panel()
                            .size(px(150.0))
                            .size_range(px(100.0)..px(200.0))
                            .on_resize(move |size: &Points| {
                                sidebar.set(shown(&[*size]));
                                sidebar_reports.update(|n| *n += 1);
                            })
                            .child(content(a, Axis::Horizontal)),
                    )
                    .child(resizable_panel().child(content(b, Axis::Horizontal)))
                    .child(
                        resizable_panel()
                            .visible(move || third.get())
                            .size(px(100.0))
                            .child(content(c, Axis::Horizontal)),
                    ),
            ),
        )
        .child(text(move || {
            format!("Widths {} {} {}", a.get(), b.get(), c.get())
        }))
        .child(text(move || format!("Reported {}", reported.get())))
        .child(text(move || format!("Sidebar {}", sidebar.get())))
        .child(text(move || {
            format!("Count {}/{}", group_reports.get(), sidebar_reports.get())
        }))
        .child(
            view()
                .test_id("third")
                .h(px(20.0))
                .on_press(move || third.set(!third.get_untracked())),
        )
        .child(
            view()
                .test_id("lock")
                .h(px(20.0))
                .on_press(move || locked.set(!locked.get_untracked())),
        )
}

/// `C` on a headless surface 400 wide.
fn start<C: Component>() -> Headless
where
    C::Props: Default,
{
    Headless::start(EngineConfig {
        viewport: Size::new(px(400.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<C>())
    })
    .expect("the engine starts")
}

#[test]
fn a_drag_resizes_the_panels_and_reports_once_it_ends() {
    let mut app = start::<Columns>();
    // The sidebar keeps its size, the middle takes the rest.
    app.wait_for("Widths 150 249 0").unwrap();
    assert!(app.shows("Reported none"));
    // One handle: the third panel is hidden.
    assert_eq!(app.screen().count("role:adjustable").unwrap(), 1);

    app.drag(
        "role:adjustable",
        point(px(30.0), px(5.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Widths 180 219 0").unwrap();
    app.wait_for("Reported 180, 219").unwrap();
    app.wait_for("Sidebar 180").unwrap();

    // Past its maximum, it stops at 200; the handle follows the boundary.
    app.drag(
        "role:adjustable",
        point(px(60.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Widths 200 199 0").unwrap();
    app.wait_for("Reported 200, 199").unwrap();

    // Below its minimum, it stops at 100.
    app.drag(
        "role:adjustable",
        point(px(-150.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Widths 100 299 0").unwrap();
    app.wait_for("Reported 100, 299").unwrap();
    app.wait_for("Sidebar 100").unwrap();
}

#[test]
fn a_double_click_restores_the_declared_width_after_a_drag() {
    let mut app = start::<Columns>();
    let handle = "role:adjustable";
    app.wait_for("Widths 150 249 0").unwrap();
    // Double-clicking before any drag changes nothing and reports nothing.
    app.press(handle).unwrap();
    app.press(handle).unwrap();
    assert!(app.shows("Count 0/0"));

    app.drag(handle, point(px(30.0), px(0.0)), DragOptions::default())
        .unwrap();
    app.wait_for("Widths 180 219 0").unwrap();
    app.wait_for("Reported 180, 219").unwrap();
    app.wait_for("Sidebar 180").unwrap();
    app.wait_for("Count 1/1").unwrap();

    app.press("id:lock").unwrap();
    app.press(handle).unwrap();
    app.press(handle).unwrap();
    assert!(app.shows("Widths 180 219 0"));
    assert!(app.shows("Count 1/1"));
    app.press("id:lock").unwrap();
    app.press(handle).unwrap();
    assert!(app.shows("Widths 180 219 0"));
    assert!(app.shows("Count 1/1"));
    app.press(handle).unwrap();
    app.wait_for("Widths 150 249 0").unwrap();
    app.wait_for("Reported 150, 249").unwrap();
    app.wait_for("Sidebar 150").unwrap();
    app.wait_for("Count 2/2").unwrap();

    // A second double-click once already restored emits no duplicate report.
    app.press(handle).unwrap();
    app.press(handle).unwrap();
    assert!(app.shows("Count 2/2"));
}

#[test]
fn a_double_click_resets_only_the_panels_beside_that_handle() {
    let mut app = start::<Columns>();
    app.wait_for("Widths 150 249 0").unwrap();
    app.drag(
        "role:adjustable",
        point(px(20.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Widths 170 229 0").unwrap();
    app.wait_for("Count 1/1").unwrap();
    app.press("id:third").unwrap();
    app.wait_for("Widths 170 128 100").unwrap();
    let second = "role:adjustable >> nth=1";
    app.drag(second, point(px(-20.0), px(0.0)), DragOptions::default())
        .unwrap();
    app.wait_for("Widths 170 108 120").unwrap();
    app.wait_for("Reported 170, 108, 120").unwrap();
    app.wait_for("Count 2/1").unwrap();
    app.press(second).unwrap();
    app.press(second).unwrap();
    app.wait_for("Widths 170 128 100").unwrap();
    app.wait_for("Reported 170, 128, 100").unwrap();
    // Only the group and the two panels beside the second handle report;
    // the untouched sidebar keeps its 1 report.
    app.wait_for("Count 3/1").unwrap();
}

#[test]
fn a_panel_shown_takes_its_space_from_the_others_and_gives_it_back() {
    let mut app = start::<Columns>();
    app.wait_for("Widths 150 249 0").unwrap();

    app.press("id:third").unwrap();
    // Its 100 come from the middle, which has no size of its own.
    app.wait_for("Widths 150 148 100").unwrap();
    assert_eq!(app.screen().count("role:adjustable").unwrap(), 2);

    // The second handle moves the space between the middle and the third.
    app.drag(
        "role:adjustable >> nth=1",
        point(px(-40.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Widths 150 108 140").unwrap();
    app.wait_for("Reported 150, 108, 140").unwrap();

    app.press("id:third").unwrap();
    // Its space goes back to the middle.
    app.wait_for("Widths 150 249 0").unwrap();
    assert_eq!(app.screen().count("role:adjustable").unwrap(), 1);
}

#[test]
fn panels_that_all_have_a_size_share_a_wider_group_in_proportion() {
    let mut app = start::<Proportions>();
    app.wait_for("Widths 100 299").unwrap();
    app.set_viewport(Size::new(px(800.0), px(844.0))).unwrap();
    // 1 : 3 of the new width.
    app.wait_for("Widths 200 599").unwrap();
    // And back.
    app.set_viewport(Size::new(px(400.0), px(844.0))).unwrap();
    app.wait_for("Widths 100 299").unwrap();
}

/// Two panels filling the window's width, both with a size: 100 and 300.
#[component]
fn Proportions() -> impl IntoElement {
    let (a, b) = (signal(0.0_f32), signal(0.0_f32));
    view()
        .child(
            view().h(px(100.0)).child(
                h_resizable()
                    .child(
                        resizable_panel()
                            .size(px(100.0))
                            .child(content(a, Axis::Horizontal)),
                    )
                    .child(
                        resizable_panel()
                            .size(px(300.0))
                            .child(content(b, Axis::Horizontal)),
                    ),
            ),
        )
        .child(text(move || format!("Widths {} {}", a.get(), b.get())))
}

/// A sidebar of 220 beside a panel taking the rest, filling the window's
/// width; how many times the group reported.
#[component]
fn Shrinking() -> impl IntoElement {
    let (a, b) = (signal(0.0_f32), signal(0.0_f32));
    let resizes = signal(0);
    view()
        .child(
            view().h(px(100.0)).child(
                h_resizable()
                    .on_resize(move |_: &Vec<Points>| resizes.set(resizes.get_untracked() + 1))
                    .child(
                        resizable_panel()
                            .size(px(220.0))
                            .child(content(a, Axis::Horizontal)),
                    )
                    .child(resizable_panel().child(content(b, Axis::Horizontal))),
            ),
        )
        .child(text(move || format!("Widths {} {}", a.get(), b.get())))
        .child(text(move || format!("Resizes {}", resizes.get())))
}

#[test]
fn a_group_too_small_shrinks_a_panel_until_there_is_room_again() {
    let mut app = start::<Shrinking>();
    app.wait_for("Widths 220 179").unwrap();
    // 250 wide: the other panel stays at its minimum (100), the sidebar
    // gives way.
    app.set_viewport(Size::new(px(250.0), px(844.0))).unwrap();
    app.wait_for("Widths 149 100").unwrap();
    // Room again: the sidebar is back at its size, the other takes the
    // rest; the group's size is no drag, so nothing is reported.
    app.set_viewport(Size::new(px(900.0), px(844.0))).unwrap();
    app.wait_for("Widths 220 679").unwrap();
    assert!(app.shows("Resizes 0"));
}

/// Two panels stacked in a group 300 high.
#[component]
fn Rows() -> impl IntoElement {
    let (a, b) = (signal(0.0_f32), signal(0.0_f32));
    let reported = signal(String::from("none"));
    view()
        .child(
            view().w(px(200.0)).h(px(300.0)).child(
                v_resizable()
                    .on_resize(move |sizes: &Vec<Points>| reported.set(shown(sizes)))
                    .child(resizable_panel().child(content(a, Axis::Vertical)))
                    .child(resizable_panel().child(content(b, Axis::Vertical))),
            ),
        )
        .child(text(move || format!("Heights {} {}", a.get(), b.get())))
        .child(text(move || format!("Reported {}", reported.get())))
}

#[test]
fn a_vertical_group_shares_its_height_and_resizes_up_and_down() {
    let mut app = start::<Rows>();
    // Neither has a size: flex shares the height.
    app.wait_for("Heights 150 149").unwrap();
    app.drag(
        "role:adjustable",
        point(px(0.0), px(50.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Heights 199 100").unwrap();
    app.wait_for("Reported 199, 100").unwrap();

    // Both panels have an override after the drag. They share the height again
    // and report their restored sizes.
    app.press("role:adjustable").unwrap();
    app.press("role:adjustable").unwrap();
    app.wait_for("Heights 150 149").unwrap();
    app.wait_for("Reported 150, 149").unwrap();
}

#[test]
fn a_panel_shown_again_comes_back_at_its_size() {
    let mut app = start::<Columns>();
    app.wait_for("Widths 150 249 0").unwrap();
    app.press("id:third").unwrap();
    app.wait_for("Widths 150 148 100").unwrap();
    app.drag(
        "role:adjustable >> nth=1",
        point(px(-40.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Widths 150 108 140").unwrap();
    app.press("id:third").unwrap();
    app.wait_for("Widths 150 249 0").unwrap();
    // The 140 the user gave it.
    app.press("id:third").unwrap();
    app.wait_for("Widths 150 108 140").unwrap();
}

/// A sidebar whose size the app owns, set from outside as well as by
/// drags (what `onResize` reports, passed back), fixed or not.
#[component]
fn Controlled() -> impl IntoElement {
    let (a, b) = (signal(0.0_f32), signal(0.0_f32));
    let size = signal(120.0_f32);
    let resizes = signal(0);
    view()
        .child(
            view().h(px(100.0)).child(
                h_resizable()
                    .on_resize(move |_: &Vec<Points>| resizes.set(resizes.get_untracked() + 1))
                    .child(
                        resizable_panel()
                            .size(move || Some(px(size.get())))
                            .fixed(true)
                            .on_resize(move |s: &Points| size.set(s.0))
                            .child(content(a, Axis::Horizontal)),
                    )
                    .child(resizable_panel().child(content(b, Axis::Horizontal))),
            ),
        )
        .child(text(move || format!("Widths {} {}", a.get(), b.get())))
        .child(text(move || format!("Resizes {}", resizes.get())))
        .child(
            view()
                .test_id("wider")
                .h(px(20.0))
                .on_press(move || size.set(250.0)),
        )
}

#[test]
fn a_new_size_from_the_app_resizes_the_panel_without_a_report() {
    let mut app = start::<Controlled>();
    app.wait_for("Widths 120 279").unwrap();
    app.press("id:wider").unwrap();
    app.wait_for("Widths 250 149").unwrap();
    assert!(app.shows("Resizes 0"));
    // A drag reports, and the size passed back changes nothing more.
    app.drag(
        "role:adjustable",
        point(px(-50.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Widths 200 199").unwrap();
    app.wait_for("Resizes 1").unwrap();
    // Fixed: the window growing goes to the other panel.
    app.set_viewport(Size::new(px(600.0), px(844.0))).unwrap();
    app.wait_for("Widths 200 399").unwrap();
    // Controlled size already became the panel's declared size, so
    // double-clicking changes nothing and emits no extra resize.
    app.press("role:adjustable").unwrap();
    app.press("role:adjustable").unwrap();
    assert!(app.shows("Widths 200 399"));
    assert!(app.shows("Resizes 1"));
}

/// A sidebar whose trailing edge is a `ResizeHandle`: its width follows
/// the drag's offset; the states the handle went through.
#[component]
fn Sidebar() -> impl IntoElement {
    let width = signal(200.0_f32);
    let from = stored(200.0_f32);
    let states = signal(Vec::<ResizeHandleState>::new());
    view()
        .child(
            view()
                .h(px(100.0))
                .w(move || px(width.get()))
                .overflow_hidden()
                .child(
                    resize_handle()
                        .edge(HandleEdge::Trailing)
                        .accessibility_label("Sidebar edge")
                        .on_drag_start(move || {
                            from.replace(width.get_untracked());
                        })
                        .on_drag_move(move |by: &Points| width.set(from.get() + by.0))
                        .on_state_change(move |state: &ResizeHandleState| {
                            states.update(|s| s.push(*state))
                        }),
                ),
        )
        .child(text(move || format!("Width {}", width.get())))
        .child(text(move || format!("States {:?}", states.get())))
}

#[test]
fn a_resize_handle_reports_the_drag_of_the_edge_it_hugs() {
    let mut app = start::<Sidebar>();
    app.wait_for("Width 200").unwrap();
    app.drag(
        "label:Sidebar edge",
        point(px(40.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Width 240").unwrap();
    app.wait_for("States [Pressed, Dragging, Idle]").unwrap();
    // Hugging the edge: the band is inside the sidebar, at its end.
    app.drag(
        "label:Sidebar edge",
        point(px(-60.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Width 180").unwrap();
}

/// Two panels without a size, of contents of different widths, in a
/// group 400 wide.
#[component]
fn Uneven() -> impl IntoElement {
    let (a, b) = (signal(0.0_f32), signal(0.0_f32));
    let wide = |width: Signal<f32>, content: f32| content_of(width).child(view().w(px(content)));
    view()
        .child(
            view().h(px(100.0)).child(
                h_resizable()
                    .child(resizable_panel().child(wide(a, 160.0)))
                    .child(resizable_panel().child(wide(b, 80.0))),
            ),
        )
        .child(text(move || format!("Widths {} {}", a.get(), b.get())))
}

/// [`content`] laid out as a row, for content of a width of its own.
fn content_of(width: Signal<f32>) -> View {
    content(width, Axis::Horizontal).flex_row()
}

#[test]
fn panels_without_a_size_share_evenly_whatever_their_content() {
    let mut app = start::<Uneven>();
    app.wait_for("Widths 200 199").unwrap();
}

#[test]
fn a_screen_reader_adjusts_a_handle_a_step_at_a_time() {
    use std::sync::{Arc, Mutex};

    use nsh_core::{AccessibilityRole, EventKind, EventPayload, MountItem, NodeId, PayloadValue};

    // The handle as the platform gets it: its node, actions and value.
    #[derive(Default)]
    struct Handle {
        id: Option<NodeId>,
        actions: Vec<String>,
        now: Option<f32>,
        min: Option<f32>,
        max: Option<f32>,
    }
    let seen = Arc::new(Mutex::new(Handle::default()));
    let mut app = start::<Columns>();
    {
        let seen = seen.clone();
        app.observe(move |_, batch| {
            for item in &batch.items {
                if let MountItem::ViewProps { id, props } = item
                    && props.accessibility.role == AccessibilityRole::Adjustable
                {
                    let mut seen = seen.lock().unwrap();
                    seen.id = Some(*id);
                    seen.actions = props
                        .accessibility
                        .actions
                        .iter()
                        .map(|a| a.name.to_string())
                        .collect();
                    let value = props.accessibility.value.as_ref();
                    seen.now = value.and_then(|v| v.now);
                    seen.min = value.and_then(|v| v.min);
                    seen.max = value.and_then(|v| v.max);
                }
            }
        });
    }
    app.wait_for("Widths 150 249 0").unwrap();
    let id = {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.actions, ["increment", "decrement"]);
        assert_eq!(
            (seen.now, seen.min, seen.max),
            (Some(150.0), Some(100.0), Some(200.0))
        );
        seen.id.expect("the handle is mounted")
    };
    let act = |app: &mut Headless, name: &str| {
        let payload = EventPayload::Map(vec![("actionName", PayloadValue::Str(name.to_owned()))]);
        app.engine()
            .control()
            .dispatch_event(id, EventKind::AccessibilityAction, payload);
    };

    // A step of 10, reported as a drag's end.
    act(&mut app, "increment");
    app.wait_for("Widths 160 239 0").unwrap();
    app.wait_for("Reported 160, 239").unwrap();
    app.wait_for("Sidebar 160").unwrap();
    assert_eq!(seen.lock().unwrap().now, Some(160.0));

    act(&mut app, "decrement");
    act(&mut app, "decrement");
    app.wait_for("Widths 140 259 0").unwrap();
    app.wait_for("Reported 140, 259").unwrap();
}

/// Two panels of the default minimum (100) and a sized one in a group
/// 150 wide, too short for their minimums.
#[component]
fn Cramped() -> impl IntoElement {
    let (a, b) = (signal(0.0_f32), signal(0.0_f32));
    view()
        .child(
            view().w(px(150.0)).h(px(100.0)).child(
                h_resizable()
                    .child(
                        resizable_panel()
                            .size(px(120.0))
                            .child(content(a, Axis::Horizontal)),
                    )
                    .child(resizable_panel().child(content(b, Axis::Horizontal))),
            ),
        )
        .child(text(move || format!("Widths {} {}", a.get(), b.get())))
}

#[test]
fn panels_in_a_group_too_short_for_their_minimums_share_it() {
    let mut app = start::<Cramped>();
    // 200 of minimums in 150: each may go down to 75, and the sidebar
    // gives way to the other's.
    app.wait_for("Widths 75 74").unwrap();
}

/// A full-viewport horizontal group whose handle renders its state and
/// counts every `onResize` report.
#[component]
fn ViewportGroup() -> impl IntoElement {
    let axis = signal(Axis::Horizontal);
    let (a, b) = (signal(0.0_f32), signal(0.0_f32));
    let reports = signal(Vec::<String>::new());
    let panel_reports = signal(Vec::<String>::new());
    view()
        .size_full()
        .child(
            view().flex_1().child(
                h_resizable()
                    .axis(move || axis.get())
                    .handle_class("w-px")
                    .render_handle(|h| text(format!("Handle {:?}", h.state)))
                    .on_resize(move |sizes: &Vec<Points>| {
                        reports.update(|r| r.push(shown(sizes)));
                    })
                    .child(
                        resizable_panel()
                            .size(px(150.0))
                            .size_range(px(100.0)..px(300.0))
                            .on_resize(move |size: &Points| {
                                panel_reports.update(|r| r.push(shown(&[*size])));
                            })
                            .child(content(a, Axis::Horizontal)),
                    )
                    .child(resizable_panel().child(content(b, Axis::Horizontal))),
            ),
        )
        .child(text(move || format!("Widths {} {}", a.get(), b.get())))
        .child(text(move || {
            format!(
                "Reports {} [{}]",
                reports.with(Vec::len),
                reports.get().join("; ")
            )
        }))
        .child(text(move || {
            format!("PanelReports {}", panel_reports.with(Vec::len))
        }))
        .child(view().test_id("flip-axis").h(px(20.0)).on_press(move || {
            axis.set(match axis.get_untracked() {
                Axis::Horizontal => Axis::Vertical,
                Axis::Vertical => Axis::Horizontal,
            });
        }))
}

#[test]
fn main_axis_resize_ends_active_drag_and_resets_handle_while_cross_axis_keeps_it() {
    let mut app = start::<ViewportGroup>();
    app.wait_for("Widths 150 249").unwrap();
    app.wait_for("Handle Idle").unwrap();
    app.wait_for("Reports 0 []").unwrap();

    // Start dragging and hold mid-drag (+40px -> 190 / 210).
    app.drag_and_hold(
        "role:adjustable",
        point(px(40.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Widths 190 209").unwrap();
    app.wait_for("Handle Dragging").unwrap();
    assert!(app.shows("Reports 0 []"));

    // Cross-axis resize (height only) must keep the drag active and not report.
    app.set_viewport(Size::new(px(400.0), px(600.0))).unwrap();
    app.wait_for("Handle Dragging").unwrap();
    assert!(app.shows("Reports 0 []"));

    // Main-axis resize interrupts the drag: handle resets to Idle and emits once
    // with the drag's last applied sizes (190, 210).
    app.set_viewport(Size::new(px(500.0), px(600.0))).unwrap();
    app.wait_for("Handle Idle").unwrap();
    app.wait_for("Reports 1 [190, 209]").unwrap();
    app.wait_for("PanelReports 1").unwrap();

    // Releasing the pointer afterwards must not double-report.
    app.drop_held().unwrap();
    app.wait_for("Widths 190 309").unwrap();
    assert!(app.shows("Reports 1 [190, 209]"));
    assert!(app.shows("PanelReports 1"));

    // A zero-delta press interrupted by a main-axis resize still resets the
    // handle to Idle without emitting a redundant resize report.
    app.drag_and_hold(
        "role:adjustable",
        point(px(0.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Handle Pressed").unwrap();
    app.set_viewport(Size::new(px(420.0), px(600.0))).unwrap();
    app.wait_for("Handle Idle").unwrap();
    app.drop_held().unwrap();
    assert!(app.shows("Reports 1 [190, 209]"));
    assert!(app.shows("PanelReports 1"));
}

#[test]
fn switching_axis_mid_drag_drops_stale_handle_and_does_not_report_old_axis_sizes() {
    let mut app = start::<ViewportGroup>();
    app.wait_for("Widths 150 249").unwrap();
    app.wait_for("Handle Idle").unwrap();

    // Hold a horizontal drag (+40px -> 190 / 210).
    app.drag_and_hold(
        "role:adjustable",
        point(px(40.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Widths 190 209").unwrap();
    app.wait_for("Handle Dragging").unwrap();

    // Switch axis from Horizontal to Vertical with the same panels in the same
    // order (unmounting the old horizontal handle), then change the group's height.
    app.press("id:flip-axis").unwrap();
    app.wait_for("Handle Idle").unwrap();
    app.set_viewport(Size::new(px(400.0), px(600.0))).unwrap();
    app.wait_for("Handle Idle").unwrap();

    // Must neither panic on the disposed handle signal nor emit the old
    // horizontal widths as vertical heights.
    assert!(app.shows("Reports 0 []"));
    assert!(app.shows("PanelReports 0"));
}

/// Two panels in a group 400 wide where the first only sets `maxSize` (80),
/// below the default `minSize` (100), producing an inverted range unless
/// normalized.
#[component]
fn MaxBelowDefaultMin() -> impl IntoElement {
    let (a, b) = (signal(0.0_f32), signal(0.0_f32));
    let reported = signal(String::from("none"));
    view()
        .child(
            view().w(px(400.0)).h(px(100.0)).child(
                h_resizable()
                    .handle_class("w-px")
                    .on_resize(move |sizes: &Vec<Points>| reported.set(shown(sizes)))
                    .child(
                        resizable_panel()
                            .max_size(px(80.0))
                            .child(content(a, Axis::Horizontal)),
                    )
                    .child(resizable_panel().child(content(b, Axis::Horizontal))),
            ),
        )
        .child(text(move || format!("Widths {} {}", a.get(), b.get())))
        .child(text(move || format!("Reported {}", reported.get())))
}

#[test]
fn a_panel_with_max_size_below_default_min_size_does_not_panic_on_drag_or_step() {
    use std::sync::{Arc, Mutex};

    use nsh_core::{AccessibilityRole, EventKind, EventPayload, MountItem, NodeId, PayloadValue};

    #[derive(Default)]
    struct Handle {
        id: Option<NodeId>,
        now: Option<f32>,
        min: Option<f32>,
        max: Option<f32>,
    }

    let seen = Arc::new(Mutex::new(Handle::default()));
    let mut app = start::<MaxBelowDefaultMin>();
    {
        let seen = seen.clone();
        app.observe(move |_, batch| {
            for item in &batch.items {
                if let MountItem::ViewProps { id, props } = item
                    && props.accessibility.role == AccessibilityRole::Adjustable
                {
                    let mut seen = seen.lock().unwrap();
                    seen.id = Some(*id);
                    let value = props.accessibility.value.as_ref();
                    seen.now = value.and_then(|v| v.now);
                    seen.min = value.and_then(|v| v.min);
                    seen.max = value.and_then(|v| v.max);
                }
            }
        });
    }

    // maxSize (80) wins over default minSize (100) in layout and accessibility,
    // with the desktop split handle taking 1pt between the two panels.
    app.wait_for("Widths 80 319").unwrap();
    assert_eq!(app.screen().count("role:adjustable").unwrap(), 1);
    let id = {
        let seen = seen.lock().unwrap();
        assert_eq!(
            (seen.now, seen.min, seen.max),
            (Some(80.0), Some(80.0), Some(80.0))
        );
        seen.id.expect("the handle is mounted")
    };

    // Dragging the handle in either direction must not panic and must keep the
    // first panel within maxSize (80).
    app.drag(
        "role:adjustable",
        point(px(40.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Widths 80 319").unwrap();
    assert!(app.shows("Reported none"));

    app.drag(
        "role:adjustable",
        point(px(-40.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Widths 80 319").unwrap();
    assert!(app.shows("Reported none"));

    // Screen-reader increment and decrement must also not panic and must keep
    // the panel clamped within maxSize.
    let act = |app: &mut Headless, name: &str| {
        let payload = EventPayload::Map(vec![("actionName", PayloadValue::Str(name.to_owned()))]);
        app.engine()
            .control()
            .dispatch_event(id, EventKind::AccessibilityAction, payload);
    };
    act(&mut app, "increment");
    assert!(app.settle());
    app.wait_for("Widths 80 319").unwrap();

    act(&mut app, "decrement");
    assert!(app.settle());
    app.wait_for("Widths 80 319").unwrap();

    assert!(app.shows("Reported none"));
    assert_eq!(seen.lock().unwrap().now, Some(80.0));
}

/// A horizontal panel group whose `disabled` flips on `f8`, tracking handle
/// state, panel widths, and every `onResize` report.
#[component]
fn DisabledGroupHarness() -> impl IntoElement {
    let disabled = signal(false);
    let (a, b) = (signal(0.0_f32), signal(0.0_f32));
    let reports = signal(Vec::<String>::new());
    let panel_reports = signal(Vec::<String>::new());
    let states = signal(Vec::<ResizeHandleState>::new());
    on_key("f8", move |_| disabled.update(|d| *d = !*d));
    view()
        .child(
            view().w(px(400.0)).h(px(100.0)).child(
                h_resizable()
                    .disabled(move || disabled.get())
                    .handle_class("w-px")
                    .handle_accessibility_label("Group divider")
                    .render_handle(move |h| {
                        states.update(|s| {
                            if s.last() != Some(&h.state) {
                                s.push(h.state);
                            }
                        });
                        text(format!("Handle {:?}", h.state))
                    })
                    .on_resize(move |sizes: &Vec<Points>| {
                        reports.update(|r| r.push(shown(sizes)));
                    })
                    .child(
                        resizable_panel()
                            .size(px(150.0))
                            .size_range(px(100.0)..px(300.0))
                            .on_resize(move |size: &Points| {
                                panel_reports.update(|r| r.push(shown(&[*size])));
                            })
                            .child(content(a, Axis::Horizontal)),
                    )
                    .child(resizable_panel().child(content(b, Axis::Horizontal))),
            ),
        )
        .child(view().test_id("park").w(px(40.0)).h(px(20.0)))
        .child(text(move || format!("Disabled {}", disabled.get())))
        .child(text(move || format!("Widths {} {}", a.get(), b.get())))
        .child(text(move || {
            format!(
                "Reports {} [{}]",
                reports.with(Vec::len),
                reports.get().join("; ")
            )
        }))
        .child(text(move || {
            format!("PanelReports {}", panel_reports.with(Vec::len))
        }))
        .child(text(move || format!("States {:?}", states.get())))
}

/// A standalone `ResizeHandle` whose `disabled` flips on `f8`, tracking width,
/// drag events, and state transitions.
#[component]
fn DisabledStandaloneHandleHarness() -> impl IntoElement {
    let disabled = signal(false);
    let width = signal(200.0_f32);
    let from = stored(200.0_f32);
    let ends = signal(Vec::<i32>::new());
    let states = signal(Vec::<ResizeHandleState>::new());
    on_key("f8", move |_| disabled.update(|d| *d = !*d));
    view()
        .child(
            view()
                .h(px(100.0))
                .w(move || px(width.get()))
                .overflow_hidden()
                .child(
                    resize_handle()
                        .edge(HandleEdge::Trailing)
                        .disabled(move || disabled.get())
                        .accessibility_label("Sidebar edge")
                        .on_drag_start(move || {
                            from.replace(width.get_untracked());
                        })
                        .on_drag_move(move |by: &Points| width.set(from.get() + by.0))
                        .on_drag_end(move |by: &Points| {
                            ends.update(|e| e.push(by.0.round() as i32));
                        })
                        .on_state_change(move |state: &ResizeHandleState| {
                            states.update(|s| s.push(*state));
                        }),
                ),
        )
        .child(view().test_id("park").w(px(40.0)).h(px(20.0)))
        .child(text(move || format!("Disabled {}", disabled.get())))
        .child(text(move || format!("Width {}", width.get().round())))
        .child(text(move || format!("Ends {:?}", ends.get())))
        .child(text(move || format!("States {:?}", states.get())))
}

#[test]
fn disabling_during_drag_ends_active_drag_and_blocks_subsequent_moves() {
    // 1. ResizablePanelGroup: disabling mid-drag ends the drag at the last
    //    offset, resets the handle to Idle, and ignores further moves/release.
    let mut app = start::<DisabledGroupHarness>();
    app.wait_for("Widths 150 249").unwrap();
    app.wait_for("Handle Idle").unwrap();
    app.wait_for("Reports 0 []").unwrap();

    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down {
                target: "label:Group divider".into(),
                position: Some(point(px(4.0), px(50.0))),
            },
            TouchAction::Move {
                position: point(px(44.0), px(50.0)),
            },
        ],
    )])
    .unwrap();
    app.wait_for("Widths 190 209").unwrap();
    app.wait_for("Handle Dragging").unwrap();
    assert!(app.shows("Reports 0 []"));

    // Flip `disabled = true` while the pointer is still held.
    app.press_key("f8").unwrap();
    app.wait_for("Disabled true").unwrap();
    app.wait_for("Handle Idle").unwrap();
    app.wait_for("Reports 1 [190, 209]").unwrap();
    app.wait_for("PanelReports 1").unwrap();

    // Continuing to move and releasing the held pointer must neither move the
    // panels nor double-report.
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Move {
                position: point(px(84.0), px(50.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    assert!(app.shows("Widths 190 209"));
    assert!(app.shows("Handle Idle"));
    assert!(app.shows("Reports 1 [190, 209]"));
    assert!(app.shows("PanelReports 1"));

    // Re-enable, press without moving (Pressed), then disable: returns to Idle
    // without emitting a bogus resize report, and subsequent moves do nothing.
    app.press_key("f8").unwrap();
    app.wait_for("Disabled false").unwrap();
    app.touch(&[TouchPointer::new(
        2,
        vec![TouchAction::Down {
            target: "label:Group divider".into(),
            position: Some(point(px(4.0), px(50.0))),
        }],
    )])
    .unwrap();
    app.wait_for("Handle Pressed").unwrap();

    app.press_key("f8").unwrap();
    app.wait_for("Disabled true").unwrap();
    app.wait_for("Handle Idle").unwrap();
    app.touch(&[TouchPointer::new(
        2,
        vec![
            TouchAction::Move {
                position: point(px(44.0), px(50.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    assert!(app.shows("Widths 190 209"));
    assert!(app.shows("Handle Idle"));
    assert!(app.shows("Reports 1 [190, 209]"));
    assert!(app.shows("PanelReports 1"));

    // 2. Standalone ResizeHandle: disabling mid-drag emits StateChange(Idle)
    //    and DragEnd(last_offset) once, and blocks subsequent moves/release.
    let mut app = start::<DisabledStandaloneHandleHarness>();
    app.wait_for("Width 200").unwrap();
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down {
                target: "label:Sidebar edge".into(),
                position: Some(point(px(2.0), px(50.0))),
            },
            TouchAction::Move {
                position: point(px(32.0), px(50.0)),
            },
        ],
    )])
    .unwrap();
    app.wait_for("Width 230").unwrap();
    app.wait_for("States [Pressed, Dragging]").unwrap();
    assert!(app.shows("Ends []"));

    app.press_key("f8").unwrap();
    app.wait_for("Disabled true").unwrap();
    app.wait_for("States [Pressed, Dragging, Idle]").unwrap();
    app.wait_for("Ends [30]").unwrap();

    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Move {
                position: point(px(72.0), px(50.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    assert!(app.shows("Width 230"));
    assert!(app.shows("States [Pressed, Dragging, Idle]"));
    assert!(app.shows("Ends [30]"));
}

/// `C` on a desktop headless surface 400 wide (with a mouse for hover tests).
fn start_desktop<C: Component>() -> Headless
where
    C::Props: Default,
{
    use nsh_core::platform::{Idiom, Os};

    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<C>())
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    Headless::start(config).expect("the engine starts")
}

#[test]
fn disabled_handle_ignores_hover_and_clears_active_hover() {
    // 1. Standalone ResizeHandle: active hover clears to Idle when disabled,
    //    and hovering while disabled never enters Hovered or emits StateChange.
    let mut app = start_desktop::<DisabledStandaloneHandleHarness>();
    app.wait_for("Width 200").unwrap();
    app.hover("label:Sidebar edge").unwrap();
    app.wait_for("States [Hovered]").unwrap();

    app.press_key("f8").unwrap();
    app.wait_for("Disabled true").unwrap();
    app.wait_for("States [Hovered, Idle]").unwrap();

    app.hover("id:park").unwrap();
    app.hover("label:Sidebar edge").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    assert!(app.shows("States [Hovered, Idle]"));

    // Re-enabling allows hover again.
    app.hover("id:park").unwrap();
    app.press_key("f8").unwrap();
    app.wait_for("Disabled false").unwrap();
    app.hover("label:Sidebar edge").unwrap();
    app.wait_for("States [Hovered, Idle, Hovered]").unwrap();

    // 2. ResizablePanelGroup handle: same hover behavior.
    let mut app = start_desktop::<DisabledGroupHarness>();
    app.wait_for("Handle Idle").unwrap();
    app.hover("label:Group divider").unwrap();
    app.wait_for("Handle Hovered").unwrap();

    app.press_key("f8").unwrap();
    app.wait_for("Disabled true").unwrap();
    app.wait_for("Handle Idle").unwrap();

    app.hover("id:park").unwrap();
    app.hover("label:Group divider").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    assert!(app.shows("Handle Idle"));
}

#[derive(Clone, PartialEq, Props)]
struct FocusDisabledProps {
    #[prop(default = Axis::Horizontal)]
    axis: Axis,
}

#[component]
fn FocusDisabledDivider(props: FocusDisabledProps) -> impl IntoElement {
    let disabled = signal(false);
    let focus = signal("");
    let reports = signal(0);
    let outer_keys = signal(Vec::<String>::new());
    on_key("f8", move |_| disabled.update(|d| *d = !*d));
    for key in ["left", "right", "up", "down"] {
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
    let stop = move |name: &'static str| {
        view()
            .focusable(true)
            .on_focus(move || focus.set(name))
            .child(text(name))
    };
    view()
        .child(stop("Before"))
        .child(
            resizable_panel_group()
                .axis(props.axis)
                .disabled(move || disabled.get())
                .handle_accessibility_label("Divider")
                .w(px(240.0))
                .h(px(160.0))
                .on_resize(move |_: &Vec<Points>| reports.update(|count| *count += 1))
                .child(
                    resizable_panel()
                        .test_id("first")
                        .size(px(100.0))
                        .size_range(px(40.0)..px(140.0)),
                )
                .child(resizable_panel().min_size(px(20.0))),
        )
        .child(stop("After"))
        .child(text(move || {
            format!("State {}:{}:{}", disabled.get(), focus.get(), reports.get())
        }))
        .child(text(move || {
            format!("OuterKeys [{}]", outer_keys.get().join(", "))
        }))
}

#[test]
fn disabling_terminal_divider_drops_focus_skips_tab_and_unbinds_keys() {
    use nsh_core::platform::{Idiom, Os};

    for (axis, key) in [(Axis::Horizontal, "right"), (Axis::Vertical, "down")] {
        let mut config =
            EngineConfig::new(nsh_testing::windowed_root_with::<FocusDisabledDivider>(
                move || FocusDisabledProps { axis },
            ));
        config.environment.os = Os::Linux;
        config.environment.idiom = Idiom::Terminal;
        let mut app = Headless::start(config).unwrap();
        app.wait_for("text:Before").unwrap();
        let divider_id = app.screen().id("label:Divider").unwrap();

        // Tab to Before, then Tab to the terminal divider; axis key steps it
        // and is consumed by the divider binding.
        app.press_key("tab").unwrap();
        app.wait_for("text:State false:Before:0").unwrap();
        app.press_key("tab").unwrap();
        app.press_key(key).unwrap();
        app.wait_for("text:State false:Before:1").unwrap();
        assert!(app.shows("OuterKeys []"));

        // Disable while focused: blur is issued, focus drops, and key bindings
        // unbind so outer listeners receive the axis key.
        app.clear_commands();
        app.press_key("f8").unwrap();
        app.wait_for("text:State true:Before:1").unwrap();
        assert!(
            app.screen()
                .commands()
                .iter()
                .any(|(id, cmd)| *id == divider_id && *cmd == Command::Blur),
            "disabling must blur the focused terminal divider ({axis:?})"
        );

        app.press_key(key).unwrap();
        app.wait_for(&format!("text:OuterKeys [{key}]")).unwrap();
        assert!(app.shows("State true:Before:1"));

        // Stray focus event while disabled blurs immediately and does not bind keys.
        app.clear_commands();
        app.engine()
            .control()
            .dispatch_event(divider_id, EventKind::Focus, EventPayload::None);
        app.idle(Duration::from_millis(50)).unwrap();
        assert!(
            app.screen()
                .commands()
                .iter()
                .any(|(id, cmd)| *id == divider_id && *cmd == Command::Blur),
            "stray Focus on disabled terminal divider must blur ({axis:?})"
        );
        app.press_key(key).unwrap();
        app.wait_for(&format!("text:OuterKeys [{key}, {key}]"))
            .unwrap();
        assert!(app.shows("State true:Before:1"));

        // Tab skips the disabled terminal divider: Before -> After directly.
        app.press_key("tab").unwrap();
        app.wait_for("text:State true:Before:1").unwrap();
        app.press_key("tab").unwrap();
        app.wait_for("text:State true:After:1").unwrap();

        // Re-enabling does not auto-focus the divider; Tabbing to it works again.
        app.press_key("f8").unwrap();
        app.wait_for("text:State false:After:1").unwrap();
        app.press_key(key).unwrap();
        app.wait_for(&format!("text:OuterKeys [{key}, {key}, {key}]"))
            .unwrap();
        assert!(app.shows("State false:After:1"));

        app.press_key("shift+tab").unwrap();
        app.press_key(key).unwrap();
        app.wait_for("text:State false:After:2").unwrap();
    }
}

#[test]
fn disabling_desktop_divider_drops_focus_and_rejects_stray_focus() {
    use nsh_core::platform::{Idiom, Os};

    let mut config = EngineConfig::new(nsh_testing::windowed_root_with::<FocusDisabledDivider>(
        || FocusDisabledProps {
            axis: Axis::Horizontal,
        },
    ));
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:Before").unwrap();
    let divider_id = app.screen().id("label:Divider").unwrap();

    // Focus the desktop divider via Tab and step it once.
    app.press_key("tab").unwrap();
    app.wait_for("text:State false:Before:0").unwrap();
    app.press_key("tab").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:State false:Before:1").unwrap();
    assert!(app.shows("OuterKeys []"));

    // Disabling while focused blurs the divider and unbinds arrow keys.
    app.clear_commands();
    app.press_key("f8").unwrap();
    app.wait_for("text:State true:Before:1").unwrap();
    assert!(
        app.screen()
            .commands()
            .iter()
            .any(|(id, cmd)| *id == divider_id && *cmd == Command::Blur),
        "disabling must blur the focused desktop divider"
    );
    app.press_key("right").unwrap();
    app.wait_for("text:OuterKeys [right]").unwrap();
    assert!(app.shows("State true:Before:1"));

    // Stray focus while disabled blurs immediately.
    app.clear_commands();
    app.engine()
        .control()
        .dispatch_event(divider_id, EventKind::Focus, EventPayload::None);
    app.idle(Duration::from_millis(50)).unwrap();
    assert!(
        app.screen()
            .commands()
            .iter()
            .any(|(id, cmd)| *id == divider_id && *cmd == Command::Blur),
        "stray Focus on disabled desktop divider must blur"
    );
}

#[component]
fn ThreeColumnSplit() -> impl IntoElement {
    let widths = [signal(0.0_f32), signal(0.0), signal(0.0)];
    let reported = signal(String::from("none"));
    let reports = signal(0usize);
    let [a, b, c] = widths;
    view()
        .child(
            view().w(px(1184.0)).h(px(100.0)).child(
                h_resizable()
                    .handle_class("w-px")
                    .on_resize(move |sizes: &Vec<Points>| {
                        reported.set(shown(sizes));
                        reports.update(|n| *n += 1);
                    })
                    .child(
                        resizable_panel()
                            .size(px(394.0))
                            .size_range(px(48.0)..px(774.0))
                            .child(content(a, Axis::Horizontal)),
                    )
                    .child(
                        resizable_panel()
                            .size(px(394.0))
                            .size_range(px(360.0)..px(1086.0))
                            .child(content(b, Axis::Horizontal)),
                    )
                    .child(
                        resizable_panel()
                            .size(px(394.0))
                            .size_range(px(48.0)..px(774.0))
                            .child(content(c, Axis::Horizontal)),
                    ),
            ),
        )
        .child(text(move || {
            format!("Widths {} {} {}", a.get(), b.get(), c.get())
        }))
        .child(text(move || {
            format!("Reported {} ({})", reported.get(), reports.get())
        }))
}

#[test]
fn multi_move_three_panel_drag_does_not_compound_and_reverses_to_origin() {
    let mut app = Headless::start(EngineConfig {
        viewport: Size::new(px(1200.0), px(400.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<ThreeColumnSplit>())
    })
    .expect("the engine starts");
    app.wait_for("Widths 394 394 394").unwrap();
    assert!(app.shows("Reported none (0)"));

    // 1. Drag handle 1 (between B and C) left in multiple ticks past B's
    //    360pt minimum so it pushes into A, then reverse direction slightly.
    let second = "role:adjustable >> nth=1";
    let origin = point(px(4.0), px(50.0));
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down {
                target: second.into(),
                position: Some(origin),
            },
            TouchAction::Move {
                position: point(origin.x - px(20.0), origin.y),
            },
            TouchAction::Move {
                position: point(origin.x - px(40.0), origin.y),
            },
            TouchAction::Move {
                position: point(origin.x - px(60.0), origin.y),
            },
            TouchAction::Move {
                position: point(origin.x - px(80.0), origin.y),
            },
            TouchAction::Move {
                position: point(origin.x - px(60.0), origin.y),
            },
        ],
    )])
    .unwrap();
    app.wait_for("Widths 368 360 454").unwrap();
    assert!(app.shows("Reported none (0)"));

    // Return handle 1 to its press position and release: all three restore
    // and no resize is reported.
    app.touch(&[TouchPointer::new(
        1,
        vec![TouchAction::Move { position: origin }, TouchAction::Up],
    )])
    .unwrap();
    app.wait_for("Widths 394 394 394").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    assert!(app.shows("Reported none (0)"));

    // 2. Drag handle 0 (between A and B) right past B's 360pt minimum to
    //    squeeze C to 48pt, then pull all the way back to the press point.
    let first = "role:adjustable >> nth=0";
    app.touch(&[TouchPointer::new(
        2,
        vec![
            TouchAction::Down {
                target: first.into(),
                position: Some(origin),
            },
            TouchAction::Move {
                position: point(origin.x + px(400.0), origin.y),
            },
        ],
    )])
    .unwrap();
    app.wait_for("Widths 774 360 48").unwrap();

    app.touch(&[TouchPointer::new(
        2,
        vec![TouchAction::Move {
            position: point(origin.x + px(200.0), origin.y),
        }],
    )])
    .unwrap();
    app.wait_for("Widths 594 360 228").unwrap();

    app.touch(&[TouchPointer::new(
        2,
        vec![TouchAction::Move { position: origin }, TouchAction::Up],
    )])
    .unwrap();
    app.wait_for("Widths 394 394 394").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    assert!(app.shows("Reported none (0)"));
}
