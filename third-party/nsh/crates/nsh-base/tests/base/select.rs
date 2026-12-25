//! `Select`: the trigger opens the list (presses, and its keys while it has
//! the keyboard focus), the keys move the highlight and choose, typeahead
//! and search find items, Escape, back and presses outside close it and
//! give the trigger the keyboard back, the highlighted row is revealed once
//! per move, screen readers hear the combobox, the listbox and its options,
//! and the value, the open state and the search's query are the app's when
//! it sets them.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use nsh_base::{OpenChangeReason, SelectEntry, SelectEvent, SelectGroup, SelectItem, select};
use nsh_core::{
    AccessibilityRole, AccessibilityState, Bounds, Command, MountItem, NodeId, Size, ViewProps,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::{Headless, Screen};

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    /// The items.
    items: Vec<SelectItem>,
    /// The app's value at first (`defaultValue` unless `controlled`).
    value: Option<String>,
    /// The app sets `value`.
    controlled: bool,
    /// The app sets `open`.
    controlled_open: bool,
    /// The app follows `onChange` and `onOpenChange` (when it controls).
    follow: bool,
    /// With `controlled_open`, the app keeps the list open when a press
    /// outside asks to close it.
    refuse_press_outside: bool,
    searchable: bool,
    disabled: bool,
    /// Open at first (`defaultOpen`).
    default_open: bool,
    /// A clear button `Clear` (labelled `Clear food`) while an item is
    /// chosen.
    cleanable: bool,
    /// The app's trigger says its content is invalid, and that it is
    /// busy, at first; F6 toggles `invalid`.
    invalid: bool,
    /// The app's `cover`, unless left to the platform.
    cover: Option<bool>,
    /// The app binds Space (`space` in the log), taking it over a control
    /// a pointer focused when true (`OverFocused::Pointer`).
    space: Option<bool>,
    /// The app sets `query`, following `onQueryChange`.
    controlled_query: bool,
    /// What each opening's query starts with (`defaultQuery`).
    default_query: Option<String>,
    /// A 40-point `header` that says `Choose food`.
    header: bool,
}

fn fruits() -> Vec<SelectItem> {
    vec![
        SelectItem::new("apple", "Apple").group("Fruits"),
        SelectItem::new("banana", "Banana")
            .group("Fruits")
            .disabled(true),
        SelectItem::new("blueberry", "Blueberry").group("Fruits"),
        SelectItem::new("carrot", "Carrot").group("Vegetables"),
        SelectItem::new("celery", "Celery").group("Vegetables"),
        SelectItem::new("rice", "Rice"),
    ]
}

fn many(n: usize) -> Vec<SelectItem> {
    (0..n)
        .map(|i| SelectItem::new(format!("item{i}"), format!("Item {i}")))
        .collect()
}

fn props(items: Vec<SelectItem>) -> HarnessProps {
    HarnessProps {
        items,
        value: None,
        controlled: false,
        controlled_open: false,
        follow: true,
        refuse_press_outside: false,
        searchable: false,
        disabled: false,
        default_open: false,
        cleanable: false,
        invalid: false,
        cover: None,
        space: None,
        controlled_query: false,
        default_query: None,
        header: false,
    }
}

/// A select of `props`' items under a 160 × 30 trigger, rows drawn as
/// their titles (`renderItem`) and at half opacity while highlighted
/// (`focus:`); what the app heard as `Log: …`, its value as `Value: …`, the
/// query `onQueryChange` reported as `Query: …`; F5 replaces the items with
/// Celery and Kiwi; F6 toggles the `invalid` the app's trigger says; F7
/// toggles `searchable`; F8 sets the app's query to `ri`; F9 closes the
/// list as the app (its `open`, when it controls it); F10 toggles
/// `disabled`; F12 opens the list as the app (its `open`, when it controls
/// it).
#[component]
fn Harness(props: HarnessProps) -> impl IntoElement {
    let value = signal(props.value.clone().map(SharedString::from));
    let open = signal(false);
    let log = signal(Vec::<String>::new());
    let push = move |s: String| log.update(|l| l.push(s));
    let items = signal(props.items.clone());
    let invalid = signal(props.invalid);
    let searchable = signal(props.searchable);
    let disabled = signal(props.disabled);
    on_key("f7", move |_| searchable.update(|s| *s = !*s));
    let query = signal(SharedString::default());
    on_key("f8", move |_| query.set("ri".into()));
    on_key("f9", move |_| open.set(false));
    on_key("f10", move |_| disabled.update(|d| *d = !*d));
    on_key("f12", move |_| open.set(true));
    // Only the trigger that starts invalid is busy too, so that the other
    // tests' trigger carries no state of the app's.
    let busy = props.invalid;
    on_key("f6", move |_| invalid.update(|i| *i = !*i));
    if let Some(over) = props.space {
        let over_focused = if over {
            nsh_core::keymap::OverFocused::Pointer
        } else {
            nsh_core::keymap::OverFocused::Never
        };
        let options = KeyOptions {
            when: nsh_core::keymap::When::NotEditing,
            over_focused,
            ..Default::default()
        };
        on_key_with("space", options, move |_| push("space".into()));
    }
    on_key("f5", move |_| {
        items.set(vec![
            SelectItem::new("kiwi", "Kiwi"),
            SelectItem::new("celery", "Celery"),
        ])
    });
    on_key("f2", move |_| {
        items.set(vec![
            SelectItem::new("mango", "Mango"),
            SelectItem::new("kiwi", "Kiwi"),
            SelectItem::new("apple", "Apple"),
        ])
    });
    on_key("f3", move |_| {
        items.set(vec![
            SelectItem::new("apple", "Apple"),
            SelectItem::new("kiwi", "Kiwi").disabled(true),
        ])
    });
    on_key("f4", move |_| {
        items.set(vec![
            SelectItem::new("kiwi", "Kiwi"),
            SelectItem::new("apple", "Apple").disabled(true),
        ])
    });
    let follow = props.follow;
    let refuse_press_outside = props.refuse_press_outside;
    let mut el = select()
        .test_id("sel")
        .items(items)
        .searchable(searchable)
        .disabled(disabled)
        .default_open(props.default_open)
        .search_placeholder("Search")
        .search_accessibility_label("Search food")
        .search_test_id("food-search")
        .accessibility_label("Food")
        .app_class("disabled:opacity-50")
        .trigger(
            view()
                .test_id("trigger")
                .app_class("disabled:opacity-50")
                .accessibility_state(move || AccessibilityState {
                    invalid: invalid.get(),
                    busy,
                    ..AccessibilityState::default()
                })
                .w(px(160.0))
                .h(px(30.0))
                .child(text("Pick")),
        )
        .empty(text("No match"))
        .cleanable(props.cleanable)
        .clear_button(text("Clear"))
        .clear_button_accessibility_label("Clear food")
        .clear_button_class("disabled:opacity-50")
        .item_class("focus:opacity-50")
        .render_item(|e: &SelectEntry| text(e.title.clone()))
        .on_change(move |v: &Option<SharedString>| {
            push(format!("change:{}", v.as_deref().unwrap_or("none")));
            if follow {
                value.set(v.clone());
            }
        })
        .on_open_change(move |e: &SelectEvent| {
            if let SelectEvent::OpenChange(next, reason) = e {
                push(format!("openChange:{next}:{reason:?}"));
                let keep = refuse_press_outside && *reason == OpenChangeReason::PressOutside;
                if follow && !keep {
                    open.set(*next);
                }
            }
        })
        .on_query_change(move |q: &SharedString| {
            push(format!("query:{q}"));
            query.set(q.clone());
        })
        .on_open(move || push("open".into()))
        .on_close(move || push("close".into()))
        .on_cancel(move || push("cancel".into()))
        .w(px(200.0));
    if props.controlled {
        el = el.value(move || value.get());
    } else if let Some(v) = props.value.clone() {
        el = el.default_value(SharedString::from(v));
    }
    if props.controlled_open {
        el = el.open(move || Some(open.get()));
    }
    if let Some(cover) = props.cover {
        el = el.cover(cover);
    }
    if props.controlled_query {
        el = el.query(move || Some(query.get()));
    }
    if let Some(q) = props.default_query.clone() {
        el = el.default_query(SharedString::from(q));
    }
    if props.header {
        el = el.header(
            view()
                .test_id("header")
                .h(px(40.0))
                .child(text("Choose food")),
        );
    }
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(el)
        .child(
            view()
                .test_id("elsewhere")
                .absolute()
                .top(px(0.0))
                .right(px(0.0))
                .w(px(40.0))
                .h(px(40.0))
                .on_press(|| {}),
        )
        .child(text(move || {
            format!("Value: {}", value.get().as_deref().unwrap_or("none"))
        }))
        .child(text(move || format!("Query: {}", query.get())))
        .child(text(move || format!("Log: {}", log.get().join(" "))))
}

/// What the views' accessibility and frames are, as mounted.
#[derive(Default)]
struct Seen {
    props: HashMap<NodeId, ViewProps>,
    frames: HashMap<NodeId, Bounds<Points>>,
    parents: HashMap<NodeId, NodeId>,
    /// The views inserted into the root view, in order.
    roots: Vec<NodeId>,
    /// The rows mounted.
    options: Options,
    /// How many mount items came.
    items: usize,
}

struct App {
    app: Headless,
    seen: Arc<Mutex<Seen>>,
}

impl std::ops::Deref for App {
    type Target = Headless;
    fn deref(&self) -> &Headless {
        &self.app
    }
}

impl std::ops::DerefMut for App {
    fn deref_mut(&mut self) -> &mut Headless {
        &mut self.app
    }
}

impl App {
    fn log(&self) -> String {
        self.app
            .screen()
            .texts()
            .into_iter()
            .find_map(|t| t.strip_prefix("Log: ").map(str::to_owned))
            .unwrap_or_default()
    }

    /// The highlighted row's title, if one shows.
    fn highlighted(&self) -> Option<String> {
        let rows = self.seen.lock().unwrap().options.rows(self.app.screen());
        rows.into_iter().find(|r| r.highlighted).map(|r| r.title)
    }

    /// Waits until the rows show `row` ([`see_row`]).
    fn see_row(&mut self, row: &str) {
        let seen = self.seen.clone();
        see_row(&mut self.app, row, move |s| {
            seen.lock().unwrap().options.rows(s)
        });
    }

    fn see(&mut self, text: &str) {
        self.app.wait_for(&format!("text:{text}")).unwrap();
    }

    fn gone(&mut self, selector: &str) {
        self.app
            .wait_for_gone(selector, Duration::from_secs(5))
            .unwrap();
    }

    fn key(&mut self, keys: &str) {
        self.app.press_key(keys).unwrap();
    }

    /// The view `selector` names that takes presses.
    fn id(&self, selector: &str) -> NodeId {
        self.app
            .screen()
            .press_target(selector)
            .unwrap()
            .unwrap_or_else(|| panic!("no `{selector}`"))
    }

    /// The view of role `role` mounted last.
    fn role_id(&self, role: AccessibilityRole) -> NodeId {
        let seen = self.seen.lock().unwrap();
        seen.props
            .iter()
            .filter(|(_, p)| p.accessibility.role == role)
            .map(|(id, _)| *id)
            .max()
            .unwrap_or_else(|| panic!("no {role:?}"))
    }

    /// The bounds of the view `selector` names, on the screen.
    fn bounds(&self, selector: &str) -> Bounds<Points> {
        let id = self.app.screen().id(selector).unwrap();
        self.app
            .screen()
            .layout_nodes()
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.bounds)
            .unwrap_or_else(|| panic!("`{selector}` is not laid out"))
    }

    fn trigger(&self) -> ViewProps {
        let id = self.role_id(AccessibilityRole::Combobox);
        self.seen.lock().unwrap().props[&id].clone()
    }

    /// Waits until the log ends with `end`.
    fn log_ends(&mut self, end: &str) {
        let end = end.to_owned();
        let found = self.app.wait_until(
            &format!("the log ending with `{end}`"),
            Duration::from_secs(5),
            |s| {
                s.texts()
                    .iter()
                    .any(|t| t.starts_with("Log: ") && t.ends_with(end.as_str()))
            },
        );
        if let Err(e) = found {
            panic!("{e}; the log: {}", self.log());
        }
    }

    fn sent(&self, to: NodeId, command: &Command) -> bool {
        self.app
            .screen()
            .commands()
            .iter()
            .any(|(id, c)| *id == to && c == command)
    }

    fn scrolls(&self) -> usize {
        self.app
            .screen()
            .commands()
            .iter()
            .filter(|(_, c)| matches!(c, Command::ScrollTo { .. }))
            .count()
    }

    fn open_list(&mut self) {
        self.app.press("role:combobox").unwrap();
        self.app.wait_for("role:listbox").unwrap();
    }
}

fn start_on(props: HarnessProps, os: Os, idiom: Idiom, screen_reader: bool) -> App {
    start_env(props, |env| {
        env.os = os;
        env.idiom = idiom;
        env.screen_reader = screen_reader;
    })
}

/// [`start_on`] a Mac whose screen reader runs and follows active
/// descendants (`Environment::reads_active_descendants`).
fn reading_active_descendants(props: HarnessProps) -> App {
    start_env(props, |env| {
        env.os = Os::MacOs;
        env.idiom = Idiom::Desktop;
        env.screen_reader = true;
        env.reads_active_descendants = true;
    })
}

