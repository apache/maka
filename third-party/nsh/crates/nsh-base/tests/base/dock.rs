//! `DockArea`: a layout renders as splits of tab groups and docks; a press
//! on a tab selects it, a drag of a tab moves it (into a group, beside
//! it, into a tab bar), a split's handle resizes it and shows what
//! `render_handle` draws, and the ref's methods
//! close panels, toggle docks and zoom; a bar's tabs that do not fit
//! scroll and the displayed one comes into view; `render_toolbar`
//! draws the toolbar of a group's displayed tab; a locked area moves nothing, and
//! at compact width the center shows one group with every panel's tab.
//! The app controls the layout: what it shows is what the area reported.

use nsh_base::dock::{
    DockArea, DockAreaApi, DockAreaEvent, DockAreaLayout, DockDropIndicator, DockLayout, DockNode,
    DockPanel, DockPlacement, DockRegion, DockTab, PanelId, dock_area,
};
use nsh_core::{
    Size, ViewKind,
    geometry::{Axis, point},
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::{DragOptions, Headless};

/// A layout as text: a split is `h(..)` / `v(..)` of its children, each
/// with its slot size when it has one (`:300`), a tab group `[a *b]`, the
/// displayed tab starred.
fn node_text(node: &DockNode) -> String {
    match node {
        DockNode::Split {
            axis,
            children,
            sizes,
            ..
        } => {
            let children: Vec<String> = children
                .iter()
                .zip(sizes.iter().chain(std::iter::repeat(&None)))
                .map(|(child, size)| match size {
                    Some(size) => format!("{}:{}", node_text(child), size.0.round()),
                    None => node_text(child),
                })
                .collect();
            let axis = if *axis == Axis::Horizontal { "h" } else { "v" };
            format!("{axis}({})", children.join(" "))
        }
        DockNode::Tabs {
            panels,
            active_index,
            ..
        } => {
            let tabs: Vec<String> = panels
                .iter()
                .enumerate()
                .map(|(ix, p)| match ix == *active_index {
                    true => format!("*{p}"),
                    false => p.to_string(),
                })
                .collect();
            format!("[{}]", tabs.join(" "))
        }
    }
}

fn layout_text(layout: &DockAreaLayout) -> String {
    let mut out = format!("Layout {}", node_text(&layout.center));
    for (name, region) in [("left", &layout.left), ("bottom", &layout.bottom)] {
        if let Some(region) = region {
            let open = if region.open.unwrap_or(true) {
                "open"
            } else {
                "closed"
            };
            let size = region.size.map_or(0.0, |s| s.0.round());
            out += &format!(" {name} {} {open} {size}", node_text(&region.layout));
        }
    }
    out
}

/// Two groups side by side (`a b`, 400 wide, and `c`).
fn two_groups() -> DockAreaLayout {
    DockAreaLayout::new(
        DockLayout::h_split()
            .child(DockLayout::tabs().panel("a").panel("b"), Some(px(400.0)))
            .child(DockLayout::tabs().panel("c"), None),
    )
}

/// The same with a left dock of `files`.
/// Files on the left and a terminal at the bottom, both open.
fn with_two_docks() -> DockAreaLayout {
    with_files().with_dock(
        DockPlacement::Bottom,
        DockRegion::new(DockLayout::tabs().panel("terminal")),
    )
}

fn with_files() -> DockAreaLayout {
    two_groups().with_dock(
        DockPlacement::Left,
        DockRegion::new(DockLayout::tabs().panel("files")),
    )
}

#[derive(Clone, PartialEq, Props)]
struct WorkspaceProps {
    layout: DockAreaLayout,
    /// The area's box's width (default: 800, narrower with the window).
    width: Option<f32>,
    /// The area's box's height (default: 600).
    height: Option<f32>,
    /// The area's `compact`.
    compact: Option<bool>,
}

/// A dock area of 800 × 600 at the top left (as narrow as the window when
/// it is narrower, or the props' frame), its tabs 80 × 24 in rows; what
/// each panel's content is laid out at;
/// the app keeps the layout it reports, shows it, the events it heard,
/// and has buttons for the ref's methods.
#[component]
fn Workspace(props: WorkspaceProps) -> impl IntoElement {
    let layout = signal(props.layout.clone());
    let removed = signal(String::from("none"));
    let active = signal(Vec::<String>::new());
    let docks = signal(Vec::<String>::new());
    let sizes = signal(std::collections::BTreeMap::<String, (f32, f32)>::new());
    let (width, height, compact) = (props.width, props.height, props.compact);
    let zoom = signal(String::from("none"));
    let locked = signal(false);
    let area = component_ref::<DockArea>();
    let api = move |f: &dyn Fn(&DockAreaApi)| {
        if let Some(api) = area.api::<DockAreaApi>() {
            f(&api);
        }
    };
    let button = move |id: &str, f: Box<dyn Fn(&DockAreaApi)>| {
        view()
            .test_id(id)
            .w(px(20.0))
            .h(px(20.0))
            .on_press(move || api(&*f))
    };
    view()
        .child(
            view()
                .w(move || match width {
                    Some(w) => px(w),
                    None => window().width.min(px(800.0)),
                })
                .h(px(height.unwrap_or(600.0)))
                .child(
                    dock_area()
                        .layout(move || layout.get())
                        .locked(move || locked.get())
                        .compact(compact)
                        .tab_bar_class("flex-row h-6")
                        .render_tab(|tab: &DockTab| {
                            view()
                                .test_id(&format!("tab-{}", tab.panel))
                                .w(px(80.0))
                                .h(px(24.0))
                                .child(text(format!("Tab {}", tab.panel)))
                        })
                        .render_panel(move |panel: &DockPanel| {
                            let id = panel.id.to_string();
                            // A compact drawer covers the buttons below, as
                            // it would a finger: the files panel has the
                            // docks' buttons of its own, pressed in it.
                            let files_buttons = (id == "files").then(|| {
                                view()
                                    .flex_row()
                                    .child(button(
                                        "files-toggle-left",
                                        Box::new(|a| a.toggle_dock(DockPlacement::Left)),
                                    ))
                                    .child(button(
                                        "files-toggle-bottom",
                                        Box::new(|a| a.toggle_dock(DockPlacement::Bottom)),
                                    ))
                            });
                            view()
                                .flex_1()
                                .child(text(format!("Panel {id}")))
                                .children(files_buttons)
                                .on_layout(move |f: &nsh_core::Bounds<Points>| {
                                    let size = (f.size.width.0.round(), f.size.height.0.round());
                                    sizes.update(|m| {
                                        m.insert(id.clone(), size);
                                    })
                                })
                        })
                        .render_empty(|placement: &DockPlacement| {
                            text(format!("Empty {placement:?}"))
                        })
                        .render_drop_indicator(|_: &DockDropIndicator| {
                            view().test_id("drop-indicator")
                        })
                        .on_layout_change(move |next: &DockAreaLayout| layout.set(next.clone()))
                        .on_panel_remove(move |panel: &PanelId| removed.set(panel.to_string()))
                        .on_dock_open_change(move |event: &DockAreaEvent| {
                            if let DockAreaEvent::DockOpenChange(placement, open) = event {
                                let sign = if *open { "+" } else { "-" };
                                docks.update(|log| log.push(format!("{placement:?}{sign}")));
                            }
                        })
                        .on_panel_active_change(move |event: &DockAreaEvent| {
                            if let DockAreaEvent::PanelActiveChange(panel, on) = event {
                                let sign = if *on { "+" } else { "-" };
                                active.update(|log| log.push(format!("{panel}{sign}")));
                            }
                        })
                        .on_zoom_change(move |panel: &Option<PanelId>| {
                            zoom.set(panel.as_ref().map_or("out".into(), |p| p.to_string()))
                        })
                        .component_ref(&area)
                        .size_full(),
                ),
        )
        .child(text(move || layout_text(&layout.get())))
        .child(text(move || format!("Removed {}", removed.get())))
        .child(text(move || format!("Active {}", active.get().join(" "))))
        .child(text(move || format!("Docks {}", docks.get().join(" "))))
        .child(text(move || {
            let sizes = sizes.get();
            let parts: Vec<String> = sizes
                .iter()
                .map(|(id, (w, h))| format!("{id}={w}x{h}"))
                .collect();
            format!("Sizes {}", parts.join(" "))
        }))
        .child(text(move || format!("Zoom {}", zoom.get())))
        .child(
            view()
                .flex_row()
                .child(button("close-c", Box::new(|a| a.close_panel("c".into()))))
                .child(button("close-a", Box::new(|a| a.close_panel("a".into()))))
                .child(button(
                    "toggle-left",
                    Box::new(|a| a.toggle_dock(DockPlacement::Left)),
                ))
                .child(button(
                    "toggle-bottom",
                    Box::new(|a| a.toggle_dock(DockPlacement::Bottom)),
                ))
                .child(button(
                    "zoom-a",
                    Box::new(|a| {
                        let group = a.group_of("a".into());
                        a.toggle_zoom(group);
                    }),
                ))
                .child(button("unzoom", Box::new(|a| a.toggle_zoom(None))))
                .child(button(
                    "select-tab-9",
                    Box::new(|a| {
                        if let Some(group) = a.group_of("a".into()) {
                            a.select_tab(group, 9);
                        }
                    }),
                ))
                .child(button("remove-x", Box::new(|a| a.remove_panel("x".into()))))
                .child(button(
                    "remove-all",
                    Box::new(|a| {
                        for panel in ["a", "b", "c"] {
                            a.remove_panel(panel.into());
                        }
                    }),
                ))
                .child(
                    view()
                        .test_id("lock")
                        .w(px(20.0))
                        .h(px(20.0))
                        .on_press(move || locked.set(true)),
                ),
        )
}

/// The workspace of `layout` on a desktop's headless surface, `width`
/// wide.
fn start(layout: DockAreaLayout, width: f32) -> Headless {
    start_in(layout, width, None, None)
}

/// The same with the area in a box of `frame`.
fn start_in(
    layout: DockAreaLayout,
    width: f32,
    frame: Option<(f32, f32)>,
    compact: Option<bool>,
) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(width), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Workspace>(move || {
            WorkspaceProps {
                layout: layout.clone(),
                width: frame.map(|f| f.0),
                height: frame.map(|f| f.1),
                compact,
            }
        }))
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("Tab a").unwrap();
    app
}

