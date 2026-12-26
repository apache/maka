//! Checkable menu items: `MenuItem`'s `checked` makes an item a
//! `menuitemcheckbox` (or, with its `role`, a `menuitemradio`) that screen
//! readers hear as checked or not, whose `checked:` styles and indicator
//! part follow the value the app owns; choosing one reports `onSelect` and
//! closes the menu unless `closeOnSelect` is false; toggling one item sends
//! only that item and its indicator; opening it from the keyboard (Return,
//! Space or Down on its trigger) focuses its first enabled item, Up its
//! last, a press none, after which Down or Home focus the first enabled
//! item and Up or End the last; closing it with Escape or a choice gives
//! the focus back to its trigger. A desktop menu, on a Mac. A context menu opened
//! from the keyboard (Shift+F10 on its focused trigger, in the browser
//! and on Linux) focuses its first enabled item, one opened by the secondary button
//! none, until an arrow key. One the app opens (`open` set true) goes below
//! its trigger at its first enabled item, as from the keyboard. Only Return
//! or Space on the focused item is typed ahead of a key move: a tap (one
//! that focuses its item first too) or an assistive technology's activation
//! chooses the item it is on, also while the focus the keys asked for has
//! not come (an iPad's).

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use nsh_base::{
    ContextMenuEvents, MenuButtonItem, MenuEvent, PopoverEvent, SubmenuEvent, context_menu, dialog,
    input, menu, menu_item, popover, submenu, toolbar, toolbar_group,
};
use nsh_core::{
    Checked, Command, MountItem, NodeId, Size,
    element::{
        Root,
        desktop::{open_window, window},
    },
    platform::{CONTEXT_MENU_COMPONENT, Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

const UNCHECKED: u32 = 0x0000_ffff;
const CHECKED: u32 = 0xff00_00ff;
const ITEM_CHECKED: u32 = 0x00ff_00ff;

/// What the platform was sent: each view's test id, the background colors
/// of its styles in order, and the views each batch touched.
#[derive(Default)]
struct Seen {
    test_ids: HashMap<String, NodeId>,
    parents: HashMap<NodeId, NodeId>,
    backgrounds: HashMap<NodeId, Vec<u32>>,
    batches: Vec<Vec<NodeId>>,
    /// The native components mounted, by name, and the props they were
    /// last sent.
    components: HashMap<String, NodeId>,
    component_props: HashMap<(NodeId, String), Option<serde_json::Value>>,
    /// Every item sent, written out, in order.
    items: Vec<String>,
}

struct App {
    app: Headless,
    seen: Arc<Mutex<Seen>>,
}

impl App {
    /// The view around the one with test id `test_id`: the item around
    /// its content, the indicator around its mark.
    fn around(&self, test_id: &str) -> NodeId {
        let seen = self.seen.lock().unwrap();
        seen.parents[&seen.test_ids[test_id]]
    }

    /// The background color the view `id` was last sent.
    fn background(&self, id: NodeId) -> Option<u32> {
        let seen = self.seen.lock().unwrap();
        seen.backgrounds.get(&id).and_then(|b| b.last().copied())
    }

    fn checked(&self, selector: &str) -> Option<Checked> {
        self.app
            .screen()
            .accessibility_state(selector)
            .unwrap()
            .checked
    }

    /// The batches sent from now on, once `step` ran.
    fn batches_of(&mut self, step: impl FnOnce(&mut Headless)) -> Vec<Vec<NodeId>> {
        let from = self.seen.lock().unwrap().batches.len();
        step(&mut self.app);
        self.seen.lock().unwrap().batches[from..].to_vec()
    }
}

fn start() -> App {
    start_with(nsh_testing::windowed_root::<ViewMenu>())
}

fn start_with(root: Root) -> App {
    start_on(root, Os::MacOs)
}

/// A desktop app on `os`.
fn start_on(root: Root, os: Os) -> App {
    start_on_clock(root, os, None)
}

/// A desktop app on `os`, on `clock` when given.
fn start_on_clock(root: Root, os: Os, clock: Option<nsh_engine::Clock>) -> App {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(root)
    };
    if let Some(clock) = clock {
        config.clock = clock;
    }
    config.environment.os = os;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    let seen = Arc::new(Mutex::new(Seen::default()));
    let into = seen.clone();
    app.observe(move |_, batch| {
        let mut seen = into.lock().unwrap();
        let mut touched = Vec::new();
        for item in &batch.items {
            seen.items.push(format!("{item:?}"));
            match item {
                MountItem::ViewProps { id, props } => {
                    if let Some(test_id) = &props.test_id {
                        seen.test_ids.insert(test_id.to_string(), *id);
                    }
                    touched.push(*id);
                }
                MountItem::Insert { parent, child, .. } => {
                    seen.parents.insert(*child, *parent);
                }
                MountItem::Component { id, name } => {
                    seen.components.insert(name.to_string(), *id);
                }
                MountItem::ComponentProps { id, props } => {
                    for (name, value) in props {
                        seen.component_props
                            .insert((*id, name.to_string()), value.clone());
                    }
                }
                MountItem::ViewStyle { id, style } => {
                    seen.backgrounds
                        .entry(*id)
                        .or_default()
                        .push(style.background_color.0);
                    touched.push(*id);
                }
                _ => {}
            }
        }
        seen.batches.push(touched);
    });
    app.first_render().unwrap();
    App { app, seen }
}

/// A View menu: two settings that keep the menu open (the minimap's
/// disabled), a "Sort by" choice of one that closes it, and a plain item.
/// The texts say the values, how many choices were reported and how often
/// the menu closed.
#[component]
fn ViewMenu() -> impl IntoElement {
    let sidebar = signal(true);
    let sort = signal("name");
    let selects = signal(0u32);
    let closes = signal(0u32);
    let mark = |test_id: &'static str| view().test_id(test_id).size(px(6.0));
    let setting = |label: &'static str, test_id: &'static str, on: Signal<bool>, disabled: bool| {
        menu_item()
            .accessibility_label(label)
            .flex_row()
            .checked(move || Some(on.get()))
            .disabled(disabled)
            .close_on_select(false)
            .checked_style(|s| s.bg(rgb(0x00ff00)))
            .indicator_style(|s| {
                s.size(px(10.0))
                    .bg(rgb(0x0000ff))
                    .checked(|s| s.bg(rgb(0xff0000)))
            })
            .indicator(mark(if disabled {
                "minimap-mark"
            } else {
                "sidebar-mark"
            }))
            .on_select(move || {
                selects.update(|n| *n += 1);
                on.set(!on.get_untracked());
            })
            .child(view().test_id(test_id).child(text(label)))
    };
    let by = move |label: &'static str, key: &'static str| {
        menu_item()
            .accessibility_label(label)
            .role(AccessibilityRole::MenuItemRadio)
            .checked(move || Some(sort.get() == key))
            .on_select(move || {
                selects.update(|n| *n += 1);
                sort.set(key);
            })
            .child(view().test_id(key).child(text(label)))
    };
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            menu()
                .on_open_change(move |e: &MenuEvent| {
                    if let MenuEvent::OpenChange(false, _) = e {
                        closes.update(|n| *n += 1);
                    }
                })
                .trigger(
                    view()
                        .test_id("view")
                        .w(px(80.0))
                        .h(px(30.0))
                        .child(text("View")),
                )
                .child(setting("Show sidebar", "sidebar", sidebar, false))
                .child(setting("Show minimap", "minimap", signal(false), true))
                .child(by("Name", "name"))
                .child(by("Size", "size"))
                .child(
                    menu_item()
                        .accessibility_label("About")
                        .accessibility_description("Version and license")
                        .child(view().test_id("about").child(text("About"))),
                ),
        )
        .child(text(move || format!("sidebar:{}", sidebar.get())))
        .child(text(move || format!("sort:{}", sort.get())))
        .child(text(move || format!("selects:{}", selects.get())))
        .child(text(move || format!("closes:{}", closes.get())))
}

#[test]
fn checkable_items_are_heard_checked_or_not() {
    let mut app = start();
    app.app.press("id:view").unwrap();
    app.app.wait_for("Show sidebar").unwrap();
    let screen = app.app.screen();
    assert_eq!(screen.count("role:menuitemcheckbox"), Ok(2));
    assert_eq!(screen.count("role:menuitemradio"), Ok(2));
    assert_eq!(screen.count("role:menuitem"), Ok(1), "a plain item");
    assert_eq!(
        app.checked("role:menuitemcheckbox[Show sidebar]"),
        Some(Checked::True)
    );
    assert_eq!(
        app.checked("role:menuitemcheckbox[Show minimap]"),
        Some(Checked::False)
    );
    assert_eq!(app.checked("role:menuitemradio[Name]"), Some(Checked::True));
    assert_eq!(
        app.checked("role:menuitemradio[Size]"),
        Some(Checked::False)
    );
    assert_eq!(
        app.checked("role:menuitem[About]"),
        None,
        "no checked state"
    );
    assert!(
        !app.app
            .screen()
            .enabled("role:menuitemcheckbox[Show minimap]")
            .unwrap(),
        "a disabled setting"
    );
}

#[test]
fn an_item_hands_its_description_to_screen_readers() {
    let mut app = start();
    app.app.press("id:view").unwrap();
    app.app.wait_for("Show sidebar").unwrap();
    let screen = app.app.screen();
    assert_eq!(
        screen.accessibility_description("role:menuitem[About]"),
        Ok(Some("Version and license".to_owned()))
    );
    assert_eq!(
        screen.accessibility_description("role:menuitemradio[Name]"),
        Ok(None),
        "an item without one has none"
    );
}

#[test]
fn the_item_and_its_indicator_show_the_value_the_app_passes() {
    let mut app = start();
    app.app.press("id:view").unwrap();
    app.app.wait_for("Show sidebar").unwrap();
    assert_eq!(app.background(app.around("sidebar")), Some(ITEM_CHECKED));
    assert_eq!(app.background(app.around("sidebar-mark")), Some(CHECKED));
    assert_eq!(app.background(app.around("minimap-mark")), Some(UNCHECKED));
    app.app.press("text:Show sidebar").unwrap();
    app.app.wait_for("text:sidebar:false").unwrap();
    assert_eq!(
        app.checked("role:menuitemcheckbox[Show sidebar]"),
        Some(Checked::False)
    );
    assert_eq!(app.background(app.around("sidebar-mark")), Some(UNCHECKED));
    assert_ne!(app.background(app.around("sidebar")), Some(ITEM_CHECKED));
}

#[test]
fn a_setting_reports_its_choice_and_keeps_the_menu_open() {
    let mut app = start();
    app.app.press("id:view").unwrap();
    app.app.wait_for("Show sidebar").unwrap();
    app.app.press("text:Show sidebar").unwrap();
    app.app.wait_for("text:selects:1").unwrap();
    app.app.wait_for("text:sidebar:false").unwrap();
    assert!(app.app.shows("Show sidebar"), "still open");
    app.app.press("text:Show sidebar").unwrap();
    app.app.wait_for("text:sidebar:true").unwrap();
    assert_eq!(
        app.checked("role:menuitemcheckbox[Show sidebar]"),
        Some(Checked::True)
    );
    assert!(app.app.shows("closes:0"));
}

#[test]
fn a_choice_of_one_closes_the_menu_and_the_app_moves_the_check() {
    let mut app = start();
    app.app.press("id:view").unwrap();
    app.app.wait_for("Show sidebar").unwrap();
    app.app.press("text:Size").unwrap();
    app.app.wait_for("text:sort:size").unwrap();
    app.app.wait_for("text:closes:1").unwrap();
    assert!(!app.app.shows("Show sidebar"), "closed");
    app.app.press("id:view").unwrap();
    app.app.wait_for("Show sidebar").unwrap();
    assert_eq!(app.checked("role:menuitemradio[Size]"), Some(Checked::True));
    assert_eq!(
        app.checked("role:menuitemradio[Name]"),
        Some(Checked::False)
    );
}

#[test]
fn a_disabled_item_reports_nothing() {
    let mut app = start();
    app.app.press("id:view").unwrap();
    app.app.wait_for("Show minimap").unwrap();
    assert!(app.app.press("text:Show minimap").is_err());
    app.app.wait_for("text:selects:0").unwrap();
}

#[test]
fn toggling_one_item_sends_only_what_it_shows() {
    let mut app = start();
    app.app.press("id:view").unwrap();
    app.app.wait_for("Show sidebar").unwrap();
    let mut others: Vec<NodeId> = ["minimap", "name", "size", "about"]
        .into_iter()
        .map(|id| app.around(id))
        .collect();
    others.push(app.around("minimap-mark"));
    let (item, indicator) = (app.around("sidebar"), app.around("sidebar-mark"));
    let batches = app.batches_of(|app| {
        app.press("text:Show sidebar").unwrap();
        app.wait_for("text:sidebar:false").unwrap();
    });
    let touched: Vec<NodeId> = batches.into_iter().flatten().collect();
    assert!(
        touched.iter().all(|id| !others.contains(id)),
        "the other items get nothing: {touched:?}"
    );
    assert!(
        touched.contains(&item) && touched.contains(&indicator),
        "the item and its indicator: {touched:?}"
    );
    // Nothing else: not the app's mark (made once, kept), not the content.
    assert!(
        touched.iter().all(|&id| id == item || id == indicator),
        "only the item and its indicator: {touched:?}"
    );
}

/// The color an item's `data-destructive:` class gives it.
const DESTRUCTIVE: u32 = 0x0101_01ff;

/// An Edit menu: Rename, and Delete marked `destructive` while the app
/// says so. Both items carry the same `data-destructive:` class; a third
/// item, which keeps the menu open, turns Delete's flag off and on.
#[component]
fn EditMenu() -> impl IntoElement {
    let destructive = signal(true);
    let item = move |label: &'static str, test_id: &'static str, on: bool| {
        menu_item()
            .accessibility_label(label)
            .destructive(move || on && destructive.get())
            .app_class(Some(SharedString::from("data-destructive:bg-[#010101]")))
            .child(view().test_id(test_id).child(text(label)))
    };
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            menu()
                .trigger(
                    view()
                        .test_id("edit")
                        .w(px(80.0))
                        .h(px(30.0))
                        .child(text("Edit")),
                )
                .child(item("Rename", "rename", false))
                .child(item("Delete", "delete", true))
                .child(
                    menu_item()
                        .accessibility_label("Toggle")
                        .close_on_select(false)
                        .on_select(move || destructive.set(!destructive.get_untracked()))
                        .child(text("Toggle")),
                ),
        )
        .child(text(move || format!("destructive:{}", destructive.get())))
}

#[test]
fn a_destructive_item_takes_its_data_destructive_classes() {
    let mut app = start_with(nsh_testing::windowed_root::<EditMenu>());
    app.app.press("id:edit").unwrap();
    app.app.wait_for("Delete").unwrap();
    assert_eq!(app.background(app.around("delete")), Some(DESTRUCTIVE));
    assert_ne!(
        app.background(app.around("rename")),
        Some(DESTRUCTIVE),
        "a plain item has no data-destructive"
    );
    assert_eq!(
        app.app.screen().count("role:menuitem"),
        Ok(3),
        "still a menu item to screen readers"
    );
    // The app turns the flag off: the item loses the class.
    app.app.press("text:Toggle").unwrap();
    app.app.wait_for("text:destructive:false").unwrap();
    assert_ne!(app.background(app.around("delete")), Some(DESTRUCTIVE));
}