/// The select in an environment `set` makes.
fn start_env(props: HarnessProps, set: impl FnOnce(&mut nsh_core::platform::Environment)) -> App {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            props.clone()
        }))
    };
    set(&mut config.environment);
    let mut app = Headless::start(config).expect("the engine starts");
    let seen = Arc::new(Mutex::new(Seen::default()));
    let into = seen.clone();
    app.observe(move |_, batch| {
        let mut seen = into.lock().unwrap();
        seen.items += batch.items.len();
        for item in &batch.items {
            seen.options.apply(item);
            match item {
                MountItem::ViewProps { id, props } => {
                    seen.props.insert(*id, (**props).clone());
                }
                MountItem::AccessibilityLabel { id, label } => {
                    if let Some(p) = seen.props.get_mut(id) {
                        p.accessibility.label = label.clone();
                    }
                }
                MountItem::Frame { id, frame } => {
                    seen.frames.insert(*id, *frame);
                }
                MountItem::Insert { parent, child, .. } => {
                    seen.parents.insert(*child, *parent);
                    if *parent == 1 {
                        seen.roots.push(*child);
                    }
                }
                _ => {}
            }
        }
    });
    app.first_render().unwrap();
    app.wait_for("text:Pick").unwrap();
    App { app, seen }
}

/// A row on screen: its item's title, and whether it is highlighted and
/// chosen.
#[derive(Debug)]
pub(super) struct Row {
    pub(super) title: String,
    pub(super) highlighted: bool,
    pub(super) chosen: bool,
}

/// The rows a list mounted: their titles (labels) and their opacities, a
/// highlighted row at 0.5 (`focus:opacity-50` in `itemClass`), as the
/// batches set them. `renderItem` draws what an item is, never its state,
/// so the states are seen on the rows.
#[derive(Default)]
pub(super) struct Options {
    labels: HashMap<NodeId, String>,
    opacities: HashMap<NodeId, f32>,
}

impl Options {
    pub(super) fn apply(&mut self, item: &MountItem) {
        match item {
            MountItem::ViewProps { id, props } => {
                if props.accessibility.role == AccessibilityRole::Option {
                    let label = props.accessibility.label.as_deref().unwrap_or_default();
                    self.labels.insert(*id, label.to_owned());
                } else {
                    self.labels.remove(id);
                }
            }
            MountItem::AccessibilityLabel { id, label } => {
                if let Some(l) = self.labels.get_mut(id) {
                    *l = label.as_deref().unwrap_or_default().to_owned();
                }
            }
            MountItem::ViewStyle { id, style } => {
                self.opacities.insert(*id, style.opacity);
            }
            _ => {}
        }
    }

    /// The rows on screen: the options a press on their title reaches.
    pub(super) fn rows(&self, screen: &Screen) -> Vec<Row> {
        let mut rows: Vec<Row> = self
            .labels
            .iter()
            .filter_map(|(id, title)| {
                let selector = format!("role:option[{title}]");
                // Shown, and this view (rows are reused for other items).
                let shown = matches!(screen.count(&selector), Ok(1))
                    && screen
                        .press_target(&selector)
                        .ok()
                        .flatten()
                        .is_none_or(|target| target == *id);
                shown.then(|| Row {
                    title: title.clone(),
                    highlighted: self.opacities.get(id).is_some_and(|o| *o < 1.0),
                    chosen: screen.selected(&selector).unwrap_or(false),
                })
            })
            .collect();
        rows.sort_by(|a, b| a.title.cmp(&b.title));
        rows
    }
}

/// Waits until `rows` show `row`: an item's title, with `>` before it while
/// it is highlighted (`focus:`) and ` ✓` after it while it is chosen
/// (selected for screen readers), else neither.
pub(super) fn see_row(app: &mut Headless, row: &str, rows: impl Fn(&Screen) -> Vec<Row>) {
    let highlighted = row.starts_with('>');
    let chosen = row.ends_with(" ✓");
    let title = row.trim_start_matches('>').trim_end_matches(" ✓");
    let found = app.wait_until(&format!("the row `{row}`"), Duration::from_secs(5), |s| {
        rows(s)
            .iter()
            .any(|r| r.title == title && r.highlighted == highlighted && r.chosen == chosen)
    });
    if let Err(e) = found {
        panic!("{e}; the rows: {:?}", rows(app.screen()));
    }
}

/// On a Mac: Tab stops at pressables, a pointer hovers.
fn desktop(props: HarnessProps) -> App {
    start_on(props, Os::MacOs, Idiom::Desktop, false)
}

/// On a Mac, the trigger given the keyboard focus (Tab).
fn focused(props: HarnessProps) -> App {
    let mut app = desktop(props);
    app.key("tab");
    app
}

#[test]
fn the_clear_button_clears_the_value_and_leaves_the_list_closed() {
    for controlled in [true, false] {
        let mut p = props(fruits());
        p.value = Some("apple".into());
        p.controlled = controlled;
        p.cleanable = true;
        let mut app = desktop(p);
        // While an item is chosen: a button screen readers name.
        let clear = app.id("text:Clear");
        let props = app.seen.lock().unwrap().props[&clear].clone();
        assert_eq!(props.accessibility.role, AccessibilityRole::Button);
        assert_eq!(props.accessibility.label.as_deref(), Some("Clear food"));
        app.press("text:Clear").unwrap();
        app.log_ends("change:none");
        app.gone("text:Clear");
        assert_eq!(
            app.screen().count("role:listbox").unwrap(),
            0,
            "the list stays closed"
        );
        if controlled {
            app.see("Value: none");
        }
        // Choosing again brings it back.
        app.open_list();
        app.press("text:Rice").unwrap();
        app.see("Clear");
    }
}

#[test]
fn without_cleanable_or_a_value_there_is_no_clear_button() {
    let mut p = props(fruits());
    p.value = Some("apple".into());
    let app = desktop(p);
    assert!(!app.shows("Clear"));
    let mut p = props(fruits());
    p.cleanable = true;
    let app = desktop(p);
    assert!(!app.shows("Clear"));
}

// 1. Opening.

#[test]
fn a_press_toggles_the_list() {
    let mut app = desktop(props(fruits()));
    assert!(!app.shows("Apple"));
    app.open_list();
    app.see("Apple");
    app.log_ends("openChange:true:TriggerPress open");
    app.press("role:combobox").unwrap();
    app.gone("role:listbox");
    app.log_ends("openChange:false:TriggerPress close");
}

#[test]
fn default_open_shows_the_list_at_first() {
    let open = HarnessProps {
        default_open: true,
        ..props(fruits())
    };
    let mut app = desktop(open.clone());
    app.see("Apple");
    app.log_ends("open");
    let mut app = start_on(open, Os::Ios, Idiom::Phone, false);
    app.see("Apple");
    app.wait_for("role:option[Rice]").unwrap();
    app.log_ends("open");
}

#[test]
fn down_up_return_and_space_open_it_from_the_focused_trigger() {
    for key in ["down", "up", "enter", "space"] {
        let mut app = focused(props(fruits()));
        app.key(key);
        app.wait_for("role:listbox").unwrap();
        assert!(
            app.log().contains("openChange:true:TriggerPress"),
            "{key}: {}",
            app.log()
        );
    }
}

#[test]
fn a_disabled_select_neither_opens_nor_takes_the_focus() {
    let mut app = desktop(HarnessProps {
        disabled: true,
        ..props(fruits())
    });
    assert!(app.press("role:combobox").is_err());
    assert!(!app.screen().enabled("role:combobox").unwrap());
    let trigger = app.trigger();
    assert!(trigger.accessibility.state.disabled);
    // Tab passes over it to the next stop.
    app.key("tab");
    app.key("down");
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(!app.shows("Apple"));
    assert_eq!(app.log(), "");
}

#[test]
fn disabling_an_open_select_closes_it_blocks_selection_and_does_not_reopen() {
    for searchable in [false, true] {
        let mut app = focused(HarnessProps {
            searchable,
            ..props(fruits())
        });
        let trigger = app.id("role:combobox");
        app.key("down");
        app.see_row(">Apple");
        app.log_ends("open");
        if searchable {
            app.wait_for("id:food-search").unwrap();
        }
        // Flipping `disabled` to true while open closes the popup, drops
        // focus without returning it to the disabled trigger, and clears
        // keyboard/typeahead bindings.
        app.key("f10");
        app.gone("role:listbox");
        if searchable {
            app.gone("id:food-search");
        }
        app.log_ends("close");
        if !searchable {
            assert!(app.sent(trigger, &Command::Blur));
        }
        assert!(
            !app.sent(trigger, &Command::Focus),
            "searchable {searchable}: disabled trigger must not regain focus"
        );
        let trigger_props = app.trigger();
        assert_eq!(trigger_props.accessibility.state.expanded, Some(false));
        assert!(trigger_props.accessibility.state.disabled);
        assert_eq!(
            app.screen().accessibility_controls("role:combobox"),
            Ok(None)
        );
        assert_eq!(app.screen().active_descendant("role:combobox"), Ok(None));

        let log_after_disable = app.log();
        app.key("down");
        app.key("enter");
        app.key("space");
        app.key("c");
        app.wait(Duration::from_millis(100)).unwrap();
        assert_eq!(app.log(), log_after_disable, "searchable {searchable}");
        assert!(!app.log().contains("change:"));
        assert!(!app.shows("Apple"));
        app.see("Value: none");

        // Re-enabling must not ghost-reopen an uncontrolled list.
        app.key("f10");
        app.wait(Duration::from_millis(100)).unwrap();
        assert_eq!(
            app.screen().count("role:listbox").unwrap(),
            0,
            "searchable {searchable}: re-enabling does not ghost-reopen"
        );
        assert!(!app.shows("Apple"));
        // Afterwards the select opens and chooses normally.
        app.open_list();
        app.see("Carrot");
        app.press("role:option[Carrot]").unwrap();
        app.gone("role:listbox");
        app.see("Value: carrot");
    }
}

#[test]
fn a_disabled_select_with_default_open_stays_closed_and_blocks_selection() {
    let mut app = desktop(HarnessProps {
        disabled: true,
        default_open: true,
        ..props(fruits())
    });
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.screen().count("role:listbox").unwrap(), 0);
    assert!(!app.shows("Apple"));
    let trigger = app.trigger();
    assert_eq!(trigger.accessibility.state.expanded, Some(false));
    assert!(trigger.accessibility.state.disabled);
    assert!(app.press("role:combobox").is_err());

    app.key("down");
    app.key("enter");
    app.key("space");
    app.key("c");
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.log(), "");
    app.see("Value: none");

    // Enabling later must not ghost-open a `default_open` list that was
    // suppressed while disabled.
    app.key("f10");
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.screen().count("role:listbox").unwrap(), 0);
    assert!(!app.shows("Apple"));
    app.open_list();
    app.see("Apple");
    app.press("role:option[Apple]").unwrap();
    app.gone("role:listbox");
    app.see("Value: apple");
}

#[test]
fn a_controlled_open_select_hides_and_blocks_selection_while_disabled() {
    // Disabling while controlled `open` is true hides the list and blocks
    // selection; re-enabling while `open` is still true shows it cleanly.
    let mut app = focused(HarnessProps {
        controlled_open: true,
        ..props(fruits())
    });
    let trigger = app.id("role:combobox");
    app.key("down");
    app.see_row(">Apple");
    app.log_ends("open");

    app.key("f10");
    app.gone("role:listbox");
    app.log_ends("close");
    assert!(app.sent(trigger, &Command::Blur));
    assert!(!app.sent(trigger, &Command::Focus));
    let trigger_props = app.trigger();
    assert_eq!(trigger_props.accessibility.state.expanded, Some(false));
    assert!(trigger_props.accessibility.state.disabled);

    let log_after_disable = app.log();
    app.key("down");
    app.key("enter");
    app.key("c");
    app.key("tab");
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.log(), log_after_disable);
    assert_eq!(app.screen().count("role:listbox").unwrap(), 0);
    app.see("Value: none");

    app.key("f10");
    app.wait_for("role:listbox").unwrap();
    app.see("Carrot");
    app.log_ends("open");
    app.press("role:option[Carrot]").unwrap();
    app.gone("role:listbox");
    app.see("Value: carrot");
    app.log_ends("change:carrot openChange:false:Select close");

    // Setting controlled `open = true` while already disabled stays hidden
    // and blocks selection until re-enabled.
    let mut app = desktop(HarnessProps {
        controlled_open: true,
        disabled: true,
        ..props(fruits())
    });
    app.key("f12");
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.screen().count("role:listbox").unwrap(), 0);
    assert!(!app.shows("Apple"));
    assert_eq!(app.trigger().accessibility.state.expanded, Some(false));

    app.key("down");
    app.key("enter");
    app.key("c");
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.log(), "");
    app.see("Value: none");

    app.key("f10");
    app.wait_for("role:listbox").unwrap();
    app.see("Apple");
    app.log_ends("open");
    app.key("down");
    app.see_row(">Apple");
    app.key("enter");
    app.gone("role:listbox");
    app.see("Value: apple");
}

// 2. What opening highlights.

