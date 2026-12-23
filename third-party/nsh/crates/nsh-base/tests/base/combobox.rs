//! `Combobox`: what differs from `Select`, whose list it shares (its keys,
//! search, sections, presentation and accessibility are `select.rs`'s
//! tests). With `multiple` a choice toggles the item and the list stays
//! open; without, it replaces the value and closes; every close confirms
//! the value once; Mod+Return confirms and closes; the query is the app's
//! when it sets one; the footer shows below the rows; the clear button
//! empties the value; screen readers hear the selected titles; a toggle
//! draws no row again; and the ref's `focus()` focuses the input.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use nsh_base::{ComboboxEvent, OpenChangeReason, SelectEntry, SelectItem, combobox};
use nsh_core::{
    AccessibilityRole, Command, MountItem, NodeId, Size, ViewProps,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

use super::select::{Options, see_row};

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    /// The value at first (`defaultValue` unless `controlled`).
    value: Vec<String>,
    /// The app sets `value`, following `onChange`.
    controlled: bool,
    multiple: bool,
    /// The app sets `query`, following `onQueryChange`.
    controlled_query: bool,
    /// What each opening's query starts with.
    default_query: Option<String>,
    /// A clear button `Clear` while an item is selected.
    cleanable: bool,
    /// The app sets `open`, following `onOpenChange` except when a press
    /// outside asks to close the list, which it keeps open; `onClose` is
    /// logged as `close`.
    refuse_press_outside: bool,
    /// With `controlled`, the app hears `onChange` and keeps its value.
    keep_value: bool,
    /// Controlled `open`, set to `true` by F12 and `false` by F9.
    controlled_open: bool,
    /// Initial `disabled`, toggled by F10.
    disabled: bool,
    /// Initial `defaultOpen`.
    default_open: bool,
    /// Log `onOpen` / `onClose` lifecycle events.
    log_lifecycle: bool,
    /// Give the desktop popup an exit transition so tests can exercise the
    /// closing window.
    exit_transition: bool,
    /// Built-in title filtering (`filterable`, default `true`).
    filterable: bool,
    /// Initial `loading` state, toggled by F8.
    loading: bool,
    /// Start with no items (`f7` loads a remote result `Zig`).
    empty_items: bool,
    /// Custom items; defaults to [`tags`].
    items: Option<Vec<SelectItem>>,
}

fn props() -> HarnessProps {
    HarnessProps {
        value: Vec::new(),
        controlled: false,
        multiple: false,
        controlled_query: false,
        default_query: None,
        cleanable: false,
        refuse_press_outside: false,
        keep_value: false,
        controlled_open: false,
        disabled: false,
        default_open: false,
        log_lifecycle: false,
        exit_transition: false,
        filterable: true,
        loading: false,
        empty_items: false,
        items: None,
    }
}

fn multiple() -> HarnessProps {
    HarnessProps {
        multiple: true,
        ..props()
    }
}

fn tags() -> Vec<SelectItem> {
    vec![
        SelectItem::new("rust", "Rust"),
        SelectItem::new("go", "Go").disabled(true),
        SelectItem::new("ruby", "Ruby"),
        SelectItem::new("swift", "Swift"),
    ]
}

/// A combobox of tags under a 160 × 30 trigger `Pick`, rows drawn as their
/// titles (`renderItem`) and at half opacity while highlighted (`focus:`),
/// a footer `Done`; the app's value as `Value: …`, its query as `Query: …`,
/// what it heard as `Log: …`; F9 closes the list as the app (its `open`,
/// when it sets one).
#[component]
fn Harness(props: HarnessProps) -> impl IntoElement {
    let value = signal(
        props
            .value
            .iter()
            .map(|v| SharedString::from(v.clone()))
            .collect::<Vec<_>>(),
    );
    let query = signal(SharedString::default());
    let log = signal(Vec::<String>::new());
    let push = move |s: String| log.update(|l| l.push(s));
    let join = |v: &[SharedString]| {
        if v.is_empty() {
            "none".to_owned()
        } else {
            v.join(",")
        }
    };
    let controlled = props.controlled && !props.keep_value;
    let open = signal(false);
    let disabled = signal(props.disabled);
    let loading = signal(props.loading);
    let items = signal(if props.empty_items {
        Vec::new()
    } else {
        props.items.clone().unwrap_or_else(tags)
    });
    on_key("f7", move |_| {
        items.set(vec![SelectItem::new("zig", "Zig")]);
    });
    on_key("f8", move |_| loading.update(|l| *l = !*l));
    on_key("f9", move |_| open.set(false));
    on_key("f10", move |_| disabled.update(|d| *d = !*d));
    on_key("f12", move |_| open.set(true));
    let refuse_press_outside = props.refuse_press_outside;
    let controlled_open = props.controlled_open || refuse_press_outside;
    let log_lifecycle = props.log_lifecycle;
    let mut el = combobox()
        .items(items)
        .multiple(props.multiple)
        .filterable(props.filterable)
        .loading(loading)
        .disabled(disabled)
        .default_open(props.default_open)
        .placeholder("Search")
        .accessibility_label("Tags")
        .input_test_id("tags-input")
        .cleanable(props.cleanable)
        .clear_button(text("Clear"))
        .clear_button_accessibility_label("Clear tags")
        .empty(text("No results"))
        .footer(text("Done"))
        .trigger_button(text("Pick"))
        .item_class("focus:opacity-50")
        .render_item(|e: &SelectEntry| text(e.title.clone()))
        .on_change(move |v: &Vec<SharedString>| {
            push(format!("change:{}", join(v)));
            if controlled {
                value.set(v.clone());
            }
        })
        .on_confirm(move |v: &Vec<SharedString>| push(format!("confirm:{}", join(v))))
        .on_query_change(move |q: &SharedString| {
            push(format!("query:{q}"));
            query.set(q.clone());
        })
        .on_open_change(move |e: &ComboboxEvent| {
            if let ComboboxEvent::OpenChange(next, reason) = e {
                push(format!("openChange:{next}:{reason:?}"));
                if !(refuse_press_outside && *reason == OpenChangeReason::PressOutside) {
                    open.set(*next);
                }
            }
        })
        .on_open(move || {
            if log_lifecycle {
                push("open".into());
            }
        })
        .on_close(move || {
            if refuse_press_outside || log_lifecycle {
                push("close".into());
            }
        })
        .w(px(200.0));
    if props.controlled {
        el = el.value(move || Some(value.get()));
    } else {
        el = el.default_value(value.get_untracked());
    }
    if props.controlled_query {
        el = el.query(move || Some(query.get()));
    }
    if let Some(q) = props.default_query.clone() {
        el = el.default_query(SharedString::from(q));
    }
    if controlled_open {
        el = el.open(move || Some(open.get()));
    }
    if props.exit_transition {
        el = el
            .popup_class("transition-opacity duration-200")
            .popup_ending_class("opacity-0");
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
        .child(text(move || format!("Value: {}", join(&value.get()))))
        .child(text(move || format!("Query: {}", query.get())))
        .child(text(move || format!("Log: {}", log.get().join(" "))))
}

/// The app, what screen readers last heard as the combobox's value, the
/// rows mounted, and the combobox input's latest props.
struct App(
    Headless,
    Arc<Mutex<Option<String>>>,
    Arc<Mutex<Options>>,
    Arc<Mutex<Option<ViewProps>>>,
);

impl std::ops::Deref for App {
    type Target = Headless;
    fn deref(&self) -> &Headless {
        &self.0
    }
}

impl std::ops::DerefMut for App {
    fn deref_mut(&mut self) -> &mut Headless {
        &mut self.0
    }
}

impl App {
    fn log(&self) -> String {
        self.0
            .screen()
            .texts()
            .into_iter()
            .find_map(|t| t.strip_prefix("Log: ").map(str::to_owned))
            .unwrap_or_default()
    }

    fn see(&mut self, text: &str) {
        self.0.wait_for(&format!("text:{text}")).unwrap();
    }

    /// Waits until the rows show `row` ([`see_row`]): `>` before a
    /// highlighted title, ` ✓` after a selected one.
    fn see_row(&mut self, row: &str) {
        let options = self.2.clone();
        see_row(&mut self.0, row, move |s| options.lock().unwrap().rows(s));
    }

    /// Whether the row of `title` shows selected.
    fn selected(&self, title: &str) -> bool {
        let rows = self.2.lock().unwrap().rows(self.0.screen());
        rows.iter().any(|r| r.title == title && r.chosen)
    }

    fn gone(&mut self, selector: &str) {
        self.0
            .wait_for_gone(selector, Duration::from_secs(5))
            .unwrap();
    }

    fn key(&mut self, keys: &str) {
        self.0.press_key(keys).unwrap();
    }

    fn open_list(&mut self) {
        self.0.press("text:Pick").unwrap();
        self.0.wait_for("role:listbox").unwrap();
    }

    fn input_props(&self) -> ViewProps {
        self.3
            .lock()
            .unwrap()
            .clone()
            .expect("the combobox input props")
    }

    fn sent(&self, to: NodeId, command: &Command) -> bool {
        self.0
            .screen()
            .commands()
            .iter()
            .any(|(id, c)| *id == to && c == command)
    }

    /// Waits until the log ends with `end`.
    fn log_ends(&mut self, end: &str) {
        let end = end.to_owned();
        let found = self.0.wait_until(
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
}

/// On a Mac (a pointer, Tab stops at pressables).
fn start(props: HarnessProps) -> App {
    start_on(Os::MacOs, Idiom::Desktop, props)
}

/// [`start`] on `os` and `idiom`.
fn start_on(os: Os, idiom: Idiom, props: HarnessProps) -> App {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            props.clone()
        }))
    };
    config.environment.os = os;
    config.environment.idiom = idiom;
    let mut app = Headless::start(config).expect("the engine starts");
    let heard = Arc::new(Mutex::new(None));
    let into = heard.clone();
    let options = Arc::new(Mutex::new(Options::default()));
    let rows = options.clone();
    let input_props = Arc::new(Mutex::new(None));
    let into_props = input_props.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            rows.lock().unwrap().apply(item);
            if let MountItem::ViewProps { props, .. } = item
                && props.accessibility.role == AccessibilityRole::Combobox
            {
                *into.lock().unwrap() = props
                    .accessibility
                    .value
                    .as_ref()
                    .and_then(|v| v.text.as_deref().map(str::to_owned));
                *into_props.lock().unwrap() = Some((**props).clone());
            }
        }
    });
    app.first_render().unwrap();
    app.wait_for("text:Pick").unwrap();
    App(app, heard, options, input_props)
}