/// A File menu whose first item is disabled: New (disabled), Open, Save,
/// Quit. The text says the item chosen last.
#[component]
fn FileMenu() -> impl IntoElement {
    let chose = signal("none");
    let item = move |label: &'static str, disabled: bool| {
        menu_item()
            .accessibility_label(label)
            .disabled(disabled)
            .on_select(move || chose.set(label))
            .child(text(label))
    };
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            menu()
                .trigger(
                    view()
                        .test_id("file")
                        .w(px(80.0))
                        .h(px(30.0))
                        .child(text("File")),
                )
                .child(item("New", true))
                .child(item("Open", false))
                .child(item("Save", false))
                .child(item("Quit", false)),
        )
        .child(text(move || format!("chose:{}", chose.get())))
}

/// A menu of 60 items, 30 points each, under a 40-point `header`, with a
/// 16-point grabber as a sheet.
#[component]
fn TitledMenu() -> impl IntoElement {
    view().pt(px(100.0)).pl(px(40.0)).child(
        menu()
            .trigger(
                view()
                    .test_id("sort")
                    .w(px(80.0))
                    .h(px(30.0))
                    .child(text("Sort")),
            )
            .grabber(true)
            .grabber_content(view().test_id("grip").h(px(16.0)))
            .header(view().test_id("header").h(px(40.0)).child(text("Sort by")))
            .children((0..60).map(|i| {
                menu_item()
                    .test_id(&format!("item-{i}"))
                    .h(px(30.0))
                    .child(text(format!("Item {i}")))
            })),
    )
}

/// The header is the popup's or sheet's first child, above the items and
/// outside their scroll view: it keeps its height and its place while a
/// menu taller than its room scrolls under it, and comes with each opening.
#[test]
fn the_header_stays_above_a_long_menus_items() {
    for (os, idiom) in [(Os::MacOs, Idiom::Desktop), (Os::Ios, Idiom::Phone)] {
        let mut config = EngineConfig {
            viewport: Size::new(px(390.0), px(844.0)),
            ..EngineConfig::new(nsh_testing::windowed_root::<TitledMenu>())
        };
        config.environment.os = os;
        config.environment.idiom = idiom;
        let mut app = Headless::start(config).expect("the engine starts");
        app.first_render().unwrap();
        let bounds = |app: &Headless, test_id: &str| {
            app.screen()
                .layout_nodes()
                .into_iter()
                .find(|n| n.test_id.as_deref() == Some(test_id))
                .unwrap_or_else(|| panic!("{os:?}: a view {test_id}"))
                .bounds
        };
        assert!(!app.shows("Sort by"), "{os:?}");
        app.press("id:sort").unwrap();
        app.wait_for("Sort by").unwrap();
        app.wait(std::time::Duration::from_millis(400)).unwrap();
        let header = bounds(&app, "header");
        let first = bounds(&app, "item-0");
        assert_eq!(header.size.height, px(40.0), "{os:?}: it keeps its height");
        // A sheet's grabber comes first; a popup has none.
        if idiom == Idiom::Phone {
            assert_eq!(bounds(&app, "grip").bottom(), header.origin.y, "{os:?}");
        }
        assert_eq!(
            header.bottom(),
            first.origin.y,
            "{os:?}: the items start under it"
        );
        assert!(
            header.origin.y >= px(0.0),
            "{os:?}: it is in the window: {header:?}"
        );

        // The last item scrolls into view under it; the header has not moved.
        app.press_key("end").unwrap();
        app.wait(std::time::Duration::from_millis(400)).unwrap();
        let last = bounds(&app, "item-59");
        assert_eq!(bounds(&app, "header"), header, "{os:?}: it stays in place");
        assert!(last.origin.y >= header.bottom(), "{os:?}: {last:?}");
        assert!(
            last.bottom() <= px(844.0),
            "{os:?}: the last item is in view: {last:?}"
        );

        // Gone with the menu, there again at the next opening.
        app.press_key("escape").unwrap();
        app.wait(std::time::Duration::from_millis(400)).unwrap();
        assert!(!app.shows("Sort by"), "{os:?}");
        app.press("id:sort").unwrap();
        app.wait_for("Sort by").unwrap();
    }
}

const LONG_HEADER: &str = "A header far longer than the widest of the items in the menu below it";

/// A menu and a context menu, each of two short items under a header whose
/// text is far longer, and a menu of two short items under a short one.
#[component]
fn LongTitledMenus() -> impl IntoElement {
    let trigger = |id: &'static str| view().test_id(id).w(px(80.0)).h(px(30.0)).child(text(id));
    let item = |id: &'static str, label: &'static str| {
        menu_item().test_id(id).h(px(30.0)).child(text(label))
    };
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            menu()
                .trigger(trigger("sort"))
                .header(text(LONG_HEADER))
                .child(item("name", "Name"))
                .child(item("size", "Size")),
        )
        .child(
            context_menu()
                .trigger(trigger("doc"))
                .header(text(LONG_HEADER))
                .child(item("name", "Name"))
                .child(item("size", "Size")),
        )
        .child(
            menu()
                .trigger(trigger("order"))
                .header(text("Sort by"))
                .child(item("name", "Up"))
                .child(item("size", "Down")),
        )
}

/// As a popup a menu fits its items, not its header: a header longer than
/// every item wraps in the popup's width and does not widen it, a `Menu`'s
/// and a `ContextMenu`'s alike. With a header the popup is at least 128
/// points wide, so a short one stays on its line over narrow items.
#[test]
fn a_long_header_wraps_in_the_popups_width() {
    // The trigger to open, by a press or the secondary button, and the
    // header's text.
    for (trigger, secondary, title) in [
        ("sort", false, LONG_HEADER),
        ("doc", true, LONG_HEADER),
        ("order", false, "Sort by"),
    ] {
        let mut config = EngineConfig {
            viewport: Size::new(px(390.0), px(844.0)),
            ..EngineConfig::new(nsh_testing::windowed_root::<LongTitledMenus>())
        };
        config.environment.os = Os::MacOs;
        config.environment.idiom = Idiom::Desktop;
        let mut app = Headless::start(config).expect("the engine starts");
        app.first_render().unwrap();
        match secondary {
            true => app.right_click(&format!("id:{trigger}")).unwrap(),
            false => app.press(&format!("id:{trigger}")).unwrap(),
        }
        app.wait_for(title).unwrap();
        app.wait(std::time::Duration::from_millis(400)).unwrap();
        let item = app
            .screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.test_id.as_deref() == Some("name"))
            .unwrap_or_else(|| panic!("{trigger}: the first item"))
            .bounds;
        let header = app
            .screen()
            .layout(&format!("text:{title}"))
            .unwrap()
            .unwrap()
            .bounds;
        assert_eq!(
            item.size.width,
            px(128.0),
            "{trigger}: the floor, not the header's width: {item:?}"
        );
        assert!(
            item.origin.x >= px(40.0),
            "{trigger}: it stays where it opened: {item:?}"
        );
        assert!(
            header.size.width <= item.size.width,
            "{trigger}: the header keeps to the popup's width: {header:?} over {item:?}"
        );
        assert_eq!(
            header.size.height > px(30.0),
            title == LONG_HEADER,
            "{trigger}: a long header wraps, a short one does not: {header:?}"
        );
        assert!(
            header.bottom() <= item.origin.y,
            "{trigger}: the items start under all of it: {header:?} over {item:?}"
        );
    }
}

/// A search field over the File menu: the field edits while the pointer
/// opens the menu, whose trigger takes no focus from it (`focusable(false)`,
/// as a toolbar's button on macOS). The text says the item chosen last.
#[component]
fn FieldAndMenu() -> impl IntoElement {
    let chose = signal("none");
    let item = move |label: &'static str| {
        menu_item()
            .accessibility_label(label)
            .on_select(move || chose.set(label))
            .child(text(label))
    };
    view()
        .pt(px(40.0))
        .pl(px(40.0))
        .gap(px(8.0))
        .child(input().test_id("search").w(px(160.0)).h(px(28.0)))
        .child(
            menu()
                .trigger(
                    view()
                        .test_id("file")
                        .focusable(false)
                        .w(px(80.0))
                        .h(px(30.0))
                        .child(text("File")),
                )
                .child(item("Open"))
                .child(item("Save")),
        )
        .child(text(move || format!("chose:{}", chose.get())))
}

#[test]
fn a_menu_the_pointer_opens_over_an_editing_field_takes_the_arrows() {
    let mut app = start_with(nsh_testing::windowed_root::<FieldAndMenu>());
    app.app.type_text("id:search", "ab").unwrap();
    app.app.press("id:file").unwrap();
    app.app.wait_for("Open").unwrap();
    // Down focuses the first item, not the field's caret; Return chooses it.
    app.app.press_key("down").unwrap();
    app.app.press_key("down").unwrap();
    app.app.press_key("enter").unwrap();
    app.app.wait_for("text:chose:Save").unwrap();
    assert_eq!(
        app.app.screen().input_text("id:search").unwrap(),
        Some("ab")
    );
    // Home goes in too.
    app.app.press("id:file").unwrap();
    app.app.wait_for("Open").unwrap();
    app.app.press_key("home").unwrap();
    app.app.press_key("enter").unwrap();
    app.app.wait_for("text:chose:Open").unwrap();
}

#[test]
fn a_menu_the_pointer_opens_over_an_editing_field_takes_the_letters() {
    let mut app = start_with(nsh_testing::windowed_root::<FieldAndMenu>());
    app.app.type_text("id:search", "ab").unwrap();
    // While the menu is closed the field types what the keys type.
    app.app.press_char("c").unwrap();
    assert_eq!(
        app.app.screen().input_text("id:search").unwrap(),
        Some("abc")
    );
    // Open, a letter moves the focus to the item it starts, as the arrows
    // enter the menu: the field keeps its text.
    app.app.press("id:file").unwrap();
    app.app.wait_for("Open").unwrap();
    app.app.press_char("s").unwrap();
    app.app.press_key("enter").unwrap();
    app.app.wait_for("text:chose:Save").unwrap();
    assert_eq!(
        app.app.screen().input_text("id:search").unwrap(),
        Some("abc")
    );
}

/// A menu with a filter field of its own above its items.
#[component]
fn FilteredMenu() -> impl IntoElement {
    let chose = signal("none");
    let item = move |label: &'static str| {
        menu_item()
            .accessibility_label(label)
            .on_select(move || chose.set(label))
            .child(text(label))
    };
    view()
        .pt(px(40.0))
        .pl(px(40.0))
        .child(
            menu()
                .trigger(
                    view()
                        .test_id("file")
                        .w(px(80.0))
                        .h(px(30.0))
                        .child(text("File")),
                )
                .child(input().test_id("filter").w(px(120.0)).h(px(28.0)))
                .child(item("Open"))
                .child(item("Save")),
        )
        .child(text(move || format!("chose:{}", chose.get())))
}

#[test]
fn a_field_in_the_menu_keeps_its_arrows() {
    let mut app = start_with(nsh_testing::windowed_root::<FilteredMenu>());
    app.app.press("id:file").unwrap();
    app.app.wait_for("Open").unwrap();
    app.app.type_text("id:filter", "op").unwrap();
    // The field's caret takes them: no item gets the focus, so Return
    // chooses nothing.
    app.app.press_key("down").unwrap();
    app.app.press_key("home").unwrap();
    app.app.press_key("enter").unwrap();
    assert!(app.app.shows("chose:none"));
    assert!(app.app.shows("Open"), "still open");
}

/// Opens the File menu with `key` on its focused trigger, then presses
/// the item the keyboard focus is on (Space).
fn open_with_key_and_choose(key: &str) -> App {
    let mut app = start_with(nsh_testing::windowed_root::<FileMenu>());
    app.app.press_key("tab").unwrap();
    app.app.press_key(key).unwrap();
    app.app.wait_for("Open").unwrap();
    app.app.press_key("space").unwrap();
    app
}

#[test]
fn opening_from_the_keyboard_focuses_the_first_enabled_item() {
    for key in ["enter", "space", "down"] {
        let mut app = open_with_key_and_choose(key);
        app.app
            .wait_for("text:chose:Open")
            .unwrap_or_else(|e| panic!("{key}: {e}"));
    }
}

#[test]
fn up_on_the_trigger_focuses_the_last_item() {
    let mut app = open_with_key_and_choose("up");
    app.app.wait_for("text:chose:Quit").unwrap();
}

/// A Share menu whose one item is a submenu, Mail, with one item. The text
/// says the item chosen last.
#[component]
fn ShareMenu() -> impl IntoElement {
    let chose = signal("none");
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            menu()
                .trigger(
                    view()
                        .test_id("share")
                        .w(px(80.0))
                        .h(px(30.0))
                        .child(text("Share")),
                )
                .child(
                    submenu().trigger(text("Mail")).child(
                        menu_item()
                            .accessibility_label("To a contact")
                            .on_select(move || chose.set("contact"))
                            .child(text("To a contact")),
                    ),
                ),
        )
        .child(text(move || format!("chose:{}", chose.get())))
}

/// With no plain item among them, a submenu's trigger takes the focus an
/// opening from the keyboard asks for, once it is laid out: the menu's
/// items are made after the opening, when nothing is there to focus yet.
/// On a desktop and in a terminal, which draws the trigger as a row of its
/// own.
#[test]
fn opening_from_the_keyboard_focuses_a_submenu_trigger_as_an_item() {
    for idiom in [Idiom::Desktop, Idiom::Terminal] {
        for key in ["enter", "space", "down", "up"] {
            let mut config = EngineConfig {
                viewport: Size::new(px(390.0), px(844.0)),
                ..EngineConfig::new(nsh_testing::windowed_root::<ShareMenu>())
            };
            config.environment.os = Os::Linux;
            config.environment.idiom = idiom;
            let mut app = Headless::start(config).expect("the engine starts");
            app.first_render().unwrap();
            app.press_key("tab").unwrap();
            app.press_key(key).unwrap();
            app.wait_for("Mail").unwrap();
            // Right opens the submenu of the trigger with the focus, at its
            // item.
            app.press_key("right").unwrap();
            app.wait_for("To a contact")
                .unwrap_or_else(|e| panic!("{idiom:?} {key}: {e}"));
            app.press_key("space").unwrap();
            app.wait_for("text:chose:contact")
                .unwrap_or_else(|e| panic!("{idiom:?} {key}: {e}"));
        }
    }
}

#[test]
fn escape_and_a_choice_give_the_focus_back_to_the_trigger() {
    let mut app = start_with(nsh_testing::windowed_root::<FileMenu>());
    app.app.press_key("tab").unwrap();
    app.app.press_key("enter").unwrap();
    app.app.wait_for("Open").unwrap();
    // Escape closes it, and the focus, gone with its item, is the
    // trigger's again: its keys open it once more.
    app.app.press_key("escape").unwrap();
    app.app
        .wait_for_gone("Open", std::time::Duration::from_secs(2))
        .unwrap();
    app.app.press_key("enter").unwrap();
    app.app.wait_for("Open").unwrap();
    // So does a choice.
    app.app.press_key("space").unwrap();
    app.app.wait_for("text:chose:Open").unwrap();
    app.app
        .wait_for_gone("Save", std::time::Duration::from_secs(2))
        .unwrap();
    app.app.press_key("up").unwrap();
    app.app.wait_for("Quit").unwrap();
}