#[test]
fn opening_highlights_the_chosen_item_else_as_the_key_says() {
    // Nothing chosen: Down the first enabled item, Up the last, a press
    // nothing.
    let mut app = focused(props(fruits()));
    app.key("down");
    app.see_row(">Apple");
    let mut app = focused(props(fruits()));
    app.key("up");
    app.see_row(">Rice");
    let mut app = desktop(props(fruits()));
    app.open_list();
    app.see("Apple");
    assert_eq!(app.highlighted(), None);
    // A key moves it from nothing.
    app.key("down");
    app.see_row(">Apple");
    // The chosen item, however it opens.
    let mut app = desktop(HarnessProps {
        value: Some("celery".into()),
        ..props(fruits())
    });
    app.open_list();
    app.see_row(">Celery ✓");
}

// 3. Keys while open.

#[test]
fn arrows_skip_disabled_items_and_wrap_around_the_ends() {
    let mut app = focused(props(fruits()));
    app.key("down");
    app.see_row(">Apple");
    // Banana is disabled.
    app.key("down");
    app.see_row(">Blueberry");
    app.key("up");
    app.see_row(">Apple");
    app.key("up");
    app.see_row(">Rice");
    app.key("down");
    app.see_row(">Apple");
    app.key("end");
    app.see_row(">Rice");
    app.key("home");
    app.see_row(">Apple");
    app.key("pagedown");
    app.see_row(">Rice");
    app.key("pageup");
    app.see_row(">Apple");
}

#[test]
fn return_and_space_choose_the_highlighted_item_and_close() {
    let mut app = focused(props(fruits()));
    app.key("down");
    app.key("down");
    app.see_row(">Blueberry");
    app.key("enter");
    app.gone("role:listbox");
    app.see("Value: blueberry");
    app.log_ends("change:blueberry openChange:false:Select close");
    // Space too; the chosen item again closes without a change.
    app.key("down");
    app.see_row(">Blueberry ✓");
    app.key("space");
    app.gone("role:listbox");
    app.log_ends("openChange:true:TriggerPress open openChange:false:Select close");
    assert_eq!(app.log().matches("change:blueberry").count(), 1);
}

#[test]
fn a_disabled_item_is_not_chosen() {
    let mut app = desktop(props(fruits()));
    app.open_list();
    assert!(!app.screen().enabled("role:option[Banana]").unwrap());
    assert!(app.press("role:option[Banana]").is_err());
    assert!(app.shows("Banana"));
    assert!(!app.log().contains("change:"));
}

// 4. Closing.

#[test]
fn escape_cancels_and_gives_the_trigger_the_keyboard_back() {
    let mut app = focused(props(fruits()));
    let trigger = app.id("role:combobox");
    app.key("down");
    app.see_row(">Apple");
    app.key("escape");
    app.gone("role:listbox");
    app.log_ends("cancel openChange:false:Cancel close");
    assert!(app.sent(trigger, &Command::Focus));
}

#[test]
fn choosing_gives_the_trigger_the_keyboard_back() {
    // The trigger had the keyboard (Tab) when the list opened.
    let mut app = focused(props(fruits()));
    let trigger = app.id("role:combobox");
    app.open_list();
    app.press("role:option[Carrot]").unwrap();
    app.gone("role:listbox");
    assert!(app.sent(trigger, &Command::Focus));
}

#[test]
fn choosing_in_a_list_a_press_opened_leaves_the_trigger_without_the_keyboard() {
    // A press opened it with nothing focused: the trigger never had the
    // keyboard, so Space and Return stay the app's shortcuts.
    let mut app = desktop(props(fruits()));
    let trigger = app.id("role:combobox");
    app.open_list();
    app.press("role:option[Carrot]").unwrap();
    app.gone("role:listbox");
    assert!(!app.sent(trigger, &Command::Focus));
}

#[test]
fn on_windows_an_app_binding_over_a_pointers_focus_takes_space_from_the_trigger() {
    for over in [false, true] {
        let mut p = props(fruits());
        p.space = Some(over);
        let mut app = start_on(p, Os::Windows, Idiom::Desktop, false);
        // Chosen with the pointer, the trigger has the focus back.
        app.open_list();
        app.press("role:option[Carrot]").unwrap();
        app.gone("role:listbox");
        app.key("space");
        if over {
            // The pointer's focus: the app's Space takes the key.
            app.log_ends("space");
            assert!(!app.shows("role:listbox"), "the list stays closed");
        } else {
            // Without the option the trigger's Space opens it again.
            app.wait_for("role:listbox").unwrap();
            assert!(!app.log().ends_with("space"), "{}", app.log());
        }
        // Opened with the pointer, closed with Escape: still the pointer's.
        if over {
            app.open_list();
            app.key("escape");
            app.gone("role:listbox");
            app.key("space");
            app.log_ends("openChange:false:Cancel close space");
            assert!(!app.shows("role:listbox"), "the list stays closed");
        }
    }
}

#[test]
fn an_app_binding_over_a_pointers_focus_leaves_space_to_a_trigger_the_keyboard_focused() {
    for os in [Os::Windows, Os::MacOs] {
        let mut p = props(fruits());
        p.space = Some(true);
        let mut app = start_on(p, os, Idiom::Desktop, false);
        // Tab gives the trigger the focus: Space opens the list.
        app.key("tab");
        app.key("space");
        app.wait_for("role:listbox")
            .unwrap_or_else(|e| panic!("{os:?}: {e}"));
        assert!(!app.log().contains("space"), "{os:?}: {}", app.log());
    }
}

#[test]
fn on_windows_choosing_in_a_list_a_press_opened_gives_the_trigger_the_keyboard() {
    // A press focuses a button there, as native buttons do.
    let mut app = start_on(props(fruits()), Os::Windows, Idiom::Desktop, false);
    let trigger = app.id("role:combobox");
    app.open_list();
    app.press("role:option[Carrot]").unwrap();
    app.gone("role:listbox");
    assert!(app.sent(trigger, &Command::Focus));
}

#[test]
fn a_press_on_an_item_chooses_it_while_the_trigger_has_the_keyboard() {
    let mut app = focused(props(fruits()));
    let trigger = app.id("role:combobox");
    app.key("down");
    app.see_row(">Apple");
    app.press("role:option[Celery]").unwrap();
    app.gone("role:listbox");
    app.see("Value: celery");
    app.log_ends("change:celery openChange:false:Select close");
    assert!(app.sent(trigger, &Command::Focus));
}

#[test]
fn tab_closes_it_and_the_focus_moves_on() {
    for searchable in [false, true] {
        let mut app = focused(HarnessProps {
            searchable,
            ..props(fruits())
        });
        let trigger = app.id("role:combobox");
        app.key("down");
        app.wait_for("role:listbox").unwrap();
        app.key("tab");
        app.gone("role:listbox");
        app.log_ends("openChange:false:Focus close");
        assert!(
            !app.sent(trigger, &Command::Focus),
            "searchable {searchable}: the focus is not taken back"
        );
        if searchable {
            // The search field had the keyboard (`autoFocus`): Tab left
            // it, not the trigger.
            continue;
        }
        // It went on: the trigger's keys open nothing.
        app.key("down");
        app.wait(Duration::from_millis(100)).unwrap();
        assert_eq!(app.screen().count("role:listbox").unwrap(), 0);
        // Shift+Tab comes back to the trigger, and from an open list it
        // closes it too.
        app.key("shift+tab");
        app.key("down");
        app.wait_for("role:listbox").unwrap();
        app.key("shift+tab");
        app.gone("role:listbox");
        app.log_ends("openChange:false:Focus close");
    }
}

#[test]
fn a_press_outside_closes_it_and_leaves_the_focus() {
    let mut app = desktop(props(fruits()));
    let trigger = app.id("role:combobox");
    app.open_list();
    app.press("id:elsewhere").unwrap();
    app.gone("role:listbox");
    app.log_ends("cancel openChange:false:PressOutside close");
    assert!(!app.sent(trigger, &Command::Focus));
}

#[test]
fn closed_by_the_app_after_it_kept_it_open_the_keyboard_goes_back_to_the_trigger() {
    let mut app = focused(HarnessProps {
        controlled_open: true,
        refuse_press_outside: true,
        ..props(fruits())
    });
    let trigger = app.id("role:combobox");
    app.key("down");
    app.see_row(">Apple");
    // A press outside asks to close it; the app keeps it open (a press on
    // macOS leaves the keyboard on the row).
    app.press("id:elsewhere").unwrap();
    app.log_ends("cancel openChange:false:PressOutside");
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.screen().count("role:listbox").unwrap(), 1, "kept open");
    // The app closes it itself: the keyboard goes back to the trigger,
    // where Return opens it again.
    app.key("f9");
    app.gone("role:listbox");
    app.log_ends("close");
    assert!(app.sent(trigger, &Command::Focus));
    app.key("enter");
    app.wait_for("role:listbox").unwrap();
    app.log_ends("openChange:true:TriggerPress open");
}

#[test]
fn on_touch_screens_a_sheet_closes_on_its_backdrop_and_back() {
    let mut app = start_on(props(fruits()), Os::Ios, Idiom::Phone, false);
    let before = app.seen.lock().unwrap().roots.len();
    app.open_list();
    app.wait(Duration::from_millis(400)).unwrap();
    app.see("Apple");
    app.log_ends("openChange:true:TriggerPress open");
    // The backdrop, then the sheet, over the root view.
    let backdrop = app.seen.lock().unwrap().roots[before];
    app.press(&format!("view:{backdrop}")).unwrap();
    app.gone("role:listbox");
    app.log_ends("cancel openChange:false:BackdropPress close");
    // The back button.
    app.open_list();
    app.wait(Duration::from_millis(400)).unwrap();
    app.back().unwrap();
    app.gone("role:listbox");
    app.log_ends("cancel openChange:false:Cancel close");
    // A press chooses (no press-down on touch screens).
    app.open_list();
    app.wait(Duration::from_millis(400)).unwrap();
    app.press("role:option[Rice]").unwrap();
    app.gone("role:listbox");
    app.log_ends("change:rice openChange:false:Select close");
}

// 5. The pointer.

#[test]
fn the_pointer_highlights_only_when_it_moves_and_a_press_chooses() {
    let mut app = desktop(props(fruits()));
    app.open_list();
    app.hover("role:option[Celery]").unwrap();
    app.see_row(">Celery");
    // A key moves on; the pointer, still where it was, keeps nothing.
    app.key("down");
    app.see_row(">Rice");
    app.hover("role:option[Celery]").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(app.highlighted().as_deref(), Some("Rice"));
    // Over a disabled item: nothing.
    app.hover("role:option[Banana]").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(app.highlighted().as_deref(), Some("Rice"));
    app.press("role:option[Carrot]").unwrap();
    app.gone("role:listbox");
    app.see("Value: carrot");
}

// 6. Search.

#[test]
fn turning_searchable_off_while_open_drops_the_query() {
    let mut app = desktop(HarnessProps {
        searchable: true,
        ..props(fruits())
    });
    app.open_list();
    app.type_text("Search", "ric").unwrap();
    app.see_row(">Rice");
    assert!(!app.shows("Apple"));
    // The field goes away with the list still open: every item again.
    app.key("f7");
    app.gone("id:food-search");
    app.wait_for("role:listbox").unwrap();
    app.see("Apple");
    app.see("Rice");
    // Searchable again: the field starts empty, and still filters.
    app.key("f7");
    app.wait_for("id:food-search").unwrap();
    app.see("Apple");
    app.type_text("Search", "cel").unwrap();
    app.see_row(">Celery");
    assert!(!app.shows("Apple"));
    // Off while closed, then reopened: every item.
    app.key("escape");
    app.gone("role:listbox");
    app.key("f7");
    app.open_list();
    app.see("Apple");
    app.see("Celery");
}

#[test]
fn search_filters_the_items_and_their_sections() {
    let mut app = desktop(HarnessProps {
        searchable: true,
        ..props(fruits())
    });
    app.open_list();
    app.type_text("Search", "ER").unwrap();
    // Case-insensitive; sections keep their matches; the first match is
    // highlighted.
    app.see_row(">Blueberry");
    app.see("Celery");
    app.see("Fruits");
    app.see("Vegetables");
    assert!(!app.shows("Apple"));
    assert!(!app.shows("Rice"));
    // The keys move in the matches while the field edits.
    app.key("down");
    app.see_row(">Celery");
    app.type_text("text:ER", "zz").unwrap();
    app.see("No match");
    assert!(!app.shows("Fruits"));
    // Escape closes; the next opening starts with every item again.
    app.key("escape");
    app.gone("role:listbox");
    app.open_list();
    app.see("Apple");
    app.see("Rice");
    assert!(!app.shows("No match"));
    app.type_text("Search", "ric").unwrap();
    app.see_row(">Rice");
    app.key("enter");
    app.gone("role:listbox");
    app.see("Value: rice");
}