#[test]
fn with_multiple_a_choice_toggles_the_item_and_the_list_stays_open() {
    for controlled in [false, true] {
        let mut app = start(HarnessProps {
            controlled,
            ..multiple()
        });
        app.open_list();
        app.press("role:option[Rust]").unwrap();
        app.see_row("Rust ✓");
        app.press("role:option[Swift]").unwrap();
        app.see_row("Swift ✓");
        assert_eq!(app.screen().count("role:listbox").unwrap(), 1, "still open");
        app.log_ends("change:rust change:rust,swift");
        // Again: out of the value.
        app.press("role:option[Rust]").unwrap();
        app.log_ends("change:swift");
        assert!(!app.selected("Rust"));
        if controlled {
            app.see("Value: swift");
        }
        // Return toggles the highlighted item, and the list stays open
        // (Home and End are the input's: Down goes around to it).
        for _ in 0..4 {
            let rows = app.2.lock().unwrap().rows(app.0.screen());
            if rows.iter().any(|r| r.title == "Rust" && r.highlighted) {
                break;
            }
            app.key("down");
        }
        app.see_row(">Rust");
        app.key("enter");
        app.see_row(">Rust ✓");
        app.log_ends("change:swift,rust");
        assert_eq!(app.screen().count("role:listbox").unwrap(), 1);
    }
}

#[test]
fn with_multiple_a_value_the_app_keeps_is_what_a_choice_toggles_from() {
    let mut app = start(HarnessProps {
        controlled: true,
        keep_value: true,
        ..multiple()
    });
    app.open_list();
    app.press("role:option[Rust]").unwrap();
    app.log_ends("change:rust");
    // The app kept its value: Rust is not selected, so choosing it asks
    // for it again instead of for taking it out of a value nobody holds.
    app.press("role:option[Rust]").unwrap();
    app.log_ends("change:rust change:rust");
    assert!(!app.selected("Rust"));
    // Closing confirms the value the app holds.
    app.key("escape");
    app.gone("role:listbox");
    app.log_ends("confirm:none");
}

#[test]
fn without_multiple_a_choice_replaces_the_value_and_closes() {
    let mut app = start(HarnessProps {
        value: vec!["rust".into()],
        controlled: true,
        ..props()
    });
    app.open_list();
    app.see_row(">Rust ✓");
    app.press("role:option[Ruby]").unwrap();
    app.gone("role:listbox");
    app.see("Value: ruby");
    app.log_ends("change:ruby openChange:false:Select confirm:ruby");
    // The selected item again: no change, the list closes.
    app.open_list();
    app.press("role:option[Ruby]").unwrap();
    app.gone("role:listbox");
    assert_eq!(app.log().matches("change:ruby").count(), 1);
}

#[test]
fn every_close_confirms_the_value_once() {
    let mut app = start(multiple());
    // Escape, with a change.
    app.open_list();
    app.press("role:option[Swift]").unwrap();
    app.key("escape");
    app.gone("role:listbox");
    app.log_ends("change:swift openChange:false:Cancel confirm:swift");
    // A press outside, with none.
    app.open_list();
    app.press("id:elsewhere").unwrap();
    app.gone("role:listbox");
    app.log_ends("openChange:false:PressOutside confirm:swift");
    // The trigger button.
    app.open_list();
    app.press("text:Pick").unwrap();
    app.gone("role:listbox");
    app.log_ends("openChange:false:TriggerPress confirm:swift");
    assert_eq!(app.log().matches("confirm:").count(), 3);
}