#[test]
fn a_press_on_the_trigger_focuses_no_item() {
    let mut app = start_with(nsh_testing::windowed_root::<FileMenu>());
    app.app.press("id:file").unwrap();
    app.app.wait_for("Open").unwrap();
    app.app.press_key("space").unwrap();
    assert!(app.app.shows("chose:none"), "no item had the focus");
    assert!(app.app.shows("Open"), "still open");
}

#[test]
fn after_a_press_the_arrows_home_and_end_focus_an_end_of_the_enabled_items() {
    // New is disabled: Down and Home go past it to Open. Once an item has
    // the focus, its own keys move on from it (Down twice: Save).
    for (keys, chosen) in [
        (&["down"][..], "Open"),
        (&["home"][..], "Open"),
        (&["up"][..], "Quit"),
        (&["end"][..], "Quit"),
        (&["down", "down"][..], "Save"),
        (&["up", "up"][..], "Save"),
        (&["end", "home"][..], "Open"),
    ] {
        let mut app = start_with(nsh_testing::windowed_root::<FileMenu>());
        app.app.press("id:file").unwrap();
        app.app.wait_for("Open").unwrap();
        for key in keys {
            app.app.press_key(key).unwrap();
        }
        app.app.press_key("space").unwrap();
        app.app
            .wait_for(&format!("text:chose:{chosen}"))
            .unwrap_or_else(|e| panic!("{keys:?}: {e}"));
    }
}

#[test]
fn after_a_press_and_an_arrow_escape_leaves_the_focus_where_it_was() {
    let mut app = start_with(nsh_testing::windowed_root::<FileMenu>());
    app.app.press("id:file").unwrap();
    app.app.wait_for("Open").unwrap();
    app.app.press_key("down").unwrap();
    app.app.press_key("escape").unwrap();
    app.app
        .wait_for_gone("Open", std::time::Duration::from_secs(2))
        .unwrap();
    // A press opened it, so the trigger never had the focus and does not
    // get it now: the arrows are not the trigger's, Up opens nothing.
    app.app.press_key("up").unwrap();
    assert!(!app.app.shows("Quit"));
}

#[test]
fn on_windows_after_a_press_and_an_arrow_escape_gives_the_focus_to_the_trigger() {
    // A press focuses a button there, as native buttons do: the trigger
    // takes the focus back, so its arrows open the menu again.
    let mut app = start_on(nsh_testing::windowed_root::<FileMenu>(), Os::Windows);
    app.app.press("id:file").unwrap();
    app.app.wait_for("Open").unwrap();
    app.app.press_key("down").unwrap();
    app.app.press_key("escape").unwrap();
    app.app
        .wait_for_gone("Open", std::time::Duration::from_secs(2))
        .unwrap();
    app.app.press_key("up").unwrap();
    app.app.wait_for("Quit").unwrap();
}

#[test]
fn after_a_press_on_the_focused_trigger_escape_gives_it_the_focus_back() {
    let mut app = start_with(nsh_testing::windowed_root::<FileMenu>());
    // Tab gave the trigger the focus before the press: it gets it back.
    app.app.press_key("tab").unwrap();
    app.app.press("id:file").unwrap();
    app.app.wait_for("Open").unwrap();
    app.app.press_key("down").unwrap();
    app.app.press_key("escape").unwrap();
    app.app
        .wait_for_gone("Open", std::time::Duration::from_secs(2))
        .unwrap();
    // Closed, the arrows are the trigger's again: Up opens it at Quit.
    app.app.press_key("up").unwrap();
    app.app.wait_for("Quit").unwrap();
    app.app.press_key("space").unwrap();
    app.app.wait_for("text:chose:Quit").unwrap();
}

/// A menu whose Rename item moves the keyboard focus to a field outside
/// it, as a choice that starts editing in place does, and a Copy item that
/// moves nothing; its `open` the app's when `controlled` (the choice's
/// focus and the closing then come in one turn). The trigger and the field
/// log the focus they take.
#[derive(Clone, PartialEq, Props)]
struct RenameMenuProps {
    /// The app owns `open`, following `onOpenChange`.
    controlled: bool,
    /// The field is a text input, not a view that takes the focus.
    input: bool,
}

#[component]
fn RenameMenu(props: RenameMenuProps) -> impl IntoElement {
    let (controlled, is_input) = (props.controlled, props.input);
    let log = signal(String::from("focus"));
    let note = move |what: &'static str| log.update(|log| log.push_str(what));
    let field = element_ref();
    let open = signal(false);
    let menu = menu();
    let menu = if controlled {
        menu.open(move || Some(open.get()))
            .on_open_change(move |e: &MenuEvent| {
                if let MenuEvent::OpenChange(next, _) = e {
                    open.set(*next);
                }
            })
    } else {
        menu
    };
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            menu.trigger(
                view()
                    .test_id("actions")
                    .w(px(80.0))
                    .h(px(30.0))
                    .on_focus(move |_: &()| note(" trigger"))
                    .child(text("Actions")),
            )
            .child(
                menu_item()
                    .on_select(move || field.focus())
                    .child(text("Rename")),
            )
            .child(menu_item().child(text("Copy"))),
        )
        .child(if is_input {
            input()
                .element_ref(&field)
                .test_id("field")
                .w(px(120.0))
                .h(px(30.0))
                .on_focus(move |_: &()| note(" field"))
                .into_element()
        } else {
            view()
                .element_ref(&field)
                .test_id("field")
                .focusable(true)
                .w(px(120.0))
                .h(px(30.0))
                .on_focus(move |_: &()| note(" field"))
                .into_element()
        })
        .child(text(move || log.get()))
}

#[test]
fn a_choice_that_moves_the_focus_out_of_the_menu_keeps_it_there() {
    for (controlled, input, os) in [
        (false, false, Os::MacOs),
        (true, false, Os::MacOs),
        (true, true, Os::MacOs),
        (true, true, Os::Linux),
        (false, true, Os::Linux),
    ] {
        let case = format!("controlled {controlled}, input {input}, {os:?}");
        let mut app = start_on(
            nsh_testing::windowed_root_with::<RenameMenu>(move || RenameMenuProps {
                controlled,
                input,
            }),
            os,
        );
        app.app.press_key("tab").unwrap();
        app.app.wait_for("text:focus trigger").unwrap();
        app.app.press_key("enter").unwrap();
        app.app.wait_for("Rename").unwrap();
        // Rename has the focus: choosing it moves the focus to the field,
        // and the menu closing leaves it there instead of taking it back
        // to its trigger.
        app.app.press_key("enter").unwrap();
        app.app
            .wait_for_gone("Rename", std::time::Duration::from_secs(2))
            .unwrap();
        app.app.wait(std::time::Duration::from_millis(300)).unwrap();
        assert!(
            app.app.shows("focus trigger field"),
            "{case}: the focus stayed on the field: {:?}",
            app.app.screen().texts()
        );
        // A choice that moves nothing still gives it back to the trigger.
        app.app.press_key("shift+tab").unwrap();
        app.app
            .wait_for("text:focus trigger field trigger")
            .unwrap_or_else(|e| panic!("{case}: {e}"));
        app.app.press_key("enter").unwrap();
        app.app.wait_for("Copy").unwrap();
        app.app.press_key("down").unwrap();
        app.app.press_key("enter").unwrap();
        app.app
            .wait_for_gone("Copy", std::time::Duration::from_secs(2))
            .unwrap();
        app.app
            .wait_for("text:focus trigger field trigger trigger")
            .unwrap_or_else(|e| panic!("{case}: {e}"));
    }
}

/// A popup with a Rename choice that makes a field with `autoFocus`, as one
/// that starts editing in place does; the popup's `open` is the app's when
/// `controlled` (the field is then made in the commit that closes it). The
/// text logs the focus the trigger and the field take and lose.
#[derive(Clone, PartialEq, Props)]
struct EditPopupProps {
    controlled: bool,
    popover: bool,
    /// The field is in a dialog the choice opens, not on the page.
    in_dialog: bool,
    /// The field is hidden: it cannot take the focus.
    hidden: bool,
}

#[component]
fn EditPopup(props: EditPopupProps) -> impl IntoElement {
    let (in_dialog, hidden) = (props.in_dialog, props.hidden);
    let log = signal(String::from("focus"));
    let note = move |what: &'static str| log.update(|log| log.push_str(what));
    let (open, editing) = (signal(false), signal(false));
    let trigger = view()
        .test_id("actions")
        .w(px(80.0))
        .h(px(30.0))
        .on_focus(move |_: &()| note(" trigger"))
        .child(text("Actions"));
    let popup = if props.popover {
        let mut popover = popover();
        if props.controlled {
            popover =
                popover
                    .open(move || Some(open.get()))
                    .on_open_change(move |e: &PopoverEvent| {
                        if let PopoverEvent::OpenChange(next, _) = e {
                            open.set(*next);
                        }
                    });
        }
        popover
            .trigger(trigger)
            .child(
                view()
                    .test_id("rename")
                    .on_press(move || {
                        editing.set(true);
                        open.set(false);
                    })
                    .child(text("Rename")),
            )
            .into_element()
    } else {
        let mut menu = menu();
        if props.controlled {
            menu = menu
                .open(move || Some(open.get()))
                .on_open_change(move |e: &MenuEvent| {
                    if let MenuEvent::OpenChange(next, _) = e {
                        open.set(*next);
                    }
                });
        }
        menu.trigger(trigger)
            .child(
                menu_item()
                    .on_select(move || editing.set(true))
                    .child(text("Rename")),
            )
            .into_element()
    };
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            // Configured again as the choice is made, it does not ask for
            // the focus again.
            input()
                .auto_focus(true)
                .placeholder(move || if editing.get() { "Renaming" } else { "Name" })
                .w(px(120.0))
                .h(px(30.0)),
        )
        .child(popup)
        .child(when(
            move || editing.get(),
            move || {
                let field = input()
                    .test_id("field")
                    .auto_focus(true)
                    .w(px(120.0))
                    .h(px(30.0))
                    .on_focus(move |_: &()| note(" field"))
                    .on_blur(move |_: &()| note(" blur"));
                if in_dialog {
                    dialog().label("Rename").child(field).into_element()
                } else {
                    view()
                        .style_when(move || hidden, |s| s.invisible())
                        .child(field)
                        .into_element()
                }
            },
        ))
        .child(text(move || log.get()))
}

/// Opens an [`EditPopup`] on `os` and chooses Rename, with the pointer or
/// the keys, the focus in the field before the trigger as it opens. What the log
/// says since it opened, whether what is typed then is the field's, and
/// how many views the choice told to take the focus.
fn choose_rename(props: EditPopupProps, os: Os, pointer: bool) -> (String, bool, usize) {
    let popover = props.popover;
    let mut app = start_on(
        nsh_testing::windowed_root_with::<EditPopup>(move || props.clone()),
        os,
    );
    if pointer {
        app.app.press("id:actions").unwrap();
        app.app.wait_for("Rename").unwrap();
        app.app.hover("text:Rename").unwrap();
    } else {
        app.app.press_key("tab").unwrap();
        app.app.press_key("enter").unwrap();
        app.app.wait_for("Rename").unwrap();
        if popover {
            // Unlike a menu, it leaves the focus on its trigger.
            app.app.press_key("tab").unwrap();
        }
    }
    let focuses = |app: &App| {
        let commands = app.app.screen().commands().iter();
        commands.filter(|(_, c)| *c == Command::Focus).count()
    };
    let told = focuses(&app);
    let log = |app: &App| {
        let texts = app.app.screen().texts();
        let log = texts.iter().find(|t| t.starts_with("focus"));
        log.expect("the log").to_string()
    };
    let before = log(&app);
    if pointer {
        app.app.press("text:Rename").unwrap();
    } else {
        app.app.press_key("enter").unwrap();
    }
    app.app.wait(std::time::Duration::from_millis(100)).unwrap();
    let after = log(&app)[before.len()..].to_string();
    let told = focuses(&app) - told;
    app.app.press_key("x").unwrap();
    let typed = app.app.screen().input_field_text("id:field").unwrap() == Some("x");
    (after, typed, told)
}