#[test]
fn search_matches_item_keywords_and_drops_empty_sections() {
    let items = vec![
        SelectItem::new("apple", "Apple")
            .group("Fruits")
            .keywords(["orchard", "Honeycrisp"]),
        SelectItem::new("carrot", "Carrot")
            .group("Vegetables")
            .keywords(["root", "orange"]),
        SelectItem::new("rice", "Rice").keywords(["grain"]),
    ];
    let mut app = desktop(HarnessProps {
        searchable: true,
        ..props(items)
    });
    app.open_list();
    app.type_text("Search", "ROOT").unwrap();
    app.see_row(">Carrot");
    app.see("Vegetables");
    assert!(!app.shows("Apple"));
    assert!(!app.shows("Fruits"));
    assert!(!app.shows("Rice"));
    app.key("enter");
    app.gone("role:listbox");
    app.see("Value: carrot");

    app.open_list();
    app.type_text("Search", "grain").unwrap();
    app.see_row(">Rice");
    assert!(!app.shows("Carrot"));
    assert!(!app.shows("Vegetables"));
}

#[test]
fn typing_in_the_search_field_is_reported_and_a_new_opening_is_not() {
    let mut app = desktop(HarnessProps {
        searchable: true,
        ..props(fruits())
    });
    app.open_list();
    app.type_text("Search", "ce").unwrap();
    app.log_ends("query:c query:ce");
    app.see("Query: ce");
    app.see_row(">Celery");
    assert!(!app.shows("Apple"));
    // The field's own query starts empty again at the next opening, which
    // is no typing to report (as `Combobox`'s).
    app.key("escape");
    app.gone("role:listbox");
    app.open_list();
    app.see("Apple");
    app.log_ends("query:ce cancel openChange:false:Cancel close openChange:true:TriggerPress open");
}

#[test]
fn the_query_is_the_apps_when_it_sets_one() {
    let mut app = desktop(HarnessProps {
        searchable: true,
        controlled_query: true,
        ..props(fruits())
    });
    app.open_list();
    app.type_text("Search", "ce").unwrap();
    app.see("Query: ce");
    app.log_ends("query:c query:ce");
    // The app's query filters the rows, its first match highlighted.
    app.see_row(">Celery");
    assert!(!app.shows("Apple"));
    // A query the app sets on its own does the same, in the field too.
    app.key("f8");
    app.see_row(">Rice");
    assert!(!app.shows("Celery"));
    app.wait_for("text:ri").unwrap();
    // It stays the app's across openings: the app clears it when it wants.
    app.key("escape");
    app.gone("role:listbox");
    app.open_list();
    app.see("Rice");
    assert!(!app.shows("Apple"));
}

#[test]
fn each_opening_starts_from_the_default_query() {
    let mut app = desktop(HarnessProps {
        searchable: true,
        default_query: Some("ce".into()),
        ..props(fruits())
    });
    app.open_list();
    // The opening's own query, not a new one: opened by a press with
    // nothing chosen, no row is highlighted (as without a query).
    app.see_row("Celery");
    app.see_row("Rice");
    assert_eq!(app.highlighted(), None);
    assert!(!app.shows("Apple"));
    app.type_text("text:ce", "x").unwrap();
    app.see("No match");
    app.key("escape");
    app.gone("role:listbox");
    app.open_list();
    app.see("Celery");
    assert!(!app.shows("Apple"));
    // Opened by Down, the first item the query shows.
    let mut app = focused(HarnessProps {
        searchable: true,
        default_query: Some("ce".into()),
        ..props(fruits())
    });
    app.key("down");
    app.see_row(">Celery");
    assert!(!app.shows("Apple"));
}

#[test]
fn without_a_search_field_the_apps_query_filters_nothing() {
    let mut app = desktop(HarnessProps {
        controlled_query: true,
        ..props(fruits())
    });
    app.key("f8");
    app.open_list();
    app.see("Apple");
    app.see("Rice");
    // With the field, it filters.
    app.key("f7");
    app.wait_for("id:food-search").unwrap();
    app.see("Rice");
    app.gone("role:option[Apple]");
}

#[test]
fn screen_readers_hear_the_search_field_by_its_label() {
    let mut app = desktop(HarnessProps {
        searchable: true,
        ..props(fruits())
    });
    app.open_list();
    // The app's words name the field, not its placeholder.
    assert_eq!(app.screen().count("label:Search food"), Ok(1));
    app.type_text("label:Search food", "cel").unwrap();
    app.see_row(">Celery");
}

#[test]
fn ui_tests_find_the_search_field_by_its_test_id() {
    let mut app = desktop(HarnessProps {
        searchable: true,
        ..props(fruits())
    });
    app.open_list();
    assert_eq!(app.screen().count("id:food-search"), Ok(1));
    app.type_text("id:food-search", "cel").unwrap();
    app.see_row(">Celery");
    assert!(!app.shows("Apple"));
}

#[test]
fn a_search_keystroke_in_a_long_list_sends_only_the_rows_in_view() {
    let mut app = desktop(HarnessProps {
        searchable: true,
        ..props(many(5000))
    });
    app.open_list();
    app.see("Item 0");
    app.type_text("Search", "4").unwrap();
    app.see_row(">Item 4");
    app.idle(Duration::from_millis(50)).unwrap();
    app.seen.lock().unwrap().items = 0;
    app.type_text("text:4", "2").unwrap();
    app.see_row(">Item 42");
    app.idle(Duration::from_millis(50)).unwrap();
    let items = app.seen.lock().unwrap().items;
    println!("a search keystroke over 5000 items: {items} mount items");
    // The rows in view change (and their window's): nothing grows with
    // the items.
    assert!(items < 600, "{items} mount items for a keystroke");
}

/// The header is the popup's or sheet's first child, above the search field
/// and outside the rows' scroll view: a list taller than its room shrinks
/// under it.
#[test]
fn the_header_stays_above_the_search_field_and_a_long_list() {
    for (os, idiom) in [(Os::MacOs, Idiom::Desktop), (Os::Ios, Idiom::Phone)] {
        let mut app = start_on(
            HarnessProps {
                header: true,
                searchable: true,
                ..props(many(200))
            },
            os,
            idiom,
            false,
        );
        assert!(!app.shows("Choose food"));
        app.open_list();
        app.see("Item 0");
        app.wait(Duration::from_millis(400)).unwrap();
        let header = app.bounds("id:header");
        let search = app.bounds("id:food-search");
        let list = app.bounds("role:listbox");
        assert_eq!(header.size.height, px(40.0), "{os:?}: it keeps its height");
        assert_eq!(header.bottom(), search.origin.y, "{os:?}");
        assert!(search.bottom() <= list.origin.y, "{os:?}");
        assert!(
            list.bottom() <= px(844.0),
            "{os:?}: the list fits: {list:?}"
        );
        // It shows with no row too, and again at the next opening.
        app.type_text("id:food-search", "zzz").unwrap();
        app.see("No match");
        assert!(app.shows("Choose food"));
        app.back().unwrap();
        app.gone("text:Choose food");
        app.open_list();
        app.see("Choose food");
    }
}

// 7. Typeahead.

#[test]
fn typeahead_jumps_to_the_next_title_starting_with_what_was_typed() {
    let mut app = focused(props(fruits()));
    app.key("down");
    app.see_row(">Apple");
    app.key("c");
    app.see_row(">Carrot");
    app.key("c");
    app.see_row(">Celery");
    // Typed on, `ccr` matches nothing: the highlight stays.
    app.key("r");
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(app.highlighted().as_deref(), Some("Celery"));
    // A pause starts again; Banana is disabled.
    app.wait(Duration::from_millis(1100)).unwrap();
    app.key("b");
    app.see_row(">Blueberry");
    app.wait(Duration::from_millis(1100)).unwrap();
    app.key("r");
    app.see_row(">Rice");
}

#[test]
fn typeahead_matches_title_only_and_ignores_keywords() {
    let items = vec![
        SelectItem::new("apple", "Apple").keywords(["orchard"]),
        SelectItem::new("carrot", "Carrot").keywords(["root"]),
        SelectItem::new("plum", "Plum"),
    ];
    let mut app = focused(props(items));
    // Closed trigger: a keyword's initial chooses nothing; a title's does.
    app.key("o");
    app.wait(Duration::from_millis(50)).unwrap();
    app.see("Value: none");
    app.wait(Duration::from_millis(1100)).unwrap();
    app.key("r");
    app.wait(Duration::from_millis(50)).unwrap();
    app.see("Value: none");
    app.wait(Duration::from_millis(1100)).unwrap();
    app.key("c");
    app.see("Value: carrot");

    // Open list without search: a keyword's initial leaves the highlight.
    app.key("down");
    app.see_row(">Carrot ✓");
    app.wait(Duration::from_millis(1100)).unwrap();
    app.key("o");
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(app.highlighted().as_deref(), Some("Carrot"));
    app.wait(Duration::from_millis(1100)).unwrap();
    app.key("p");
    app.see_row(">Plum");
}

#[test]
fn typeahead_on_the_closed_trigger_chooses() {
    let mut app = focused(props(fruits()));
    app.key("c");
    app.wait_until("carrot chosen", Duration::from_secs(5), |s| {
        s.shows("Value: carrot")
    })
    .unwrap();
    assert!(!app.shows("Apple"), "it stays closed");
    app.key("c");
    app.see("Value: celery");
    assert_eq!(app.log(), "change:carrot change:celery");
}

/// Titles a US key does not type: accented and Cyrillic.
fn worldly() -> Vec<SelectItem> {
    vec![
        SelectItem::new("apple", "Apple"),
        SelectItem::new("eclair", "Éclair"),
        SelectItem::new("borscht", "Борщ"),
        SelectItem::new("ice", "Ice"),
    ]
}

fn places() -> Vec<SelectItem> {
    vec![
        SelectItem::new("nl", "Netherlands"),
        SelectItem::new("ny", "New York"),
        SelectItem::new("nz", "New Zealand"),
        SelectItem::new("no", "Norway"),
    ]
}

#[test]
fn typeahead_takes_the_characters_a_key_types() {
    let mut app = focused(props(worldly()));
    app.key("down");
    app.see_row(">Apple");
    // Shift's capital is typed text, as the lower case letter is.
    app.key("shift+i");
    app.see_row(">Ice");
    app.wait(Duration::from_millis(1100)).unwrap();
    // A French layout's key types `é`, a Russian one's `б`: no keystroke
    // names them.
    app.press_char("é").unwrap();
    app.see_row(">Éclair");
    app.wait(Duration::from_millis(1100)).unwrap();
    app.press_char("Б").unwrap();
    app.see_row(">Борщ");
}

#[test]
fn a_shortcut_with_command_or_control_is_not_typed() {
    let mut app = focused(props(worldly()));
    app.key("down");
    app.see_row(">Apple");
    app.key("ctrl+i");
    app.key("cmd+i");
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(app.highlighted().as_deref(), Some("Apple"));
}

#[test]
fn typeahead_takes_a_capital_and_a_space_while_typing() {
    let mut app = focused(props(places()));
    app.key("down");
    app.see_row(">Netherlands");
    // A capital is its letter; the space goes on what is being typed
    // instead of choosing.
    for key in ["shift+n", "e", "w", "space", "shift+z"] {
        app.key(key);
    }
    app.see_row(">New Zealand");
    assert!(app.shows("New York"), "the list stays open");
    assert!(!app.log().contains("change:"), "the log: {}", app.log());
    // After a pause Space chooses again.
    app.wait(Duration::from_millis(1100)).unwrap();
    app.key("space");
    app.see("Value: nz");
}

#[test]
fn typeahead_on_the_closed_trigger_takes_a_space_while_typing() {
    let mut app = focused(props(places()));
    for key in ["n", "e", "w", "space", "z"] {
        app.key(key);
    }
    app.see("Value: nz");
    assert!(!app.shows("Norway"), "the space opened nothing");
    // After a pause Space opens the list.
    app.wait(Duration::from_millis(1100)).unwrap();
    app.key("space");
    app.see_row(">New Zealand ✓");
}

// 8. Revealing the highlighted row.

#[test]
fn the_highlighted_row_is_revealed_once_when_it_is_not_in_view() {
    let mut app = focused(props(many(200)));
    app.key("down");
    app.see_row(">Item 0");
    let before = app.scrolls();
    app.key("end");
    app.see_row(">Item 199");
    let after = app.scrolls();
    assert!(after > before, "End scrolled to the last row");
    // Up stays in view: no scroll.
    app.key("up");
    app.see_row(">Item 198");
    assert_eq!(app.scrolls(), after);
    app.key("home");
    app.see_row(">Item 0");
    assert!(app.scrolls() > after);
    // A page is the rows in view.
    app.key("pagedown");
    let page: usize = app
        .highlighted()
        .and_then(|t| t.strip_prefix("Item ")?.parse().ok())
        .unwrap();
    assert!(page > 5 && page < 100, "a page of {page}");
}

#[test]
fn opening_reveals_the_chosen_item() {
    let mut app = desktop(HarnessProps {
        value: Some("item150".into()),
        ..props(many(200))
    });
    app.open_list();
    app.see_row(">Item 150 ✓");
}

#[test]
fn a_long_list_makes_only_the_rows_in_view() {
    let mut app = desktop(props(many(5000)));
    app.open_list();
    app.see("Item 0");
    let rows = app.screen().count("role:option").unwrap();
    assert!(rows > 5 && rows < 300, "{rows} rows made");
}

// 9. Presentation.