#[test]
fn mod_return_confirms_and_closes() {
    let mut app = start(multiple());
    app.open_list();
    app.press("role:option[Rust]").unwrap();
    app.key("cmd+enter");
    app.gone("role:listbox");
    app.log_ends("change:rust openChange:false:Select confirm:rust");
}

#[test]
fn the_query_is_the_apps_when_it_sets_one() {
    let mut app = start(HarnessProps {
        controlled_query: true,
        ..multiple()
    });
    app.open_list();
    app.type_text("role:combobox", "ru").unwrap();
    app.see("Query: ru");
    app.log_ends("query:r query:ru");
    // The app's query filters the rows.
    app.wait_for("role:option[Ruby]").unwrap();
    assert_eq!(app.screen().count("role:option").unwrap(), 2);
}

#[test]
fn each_opening_starts_from_the_default_query() {
    let mut app = start(HarnessProps {
        default_query: Some("sw".into()),
        ..multiple()
    });
    app.open_list();
    app.see("Swift");
    assert!(!app.shows("Rust"));
    app.type_text("role:combobox", "x").unwrap();
    app.gone("role:option[Swift]");
    app.key("escape");
    app.gone("role:listbox");
    app.open_list();
    app.see("Swift");
    assert!(!app.shows("Rust"));
}

#[test]
fn the_footer_shows_below_the_rows() {
    let mut app = start(multiple());
    assert!(!app.shows("Done"));
    app.open_list();
    app.see("Done");
}

#[test]
fn the_clear_button_empties_the_value() {
    let mut app = start(HarnessProps {
        value: vec!["rust".into(), "swift".into()],
        controlled: true,
        cleanable: true,
        ..multiple()
    });
    let input = app.screen().id("role:combobox").unwrap();
    app.see("Clear");
    app.clear_commands();
    app.press("text:Clear").unwrap();
    app.log_ends("change:none");
    app.see("Value: none");
    app.gone("text:Clear");
    app.settle();
    assert!(focused(&app, input));
    assert_eq!(app.screen().count("role:listbox").unwrap(), 0);
}

#[test]
fn the_clear_button_on_a_phone_leaves_the_list_closed_and_unfocused() {
    let mut app = start_on(
        Os::Ios,
        Idiom::Phone,
        HarnessProps {
            value: vec!["rust".into(), "swift".into()],
            controlled: true,
            cleanable: true,
            ..multiple()
        },
    );
    let input = app.screen().id("role:combobox").unwrap();
    app.see("Clear");
    app.clear_commands();
    app.press("text:Clear").unwrap();
    app.log_ends("change:none");
    app.see("Value: none");
    app.gone("text:Clear");
    app.settle();
    assert!(
        !focused(&app, input),
        "clearing on a touch screen must not focus the input or raise the keyboard"
    );
    assert_eq!(
        app.screen().count("role:listbox").unwrap(),
        0,
        "clearing must leave the list closed"
    );
    assert!(
        !app.log().contains("openChange"),
        "unexpected openChange in log: {}",
        app.log()
    );
    // Tapping the input afterwards still opens the list normally.
    app.press("role:combobox").unwrap();
    app.wait_for("role:listbox").unwrap();
}

#[test]
fn screen_readers_hear_the_selected_titles() {
    let mut app = start(HarnessProps {
        value: vec!["rust".into(), "swift".into()],
        ..multiple()
    });
    assert_eq!(app.1.lock().unwrap().as_deref(), Some("Rust, Swift"));
    app.open_list();
    assert!(app.screen().selected("role:option[Rust]").unwrap());
    assert!(!app.screen().selected("role:option[Ruby]").unwrap());
}

/// The input keeps the keyboard focus while the list is open: it names
/// the highlighted row as its active descendant and the listbox as what it
/// controls, as the highlight moves, and nothing once the list closes.
#[test]
fn the_input_names_the_highlighted_row_as_its_active_descendant() {
    let mut app = start(multiple());
    assert_eq!(app.screen().active_descendant("role:combobox"), Ok(None));
    app.type_text("role:combobox", "r").unwrap();
    app.wait_for("role:listbox").unwrap();
    app.see_row(">Rust");
    let rust = app.screen().id("role:option[Rust]").unwrap();
    let listbox = app.screen().id("role:listbox").unwrap();
    app.wait_until("the input naming Rust", Duration::from_secs(5), |s| {
        s.active_descendant("role:combobox") == Ok(Some(rust))
    })
    .unwrap();
    assert_eq!(
        app.screen().accessibility_controls("role:combobox"),
        Ok(Some(listbox))
    );
    app.key("down");
    app.see_row(">Ruby");
    for key in ["home", "end"] {
        app.key(key);
        app.see_row(">Ruby");
    }
    let ruby = app.screen().id("role:option[Ruby]").unwrap();
    app.wait_until("the input naming Ruby", Duration::from_secs(5), |s| {
        s.active_descendant("role:combobox") == Ok(Some(ruby))
    })
    .unwrap();
    app.key("escape");
    app.gone("role:listbox");
    assert_eq!(app.screen().active_descendant("role:combobox"), Ok(None));
}

#[test]
fn typing_in_the_input_opens_the_list_and_filters_it() {
    let mut app = start(multiple());
    assert_eq!(app.screen().count("role:listbox").unwrap(), 0);
    app.type_text("role:combobox", "sw").unwrap();
    app.wait_for("role:listbox").unwrap();
    app.log_ends("openChange:true:InputChange query:s query:sw");
    app.wait_for("role:option[Swift]").unwrap();
    assert_eq!(app.screen().count("role:option").unwrap(), 1);
    // The first match is highlighted: Return chooses it.
    app.see_row(">Swift");
    app.key("enter");
    app.log_ends("change:swift");
}

#[test]
fn ui_tests_find_the_input_by_its_test_id() {
    let mut app = start(multiple());
    assert_eq!(app.screen().count("id:tags-input"), Ok(1));
    app.type_text("id:tags-input", "sw").unwrap();
    app.wait_for("role:option[Swift]").unwrap();
    assert_eq!(app.screen().count("role:option").unwrap(), 1);
}

#[test]
fn one_value_shows_its_title_in_the_input_until_the_user_types() {
    let mut app = start(props());
    app.type_text("role:combobox", "Rub").unwrap();
    app.wait_for("role:option[Ruby]").unwrap();
    app.press("role:option[Ruby]").unwrap();
    app.gone("role:listbox");
    // Chosen: the input shows its title again.
    app.wait_for("text:Ruby").unwrap();
    app.log_ends("change:ruby openChange:false:Select confirm:ruby");
}

// What a toggle costs.

/// The `renderItem` calls of each app (by its `run`): tests run side by
/// side, each app on an engine thread of its own.
static RENDERS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

#[derive(Clone, PartialEq, Props)]
struct ManyTagsProps {
    items: usize,
    /// Where its `renderItem` calls count ([`RENDERS`]).
    run: u32,
}