#[test]
fn a_choice_that_makes_an_auto_focused_field_leaves_the_focus_in_it() {
    // #7994: the field takes the focus with no command of the app's, and
    // the popup closing in the same commit took it back.
    let mut wrong = Vec::new();
    for os in [Os::Windows, Os::Linux, Os::MacOs] {
        for controlled in [false, true] {
            for (popover, in_dialog) in [(false, false), (false, true), (true, false), (true, true)]
            {
                // Only the app closes a popover on a press in it.
                if popover && !controlled {
                    continue;
                }
                for pointer in [true, false] {
                    let props = EditPopupProps {
                        controlled,
                        popover,
                        in_dialog,
                        hidden: false,
                    };
                    let took = choose_rename(props, os, pointer);
                    if took != (" field".to_owned(), true, 0) {
                        wrong.push(format!(
                            "{os:?}, controlled {controlled}, popover {popover}, \
                             in_dialog {in_dialog}, pointer {pointer}: {took:?}"
                        ));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_choice_that_makes_a_hidden_auto_focused_field_gives_the_focus_back() {
    // The field takes no focus while hidden: the trigger gets it.
    for controlled in [false, true] {
        let props = EditPopupProps {
            controlled,
            popover: false,
            in_dialog: false,
            hidden: true,
        };
        let (log, ..) = choose_rename(props, Os::Linux, false);
        assert!(
            log.ends_with(" trigger"),
            "controlled {controlled}: {log:?}"
        );
    }
}

/// A menu whose choice opens a window with a field that has `autoFocus`.
#[component]
fn FindMenu() -> impl IntoElement {
    menu()
        .trigger(
            view()
                .test_id("actions")
                .w(px(80.0))
                .h(px(30.0))
                .child(text("Actions")),
        )
        .child(
            menu_item()
                .on_select(|| {
                    open_window(window().id("find").content(|| input().auto_focus(true)));
                })
                .child(text("Find")),
        )
}

#[test]
fn a_choice_that_makes_an_auto_focused_field_in_a_window_gives_the_focus_back() {
    // Each window has its own focus: the page's goes back to the trigger.
    let mut app = start_on(nsh_testing::windowed_root::<FindMenu>(), Os::Linux);
    app.app.press_key("tab").unwrap();
    app.app.press_key("enter").unwrap();
    app.app.wait_for("Find").unwrap();
    let trigger = app.app.screen().press_target("id:actions").unwrap();
    let told = |app: &App| {
        let commands = app.app.screen().commands().iter();
        commands
            .filter(|(id, c)| Some(*id) == trigger && *c == Command::Focus)
            .count()
    };
    let before = told(&app);
    app.app.press_key("enter").unwrap();
    app.app.wait(std::time::Duration::from_millis(300)).unwrap();
    let made = app.seen.lock().unwrap().items.join("\n");
    assert!(made.contains("auto_focus: true"), "the window opened");
    assert_eq!(told(&app), before + 1);
}

/// A More menu whose Delete item opens a dialog confirming with Return,
/// as a destructive choice asks first. The text logs what was done.
#[component]
fn DeleteMenu() -> impl IntoElement {
    let confirming = signal(false);
    let log = signal(String::from("log"));
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            menu()
                .trigger(
                    view()
                        .test_id("more")
                        .w(px(80.0))
                        .h(px(30.0))
                        .child(text("More")),
                )
                .child(
                    menu_item()
                        .on_select(move || confirming.set(true))
                        .child(text("Delete")),
                )
                .child(menu_item().child(text("Rename"))),
        )
        .child(text(move || log.get()))
        .child(when(
            move || confirming.get(),
            move || {
                on_key("enter", move |_| {
                    log.update(|log| log.push_str(" confirmed"));
                    confirming.set(false);
                });
                dialog()
                    .label("Delete the file?")
                    .child(view().child(text("Really delete?")))
            },
        ))
}

#[test]
fn return_confirms_a_dialog_a_keyboard_menu_opened() {
    let mut app = start_with(nsh_testing::windowed_root::<DeleteMenu>());
    app.app.press_key("tab").unwrap();
    app.app.press_key("enter").unwrap();
    app.app.wait_for("Delete").unwrap();
    // Delete has the focus: choosing it opens the dialog as the menu
    // closes, its focus going back to the trigger under the dialog.
    app.app.press_key("enter").unwrap();
    app.app.wait_for("Really delete?").unwrap();
    app.app
        .wait_for_gone("Rename", std::time::Duration::from_secs(2))
        .unwrap();
    // Return is the dialog's, not the menu button's under it.
    app.app.press_key("enter").unwrap();
    app.app.wait_for("text:log confirmed").unwrap();
    app.app
        .wait_for_gone("Really delete?", std::time::Duration::from_secs(2))
        .unwrap();
    app.app.wait(std::time::Duration::from_millis(300)).unwrap();
    assert!(!app.app.shows("Rename"), "the menu did not open again");
}

#[test]
fn a_choice_typed_ahead_of_a_key_move_still_gives_the_focus_back_to_the_trigger() {
    // Down and Return in one batch: Down moves the focus to Copy, Return
    // chooses it, and the menu closes, all in one commit. The move into
    // the closing menu is not the app's: the focus goes back to the
    // trigger, not to an item on its way out.
    for controlled in [false, true] {
        let mut app = start_on(
            nsh_testing::windowed_root_with::<RenameMenu>(move || RenameMenuProps {
                controlled,
                input: false,
            }),
            Os::MacOs,
        );
        app.app.press_key("tab").unwrap();
        app.app.wait_for("text:focus trigger").unwrap();
        app.app.press_key("enter").unwrap();
        app.app.wait_for("Rename").unwrap();
        app.app.press_keys(&["down", "enter"]).unwrap();
        app.app
            .wait_for_gone("Copy", std::time::Duration::from_secs(2))
            .unwrap();
        app.app
            .wait_for("text:focus trigger trigger")
            .unwrap_or_else(|e| panic!("controlled {controlled}: {e}"));
    }
}

#[test]
fn page_down_and_page_up_go_to_the_last_and_first_enabled_items_and_stop() {
    // Every item is in view: a page is all of them. New is disabled, so
    // Page Up stops at Open; neither goes around.
    for (keys, chosen) in [
        (&["pagedown"][..], "Quit"),
        (&["pageup"][..], "Open"),
        (&["down", "pagedown"][..], "Quit"),
        (&["pagedown", "pagedown"][..], "Quit"),
        (&["end", "pageup"][..], "Open"),
        (&["pageup", "pageup"][..], "Open"),
    ] {
        let mut app = start_with(nsh_testing::windowed_root::<FileMenu>());
        app.app.press("id:file").unwrap();
        app.app.wait_for("Open").unwrap();
        for key in keys {
            app.app.press_key(key).unwrap();
        }
        app.app.press_key("space").unwrap();
        app.app
            .wait_for(&format!("text:chose:{chosen}"))
            .unwrap_or_else(|e| panic!("{keys:?}: {e}"));
    }
}

#[test]
fn the_keys_start_at_the_item_the_pointer_is_on() {
    // The pointer on Save, the third item: Down goes on to Quit, Up back
    // to Open, Space chooses Save itself.
    for (key, chosen) in [("down", "Quit"), ("up", "Open"), ("space", "Save")] {
        let mut app = start_with(nsh_testing::windowed_root::<FileMenu>());
        app.app.press("id:file").unwrap();
        app.app.wait_for("Open").unwrap();
        app.app.hover("label:Save").unwrap();
        app.app.press_key(key).unwrap();
        if key != "space" {
            app.app.press_key("space").unwrap();
        }
        app.app
            .wait_for(&format!("text:chose:{chosen}"))
            .unwrap_or_else(|e| panic!("{key}: {e}"));
    }
}

#[test]
fn the_pointer_moves_on_from_the_item_the_keys_reached() {
    // Down three times reaches Quit; the pointer then on Open: Down is
    // Save, the item after Open.
    let mut app = start_with(nsh_testing::windowed_root::<FileMenu>());
    app.app.press("id:file").unwrap();
    app.app.wait_for("Open").unwrap();
    app.app.press_key("down").unwrap();
    app.app.press_key("down").unwrap();
    app.app.press_key("down").unwrap();
    app.app.hover("label:Open").unwrap();
    app.app.press_key("down").unwrap();
    app.app.press_key("space").unwrap();
    app.app.wait_for("text:chose:Save").unwrap();
}

#[test]
fn the_pointer_leaving_the_items_leaves_none_for_the_keys() {
    // The pointer on Save, then off the menu: the item it left is no
    // longer the keys' start, so Down goes to the first enabled item.
    let mut app = start_with(nsh_testing::windowed_root::<FileMenu>());
    app.app.press("id:file").unwrap();
    app.app.wait_for("Open").unwrap();
    app.app.hover("label:Save").unwrap();
    app.app.hover("id:file").unwrap();
    app.app.press_key("down").unwrap();
    app.app.press_key("space").unwrap();
    app.app.wait_for("text:chose:Open").unwrap();
}

/// A menu whose middle item, Refresh, keeps it open and makes itself
/// again when chosen: Open, Refresh, Quit. The texts say the item chosen
/// last and how often Refresh was made.
#[component]
fn RefreshMenu() -> impl IntoElement {
    let (chose, made) = (signal("none"), signal(0u32));
    let item = move |label: &'static str| {
        menu_item()
            .accessibility_label(label)
            .on_select(move || chose.set(label))
            .child(text(label))
    };
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            menu()
                .trigger(
                    view()
                        .test_id("file")
                        .w(px(80.0))
                        .h(px(30.0))
                        .child(text("File")),
                )
                .child(item("Open"))
                .child(dynamic(move || {
                    made.get();
                    vec![
                        menu_item()
                            .accessibility_label("Refresh")
                            .close_on_select(false)
                            .on_select(move || made.update(|n| *n += 1))
                            .child(text("Refresh"))
                            .into_element(),
                    ]
                }))
                .child(item("Quit")),
        )
        .child(text(move || format!("chose:{}", chose.get())))
        .child(text(move || format!("made:{}", made.get())))
}

#[test]
fn an_item_made_again_under_a_still_pointer_leaves_the_keys_a_start() {
    // The pointer on Refresh, which is made again when chosen: the item
    // the pointer moved over is gone and the pointer has not moved, so
    // Down starts from none and goes to the first enabled item, not
    // nowhere.
    let mut app = start_with(nsh_testing::windowed_root::<RefreshMenu>());
    app.app.press("id:file").unwrap();
    app.app.wait_for("Open").unwrap();
    app.app.hover("label:Refresh").unwrap();
    app.app.press("label:Refresh").unwrap();
    app.app.wait_for("text:made:1").unwrap();
    assert!(app.app.shows("Refresh"), "still open");
    app.app.press_key("down").unwrap();
    app.app.press_key("space").unwrap();
    app.app.wait_for("text:chose:Open").unwrap();
}

/// A document whose context menu's first item is disabled: New
/// (disabled), Rename, Delete. The text says the item chosen last and how
/// the last `onContextMenu` of a plain view beside it came.
#[component]
fn DocumentMenu() -> impl IntoElement {
    let chose = signal("none");
    let asked = signal(String::from("none"));
    let item = move |label: &'static str, disabled: bool| {
        menu_item()
            .accessibility_label(label)
            .disabled(disabled)
            .on_select(move || chose.set(label))
            .child(text(label))
    };
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            context_menu()
                .trigger(
                    view()
                        .test_id("doc")
                        .focusable(true)
                        .w(px(80.0))
                        .h(px(30.0))
                        .child(text("Document")),
                )
                .child(item("New", true))
                .child(item("Rename", false))
                .child(item("Delete", false)),
        )
        .child(
            view()
                .test_id("plain")
                .focusable(true)
                .w(px(60.0))
                .h(px(20.0))
                .on_context_menu(move |e: &ContextMenuEvent| {
                    let by = e.pointer_type.map_or("keyboard", PointerType::name);
                    asked.set(format!(
                        "{by} {} {}",
                        e.position.x.0.round(),
                        e.position.y.0.round()
                    ));
                }),
        )
        .child(text(move || format!("chose:{}", chose.get())))
        .child(text(move || format!("asked:{}", asked.get())))
}

#[test]
fn shift_f10_opens_a_context_menu_at_its_first_enabled_item() {
    for os in [Os::Web, Os::Linux] {
        let mut app = start_on(nsh_testing::windowed_root::<DocumentMenu>(), os);
        app.app.press_key("tab").unwrap();
        app.app.press_key("shift+f10").unwrap();
        app.app.wait_for("Rename").unwrap();
        app.app.press_key("space").unwrap();
        app.app.wait_for("text:chose:Rename").unwrap();
    }
}

#[test]
fn the_arrow_keys_move_between_enabled_items_and_wrap_around() {
    for os in [Os::Web, Os::Linux] {
        // Down past Delete wraps to Rename (New is disabled); Up from
        // there goes back to Delete; Home and End go to the ends.
        for (keys, chosen) in [
            (&["down"][..], "Delete"),
            (&["down", "down"][..], "Rename"),
            (&["up"][..], "Delete"),
            (&["end", "home"][..], "Rename"),
            (&["end"][..], "Delete"),
        ] {
            let mut app = start_on(nsh_testing::windowed_root::<DocumentMenu>(), os);
            app.app.press_key("tab").unwrap();
            app.app.press_key("shift+f10").unwrap();
            app.app.wait_for("Rename").unwrap();
            for key in keys {
                app.app.press_key(key).unwrap();
            }
            app.app.press_key("space").unwrap();
            app.app.wait_for(&format!("text:chose:{chosen}")).unwrap();
        }
    }
}

/// A context menu whose trigger the app focuses.
#[component]
fn FocusedMenu() -> impl IntoElement {
    let doc = element_ref();
    view()
        .pt(px(100.0))
        .child(
            view()
                .test_id("focus")
                .size(px(40.0))
                .on_press(move |_: &()| doc.focus()),
        )
        .child(
            context_menu()
                .trigger(
                    view()
                        .element_ref(&doc)
                        .focusable(true)
                        .size(px(40.0))
                        .child(text("Document")),
                )
                .child(menu_item().child(text("Rename"))),
        )
}

#[test]
fn shift_f10_opens_a_context_menu_on_android() {
    let mut app = start_on(nsh_testing::windowed_root::<FocusedMenu>(), Os::Android);
    app.app.press("id:focus").unwrap();
    app.app.press_key("shift+f10").unwrap();
    app.app.wait_for("Rename").unwrap();
}

#[test]
fn escape_gives_the_focus_back_to_a_context_menus_trigger() {
    for os in [Os::Web, Os::Linux] {
        let mut app = start_on(nsh_testing::windowed_root::<DocumentMenu>(), os);
        app.app.press_key("tab").unwrap();
        app.app.press_key("shift+f10").unwrap();
        app.app.wait_for("Rename").unwrap();
        app.app.press_key("escape").unwrap();
        app.app
            .wait_for_gone("Rename", std::time::Duration::from_secs(5))
            .unwrap();
        // The trigger has it again: the same key opens the menu again.
        app.app.press_key("shift+f10").unwrap();
        app.app.wait_for("Rename").unwrap();
    }
}

#[test]
fn a_secondary_click_opens_a_context_menu_with_no_item_focused() {
    let mut app = start_on(nsh_testing::windowed_root::<DocumentMenu>(), Os::Web);
    app.app.right_click("id:doc").unwrap();
    app.app.wait_for("Rename").unwrap();
    app.app.press_key("space").unwrap();
    assert!(app.app.shows("chose:none"), "no item had the focus");
    assert!(app.app.shows("Rename"), "still open");
}

#[test]
fn after_a_secondary_click_down_focuses_the_first_enabled_item() {
    for (key, chosen) in [("down", "Rename"), ("up", "Delete")] {
        let mut app = start_on(nsh_testing::windowed_root::<DocumentMenu>(), Os::Web);
        app.app.right_click("id:doc").unwrap();
        app.app.wait_for("Rename").unwrap();
        app.app.press_key(key).unwrap();
        app.app.press_key("space").unwrap();
        app.app
            .wait_for(&format!("text:chose:{chosen}"))
            .unwrap_or_else(|e| panic!("{key}: {e}"));
    }
}

#[test]
fn the_keyboard_asks_for_a_menu_at_the_bottom_start_corner_with_no_pointer() {
    let mut app = start_on(nsh_testing::windowed_root::<DocumentMenu>(), Os::Web);
    app.app.right_click("id:plain").unwrap();
    app.app.wait_for("text:asked:mouse 30 10").unwrap();
    // Tab: the document, then the plain view.
    app.app.press_key("tab").unwrap();
    app.app.press_key("tab").unwrap();
    app.app.press_key("shift+f10").unwrap();
    app.app.wait_for("text:asked:keyboard 0 20").unwrap();
}

#[test]
fn shift_f10_opens_no_context_menu_on_macos() {
    // macOS has no such key. Windows opens the context menu on Shift+F10
    // like its host does (#6097).
    let mut app = start_on(nsh_testing::windowed_root::<DocumentMenu>(), Os::MacOs);
    app.app.press_key("tab").unwrap();
    app.app.press_key("tab").unwrap();
    app.app.press_key("shift+f10").unwrap();
    assert!(app.app.shows("asked:none"), "no context menu");
    assert!(!app.app.shows("Rename"), "no menu open");
}

/// A row that opens a context menu and also takes presses, long presses
/// and their releases; the text counts each.
#[component]
fn PressableRow() -> impl IntoElement {
    let presses = signal(0);
    let ups = signal(0);
    let longs = signal(0);
    view()
        .pt(px(100.0))
        .child(
            context_menu()
                .trigger(
                    view()
                        .test_id("row")
                        .w(px(200.0))
                        .h(px(40.0))
                        .on_press(move || presses.update(|n| *n += 1))
                        .on_press_up(move || ups.update(|n| *n += 1))
                        .on_long_press(move || longs.update(|n| *n += 1))
                        .child(text("Row")),
                )
                .child(menu_item().child(text("Rename"))),
        )
        .child(text(move || {
            format!("p{} u{} l{}", presses.get(), ups.get(), longs.get())
        }))
}

#[test]
fn a_held_finger_opens_the_menu_and_presses_nothing() {
    let mut app = start_on(nsh_testing::windowed_root::<PressableRow>(), Os::Web);
    // The menu opens as the finger holds; lifting it reports no press or
    // release, while the app's own long press is still heard.
    app.app.long_press("id:row").unwrap();
    app.app.wait_for("Rename").unwrap();
    app.app.wait_for("text:p0 u0 l1").unwrap();
}

#[test]
fn a_tap_after_a_held_finger_presses_again() {
    let mut app = start_on(nsh_testing::windowed_root::<PressableRow>(), Os::Web);
    app.app.long_press("id:row").unwrap();
    app.app.wait_for("Rename").unwrap();
    app.app.press_key("escape").unwrap();
    app.app
        .wait_for_gone("Rename", std::time::Duration::from_secs(5))
        .unwrap();
    app.app.press("id:row").unwrap();
    app.app.wait_for("text:p1 u1 l1").unwrap();
}

#[test]
fn a_tap_on_a_context_menus_trigger_still_presses() {
    let mut app = start_on(nsh_testing::windowed_root::<PressableRow>(), Os::Web);
    app.app.press("id:row").unwrap();
    app.app.wait_for("text:p1 u1 l0").unwrap();
    assert!(!app.app.shows("Rename"), "a tap opens no menu");
}

/// Holds a pointer of `pointer_type` still on the row for longer than a
/// long press, as a platform reports it: a touch on the root with the row
/// listening.
fn hold_row(app: &mut App, pointer_type: nsh_core::PointerType) {
    let row = app.seen.lock().unwrap().test_ids["row"];
    let touch = |phase| {
        EventPayload::Touch(Box::new(nsh_core::TouchEvent {
            phase,
            timestamp: 0.0,
            points: vec![nsh_core::TouchPoint {
                id: 1,
                target: row,
                path: if phase == nsh_core::TouchPhase::Start {
                    vec![row]
                } else {
                    Vec::new()
                },
                page: point(px(10.0), px(110.0)),
                location: point(px(10.0), px(10.0)),
                changed: true,
                pointer_type,
                pressure: 0.5,
                tilt_x: 0.0,
                tilt_y: 0.0,
                coalesced: Vec::new(),
                eraser: false,
                barrel: false,
            }],
            modifiers: Default::default(),
            activated: None,
        }))
    };
    let control = app.app.engine().control();
    control.dispatch_event(
        nsh_core::ROOT_ID,
        EventKind::Touch,
        touch(nsh_core::TouchPhase::Start),
    );
    app.app.wait(std::time::Duration::from_millis(600)).unwrap();
}

#[test]
fn a_held_mouse_button_opens_no_context_menu() {
    // Desktops report the mouse as a touch too: holding its button still
    // is a slow click or the start of a drag, not a request for a menu.
    let mut app = start_on(nsh_testing::windowed_root::<PressableRow>(), Os::Windows);
    hold_row(&mut app, nsh_core::PointerType::Mouse);
    assert!(
        !app.app.shows("Rename"),
        "a held mouse button opens no menu"
    );
}

#[test]
fn a_held_finger_or_pen_reported_as_a_touch_opens_the_menu() {
    for pointer_type in [nsh_core::PointerType::Touch, nsh_core::PointerType::Pen] {
        let mut app = start_on(nsh_testing::windowed_root::<PressableRow>(), Os::Windows);
        hold_row(&mut app, pointer_type);
        app.app.wait_for("Rename").unwrap();
    }
}

#[derive(Clone, PartialEq, Props)]
struct RowMenuProps {
    /// The app owns `open`, following `onOpenChange`.
    controlled: bool,
}

/// A row with a context menu (Rename) at (40, 100), 200 by 40, the menu's
/// state its own or the app's; another row below it that takes presses
/// and secondary clicks of its own. The texts say where the popup was
/// placed and how often the app heard it open and close.
#[component]
fn RowMenu(props: RowMenuProps) -> impl IntoElement {
    let open = signal(false);
    let at = signal(String::from("none"));
    let changes = signal(String::new());
    let menu = context_menu();
    let menu = if props.controlled {
        menu.open(move || Some(open.get()))
    } else {
        menu
    };
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            menu.on_open_change(move |e: &ContextMenuEvents| {
                if let ContextMenuEvents::OpenChange(next, _) = e {
                    open.set(*next);
                    changes.update(|c| c.push(if *next { 'o' } else { 'c' }));
                }
            })
            .on_position(move |e: &ContextMenuEvents| {
                if let ContextMenuEvents::Position(_, bounds, _) = e {
                    at.set(format!("{} {}", bounds.origin.x.0, bounds.origin.y.0));
                }
            })
            .trigger(
                view()
                    .test_id("row")
                    .w(px(200.0))
                    .h(px(40.0))
                    .child(text("Row")),
            )
            .child(
                menu_item()
                    .accessibility_label("Rename")
                    .child(text("Rename")),
            ),
        )
        .child(
            view()
                .test_id("other")
                .w(px(200.0))
                .h(px(40.0))
                .on_press(|| {})
                .on_context_menu(|_: &ContextMenuEvent| {})
                .child(text("Other")),
        )
        .child(text(move || format!("at:{}", at.get())))
        .child(text(move || format!("changes:{}", changes.get())))
}