#[test]
fn on_the_desktops_the_popup_is_at_the_trigger_as_wide_and_within_the_window() {
    let mut app = desktop(props(many(200)));
    app.open_list();
    app.see("Item 0");
    app.wait(Duration::from_millis(100)).unwrap();
    let list = app.role_id(AccessibilityRole::Listbox);
    let trigger = app.role_id(AccessibilityRole::Combobox);
    let seen = app.seen.lock().unwrap();
    let popup = seen.parents[&list];
    // An overlay is placed at its window's root view, not inside the trigger
    // it belongs to (the app root is the window here).
    let mut node = popup;
    let mut at_root = seen.roots.contains(&popup);
    while !at_root {
        let Some(&parent) = seen.parents.get(&node) else {
            break;
        };
        if seen.roots.contains(&parent) {
            at_root = true;
            break;
        }
        node = parent;
    }
    assert!(at_root, "an overlay of its window's root view");
    let frame = seen.frames[&popup];
    // Below the trigger (its 160 × 30 view at 40, 100), at its start.
    assert_eq!(frame.origin.x, px(40.0));
    assert_eq!(frame.origin.y, px(130.0));
    // As wide as the trigger: filled from Rust, the combobox is the view
    // the select makes around the app's element, which lays that element
    // out through and takes its 160 (a TSX trigger is the app's element
    // itself, as wide: the engine's `a_base_select_on_a_desktop_…`). Its
    // rows have no width of their own.
    assert_eq!(seen.frames[&trigger].size.width, px(160.0));
    assert_eq!(frame.size.width, px(160.0), "{frame:?}");
    // Never past the window: its rows scroll.
    assert!(frame.origin.y + frame.size.height <= px(844.0), "{frame:?}");
}

/// The popup's frame once the list of `props` opened on `os` (a desktop).
fn popup_frame_on(os: Os, props: HarnessProps) -> Bounds<Points> {
    let mut app = start_on(props, os, Idiom::Desktop, false);
    app.open_list();
    app.see("Carrot");
    app.wait(Duration::from_millis(100)).unwrap();
    let list = app.role_id(AccessibilityRole::Listbox);
    let seen = app.seen.lock().unwrap();
    seen.frames[&seen.parents[&list]]
}

#[test]
fn on_macos_the_chosen_item_opens_over_the_trigger() {
    let chosen = HarnessProps {
        value: Some("carrot".into()),
        ..props(fruits())
    };
    let frame = popup_frame_on(Os::MacOs, chosen);
    // Its rows above Carrot go above the trigger (at 100), so Carrot's row
    // lies over it, as a pop-up button's menu does.
    assert!(frame.origin.y < px(100.0), "{frame:?}");
    assert_eq!(frame.origin.x, px(40.0));
    // With nothing chosen there is no row to lay over it: below.
    let frame = popup_frame_on(Os::MacOs, props(fruits()));
    assert_eq!(frame.origin.y, px(130.0), "{frame:?}");
}

/// The header's height counts: the chosen row still lies over the trigger,
/// the popup starting higher by the header.
#[test]
fn a_header_keeps_the_chosen_item_over_the_trigger_on_macos() {
    let mut app = desktop(HarnessProps {
        value: Some("apple".into()),
        header: true,
        ..props(fruits())
    });
    app.open_list();
    app.see_row(">Apple ✓");
    let row = app.bounds("role:option[Apple]");
    let trigger = app.bounds("id:trigger");
    // Within the rounding to whole points.
    let off = row.center().y.0 - trigger.center().y.0;
    assert!(off.abs() < 1.0, "{row:?} {trigger:?}");
    // Its section's title is between them.
    assert!(app.bounds("id:header").bottom() < row.origin.y);
}

#[test]
fn on_windows_and_linux_the_list_drops_below_the_trigger() {
    for os in [Os::Windows, Os::Linux, Os::Web] {
        let chosen = HarnessProps {
            value: Some("carrot".into()),
            ..props(fruits())
        };
        let frame = popup_frame_on(os, chosen);
        // Below the trigger (its 160 × 30 view at 40, 100), at its start,
        // as wide, whatever is chosen.
        assert_eq!(frame.origin.x, px(40.0), "{os:?}");
        assert_eq!(frame.origin.y, px(130.0), "{os:?}: {frame:?}");
        assert_eq!(frame.size.width, px(160.0), "{os:?}: {frame:?}");
    }
}

#[test]
fn without_cover_the_list_drops_below_the_trigger_on_macos() {
    let chosen = HarnessProps {
        value: Some("carrot".into()),
        cover: Some(false),
        ..props(fruits())
    };
    let frame = popup_frame_on(Os::MacOs, chosen);
    // Below the trigger (its 160 × 30 view at 40, 100), at its start, as
    // wide, although an item is chosen: as on the other desktops.
    assert_eq!(frame.origin.x, px(40.0), "{frame:?}");
    assert_eq!(frame.origin.y, px(130.0), "{frame:?}");
    assert_eq!(frame.size.width, px(160.0), "{frame:?}");
}

#[test]
fn with_cover_the_chosen_item_opens_over_the_trigger_on_every_desktop() {
    for os in [Os::Windows, Os::Linux, Os::Web] {
        let chosen = HarnessProps {
            value: Some("carrot".into()),
            cover: Some(true),
            ..props(fruits())
        };
        let frame = popup_frame_on(os, chosen);
        // Carrot's row lies over the trigger (at 100), the rows above it
        // above the trigger, as on macOS.
        assert!(frame.origin.y < px(100.0), "{os:?}: {frame:?}");
        assert_eq!(frame.origin.x, px(40.0), "{os:?}");
    }
    // With nothing chosen there is no row to lay over it: below.
    let frame = popup_frame_on(
        Os::Windows,
        HarnessProps {
            cover: Some(true),
            ..props(fruits())
        },
    );
    assert_eq!(frame.origin.y, px(130.0), "{frame:?}");
}

// 10. Accessibility.

#[test]
fn screen_readers_hear_a_combobox_a_listbox_and_its_options() {
    let mut app = desktop(HarnessProps {
        value: Some("carrot".into()),
        ..props(fruits())
    });
    let trigger = app.trigger();
    assert_eq!(trigger.accessibility.role, AccessibilityRole::Combobox);
    assert_eq!(trigger.accessibility.label.as_deref(), Some("Food"));
    assert_eq!(trigger.accessibility.state.expanded, Some(false));
    assert!(trigger.accessibility.state.has_popup, "it opens a popup");
    assert_eq!(
        trigger
            .accessibility
            .value
            .as_ref()
            .and_then(|v| v.text.as_deref()),
        Some("Carrot")
    );
    app.open_list();
    app.see_row(">Carrot ✓");
    assert_eq!(app.trigger().accessibility.state.expanded, Some(true));
    assert!(app.screen().matches("role:listbox").unwrap());
    assert!(app.screen().selected("role:option[Carrot]").unwrap());
    assert!(!app.screen().selected("role:option[Apple]").unwrap());
    assert!(!app.screen().enabled("role:option[Banana]").unwrap());
    let header = app.screen().count("role:header").unwrap();
    assert_eq!(header, 2);
}

#[test]
fn the_trigger_keeps_the_states_the_app_gives_it() {
    let mut app = desktop(HarnessProps {
        invalid: true,
        ..props(fruits())
    });
    let state = app.trigger().accessibility.state;
    assert!(state.invalid, "the app's `invalid` stays");
    assert!(state.busy, "the app's `busy` stays");
    assert_eq!(state.expanded, Some(false), "the select's `expanded` wins");
    assert!(state.has_popup);
    app.key("f6");
    assert!(
        !app.trigger().accessibility.state.invalid,
        "the app's `invalid` follows its changes"
    );
    app.open_list();
    let state = app.trigger().accessibility.state;
    assert!(!state.invalid);
    assert!(state.busy);
    assert_eq!(state.expanded, Some(true));
    app.key("f6");
    let state = app.trigger().accessibility.state;
    assert!(state.invalid);
    assert_eq!(state.expanded, Some(true), "the select's `expanded` stays");
}

#[test]
fn a_keys_highlight_takes_the_screen_readers_focus() {
    let mut app = start_on(props(fruits()), Os::MacOs, Idiom::Desktop, true);
    app.key("tab");
    app.key("down");
    app.see_row(">Apple");
    app.key("down");
    app.see_row(">Blueberry");
    let row = app.id("role:option[Blueberry]");
    app.wait_until("the focus", Duration::from_secs(5), |s| {
        s.commands()
            .iter()
            .any(|(id, c)| *id == row && *c == Command::AccessibilityFocus)
    })
    .unwrap();
}

/// Where screen readers follow active descendants, the trigger, which
/// keeps the keyboard focus, names the highlighted row as its active
/// descendant and the listbox as what it controls; nothing is announced
/// and no row takes the screen reader's focus.
#[test]
fn the_trigger_names_the_highlighted_row_as_its_active_descendant() {
    let mut app = reading_active_descendants(props(fruits()));
    let trigger = app.screen().id("role:combobox").unwrap();
    assert_eq!(app.screen().active_descendant("role:combobox"), Ok(None));
    app.key("tab");
    app.key("down");
    app.see_row(">Apple");
    let listbox = app.screen().id("role:listbox").unwrap();
    let apple = app.screen().id("role:option[Apple]").unwrap();
    app.wait_until("the trigger naming Apple", Duration::from_secs(5), |s| {
        s.active_descendant("role:combobox") == Ok(Some(apple))
    })
    .unwrap();
    assert_eq!(
        app.screen().accessibility_controls("role:combobox"),
        Ok(Some(listbox))
    );
    app.key("down");
    app.see_row(">Blueberry");
    let blueberry = app.screen().id("role:option[Blueberry]").unwrap();
    app.wait_until(
        "the trigger naming Blueberry",
        Duration::from_secs(5),
        |s| s.active_descendant("role:combobox") == Ok(Some(blueberry)),
    )
    .unwrap();
    assert!(
        !app.screen()
            .commands()
            .iter()
            .any(|(_, c)| *c == Command::AccessibilityFocus || matches!(c, Command::Announce(_))),
        "the relation alone tells the screen reader"
    );
    // Closed: it names nothing.
    app.key("escape");
    app.gone("role:listbox");
    assert_eq!(app.screen().id("role:combobox"), Ok(trigger));
    assert_eq!(app.screen().active_descendant("role:combobox"), Ok(None));
    assert_eq!(
        app.screen().accessibility_controls("role:combobox"),
        Ok(None)
    );
}

#[test]
fn active_descendant_follows_replacement_row_at_same_index() {
    // Mount Kiwi first (index 0, disabled) and Apple second (index 1, highlighted).
    let mut app = reading_active_descendants(props(vec![
        SelectItem::new("kiwi", "Kiwi").disabled(true),
        SelectItem::new("apple", "Apple"),
    ]));
    app.key("tab");
    app.key("down");
    app.see_row(">Apple");
    let apple = app.screen().id("role:option[Apple]").unwrap();
    app.wait_until("the trigger naming Apple", Duration::from_secs(5), |s| {
        s.active_descendant("role:combobox") == Ok(Some(apple))
    })
    .unwrap();
    // F3 moves Apple to index 0 (highlighted) and Kiwi to index 1 (disabled).
    app.key("f3");
    app.see_row(">Apple");
    app.wait_until(
        "the trigger still naming Apple",
        Duration::from_secs(2),
        |s| s.active_descendant("role:combobox") == Ok(Some(apple)),
    )
    .unwrap();
    // F4 swaps them back: Kiwi (mounted first!) claims index 0, then Apple
    // (mounted second!) loses index 0 and must not wipe Kiwi's active_row.
    app.key("f4");
    app.see_row(">Kiwi");
    let kiwi = app.screen().id("role:option[Kiwi]").unwrap();
    app.wait_until("the trigger naming Kiwi", Duration::from_secs(1), |s| {
        s.active_descendant("role:combobox") == Ok(Some(kiwi))
    })
    .unwrap();
}

/// The search field, which takes the keyboard focus while it shows, names
/// the highlighted row too.
#[test]
fn the_search_field_names_the_highlighted_row() {
    let mut app = reading_active_descendants(HarnessProps {
        searchable: true,
        ..props(fruits())
    });
    app.open_list();
    app.type_text("Search", "cel").unwrap();
    app.see_row(">Celery");
    let celery = app.screen().id("role:option[Celery]").unwrap();
    let listbox = app.screen().id("role:listbox").unwrap();
    app.wait_until("the field naming Celery", Duration::from_secs(5), |s| {
        s.active_descendant("id:food-search") == Ok(Some(celery))
    })
    .unwrap();
    assert_eq!(
        app.screen().accessibility_controls("id:food-search"),
        Ok(Some(listbox))
    );
    assert!(
        !app.screen()
            .commands()
            .iter()
            .any(|(_, c)| matches!(c, Command::Announce(_))),
        "the relation alone tells the screen reader"
    );
}

#[test]
fn while_searching_the_highlight_is_announced() {
    let mut app = start_on(
        HarnessProps {
            searchable: true,
            ..props(fruits())
        },
        Os::MacOs,
        Idiom::Desktop,
        true,
    );
    app.open_list();
    app.type_text("Search", "cel").unwrap();
    app.see_row(">Celery");
    app.wait_until("the announcement", Duration::from_secs(5), |s| {
        s.commands()
            .iter()
            .any(|(_, c)| matches!(c, Command::Announce(m) if m == "Celery"))
    })
    .unwrap();
    // The search field keeps the focus: no row takes it.
    assert!(
        !app.screen()
            .commands()
            .iter()
            .any(|(_, c)| *c == Command::AccessibilityFocus)
    );
}