/// A combobox of `multiple` values over `items` items (`Item 0`, ...)
/// whose rows a counting `renderItem` draws, the value as `Value: …`.
#[component]
fn ManyTags(props: ManyTagsProps) -> impl IntoElement {
    let run = props.run as usize;
    let value = signal(Vec::<SharedString>::new());
    view()
        .child(
            combobox()
                .items(
                    (0..props.items)
                        .map(|i| SelectItem::new(format!("item{i}"), format!("Item {i}")))
                        .collect::<Vec<_>>(),
                )
                .multiple(true)
                .item_class("focus:opacity-50")
                .value(move || Some(value.get()))
                .on_change(move |v: &Vec<SharedString>| value.set(v.clone()))
                .trigger_button(text("Pick"))
                .render_item(move |e: &SelectEntry| {
                    RENDERS.lock().unwrap()[run] += 1;
                    text(e.title.clone())
                })
                .w(px(200.0)),
        )
        .child(text(move || format!("Value: {}", value.get().join(","))))
}

/// What a press on `Item 2` costs (toggling it into the value, the list
/// staying open), and toggling the item after it with the keys (Down,
/// Return; Home and End are the input's), in a combobox of `items` items:
/// (views made, deleted, `renderItem` calls).
fn cost_of_toggles(items: usize) -> [(usize, usize, usize); 2] {
    let run = {
        let mut renders = RENDERS.lock().unwrap();
        renders.push(0);
        (renders.len() - 1) as u32
    };
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<ManyTags>(move || {
            ManyTagsProps { items, run }
        }))
    };
    config.environment.os = Os::MacOs;
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    app.wait_for("text:Pick").unwrap();
    app.press("text:Pick").unwrap();
    app.wait_for("role:option[Item 2]").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    let counts = Arc::new(Mutex::new((0, 0)));
    let into = counts.clone();
    app.observe(move |_, batch| {
        let mut c = into.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::Create { .. } => c.0 += 1,
                MountItem::Delete { .. } => c.1 += 1,
                _ => {}
            }
        }
    });
    let measure = |app: &mut Headless, step: &dyn Fn(&mut Headless)| {
        *counts.lock().unwrap() = (0, 0);
        let before = RENDERS.lock().unwrap()[run as usize];
        step(app);
        app.idle(Duration::from_millis(50)).unwrap();
        let (made, deleted) = *counts.lock().unwrap();
        (
            made,
            deleted,
            RENDERS.lock().unwrap()[run as usize] - before,
        )
    };
    let press = measure(&mut app, &|app| {
        app.press("role:option[Item 2]").unwrap();
        app.wait_for("text:Value: item2").unwrap();
    });
    // Which item Down lands on after a press is the highlight's business;
    // what is measured is the toggle, so any second value will do.
    let keys = measure(&mut app, &|app| {
        app.press_key("down").unwrap();
        app.press_key("enter").unwrap();
        app.wait_for_gone("text:Value: item2", Duration::from_secs(5))
            .unwrap();
    });
    [press, keys]
}

#[test]
fn a_toggle_restyles_its_row_and_draws_nothing() {
    for items in [20, 5000] {
        let [press, keys] = cost_of_toggles(items);
        assert_eq!(press, (0, 0, 0), "a press toggling an item, of {items}");
        assert_eq!(keys, (0, 0, 0), "keys moving and toggling, of {items}");
    }
}

#[test]
fn tab_closes_the_list_and_the_focus_moves_on() {
    let mut app = start(props());
    app.press("role:combobox").unwrap();
    app.wait_for("role:listbox").unwrap();
    app.key("tab");
    app.gone("role:listbox");
    app.log_ends("openChange:false:Focus confirm:none");
    // It went on: the input's Down opens nothing.
    app.key("down");
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.screen().count("role:listbox").unwrap(), 0);
    // Shift+Tab comes back to the input, and from the open list closes it.
    app.key("shift+tab");
    app.key("down");
    app.wait_for("role:listbox").unwrap();
    app.key("shift+tab");
    app.gone("role:listbox");
    app.log_ends("openChange:false:Focus confirm:none");
}

#[test]
fn closed_by_the_app_after_it_kept_it_open_the_keyboard_goes_back_to_the_input() {
    let mut app = start(HarnessProps {
        refuse_press_outside: true,
        ..props()
    });
    let input = app.screen().id("role:combobox").unwrap();
    // Tab gives the input the keyboard, Down opens the list.
    app.key("tab");
    app.key("down");
    app.wait_for("role:listbox").unwrap();
    app.log_ends("openChange:true:TriggerPress");
    // A press outside asks to close it; the app keeps it open.
    app.press("id:elsewhere").unwrap();
    app.log_ends("openChange:false:PressOutside");
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.screen().count("role:listbox").unwrap(), 1, "kept open");
    // The app closes it itself: the keyboard goes back to the input (a
    // press that focused a button of the popup, as on Windows and Linux,
    // leaves it there), where Down opens it again.
    app.key("f9");
    app.gone("role:listbox");
    app.log_ends("close");
    let focused_input = app
        .screen()
        .commands()
        .iter()
        .any(|(id, c)| *id == input && *c == Command::Focus);
    assert!(focused_input, "the log: {}", app.log());
    app.key("down");
    app.wait_for("role:listbox").unwrap();
}

#[test]
fn a_press_on_an_item_chooses_it_while_the_input_has_the_keyboard() {
    let mut app = start(HarnessProps {
        controlled: true,
        ..props()
    });
    app.press("role:combobox").unwrap();
    app.wait_for("role:listbox").unwrap();
    app.press("role:option[Ruby]").unwrap();
    app.gone("role:listbox");
    app.see("Value: ruby");
    app.log_ends("change:ruby openChange:false:Select confirm:ruby");
}

#[test]
fn a_press_on_the_input_opens_and_closes_the_list_on_a_desktop() {
    let mut app = start(props());
    app.press("role:combobox").unwrap();
    app.wait_for("role:listbox").unwrap();
    app.log_ends("openChange:true:TriggerPress");
    app.press("role:combobox").unwrap();
    app.gone("role:listbox");
    assert!(
        app.log().contains("openChange:false:TriggerPress"),
        "the log: {}",
        app.log()
    );
    // And again: the press toggles, the focus it kept does not matter.
    app.press("role:combobox").unwrap();
    app.wait_for("role:listbox").unwrap();
}

#[test]
fn the_tap_that_focuses_the_input_on_a_phone_opens_the_list_once() {
    let mut app = start_on(Os::Ios, Idiom::Phone, props());
    app.press("role:combobox").unwrap();
    app.wait_for("role:listbox").unwrap();
    app.log_ends("openChange:true:TriggerPress");
    // The focus opened it; the press of the same tap leaves it open (the
    // sheet's backdrop covers the input after that).
    app.wait(Duration::from_millis(300)).unwrap();
    app.wait_for("role:listbox").unwrap();
    assert_eq!(
        app.log().matches("openChange").count(),
        1,
        "the log: {}",
        app.log()
    );
}

/// A combobox the app describes by its help line.
#[component]
fn DescribedTags() -> impl IntoElement {
    let help = element_ref();
    view()
        .child(
            combobox()
                .test_id("tags")
                .items(vec![SelectItem::new("rust", "Rust")])
                .accessibility_label("Tags")
                .accessibility_described_by(help)
                .trigger_button(text("Pick"))
                .w(px(200.0)),
        )
        .child(text("Up to three tags.").element_ref(&help))
}

