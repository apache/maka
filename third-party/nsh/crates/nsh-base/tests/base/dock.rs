//! `DockArea`: a layout renders as splits of tab groups and docks; a press
//! on a tab selects it, a drag of a tab moves it (into a group, beside
//! it, into a tab bar), a split's handle resizes it and shows what
//! `render_handle` draws, and the ref's methods
//! close panels, toggle docks and zoom; a bar's tabs that do not fit
//! scroll and the displayed one comes into view; `render_toolbar`
//! draws the toolbar of a group's displayed tab; `panels` keeps a panel from
//! closing, zooming or showing; a locked area moves nothing, and
//! at compact width the center shows one group with every panel's tab.
//! The app controls the layout: what it shows is what the area reported.

use nsh_base::dock::{
    DockArea, DockAreaApi, DockAreaEvent, DockAreaLayout, DockDropIndicator, DockLayout, DockNode,
    DockPanel, DockPanelOptions, DockPlacement, DockRegion, DockTab, PanelId, dock_area,
};
use nsh_core::{
    Size, ViewKind,
    geometry::{Axis, point},
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::{DragOptions, Headless, TouchAction, TouchPointer};

thread_local! {
    /// How many times each panel was rendered.
    static MOUNTS: std::cell::RefCell<std::collections::HashMap<String, usize>> =
        Default::default();
}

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

/// The layout of `two_groups` with the first group at 300, written as an app
/// writes one in TSX: no node has an id (a `DockLayout` assigns them).
fn written_without_ids() -> DockAreaLayout {
    fn tabs(panels: &[&'static str]) -> DockNode {
        DockNode::Tabs {
            id: None,
            panels: panels.iter().map(|panel| PanelId::from(*panel)).collect(),
            active_index: 0,
        }
    }
    DockAreaLayout::new(DockNode::Split {
        id: None,
        axis: Axis::Horizontal,
        children: vec![tabs(&["a", "b"]), tabs(&["c"])],
        sizes: vec![Some(px(300.0)), None],
    })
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
    /// The area's `panels`.
    panels: Vec<DockPanelOptions>,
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
    let group_a = signal(String::from("none"));
    let outside = signal(Vec::<String>::new());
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
                        .panels(props.panels.clone())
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
                            let mounts = MOUNTS.with(|m| {
                                let mut m = m.borrow_mut();
                                let n = m.entry(id.clone()).or_insert(0);
                                *n += 1;
                                *n
                            });
                            // State of the panel's own: kept while it is.
                            let count = signal(0);
                            view()
                                .flex_1()
                                .child(text(format!("Panel {id}")))
                                .child(text(format!("Mount {id} #{mounts}")))
                                .child(
                                    view()
                                        .test_id(&format!("bump-{id}"))
                                        .w(px(20.0))
                                        .h(px(20.0))
                                        .on_press(move || count.update(|n| *n += 1)),
                                )
                                .child(text({
                                    let id = id.clone();
                                    move || format!("Count {id} {}", count.get())
                                }))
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
                        .render_drag_preview(|tab: &DockTab| {
                            view()
                                .test_id("drag-preview")
                                .w(px(60.0))
                                .h(px(20.0))
                                .child(text(format!("Preview {}", tab.panel)))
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
                        .on_panel_drop_outside(move |event: &DockAreaEvent| {
                            if let DockAreaEvent::PanelDropOutside(panel, screen) = event {
                                let at = screen.map_or("none".into(), |p| {
                                    format!("{}x{}", p.x.0.round(), p.y.0.round())
                                });
                                outside.update(|log| log.push(format!("{panel}@{at}")));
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
        .child(text(move || {
            format!("Outside [{}]", outside.get().join(" "))
        }))
        .child(text(move || format!("Group of a {}", group_a.get())))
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
                .child(
                    view()
                        .test_id("write-layout")
                        .w(px(20.0))
                        .h(px(20.0))
                        .on_press(move || layout.set(written_without_ids())),
                )
                .child(button(
                    "show-group-a",
                    Box::new(move |a| {
                        group_a.set(format!("{:?}", a.group_of("a".into())));
                    }),
                ))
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
                )
                .child(
                    view()
                        .test_id("unlock")
                        .w(px(20.0))
                        .h(px(20.0))
                        .on_press(move || locked.set(false)),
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
                panels: Vec::new(),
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
                panels: Vec::new(),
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
fn a_panel_moved_to_another_group_keeps_what_it_rendered() {
    let mut app = start(two_groups(), 1000.0);
    assert!(app.shows("Mount a #1"));
    app.press("id:bump-a").unwrap();
    app.wait_for("Count a 1").unwrap();
    // Split off to the right of c: its group goes, a new one holds it.
    app.drag(
        "id:tab-a",
        point(px(720.0), px(288.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h([*b]:400 [*c] [*a])").unwrap();
    // Moved by its key: the panel's content is the one rendered first,
    // with its state.
    assert!(app.shows("Mount a #1"), "panel a was rendered again");
    assert!(app.shows("Count a 1"), "panel a lost its state");
    // Into the middle of c's group (401..600, between the split lines):
    // moved again, still the same content.
    app.drag(
        "id:tab-a",
        point(px(-140.0), px(288.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h([*b]:400 [c *a])").unwrap();
    assert!(app.shows("Mount a #1"), "panel a was rendered again");
    assert!(app.shows("Count a 1"), "panel a lost its state");
}

#[test]
fn a_panel_split_off_its_group_keeps_what_it_rendered() {
    let mut app = start(two_groups(), 1000.0);
    app.press("id:tab-b").unwrap();
    app.wait_for("Mount b #1").unwrap();
    app.press("id:bump-b").unwrap();
    app.wait_for("Count b 1").unwrap();
    // Below its own group's content: a split of the group it was in.
    app.drag(
        "id:tab-b",
        point(px(140.0), px(540.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h(v([*a] [*b]):400 [*c])").unwrap();
    assert!(app.shows("Mount b #1"), "panel b was rendered again");
    assert!(app.shows("Count b 1"), "panel b lost its state");
}

#[test]
fn switching_tabs_in_a_group_keeps_what_each_panel_rendered() {
    let mut app = start(two_groups(), 1000.0);
    app.press("id:bump-a").unwrap();
    app.wait_for("Count a 1").unwrap();
    app.press("id:tab-b").unwrap();
    app.wait_for("Mount b #1").unwrap();
    app.press("id:tab-a").unwrap();
    app.wait_for("Layout h([*a b]:400 [*c])").unwrap();
    assert!(app.shows("Mount a #1"), "panel a was rendered again");
    assert!(app.shows("Count a 1"), "panel a lost its state");
}

#[test]
fn a_panel_keeps_what_it_rendered_through_compact_width() {
    let mut app = start(two_groups(), 1000.0);
    app.press("id:bump-a").unwrap();
    app.wait_for("Count a 1").unwrap();
    // Compact: one group of every tab, a still the one displayed.
    app.set_viewport(Size::new(px(400.0), px(900.0))).unwrap();
    app.wait_for_gone("Panel c", std::time::Duration::from_secs(5))
        .unwrap();
    assert!(app.shows("Mount a #1"), "panel a was rendered again");
    assert!(app.shows("Count a 1"), "panel a lost its state");
    // Wide again: back in its group.
    app.set_viewport(Size::new(px(1000.0), px(900.0))).unwrap();
    app.wait_for("Panel c").unwrap();
    assert!(app.shows("Mount a #1"), "panel a was rendered again");
    assert!(app.shows("Count a 1"), "panel a lost its state");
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

/// Whether the screen shows the drag preview the app renders.
fn shows_preview(screen: &nsh_testing::Screen) -> bool {
    screen
        .layout_nodes()
        .iter()
        .any(|node| node.test_id.as_deref() == Some("drag-preview"))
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
    // Past the middle of c's tab (401 to 481, past the split's 1 point
    // line): after it, the line centered on its end.
    app.drag_and_hold(
        "id:tab-a",
        point(px(450.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_until(
        "the line after c",
        std::time::Duration::from_secs(5),
        |screen| shows_frame(screen, line_frame(480.0, 0.0)),
    )
    .unwrap();
    assert!(!shows_indicator(app.screen()));
    app.drop_held().unwrap();
    app.wait_for("Layout h([*b]:400 [c *a])").unwrap();
    assert!(!shows_frame(app.screen(), line_frame(480.0, 0.0)));
    // b (alone now, its tab 0 to 80) before c: the line at c's start
    // (401), centered on it unless the bar starts there.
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
                    && (px(400.0)..=px(401.0)).contains(&node.bounds.origin.x)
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
fn escape_during_a_drag_cancels_it() {
    let mut app = start(two_groups(), 1000.0);
    app.drag_and_hold(
        "id:tab-a",
        point(px(680.0), px(288.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_until(
        "the indicator over c",
        std::time::Duration::from_secs(5),
        shows_indicator,
    )
    .unwrap();
    app.press_key("escape").unwrap();
    app.wait_until(
        "the indicator gone",
        std::time::Duration::from_secs(5),
        |screen| !shows_indicator(screen),
    )
    .unwrap();
    // The pointer lifts where it was: nothing moves.
    app.drop_held().unwrap();
    app.wait_for("Layout h([*a b]:400 [*c])").unwrap();
    assert!(!shows_indicator(app.screen()));
    // The next drag drops as usual.
    app.drag(
        "id:tab-a",
        point(px(560.0), px(288.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h([*b]:400 [c *a])").unwrap();
}

/// [`Workspace`] with a files dock at the left, the app counting the
/// Escapes it hears itself.
#[component]
fn EscapeWorkspace() -> impl IntoElement {
    let escapes = signal(0u32);
    on_key("escape", move |_| escapes.update(|n| *n += 1));
    view()
        .child(
            workspace()
                .layout(with_files())
                .width(None)
                .height(None)
                .compact(None)
                .panels(Vec::new()),
        )
        .child(text(move || format!("escapes:{}", escapes.get())))
}

#[test]
fn a_compact_drawer_on_its_way_out_leaves_escape_to_what_is_under_it() {
    use std::time::Duration;

    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(900.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root::<EscapeWorkspace>())
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("Tab a").unwrap();
    app.press("id:toggle-left").unwrap();
    app.run_for(Duration::from_millis(600)).unwrap();
    assert!(app.shows("Panel files"), "open");
    app.pause_clock().unwrap();
    app.press_key("escape").unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    assert!(app.shows("Panel files"), "kept while it goes");
    assert!(app.shows("escapes:0"), "the open drawer's Escape");
    app.press_key("escape").unwrap();
    app.run_for(Duration::from_millis(16)).unwrap();
    assert!(app.shows("escapes:1"), "the app's Escape");
    app.run_for(Duration::from_millis(600)).unwrap();
    assert!(!app.shows("Panel files"), "gone");
}

/// Escape is the area's only while a tab is dragged: at compact width,
/// before and after a drag, it dismisses the presented drawer.
#[test]
fn escape_without_a_drag_still_dismisses_a_compact_drawer() {
    let mut app = start(with_files(), 400.0);
    app.press("id:toggle-left").unwrap();
    app.wait_for("Panel files").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone("Panel files", std::time::Duration::from_secs(5))
        .unwrap();
    // A drag of the strip, cancelled by Escape: the drawer stays shut.
    app.drag_and_hold(
        "id:tab-c",
        point(px(-170.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.press_key("escape").unwrap();
    app.drop_held().unwrap();
    assert!(
        app.screen()
            .texts()
            .iter()
            .any(|t| t.starts_with("Layout h([*a b]:400 [*c])")),
        "the drag moved nothing"
    );
    assert!(!app.shows("Panel files"));
    // After it, Escape dismisses the drawer again; during a drag of the
    // drawer's own tab it cancels the drag first, and the drawer stays.
    app.press("id:toggle-left").unwrap();
    app.wait_for("Panel files").unwrap();
    app.drag_and_hold(
        "id:tab-files",
        point(px(0.0), px(300.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.press_key("escape").unwrap();
    app.drop_held().unwrap();
    assert!(app.shows("Panel files"));
    assert!(
        app.screen()
            .texts()
            .iter()
            .any(|t| t.starts_with("Layout h([*a b]:400 [*c]) left [*files]")),
        "the drag moved nothing"
    );
    app.press_key("escape").unwrap();
    app.wait_for_gone("Panel files", std::time::Duration::from_secs(5))
        .unwrap();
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
fn a_tab_released_outside_the_window_is_reported_and_moves_nothing() {
    let mut app = start(two_groups(), 1000.0);
    // Moved by these from the middle of each tab (a at 40, 12; b at 120,
    // 12): past the window's left edge, then past its bottom one
    // (1000 × 900).
    app.drag(
        "id:tab-a",
        point(px(-60.0), px(120.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait(std::time::Duration::from_millis(200)).unwrap();
    app.drag(
        "id:tab-b",
        point(px(500.0), px(950.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait(std::time::Duration::from_millis(200)).unwrap();
    assert!(app.shows("Layout h([*a b]:400 [*c])"), "nothing moved");
    assert!(app.shows("Removed none"));
    let log = app
        .screen()
        .texts()
        .into_iter()
        .find(|t| t.starts_with("Outside ["))
        .unwrap_or_default()
        .to_string();
    // The headless window's content is at the screen's origin.
    assert_eq!(log, "Outside [a@-20x132 b@620x962]");
}

#[test]
fn a_tab_released_inside_the_window_off_every_target_is_not_reported() {
    let mut app = start(two_groups(), 1000.0);
    // To 540, 812: below the area (600 tall) in the 900 tall window.
    app.drag(
        "id:tab-a",
        point(px(500.0), px(800.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait(std::time::Duration::from_millis(200)).unwrap();
    assert!(app.shows("Layout h([*a b]:400 [*c])"));
    assert!(app.shows("Outside []"));
}

#[test]
fn locking_during_a_tab_drag_cancels_it_and_suppresses_outside_drop() {
    let mut app = start(two_groups(), 1000.0);
    // Start dragging tab `a` over group `c`'s content.
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down {
                target: "id:tab-a".into(),
                position: Some(point(px(40.0), px(12.0))),
            },
            TouchAction::Move {
                position: point(px(600.0), px(300.0)),
            },
        ],
    )])
    .unwrap();
    app.wait_until(
        "the drag preview and indicator over c",
        std::time::Duration::from_secs(5),
        |screen| shows_preview(screen) && shows_indicator(screen),
    )
    .unwrap();

    // Locking mid-drag cancels the active drag immediately.
    app.press("id:lock").unwrap();
    app.settle();
    let preview_after_lock = shows_preview(app.screen());
    let indicator_after_lock = shows_indicator(app.screen());

    // Continuing to move (including outside the window) and releasing must
    // neither revive the drag nor emit PanelDropOutside or alter the layout.
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Move {
                position: point(px(560.0), px(260.0)),
            },
            TouchAction::Move {
                position: point(px(-20.0), px(120.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    assert!(
        !preview_after_lock,
        "drag preview must clear immediately when locked"
    );
    assert!(
        !indicator_after_lock,
        "drop indicator must clear immediately when locked"
    );
    assert!(!shows_preview(app.screen()));
    assert!(!shows_indicator(app.screen()));
    assert!(app.shows("Layout h([*a b]:400 [*c])"));
    assert!(app.shows("Removed none"));
    assert!(app.shows("Outside []"));

    // Unlocking mid-drag after a lock-cancel also must not revive the cancelled
    // gesture, and a subsequent fresh drag works normally.
    app.press("id:unlock").unwrap();
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down {
                target: "id:tab-a".into(),
                position: Some(point(px(40.0), px(12.0))),
            },
            TouchAction::Move {
                position: point(px(600.0), px(300.0)),
            },
        ],
    )])
    .unwrap();
    app.wait_until(
        "the second drag preview and indicator over c",
        std::time::Duration::from_secs(5),
        |screen| shows_preview(screen) && shows_indicator(screen),
    )
    .unwrap();
    app.press("id:lock").unwrap();
    app.press("id:unlock").unwrap();
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Move {
                position: point(px(-20.0), px(120.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    assert!(!shows_preview(app.screen()));
    assert!(app.shows("Layout h([*a b]:400 [*c])"));
    assert!(app.shows("Outside []"));

    // A fresh drag while unlocked succeeds.
    app.drag(
        "id:tab-a",
        point(px(560.0), px(288.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h([*b]:400 [c *a])").unwrap();
}

#[test]
fn zooming_during_a_tab_drag_cancels_it_and_suppresses_outside_drop() {
    let mut app = start(two_groups(), 1000.0);
    // Start dragging tab `a` over group `c`'s content.
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down {
                target: "id:tab-a".into(),
                position: Some(point(px(40.0), px(12.0))),
            },
            TouchAction::Move {
                position: point(px(600.0), px(300.0)),
            },
        ],
    )])
    .unwrap();
    app.wait_until(
        "the drag preview and indicator over c",
        std::time::Duration::from_secs(5),
        |screen| shows_preview(screen) && shows_indicator(screen),
    )
    .unwrap();

    // Zooming a group mid-drag cancels the active drag immediately.
    app.press("id:zoom-a").unwrap();
    app.wait_for("Zoom a").unwrap();
    let preview_after_zoom = shows_preview(app.screen());
    let indicator_after_zoom = shows_indicator(app.screen());

    // Continuing to move outside the window and releasing must not revive
    // the drag, emit PanelDropOutside, or alter the layout.
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Move {
                position: point(px(-20.0), px(120.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    assert!(
        !preview_after_zoom,
        "drag preview must clear immediately when zoomed"
    );
    assert!(
        !indicator_after_zoom,
        "drop indicator must clear immediately when zoomed"
    );
    assert!(!shows_preview(app.screen()));
    assert!(!shows_indicator(app.screen()));
    assert!(app.shows("Layout h([*a b]:400 [*c])"));
    assert!(app.shows("Removed none"));
    assert!(app.shows("Outside []"));

    // Unzooming restores normal dragging.
    app.press("id:unzoom").unwrap();
    app.wait_for("Zoom out").unwrap();
    app.drag(
        "id:tab-a",
        point(px(560.0), px(288.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h([*b]:400 [c *a])").unwrap();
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
    app.wait_for("Layout h([*a b]:500 [*c]:299)").unwrap();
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

/// The workspace of `layout`, 1000 wide on a desktop, with the area's
/// `panels`.
fn start_with_panels(layout: DockAreaLayout, panels: Vec<DockPanelOptions>) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(1000.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Workspace>(move || {
            WorkspaceProps {
                layout: layout.clone(),
                width: None,
                height: None,
                compact: None,
                panels: panels.clone(),
            }
        }))
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("Tab a").unwrap();
    app
}

/// `panels`: a panel listed with a flag off does not close, zoom its group
/// or show; one listed without the flag allows it, as one not listed does.
#[test]
fn panels_keep_a_panel_from_closing_zooming_or_showing() {
    let mut a = DockPanelOptions::new("a");
    a.zoomable = Some(false);
    let mut b = DockPanelOptions::new("b");
    b.visible = Some(false);
    let mut c = DockPanelOptions::new("c");
    c.closable = Some(false);
    let mut app = start_with_panels(two_groups(), vec![a, b, c]);
    // `b` is hidden: only the tabs of `a` and `c` show.
    assert!(!app.shows("Tab b"));
    assert_eq!(app.screen().count("role:tab").unwrap(), 2);
    // `c` does not close, and `a`'s group does not zoom while it shows.
    app.press("id:close-c").unwrap();
    app.press("id:zoom-a").unwrap();
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    assert!(app.shows("Layout h([*a b]:400 [*c])"));
    assert!(app.shows("Removed none"));
    assert!(app.shows("Zoom none"));
    // `a` leaves `closable` unset: it closes (`c`'s group is beside its own).
    app.press("id:close-a").unwrap();
    app.wait_for("Layout h([*b]:400 [*c])").unwrap();
    app.wait_for("Removed a").unwrap();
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
fn a_dock_s_last_tab_dragged_out_moves_and_the_dock_gives_back_its_room() {
    let mut app = start(with_two_docks(), 1000.0);
    app.wait_for("Panel terminal").unwrap();
    let before = sizes(&app);
    // The bottom dock is 200 high under the center (x 200 to 800): its
    // only tab is at (200, 400) to (280, 424); c's content is x 600 to 800
    // above it.
    app.drag(
        "id:tab-terminal",
        point(px(460.0), px(-212.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("Layout h([*a b]:400 [c *terminal]) left [*files] open 200 bottom [] open 200")
        .unwrap();
    assert!(app.shows("Removed none"));
    assert!(app.shows("Panel terminal"));
    // The empty dock takes no room: the center's groups grow down to the
    // area's bottom.
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    let after = sizes(&app);
    assert!(
        after["terminal"].1 > before["c"].1 + 150.0,
        "{before:?} → {after:?}"
    );
}

#[test]
fn a_dock_with_two_tabs_still_gives_one_away_and_keeps_its_room() {
    let layout = with_files().with_dock(
        DockPlacement::Bottom,
        DockRegion::new(DockLayout::tabs().panel("terminal").panel("output")),
    );
    let mut app = start(layout, 1000.0);
    app.wait_for("Panel terminal").unwrap();
    let before = sizes(&app);
    // The same drag as from the dock's only tab.
    app.drag(
        "id:tab-terminal",
        point(px(460.0), px(-212.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for(
        "Layout h([*a b]:400 [c *terminal]) left [*files] open 200 bottom [*output] open 200",
    )
    .unwrap();
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    let after = sizes(&app);
    // The dock keeps its room: the center's groups keep their height.
    assert_eq!(after["terminal"].1, before["c"].1, "{before:?} → {after:?}");
}

#[test]
fn the_center_s_last_tab_drags_nothing() {
    let mut app = start(
        DockAreaLayout::new(DockLayout::tabs().panel("a")).with_dock(
            DockPlacement::Left,
            DockRegion::new(DockLayout::tabs().panel("files")),
        ),
        1000.0,
    );
    assert!(app.shows("Panel a"));
    let layout = |app: &Headless| {
        app.screen()
            .texts()
            .into_iter()
            .find(|t| t.starts_with("Layout"))
            .map(str::to_owned)
    };
    let before = layout(&app);
    assert!(
        before
            .as_deref()
            .is_some_and(|l| l.contains("[*a]") && l.contains("left [*files]"))
    );
    // From a's tab (200, 0) into the dock's content.
    app.drag(
        "id:tab-a",
        point(px(-140.0), px(288.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    assert!(app.shows("Removed none"));
    assert!(app.shows("Panel a"));
    assert_eq!(layout(&app), before, "the center's last tab stays");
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

/// The id of the group holding `a`, as the area names it.
fn group_of_a(app: &mut Headless) -> String {
    app.press("id:show-group-a").unwrap();
    app.screen()
        .texts()
        .into_iter()
        .find_map(|t| t.strip_prefix("Group of a ").map(str::to_string))
        .expect("the group of a is shown")
}

#[test]
fn a_layout_the_app_writes_again_keeps_its_groups() {
    let mut app = start(two_groups(), 1000.0);
    let before = group_of_a(&mut app);
    assert_ne!(before, "None");
    assert!(app.shows("Layout h([*a b]:400 [*c])"));
    // The app writes the layout anew, without ids, resizing the first group.
    app.press("id:write-layout").unwrap();
    // The new size shows the layout was passed again.
    app.wait_for("Layout h([*a b]:300 [*c])").unwrap();
    assert_eq!(
        group_of_a(&mut app),
        before,
        "the group of `a` is a new one"
    );
}

/// A dock area whose app writes its center anew, without ids, on each
/// press of `next`: the entries of `centers` in turn.
#[derive(Clone, PartialEq, Props)]
struct RewrittenProps {
    centers: Vec<DockNode>,
}

#[component]
fn Rewritten(props: RewrittenProps) -> impl IntoElement {
    let step = signal(0usize);
    let centers = props.centers.clone();
    view()
        .child(
            view().w(px(800.0)).h(px(600.0)).child(
                dock_area()
                    .layout(move || DockAreaLayout::new(centers[step.get()].clone()))
                    .tab_bar_class("flex-row h-6")
                    .render_tab(|tab: &DockTab| {
                        view()
                            .test_id(&format!("tab-{}", tab.panel))
                            .w(px(80.0))
                            .h(px(24.0))
                    })
                    .render_panel(|panel: &DockPanel| text(format!("Panel {}", panel.id)))
                    .size_full(),
            ),
        )
        .child(text(move || format!("Step {}", step.get())))
        .child(
            view()
                .test_id("next")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || step.update(|n| *n += 1)),
        )
}

/// Starts [`Rewritten`] over `centers`, goes through them all, and expects
/// the view of the group's tab panel to stay the one it was at first.
fn expect_group_kept(centers: Vec<DockNode>) {
    let steps = centers.len();
    let mut config = EngineConfig {
        viewport: Size::new(px(1000.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Rewritten>(move || {
            RewrittenProps {
                centers: centers.clone(),
            }
        }))
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("Step 0").unwrap();
    let ids = |app: &Headless| {
        let screen = app.screen();
        (
            screen.id("role:tablist").unwrap(),
            screen.id("role:tabpanel").unwrap(),
            screen.id("id:tab-b").unwrap(),
        )
    };
    let before = ids(&app);
    for step in 1..steps {
        app.press("id:next").unwrap();
        app.wait_for(&format!("Step {step}")).unwrap();
        assert_eq!(ids(&app), before, "step {step} made the group again");
    }
}

fn tabs_without_id(panels: &[&'static str], active_index: usize) -> DockNode {
    DockNode::Tabs {
        id: None,
        panels: panels.iter().map(|panel| PanelId::from(*panel)).collect(),
        active_index,
    }
}

#[test]
fn a_center_written_as_one_tab_group_keeps_its_views() {
    expect_group_kept(vec![
        tabs_without_id(&["a", "b", "c"], 0),
        // Another tab, the first one closed, one opened before it.
        tabs_without_id(&["a", "b", "c"], 1),
        tabs_without_id(&["b", "c"], 0),
        tabs_without_id(&["d", "b", "c"], 0),
    ]);
}

#[test]
fn a_center_split_written_again_keeps_its_views_without_its_first_panel() {
    let split = |panels: &[&'static str]| DockNode::Split {
        id: None,
        axis: Axis::Horizontal,
        children: vec![tabs_without_id(panels, 0)],
        sizes: vec![None],
    };
    expect_group_kept(vec![split(&["a", "b"]), split(&["b"]), split(&["c", "b"])]);
}

#[test]
fn a_center_emptied_of_its_last_group_takes_panels_again() {
    let mut app = start(two_groups(), 1000.0);
    app.press("id:remove-all").unwrap();
    app.wait_for("Empty Center").unwrap();
    app.press("id:write-layout").unwrap();
    app.wait_for("Layout h([*a b]:300 [*c])").unwrap();
    // A panel renders once its tab is the active one.
    app.press("id:tab-b").unwrap();
    app.wait_for("Layout h([a *b]:300 [*c])").unwrap();
    app.press("id:bump-b").unwrap();
    app.wait_for("Count b 1").unwrap();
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
                panels: Vec::new(),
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
                panels: Vec::new(),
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
                panels: Vec::new(),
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

fn start_strip() -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(1000.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Strip>())
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("Tab a").unwrap();
    app
}

fn wait_for_strip_tab(app: &mut Headless, id: &str, x: f32) {
    app.wait_until(
        &format!("{id} at {x}"),
        std::time::Duration::from_secs(5),
        |screen| {
            screen
                .layout_nodes()
                .iter()
                .any(|node| node.test_id.as_deref() == Some(id) && node.bounds.origin.x == px(x))
        },
    )
    .unwrap();
}

#[test]
fn holding_a_tab_at_either_edge_scrolls_and_updates_the_drop_slot() {
    let mut app = start_strip();
    // From the center of a to x = 295 in the 300 point strip. Keep the
    // pointer still while the remaining tabs scroll underneath it.
    app.drag_and_hold(
        "id:tab-a",
        point(px(255.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    wait_for_strip_tab(&mut app, "tab-h", 220.0);
    app.drop_held().unwrap();
    wait_for_strip_tab(&mut app, "tab-a", 220.0);
    assert_eq!(frame_of(&app, "tab-h").origin.x, px(140.0));

    // Start from the scrolled position and put a back before b.
    app.drag_and_hold(
        "id:tab-a",
        point(px(-255.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    wait_for_strip_tab(&mut app, "tab-b", 0.0);
    app.drop_held().unwrap();
    wait_for_strip_tab(&mut app, "tab-a", 0.0);
    assert_eq!(frame_of(&app, "tab-b").origin.x, px(80.0));
}

#[test]
fn tabs_that_do_not_fit_scroll_in_their_bar_and_the_displayed_one_comes_into_view() {
    let mut app = start_strip();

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
    wait_for_strip_tab(&mut app, "tab-h", 220.0);
}

/// Twelve panels in one group, their tabs 112 wide, in a bar that keeps
/// 96 at its end, in an area whose width `width-640` and `width-520`
/// narrow from 720 (#4713).
#[component]
fn NarrowingStrip() -> impl IntoElement {
    let area = component_ref::<DockArea>();
    let width = signal(px(720.0));
    let mut tabs = DockLayout::tabs();
    for i in 0..12 {
        tabs = tabs.panel(format!("p{i}"));
    }
    let button = move |id: &'static str, to: f32| {
        view()
            .test_id(id)
            .w(px(20.0))
            .h(px(20.0))
            .on_press(move || width.set(px(to)))
    };
    view()
        .child(
            view()
                .test_id("show-last")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = area.api::<DockAreaApi>() {
                        api.select_panel("p11".into());
                    }
                }),
        )
        .child(button("width-640", 640.0))
        .child(button("width-520", 520.0))
        .child(
            view().w(move || width.get()).h(px(200.0)).child(
                dock_area()
                    .default_layout(DockAreaLayout::new(tabs))
                    .compact(false)
                    .tab_bar_class("flex-row h-9 pr-24")
                    .render_tab(|tab: &DockTab| {
                        view()
                            .test_id(&format!("tab-{}", tab.panel))
                            .w(px(112.0))
                            .h(px(36.0))
                            .child(text(format!("Tab {}", tab.panel)))
                    })
                    .component_ref(&area)
                    .size_full(),
            ),
        )
}

#[test]
fn the_displayed_tab_stays_in_view_as_its_bar_narrows() {
    let mut config = EngineConfig {
        viewport: Size::new(px(1000.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<NarrowingStrip>())
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("Tab p0").unwrap();
    let ends_at = |end: f32| {
        move |screen: &nsh_testing::Screen| {
            screen
                .layout_nodes()
                .iter()
                .find(|node| node.test_id.as_deref() == Some("tab-p11"))
                .is_some_and(|tab| tab.bounds.origin.x + tab.bounds.size.width == px(end))
        }
    };
    let wait = std::time::Duration::from_secs(5);
    // Displayed at 720: its end at the room the bar leaves, 720 - 96.
    app.press("id:show-last").unwrap();
    app.wait_until("the displayed tab at 624", wait, ends_at(624.0))
        .unwrap();
    // Narrowed: the tab follows the bar's end, without a new selection.
    app.press("id:width-640").unwrap();
    app.wait_until("the displayed tab at 544", wait, ends_at(544.0))
        .unwrap();
    app.press("id:width-520").unwrap();
    app.wait_until("the displayed tab at 424", wait, ends_at(424.0))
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

/// A sidebar 200 wide beside a compact dock area 300 wide, which has a left
/// dock of `files`. A press on `open-files` presents it; a press on
/// `sidebar` is counted.
#[component]
fn Beside() -> impl IntoElement {
    let area = component_ref::<DockArea>();
    let presses = signal(0);
    view()
        .child(
            view()
                .test_id("open-files")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = area.api::<DockAreaApi>() {
                        api.toggle_dock(DockPlacement::Left);
                    }
                }),
        )
        .child(text(move || format!("Sidebar pressed {}", presses.get())))
        .child(
            view()
                .flex_row()
                .child(
                    view()
                        .test_id("sidebar")
                        .w(px(200.0))
                        .h(px(300.0))
                        .on_press(move || presses.update(|n| *n += 1)),
                )
                .child(
                    view().w(px(300.0)).h(px(300.0)).child(
                        dock_area()
                            .default_layout(two_groups().with_dock(
                                DockPlacement::Left,
                                DockRegion::new(DockLayout::tabs().panel("files")),
                            ))
                            .compact(true)
                            .tab_bar_class("flex-row h-6")
                            .render_tab(|tab: &DockTab| {
                                view()
                                    .w(px(80.0))
                                    .h(px(24.0))
                                    .child(text(format!("Tab {}", tab.panel)))
                            })
                            .render_panel(|panel: &DockPanel| text(format!("Panel {}", panel.id)))
                            .component_ref(&area)
                            .size_full(),
                    ),
                ),
        )
}

#[test]
fn a_compact_drawer_and_its_backdrop_stay_inside_the_area_beside_a_sidebar() {
    let mut config = EngineConfig {
        viewport: Size::new(px(600.0), px(900.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root::<Beside>())
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("Tab a").unwrap();
    app.press("id:open-files").unwrap();
    app.run_for(std::time::Duration::from_millis(600)).unwrap();
    app.wait_for("Panel files").unwrap();
    // The drawer is at the area's left edge, not the window's.
    let label = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| {
            n.text
                .as_ref()
                .is_some_and(|t| t.text.text == "Panel files")
        })
        .expect("the files panel's text")
        .bounds;
    assert!(
        label.origin.x >= px(200.0),
        "the drawer starts at the area's edge, past the sidebar: {label:?}"
    );
    // The backdrop leaves the sidebar alone: a press reaches it, and the
    // drawer stays presented.
    app.press("id:sidebar").unwrap();
    assert!(app.shows("Sidebar pressed 1"));
    assert!(app.shows("Panel files"));
}

/// An area whose `compact` the app turns on only while its left dock is
/// open (a narrow pane that collapses into a drawer), with a button that
/// toggles that dock and one that narrows it without opening it.
#[component]
fn CompactWhileOpen() -> impl IntoElement {
    let mut files = DockRegion::new(DockLayout::tabs().panel("files"));
    files.open = Some(false);
    let layout = signal(two_groups().with_dock(DockPlacement::Left, files));
    let narrow = signal(false);
    let area = component_ref::<DockArea>();
    let left_open = move || {
        layout.with(|l| {
            l.dock(DockPlacement::Left)
                .is_some_and(|d| d.open.unwrap_or(true))
        })
    };
    view()
        .child(
            view().w(px(800.0)).h(px(600.0)).child(
                dock_area()
                    .layout(move || layout.get())
                    .compact(move || Some(narrow.get() || left_open()))
                    .render_tab(|tab: &DockTab| {
                        view()
                            .w(px(80.0))
                            .h(px(24.0))
                            .child(text(format!("Tab {}", tab.panel)))
                    })
                    .render_panel(|panel: &DockPanel| text(format!("Panel {}", panel.id)))
                    .on_layout_change(move |next: &DockAreaLayout| layout.set(next.clone()))
                    .component_ref(&area)
                    .size_full(),
            ),
        )
        .child(
            view()
                .test_id("open-left")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = area.api::<DockAreaApi>() {
                        api.set_dock_open(DockPlacement::Left, true);
                    }
                }),
        )
        .child(
            view()
                .test_id("narrow")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || narrow.set(true)),
        )
}

fn start_compact_while_open() -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(1000.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<CompactWhileOpen>())
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("Tab a").unwrap();
    app
}

#[test]
fn a_dock_opened_in_the_turn_the_area_becomes_compact_is_presented() {
    let mut app = start_compact_while_open();
    assert!(!app.shows("Panel files"));
    // The open makes the app's `compact` true in the same turn: the
    // first press presents the drawer.
    app.press("id:open-left").unwrap();
    app.wait_for("Panel files").unwrap();
}

#[test]
fn an_area_that_only_becomes_compact_presents_no_dock() {
    let mut app = start_compact_while_open();
    app.wait_for("Panel c").unwrap();
    // Compact: the center shows one group, and no dock is presented.
    app.press("id:narrow").unwrap();
    app.wait_for_gone("Panel c", std::time::Duration::from_secs(5))
        .unwrap();
    app.settle();
    assert!(!app.shows("Panel files"));
}