// 11. Controlled and not.

#[test]
fn a_controlled_value_is_the_apps() {
    // The app does not follow: the choice is reported, the value stays.
    let mut app = focused(HarnessProps {
        controlled: true,
        follow: false,
        value: Some("rice".into()),
        ..props(fruits())
    });
    app.key("down");
    app.see_row(">Rice ✓");
    app.key("home");
    app.key("enter");
    app.gone("role:listbox");
    app.log_ends("change:apple openChange:false:Select close");
    app.see("Value: rice");
    app.key("down");
    app.see_row(">Rice ✓");
    // `null`: nothing is chosen.
    let mut app = desktop(HarnessProps {
        controlled: true,
        value: None,
        ..props(fruits())
    });
    assert!(app.trigger().accessibility.value.is_none());
    app.open_list();
    app.see("Apple");
    let rows = app.seen.lock().unwrap().options.rows(app.screen());
    assert!(
        rows.iter().all(|r| !r.chosen),
        "nothing is chosen: {rows:?}"
    );
}

#[test]
fn an_uncontrolled_value_starts_at_the_default_and_follows_choices() {
    let mut app = desktop(HarnessProps {
        controlled: false,
        follow: false,
        value: Some("apple".into()),
        ..props(fruits())
    });
    app.open_list();
    app.see_row(">Apple ✓");
    app.press("role:option[Rice]").unwrap();
    app.gone("role:listbox");
    app.open_list();
    app.see_row(">Rice ✓");
}

#[test]
fn a_controlled_open_state_is_the_apps() {
    // The app does not follow: the request is reported, it stays closed.
    let mut app = desktop(HarnessProps {
        controlled_open: true,
        follow: false,
        ..props(fruits())
    });
    app.press("role:combobox").unwrap();
    app.log_ends("openChange:true:TriggerPress");
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(!app.shows("Apple"));
    assert_eq!(app.log(), "openChange:true:TriggerPress");
    // It follows: open, and closed by a choice.
    let mut app = desktop(HarnessProps {
        controlled_open: true,
        ..props(fruits())
    });
    app.open_list();
    app.press("role:option[Apple]").unwrap();
    app.gone("role:listbox");
    app.log_ends("change:apple openChange:false:Select close");
}

// 12. Items replaced while open.

#[test]
fn the_highlight_follows_its_item_when_the_items_change() {
    let mut app = focused(props(fruits()));
    app.key("down");
    app.key("c");
    app.key("c");
    app.see_row(">Celery");
    // Celery is second now: still highlighted.
    app.key("f5");
    app.see("Kiwi");
    app.see_row(">Celery");
    // Gone: the first enabled item.
    let mut app = focused(props(fruits()));
    app.key("down");
    app.see_row(">Apple");
    app.key("f5");
    app.see_row(">Kiwi");
}

#[test]
fn the_highlight_follows_the_replacement_item_after_same_index_fallback() {
    let mut app = focused(props(fruits()));
    app.key("down");
    app.see_row(">Apple");
    // Apple is removed; the fallback lands on the same index 0 (Kiwi).
    app.key("f5");
    app.see_row(">Kiwi");
    // A subsequent update moves Kiwi to index 1 and reintroduces Apple at index 2.
    // The highlight must follow Kiwi, not jump back to the stale Apple value.
    app.key("f2");
    app.see("Mango");
    app.see_row(">Kiwi");
}

#[test]
fn items_arriving_for_a_query_that_matched_none_highlight_the_first_match() {
    let mut app = desktop(HarnessProps {
        searchable: true,
        ..props(fruits())
    });
    app.open_list();
    app.type_text("Search", "ki").unwrap();
    app.see("No match");
    // The items are replaced by ones the query matches (a search that
    // answers late).
    app.key("f5");
    app.see("Kiwi");
    app.see_row(">Kiwi");
}

// 13. What a move of the highlight costs.

/// The `renderItem` calls of each app (by its `run`): tests run side by
/// side, each app on an engine thread of its own.
static RENDERS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// A new run's id, its count at zero.
fn new_run() -> u32 {
    let mut renders = RENDERS.lock().unwrap();
    renders.push(0);
    (renders.len() - 1) as u32
}

fn renders_of(run: u32) -> usize {
    RENDERS.lock().unwrap()[run as usize]
}

#[derive(Clone, PartialEq, Props)]
struct LongProps {
    items: usize,
    /// Where its `renderItem` calls count ([`RENDERS`]).
    run: u32,
}

/// A select of `items` items (`Item 0`, ...) whose rows a counting
/// `renderItem` draws, its value `Item 3`, the highlight's as
/// `highlight:…` (an `onChange` of the app's would close it: the chosen
/// title is the trigger's).
#[component]
fn Long(props: LongProps) -> impl IntoElement {
    let run = props.run as usize;
    select()
        .items(many(props.items))
        .default_value(SharedString::from("item3"))
        .item_class("focus:opacity-50")
        .trigger(
            view()
                .test_id("trigger")
                .w(px(160.0))
                .h(px(30.0))
                .child(text("Pick")),
        )
        .render_item(move |e: &SelectEntry| {
            RENDERS.lock().unwrap()[run] += 1;
            text(e.title.clone())
        })
        .w(px(200.0))
}

/// What a step sent: mount items, views made, views deleted, and calls of
/// `renderItem`.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Cost {
    items: usize,
    made: usize,
    deleted: usize,
    renders: usize,
}

/// What `steps` cost in a select of `items` items opened on the desktop
/// and highlighting its value.
fn cost_of(items: usize, steps: &dyn Fn(&mut Headless)) -> Cost {
    let run = new_run();
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Long>(move || LongProps {
            items,
            run,
        }))
    };
    config.environment.os = Os::MacOs;
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    app.wait_for("text:Pick").unwrap();
    app.press("role:combobox").unwrap();
    app.wait_for("role:option[Item 3]").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    let counts = Arc::new(Mutex::new(Cost::default()));
    let into = counts.clone();
    app.observe(move |_, batch| {
        let mut c = into.lock().unwrap();
        c.items += batch.items.len();
        for item in &batch.items {
            match item {
                MountItem::Create { .. } => c.made += 1,
                MountItem::Delete { .. } => c.deleted += 1,
                _ => {}
            }
        }
    });
    let before = renders_of(run);
    steps(&mut app);
    app.idle(Duration::from_millis(50)).unwrap();
    Cost {
        renders: renders_of(run) - before,
        ..*counts.lock().unwrap()
    }
}

/// Down from the value (`Item 3`) to `Item 4`.
fn cost_of_a_key(items: usize) -> Cost {
    cost_of(items, &|app| {
        app.press_key("down").unwrap();
        app.idle(Duration::from_millis(50)).unwrap();
    })
}

/// The pointer moving onto `Item 5`.
fn cost_of_a_hover(items: usize) -> Cost {
    cost_of(items, &|app| {
        app.hover("role:option[Item 5]").unwrap();
        app.idle(Duration::from_millis(50)).unwrap();
    })
}

/// The most mount items one move of the highlight sends: the projected
/// state of the row left and of the row reached, no other row's.
const MOVE_ITEMS: usize = 4;

#[test]
fn a_key_press_restyles_the_rows_it_concerns_and_draws_nothing() {
    let few = cost_of_a_key(20);
    let many = cost_of_a_key(5000);
    assert_eq!(
        few, many,
        "the cost of a key press does not grow with the items"
    );
    assert_eq!(
        (few.made, few.deleted),
        (0, 0),
        "a key press makes and deletes no view"
    );
    assert_eq!(few.renders, 0, "a key press calls no `renderItem`");
    assert!(few.items <= MOVE_ITEMS, "{} mount items", few.items);
}

#[test]
fn the_pointer_moving_the_highlight_draws_nothing() {
    let few = cost_of_a_hover(20);
    let many = cost_of_a_hover(5000);
    assert_eq!(
        few, many,
        "the cost of a hover does not grow with the items"
    );
    assert_eq!((few.made, few.deleted, few.renders), (0, 0, 0));
    assert!(few.items <= MOVE_ITEMS, "{} mount items", few.items);
}

/// A select the app describes by its help line until it presses "Drop
/// help", and one whose own trigger names its help line itself.
#[component]
fn DescribedSelects() -> impl IntoElement {
    let food_help = element_ref();
    let drink_help = element_ref();
    let named = signal(true);
    let trigger = |words: &'static str| view().w(px(160.0)).h(px(30.0)).child(text(words));
    view()
        .child(
            select()
                .test_id("food")
                .items(vec![SelectItem::new("apple", "Apple")])
                .accessibility_label("Food")
                .accessibility_described_by(Prop::bind(move || match named.get() {
                    true => food_help.into(),
                    false => None,
                }))
                .trigger(trigger("Pick food")),
        )
        .child(text("Served at noon.").element_ref(&food_help))
        .child(
            select()
                .items(vec![SelectItem::new("tea", "Tea")])
                .accessibility_label("Drink")
                .trigger(trigger("Pick a drink").accessibility_described_by(Some(drink_help))),
        )
        .child(text("Served hot.").element_ref(&drink_help))
        .child(
            view()
                .on_press(move |_: &()| named.set(false))
                .child(text("Drop help")),
        )
}

#[test]
fn its_help_line_is_read_on_the_trigger_and_an_app_triggers_own_stays() {
    let config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<DescribedSelects>())
    };
    let mut app = Headless::start(config).expect("the engine starts");
    app.first_render().unwrap();
    let screen = app.screen();
    assert_eq!(
        screen.accessibility_described_by("role:combobox[Food]"),
        Ok(Some(screen.id("text:Served at noon.").unwrap()))
    );
    assert_eq!(
        screen.accessibility_description("role:combobox[Food]"),
        Ok(Some("Served at noon.".to_owned()))
    );
    // The trigger takes the focus: the select around it is not described.
    assert_eq!(screen.accessibility_described_by("id:food"), Ok(None));
    // A select that names none leaves the app's trigger its own.
    assert_eq!(
        screen.accessibility_described_by("role:combobox[Drink]"),
        Ok(Some(screen.id("text:Served hot.").unwrap()))
    );
    app.press("text:Drop help").unwrap();
    let screen = app.screen();
    assert_eq!(
        screen.accessibility_described_by("role:combobox[Food]"),
        Ok(None)
    );
    assert_eq!(
        screen.accessibility_description("role:combobox[Food]"),
        Ok(None)
    );
}

#[test]
fn the_highlight_the_pointer_gave_leaves_with_it() {
    let mut app = desktop(props(fruits()));
    app.open_list();
    app.hover("role:option[Apple]").unwrap();
    app.see_row(">Apple");
    // Onto a disabled row: the pointer's highlight goes.
    app.hover("role:option[Banana]").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(app.highlighted(), None);
    // Back onto a row, then off it to another: it follows, never two.
    app.hover("role:option[Celery]").unwrap();
    app.see_row(">Celery");
    app.hover("role:option[Rice]").unwrap();
    app.see_row(">Rice");
    // Off the rows: none is highlighted, and Return chooses nothing.
    app.hover("role:listbox").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(app.highlighted(), None);
    app.key("enter");
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(!app.log().contains("change:rice"), "the log: {}", app.log());
}

#[test]
fn a_keys_highlight_stays_when_the_pointer_leaves_the_row_it_had_highlighted() {
    let mut app = desktop(props(fruits()));
    app.open_list();
    app.hover("role:option[Apple]").unwrap();
    app.see_row(">Apple");
    // Down moves the highlight past disabled Banana: it is the key's now.
    app.key("down");
    app.see_row(">Blueberry");
    // The pointer leaves Apple's row and the list: Blueberry stays.
    app.hover("id:elsewhere").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(app.highlighted().as_deref(), Some("Blueberry"));
    app.key("enter");
    app.see("Value: blueberry");
}

const LONG: &str = "A very long option label that runs well past the width of the list it sits in, so it must be cut";

/// An open select whose rows are `flex-row px-3`, an item far longer than
/// the screen, drawn by `renderItem` as a shrinking row around a one-line
/// text.
#[component]
fn NarrowSelect() -> impl IntoElement {
    select()
        .items(vec![
            SelectItem::new("long", LONG),
            SelectItem::new("short", "Short"),
        ])
        .default_open(true)
        .accessibility_label("Narrow")
        .item_class("flex-row px-3 py-2")
        .trigger(view().w(px(160.0)).h(px(30.0)).child(text("Pick")))
        .render_item(|e: &SelectEntry| {
            view()
                .test_id(&format!("content-{}", e.value))
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    text(e.title.clone())
                        .test_id(&format!("text-{}", e.value))
                        .flex_1()
                        .min_w(px(0.0))
                        .number_of_lines(1),
                )
        })
        .w(px(200.0))
}

#[test]
fn render_item_content_is_held_to_its_row() {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<NarrowSelect>())
    };
    config.environment.os = Os::MacOs;
    let mut app = Headless::start(config).expect("the engine starts");
    app.first_render().unwrap();
    app.wait_for("role:option[Short]").unwrap();
    app.idle(Duration::from_millis(400)).unwrap();
    let screen = app.screen();
    let row = screen
        .layout(&format!("role:option[{LONG}]"))
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        row.size.width.0 <= 390.0,
        "the row is within the screen: {row:?}"
    );
    for id in ["id:content-long", "id:text-long"] {
        let inner = screen.layout(id).unwrap().unwrap().bounds;
        assert!(inner.origin.x >= row.origin.x, "{id}: {inner:?} in {row:?}");
        assert!(
            inner.origin.x.0 + inner.size.width.0 <= row.origin.x.0 + row.size.width.0 - 12.0 + 0.5,
            "{id}: {inner:?} in {row:?}"
        );
    }
}