/// The mouse's secondary button at `page` over the view with test id
/// `test_id`, laid out at `origin`, as the platforms report it.
fn right_click_at(app: &mut App, test_id: &str, origin: Point<Points>, page: Point<Points>) {
    let id = app.seen.lock().unwrap().test_ids[test_id];
    let event = ContextMenuEvent::new(
        point(page.x - origin.x, page.y - origin.y),
        page,
        Default::default(),
        Some(PointerType::Mouse),
    );
    app.app.engine().control().dispatch_event(
        id,
        EventKind::ContextMenu,
        EventPayload::ContextMenu(event),
    );
    app.app.settle();
}

/// Where the row with the menu is.
fn row() -> Point<Points> {
    point(px(40.0), px(100.0))
}

/// Where the other row is.
fn other() -> Point<Points> {
    point(px(40.0), px(140.0))
}

#[test]
fn a_secondary_click_on_the_trigger_of_an_open_context_menu_only_closes_it() {
    for controlled in [false, true] {
        let mut app = start_on(
            nsh_testing::windowed_root_with::<RowMenu>(move || RowMenuProps { controlled }),
            Os::MacOs,
        );
        right_click_at(&mut app, "row", row(), point(px(50.0), px(110.0)));
        app.app.wait_for("Rename").unwrap();
        app.app.wait_for("text:at:50 110").unwrap();
        // Again on the row, somewhere else: the click closes the menu and
        // opens none, as a click outside a platform's menu does.
        right_click_at(&mut app, "row", row(), point(px(200.0), px(130.0)));
        app.app
            .wait_for_gone("Rename", std::time::Duration::from_secs(5))
            .unwrap_or_else(|e| panic!("controlled {controlled}: {e}"));
        app.app.wait_for("text:changes:oc").unwrap();
        // The next one opens it there.
        right_click_at(&mut app, "row", row(), point(px(200.0), px(130.0)));
        app.app.wait_for("text:at:200 130").unwrap();
        app.app.wait_for("text:changes:oco").unwrap();
        assert_eq!(
            app.app.screen().count("Rename").unwrap(),
            1,
            "controlled {controlled}: one menu"
        );
    }
}

#[test]
fn a_secondary_click_or_a_press_outside_an_open_context_menu_closes_it() {
    for controlled in [false, true] {
        let mut app = start_on(
            nsh_testing::windowed_root_with::<RowMenu>(move || RowMenuProps { controlled }),
            Os::MacOs,
        );
        right_click_at(&mut app, "row", row(), point(px(50.0), px(110.0)));
        app.app.wait_for("Rename").unwrap();
        right_click_at(&mut app, "other", other(), point(px(50.0), px(150.0)));
        app.app
            .wait_for_gone("Rename", std::time::Duration::from_secs(5))
            .unwrap();
        right_click_at(&mut app, "row", row(), point(px(50.0), px(110.0)));
        app.app.wait_for("Rename").unwrap();
        app.app.press("id:other").unwrap();
        app.app
            .wait_for_gone("Rename", std::time::Duration::from_secs(5))
            .unwrap();
        app.app.wait_for("text:changes:ococ").unwrap();
    }
}

#[derive(Clone, PartialEq, Props)]
struct RowMenusProps {
    /// The app owns the menus' `open` and their submenus', following
    /// `onOpenChange`.
    controlled: bool,
    /// B's menu is disabled.
    b_disabled: bool,
}

/// [`RowMenus`] with nothing disabled.
fn rows(controlled: bool) -> Root {
    nsh_testing::windowed_root_with::<RowMenus>(move || RowMenusProps {
        controlled,
        b_disabled: false,
    })
}

/// Two rows whose context menus a press outside leaves open
/// (`closeOnPressOutside` false), as a file list's: row A at (40, 100) and
/// row B at (40, 440), 200 by 40, and below them a view at (40, 480) with a
/// secondary click of its own, then one whose press takes A's menu away
/// (`drop-a`, its row's place kept). Each menu has a submenu, `A more`
/// (`a-more`) with `A deep` in A's. The texts say how often the app heard
/// each menu open and close (`a`, `b`), its submenu's open changes
/// (`a-sub`, `b-sub`), how often the menus tried to close (`cancels`),
/// where A's popup was placed, and the other view's menus.
#[component]
fn RowMenus(props: RowMenusProps) -> impl IntoElement {
    let RowMenusProps {
        controlled,
        b_disabled,
    } = props;
    let cancels = signal(0);
    let at = signal(String::from("none"));
    let menus = signal(0);
    let dropped = signal(false);
    let row = move |id: &'static str, top: f32| {
        let open = signal(false);
        let changes = signal(String::new());
        let (sub, sub_log) = (signal(false), signal(Vec::<String>::new()));
        let (label, more, more_id, deep) = if id == "a" {
            ("A menu", "A more", "a-more", "A deep")
        } else {
            ("B menu", "B more", "b-more", "B deep")
        };
        let make_menu = move || {
            let menu = context_menu()
                .close_on_press_outside(false)
                .disabled(id == "b" && b_disabled);
            let menu = if controlled {
                menu.open(move || Some(open.get()))
            } else {
                menu
            };
            let sub_menu = submenu();
            let sub_menu = if controlled {
                sub_menu.open(move || Some(sub.get()))
            } else {
                sub_menu
            };
            menu.on_open_change(move |e: &ContextMenuEvents| {
                if let ContextMenuEvents::OpenChange(next, _) = e {
                    open.set(*next);
                    changes.update(|c| c.push(if *next { 'o' } else { 'c' }));
                }
            })
            .on_cancel(move || cancels.update(|c| *c += 1))
            .on_position(move |e: &ContextMenuEvents| {
                if id == "a"
                    && let ContextMenuEvents::Position(_, bounds, _) = e
                {
                    at.set(format!("{} {}", bounds.origin.x.0, bounds.origin.y.0));
                }
            })
            .trigger(view().test_id(id).w(px(200.0)).h(px(40.0)).child(text(id)))
            .child(menu_item().accessibility_label(label).child(text(label)))
            .child(
                sub_menu
                    .on_open_change(move |e: &SubmenuEvent| {
                        let SubmenuEvent::OpenChange(next, reason) = e;
                        sub.set(*next);
                        let state = if *next { "open" } else { "close" };
                        sub_log.update(|l| l.push(format!("{state} {reason:?}")));
                    })
                    .trigger(view().test_id(more_id).h(px(30.0)).child(text(more)))
                    .child(menu_item().accessibility_label(deep).child(text(deep))),
            )
        };
        view()
            .mt(px(top))
            .child(dynamic(move || {
                if id == "a" && dropped.get() {
                    view().w(px(200.0)).h(px(40.0)).into_element()
                } else {
                    make_menu().into_element()
                }
            }))
            .child(text(move || format!("{id}:{}", changes.get())))
            .child(text(move || {
                format!("{id}-sub:{}", sub_log.with(|l| l.join(", ")))
            }))
    };
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(row("a", 0.0))
        .child(row("b", 300.0))
        .child(
            view()
                .test_id("other")
                .w(px(200.0))
                .h(px(40.0))
                .on_press(|| {})
                .on_context_menu(move |_: &ContextMenuEvent| menus.update(|m| *m += 1))
                .child(text("Other")),
        )
        .child(
            view()
                .test_id("drop-a")
                .w(px(200.0))
                .h(px(40.0))
                .on_press(move || dropped.set(true))
                .child(text("Drop A")),
        )
        .child(text(move || format!("cancels:{}", cancels.get())))
        .child(text(move || format!("at:{}", at.get())))
        .child(text(move || format!("menus:{}", menus.get())))
}

/// Where [`RowMenus`]' rows are.
fn row_a() -> Point<Points> {
    point(px(40.0), px(100.0))
}

fn row_b() -> Point<Points> {
    point(px(40.0), px(440.0))
}

fn row_other() -> Point<Points> {
    point(px(40.0), px(480.0))
}

/// Waits for [`RowMenus`]' texts to say the app heard menu A's open
/// changes `a` and menu B's `b`.
fn wait_for_changes(app: &mut App, a: &str, b: &str, case: &str) {
    for text in [format!("text:a:{a}"), format!("text:b:{b}")] {
        app.app
            .wait_for(&text)
            .unwrap_or_else(|e| panic!("{case}: {e}"));
    }
}

#[test]
fn a_secondary_click_on_another_context_menus_trigger_moves_the_menu_there_in_one_click() {
    for os in [Os::MacOs, Os::Windows, Os::Linux, Os::Web] {
        for controlled in [false, true] {
            let case = format!("{os:?}, controlled {controlled}");
            let mut app = start_on(rows(controlled), os);
            right_click_at(&mut app, "a", row_a(), point(px(50.0), px(110.0)));
            app.app.wait_for("A menu").unwrap();
            // One click on B: A's menu hears the press outside, closes as
            // B's opens at the pointer.
            right_click_at(&mut app, "b", row_b(), point(px(60.0), px(450.0)));
            app.app
                .wait_for("B menu")
                .unwrap_or_else(|e| panic!("{case}: {e}"));
            app.app
                .wait_for_gone("A menu", std::time::Duration::from_secs(5))
                .unwrap_or_else(|e| panic!("{case}: {e}"));
            wait_for_changes(&mut app, "oc", "o", &case);
            app.app
                .wait_for("text:cancels:1")
                .unwrap_or_else(|e| panic!("{case}: {e}"));
            // And back to A.
            right_click_at(&mut app, "a", row_a(), point(px(70.0), px(120.0)));
            app.app.wait_for("A menu").unwrap();
            app.app
                .wait_for_gone("B menu", std::time::Duration::from_secs(5))
                .unwrap_or_else(|e| panic!("{case}: {e}"));
            wait_for_changes(&mut app, "oco", "oc", &case);
        }
    }
}

#[test]
fn a_secondary_click_elsewhere_on_its_trigger_opens_a_context_menu_left_open_there() {
    for controlled in [false, true] {
        let mut app = start_on(rows(controlled), Os::MacOs);
        right_click_at(&mut app, "a", row_a(), point(px(50.0), px(110.0)));
        app.app.wait_for("text:at:50 110").unwrap();
        right_click_at(&mut app, "a", row_a(), point(px(200.0), px(130.0)));
        app.app
            .wait_for("text:at:200 130")
            .unwrap_or_else(|e| panic!("controlled {controlled}: {e}"));
        assert_eq!(
            app.app.screen().count("A menu").unwrap(),
            1,
            "controlled {controlled}: one menu"
        );
        wait_for_changes(&mut app, "o", "", &format!("controlled {controlled}"));
    }
}