#[test]
fn its_help_line_is_read_on_the_input() {
    let config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<DescribedTags>())
    };
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    let screen = app.screen();
    assert_eq!(
        screen.accessibility_described_by("role:combobox[Tags]"),
        Ok(Some(screen.id("text:Up to three tags.").unwrap()))
    );
    assert_eq!(
        screen.accessibility_description("role:combobox[Tags]"),
        Ok(Some("Up to three tags.".to_owned()))
    );
    // The input takes the focus: the combobox around it is not described.
    assert_eq!(screen.accessibility_described_by("id:tags"), Ok(None));
}

#[test]
fn a_press_on_the_input_after_typing_keeps_the_list_and_the_query() {
    let mut app = start(props());
    app.type_text("role:combobox", "Ru").unwrap();
    app.wait_for("role:option[Ruby]").unwrap();
    // Placing the caret in the query: the list and the query stay.
    app.press("role:combobox").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    app.wait_for("role:listbox").unwrap();
    app.wait_for("role:option[Ruby]").unwrap();
    assert!(
        !app.log().contains("openChange:false"),
        "the log: {}",
        app.log()
    );
}

#[test]
fn the_pointer_passing_over_the_typed_highlight_leaves_it() {
    let mut app = start(props());
    app.type_text("role:combobox", "Rub").unwrap();
    app.wait_for("role:option[Ruby]").unwrap();
    // Typing highlighted Ruby: the pointer brushing over its row and
    // leaving the rows does not take the highlight with it.
    app.see_row(">Ruby");
    app.hover("role:option[Ruby]").unwrap();
    app.hover("text:Done").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    app.see_row(">Ruby");
    app.key("enter");
    app.log_ends("change:ruby openChange:false:Select confirm:ruby");
}

/// A combobox whose item titles include non-BMP characters (surrogate pairs in
/// UTF-16).
#[component]
fn NonBmpTitles() -> impl IntoElement {
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            combobox()
                .items(vec![
                    SelectItem::new("launch", "🚀 Launch"),
                    SelectItem::new("japan", "🇯🇵 Japan"),
                ])
                .accessibility_label("Targets")
                .trigger_button(text("Pick"))
                .w(px(200.0)),
        )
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
}

#[test]
fn focusing_the_input_selects_the_chosen_title_using_utf16_length() {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<NonBmpTitles>())
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    app.wait_for("text:Pick").unwrap();
    let input = app.screen().id("role:combobox").unwrap();

    // "🚀 Launch": 8 chars / 9 UTF-16 code units.
    // "🇯🇵 Japan": 8 chars / 10 UTF-16 code units (two regional indicators).
    for (title, expected_end) in [("🚀 Launch", 9), ("🇯🇵 Japan", 10)] {
        app.press("text:Pick").unwrap();
        app.wait_for("role:listbox").unwrap();
        app.press(&format!("role:option[{title}]")).unwrap();
        app.wait_for_gone("role:listbox", Duration::from_secs(5))
            .unwrap();
        app.wait_for(&format!("text:{title}")).unwrap();

        // Blur the input, then focus it again so `on_focus` selects the chosen
        // title.
        app.press("id:elsewhere").unwrap();
        app.clear_commands();
        app.press_key("tab").unwrap();
        app.wait_until(
            "the input selecting the chosen title",
            Duration::from_secs(5),
            |s| {
                s.commands()
                    .iter()
                    .any(|(id, c)| *id == input && matches!(c, Command::SetSelection { .. }))
            },
        )
        .unwrap();

        let selections: Vec<_> = app
            .screen()
            .commands()
            .iter()
            .filter_map(|(id, c)| match c {
                Command::SetSelection { start, end } if *id == input => Some((*start, *end)),
                _ => None,
            })
            .collect();
        assert_eq!(
            selections,
            [(0, expected_end)],
            "selection for `{title}`: {:?}",
            app.screen().commands()
        );
    }
}

/// A combobox the app focuses through its ref (a form moving the focus to
/// the field it found invalid), with a `Focus` button to do it; what it
/// heard as `Events: …`.
#[derive(Clone, PartialEq, Props)]
struct RefHarnessProps {
    disabled: bool,
}

#[component]
fn RefHarness(props: RefHarnessProps) -> impl IntoElement {
    let disabled = props.disabled;
    let r = component_ref::<nsh_base::Combobox>();
    let events = signal(Vec::<String>::new());
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            combobox()
                .items(tags())
                .disabled(disabled)
                .accessibility_label("Tags")
                .on_query_change(move |q: &SharedString| {
                    events.update(|e| e.push(format!("query:{q}")))
                })
                .on_open_change(move |e: &ComboboxEvent| {
                    if let ComboboxEvent::OpenChange(open, _) = e {
                        events.update(|l| l.push(format!("open:{open}")));
                    }
                })
                .w(px(200.0))
                .component_ref(&r),
        )
        .child(
            view()
                .size(px(30.0))
                .on_press(move || {
                    if let Some(api) = r.api::<nsh_base::ComboboxApi>() {
                        api.focus();
                    }
                })
                .child(text("Focus")),
        )
        .child(text(move || format!("Events: {}", events.get().join(" "))))
}

fn start_ref(disabled: bool) -> Headless {
    start_ref_on(Os::MacOs, Idiom::Desktop, disabled)
}

/// [`start_ref`] on `os` and `idiom`.
fn start_ref_on(os: Os, idiom: Idiom, disabled: bool) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<RefHarness>(move || {
            RefHarnessProps { disabled }
        }))
    };
    config.environment.os = os;
    config.environment.idiom = idiom;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Events:").unwrap();
    app
}

#[test]
fn focusing_the_ref_focuses_the_input_so_its_keys_reach_it() {
    let mut app = start_ref(false);
    let input = app.screen().id("role:combobox[Tags]").unwrap();
    app.clear_commands();
    app.press("text:Focus").unwrap();
    app.settle();
    assert!(focused(&app, input));
    // The list stays closed: focus alone does not open it.
    assert_eq!(app.screen().count("role:listbox").unwrap(), 0);
    // The keys reach the input: Down opens the list.
    app.press_key("down").unwrap();
    app.wait_for("role:listbox").unwrap();
    app.wait_for("text:Events: open:true").unwrap();
}

#[test]
fn focusing_the_ref_of_a_disabled_combobox_leaves_it_unfocused() {
    let mut app = start_ref(true);
    let input = app.screen().id("role:combobox[Tags]").unwrap();
    app.clear_commands();
    app.press("text:Focus").unwrap();
    app.settle();
    assert!(!focused(&app, input));
    app.press_key("down").unwrap();
    app.settle();
    assert_eq!(app.screen().count("role:listbox").unwrap(), 0);
}

/// Whether the input `input` was sent the focus.
fn focused(app: &Headless, input: NodeId) -> bool {
    app.screen()
        .commands()
        .iter()
        .any(|(id, c)| *id == input && *c == Command::Focus)
}