/// The workspace of `layout`, `width` wide, on a manual clock (time moves
/// only when the test moves it, as `nsh/test`'s `clock: {}`).
fn start_manual(layout: DockAreaLayout, width: f32) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(width), px(900.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Workspace>(move || {
            WorkspaceProps {
                layout: layout.clone(),
                width: None,
                height: None,
                compact: None,
            }
        }))
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("Tab a").unwrap();
    app
}

#[test]
fn a_layout_shows_each_group_s_tabs_and_displayed_panel() {
    let app = start(two_groups(), 1000.0);
    for shown in ["Tab a", "Tab b", "Tab c", "Panel a", "Panel c"] {
        assert!(app.shows(shown), "{shown} shows");
    }
    // The other panel of a group is placed, hidden.
    assert!(!app.shows("Panel b"));
    assert_eq!(app.screen().count("role:tab").unwrap(), 3);
    assert_eq!(app.screen().count("role:tablist").unwrap(), 2);
}

/// The panel tab `tab` (`role:tab[<name>]`) controls, which must be a
/// tab panel.
fn controlled_panel(app: &Headless, tab: &str) -> nsh_core::NodeId {
    let screen = app.screen();
    let panel = screen
        .accessibility_controls(&format!("role:tab[{tab}]"))
        .unwrap()
        .unwrap_or_else(|| panic!("{tab} controls a view"));
    let panels = (0..screen.count("role:tabpanel").unwrap())
        .map(|n| screen.id(&format!("role:tabpanel >> nth={n}")).unwrap())
        .collect::<Vec<_>>();
    assert!(panels.contains(&panel), "{tab} controls a tab panel");
    panel
}

/// Whether view `panel` holds the text `text`.
fn holds(app: &Headless, panel: nsh_core::NodeId, text: &str) -> bool {
    app.screen()
        .id(&format!("view:{panel} >> text:{text}"))
        .is_ok()
}