/// The menu moved to the pointer starts over there: the submenu open in it
/// closes, a controlled one as the app is asked to.
#[test]
fn a_secondary_click_elsewhere_on_its_trigger_closes_the_context_menus_submenu() {
    for controlled in [false, true] {
        let case = format!("controlled {controlled}");
        let mut app = start_on(rows(controlled), Os::MacOs);
        right_click_at(&mut app, "a", row_a(), point(px(50.0), px(110.0)));
        app.app.wait_for("A menu").unwrap();
        app.app.hover("id:a-more").unwrap();
        app.app
            .wait_for("A deep")
            .unwrap_or_else(|e| panic!("{case}: {e}"));
        right_click_at(&mut app, "a", row_a(), point(px(200.0), px(130.0)));
        app.app
            .wait_for("text:at:200 130")
            .unwrap_or_else(|e| panic!("{case}: {e}"));
        app.app
            .wait_for_gone("A deep", std::time::Duration::from_secs(5))
            .unwrap_or_else(|e| panic!("{case}: {e}"));
        app.app
            .wait_for("text:a-sub:open Hover, close ContextMenu")
            .unwrap_or_else(|e| panic!("{case}: {e}"));
        assert!(app.app.shows("A more"), "{case}: the menu stays open");
        wait_for_changes(&mut app, "o", "", &case);
    }
}

/// The pointer resting on a submenu's trigger as the menu moves away opens
/// nothing once the opening delay is over: the menu starts over.
#[test]
fn a_secondary_click_elsewhere_on_its_trigger_drops_a_pending_submenu_opening() {
    let clock = nsh_engine::Clock::manual(std::time::SystemTime::now());
    let mut app = start_on_clock(rows(false), Os::MacOs, Some(clock));
    right_click_at(&mut app, "a", row_a(), point(px(50.0), px(110.0)));
    app.app.wait_for("A menu").unwrap();
    app.app.pause_clock().unwrap();
    app.app.hover("id:a-more").unwrap();
    right_click_at(&mut app, "a", row_a(), point(px(200.0), px(130.0)));
    app.app
        .run_for(std::time::Duration::from_millis(400))
        .unwrap();
    app.app.wait_for("text:at:200 130").unwrap();
    assert!(app.app.shows("A more"), "the menu stays open");
    assert!(!app.app.shows("A deep"), "no submenu opened");
    assert!(app.app.shows("a-sub:"), "nothing reported");
}

/// A menu left open that goes (its row removed) leaves the next one to open
/// as usual.
#[test]
fn a_context_menu_opens_after_the_one_left_open_went() {
    let mut app = start_on(rows(false), Os::MacOs);
    right_click_at(&mut app, "a", row_a(), point(px(50.0), px(110.0)));
    app.app.wait_for("A menu").unwrap();
    app.app.press("id:drop-a").unwrap();
    app.app
        .wait_for_gone("A menu", std::time::Duration::from_secs(5))
        .unwrap();
    right_click_at(&mut app, "b", row_b(), point(px(60.0), px(450.0)));
    app.app.wait_for("B menu").unwrap();
    app.app.wait_for("text:b:o").unwrap();
}

/// A secondary click on a disabled context menu's trigger opens nothing,
/// so the menu left open stays.
#[test]
fn a_context_menu_left_open_stays_open_for_a_disabled_ones_trigger() {
    let mut app = start_on(
        nsh_testing::windowed_root_with::<RowMenus>(|| RowMenusProps {
            controlled: false,
            b_disabled: true,
        }),
        Os::MacOs,
    );
    right_click_at(&mut app, "a", row_a(), point(px(50.0), px(110.0)));
    app.app.wait_for("A menu").unwrap();
    right_click_at(&mut app, "b", row_b(), point(px(60.0), px(450.0)));
    app.app.settle();
    assert!(app.app.shows("A menu"), "still open");
    assert!(!app.app.shows("B menu"), "B opens nothing");
    wait_for_changes(&mut app, "o", "", "disabled B");
}

#[test]
fn a_context_menu_left_open_stays_open_for_another_views_menu_and_a_primary_press() {
    let mut app = start_on(rows(false), Os::MacOs);
    right_click_at(&mut app, "a", row_a(), point(px(50.0), px(110.0)));
    app.app.wait_for("A menu").unwrap();
    // A view's own secondary click is heard; the menu is the app's to
    // close (`onCancel`).
    right_click_at(&mut app, "other", row_other(), point(px(60.0), px(490.0)));
    app.app.wait_for("text:menus:1").unwrap();
    app.app.wait_for("text:cancels:1").unwrap();
    assert!(app.app.shows("A menu"), "still open");
    app.app.press("id:other").unwrap();
    app.app.wait_for("text:cancels:2").unwrap();
    assert!(app.app.shows("A menu"), "still open");
    wait_for_changes(&mut app, "o", "", "uncontrolled");
}

#[derive(Clone, PartialEq, Props)]
struct FilterMenuProps {
    /// The menu's `closeOnPressOutside`.
    closes: bool,
}

/// A filter menu the app owns (its trigger at (40, 100), 80 by 30) and,
/// below it, a row at (40, 390), 200 by 40, whose secondary click closes
/// the menu and counts the row's menus, as an app's list does. The texts
/// say how often the app heard the menu open and close (`changes`), try to
/// close (`cancels`) and the row's menus.
#[component]
fn FilterMenu(props: FilterMenuProps) -> impl IntoElement {
    let open = signal(false);
    let changes = signal(String::new());
    let cancels = signal(0);
    let menus = signal(0);
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            menu()
                .open(move || Some(open.get()))
                .close_on_press_outside(props.closes)
                .on_open_change(move |e: &MenuEvent| {
                    if let MenuEvent::OpenChange(next, _) = e {
                        open.set(*next);
                        changes.update(|c| c.push(if *next { 'o' } else { 'c' }));
                    }
                })
                .on_cancel(move || cancels.update(|c| *c += 1))
                .trigger(
                    view()
                        .test_id("filter")
                        .w(px(80.0))
                        .h(px(30.0))
                        .child(text("Filter")),
                )
                .child(menu_item().child(text("Newest"))),
        )
        .child(view().h(px(260.0)))
        .child(
            view()
                .test_id("row")
                .w(px(200.0))
                .h(px(40.0))
                .on_press(|| {})
                .on_context_menu(move |_: &ContextMenuEvent| {
                    open.set(false);
                    menus.update(|m| *m += 1);
                })
                .child(text("Row")),
        )
        .child(text(move || format!("changes:{}", changes.get())))
        .child(text(move || format!("cancels:{}", cancels.get())))
        .child(text(move || format!("menus:{}", menus.get())))
}

/// Where the filter menu's row is.
fn filter_row() -> Point<Points> {
    point(px(40.0), px(390.0))
}

#[test]
fn a_secondary_click_outside_an_open_menu_only_closes_it() {
    let mut app = start_on(
        nsh_testing::windowed_root_with::<FilterMenu>(|| FilterMenuProps { closes: true }),
        Os::MacOs,
    );
    app.app.press("id:filter").unwrap();
    app.app.wait_for("Newest").unwrap();
    right_click_at(&mut app, "row", filter_row(), point(px(60.0), px(400.0)));
    app.app
        .wait_for_gone("Newest", std::time::Duration::from_secs(5))
        .unwrap();
    app.app.wait_for("text:changes:oc").unwrap();
    app.app.wait_for("text:cancels:1").unwrap();
    app.app.wait_for("text:menus:0").unwrap();
}

#[test]
fn a_menu_a_press_outside_leaves_open_lets_a_secondary_click_there_open_its_menu() {
    let mut app = start_on(
        nsh_testing::windowed_root_with::<FilterMenu>(|| FilterMenuProps { closes: false }),
        Os::MacOs,
    );
    app.app.press("id:filter").unwrap();
    app.app.wait_for("Newest").unwrap();
    // One click: the menu hears the attempt, the row opens its menu and
    // closes this one.
    right_click_at(&mut app, "row", filter_row(), point(px(60.0), px(400.0)));
    app.app.wait_for("text:menus:1").unwrap();
    app.app.wait_for("text:cancels:1").unwrap();
    app.app
        .wait_for_gone("Newest", std::time::Duration::from_secs(5))
        .unwrap();
    // The app closed it: no change of the menu's own.
    app.app.wait_for("text:changes:o").unwrap();
    // A primary press outside is only reported: the menu stays open.
    app.app.press("id:filter").unwrap();
    app.app.wait_for("Newest").unwrap();
    app.app.press("id:row").unwrap();
    app.app.wait_for("text:cancels:2").unwrap();
    app.app.wait_for("Newest").unwrap();
    app.app.wait_for("text:changes:oo").unwrap();
}

/// A document row (focusable, at (40, 100), 200 by 40) whose context menu
/// the app opens itself: a button below it sets `open`, as an app does for
/// a key of its own or for a list that has the focus while a row of it is
/// the one asked about. Its items: New (disabled), Rename, Delete. The
/// texts say where the popup was placed and the item chosen last.
#[component]
fn ShownMenu() -> impl IntoElement {
    let open = signal(false);
    let at = signal(String::from("none"));
    let chose = signal("none");
    let item = move |label: &'static str, disabled: bool| {
        menu_item()
            .accessibility_label(label)
            .disabled(disabled)
            .on_select(move || chose.set(label))
            .child(text(label))
    };
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            context_menu()
                .open(move || Some(open.get()))
                .on_open_change(move |e: &ContextMenuEvents| {
                    if let ContextMenuEvents::OpenChange(next, _) = e {
                        open.set(*next);
                    }
                })
                .on_position(move |e: &ContextMenuEvents| {
                    if let ContextMenuEvents::Position(_, bounds, _) = e {
                        at.set(format!("{} {}", bounds.origin.x.0, bounds.origin.y.0));
                    }
                })
                .trigger(
                    view()
                        .test_id("row")
                        .focusable(true)
                        .w(px(200.0))
                        .h(px(40.0))
                        .child(text("Row")),
                )
                .child(item("New", true))
                .child(item("Rename", false))
                .child(item("Delete", false)),
        )
        .child(
            view()
                .test_id("show")
                .focusable(true)
                .w(px(200.0))
                .h(px(40.0))
                .on_press(move || open.set(true))
                .child(text("Show")),
        )
        .child(text(move || format!("at:{}", at.get())))
        .child(text(move || format!("chose:{}", chose.get())))
}

#[test]
fn a_context_menu_the_app_opens_is_below_its_trigger_at_its_first_enabled_item() {
    for os in [Os::MacOs, Os::Linux, Os::Windows, Os::Web] {
        let mut app = start_on(nsh_testing::windowed_root::<ShownMenu>(), os);
        app.app.press("id:show").unwrap();
        app.app.wait_for("Rename").unwrap();
        // The row's bottom-left corner, not the window's top-left one.
        app.app
            .wait_for("text:at:40 140")
            .unwrap_or_else(|e| panic!("{os:?}: {e}"));
        app.app.press_key("space").unwrap();
        app.app
            .wait_for("text:chose:Rename")
            .unwrap_or_else(|e| panic!("{os:?}: {e}"));
    }
}

#[test]
fn escape_gives_the_focus_to_the_trigger_of_a_context_menu_the_app_opened() {
    let mut app = start_on(nsh_testing::windowed_root::<ShownMenu>(), Os::Linux);
    app.app.press("id:show").unwrap();
    app.app.wait_for("Rename").unwrap();
    app.app.press_key("escape").unwrap();
    app.app
        .wait_for_gone("Rename", std::time::Duration::from_secs(5))
        .unwrap();
    // The row has it: Shift+F10 opens its menu again.
    app.app.press_key("shift+f10").unwrap();
    app.app.wait_for("Rename").unwrap();
}

#[test]
fn escape_leaves_the_focus_where_it_was_after_a_context_menu_opened_by_a_press_on_a_mac() {
    let mut app = start_on(nsh_testing::windowed_root::<ShownMenu>(), Os::MacOs);
    app.app.press("id:show").unwrap();
    app.app.wait_for("Rename").unwrap();
    let focus = |app: &App| {
        let screen = app.app.screen();
        screen
            .commands()
            .iter()
            .filter(|(_, c)| *c == Command::Focus)
            .count()
    };
    let before = focus(&app);
    app.app.press_key("escape").unwrap();
    app.app
        .wait_for_gone("Rename", std::time::Duration::from_secs(5))
        .unwrap();
    // Nothing had the focus as the press opened it, as AppKit leaves it:
    // the row does not get it.
    assert_eq!(focus(&app), before, "no view takes the focus");
}

#[test]
fn a_secondary_click_moves_a_context_menu_the_app_opened_to_the_pointer() {
    let mut app = start_on(nsh_testing::windowed_root::<ShownMenu>(), Os::MacOs);
    app.app.press("id:show").unwrap();
    app.app.wait_for("text:at:40 140").unwrap();
    right_click_at(&mut app, "row", row(), point(px(50.0), px(110.0)));
    app.app.wait_for("text:at:50 110").unwrap();
    assert!(app.app.shows("Rename"), "still open");
    // Closed, then opened by the app again: at the row once more.
    app.app.press_key("escape").unwrap();
    app.app
        .wait_for_gone("Rename", std::time::Duration::from_secs(5))
        .unwrap();
    app.app.press("id:show").unwrap();
    app.app.wait_for("text:at:40 140").unwrap();
}

/// [`ShownMenu`] on an iPad whose window is regular in width, where the
/// menu is a popup at its trigger. The harness moves the keyboard focus to
/// no view on iOS: the focus the menu asks for on its first enabled item
/// never comes, as on the iPad in #3013.
fn shown_menu_on_an_ipad() -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(834.0), px(1194.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<ShownMenu>())
    };
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Pad;
    config.environment.horizontal_size_class = Some(SizeClass::Regular);
    let mut app = Headless::start(config).expect("the engine starts");
    app.first_render().unwrap();
    app
}

/// The view a press on the Delete item goes to.
fn delete_item(app: &Headless) -> NodeId {
    app.screen()
        .press_target("label:Delete")
        .unwrap()
        .expect("Delete takes presses")
}

#[test]
fn a_tap_chooses_its_item_while_the_focus_the_keys_asked_for_has_not_come() {
    // Opened by the app, the menu asks for the focus on Rename, as an
    // opening from the keyboard does. A tap on Delete is no Return typed
    // ahead of that focus: it chooses Delete.
    let mut app = shown_menu_on_an_ipad();
    app.press("id:show").unwrap();
    app.wait_for("Rename").unwrap();
    app.press("label:Delete").unwrap();
    app.wait_for("text:chose:Delete").unwrap();
}

#[test]
fn an_assistive_technologys_activation_chooses_its_item_while_the_focus_has_not_come() {
    // VoiceOver activates the item it is on with a press from no pointer,
    // as Return presses the focused one, but the keyboard focus is not on
    // Delete: it is no key typed ahead either.
    let mut app = shown_menu_on_an_ipad();
    app.press("id:show").unwrap();
    app.wait_for("Rename").unwrap();
    let delete = delete_item(&app);
    app.engine()
        .control()
        .dispatch_event(delete, EventKind::Press, EventPayload::None);
    app.wait_for("text:chose:Delete").unwrap();
}