fn assert_select_disabled(app: &mut App, disabled: bool, with_clear: bool) {
    let expected_opacity = if disabled { 0.5 } else { 1.0 };
    let selectors: &[&str] = if with_clear {
        &["id:sel", "id:trigger", "role:button[Clear food]"]
    } else {
        &["id:sel", "id:trigger"]
    };
    for sel in selectors {
        let opacity = app.screen().view_style(sel).unwrap().unwrap().opacity;
        assert!(
            (opacity - expected_opacity).abs() < 0.01,
            "{sel}: opacity {opacity}"
        );
        assert_eq!(app.screen().enabled(sel).unwrap(), !disabled, "{sel}");
    }
    if disabled {
        for sel in selectors {
            assert!(
                app.press(sel).is_err(),
                "{sel} should reject press while disabled"
            );
        }
        assert_eq!(app.screen().count("role:listbox").unwrap(), 0);
    }
}

#[test]
fn a_disabled_select_disables_its_root_and_parts() {
    let mut app = desktop(HarnessProps {
        disabled: true,
        cleanable: true,
        value: Some("apple".into()),
        ..props(fruits())
    });
    assert_select_disabled(&mut app, true, true);
    app.wait(Duration::from_millis(50)).unwrap();
    app.see("Value: apple");
}

#[test]
fn toggling_disabled_updates_select_root_and_restores_selection() {
    let mut app = desktop(props(fruits()));
    assert_select_disabled(&mut app, false, false);

    app.key("f10");
    app.settle();
    assert_select_disabled(&mut app, true, false);

    app.key("f10");
    app.settle();
    assert_select_disabled(&mut app, false, false);

    app.press("id:sel").unwrap();
    app.wait_for("role:listbox").unwrap();
    app.press("role:option[Carrot]").unwrap();
    app.gone("role:listbox");
    app.see("Value: carrot");
}

// 14. Desktop popup width: at least as wide as the trigger, expanding for wider
// items, bounded by available room and explicit popup width constraints.

#[derive(Clone, PartialEq, Props)]
struct PopupWidthProps {
    items: Vec<SelectItem>,
    trigger_width: f32,
    value: Option<String>,
    cover: Option<bool>,
    popup_class: Option<String>,
    popup_max_w: Option<f32>,
    popup_w: Option<f32>,
    margin: f32,
    custom_render: bool,
    renders: Option<u32>,
    placement: Option<Placement>,
}

#[component]
fn PopupWidthSelect(props: PopupWidthProps) -> impl IntoElement {
    let mut el = select()
        .items(props.items.clone())
        .default_open(true)
        .accessibility_label("Width")
        .margin(px(props.margin))
        .trigger(
            view()
                .test_id("trigger")
                .w(px(props.trigger_width))
                .h(px(30.0))
                .child(text("All")),
        );
    if let Some(value) = props.value.clone() {
        el = el.default_value(SharedString::from(value));
    }
    if let Some(cover) = props.cover {
        el = el.cover(cover);
    }
    if let Some(placement) = props.placement {
        el = el.placement(placement);
    }
    if let Some(class) = props.popup_class.clone() {
        el = el.popup_class(SharedString::from(class));
    }
    if props.popup_w.is_some() || props.popup_max_w.is_some() {
        let popup_w = props.popup_w;
        let popup_max_w = props.popup_max_w;
        el = el.popup_style(move |mut s| {
            if let Some(w) = popup_w {
                s = s.w(px(w));
            }
            if let Some(m) = popup_max_w {
                s = s.max_w(px(m));
            }
            s
        });
    }
    if props.custom_render {
        let renders = props.renders;
        el = el
            .item_class("px-2 py-1")
            .render_item(move |e: &SelectEntry| {
                if let Some(run) = renders {
                    RENDERS.lock().unwrap()[run as usize] += 1;
                }
                view()
                    .test_id(&format!("row-{}", e.value))
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(view().size(px(16.0)))
                    .child(
                        text(e.title.clone())
                            .test_id(&format!("label-{}", e.value))
                            .flex_1()
                            .min_w(px(0.0))
                            .number_of_lines(1),
                    )
                    .child(view().size(px(16.0)))
            })
            .render_group(|g: &SelectGroup| {
                view()
                    .px(px(8.0))
                    .py(px(4.0))
                    .child(text(g.title.clone()).test_id("group-heading"))
            });
    } else if let Some(run) = props.renders {
        el = el.render_item(move |e: &SelectEntry| {
            RENDERS.lock().unwrap()[run as usize] += 1;
            text(e.title.clone())
        });
    }
    view().pt(px(100.0)).pl(px(40.0)).child(el)
}

/// Starts `PopupWidthSelect` on `os` (desktop) in `viewport`, waits for
/// `wait_for`, and returns `(app, popup_frame, trigger_frame)`.
fn start_popup_width(
    props: PopupWidthProps,
    os: Os,
    viewport: Size<Points>,
    wait_for: &str,
) -> (Headless, Bounds<Points>, Bounds<Points>) {
    let frames = Arc::new(Mutex::new(HashMap::<NodeId, Bounds<Points>>::new()));
    let parents = Arc::new(Mutex::new(HashMap::<NodeId, NodeId>::new()));
    let mut config = EngineConfig {
        viewport,
        ..EngineConfig::new(nsh_testing::windowed_root_with::<PopupWidthSelect>(
            move || props.clone(),
        ))
    };
    config.environment.os = os;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    let (into_frames, into_parents) = (frames.clone(), parents.clone());
    app.observe(move |_, batch| {
        let mut f = into_frames.lock().unwrap();
        let mut p = into_parents.lock().unwrap();
        for item in &batch.items {
            match *item {
                MountItem::Frame { id, frame } => {
                    f.insert(id, frame);
                }
                MountItem::Insert { parent, child, .. } => {
                    p.insert(child, parent);
                }
                _ => {}
            }
        }
    });
    app.first_render().unwrap();
    app.wait_for(wait_for).unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    let list = app.screen().id("role:listbox").unwrap();
    let trigger = app.screen().layout("id:trigger").unwrap().unwrap().bounds;
    let popup = {
        let popup_id = parents.lock().unwrap()[&list];
        frames.lock().unwrap()[&popup_id]
    };
    (app, popup, trigger)
}

fn popup_width_props(items: Vec<SelectItem>, trigger_width: f32) -> PopupWidthProps {
    PopupWidthProps {
        items,
        trigger_width,
        value: None,
        cover: None,
        popup_class: None,
        popup_max_w: None,
        popup_w: None,
        margin: 0.0,
        custom_render: false,
        renders: None,
        placement: None,
    }
}

#[test]
fn desktop_popup_is_at_least_trigger_width_and_expands_for_wider_items() {
    let viewport = Size::new(px(800.0), px(600.0));
    let short_items = vec![
        SelectItem::new("all", "All"),
        SelectItem::new("open", "Open"),
    ];
    let (_, popup, trigger) = start_popup_width(
        popup_width_props(short_items, 180.0),
        Os::Windows,
        viewport,
        "role:option[Open]",
    );
    assert_eq!(trigger.size.width, px(180.0));
    assert_eq!(
        popup.size.width,
        px(180.0),
        "short items keep the trigger's width: {popup:?}"
    );

    let wide_title = "In Progress — Waiting for Final Review";
    let wide_items = vec![
        SelectItem::new("all", "All"),
        SelectItem::new("review", wide_title),
    ];
    for (os, value, cover) in [
        (Os::Windows, None, Some(false)),
        (Os::MacOs, Some("all".to_owned()), Some(true)),
    ] {
        let (app, popup, trigger) = start_popup_width(
            PopupWidthProps {
                value,
                cover,
                ..popup_width_props(wide_items.clone(), 60.0)
            },
            os,
            viewport,
            &format!("role:option[{wide_title}]"),
        );
        assert_eq!(trigger.size.width, px(60.0));
        assert!(
            popup.size.width > px(150.0),
            "{os:?}: popup expands beyond a narrow trigger to fit longer items: {popup:?}"
        );
        assert!(
            popup.size.width <= viewport.width,
            "{os:?}: popup stays within viewport: {popup:?}"
        );
        let short_row = app
            .screen()
            .layout("role:option[All]")
            .unwrap()
            .unwrap()
            .bounds;
        let long_row = app
            .screen()
            .layout(&format!("role:option[{wide_title}]"))
            .unwrap()
            .unwrap()
            .bounds;
        assert!(
            (long_row.size.height.0 - short_row.size.height.0).abs() <= 1.0,
            "{os:?}: wide item stays on a single line without wrapping: short={short_row:?} long={long_row:?}"
        );
        if cover == Some(true) {
            let trigger_mid = trigger.origin.y.0 + trigger.size.height.0 / 2.0;
            let row_mid = short_row.origin.y.0 + short_row.size.height.0 / 2.0;
            assert!(
                (trigger_mid - row_mid).abs() <= 1.0,
                "cover aligns the selected row over the trigger while widened: trigger={trigger:?} row={short_row:?}"
            );
        }
    }
}

#[test]
fn desktop_popup_expands_for_render_item_and_group_headers() {
    let viewport = Size::new(px(800.0), px(600.0));
    let wide_title = "Anthropic Claude Sonnet 4.5 (20250929)";
    let items = vec![
        SelectItem::new("a", "All").group("Models"),
        SelectItem::new("b", wide_title).group("Models"),
    ];
    let (_, plain_popup, _) = start_popup_width(
        popup_width_props(items.clone(), 60.0),
        Os::Windows,
        viewport,
        &format!("role:option[{wide_title}]"),
    );
    let (app, custom_popup, _) = start_popup_width(
        PopupWidthProps {
            popup_class: Some("p-1".into()),
            custom_render: true,
            ..popup_width_props(items, 60.0)
        },
        Os::Windows,
        viewport,
        &format!("role:option[{wide_title}]"),
    );
    // Custom renderItem adds 16px leading box + 8px gap + 8px gap + 16px
    // trailing box + 16px item px-2 + 8px popup p-1 = 72px over plain text.
    assert!(
        custom_popup.size.width >= plain_popup.size.width + px(60.0),
        "custom renderItem icons, gaps and padding widen the popup: plain={plain_popup:?} custom={custom_popup:?}"
    );
    let label = app.screen().layout("id:label-b").unwrap().unwrap().bounds;
    assert!(
        label.size.width >= plain_popup.size.width - px(2.0),
        "flex-1 label inside renderItem is not truncated: label={label:?} plain={plain_popup:?}"
    );

    // A group header wider than every item also widens the popup.
    let header_items = vec![
        SelectItem::new("a", "A").group("A Very Descriptive Section Heading Label"),
        SelectItem::new("b", "B").group("A Very Descriptive Section Heading Label"),
    ];
    let (_, header_popup, _) = start_popup_width(
        PopupWidthProps {
            custom_render: true,
            ..popup_width_props(header_items, 60.0)
        },
        Os::Windows,
        viewport,
        "id:group-heading",
    );
    assert!(
        header_popup.size.width > px(160.0),
        "wide group header expands the popup beyond a narrow trigger: {header_popup:?}"
    );
}

#[test]
fn desktop_popup_respects_explicit_width_constraints_and_viewport_room() {
    let viewport = Size::new(px(390.0), px(600.0));
    let items = vec![
        SelectItem::new("short", "Short"),
        SelectItem::new("long", LONG),
    ];

    // Bounded by available viewport room (minus margins on both sides).
    let (_, room_popup, _) = start_popup_width(
        PopupWidthProps {
            margin: 8.0,
            ..popup_width_props(items.clone(), 60.0)
        },
        Os::Windows,
        viewport,
        "role:option[Short]",
    );
    assert!(
        room_popup.size.width > px(60.0) && room_popup.size.width <= px(374.0),
        "popup expands up to viewport room minus margins: {room_popup:?}"
    );
    assert!(
        room_popup.origin.x >= px(8.0) && room_popup.origin.x + room_popup.size.width <= px(382.0),
        "popup stays inside the margin area: {room_popup:?}"
    );

    // Explicit `popupStyle` `maxWidth` caps expansion.
    let (_, capped_style, _) = start_popup_width(
        PopupWidthProps {
            popup_max_w: Some(180.0),
            ..popup_width_props(items.clone(), 60.0)
        },
        Os::Windows,
        viewport,
        "role:option[Short]",
    );
    assert_eq!(
        capped_style.size.width,
        px(180.0),
        "explicit popupStyle maxWidth caps popup width: {capped_style:?}"
    );

    // Explicit `popupClass` `max-w-*` caps expansion.
    let (_, capped_class, _) = start_popup_width(
        PopupWidthProps {
            popup_class: Some("max-w-[200px]".into()),
            ..popup_width_props(items.clone(), 60.0)
        },
        Os::Windows,
        viewport,
        "role:option[Short]",
    );
    assert_eq!(
        capped_class.size.width,
        px(200.0),
        "explicit popupClass max-w-* caps popup width: {capped_class:?}"
    );

    // Explicit `popupStyle` `width` fixes popup width.
    let (_, fixed_style, _) = start_popup_width(
        PopupWidthProps {
            popup_w: Some(150.0),
            ..popup_width_props(items.clone(), 60.0)
        },
        Os::Windows,
        viewport,
        "role:option[Short]",
    );
    assert_eq!(
        fixed_style.size.width,
        px(150.0),
        "explicit popupStyle width fixes popup width: {fixed_style:?}"
    );

    // No width of its own: the trigger's, whatever the items.
    let (_, as_trigger, _) = start_popup_width(
        PopupWidthProps {
            popup_class: Some("w-0".into()),
            ..popup_width_props(items, 60.0)
        },
        Os::Windows,
        viewport,
        "role:option[Short]",
    );
    assert_eq!(as_trigger.size.width, px(60.0), "`w-0`: {as_trigger:?}");
}