#[test]
fn focusing_the_ref_on_a_phone_leaves_the_list_closed_and_a_tap_opens_it() {
    let mut app = start_ref_on(Os::Ios, Idiom::Phone, false);
    let input = app.screen().id("role:combobox[Tags]").unwrap();
    app.clear_commands();
    app.press("text:Focus").unwrap();
    app.settle();
    assert!(focused(&app, input));
    // The app's focus is no tap: the list stays closed, nothing reported.
    app.wait(Duration::from_millis(300)).unwrap();
    assert_eq!(app.screen().count("role:listbox").unwrap(), 0);
    assert!(app.shows("Events:"), "{:?}", app.screen().texts());
    // The user's tap on the focused input still opens it.
    app.press("role:combobox[Tags]").unwrap();
    app.wait_for("role:listbox").unwrap();
    app.wait_for("text:Events: open:true").unwrap();
}

#[test]
fn disabling_an_open_combobox_closes_it_blurs_the_input_and_blocks_interaction() {
    for multiple in [false, true] {
        let mut app = start(HarnessProps {
            value: vec!["rust".into()],
            controlled: true,
            multiple,
            cleanable: true,
            log_lifecycle: true,
            ..props()
        });
        let input = app.screen().id("role:combobox").unwrap();
        // Focus the input and open the list.
        app.press("role:combobox").unwrap();
        app.wait_for("role:listbox").unwrap();
        app.log_ends("open");
        assert_eq!(app.input_props().accessibility.state.expanded, Some(true));
        assert!(
            app.screen()
                .accessibility_controls("role:combobox")
                .unwrap()
                .is_some()
        );
        app.key("down");
        app.see_row(">Ruby");
        assert!(
            app.screen()
                .active_descendant("role:combobox")
                .unwrap()
                .is_some()
        );

        // Turning disabled while open closes the list, blurs the input, drops
        // expanded/controls/active_descendant, and does not refocus the input.
        app.clear_commands();
        app.key("f10");
        app.gone("role:listbox");
        app.log_ends("close");
        assert!(app.sent(input, &Command::Blur), "multiple {multiple}");
        assert!(!app.sent(input, &Command::Focus), "multiple {multiple}");
        let state = app.input_props().accessibility.state;
        assert_eq!(state.expanded, Some(false), "multiple {multiple}");
        assert!(state.disabled, "multiple {multiple}");
        assert_eq!(
            app.screen().accessibility_controls("role:combobox"),
            Ok(None),
            "multiple {multiple}"
        );
        assert_eq!(
            app.screen().active_descendant("role:combobox"),
            Ok(None),
            "multiple {multiple}"
        );

        // Keyboard, text input, trigger button and clear button are all blocked.
        let log_after_disable = app.log();
        assert!(app.press("role:combobox").is_err(), "multiple {multiple}");
        assert!(app.press("text:Pick").is_err(), "multiple {multiple}");
        assert!(app.press("text:Clear").is_err(), "multiple {multiple}");
        assert!(
            app.type_text("role:combobox", "sw").is_err(),
            "multiple {multiple}"
        );
        app.key("down");
        app.key("up");
        app.key("enter");
        app.key("cmd+enter");
        app.key("tab");
        app.wait(Duration::from_millis(100)).unwrap();
        assert_eq!(app.log(), log_after_disable, "multiple {multiple}");
        assert_eq!(app.screen().count("role:listbox").unwrap(), 0);
        app.see("Value: rust");

        // Re-enabling must not ghost-reopen an uncontrolled list.
        app.key("f10");
        app.wait(Duration::from_millis(100)).unwrap();
        assert_eq!(
            app.screen().count("role:listbox").unwrap(),
            0,
            "multiple {multiple}: re-enabling does not ghost-reopen"
        );
        assert!(!app.shows("Swift"));

        // Afterwards the combobox opens, chooses and clears normally.
        app.open_list();
        app.see("Swift");
        app.press("role:option[Swift]").unwrap();
        if !multiple {
            app.gone("role:listbox");
            app.see("Value: swift");
        } else {
            app.see("Value: rust,swift");
            app.key("escape");
            app.gone("role:listbox");
        }
        app.press("text:Clear").unwrap();
        app.see("Value: none");
    }

    // Disabling while a desktop exit transition keeps the list mounted still
    // blocks selecting a row or confirming edits during the closing window.
    let mut app = start(HarnessProps {
        controlled: true,
        log_lifecycle: true,
        exit_transition: true,
        ..props()
    });
    app.open_list();
    app.log_ends("open");
    app.key("f10");
    let _ = app.press("role:option[Ruby]");
    app.key("down");
    app.key("enter");
    app.key("cmd+enter");
    app.gone("role:listbox");
    app.log_ends("close");
    assert!(!app.log().contains("change:"), "the log: {}", app.log());
    app.see("Value: none");
}

#[test]
fn a_disabled_combobox_with_default_open_stays_closed_and_blocks_interaction() {
    let mut app = start(HarnessProps {
        value: vec!["rust".into()],
        controlled: true,
        cleanable: true,
        disabled: true,
        default_open: true,
        log_lifecycle: true,
        ..props()
    });
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.screen().count("role:listbox").unwrap(), 0);
    assert!(!app.shows("Swift"));
    let state = app.input_props().accessibility.state;
    assert_eq!(state.expanded, Some(false));
    assert!(state.disabled);
    assert_eq!(app.log(), "");

    assert!(app.press("role:combobox").is_err());
    assert!(app.press("text:Pick").is_err());
    assert!(app.press("text:Clear").is_err());
    assert!(app.type_text("role:combobox", "sw").is_err());
    app.key("down");
    app.key("up");
    app.key("enter");
    app.key("cmd+enter");
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.log(), "");
    app.see("Value: rust");

    // Enabling later must not ghost-open a `defaultOpen` list suppressed while
    // disabled.
    app.key("f10");
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.screen().count("role:listbox").unwrap(), 0);
    assert!(!app.shows("Swift"));

    app.open_list();
    app.see("Ruby");
    app.press("role:option[Ruby]").unwrap();
    app.gone("role:listbox");
    app.see("Value: ruby");
}