/// As WAI-ARIA's tabs pattern: each group's content frame is a tab panel
/// holding the displayed panel, and every tab of the group names it as
/// the element it controls.
#[test]
fn each_group_s_tabs_control_its_tab_panel() {
    let mut app = start(two_groups(), 1000.0);
    assert_eq!(app.screen().count("role:tabpanel").unwrap(), 2);
    let (a, b, c) = (
        controlled_panel(&app, "Tab a"),
        controlled_panel(&app, "Tab b"),
        controlled_panel(&app, "Tab c"),
    );
    assert_eq!(a, b, "the tabs of a group control one panel");
    assert_ne!(a, c, "another group's tabs control its own");
    assert!(holds(&app, a, "Panel a"));
    assert!(holds(&app, c, "Panel c"));
    // Selecting another tab shows its panel in the same tab panel.
    app.press("id:tab-b").unwrap();
    app.wait_for("Panel b").unwrap();
    assert!(holds(&app, a, "Panel b"));
    assert_eq!(controlled_panel(&app, "Tab a"), a);
}

#[test]
fn a_press_on_a_tab_selects_it() {
    let mut app = start(two_groups(), 1000.0);
    app.press("id:tab-b").unwrap();
    app.wait_for("Layout h([a *b]:400 [*c])").unwrap();
    app.wait_for("Panel b").unwrap();
    assert!(!app.shows("Panel a"));
}

#[test]
fn closing_a_panel_removes_it_unless_it_is_the_last_of_its_group_alone() {
    let mut app = start(two_groups(), 1000.0);
    app.press("id:close-c").unwrap();
    app.wait_for("Layout h([*a b]:400)").unwrap();
    app.wait_for("Removed c").unwrap();
    // `a b` is alone now: closing `a` leaves `b`.
    app.press("id:close-a").unwrap();
    app.wait_for("Layout h([*b]:400)").unwrap();
    app.wait_for("Removed a").unwrap();
    // `b` is the last panel: it stays.
    app.press("id:tab-b").unwrap();
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    assert!(app.shows("Layout h([*b]:400)"));
}