#[test]
fn desktop_popup_keeps_the_triggers_width_as_a_floor() {
    let viewport = Size::new(px(390.0), px(600.0));
    let items = vec![SelectItem::new("short", "Short")];
    // An app's own floor (shadcn/ui's `min-w-32`) under the trigger's.
    let (_, popup, _) = start_popup_width(
        PopupWidthProps {
            popup_class: Some("min-w-[80px] p-1 border".into()),
            ..popup_width_props(items.clone(), 240.0)
        },
        Os::Windows,
        viewport,
        "role:option[Short]",
    );
    assert_eq!(popup.size.width, px(240.0), "a lower `min-w`: {popup:?}");
    // Narrower where the app says so.
    let (_, popup, _) = start_popup_width(
        PopupWidthProps {
            popup_class: Some("min-w-0 w-[120px]".into()),
            ..popup_width_props(items.clone(), 240.0)
        },
        Os::Windows,
        viewport,
        "role:option[Short]",
    );
    assert_eq!(popup.size.width, px(120.0), "`min-w-0`: {popup:?}");
    // Beside a trigger that leaves no room there it goes over the trigger.
    let (_, popup, _) = start_popup_width(
        PopupWidthProps {
            placement: Some(Placement::Right),
            ..popup_width_props(items, 340.0)
        },
        Os::Windows,
        viewport,
        "role:option[Short]",
    );
    assert_eq!(popup.size.width, px(340.0), "no room beside it: {popup:?}");
}

#[test]
fn large_select_with_wide_items_stays_virtualized_while_expanding() {
    let run = new_run();
    let items: Vec<SelectItem> = (0..5000)
        .map(|i| {
            SelectItem::new(
                format!("item-{i}"),
                format!("Option {i} — Extended description label"),
            )
        })
        .collect();
    let (_, popup, _) = start_popup_width(
        PopupWidthProps {
            renders: Some(run),
            ..popup_width_props(items, 60.0)
        },
        Os::Windows,
        Size::new(px(800.0), px(400.0)),
        "role:option[Option 0 — Extended description label]",
    );
    let rendered = renders_of(run);
    assert!(
        popup.size.width > px(160.0),
        "large select expands to fit visible wide items: {popup:?}"
    );
    assert!(
        rendered < 100,
        "large select stays virtualized (only {rendered} rows rendered out of 5000)"
    );
}

#[test]
fn scrolling_a_long_list_to_a_wider_row_keeps_popup_width_stable() {
    let wide_title = "Item 150 — Extremely Long Option Title Only Visible After Scrolling";
    let items: Vec<SelectItem> = (0..200)
        .map(|i| {
            let title = if i == 150 {
                wide_title.to_owned()
            } else {
                format!("Item {i}")
            };
            SelectItem::new(format!("item-{i}"), title)
        })
        .collect();
    let frames = Arc::new(Mutex::new(HashMap::<NodeId, Bounds<Points>>::new()));
    let parents = Arc::new(Mutex::new(HashMap::<NodeId, NodeId>::new()));
    let props = popup_width_props(items, 60.0);
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(300.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<PopupWidthSelect>(
            move || props.clone(),
        ))
    };
    config.environment.os = Os::Windows;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    let (into_frames, into_parents) = (frames.clone(), parents.clone());
    app.observe(move |_, batch| {
        let mut f = into_frames.lock().unwrap();
        let mut p = into_parents.lock().unwrap();
        for item in &batch.items {
            match *item {
                MountItem::Frame { id, frame } => {
                    f.insert(id, frame);
                }
                MountItem::Insert { parent, child, .. } => {
                    p.insert(child, parent);
                }
                _ => {}
            }
        }
    });
    app.first_render().unwrap();
    app.wait_for("role:option[Item 0]").unwrap();
    app.idle(Duration::from_millis(100)).unwrap();

    let list = app.screen().id("role:listbox").unwrap();
    let popup_id = parents.lock().unwrap()[&list];
    let initial_width = frames.lock().unwrap()[&popup_id].size.width;
    let wide_selector = format!("role:option[{wide_title}]");
    assert!(
        app.screen().id(&wide_selector).is_err(),
        "item 150 is not mounted before scrolling"
    );

    // Scroll down until item 150 mounts into view.
    let mut mounted_wide = false;
    for _ in 0..30 {
        app.scroll("role:listbox", px(200.0)).unwrap();
        app.idle(Duration::from_millis(50)).unwrap();
        if app.screen().id(&wide_selector).is_ok() {
            mounted_wide = true;
            break;
        }
    }
    assert!(mounted_wide, "scrolling reached and mounted item 150");
    let after_scroll_width = frames.lock().unwrap()[&popup_id].size.width;
    assert_eq!(
        after_scroll_width, initial_width,
        "popup width must stay stable while scrolling to a wider row: before={initial_width:?} after={after_scroll_width:?}"
    );
}

#[derive(Clone, PartialEq, Props)]
struct PositionProps {
    top: f32,
    items: usize,
    cover: Option<bool>,
    default_value: Option<String>,
    presentation: nsh_base::MenuPresentation,
}

#[component]
fn PositionedSelect(props: PositionProps) -> impl IntoElement {
    let pos = signal(None::<(Placement, Bounds<Points>, Size<Points>)>);
    let mut el = select()
        .items(many(props.items))
        .presentation(props.presentation)
        .accessibility_label("Food")
        .render_item(|e: &SelectEntry| view().h(px(30.0)).child(text(e.title.clone())))
        .trigger(
            view()
                .test_id("trigger")
                .w(px(160.0))
                .h(px(30.0))
                .child(text("Pick")),
        )
        .on_position(move |e: &SelectEvent| {
            if let SelectEvent::Position(placement, bounds, available) = e {
                pos.set(Some((*placement, *bounds, *available)));
            }
        })
        .w(px(160.0));
    if let Some(cover) = props.cover {
        el = el.cover(cover);
    }
    if let Some(value) = props.default_value {
        el = el.default_value(SharedString::from(value));
    }
    view().pt(px(props.top)).pl(px(20.0)).child(el).child(
        view()
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .child(text(move || match pos.get() {
                None => "Pos: none".to_owned(),
                Some((placement, bounds, available)) => format!(
                    "Pos: {:?} {},{} {}x{} avail={}x{} held={}",
                    placement,
                    bounds.origin.x.0.round() as i32,
                    bounds.origin.y.0.round() as i32,
                    bounds.size.width.0.round() as i32,
                    bounds.size.height.0.round() as i32,
                    available.width.0.round() as i32,
                    available.height.0.round() as i32,
                    bounds.size.height <= available.height + px(0.5),
                ),
            })),
    )
}

fn start_positioned_select(props: PositionProps, height: f32, os: Os, idiom: Idiom) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(height)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<PositionedSelect>(
            move || props.clone(),
        ))
    };
    config.environment.os = os;
    config.environment.idiom = idiom;
    let mut app = Headless::start(config).expect("the engine starts");
    app.first_render().unwrap();
    app.wait_for("text:Pick").unwrap();
    app
}

#[test]
fn on_position_reports_placement_bounds_and_available_room() {
    // Opens below the trigger (20, 40, 160 × 30) in a 390 × 300 window:
    // 20 rows (600 pt) are clamped to the 230 pt room below, verifying both
    // internal `room` max-height and the forwarded `SelectEvent::Position`.
    let mut app = start_positioned_select(
        PositionProps {
            top: 40.0,
            items: 20,
            cover: None,
            default_value: None,
            presentation: nsh_base::MenuPresentation::Auto,
        },
        300.0,
        Os::Windows,
        Idiom::Desktop,
    );
    assert!(app.shows("Pos: none"));
    app.press("role:combobox").unwrap();
    app.wait_for("text:Pos: Bottom 20,70 160x230 avail=390x230 held=true")
        .unwrap();

    // Near the bottom of a 390 × 400 window (trigger at y = 330..360):
    // 6 rows (180 pt) fit only above, so it flips to Top.
    let mut app = start_positioned_select(
        PositionProps {
            top: 330.0,
            items: 6,
            cover: None,
            default_value: None,
            presentation: nsh_base::MenuPresentation::Auto,
        },
        400.0,
        Os::Windows,
        Idiom::Desktop,
    );
    app.press("role:combobox").unwrap();
    app.wait_for("text:Pos: Top 20,150 160x180 avail=390x330 held=true")
        .unwrap();
}

#[test]
fn on_position_fires_with_cover_and_preserves_item_alignment() {
    let mut app = start_positioned_select(
        PositionProps {
            top: 200.0,
            items: 6,
            cover: Some(true),
            default_value: Some("item3".into()),
            presentation: nsh_base::MenuPresentation::Auto,
        },
        844.0,
        Os::Windows,
        Idiom::Desktop,
    );
    app.press("role:combobox").unwrap();
    app.wait_for("role:listbox").unwrap();
    // Item 3 sits 90 pt below the popup's top, so covering the trigger at
    // y = 200 puts the popup's origin at y = 110 (< 200).
    app.wait_until("covered position reported", Duration::from_secs(5), |s| {
        s.texts().iter().any(|t| {
            let Some(rest) = t.strip_prefix("Pos: ") else {
                return false;
            };
            let mut parts = rest.split_whitespace();
            let _placement = parts.next();
            let Some(origin) = parts.next() else {
                return false;
            };
            let Some((x, y)) = origin.split_once(',') else {
                return false;
            };
            x == "20" && y.parse::<i32>().is_ok_and(|y| y < 200)
        })
    })
    .unwrap();
}

#[test]
fn on_position_does_not_fire_in_sheet_presentation() {
    let mut app = start_positioned_select(
        PositionProps {
            top: 40.0,
            items: 3,
            cover: None,
            default_value: None,
            presentation: nsh_base::MenuPresentation::Sheet,
        },
        844.0,
        Os::Ios,
        Idiom::Phone,
    );
    app.press("role:combobox").unwrap();
    app.wait_for("role:listbox").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    assert!(app.shows("Pos: none"));

    // Popover presentation on a phone reports its anchored popup position.
    let mut app = start_positioned_select(
        PositionProps {
            top: 40.0,
            items: 3,
            cover: None,
            default_value: None,
            presentation: nsh_base::MenuPresentation::Popover,
        },
        844.0,
        Os::Ios,
        Idiom::Phone,
    );
    app.press("role:combobox").unwrap();
    app.wait_for("text:Pos: Bottom 20,70 160x90 avail=390x774 held=true")
        .unwrap();
}

const WIDE: &str = "A much longer title than the trigger";

/// #7287: a select whose popup is `w(auto())` on a 60 pt trigger.
#[component]
fn AutoWidthSelect() -> impl IntoElement {
    view().flex_row().p_4().child(
        select()
            .items(|| vec![SelectItem::new("s", "S"), SelectItem::new("long", WIDE)])
            .value(|| Some(SharedString::from("s")))
            .default_open(true)
            .accessibility_label("Size")
            .popup_style(|s| s.w(auto()))
            .trigger(view().w(px(60.0)).h(px(30.0)).child(text("S"))),
    )
}

#[test]
fn an_auto_width_list_is_as_wide_as_its_widest_option() {
    for os in [Os::Windows, Os::MacOs, Os::Linux] {
        let mut config = EngineConfig {
            viewport: Size::new(px(1000.0), px(700.0)),
            ..EngineConfig::new(nsh_testing::windowed_root::<AutoWidthSelect>())
        };
        config.environment.os = os;
        let mut app = Headless::start(config).expect("the engine starts");
        app.first_render().unwrap();
        app.wait_for(&format!("role:option[{WIDE}]")).unwrap();
        app.idle(Duration::from_millis(400)).unwrap();
        let screen = app.screen();
        let list = screen.layout("role:listbox").unwrap().unwrap().bounds;
        let row = screen
            .layout(&format!("role:option[{WIDE}]"))
            .unwrap()
            .unwrap()
            .bounds;
        // The title alone is about 278 pt wide (the issue's measure).
        assert!(
            list.size.width.0 > 250.0,
            "{os:?}: the list fits the title: {list:?}"
        );
        assert!(
            row.size.height.0 < 40.0,
            "{os:?}: the long option stays on one line: {row:?}"
        );
        assert!(
            row.origin.x.0 + row.size.width.0 <= list.origin.x.0 + list.size.width.0 + 0.5,
            "{os:?}: the row is in the list: {row:?} {list:?}"
        );
    }
}