#[test]
fn a_controlled_open_combobox_hides_and_blocks_interaction_while_disabled() {
    // Disabling while controlled `open` is true hides the list and blocks
    // interaction; re-enabling while `open` is still true shows it cleanly.
    let mut app = start(HarnessProps {
        controlled: true,
        controlled_open: true,
        log_lifecycle: true,
        ..props()
    });
    let input = app.screen().id("role:combobox").unwrap();
    app.press("role:combobox").unwrap();
    app.wait_for("role:listbox").unwrap();
    app.log_ends("open");

    app.clear_commands();
    app.key("f10");
    app.gone("role:listbox");
    app.log_ends("close");
    assert!(app.sent(input, &Command::Blur));
    assert!(!app.sent(input, &Command::Focus));
    let state = app.input_props().accessibility.state;
    assert_eq!(state.expanded, Some(false));
    assert!(state.disabled);

    let log_after_disable = app.log();
    assert!(app.press("role:combobox").is_err());
    assert!(app.press("text:Pick").is_err());
    assert!(app.type_text("role:combobox", "ru").is_err());
    app.key("down");
    app.key("enter");
    app.key("cmd+enter");
    app.key("tab");
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.log(), log_after_disable);
    assert_eq!(app.screen().count("role:listbox").unwrap(), 0);
    app.see("Value: none");

    // Re-enabling shows the still-open controlled list cleanly.
    app.key("f10");
    app.wait_for("role:listbox").unwrap();
    app.see("Ruby");
    app.log_ends("open");
    app.press("role:option[Ruby]").unwrap();
    app.gone("role:listbox");
    app.see("Value: ruby");
    app.log_ends("change:ruby openChange:false:Select confirm:ruby close");

    // Setting controlled `open = true` while already disabled stays hidden and
    // blocks interaction until re-enabled.
    let mut app = start(HarnessProps {
        controlled: true,
        controlled_open: true,
        disabled: true,
        log_lifecycle: true,
        ..props()
    });
    app.key("f12");
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.screen().count("role:listbox").unwrap(), 0);
    assert!(!app.shows("Ruby"));
    assert_eq!(app.input_props().accessibility.state.expanded, Some(false));

    assert!(app.press("role:combobox").is_err());
    assert!(app.press("text:Pick").is_err());
    assert!(app.type_text("role:combobox", "sw").is_err());
    app.key("down");
    app.key("enter");
    app.key("cmd+enter");
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.log(), "");
    app.see("Value: none");

    app.key("f10");
    app.wait_for("role:listbox").unwrap();
    app.see("Swift");
    app.log_ends("open");
    app.type_text("role:combobox", "sw").unwrap();
    app.see_row(">Swift");
    app.key("enter");
    app.gone("role:listbox");
    app.see("Value: swift");
}

#[derive(Clone, PartialEq, Props)]
struct AffixDisabledProps {
    disabled: bool,
}

#[component]
fn AffixDisabledHarness(props: AffixDisabledProps) -> impl IntoElement {
    let disabled = signal(props.disabled);
    let value = signal(Vec::<SharedString>::new());
    let prefix_presses = signal(0u32);
    let suffix_presses = signal(0u32);
    on_key("f10", move |_| disabled.update(|d| *d = !*d));
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            combobox()
                .test_id("combo")
                .items(tags())
                .disabled(disabled)
                .value(move || Some(value.get()))
                .on_change(move |next: &Vec<SharedString>| value.set(next.clone()))
                .app_class("disabled:opacity-50")
                .prefix(
                    view()
                        .test_id("prefix-btn")
                        .size(px(20.0))
                        .app_class("disabled:opacity-50")
                        .on_press(move || prefix_presses.update(|n| *n += 1))
                        .child(text("Chip")),
                )
                .suffix(
                    view()
                        .test_id("suffix-btn")
                        .size(px(20.0))
                        .app_class("disabled:opacity-50")
                        .on_press(move || suffix_presses.update(|n| *n += 1))
                        .child(text("Info")),
                )
                .trigger_button(text("Pick"))
                .w(px(240.0)),
        )
        .child(text(move || {
            format!(
                "Value: {}",
                if value.get().is_empty() {
                    "none".to_owned()
                } else {
                    value.get().join(",")
                }
            )
        }))
        .child(text(move || {
            format!("Affixes: {},{}", prefix_presses.get(), suffix_presses.get())
        }))
}

fn start_affix_disabled(disabled: bool) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<AffixDisabledHarness>(
            move || AffixDisabledProps { disabled },
        ))
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.first_render().unwrap();
    app.wait_for("id:combo").unwrap();
    app
}

fn assert_opacity(app: &Headless, selector: &str, expected: f32) {
    let opacity = app
        .screen()
        .view_style(selector)
        .unwrap()
        .expect("view style")
        .opacity;
    assert!(
        (opacity - expected).abs() < 0.01,
        "{selector}: opacity {opacity} != {expected}"
    );
}

#[test]
fn a_disabled_combobox_disables_its_root_and_affixes() {
    let mut app = start_affix_disabled(true);
    for selector in ["id:combo", "id:prefix-btn", "id:suffix-btn"] {
        assert_opacity(&app, selector, 0.5);
        assert!(!app.screen().enabled(selector).unwrap(), "{selector}");
    }
    assert!(app.press("id:prefix-btn").is_err());
    assert!(app.press("id:suffix-btn").is_err());
    assert!(app.press("role:combobox").is_err());
    assert!(app.press("text:Pick").is_err());
    app.wait(Duration::from_millis(50)).unwrap();
    app.wait_for("text:Affixes: 0,0").unwrap();
    app.wait_for("text:Value: none").unwrap();
}

#[test]
fn toggling_disabled_updates_root_and_affixes_and_restores_selection() {
    let mut app = start_affix_disabled(false);
    for selector in ["id:combo", "id:prefix-btn", "id:suffix-btn"] {
        assert_opacity(&app, selector, 1.0);
        assert!(app.screen().enabled(selector).unwrap(), "{selector}");
    }
    app.press("id:prefix-btn").unwrap();
    app.press("id:suffix-btn").unwrap();
    app.wait_for("text:Affixes: 1,1").unwrap();

    // Disable: root and affixes adopt disabled styles and block presses.
    app.press_key("f10").unwrap();
    app.settle();
    for selector in ["id:combo", "id:prefix-btn", "id:suffix-btn"] {
        assert_opacity(&app, selector, 0.5);
        assert!(!app.screen().enabled(selector).unwrap(), "{selector}");
    }
    assert!(app.press("id:prefix-btn").is_err());
    assert!(app.press("id:suffix-btn").is_err());
    assert!(app.press("text:Pick").is_err());
    app.wait_for("text:Affixes: 1,1").unwrap();

    // Re-enable: root and affixes clear disabled state, affixes press again,
    // and the combobox opens and selects normally.
    app.press_key("f10").unwrap();
    app.settle();
    for selector in ["id:combo", "id:prefix-btn", "id:suffix-btn"] {
        assert_opacity(&app, selector, 1.0);
        assert!(app.screen().enabled(selector).unwrap(), "{selector}");
    }
    app.press("id:prefix-btn").unwrap();
    app.press("id:suffix-btn").unwrap();
    app.wait_for("text:Affixes: 2,2").unwrap();

    app.press("text:Pick").unwrap();
    app.wait_for("role:listbox").unwrap();
    app.press("role:option[Ruby]").unwrap();
    app.wait_for_gone("role:listbox", Duration::from_secs(5))
        .unwrap();
    app.wait_for("text:Value: ruby").unwrap();
}