#[test]
fn dragging_a_tab_to_the_edge_of_a_group_splits_it() {
    let mut app = start(two_groups(), 1000.0);
    // From the middle of tab a (40, 12) to the right of c's content.
    app.drag(
        "id:tab-a",
        point(px(720.0), px(288.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h([*b]:400 [*c] [*a])").unwrap();
    // Moved, not removed.
    assert!(app.shows("Removed none"));
    assert!(app.shows("Panel a"));
}

#[test]
fn dragging_a_tab_into_the_middle_of_a_group_merges_it() {
    let mut app = start(two_groups(), 1000.0);
    app.drag(
        "id:tab-a",
        point(px(560.0), px(288.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h([*b]:400 [c *a])").unwrap();
}

#[test]
fn dragging_a_tab_onto_a_tab_bar_inserts_it_at_the_slot() {
    let mut app = start(two_groups(), 1000.0);
    // Past the middle of c's tab (440): after it.
    app.drag(
        "id:tab-a",
        point(px(450.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h([*b]:400 [c *a])").unwrap();
    // Before it.
    app.drag(
        "id:tab-b",
        point(px(380.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h([*b c a])").unwrap();
}

/// Whether the screen shows a view of `bounds` (the insertion line has no
/// test id: it is the area's own).
fn shows_frame(screen: &nsh_testing::Screen, bounds: nsh_core::Bounds<Points>) -> bool {
    screen
        .layout_nodes()
        .iter()
        .any(|node| node.bounds == bounds && !node.hidden)
}

/// Whether the screen shows the drop indicator the app renders.
fn shows_indicator(screen: &nsh_testing::Screen) -> bool {
    screen
        .layout_nodes()
        .iter()
        .any(|node| node.test_id.as_deref() == Some("drop-indicator"))
}

/// A line 2 wide and 24 tall (a tab bar's height) at `x`, on the bars'
/// top at `y`.
fn line_frame(x: f32, y: f32) -> nsh_core::Bounds<Points> {
    nsh_core::Bounds {
        origin: point(px(x), px(y)),
        size: Size::new(px(2.0), px(24.0)),
    }
}

#[test]
fn a_drag_along_a_tab_bar_shows_the_insertion_line_and_not_the_indicator() {
    let mut app = start(two_groups(), 1000.0);
    // Past the middle of c's tab (400 to 480): after it, the line centered
    // on its end.
    app.drag_and_hold(
        "id:tab-a",
        point(px(450.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_until(
        "the line after c",
        std::time::Duration::from_secs(5),
        |screen| shows_frame(screen, line_frame(479.0, 0.0)),
    )
    .unwrap();
    assert!(!shows_indicator(app.screen()));
    app.drop_held().unwrap();
    app.wait_for("Layout h([*b]:400 [c *a])").unwrap();
    assert!(!shows_frame(app.screen(), line_frame(479.0, 0.0)));
    // b (alone now, its tab 0 to 80) before c: the line at c's start
    // (400), centered on it unless the bar starts there.
    app.drag_and_hold(
        "id:tab-b",
        point(px(380.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_until(
        "the line before c",
        std::time::Duration::from_secs(5),
        |screen| {
            screen.layout_nodes().iter().any(|node| {
                node.bounds.size == Size::new(px(2.0), px(24.0))
                    && (px(399.0)..=px(400.0)).contains(&node.bounds.origin.x)
            })
        },
    )
    .unwrap();
    assert!(!shows_indicator(app.screen()));
    app.drop_held().unwrap();
    app.wait_for("Layout h([*b c a])").unwrap();
}

/// Whether the screen shows any insertion line across a row of tabs.
fn shows_a_line(screen: &nsh_testing::Screen) -> bool {
    screen
        .layout_nodes()
        .iter()
        .any(|node| node.bounds.size == Size::new(px(2.0), px(24.0)) && !node.hidden)
}

#[test]
fn a_tab_held_over_its_own_slot_shows_no_line_and_moves_nothing() {
    // a b c d, tabs 80 wide from 0: b's own slot is between a (center 40)
    // and c (center 200).
    let layout = DockAreaLayout::new(
        DockLayout::tabs()
            .panel("a")
            .panel("b")
            .panel("c")
            .panel("d"),
    );
    let mut app = start(layout, 1000.0);
    app.wait_for("Layout [*a b c d]").unwrap();
    // Just past the drag threshold, still over b itself.
    app.drag_and_hold("id:tab-b", point(px(12.0), px(0.0)), DragOptions::default())
        .unwrap();
    app.settle();
    assert!(!shows_a_line(app.screen()));
    assert!(!shows_indicator(app.screen()));
    app.drop_held().unwrap();
    app.settle();
    assert!(app.screen().texts().contains(&"Layout [*a b c d]"));
    // Past c's center: the line between c and d (at 240), then a drop
    // moves b there.
    app.drag_and_hold(
        "id:tab-b",
        point(px(100.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_until(
        "the line between c and d",
        std::time::Duration::from_secs(5),
        |screen| shows_frame(screen, line_frame(239.0, 0.0)),
    )
    .unwrap();
    app.drop_held().unwrap();
    app.wait_for("Layout h([a c *b d])").unwrap();
    // Back over its old place, now c's: before c, a real move.
    app.drag_and_hold(
        "id:tab-b",
        point(px(-80.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_until(
        "the line between a and c",
        std::time::Duration::from_secs(5),
        shows_a_line,
    )
    .unwrap();
    app.drop_held().unwrap();
    app.wait_for("Layout h([a *b c d])").unwrap();
    // The last tab over its own place, and the first.
    for tab in ["id:tab-d", "id:tab-a"] {
        app.drag_and_hold(tab, point(px(12.0), px(0.0)), DragOptions::default())
            .unwrap();
        app.settle();
        assert!(!shows_a_line(app.screen()), "{tab}");
        app.drop_held().unwrap();
    }
    app.settle();
    assert!(app.screen().texts().contains(&"Layout h([a *b c d])"));
}

#[test]
fn a_drag_over_a_group_s_content_shows_the_indicator_and_no_line() {
    let mut app = start(two_groups(), 1000.0);
    app.drag_and_hold(
        "id:tab-a",
        point(px(560.0), px(288.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_until(
        "the indicator over c",
        std::time::Duration::from_secs(5),
        shows_indicator,
    )
    .unwrap();
    let lines = app
        .screen()
        .layout_nodes()
        .iter()
        .filter(|node| node.bounds.size == Size::new(px(2.0), px(24.0)))
        .count();
    assert_eq!(lines, 0);
    app.drop_held().unwrap();
    app.wait_for("Layout h([*b]:400 [c *a])").unwrap();
}

#[test]
fn at_compact_width_a_drag_along_the_strip_shows_the_insertion_line() {
    let mut app = start(two_groups(), 400.0);
    let a = frame_of(&app, "tab-a");
    // c (160 to 240) before a: the line at a's start (centered on it
    // unless the strip starts there).
    app.drag_and_hold(
        "id:tab-c",
        point(px(-170.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_until(
        "the line before a",
        std::time::Duration::from_secs(5),
        |screen| {
            screen.layout_nodes().iter().any(|node| {
                (a.origin.x - px(1.0)..=a.origin.x).contains(&node.bounds.origin.x)
                    && node.bounds.size.width == px(2.0)
                    && node.bounds.size.height > px(0.0)
            })
        },
    )
    .unwrap();
    assert!(!shows_indicator(app.screen()));
    app.drop_held().unwrap();
    app.wait_for("Layout h([*c a b]:400)").unwrap();
}

#[test]
fn a_locked_area_moves_nothing() {
    let mut app = start(two_groups(), 1000.0);
    app.press("id:lock").unwrap();
    app.drag(
        "id:tab-a",
        point(px(560.0), px(288.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait(std::time::Duration::from_millis(200)).unwrap();
    assert!(app.shows("Layout h([*a b]:400 [*c])"));
    // Its split's boundary is still a handle the user resizes it by (only
    // `SplitView`'s columns have none).
    assert_eq!(app.screen().count("role:adjustable").unwrap(), 1);
    app.press("id:close-c").unwrap();
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    assert!(app.shows("Removed none"));
}

#[test]
fn dragging_a_split_s_handle_resizes_it() {
    let mut app = start(two_groups(), 1000.0);
    app.drag(
        "role:adjustable",
        point(px(100.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h([*a b]:500 [*c]:300)").unwrap();
}

#[test]
fn a_dock_opens_and_closes_and_keeps_its_panels() {
    let mut app = start(with_files(), 1000.0);
    app.wait_for("Panel files").unwrap();
    app.press("id:toggle-left").unwrap();
    app.wait_for("Layout h([*a b]:400 [*c]) left [*files] closed 200")
        .unwrap();
    app.wait_for_gone("Panel files", std::time::Duration::from_secs(5))
        .unwrap();
    app.press("id:toggle-left").unwrap();
    app.wait_for("Layout h([*a b]:400 [*c]) left [*files] open 200")
        .unwrap();
    app.wait_for("Panel files").unwrap();
}

/// A method naming a tab or panel the layout does not have runs at the
/// commit, so it cannot throw: it leaves the layout as it is (and logs).
#[test]
fn a_method_naming_what_the_layout_lacks_changes_nothing() {
    let mut app = start(two_groups(), 1000.0);
    app.press("id:select-tab-9").unwrap();
    app.press("id:remove-x").unwrap();
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    assert!(app.shows("Layout h([*a b]:400 [*c])"));
    assert!(app.shows("Removed none"));
    assert!(app.shows("Panel a"));
}

#[test]
fn a_zoomed_group_fills_the_area() {
    let mut app = start(two_groups(), 1000.0);
    app.press("id:zoom-a").unwrap();
    app.wait_for("Zoom a").unwrap();
    app.wait_for_gone("Tab c", std::time::Duration::from_secs(5))
        .unwrap();
    assert!(app.shows("Panel a"));
    app.press("id:unzoom").unwrap();
    app.wait_for("Zoom out").unwrap();
    app.wait_for("Tab c").unwrap();
    assert!(app.shows("Panel a"));
}

#[test]
fn at_compact_width_the_center_shows_one_group_with_every_tab() {
    let mut app = start(with_files(), 400.0);
    for shown in ["Tab a", "Tab b", "Tab c", "Panel a"] {
        assert!(app.shows(shown), "{shown} shows");
    }
    assert!(!app.shows("Panel c"));
    // The left dock is open in the layout, and presented only when asked:
    // the drawer is the compact presentation's, the layout stays.
    assert!(!app.shows("Panel files"));
    // Told so against the layout's `open`.
    app.wait_for("Docks Left-").unwrap();
    app.press("id:toggle-left").unwrap();
    app.wait_for("Panel files").unwrap();
    app.wait_for("Docks Left- Left+").unwrap();
    // The layout as the app wrote it (no size given): nothing reported.
    assert!(app.shows("Layout h([*a b]:400 [*c]) left [*files] open 0"));
    app.press("id:files-toggle-left").unwrap();
    app.wait_for_gone("Panel files", std::time::Duration::from_secs(5))
        .unwrap();
    app.wait_for("Docks Left- Left+ Left-").unwrap();
    // The layout as the app wrote it: no size given, none reported.
    assert!(app.shows("Layout h([*a b]:400 [*c]) left [*files] open 0"));
    // A tab of the other group shows that group.
    app.press("id:tab-c").unwrap();
    app.wait_for("Panel c").unwrap();
    assert!(!app.shows("Panel a"));
}

#[test]
fn at_compact_width_one_dock_is_presented_at_a_time() {
    let mut app = start(with_two_docks(), 400.0);
    assert!(!app.shows("Panel files"));
    assert!(!app.shows("Panel terminal"));
    app.press("id:toggle-left").unwrap();
    app.wait_for("Panel files").unwrap();
    // Presenting the bottom dock dismisses the drawer.
    app.press("id:files-toggle-bottom").unwrap();
    app.wait_for("Panel terminal").unwrap();
    app.wait_for_gone("Panel files", std::time::Duration::from_secs(5))
        .unwrap();
    app.wait_for("Docks Left- Bottom- Left+ Left- Bottom+")
        .unwrap();
}

#[test]
fn a_window_narrowed_and_widened_again_shows_the_layout_s_docks() {
    let mut app = start(with_files(), 1000.0);
    app.wait_for("Panel files").unwrap();
    // Compact: nothing presented, the layout untouched.
    app.set_viewport(Size::new(px(400.0), px(900.0))).unwrap();
    app.wait_for_gone("Panel files", std::time::Duration::from_secs(5))
        .unwrap();
    app.wait_for("Docks Left-").unwrap();
    // The layout as the app wrote it: no size given, none reported.
    assert!(app.shows("Layout h([*a b]:400 [*c]) left [*files] open 0"));
    // Wide again: the dock shows as the layout says.
    app.set_viewport(Size::new(px(1000.0), px(900.0))).unwrap();
    app.wait_for("Panel files").unwrap();
    app.wait_for("Docks Left- Left+").unwrap();
}

#[test]
fn an_area_compact_from_the_start_reports_its_docks_as_it_widens_and_narrows() {
    let mut app = start(with_two_docks(), 400.0);
    // Compact: nothing presented, told against the layout's `open`.
    app.wait_for("Docks Left- Bottom-").unwrap();
    // Wide: both docks show as the layout says, and are told so.
    app.set_viewport(Size::new(px(1000.0), px(900.0))).unwrap();
    app.wait_for("Panel files").unwrap();
    app.wait_for("Panel terminal").unwrap();
    app.wait_for("Docks Left- Bottom- Left+ Bottom+").unwrap();
    // Narrow again: both hidden, each told once.
    app.set_viewport(Size::new(px(400.0), px(900.0))).unwrap();
    app.wait_for_gone("Panel files", std::time::Duration::from_secs(5))
        .unwrap();
    app.wait_for("Docks Left- Bottom- Left+ Bottom+ Left- Bottom-")
        .unwrap();
    // The layout as the app wrote it: compact never changed its `open`.
    assert!(app.shows("Layout h([*a b]:400 [*c]) left [*files] open 0 bottom [*terminal] open 0"));
}

#[test]
fn a_panel_hears_each_change_of_being_displayed() {
    let mut app = start(two_groups(), 1000.0);
    app.wait_for("Active a+ c+").unwrap();
    app.press("id:tab-b").unwrap();
    app.wait_for("Active a+ c+ a- b+").unwrap();
}

#[test]
fn a_tab_dragged_into_a_dock_moves_there() {
    let mut app = start(with_files(), 1000.0);
    // The dock is 200 wide: c's tab is at 600 to 680.
    app.drag(
        "id:tab-c",
        point(px(-540.0), px(288.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h([*a b]:400) left [files *c] open 200")
        .unwrap();
    assert!(app.shows("Removed none"));
    assert!(app.shows("Panel c"));
}

#[test]
fn dragging_a_dock_s_handle_resizes_it_and_past_its_minimum_closes_it() {
    let mut app = start(with_files(), 1000.0);
    // The dock's handle comes first, then the split's.
    app.drag(
        "role:adjustable >> nth=0",
        point(px(50.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h([*a b]:400 [*c]) left [*files] open 250")
        .unwrap();
    // Not below its minimum, 100.
    app.drag(
        "role:adjustable >> nth=0",
        point(px(-180.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h([*a b]:400 [*c]) left [*files] open 100")
        .unwrap();
    // Nearer closed than its minimum: it closes and keeps its size.
    app.drag(
        "role:adjustable >> nth=0",
        point(px(-60.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h([*a b]:400 [*c]) left [*files] closed 100")
        .unwrap();
}

#[test]
fn at_compact_width_a_drag_reorders_the_tabs() {
    let mut app = start(two_groups(), 400.0);
    // The strip lists a, b and c, 80 wide each: c before a.
    app.drag(
        "id:tab-c",
        point(px(-170.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h([*c a b]:400)").unwrap();
    assert!(app.shows("Panel c"));
}

#[test]
fn an_empty_center_shows_what_the_app_renders_for_it() {
    let mut app = start(two_groups(), 1000.0);
    assert!(!app.shows("Empty Center"));
    app.press("id:remove-all").unwrap();
    app.wait_for("Empty Center").unwrap();
    app.wait_for("Layout h()").unwrap();
}

/// The sizes the panels' content was laid out at, from `Sizes …`.
fn sizes(app: &Headless) -> std::collections::BTreeMap<String, (f32, f32)> {
    let line = app
        .screen()
        .texts()
        .into_iter()
        .find(|t| t.starts_with("Sizes"))
        .unwrap_or_default()
        .to_owned();
    line.split_whitespace()
        .skip(1)
        .filter_map(|part| {
            let (id, size) = part.split_once('=')?;
            let (w, h) = size.split_once('x')?;
            Some((id.to_owned(), (w.parse().ok()?, h.parse().ok()?)))
        })
        .collect()
}

#[test]
fn an_area_smaller_than_its_layout_stays_within_its_bounds() {
    // Docks of 200 on the left and at the bottom, in a box of 345 × 385
    // in a wide window (the full presentation: `compact` off).
    let mut app = start_in(with_two_docks(), 1000.0, Some((345.0, 385.0)), Some(false));
    app.wait_for("Panel terminal").unwrap();
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    let sizes = sizes(&app);
    let (files, a, c, terminal) = (sizes["files"], sizes["a"], sizes["c"], sizes["terminal"]);
    for (id, (w, h)) in [("files", files), ("a", a), ("c", c), ("terminal", terminal)] {
        assert!(w > 0.0 && h > 0.0, "{id} is laid out: {sizes:?}");
    }
    // Side by side: the dock and the two groups within 345.
    assert!(files.0 + a.0 + c.0 <= 345.0, "{sizes:?}");
    // Stacked: a group over the bottom dock, two tab bars of 24, within 385.
    assert!(a.1 + terminal.1 + 48.0 <= 385.0, "{sizes:?}");
    assert!(files.1 + 24.0 <= 385.0, "{sizes:?}");
}

#[test]
fn a_narrow_area_in_a_wide_window_is_compact() {
    let app = start_in(two_groups(), 1000.0, Some((345.0, 385.0)), None);
    // One tab bar listing every center panel, one group shown.
    assert_eq!(app.screen().count("role:tablist").unwrap(), 1);
    assert!(app.shows("Tab c"));
    assert!(app.shows("Panel a"));
    assert!(!app.shows("Panel c"));
    // Its tabs, every group's, control the one tab panel.
    assert_eq!(app.screen().count("role:tabpanel").unwrap(), 1);
    let panel = controlled_panel(&app, "Tab a");
    assert_eq!(controlled_panel(&app, "Tab c"), panel);
    assert!(holds(&app, panel, "Panel a"));
}

#[test]
fn a_compact_drawer_is_dismissed_on_a_manual_clock() {
    // Its slide-out ends it, not a timer of the app's clock.
    let mut app = start_manual(with_files(), 400.0);
    app.press("id:toggle-left").unwrap();
    app.wait_for("Panel files").unwrap();
    app.press("id:files-toggle-left").unwrap();
    app.wait_for_gone("Panel files", std::time::Duration::from_secs(5))
        .unwrap();
    app.wait_for("Docks Left- Left+ Left-").unwrap();
}

#[test]
fn a_terminals_compact_sheet_gives_its_panel_the_sheets_rows() {
    // A terminal sizes a box that holds content by its content: the
    // bottom dock's sheet keeps its own height there, so the panel in it
    // fills the rows under its tab bar, not none.
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Workspace>(move || {
            WorkspaceProps {
                layout: with_two_docks(),
                width: None,
                height: None,
                compact: Some(true),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Terminal;
    config.environment.cell = Some(Size::new(px(8.0), px(21.0)));
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("Tab a").unwrap();
    app.press("id:toggle-bottom").unwrap();
    app.wait_for("Panel terminal").unwrap();
    app.wait(std::time::Duration::from_millis(500)).unwrap();
    let sizes = app
        .screen()
        .texts()
        .into_iter()
        .find(|t| t.starts_with("Sizes "))
        .map(str::to_owned)
        .unwrap();
    let height: f32 = sizes
        .split(' ')
        .find_map(|part| part.strip_prefix("terminal="))
        .and_then(|size| size.split('x').nth(1))
        .and_then(|h| h.parse().ok())
        .unwrap_or_else(|| panic!("no terminal panel: {sizes}"));
    // The sheet is the dock's 200pt, its tab bar one row of it.
    assert!(height >= 6.0 * 21.0, "{sizes}");
}

/// The workspace of `layout` on a phone-width browser page (the web in the
/// phone idiom), driven by a mouse or a finger.
fn start_web_phone(layout: DockAreaLayout) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Workspace>(move || {
            WorkspaceProps {
                layout: layout.clone(),
                width: None,
                height: None,
                compact: None,
            }
        }))
    };
    config.environment.os = Os::Web;
    config.environment.idiom = Idiom::Phone;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("Tab a").unwrap();
    app
}

#[test]
fn a_finger_s_drag_waits_for_a_long_press_and_a_pointer_s_does_not() {
    let mut app = start_web_phone(two_groups());
    // A finger: no hover before it, so the swipe drags nothing.
    app.drag(
        "id:tab-c",
        point(px(-170.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait(std::time::Duration::from_millis(200)).unwrap();
    assert!(app.shows("Layout h([*a b]:400 [*c])"));
    // A mouse hovers the tab before it presses it: it drags at once.
    app.hover("id:tab-c").unwrap();
    app.drag(
        "id:tab-c",
        point(px(-170.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h([*c a b]:400)").unwrap();
}

/// The compact bottom sheet rides above the software keyboard, and a dock
/// taller than the room the keyboard leaves is held below the status bar,
/// as `Sheet` holds a bottom sheet, so its content stays on the screen.
#[test]
fn a_compact_bottom_dock_lifted_by_the_keyboard_stays_below_the_status_bar() {
    let mut terminal = DockRegion::new(DockLayout::tabs().panel("terminal"));
    terminal.size = Some(px(600.0));
    let layout = two_groups().with_dock(DockPlacement::Bottom, terminal);
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Workspace>(move || {
            WorkspaceProps {
                layout: layout.clone(),
                width: None,
                height: None,
                compact: Some(true),
            }
        }))
    };
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Phone;
    config.environment.safe_area.top = px(47.0);
    config.environment.safe_area.bottom = px(34.0);
    let mut app = Headless::start(config).expect("the engine starts");
    app.first_render().unwrap();
    app.run_for(std::time::Duration::from_millis(400)).unwrap();
    app.press("id:toggle-bottom").unwrap();
    app.run_for(std::time::Duration::from_millis(600)).unwrap();
    app.wait_for("Panel terminal").unwrap();
    app.set_environment("keyboard", |e| {
        e.keyboard_height = px(336.0);
        e.keyboard_duration = 250.0;
    })
    .unwrap();
    app.run_for(std::time::Duration::from_millis(400)).unwrap();
    let nodes = app.screen().layout_nodes();
    let label = nodes
        .iter()
        .find(|n| {
            n.text
                .as_ref()
                .is_some_and(|t| t.text.text == "Panel terminal")
        })
        .expect("the terminal panel's text")
        .bounds;
    assert!(
        label.origin.y >= px(47.0),
        "the drawer's content below the status bar: {label:?}"
    );
    assert!(
        label.bottom() <= px(844.0 - 336.0),
        "the drawer's content above the keyboard: {label:?}"
    );
}

/// Eight panels in one group, their tabs 80 wide, in an area 300 wide: the
/// tabs do not fit. A press on `show-h` displays the last panel.
#[component]
fn Strip() -> impl IntoElement {
    let area = component_ref::<DockArea>();
    let mut tabs = DockLayout::tabs();
    for panel in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        tabs = tabs.panel(panel);
    }
    view()
        .child(
            view()
                .test_id("show-h")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = area.api::<DockAreaApi>() {
                        api.select_panel("h".into());
                    }
                }),
        )
        .child(
            view().w(px(300.0)).h(px(200.0)).child(
                dock_area()
                    .default_layout(DockAreaLayout::new(tabs))
                    .compact(false)
                    .tab_bar_class("flex-row h-6")
                    .render_tab(|tab: &DockTab| {
                        view()
                            .test_id(&format!("tab-{}", tab.panel))
                            .w(px(80.0))
                            .h(px(24.0))
                            .child(text(format!("Tab {}", tab.panel)))
                    })
                    .component_ref(&area)
                    .size_full(),
            ),
        )
}

/// The frame of the view of test id `id`, as it is on screen.
fn frame_of(app: &Headless, id: &str) -> nsh_core::Bounds<Points> {
    app.screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some(id))
        .expect("the view")
        .bounds
}

#[test]
fn tabs_that_do_not_fit_scroll_in_their_bar_and_the_displayed_one_comes_into_view() {
    let mut config = EngineConfig {
        viewport: Size::new(px(1000.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Strip>())
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("Tab a").unwrap();

    // A scroll view as wide as the bar holds the tabs, at their own width:
    // the last one is past the bar's end, in the scroll view.
    let strips: Vec<_> = app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter(|node| node.kind == ViewKind::Scroll)
        .map(|node| node.bounds)
        .collect();
    assert_eq!(strips.len(), 1);
    assert_eq!(strips[0].size.width, px(300.0));
    assert_eq!(frame_of(&app, "tab-a").size.width, px(80.0));
    assert_eq!(frame_of(&app, "tab-h").origin.x, px(560.0));
    // The panel the ref displays: its tab comes into view, by as little as
    // shows it (its end at the bar's).
    app.press("id:show-h").unwrap();
    app.wait_until(
        "the displayed tab in view",
        std::time::Duration::from_secs(5),
        |screen| {
            screen
                .layout_nodes()
                .iter()
                .find(|node| node.test_id.as_deref() == Some("tab-h"))
                .is_some_and(|tab| tab.bounds.origin.x == px(220.0))
        },
    )
    .unwrap();
}

/// An area of `layout` whose split handles show their place, axis and
/// state.
#[derive(Clone, PartialEq, Props)]
struct GripsProps {
    layout: DockAreaLayout,
}

#[component]
fn Grips(props: GripsProps) -> impl IntoElement {
    view().w(px(800.0)).h(px(600.0)).child(
        dock_area()
            .default_layout(props.layout.clone())
            .compact(false)
            .render_tab(|tab: &DockTab| text(format!("Tab {}", tab.panel)))
            .render_handle(|handle: &nsh_base::ResizeHandleContext| {
                text(format!(
                    "Grip {} {:?} {:?}",
                    handle.index, handle.axis, handle.state
                ))
            })
            .size_full(),
    )
}

fn start_grips(layout: DockAreaLayout) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(1000.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Grips>(move || {
            GripsProps {
                layout: layout.clone(),
            }
        }))
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("Tab a").unwrap();
    app
}

#[test]
fn a_split_s_handles_show_what_render_handle_draws() {
    // One boundary between the two groups: its handle draws the grip.
    let mut app = start_grips(two_groups());
    app.wait_for("Grip 0 Horizontal Idle").unwrap();
    assert_eq!(app.screen().count("text:Grip 0 Horizontal Idle"), Ok(1));
    // The band still resizes the split.
    app.drag(
        "role:adjustable",
        point(px(100.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Grip 0 Horizontal Idle").unwrap();

    // The docks' handles keep their own indicator: still one grip, the
    // split's.
    let mut app = start_grips(with_two_docks());
    app.wait_for("Grip 0 Horizontal Idle").unwrap();
    let grips = app
        .screen()
        .texts()
        .into_iter()
        .filter(|text| text.starts_with("Grip "))
        .count();
    assert_eq!(grips, 1, "the docks' edges draw no grip");
}

/// An area of `layout` whose tab bars end with the toolbar of their
/// displayed tab.
#[derive(Clone, PartialEq, Props)]
struct ToolbarProps {
    layout: DockAreaLayout,
    compact: bool,
}

#[component]
fn Toolbar(props: ToolbarProps) -> impl IntoElement {
    view().w(px(800.0)).h(px(600.0)).child(
        dock_area()
            .default_layout(props.layout.clone())
            .compact(props.compact)
            .tab_bar_class("flex-row h-6")
            .render_tab(|tab: &DockTab| {
                view()
                    .test_id(&format!("tab-{}", tab.panel))
                    .w(px(60.0))
                    .h(px(24.0))
                    .child(text(format!("Tab {}", tab.panel)))
            })
            .render_toolbar(|tab: &DockTab| {
                view()
                    .test_id(&format!("toolbar-{}", tab.panel))
                    .flex_1()
                    .child(text(format!("Toolbar {} of {}", tab.panel, tab.index)))
            })
            .render_tab_bar_prefix(|tab: &DockTab| text(format!("Prefix {}", tab.panel)))
            .size_full(),
    )
}

fn start_toolbar(layout: DockAreaLayout, compact: bool) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(1000.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Toolbar>(move || {
            ToolbarProps {
                layout: layout.clone(),
                compact,
            }
        }))
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("Tab a").unwrap();
    app
}

/// The bounds of the view with test ID `id`.
fn test_bounds(app: &Headless, id: &str) -> nsh_core::Bounds<Points> {
    app.screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some(id))
        .unwrap_or_else(|| panic!("no view `{id}`"))
        .bounds
}

#[test]
fn a_toolbar_takes_the_room_its_tabs_leave_in_the_bar() {
    // A toolbar that fills (`flex-1`) runs from the group's last tab to
    // the end of its bar: a line under it, or buttons at its end, reach
    // the bar's end.
    let app = start_toolbar(two_groups(), false);
    let right = |b: nsh_core::Bounds<Points>| b.origin.x.0 + b.size.width.0;
    let (last, toolbar) = (test_bounds(&app, "tab-b"), test_bounds(&app, "toolbar-a"));
    assert!(
        (toolbar.origin.x.0 - right(last)).abs() <= 0.5,
        "toolbar {toolbar:?} after {last:?}"
    );
    let next = test_bounds(&app, "tab-c");
    assert!(
        right(toolbar) > next.origin.x.0 - 80.0,
        "toolbar {toolbar:?} reaches the bar's end before {next:?}"
    );
    assert!(
        right(toolbar) <= next.origin.x.0,
        "toolbar {toolbar:?} stays in its bar, before {next:?}"
    );
    let other = test_bounds(&app, "toolbar-c");
    assert!(
        (right(other) - 800.0).abs() <= 0.5,
        "the right group's toolbar {other:?} reaches the area's end"
    );
}

/// A narrow area with more tabs than its bar fits, ending with a fixed
/// toolbar at the bar's end (`ml-auto`), as in #4088.
#[component]
fn NarrowToolbar() -> impl IntoElement {
    let panels = ["a", "b", "c", "d", "e", "f"];
    let mut tabs = DockLayout::tabs();
    for p in panels {
        tabs = tabs.panel(p);
    }
    view().w(px(300.0)).h(px(200.0)).child(
        dock_area()
            .default_layout(DockAreaLayout::new(tabs))
            .tab_bar_class("flex-row h-9 items-center")
            .render_tab(|tab: &DockTab| {
                view()
                    .test_id(&format!("tab-{}", tab.panel))
                    .px(px(16.0))
                    .child(text(format!("Long Tab Name {}", tab.panel)))
            })
            .render_toolbar(|_: &DockTab| {
                view()
                    .test_id("toolbar")
                    .ml(nsh_core::prelude::auto())
                    .flex_shrink_0()
                    .flex_row()
                    .items_center()
                    .px(px(8.0))
                    .child(view().test_id("tools").child(text("Find")))
                    .child(text("More"))
            })
            .size_full(),
    )
}

#[test]
fn a_toolbar_keeps_its_width_when_the_tabs_overflow() {
    // Six long tabs do not fit a 300pt bar: the tabs scroll and the
    // toolbar keeps its width at the bar's end, its slot not collapsing
    // to nothing with the toolbar drawn over the last tabs (#4088).
    let mut config = EngineConfig {
        viewport: Size::new(px(1000.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<NarrowToolbar>())
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("Long Tab Name a").unwrap();
    let nodes = app.screen().layout_nodes();
    let toolbar = nodes
        .iter()
        .find(|n| n.test_id.as_deref() == Some("toolbar"))
        .expect("the toolbar");
    // The view the toolbar is rendered in: the slot the bar gives it.
    let slot = nodes
        .iter()
        .find(|n| n.id == toolbar.parent)
        .unwrap()
        .bounds;
    let strip = nodes
        .iter()
        .find(|n| n.scroll.is_some() && n.bounds.origin.y.0 < 36.0)
        .expect("the tab strip")
        .bounds;
    let toolbar = toolbar.bounds;
    assert!(
        slot.size.width.0 >= toolbar.size.width.0 - 0.5,
        "slot {slot:?} holds the toolbar {toolbar:?}"
    );
    assert!(
        (toolbar.origin.x.0 + toolbar.size.width.0 - 300.0).abs() <= 0.5,
        "toolbar {toolbar:?} ends the bar"
    );
    assert!(
        strip.origin.x.0 + strip.size.width.0 <= toolbar.origin.x.0 + 0.5,
        "the tabs {strip:?} end before the toolbar {toolbar:?}"
    );
}

#[test]
fn a_tab_bar_ends_with_the_toolbar_of_its_displayed_tab() {
    // Each group's bar ends with its displayed tab's toolbar, in the
    // center and in a dock.
    let mut app = start_toolbar(with_files(), false);
    app.wait_for("Toolbar a of 0").unwrap();
    app.wait_for("Toolbar c of 0").unwrap();
    app.wait_for("Toolbar files of 0").unwrap();
    // And starts with its displayed tab's prefix, before the tabs.
    app.wait_for("Prefix a").unwrap();
    app.wait_for("Prefix c").unwrap();
    app.wait_for("Prefix files").unwrap();
    // It follows the group: another tab displayed.
    app.press("id:tab-b").unwrap();
    app.wait_for("Toolbar b of 1").unwrap();
    app.wait_for("Prefix b").unwrap();
    assert_eq!(app.screen().count("text:Prefix a"), Ok(0));
    assert_eq!(app.screen().count("text:Toolbar a of 0"), Ok(0));
    app.wait_for("Toolbar c of 0").unwrap();

    // Compact: one bar with every center panel's tab, ending with the
    // shown tab's toolbar.
    let mut app = start_toolbar(two_groups(), true);
    app.wait_for("Toolbar a of 0").unwrap();
    assert_eq!(app.screen().count("text:Toolbar c of 0"), Ok(0));
    app.press("id:tab-c").unwrap();
    app.wait_for("Toolbar c of 0").unwrap();
    assert_eq!(app.screen().count("text:Toolbar a of 0"), Ok(0));
}