#[test]
fn a_tap_that_focuses_its_item_first_still_chooses_it() {
    // A press that gives its item the keyboard focus before pressing it,
    // as a press focuses a control on Windows, a stop in a terminal and,
    // before #2783, a button on iOS: Delete has the focus as its press
    // comes, but the press is a finger's, no Return typed ahead.
    let mut app = shown_menu_on_an_ipad();
    app.press("id:show").unwrap();
    app.wait_for("Rename").unwrap();
    let delete = delete_item(&app);
    app.engine()
        .control()
        .dispatch_event(delete, EventKind::Focus, EventPayload::None);
    app.press("label:Delete").unwrap();
    app.wait_for("text:chose:Delete").unwrap();
}

/// A `flex-1` canvas-like view as a context menu's trigger, in a column
/// that fills the window (#2008).
#[component]
fn FillingTrigger() -> impl IntoElement {
    view().flex_1().child(
        context_menu()
            .trigger(view().test_id("fill").flex_1())
            .child(menu_item().child(text("Copy"))),
    )
}

#[test]
fn a_flex_1_trigger_fills_its_parent_as_without_the_menu() {
    let app = start_with(nsh_testing::windowed_root::<FillingTrigger>());
    let fill = app
        .app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("fill"))
        .expect("the trigger is laid out");
    assert_eq!(fill.bounds.size.height, px(844.0));
    assert_eq!(fill.bounds.size.width, px(390.0));
}

/// A row whose menu is also given as data (`items`): the system's on iOS,
/// the drawn one (Rename) elsewhere. The text says what the app heard, in
/// order.
#[component]
fn SystemMenuRow() -> impl IntoElement {
    let heard = signal(String::from("heard:"));
    let hear = move |what: String| {
        heard.update(|h| {
            h.push(' ');
            h.push_str(&what);
        })
    };
    view()
        .pt(px(100.0))
        .child(
            context_menu()
                .items(vec![
                    MenuButtonItem::new("rename", "Rename").icon("pencil"),
                    MenuButtonItem::section(
                        "",
                        [MenuButtonItem::new("delete", "Delete").destructive(true)],
                    ),
                ])
                .title("Notes.txt")
                .on_open_change(move |e: &ContextMenuEvents| {
                    if let ContextMenuEvents::OpenChange(open, reason) = e {
                        hear(format!("{open}:{reason:?}"));
                    }
                })
                .on_open(move || hear("open".into()))
                .on_select(move |id: &SharedString| hear(format!("select:{id}")))
                .on_cancel(move || hear("cancel".into()))
                .on_close(move || hear("close".into()))
                .trigger(
                    view()
                        .test_id("row")
                        .w(px(200.0))
                        .h(px(40.0))
                        .child(text("Row")),
                )
                .child(menu_item().child(text("Drawn rename"))),
        )
        .child(text(move || heard.get()))
}

/// What the system's menu reports, as the iOS backend sends it, settled.
fn system_menu_event(app: &mut App, name: &str, data: serde_json::Value) {
    let id = app.seen.lock().unwrap().components[CONTEXT_MENU_COMPONENT];
    app.app.engine().control().dispatch_event(
        id,
        EventKind::NativeEvent,
        EventPayload::Native {
            name: name.into(),
            data,
        },
    );
    app.app.settle();
}

#[test]
fn with_items_ios_shows_the_systems_context_menu_and_draws_none() {
    let mut app = start_on(nsh_testing::windowed_root::<SystemMenuRow>(), Os::Ios);
    {
        let seen = app.seen.lock().unwrap();
        let id = seen.components[CONTEXT_MENU_COMPONENT];
        let prop = |name: &str| seen.component_props[&(id, name.to_owned())].clone();
        assert_eq!(
            prop("items"),
            Some(serde_json::json!([
                { "id": "rename", "label": "Rename", "icon": "pencil" },
                { "id": "", "label": "", "inline": true, "items": [
                    { "id": "delete", "label": "Delete", "destructive": true },
                ] },
            ]))
        );
        assert_eq!(prop("title"), Some(serde_json::json!("Notes.txt")));
        assert_eq!(prop("disabled"), Some(serde_json::json!(false)));
    }
    // The system answers the held finger: NSH draws no menu of its own.
    hold_row(&mut app, PointerType::Touch);
    assert!(!app.app.shows("Drawn rename"), "no drawn menu");
    system_menu_event(&mut app, "open", serde_json::json!("touch"));
    app.app.wait_for("text:heard: true:LongPress open").unwrap();
    // A choice closes it with the choice; the system's later dismissal
    // reports nothing more.
    system_menu_event(&mut app, "select", serde_json::json!("delete"));
    system_menu_event(&mut app, "close", serde_json::Value::Null);
    app.app
        .wait_for("text:heard: true:LongPress open false:Select select:delete close")
        .unwrap();
    // The secondary button's menu, dismissed without a choice.
    system_menu_event(&mut app, "open", serde_json::json!("pointer"));
    system_menu_event(&mut app, "close", serde_json::Value::Null);
    app.app
        .wait_for(
            "text:heard: true:LongPress open false:Select select:delete close \
             true:ContextMenu open cancel false:PressOutside close",
        )
        .unwrap();
    assert!(!app.app.shows("Drawn rename"), "still no drawn menu");
}

#[test]
fn a_system_menus_choice_told_after_its_dismissal_still_reaches_the_app() {
    let mut app = start_on(nsh_testing::windowed_root::<SystemMenuRow>(), Os::Ios);
    system_menu_event(&mut app, "open", serde_json::json!("touch"));
    app.app.wait_for("text:heard: true:LongPress open").unwrap();
    // The platform tells a choice before its dismissal; one it could only
    // tell after (a handler run late) is the app's still, alone: the menu
    // had closed without one.
    system_menu_event(&mut app, "close", serde_json::Value::Null);
    system_menu_event(&mut app, "select", serde_json::json!("rename"));
    app.app
        .wait_for("text:heard: true:LongPress open cancel false:PressOutside close select:rename")
        .unwrap();
    // The next opening starts afresh.
    system_menu_event(&mut app, "open", serde_json::json!("pointer"));
    system_menu_event(&mut app, "select", serde_json::json!("delete"));
    system_menu_event(&mut app, "close", serde_json::Value::Null);
    app.app
        .wait_for(
            "text:heard: true:LongPress open cancel false:PressOutside close select:rename \
             true:ContextMenu open false:Select select:delete close",
        )
        .unwrap();
}

/// An item with `closeOnSelect` false: the choice alone is reported, the
/// menu stays shown, and its dismissal later is the user's own.
#[test]
fn a_system_menus_item_that_keeps_it_open_reports_only_the_choice() {
    for os in [Os::Ios, Os::Android] {
        let mut app = start_on(nsh_testing::windowed_root::<SystemMenuRow>(), os);
        if os == Os::Android {
            hold_row(&mut app, PointerType::Touch);
        }
        system_menu_event(&mut app, "open", serde_json::json!("touch"));
        system_menu_event(&mut app, "selectOpen", serde_json::json!("rename"));
        system_menu_event(&mut app, "selectOpen", serde_json::json!("rename"));
        app.app
            .wait_for("text:heard: true:LongPress open select:rename select:rename")
            .unwrap();
        if os == Os::Android {
            assert_eq!(
                system_menu_prop(&app, "open"),
                Some(serde_json::json!(true)),
                "the menu is not asked closed"
            );
        }
        system_menu_event(&mut app, "close", serde_json::Value::Null);
        app.app
            .wait_for(
                "text:heard: true:LongPress open select:rename select:rename \
                 cancel false:PressOutside close",
            )
            .unwrap();
    }
}

/// A system menu the app owns the `open` of, and opens ("Open it") and
/// closes ("Close it") itself.
#[component]
fn AppClosedSystemMenu() -> impl IntoElement {
    let open = signal(false);
    let heard = signal(String::from("heard:"));
    let hear = move |what: String| {
        heard.update(|h| {
            h.push(' ');
            h.push_str(&what);
        })
    };
    view()
        .pt(px(100.0))
        .child(
            context_menu()
                .items(vec![MenuButtonItem::new("rename", "Rename")])
                .open(move || Some(open.get()))
                .on_open_change(move |e: &ContextMenuEvents| {
                    if let ContextMenuEvents::OpenChange(next, reason) = e {
                        open.set(*next);
                        hear(format!("{next}:{reason:?}"));
                    }
                })
                .on_cancel(move || hear("cancel".into()))
                .on_close(move || hear("close".into()))
                .trigger(
                    view()
                        .test_id("row")
                        .w(px(200.0))
                        .h(px(40.0))
                        .child(text("Row")),
                ),
        )
        .child(
            view()
                .on_press(move || open.set(true))
                .child(text("Open it")),
        )
        .child(
            view()
                .on_press(move || open.set(false))
                .child(text("Close it")),
        )
        .child(text(move || heard.get()))
}

#[test]
fn a_system_menu_the_app_closes_reports_only_its_closing() {
    let mut app = start_on(nsh_testing::windowed_root::<AppClosedSystemMenu>(), Os::Ios);
    system_menu_event(&mut app, "open", serde_json::json!("touch"));
    app.app.wait_for("text:heard: true:LongPress").unwrap();
    // The app closes it: the platform dismisses the menu and tells.
    app.app.press("text:Close it").unwrap();
    app.app.settle();
    system_menu_event(&mut app, "close", serde_json::Value::Null);
    // As the drawn menu: the closing (`onClose`), no user's attempt
    // (`onCancel`) and no change asked for.
    app.app
        .wait_for("text:heard: true:LongPress close")
        .unwrap();
}

/// A prop of the context menu's native component, as last sent.
fn system_menu_prop(app: &App, name: &str) -> Option<serde_json::Value> {
    let seen = app.seen.lock().unwrap();
    let id = seen.components[CONTEXT_MENU_COMPONENT];
    seen.component_props[&(id, name.to_owned())].clone()
}

#[test]
fn with_items_android_opens_the_systems_popup_menu_where_the_finger_held() {
    let mut app = start_on(nsh_testing::windowed_root::<SystemMenuRow>(), Os::Android);
    assert_eq!(
        system_menu_prop(&app, "items"),
        Some(serde_json::json!([
            { "id": "rename", "label": "Rename", "icon": "pencil" },
            { "id": "", "label": "", "inline": true, "items": [
                { "id": "delete", "label": "Delete", "destructive": true },
            ] },
        ]))
    );
    assert_eq!(
        system_menu_prop(&app, "title"),
        Some(serde_json::json!("Notes.txt"))
    );
    assert_eq!(
        system_menu_prop(&app, "open"),
        Some(serde_json::json!(false))
    );
    // Android's popup menu has no opener of its own: the held finger opens
    // it through `open`, at the point it held, and NSH draws none.
    hold_row(&mut app, PointerType::Touch);
    app.app.wait_for("text:heard: true:LongPress").unwrap();
    assert!(!app.app.shows("Drawn rename"), "no drawn menu");
    assert_eq!(
        system_menu_prop(&app, "open"),
        Some(serde_json::json!(true))
    );
    assert_eq!(
        system_menu_prop(&app, "at"),
        Some(serde_json::json!({ "x": 10.0, "y": 110.0 }))
    );
    // The platform tells it shown, then the choice and its dismissal, as
    // iOS's: the opening is not reported twice.
    system_menu_event(&mut app, "open", serde_json::json!("touch"));
    system_menu_event(&mut app, "select", serde_json::json!("delete"));
    system_menu_event(&mut app, "close", serde_json::Value::Null);
    app.app
        .wait_for("text:heard: true:LongPress open false:Select select:delete close")
        .unwrap();
    assert_eq!(
        system_menu_prop(&app, "open"),
        Some(serde_json::json!(false))
    );
}

#[test]
fn an_android_system_menu_the_app_opens_drops_below_the_trigger() {
    let mut app = start_on(
        nsh_testing::windowed_root::<AppClosedSystemMenu>(),
        Os::Android,
    );
    app.app.press("text:Open it").unwrap();
    app.app.settle();
    // No finger asked for it: no point, the menu goes below the trigger.
    assert_eq!(
        system_menu_prop(&app, "open"),
        Some(serde_json::json!(true))
    );
    assert_eq!(system_menu_prop(&app, "at"), Some(serde_json::Value::Null));
}

#[test]
fn an_android_system_menu_that_never_showed_does_not_stay_open() {
    let mut app = start_on(nsh_testing::windowed_root::<SystemMenuRow>(), Os::Android);
    hold_row(&mut app, PointerType::Touch);
    app.app.wait_for("text:heard: true:LongPress").unwrap();
    // The platform could not show it (the row left the window before the
    // menu came up): it tells the closing alone, and the menu is asked
    // closed, with no opening or closing reported.
    system_menu_event(&mut app, "close", serde_json::Value::Null);
    app.app
        .wait_for("text:heard: true:LongPress false:Cancel")
        .unwrap();
    assert_eq!(
        system_menu_prop(&app, "open"),
        Some(serde_json::json!(false))
    );
    // The next hold asks for it again.
    hold_row(&mut app, PointerType::Touch);
    app.app
        .wait_for("text:heard: true:LongPress false:Cancel true:LongPress")
        .unwrap();
    assert_eq!(
        system_menu_prop(&app, "open"),
        Some(serde_json::json!(true))
    );
}

#[test]
fn on_the_web_a_context_menus_items_are_not_used() {
    let mut app = start_on(nsh_testing::windowed_root::<SystemMenuRow>(), Os::Web);
    assert!(
        !app.seen
            .lock()
            .unwrap()
            .components
            .contains_key(CONTEXT_MENU_COMPONENT),
        "no system menu"
    );
    hold_row(&mut app, PointerType::Touch);
    app.app.wait_for("Drawn rename").unwrap();
}

/// A row whose system menu has a preview (iOS): the text says what the app
/// heard, in order.
#[component]
fn PreviewMenuRow() -> impl IntoElement {
    let heard = signal(String::from("heard:"));
    let hear = move |what: &str| {
        heard.update(|h| {
            h.push(' ');
            h.push_str(what);
        })
    };
    view()
        .pt(px(100.0))
        .child(
            context_menu()
                .items(vec![MenuButtonItem::new("rename", "Rename")])
                .on_open_change(move |e: &ContextMenuEvents| {
                    if let ContextMenuEvents::OpenChange(open, reason) = e {
                        hear(&format!("{open}:{reason:?}"));
                    }
                })
                .on_open(move || hear("open"))
                .on_preview_press(move || hear("preview"))
                .on_close(move || hear("close"))
                .preview(
                    view()
                        .test_id("preview")
                        .w(px(300.0))
                        .h(px(120.0))
                        .child(text("Last lines")),
                )
                .trigger(
                    view()
                        .test_id("row")
                        .w(px(200.0))
                        .h(px(40.0))
                        .child(text("Row")),
                ),
        )
        .child(text(move || heard.get()))
}

/// One phase of a finger on the row, settled.
fn touch_row(app: &mut App, phase: nsh_core::TouchPhase) {
    let row = app.seen.lock().unwrap().test_ids["row"];
    let event = EventPayload::Touch(Box::new(nsh_core::TouchEvent {
        phase,
        timestamp: 0.0,
        points: vec![nsh_core::TouchPoint {
            id: 1,
            target: row,
            path: if phase == nsh_core::TouchPhase::Start {
                vec![row]
            } else {
                Vec::new()
            },
            page: point(px(10.0), px(110.0)),
            location: point(px(10.0), px(10.0)),
            changed: true,
            pointer_type: PointerType::Touch,
            pressure: 0.5,
            tilt_x: 0.0,
            tilt_y: 0.0,
            coalesced: Vec::new(),
            eraser: false,
            barrel: false,
        }],
        modifiers: Default::default(),
        activated: None,
    }));
    app.app
        .engine()
        .control()
        .dispatch_event(nsh_core::ROOT_ID, EventKind::Touch, event);
    app.app.settle();
}