#[test]
fn without_filtering_every_item_shows_and_a_query_highlights_the_first() {
    let mut app = start(HarnessProps {
        filterable: false,
        controlled: true,
        ..multiple()
    });
    app.open_list();
    app.key("down");
    app.key("down");
    app.see_row(">Ruby");
    app.type_text("role:combobox", "zzz").unwrap();
    app.log_ends("query:zzz");
    app.see_row(">Rust");
    assert_eq!(app.screen().count("role:option").unwrap(), 4);
    assert!(!app.shows("No results"));
    // Results the app supplies for the query show as given even when their
    // titles do not contain the query, and can be chosen.
    app.key("f7");
    app.see_row(">Zig");
    assert_eq!(app.screen().count("role:option").unwrap(), 1);
    app.key("enter");
    app.see("Value: zig");

    let mut app = start(HarnessProps {
        filterable: false,
        controlled_query: true,
        ..multiple()
    });
    app.open_list();
    app.key("down");
    app.key("down");
    app.see_row(">Ruby");
    app.type_text("role:combobox", "zzz").unwrap();
    app.see("Query: zzz");
    app.see_row(">Rust");
    assert_eq!(app.screen().count("role:option").unwrap(), 4);
    assert!(!app.shows("No results"));
}

#[test]
fn empty_shows_while_nothing_matches_but_not_while_loading() {
    let mut app = start(multiple());
    app.open_list();
    assert!(
        !app.screen()
            .accessibility_state("role:listbox")
            .unwrap()
            .busy
    );
    app.type_text("role:combobox", "zzz").unwrap();
    app.see("No results");
    assert_eq!(app.screen().count("role:option").unwrap(), 0);

    let mut app = start(HarnessProps {
        loading: true,
        ..multiple()
    });
    app.open_list();
    assert!(
        app.screen()
            .accessibility_state("role:listbox")
            .unwrap()
            .busy
    );
    app.type_text("role:combobox", "zzz").unwrap();
    app.gone("role:option");
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(!app.shows("No results"));
    // Once loading ends with nothing shown, `empty` appears.
    app.key("f8");
    app.see("No results");

    // A remote search starting with no items hides `empty` while `loading`,
    // shows it when loading ends empty, and hides it once results arrive.
    let mut app = start(HarnessProps {
        filterable: false,
        loading: true,
        empty_items: true,
        ..multiple()
    });
    // With no rows the listbox itself is 0 points tall, so wait on the
    // popup's footer instead of `role:listbox`.
    app.press("text:Pick").unwrap();
    app.see("Done");
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(!app.shows("No results"));
    app.key("f8");
    app.see("No results");
    app.key("f7");
    app.see("Zig");
    assert!(!app.shows("No results"));
}

#[derive(Clone, PartialEq, Props)]
struct PositionProps {
    top: f32,
    items: usize,
    presentation: nsh_base::MenuPresentation,
}

#[component]
fn PositionedCombobox(props: PositionProps) -> impl IntoElement {
    let pos = signal(None::<(Placement, Bounds<Points>, Size<Points>)>);
    let items: Vec<SelectItem> = (0..props.items)
        .map(|i| SelectItem::new(format!("item{i}"), format!("Item {i}")))
        .collect();
    view()
        .pt(px(props.top))
        .pl(px(20.0))
        .child(
            combobox()
                .items(items)
                .presentation(props.presentation)
                .accessibility_label("Tags")
                .trigger_button(view().h(px(30.0)).child(text("Pick")))
                .render_item(|e: &SelectEntry| view().h(px(30.0)).child(text(e.title.clone())))
                .on_position(move |e: &ComboboxEvent| {
                    if let ComboboxEvent::Position(placement, bounds, available) = e {
                        pos.set(Some((*placement, *bounds, *available)));
                    }
                })
                .w(px(200.0))
                .h(px(30.0)),
        )
        .child(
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

fn start_positioned_combobox(props: PositionProps, height: f32, os: Os, idiom: Idiom) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(height)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<PositionedCombobox>(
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
    // Opens below the field (20, 40, 200 × 30) in a 390 × 300 window:
    // 20 rows (600 pt) are clamped to the 230 pt room below.
    let mut app = start_positioned_combobox(
        PositionProps {
            top: 40.0,
            items: 20,
            presentation: nsh_base::MenuPresentation::Auto,
        },
        300.0,
        Os::Windows,
        Idiom::Desktop,
    );
    assert!(app.shows("Pos: none"));
    app.press("text:Pick").unwrap();
    app.wait_for("text:Pos: Bottom 20,70 200x230 avail=390x230 held=true")
        .unwrap();

    // Near the bottom of a 390 × 400 window (field at y = 330..360):
    // 6 rows (180 pt) fit only above, so it flips to Top.
    let mut app = start_positioned_combobox(
        PositionProps {
            top: 330.0,
            items: 6,
            presentation: nsh_base::MenuPresentation::Auto,
        },
        400.0,
        Os::Windows,
        Idiom::Desktop,
    );
    app.press("text:Pick").unwrap();
    app.wait_for("text:Pos: Top 20,150 200x180 avail=390x330 held=true")
        .unwrap();
}

#[test]
fn on_position_does_not_fire_in_sheet_presentation() {
    let mut app = start_positioned_combobox(
        PositionProps {
            top: 40.0,
            items: 3,
            presentation: nsh_base::MenuPresentation::Sheet,
        },
        844.0,
        Os::Ios,
        Idiom::Phone,
    );
    app.press("text:Pick").unwrap();
    app.wait_for("role:listbox").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    assert!(app.shows("Pos: none"));

    let mut app = start_positioned_combobox(
        PositionProps {
            top: 40.0,
            items: 3,
            presentation: nsh_base::MenuPresentation::Popover,
        },
        844.0,
        Os::Ios,
        Idiom::Phone,
    );
    app.press("text:Pick").unwrap();
    app.wait_for("text:Pos: Bottom 20,70 200x90 avail=390x774 held=true")
        .unwrap();
}

#[test]
fn typing_filters_by_item_keywords() {
    let items = vec![
        SelectItem::new("rust", "Rust")
            .group("Systems")
            .keywords(["cargo", "borrow"]),
        SelectItem::new("ruby", "Ruby")
            .group("Scripting")
            .keywords(["gems"]),
        SelectItem::new("swift", "Swift")
            .group("Systems")
            .keywords(["apple"]),
    ];
    // Single-select: keyword opens, filters case-insensitively, drops empty
    // sections, highlights the first match and chooses on Return.
    let mut app = start(HarnessProps {
        controlled: true,
        items: Some(items.clone()),
        ..props()
    });
    app.type_text("role:combobox", "CARGO").unwrap();
    app.wait_for("role:listbox").unwrap();
    app.see_row(">Rust");
    app.see("Systems");
    assert!(!app.shows("Scripting"));
    assert_eq!(app.screen().count("role:option").unwrap(), 1);
    app.key("enter");
    app.gone("role:listbox");
    app.see("Value: rust");

    // Multi-select: keyword filters and toggles while keeping the list open.
    let mut app = start(HarnessProps {
        items: Some(items),
        ..multiple()
    });
    app.type_text("role:combobox", "gems").unwrap();
    app.wait_for("role:listbox").unwrap();
    app.see_row(">Ruby");
    assert_eq!(app.screen().count("role:option").unwrap(), 1);
    app.key("enter");
    app.log_ends("change:ruby");
    assert_eq!(app.screen().count("role:listbox").unwrap(), 1);
}