/// The preview's laid out size, while it is made.
fn preview_size(app: &App) -> Option<(f32, f32)> {
    app.app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("preview"))
        .map(|n| (n.bounds.size.width.0, n.bounds.size.height.0))
}

#[test]
fn a_system_menus_preview_is_made_under_a_finger_and_kept_while_the_menu_is_up() {
    let mut app = start_on(nsh_testing::windowed_root::<PreviewMenuRow>(), Os::Ios);
    {
        let seen = app.seen.lock().unwrap();
        let id = seen.components[CONTEXT_MENU_COMPONENT];
        assert_eq!(
            seen.component_props[&(id, "preview".to_owned())],
            Some(serde_json::json!(true))
        );
    }
    // Nothing is made for rows nobody touches.
    assert_eq!(preview_size(&app), None);
    // A finger down: made, at its own size, out of sight, before the
    // system asks for it.
    touch_row(&mut app, nsh_core::TouchPhase::Start);
    assert_eq!(preview_size(&app), Some((300.0, 120.0)));
    assert!(!app.app.shows("Last lines"), "out of sight");
    // The system takes the touch over and shows the menu: the preview stays.
    system_menu_event(&mut app, "open", serde_json::json!("touch"));
    touch_row(&mut app, nsh_core::TouchPhase::Cancel);
    app.app.wait(std::time::Duration::from_secs(2)).unwrap();
    assert_eq!(preview_size(&app), Some((300.0, 120.0)));
    // A press on it closes the menu as a choice does, and it goes.
    system_menu_event(&mut app, "previewPress", serde_json::Value::Null);
    system_menu_event(&mut app, "close", serde_json::Value::Null);
    app.app
        .wait_for("text:heard: true:LongPress open false:Select preview close")
        .unwrap();
    assert_eq!(preview_size(&app), None);
}

#[test]
fn a_system_menus_preview_goes_after_a_tap_that_opened_no_menu() {
    let mut app = start_on(nsh_testing::windowed_root::<PreviewMenuRow>(), Os::Ios);
    touch_row(&mut app, nsh_core::TouchPhase::Start);
    touch_row(&mut app, nsh_core::TouchPhase::End);
    assert!(preview_size(&app).is_some(), "kept a moment");
    app.app
        .wait(std::time::Duration::from_millis(1100))
        .unwrap();
    assert_eq!(preview_size(&app), None);
    // A preview press told after the dismissal still reaches the app.
    system_menu_event(&mut app, "open", serde_json::json!("touch"));
    system_menu_event(&mut app, "close", serde_json::Value::Null);
    system_menu_event(&mut app, "previewPress", serde_json::Value::Null);
    app.app
        .wait_for("text:heard: true:LongPress open false:PressOutside close preview")
        .unwrap();
}

#[test]
fn without_a_preview_a_system_menu_makes_none() {
    let mut app = start_on(nsh_testing::windowed_root::<SystemMenuRow>(), Os::Ios);
    {
        let seen = app.seen.lock().unwrap();
        let id = seen.components[CONTEXT_MENU_COMPONENT];
        assert_eq!(
            seen.component_props[&(id, "preview".to_owned())],
            Some(serde_json::json!(false))
        );
    }
    let before = app.app.screen().layout_nodes().len();
    touch_row(&mut app, nsh_core::TouchPhase::Start);
    assert_eq!(app.app.screen().layout_nodes().len(), before);
}

/// A row with a context menu and no `items`, as before they existed.
#[component]
fn DrawnOnlyRow() -> impl IntoElement {
    view().pt(px(100.0)).child(
        context_menu()
            .trigger(
                view()
                    .test_id("row")
                    .w(px(200.0))
                    .h(px(40.0))
                    .child(text("Row")),
            )
            .child(menu_item().child(text("Drawn rename"))),
    )
}

#[test]
fn without_items_ios_mounts_what_the_other_platforms_do() {
    // Off iOS a context menu without `items` is made as it was before they
    // existed; on iOS it must send the platform the same items too (views,
    // listeners, the drawn menu), with no system menu, as it renders and
    // as a held finger opens it.
    let mounted = |os| {
        let mut app = start_on(nsh_testing::windowed_root::<DrawnOnlyRow>(), os);
        hold_row(&mut app, PointerType::Touch);
        app.app.wait_for("Drawn rename").unwrap();
        let seen = app.seen.lock().unwrap();
        assert!(seen.components.is_empty(), "{os:?}: no native component");
        seen.items.clone()
    };
    let ios = mounted(Os::Ios);
    assert!(!ios.is_empty());
    assert_eq!(ios, mounted(Os::Android));
}

/// A row with a context menu, and a chip inside it with its own.
#[component]
fn NestedMenus() -> impl IntoElement {
    view().pt(px(100.0)).child(
        context_menu()
            .trigger(
                view().test_id("row").w(px(300.0)).h(px(80.0)).child(
                    context_menu()
                        .trigger(
                            view()
                                .test_id("chip")
                                .w(px(100.0))
                                .h(px(30.0))
                                .child(text("Chip")),
                        )
                        .child(menu_item().child(text("Chip item"))),
                ),
            )
            .child(menu_item().child(text("Row item"))),
    )
}

/// Holds a finger on `target`, whose touch path is `path` (innermost
/// first).
fn hold_on(app: &mut App, path: Vec<nsh_core::NodeId>) {
    let event = nsh_core::TouchEvent {
        phase: nsh_core::TouchPhase::Start,
        timestamp: 0.0,
        points: vec![nsh_core::TouchPoint {
            id: 1,
            target: path[0],
            path,
            page: point(px(10.0), px(110.0)),
            location: point(px(10.0), px(10.0)),
            changed: true,
            pointer_type: PointerType::Touch,
            pressure: 0.5,
            tilt_x: 0.0,
            tilt_y: 0.0,
            coalesced: Vec::new(),
            eraser: false,
            barrel: false,
        }],
        modifiers: Default::default(),
        activated: None,
    };
    app.app.engine().control().dispatch_event(
        nsh_core::ROOT_ID,
        EventKind::Touch,
        EventPayload::Touch(Box::new(event)),
    );
    app.app.wait(std::time::Duration::from_millis(600)).unwrap();
}

#[test]
fn a_held_finger_on_a_nested_trigger_opens_the_inner_menu_alone() {
    let mut app = start_on(nsh_testing::windowed_root::<NestedMenus>(), Os::Windows);
    let (row, chip) = {
        let seen = app.seen.lock().unwrap();
        (seen.test_ids["row"], seen.test_ids["chip"])
    };
    hold_on(&mut app, vec![chip, row]);
    app.app.wait_for("Chip item").unwrap();
    assert!(!app.app.shows("Row item"), "the outer menu stays shut");

    // A hold on the row outside the chip still opens the row's menu.
    let mut app = start_on(nsh_testing::windowed_root::<NestedMenus>(), Os::Windows);
    hold_on(&mut app, vec![row]);
    app.app.wait_for("Row item").unwrap();
    assert!(!app.app.shows("Chip item"));
}

/// An enabled `ContextMenu`'s trigger, a disabled one's and a plain view
/// listening to `onContextMenu`.
#[component]
fn LinkTriggers() -> impl IntoElement {
    let trigger = |label: &'static str| view().w(px(80.0)).h(px(30.0)).child(text(label));
    view()
        .child(
            context_menu()
                .trigger(trigger("Enabled"))
                .child(menu_item().child(text("Open"))),
        )
        .child(
            context_menu()
                .disabled(true)
                .trigger(trigger("Disabled"))
                .child(menu_item().child(text("Open"))),
        )
        .child(trigger("Plain").on_context_menu(|_: &ContextMenuEvent| {}))
}

#[test]
fn the_web_marks_an_enabled_context_menus_trigger_only() {
    // The web's `contextMenu` gives the trigger the menu of a link inside
    // it; the other backends have no link menu, so no mark is sent.
    for (os, marked) in [(Os::Web, 1), (Os::MacOs, 0)] {
        let mut config = EngineConfig::new(nsh_testing::windowed_root::<LinkTriggers>());
        config.environment.os = os;
        let mut app = Headless::start(config).unwrap();
        let seen = Arc::new(Mutex::new(HashMap::<NodeId, bool>::new()));
        let log = seen.clone();
        app.observe(move |_: &str, batch: &nsh_core::MountBatch| {
            for item in &batch.items {
                if let MountItem::ViewProps { id, props } = item {
                    log.lock().unwrap().insert(*id, props.context_menu_trigger);
                }
            }
        });
        app.first_render().unwrap();
        app.wait_for("Plain").unwrap();
        let marks = seen.lock().unwrap().values().filter(|on| **on).count();
        assert_eq!(marks, marked, "{os:?}");
    }
}

/// The warnings logged while the tests run (no other test here logs).
static LOGGED: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Capture;

impl log::Log for Capture {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        LOGGED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(record.args().to_string());
    }

    fn flush(&self) {}
}

fn warned_of_no_trigger() -> usize {
    LOGGED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|m| m.contains("`ContextMenu` has no `trigger`"))
        .count()
}

#[component]
fn MenuWithoutTrigger() -> impl IntoElement {
    // The row passed as children: a slip that type checks.
    view().child(context_menu().child(view().test_id("row").child(text("Row"))))
}

/// A trigger made by a closure (`dynamic`).
#[component]
fn MenuWithDynamicTrigger() -> impl IntoElement {
    view().child(
        context_menu()
            .trigger(dynamic(|| {
                Some(
                    view()
                        .test_id("row")
                        .w(px(200.0))
                        .h(px(40.0))
                        .child(text("Row")),
                )
            }))
            .child(menu_item().child(text("Rename"))),
    )
}

#[derive(Clone, Copy, PartialEq, Props)]
struct RowWithMenuProps {
    trigger: Prop<Option<Slot>>,
}

/// A component of the app's that passes its own `trigger` on to the menu.
#[component]
fn RowWithMenu(props: RowWithMenuProps) -> impl IntoElement {
    view().child(
        context_menu()
            .trigger(props.trigger.place(|t| t))
            .child(menu_item().child(text("Rename"))),
    )
}

#[component]
fn MenuWithForwardedTrigger() -> impl IntoElement {
    view().child(
        row_with_menu().trigger(
            view()
                .test_id("row")
                .w(px(200.0))
                .h(px(40.0))
                .child(text("Row")),
        ),
    )
}

/// One test, the cases one after another: the log is shared.
#[test]
fn a_context_menu_without_a_trigger_warns_and_one_with_does_not() {
    static LOGGER: Capture = Capture;
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(log::LevelFilter::Warn);
    let cases = [
        ("a trigger", nsh_testing::windowed_root::<PressableRow>()),
        (
            "a dynamic trigger",
            nsh_testing::windowed_root::<MenuWithDynamicTrigger>(),
        ),
        (
            "a trigger passed on",
            nsh_testing::windowed_root::<MenuWithForwardedTrigger>(),
        ),
    ];
    for (case, root) in cases {
        let before = warned_of_no_trigger();
        let app = start_on(root, Os::Web);
        assert!(
            app.seen.lock().unwrap().test_ids.contains_key("row"),
            "{case}: the trigger is shown"
        );
        assert_eq!(warned_of_no_trigger(), before, "{case}: warned");
    }
    let before = warned_of_no_trigger();
    let _app = start_on(nsh_testing::windowed_root::<MenuWithoutTrigger>(), Os::Web);
    assert_eq!(
        warned_of_no_trigger(),
        before + 1,
        "a menu without a trigger warns once"
    );
}

#[component]
fn UnmountableBarMenus() -> impl IntoElement {
    let show_file = move || !nsh_core::element::reduce_motion();
    view().child(nsh_core::element::catch_error(
        move || {
            toolbar()
                .flex_row()
                .child(
                    menu()
                        .trigger(view().w(px(60.0)).h(px(32.0)).child(text("Edit")))
                        .child(menu_item().child(text("Undo"))),
                )
                .child(when(show_file, || {
                    menu()
                        .trigger(view().w(px(60.0)).h(px(32.0)).child(text("File")))
                        .child(menu_item().child(text("New File")))
                }))
        },
        |err, _| text(format!("PANICKED: {}", err.message)),
    ))
}

#[test]
fn unmounting_open_bar_menu_clears_bar_handle_without_panic_on_hover() {
    let mut app = start_on(
        nsh_testing::windowed_root::<UnmountableBarMenus>(),
        Os::MacOs,
    );
    // Open Edit first, then hover File to verify both menus share the bar's `open_menu`.
    app.app.press("text:Edit").unwrap();
    app.app.wait_for("text:Undo").unwrap();
    app.app.hover("text:File").unwrap();
    app.app.wait_for("text:New File").unwrap();

    // Unmount the open File menu while `bar.open_menu` still referenced it.
    app.app
        .set_environment("hide-file", |env| env.reduce_motion = true)
        .unwrap();
    app.app.settle();
    assert!(!app.app.shows("File"));

    // Hovering Edit must not invoke the disposed File menu's handle (panic)
    // and must not open Edit since no menu is currently open.
    app.app.hover("text:Edit").unwrap();
    app.app.settle();
    assert!(
        app.app
            .screen()
            .texts()
            .iter()
            .all(|t| !t.starts_with("PANICKED")),
        "unmounted bar menu caused a panic on hover: {:?}",
        app.app.screen().texts()
    );
    assert!(!app.app.shows("Undo"));

    // Pressing Edit still opens it normally afterward.
    app.app.press("text:Edit").unwrap();
    app.app.wait_for("text:Undo").unwrap();
}

#[component]
fn DisabledGroupBarMenus() -> impl IntoElement {
    view().child(
        toolbar()
            .flex_row()
            .child(
                toolbar_group()
                    .flex_row()
                    .child(
                        menu()
                            .trigger(view().w(px(60.0)).h(px(32.0)).child(text("File")))
                            .child(menu_item().child(text("New File"))),
                    )
                    .child(
                        menu()
                            .trigger(view().w(px(60.0)).h(px(32.0)).child(text("Edit")))
                            .child(menu_item().child(text("Undo"))),
                    ),
            )
            .child(
                toolbar_group().flex_row().disabled(true).child(
                    menu()
                        .trigger(view().w(px(60.0)).h(px(32.0)).child(text("Admin")))
                        .child(menu_item().child(text("Danger"))),
                ),
            ),
    )
}

#[test]
fn hovering_disabled_bar_menu_trigger_does_not_open_it_or_close_active_menu() {
    let mut app = start_on(
        nsh_testing::windowed_root::<DisabledGroupBarMenus>(),
        Os::MacOs,
    );
    app.app.press("text:File").unwrap();
    app.app.wait_for("text:New File").unwrap();

    // Hovering a menu inside a disabled ToolbarGroup must neither close File
    // nor force open the disabled Admin menu.
    app.app.hover("text:Admin").unwrap();
    app.app.settle();
    assert!(app.app.shows("New File"));
    assert!(!app.app.shows("Danger"));

    // Hovering an enabled sibling menu in the same bar still switches menus.
    app.app.hover("text:Edit").unwrap();
    app.app.wait_for("text:Undo").unwrap();
    assert!(!app.app.shows("New File"));
}
