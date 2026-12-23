//! `DatePicker`: the trigger opens a calendar in a popup (a sheet on touch
//! screens); a complete date is the value and closes it; a range takes two
//! days, its start reported while the popup stays open for the end and
//! kept past a close when the app sets it as the value; with a time
//! precision the popup stays open for the time and a press on the selected
//! day again closes it on a desktop, while on a phone a tap on a day closes
//! it; presets set the value, a description a second line of its own look
//! that screen readers read after the label; the clear button and Delete
//! clear it; Return opens and Escape closes;
//! screen readers hear the value in the display format; on a phone one
//! tap on a day closes the sheet, and the calendar spans it; an app that
//! controls `open` and keeps it open on a pick (`select`) holds the picks
//! pending in a popup or sheet its footer closes, its header's and
//! footer's stops around the calendar's.
//! Today is 2026-10-28 (the engine's manual clock).

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use chrono::NaiveDate;
use nsh_base::{
    CalendarEntry, CalendarItemKind, DatePickerEvent, DateRangePreset, DateTime, OpenChangeReason,
    PickedDate, TimeFieldSegmentEntry, TimePrecision, date_picker,
};
use nsh_core::{
    AccessibilityRole, Command, MountItem, NodeId, Size, ViewKind, ViewProps,
    platform::{Environment, Idiom, Os},
    prelude::*,
    time::Clock,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    controlled: bool,
    /// Initial `value` (and `default_value` when uncontrolled).
    initial: DateTime,
    /// Controlled, `on_change` records the pick without updating `value`.
    reject_change: bool,
    /// Controlled, the app sets `value` to a range's start too.
    holds_start: bool,
    range: bool,
    time: bool,
    presets: bool,
    /// Picks stay open (the app keeps `open` on a `select`) as a pending
    /// value: a header button `Header` and a footer with `Cancel` and `Apply` (each logs
    /// its focus as `focus:<name>`), `open` the app's, which Cancel and
    /// Apply close; Apply commits (`apply`), Cancel goes back to the value
    /// committed (`discard`).
    apply: bool,
    /// With `apply`, the app keeps the popup open when a press outside
    /// asks to close it.
    refuse_press_outside: bool,
    /// Descriptions without a class of their own (`presetDescriptionClass`),
    /// in the text styles of their button's.
    plain_description: bool,
    /// The clear button and Delete / Backspace on the trigger clear.
    cleanable: bool,
    /// Controlled `open`, toggled by F12 (open) and `onOpenChange`.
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
}

fn props() -> HarnessProps {
    HarnessProps {
        controlled: false,
        initial: DateTime::Single(None),
        reject_change: false,
        holds_start: false,
        range: false,
        time: false,
        presets: false,
        apply: false,
        refuse_press_outside: false,
        plain_description: false,
        cleanable: true,
        controlled_open: false,
        disabled: false,
        default_open: false,
        log_lifecycle: false,
        exit_transition: false,
    }
}

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

/// What JS would get: dates, or dates and times with a precision.
fn show(p: &PickedDate) -> String {
    let one = |v: Option<chrono::NaiveDateTime>| match (v, p.time_precision) {
        (None, _) => "-".to_owned(),
        (Some(v), None) => v.date().to_string(),
        (Some(v), Some(_)) => v.format("%Y-%m-%dT%H:%M").to_string(),
    };
    match p.value {
        DateTime::Single(v) => one(v),
        DateTime::Range(a, b) => format!("{}..{}", one(a), one(b)),
    }
}

/// A picker under a 160 × 30 trigger `Pick`, days drawn as `M-D` and at
/// half opacity with the keyboard on them (`focus:`), segments as their
/// label; what it heard as `Log: …` (a range's start as `start:…`); F10
/// toggles `disabled`; F12 opens it when `open` is controlled.
#[component]
fn Harness(props: HarnessProps) -> impl IntoElement {
    let value = signal(props.initial);
    let committed = signal(props.initial);
    let open = signal(false);
    let disabled = signal(props.disabled);
    on_key("f10", move |_| disabled.update(|d| *d = !*d));
    on_key("f12", move |_| open.set(true));
    let log = signal(Vec::<String>::new());
    let push = move |s: String| log.update(|l| l.push(s));
    let apply = props.apply;
    let refuse_press_outside = props.refuse_press_outside;
    let controlled = props.controlled || apply;
    let controlled_open = props.controlled_open || apply;
    // A button of the header or footer, logging its focus.
    let button = move |name: &'static str, pressed: Box<dyn Fn()>| {
        view()
            .role(AccessibilityRole::Button)
            .label(name)
            .focusable(true)
            .on_focus(move || push(format!("focus:{name}")))
            .on_press(pressed)
            .child(text(name))
    };
    let holds_start = props.holds_start;
    let reject_change = props.reject_change;
    let mut el = date_picker()
        .range(props.range)
        .disabled(disabled)
        .default_open(props.default_open)
        .accessibility_label("Due")
        .cleanable(props.cleanable)
        .clear_button(text("Clear"))
        .clear_button_accessibility_label("Clear the date")
        .time_label(text("Time"))
        .time_accessibility_label("Due time")
        .item_class("focus:opacity-50")
        .preset_class("text-[#00ff00]")
        .render_item(|e: &CalendarEntry| {
            text(match e.kind {
                CalendarItemKind::Day => format!("{}-{}", e.month, e.value),
                CalendarItemKind::MonthToggle => format!("M{}", e.value),
                CalendarItemKind::Previous => "prev".into(),
                CalendarItemKind::Next => "next".into(),
                _ => e.value.to_string(),
            })
        })
        .render_segment(|s: &TimeFieldSegmentEntry| text(format!("seg{}", s.label)))
        .trigger(
            view()
                .test_id("trigger")
                .w(px(160.0))
                .h(px(30.0))
                .child(text("Pick")),
        )
        .on_change(move |v: &PickedDate| {
            push(show(v));
            if controlled && !reject_change {
                value.set(v.value);
            }
        })
        .on_change_start(move |v: &PickedDate| {
            push(format!("start:{}", show(v)));
            if controlled && holds_start {
                value.set(v.value);
            }
        })
        .on_open_change(move |e: &DatePickerEvent| {
            if let DatePickerEvent::OpenChange(next, reason) = e {
                push(format!("open:{next}:{reason:?}"));
                let keep = (refuse_press_outside && *reason == OpenChangeReason::PressOutside)
                    || (apply && *reason == OpenChangeReason::Select);
                if !keep {
                    open.set(*next);
                }
            }
        })
        .on_cancel(move || push("cancel".into()));
    if !props.plain_description {
        el = el.preset_description_class("text-[#ff0000]");
    }
    if props.time {
        el = el.time_precision(Some(TimePrecision::Minute));
    }
    if props.presets {
        el = el.presets(vec![
            DateRangePreset::single("Today", d(2026, 10, 28)),
            DateRangePreset::range("Last week", d(2026, 10, 19), d(2026, 10, 25))
                .description("Oct 19 - 25"),
        ]);
    }
    if controlled {
        el = el.value(move || value.get());
    }
    if controlled_open {
        el = el.open(move || Some(open.get()));
    }
    if props.log_lifecycle {
        el = el
            .on_open(move || push("open".into()))
            .on_close(move || push("close".into()));
    }
    if props.exit_transition {
        el = el
            .popup_class("transition-opacity duration-200")
            .popup_ending_class("opacity-0");
    }
    if apply {
        el = el.header(button("Header", Box::new(|| {}))).footer(
            view()
                .flex_row()
                .child(button(
                    "Cancel",
                    Box::new(move || {
                        value.set(committed.get_untracked());
                        push("discard".into());
                        open.set(false);
                    }),
                ))
                .child(button(
                    "Apply",
                    Box::new(move || {
                        committed.set(value.get_untracked());
                        push("apply".into());
                        open.set(false);
                    }),
                )),
        );
    }
    view()
        .pt(px(40.0))
        .pl(px(20.0))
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
        .child(text(move || format!("Log: {}", log.get().join(" "))))
}

/// The app, the trigger's latest mounted id and props, and each view's
/// opacity as its styles set it (the day with the keyboard at 0.5).
struct App(
    Headless,
    Arc<Mutex<Option<(NodeId, ViewProps)>>>,
    Arc<Mutex<HashMap<NodeId, f32>>>,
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

    /// Waits until `text` shows; a day of October 2026 (`10-14`) with
    /// the marks of its states after it, those and no others: `*`
    /// selected, `^` the keyboard's.
    fn see(&mut self, text: &str) {
        let day = text.trim_end_matches(['*', '^']);
        let marks = &text[day.len()..];
        let label = day
            .strip_prefix("10-")
            .and_then(|d| d.parse::<u32>().ok())
            .map(|d| format!("label:2026-10-{d:02}"));
        let opacities = self.2.clone();
        let found =
            self.0
                .wait_until(&format!("`{text}` shown"), Duration::from_secs(5), |s| {
                    if !s.shows(day) {
                        return false;
                    }
                    let Some(label) = &label else {
                        return marks.is_empty();
                    };
                    let selected = s.selected(label).unwrap_or(false);
                    let focused = s.press_target(label).ok().flatten().is_some_and(|id| {
                        opacities.lock().unwrap().get(&id).is_some_and(|o| *o < 1.0)
                    });
                    selected == marks.contains('*') && focused == marks.contains('^')
                });
        if let Err(e) = found {
            panic!("{e}; shown: {:?}", self.0.screen().texts());
        }
    }

    fn closed(&mut self) {
        self.0
            .wait_for_gone("text:prev", Duration::from_secs(5))
            .unwrap();
    }

    fn open(&mut self) {
        self.0.press("role:combobox").unwrap();
        self.see("prev");
    }

    fn heard(&self) -> Option<String> {
        self.1.lock().unwrap().as_ref().and_then(|(_, props)| {
            props
                .accessibility
                .value
                .as_ref()
                .and_then(|v| v.text.as_deref().map(str::to_owned))
        })
    }

    fn trigger(&self) -> ViewProps {
        self.1
            .lock()
            .unwrap()
            .as_ref()
            .expect("the combobox trigger")
            .1
            .clone()
    }

    fn trigger_id(&self) -> NodeId {
        self.1
            .lock()
            .unwrap()
            .as_ref()
            .expect("the combobox trigger")
            .0
    }

    fn sent(&self, to: NodeId, command: &Command) -> bool {
        self.0
            .screen()
            .commands()
            .iter()
            .any(|(id, c)| *id == to && c == command)
    }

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

fn start_on(os: Os, props: HarnessProps) -> App {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            props.clone()
        }))
    };
    config.environment.os = os;
    config.clock = Clock::manual(SystemTime::UNIX_EPOCH + Duration::from_secs(1_793_188_800));
    let mut app = Headless::start(config).expect("the engine starts");
    let trigger = Arc::new(Mutex::new(None));
    let into = trigger.clone();
    let opacities = Arc::new(Mutex::new(HashMap::new()));
    let styles = opacities.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ViewStyle { id, style } = item {
                styles.lock().unwrap().insert(*id, style.opacity);
            }
            if let MountItem::ViewProps { id, props } = item
                && props.accessibility.role == AccessibilityRole::Combobox
            {
                *into.lock().unwrap() = Some((*id, (**props).clone()));
            }
        }
    });
    app.first_render().unwrap();
    app.wait_for("text:Pick").unwrap();
    App(app, trigger, opacities)
}

fn start(props: HarnessProps) -> App {
    start_on(Os::MacOs, props)
}

#[test]
fn a_day_is_the_value_and_closes_the_popup() {
    for controlled in [false, true] {
        let mut app = start(HarnessProps {
            controlled,
            ..props()
        });
        app.open();
        app.see("M10");
        app.press("label:2026-10-14").unwrap();
        app.closed();
        assert_eq!(
            app.log(),
            "open:true:TriggerPress 2026-10-14 open:false:Select"
        );
        assert_eq!(app.heard().as_deref(), Some("2026/10/14"));
        // Open again: on the value's month, the keyboard on the selected
        // day (the desktops).
        app.open();
        app.see("10-14*^");
    }
}

#[test]
fn a_range_takes_two_days() {
    let mut app = start(HarnessProps {
        range: true,
        ..props()
    });
    app.open();
    app.press("label:2026-10-20").unwrap();
    app.see("10-20*");
    // Half a range is no value: its start is reported, and the popup stays
    // open for the end.
    assert_eq!(app.log(), "open:true:TriggerPress start:2026-10-20..-");
    app.see("prev");
    app.press("label:2026-10-22").unwrap();
    app.closed();
    assert_eq!(
        app.log(),
        "open:true:TriggerPress start:2026-10-20..- 2026-10-20..2026-10-22 open:false:Select"
    );
    assert_eq!(app.heard().as_deref(), Some("2026/10/20 - 2026/10/22"));
    // A start the app does not keep goes when the popup closes: open
    // again, the value is shown.
    app.open();
    app.press("label:2026-10-05").unwrap();
    app.see("10-5*");
    app.press_key("escape").unwrap();
    app.closed();
    assert!(
        app.log().ends_with(
            "open:false:Select open:true:TriggerPress start:2026-10-05..- cancel open:false:Cancel"
        ),
        "{}",
        app.log()
    );
    // Open again: the value's start selected, the keyboard on it (the
    // desktops), the dropped start not.
    app.open();
    app.see("10-20*^");
    app.see("10-5");
    assert_eq!(app.heard().as_deref(), Some("2026/10/20 - 2026/10/22"));
}

#[test]
fn a_range_start_the_app_keeps_as_its_value_stays_past_a_close() {
    let mut app = start(HarnessProps {
        controlled: true,
        holds_start: true,
        range: true,
        ..props()
    });
    app.open();
    app.press("label:2026-10-20").unwrap();
    app.see("10-20*");
    app.press_key("escape").unwrap();
    app.closed();
    assert_eq!(
        app.log(),
        "open:true:TriggerPress start:2026-10-20..- cancel open:false:Cancel"
    );
    // Open again: the start the app kept, selected, the keyboard on it
    // (the desktops); the next press ends the range and closes the popup.
    app.open();
    app.see("10-20*^");
    app.press("label:2026-10-22").unwrap();
    app.closed();
    assert!(
        app.log()
            .ends_with("open:true:TriggerPress 2026-10-20..2026-10-22 open:false:Select"),
        "{}",
        app.log()
    );
    assert_eq!(app.heard().as_deref(), Some("2026/10/20 - 2026/10/22"));
}

#[test]
fn on_a_desktop_with_a_time_the_popup_stays_open_and_the_selected_day_again_closes_it() {
    for controlled in [false, true] {
        let mut app = start(HarnessProps {
            controlled,
            time: true,
            ..props()
        });
        app.open();
        app.see("Time");
        app.press("label:2026-10-14").unwrap();
        app.see("10-14*");
        assert_eq!(app.log(), "open:true:TriggerPress 2026-10-14T00:00");
        // The hour, typed.
        app.press("text:seg00 >> nth=0").unwrap();
        app.press_key("9").unwrap();
        app.see("seg09");
        assert_eq!(
            app.log(),
            "open:true:TriggerPress 2026-10-14T00:00 2026-10-14T09:00"
        );
        app.press("label:2026-10-14").unwrap();
        app.closed();
        assert_eq!(app.heard().as_deref(), Some("2026/10/14 09:00"));
    }
}

#[test]
fn the_time_row_has_its_label_at_the_start_and_the_field_at_the_end() {
    let mut app = start(HarnessProps {
        time: true,
        ..props()
    });
    // The views the popup makes: the time field's (the parent of its
    // native input), their parents and frames.
    #[derive(Default)]
    struct Seen {
        input: Option<NodeId>,
        parents: HashMap<NodeId, NodeId>,
        children: HashMap<NodeId, Vec<NodeId>>,
        frames: HashMap<NodeId, Bounds<Points>>,
    }
    let seen = Arc::new(Mutex::new(Seen::default()));
    let into = seen.clone();
    app.observe(move |_, batch| {
        let mut seen = into.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::Create {
                    id,
                    kind: ViewKind::Input,
                } => seen.input = Some(*id),
                MountItem::Insert { parent, child, .. } => {
                    seen.parents.insert(*child, *parent);
                    seen.children.entry(*parent).or_default().push(*child);
                }
                MountItem::Frame { id, frame } => {
                    seen.frames.insert(*id, *frame);
                }
                _ => {}
            }
        }
    });
    app.open();
    app.see("Time");
    app.wait(Duration::from_millis(100)).unwrap();
    let seen = seen.lock().unwrap();
    let field = seen.parents[&seen.input.expect("the time field's input")];
    let row = seen.parents[&field];
    let (row_frame, field_frame) = (seen.frames[&row], seen.frames[&field]);
    // The row is as wide as the calendar, far wider than its label and
    // field: the field ends where the row does, the label starts it.
    assert_eq!(
        field_frame.origin.x + field_frame.size.width,
        row_frame.size.width,
        "{field_frame:?} in {row_frame:?}"
    );
    let label = seen.children[&row]
        .iter()
        .find(|&&c| c != field)
        .expect("the label");
    assert_eq!(seen.frames[label].origin.x, px(0.0));
    assert!(seen.frames[label].size.height > px(0.0));
}

#[test]
fn a_preset_is_the_value_and_closes_the_popup() {
    let mut app = start(HarnessProps {
        presets: true,
        range: true,
        ..props()
    });
    app.open();
    app.press("label:Last week").unwrap();
    app.closed();
    assert_eq!(
        app.log(),
        "open:true:TriggerPress 2026-10-19..2026-10-25 open:false:Select"
    );
}

#[test]
fn the_presets_are_one_stop_of_tab_and_the_arrows_move_between_them() {
    let mut app = start(HarnessProps {
        presets: true,
        range: true,
        apply: true,
        ..props()
    });
    app.press_key("tab").unwrap();
    app.press_key("enter").unwrap();
    app.see("10-28^");
    assert_eq!(tab_to(&mut app, "shift+tab"), "Header");
    // After the header, the presets' column is one stop, entered at its
    // first preset; Down moves to the next and Return chooses it, which
    // reports it and asks to close as a press does.
    app.press_key("tab").unwrap();
    app.wait(Duration::from_millis(20)).unwrap();
    app.press_key("down").unwrap();
    app.wait(Duration::from_millis(20)).unwrap();
    app.press_key("enter").unwrap();
    app.log_ends("focus:Header 2026-10-19..2026-10-25 open:false:Select");
}

#[test]
fn kept_open_picks_are_pending_until_the_footer_s_apply() {
    let mut app = start(HarnessProps {
        apply: true,
        range: true,
        presets: true,
        ..props()
    });
    app.open();
    app.see("Header");
    app.see("Apply");
    // A range and a preset: each reported and asks to close (`select`),
    // the app keeps it open.
    app.press("label:2026-10-20").unwrap();
    app.see("10-20*");
    app.press("label:2026-10-22").unwrap();
    app.see("10-22*");
    app.press("label:Last week").unwrap();
    app.see(
        "Log: open:true:TriggerPress start:2026-10-20..- 2026-10-20..2026-10-22 open:false:Select \
         2026-10-19..2026-10-25 open:false:Select",
    );
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(app.shows("prev"), "a pick leaves it open");
    app.press("label:Apply").unwrap();
    app.closed();
    assert!(
        app.log()
            .ends_with("2026-10-19..2026-10-25 open:false:Select apply"),
        "{}",
        app.log()
    );
    assert_eq!(app.heard().as_deref(), Some("2026/10/19 - 2026/10/25"));
    // Cancel in the footer goes back to the value applied.
    app.open();
    app.press("label:2026-10-14").unwrap();
    app.press("label:2026-10-15").unwrap();
    app.see("10-15*");
    app.press("label:Cancel").unwrap();
    app.closed();
    assert!(
        app.log().ends_with(
            "open:true:TriggerPress start:2026-10-14..- 2026-10-14..2026-10-15 \
                 open:false:Select discard",
        ),
        "{}",
        app.log()
    );
    assert_eq!(app.heard().as_deref(), Some("2026/10/19 - 2026/10/25"));
}

#[test]
fn kept_open_a_ranges_first_press_reports_its_start_alone() {
    let mut app = start(HarnessProps {
        apply: true,
        holds_start: true,
        range: true,
        ..props()
    });
    app.open();
    app.press("label:2026-10-20").unwrap();
    app.see("10-20*");
    // `onChangeStart` alone: no `onChange` and no close asked, so the
    // app's pending value is the start, no range for Apply yet.
    assert_eq!(app.log(), "open:true:TriggerPress start:2026-10-20..-");
    app.press("label:2026-10-22").unwrap();
    app.see("10-22*");
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(app.shows("prev"), "the end leaves it open too");
    app.press("label:Apply").unwrap();
    app.closed();
    assert!(
        app.log()
            .ends_with("start:2026-10-20..- 2026-10-20..2026-10-22 open:false:Select apply"),
        "{}",
        app.log()
    );
    assert_eq!(app.heard().as_deref(), Some("2026/10/20 - 2026/10/22"));
}

#[test]
fn kept_open_the_selected_day_again_only_asks_to_close() {
    let mut app = start(HarnessProps {
        apply: true,
        time: true,
        ..props()
    });
    app.open();
    app.press("label:2026-10-14").unwrap();
    app.see("10-14*");
    app.press("label:2026-10-14").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(app.shows("prev"), "only the app closes it");
    assert!(
        app.log().ends_with("2026-10-14T00:00 open:false:Select"),
        "{}",
        app.log()
    );
}

/// Presses `key` until the header or footer reports the focus, and gives
/// the name of the first one that did.
fn tab_to(app: &mut App, key: &str) -> String {
    let before = app.log().matches("focus:").count();
    for _ in 0..12 {
        app.press_key(key).unwrap();
        app.wait(Duration::from_millis(20)).unwrap();
        let log = app.log();
        if let Some(name) = log
            .split(' ')
            .filter_map(|w| w.strip_prefix("focus:"))
            .nth(before)
        {
            return name.to_owned();
        }
    }
    panic!("no stop of the header or footer: {}", app.log());
}

#[test]
fn the_header_s_stops_come_before_the_calendar_s_and_the_footer_s_after() {
    let mut app = start(HarnessProps {
        apply: true,
        ..props()
    });
    app.press_key("tab").unwrap();
    app.press_key("enter").unwrap();
    app.see("10-28^");
    // From the days on, the footer is next; back from it, the calendar
    // and then the header.
    assert_eq!(tab_to(&mut app, "tab"), "Cancel");
    assert_eq!(tab_to(&mut app, "shift+tab"), "Header");
    // Return on the footer's Apply closes it, and the keyboard goes back
    // to the trigger, where Return opens it again.
    assert_eq!(tab_to(&mut app, "tab"), "Cancel");
    app.press_key("tab").unwrap();
    app.press_key("enter").unwrap();
    app.closed();
    assert!(app.log().ends_with("focus:Apply apply"), "{}", app.log());
    app.press_key("enter").unwrap();
    app.see("prev");
}

#[test]
fn closed_by_the_app_after_it_kept_it_open_the_keyboard_goes_back_to_the_trigger() {
    let mut app = start(HarnessProps {
        apply: true,
        refuse_press_outside: true,
        ..props()
    });
    app.press_key("tab").unwrap();
    app.press_key("enter").unwrap();
    app.see("10-28^");
    // A press outside asks to close it; the app keeps it open (a press on
    // macOS leaves the keyboard on the day).
    app.press("id:elsewhere").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(
        app.log().ends_with("cancel open:false:PressOutside"),
        "{}",
        app.log()
    );
    assert!(app.shows("prev"), "the app kept it open");
    // Return on the footer's Apply: the app closes it, and the keyboard
    // goes back to the trigger, where Return opens it again.
    let mut stop = tab_to(&mut app, "tab");
    for _ in 0..3 {
        if stop == "Apply" {
            break;
        }
        stop = tab_to(&mut app, "tab");
    }
    assert_eq!(stop, "Apply", "{}", app.log());
    app.press_key("enter").unwrap();
    app.closed();
    assert!(app.log().ends_with("focus:Apply apply"), "{}", app.log());
    app.press_key("enter").unwrap();
    app.see("prev");
}

#[test]
fn a_presets_description_is_a_second_line_read_after_its_label() {
    for os in [Os::MacOs, Os::Ios] {
        let mut app = start_on(
            os,
            HarnessProps {
                presets: true,
                range: true,
                ..props()
            },
        );
        app.open();
        app.see("Oct 19 - 25");
        let screen = app.screen();
        // Under the label, in the button, with the look of its own part.
        let label = screen.layout("text:Last week").unwrap().unwrap().bounds;
        let line = screen.layout("text:Oct 19 - 25").unwrap().unwrap().bounds;
        assert!(
            line.origin.y >= label.origin.y + label.size.height,
            "{os:?}"
        );
        assert_eq!(
            screen.press_target("text:Oct 19 - 25").unwrap(),
            screen.press_target("label:Last week").unwrap(),
            "{os:?}"
        );
        // Its own class over the button's text styles.
        assert_eq!(
            screen.span_style("text:Oct 19 - 25").unwrap().color,
            nsh_core::Color(0xff00_00ff),
            "{os:?}"
        );
        // A preset without one is its label alone: no view for it.
        let nodes = screen.layout_nodes();
        let texts_in = |selector: &str| {
            let button = screen.press_target(selector).unwrap().unwrap();
            nodes
                .iter()
                .filter(|n| n.parent == button)
                .map(|n| n.kind)
                .collect::<Vec<_>>()
        };
        assert_eq!(texts_in("text:Today"), [ViewKind::Text], "{os:?}");
        assert_eq!(
            texts_in("text:Last week"),
            [ViewKind::Text, ViewKind::Text],
            "{os:?}"
        );
        // Screen readers hear the label, then the description; a preset
        // without one has none.
        assert_eq!(
            screen.accessibility_description("label:Last week").unwrap(),
            Some("Oct 19 - 25".into()),
            "{os:?}"
        );
        assert_eq!(
            screen.accessibility_description("label:Today").unwrap(),
            None,
            "{os:?}"
        );
        app.press("label:Last week").unwrap();
        app.closed();
    }
}

#[test]
fn a_presets_description_takes_its_buttons_text_styles_without_a_class() {
    for os in [Os::MacOs, Os::Ios] {
        let mut app = start_on(
            os,
            HarnessProps {
                presets: true,
                range: true,
                plain_description: true,
                ..props()
            },
        );
        app.open();
        app.see("Oct 19 - 25");
        let screen = app.screen();
        // `presetClass`'s color, as the label's.
        for line in ["text:Last week", "text:Oct 19 - 25"] {
            assert_eq!(
                screen.span_style(line).unwrap().color,
                nsh_core::Color(0x00ff_00ff),
                "{os:?} {line}"
            );
        }
    }
}

#[test]
fn the_clear_button_and_delete_clear_the_value() {
    let mut app = start(props());
    assert!(!app.shows("Clear"), "nothing to clear");
    app.open();
    app.press("label:2026-10-14").unwrap();
    app.closed();
    app.see("Clear");
    app.press("label:Clear the date").unwrap();
    app.wait_for_gone("text:Clear", Duration::from_secs(5))
        .unwrap();
    assert!(app.log().ends_with("open:false:Select -"), "{}", app.log());
    assert_eq!(app.heard(), None);
    // Delete on the focused trigger, too: Tab gives it the keyboard, which
    // the calendar a press opened gives back.
    app.press_key("tab").unwrap();
    app.open();
    app.press("label:2026-10-15").unwrap();
    app.closed();
    app.press_key("delete").unwrap();
    app.wait_for_gone("text:Clear", Duration::from_secs(5))
        .unwrap();
    assert!(
        app.log().ends_with("2026-10-15 open:false:Select -"),
        "{}",
        app.log()
    );
}

#[test]
fn without_cleanable_delete_and_backspace_keep_the_value() {
    let mut app = start(HarnessProps {
        cleanable: false,
        ..props()
    });
    app.open();
    app.press("label:2026-10-14").unwrap();
    app.closed();
    assert!(!app.shows("Clear"), "no clear button");
    app.press_key("tab").unwrap();
    let before = app.log();
    app.press_key("delete").unwrap();
    app.press_key("backspace").unwrap();
    app.settle();
    assert_eq!(
        app.log(),
        before,
        "the keys cleared a value that is not cleanable"
    );
    assert!(before.contains("2026-10-14"), "{before}");
}

#[test]
fn delete_and_backspace_on_empty_date_picker_do_not_emit_change() {
    for controlled in [false, true] {
        for range in [false, true] {
            let mut app = start(HarnessProps {
                controlled,
                range,
                ..props()
            });
            assert!(!app.shows("Clear"), "nothing to clear");
            app.press_key("tab").unwrap();
            app.press_key("delete").unwrap();
            app.press_key("backspace").unwrap();
            app.settle();
            assert_eq!(
                app.log(),
                "",
                "controlled={controlled} range={range}: empty picker emitted on Delete/Backspace"
            );
            // Return opens the popup, proving the trigger had focus above.
            app.press_key("enter").unwrap();
            app.see("prev");
            if range {
                app.press("label:2026-10-20").unwrap();
                app.see("10-20*");
                app.press("label:2026-10-22").unwrap();
            } else {
                app.press("label:2026-10-14").unwrap();
            }
            app.closed();
            app.see("Clear");
            let (first_key, second_key, expected_clear) = if range {
                ("delete", "backspace", "-..-")
            } else {
                ("backspace", "delete", "-")
            };
            app.press_key(first_key).unwrap();
            app.wait_for_gone("text:Clear", Duration::from_secs(5))
                .unwrap();
            let after_clear = app.log();
            assert!(
                after_clear.ends_with(&format!("open:false:Select {expected_clear}")),
                "controlled={controlled} range={range}: {after_clear}"
            );
            // Pressing Delete or Backspace again after clearing is a no-op.
            app.press_key(first_key).unwrap();
            app.press_key(second_key).unwrap();
            app.settle();
            assert_eq!(
                app.log(),
                after_clear,
                "controlled={controlled} range={range}: second clear emitted another change"
            );
        }
    }
}

#[test]
fn delete_and_backspace_still_clear_a_partial_range_once() {
    let mut app = start(HarnessProps {
        controlled: true,
        holds_start: true,
        range: true,
        ..props()
    });
    app.press_key("tab").unwrap();
    app.press_key("enter").unwrap();
    app.see("prev");
    app.press("label:2026-10-20").unwrap();
    app.see("10-20*");
    app.press_key("escape").unwrap();
    app.closed();
    app.see("Clear");
    app.press_key("backspace").unwrap();
    app.wait_for_gone("text:Clear", Duration::from_secs(5))
        .unwrap();
    let after_clear = app.log();
    assert_eq!(
        after_clear,
        "open:true:TriggerPress start:2026-10-20..- cancel open:false:Cancel -..-"
    );
    app.press_key("backspace").unwrap();
    app.press_key("delete").unwrap();
    app.settle();
    assert_eq!(app.log(), after_clear);
}

#[test]
fn return_opens_on_the_days_and_escape_closes() {
    let mut app = start(props());
    app.press_key("tab").unwrap();
    app.press_key("enter").unwrap();
    app.see("prev");
    app.see("10-28^");
    // The keyboard is on today's day: the arrows move it.
    app.press_key("right").unwrap();
    app.press_key("enter").unwrap();
    app.closed();
    assert!(app.log().contains("2026-10-29"), "{}", app.log());
    app.press_key("enter").unwrap();
    app.see("prev");
    app.press_key("escape").unwrap();
    app.closed();
    assert!(
        app.log().ends_with("cancel open:false:Cancel"),
        "{}",
        app.log()
    );
}

#[test]
fn on_a_phone_one_tap_on_a_day_picks_it_and_closes_the_sheet() {
    for os in [Os::Ios, Os::Android] {
        let mut app = start_on(os, props());
        app.open();
        app.press("label:2026-10-14").unwrap();
        app.closed();
        assert_eq!(
            app.log(),
            "open:true:TriggerPress 2026-10-14 open:false:Select",
            "{os:?}"
        );
        assert_eq!(app.heard().as_deref(), Some("2026/10/14"), "{os:?}");
    }
    // A range closes on the tap on its second end.
    let mut app = start_on(
        Os::Ios,
        HarnessProps {
            range: true,
            ..props()
        },
    );
    app.open();
    app.press("label:2026-10-20").unwrap();
    app.see("10-20*");
    app.press("label:2026-10-22").unwrap();
    app.closed();
    assert_eq!(
        app.log(),
        "open:true:TriggerPress start:2026-10-20..- 2026-10-20..2026-10-22 open:false:Select"
    );
}

#[test]
fn on_a_phone_with_a_time_one_tap_on_a_day_picks_it_at_its_time_and_closes_the_sheet() {
    for controlled in [false, true] {
        let mut app = start_on(
            Os::Ios,
            HarnessProps {
                controlled,
                time: true,
                ..props()
            },
        );
        app.open();
        app.see("Time");
        app.press("label:2026-10-14").unwrap();
        app.closed();
        assert_eq!(
            app.log(),
            "open:true:TriggerPress 2026-10-14T00:00 open:false:Select"
        );
        // Open again for the time: the field edits the picked day's.
        app.open();
        app.see("10-14*");
        // The keyboard's digits: the hour, then the minute.
        app.type_text("label:Due time, 00:00", "0900").unwrap();
        app.see("seg09");
        assert!(app.log().ends_with(" 2026-10-14T09:00"), "{}", app.log());
        // Another day keeps the time.
        app.press("label:2026-10-15").unwrap();
        app.closed();
        assert!(
            app.log()
                .ends_with("2026-10-14T09:00 2026-10-15T09:00 open:false:Select"),
            "{}",
            app.log()
        );
        assert_eq!(app.heard().as_deref(), Some("2026/10/15 09:00"));
    }
}

#[test]
fn on_a_phone_kept_open_the_sheet_holds_the_header_and_footer_until_apply() {
    let mut app = start_on(
        Os::Ios,
        HarnessProps {
            apply: true,
            time: true,
            ..props()
        },
    );
    app.open();
    app.see("Header");
    app.see("Apply");
    // A tap on a day asks to close the sheet (`select`); kept open, the
    // time is set in it.
    app.press("label:2026-10-14").unwrap();
    app.see("10-14*");
    app.type_text("label:Due time, 00:00", "0900").unwrap();
    app.see("seg09");
    app.press("label:Apply").unwrap();
    app.closed();
    let log = app.log();
    assert!(
        log.starts_with("open:true:TriggerPress 2026-10-14T00:00 ")
            && log.ends_with(" 2026-10-14T09:00 apply")
            && log.matches("open:false").count() == log.matches("open:false:Select").count(),
        "{log}"
    );
    assert_eq!(app.heard().as_deref(), Some("2026/10/14 09:00"));
}

#[test]
fn on_a_phone_the_calendar_spans_the_sheet() {
    let mut app = start_on(Os::Ios, props());
    // The frames and parents of the views the sheet makes.
    #[derive(Default)]
    struct Seen {
        parents: HashMap<NodeId, NodeId>,
        frames: HashMap<NodeId, Bounds<Points>>,
    }
    let seen = Arc::new(Mutex::new(Seen::default()));
    let into = seen.clone();
    app.observe(move |_, batch| {
        let mut seen = into.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::Insert { parent, child, .. } => {
                    seen.parents.insert(*child, *parent);
                }
                MountItem::Frame { id, frame } => {
                    seen.frames.insert(*id, *frame);
                }
                _ => {}
            }
        }
    });
    app.open();
    app.wait(Duration::from_millis(100)).unwrap();
    let day = app
        .screen()
        .press_target("label:2026-10-14")
        .unwrap()
        .expect("the day's view");
    let seen = seen.lock().unwrap();
    // The sheet is as wide as the 800 pt screen, and so is a week: its
    // seven days share it, not their own widths.
    let week = seen.parents[&day];
    assert_eq!(seen.frames[&week].size.width, px(800.0));
    let width = seen.frames[&day].size.width;
    assert!((width.0 - 800.0 / 7.0).abs() <= 1.0, "a day {width:?} wide");
}

/// A date picker with a date chosen, cleanable, its trigger `Deadline` on
/// a band 14 Cells wide, which leaves six Cells free at its end for the
/// terminal's marks, a slot of three each. The band's width is its own (a
/// terminal keeps two Cells at most of a padding, so padding cannot leave
/// six), and the page holds it at that width rather than the window's.
#[component]
fn ClearableDate() -> impl IntoElement {
    view().items_start().child(
        date_picker()
            .accessibility_label("Deadline")
            .default_value(DateTime::Single(Some(
                d(2026, 11, 6).and_hms_opt(0, 0, 0).unwrap(),
            )))
            .cleanable(true)
            .clear_button(text("Clear"))
            .trigger(
                view()
                    .flex_row()
                    .w(px(112.0))
                    .bg(nsh_core::color::rgb(0x333333))
                    .child(text("Deadline")),
            ),
    )
}

#[test]
fn a_terminals_date_picker_shows_its_clear_and_arrow_at_its_band_s_end() {
    let viewport = Size::new(px(390.0), px(844.0));
    let config = EngineConfig {
        viewport,
        environment: Environment {
            window: viewport,
            os: Os::Linux,
            idiom: Idiom::Terminal,
            cell: Some(Size::new(px(8.0), px(16.0))),
            ..Environment::default()
        },
        ..EngineConfig::new(nsh_testing::windowed_root::<ClearableDate>())
    };
    let mut app = Headless::start(config).unwrap();
    // The texts, frames and parents the batches set.
    #[derive(Default)]
    struct Seen {
        texts: HashMap<NodeId, String>,
        frames: HashMap<NodeId, Bounds<Points>>,
        parents: HashMap<NodeId, NodeId>,
    }
    let seen = Arc::new(Mutex::new(Seen::default()));
    let into = seen.clone();
    app.observe(move |_, batch| {
        let mut seen = into.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::Text { id, text, .. } => {
                    seen.texts.insert(*id, text.text.to_string());
                }
                MountItem::Frame { id, frame } => {
                    seen.frames.insert(*id, *frame);
                }
                MountItem::Insert { parent, child, .. } => {
                    seen.parents.insert(*child, *parent);
                }
                _ => {}
            }
        }
    });
    app.first_render().unwrap();
    let seen = seen.lock().unwrap();
    // Where the text `t` starts in the window.
    let at = |t: &str| {
        let (id, _) = seen
            .texts
            .iter()
            .find(|(_, s)| s.as_str() == t)
            .unwrap_or_else(|| panic!("no {t} in {:?}", seen.texts));
        let mut id = *id;
        let (mut x, mut y) = (0.0, 0.0);
        loop {
            if let Some(f) = seen.frames.get(&id) {
                x += f.origin.x.0;
                y += f.origin.y.0;
            }
            match seen.parents.get(&id) {
                Some(parent) => id = *parent,
                None => return (x, y),
            }
        }
    };
    // The terminal's own marks in place of the app's `Clear`, on the
    // band's row: `× ▾`, each the middle of a slot of three Cells, `▾` on
    // the Cell before the band's last (`Deadline` is 8 Cells, the band 14).
    assert!(
        !seen.texts.values().any(|t| t == "Clear"),
        "the terminal's × in place of the app's clear button: {:?}",
        seen.texts
    );
    let (value, clear, arrow) = (at("Deadline"), at("×"), at("▾"));
    // The bounds of each and of the views around them, for a failure.
    let chain = |t: &str| {
        let (id, _) = seen.texts.iter().find(|(_, s)| s.as_str() == t).unwrap();
        let mut id = *id;
        let mut out = format!("{t}:");
        loop {
            out += &format!(" {id:?}={:?}", seen.frames.get(&id));
            match seen.parents.get(&id) {
                Some(parent) => id = *parent,
                None => return out,
            }
        }
    };
    let bounds = format!("{}\n{}\n{}", chain("Deadline"), chain("×"), chain("▾"));
    assert_eq!(clear.1, value.1, "one row: {value:?} {clear:?}");
    assert_eq!(arrow.1, value.1, "one row: {value:?} {arrow:?}");
    assert_eq!(
        arrow.0 - value.0,
        12.0 * 8.0,
        "▾ before the band's last Cell\n{bounds}"
    );
    assert_eq!(
        arrow.0 - clear.0,
        3.0 * 8.0,
        "× three Cells before ▾\n{bounds}"
    );
}

/// A date picker the app describes by its help line.
#[component]
fn DescribedDate() -> impl IntoElement {
    let help = element_ref();
    view()
        .child(
            date_picker()
                .test_id("deadline")
                .accessibility_label("Deadline")
                .accessibility_described_by(help)
                .trigger(view().w(px(112.0)).child(text("Pick a day"))),
        )
        .child(text("Any weekday.").element_ref(&help))
}

#[test]
fn its_help_line_is_read_on_the_trigger() {
    let config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<DescribedDate>())
    };
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    let screen = app.screen();
    assert_eq!(
        screen.accessibility_described_by("role:combobox[Deadline]"),
        Ok(Some(screen.id("text:Any weekday.").unwrap()))
    );
    assert_eq!(
        screen.accessibility_description("role:combobox[Deadline]"),
        Ok(Some("Any weekday.".to_owned()))
    );
    // The trigger takes the focus: the picker around it is not described.
    assert_eq!(screen.accessibility_described_by("id:deadline"), Ok(None));
}

#[test]
fn disabling_an_open_date_picker_closes_it_blocks_selection_and_does_not_reopen() {
    for range in [false, true] {
        let mut app = start(HarnessProps {
            range,
            presets: true,
            log_lifecycle: true,
            ..props()
        });
        let trigger = app.trigger_id();
        app.press_key("tab").unwrap();
        app.press_key("enter").unwrap();
        app.see("10-28^");
        app.see("Today");
        app.log_ends("open");

        // Flipping `disabled` to true while open closes the popup without
        // returning focus to the disabled trigger.
        app.press_key("f10").unwrap();
        app.closed();
        app.log_ends("close");
        assert!(!app.shows("Today"), "range={range}");
        assert!(!app.shows("Last week"), "range={range}");
        assert!(
            !app.sent(trigger, &Command::Focus),
            "range={range}: disabled trigger must not regain focus"
        );
        let trigger_props = app.trigger();
        assert_eq!(trigger_props.accessibility.state.expanded, Some(false));
        assert!(trigger_props.accessibility.state.disabled);

        let log_after_disable = app.log();
        assert!(app.press("role:combobox").is_err(), "range={range}");
        assert!(app.press("label:Today").is_err(), "range={range}");
        app.press_key("right").unwrap();
        app.press_key("enter").unwrap();
        app.press_key("space").unwrap();
        app.press_key("delete").unwrap();
        app.press_key("backspace").unwrap();
        app.wait(Duration::from_millis(100)).unwrap();
        assert_eq!(app.log(), log_after_disable, "range={range}");
        assert!(
            !app.log().contains("2026-10-"),
            "range={range}: {}",
            app.log()
        );
        assert!(
            !app.log().contains("start:"),
            "range={range}: {}",
            app.log()
        );
        assert_eq!(app.heard(), None, "range={range}");

        // Re-enabling must not ghost-reopen an uncontrolled popup.
        app.press_key("f10").unwrap();
        app.wait(Duration::from_millis(100)).unwrap();
        assert!(
            !app.shows("prev"),
            "range={range}: re-enabling does not ghost-reopen"
        );
        assert!(!app.shows("Today"), "range={range}");
        assert_eq!(app.trigger().accessibility.state.expanded, Some(false));
        assert!(!app.trigger().accessibility.state.disabled);
        assert_eq!(app.log(), log_after_disable, "range={range}");

        // Afterwards the picker opens and picks a preset normally.
        app.open();
        app.see("Last week");
        if range {
            app.press("label:Last week").unwrap();
            app.closed();
            assert_eq!(app.heard().as_deref(), Some("2026/10/19 - 2026/10/25"));
        } else {
            app.press("label:Today").unwrap();
            app.closed();
            assert_eq!(app.heard().as_deref(), Some("2026/10/28"));
        }
    }

    // While an exiting popup is still mounted, calendar keys and preset
    // presses cannot mutate the disabled picker or emit Change / ChangeStart.
    for range in [false, true] {
        let mut app = start(HarnessProps {
            range,
            presets: true,
            log_lifecycle: true,
            exit_transition: true,
            ..props()
        });
        app.press_key("tab").unwrap();
        app.press_key("enter").unwrap();
        app.see("10-28^");
        app.see("Today");
        app.log_ends("open");

        app.press_key("f10").unwrap();
        app.run_for(Duration::from_millis(50)).unwrap();
        assert!(
            app.shows("prev"),
            "range={range}: popup stays mounted while exiting"
        );
        let log_mid_exit = app.log();
        assert!(
            app.press("label:Today").is_err(),
            "range={range}: disabled preset takes no press while exiting"
        );
        app.press_key("enter").unwrap();
        app.press_key("space").unwrap();
        app.run_for(Duration::from_millis(50)).unwrap();
        assert_eq!(
            app.log(),
            log_mid_exit,
            "range={range}: disabled calendar must not emit Change/ChangeStart while exiting"
        );

        app.run_for(Duration::from_millis(200)).unwrap();
        app.closed();
        app.log_ends("close");
        assert_eq!(app.heard(), None, "range={range}");
        assert!(
            !app.log().contains("2026-10-"),
            "range={range}: {}",
            app.log()
        );
        assert!(
            !app.log().contains("start:"),
            "range={range}: {}",
            app.log()
        );

        app.press_key("f10").unwrap();
        app.wait(Duration::from_millis(100)).unwrap();
        assert!(!app.shows("prev"), "range={range}");
    }

    // Disabling a focused trigger blurs it and blocks clear and reopen keys.
    let mut app = start(HarnessProps {
        presets: true,
        ..props()
    });
    let trigger = app.trigger_id();
    app.open();
    app.press("label:2026-10-14").unwrap();
    app.closed();
    app.see("Clear");
    app.press_key("tab").unwrap();
    app.press_key("f10").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(app.sent(trigger, &Command::Blur));
    let log_after_disable = app.log();
    assert!(app.press("label:Clear the date").is_err());
    app.press_key("enter").unwrap();
    app.press_key("delete").unwrap();
    app.press_key("backspace").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.log(), log_after_disable);
    assert!(!app.shows("prev"));
    assert!(app.shows("Clear"));
    assert_eq!(app.heard().as_deref(), Some("2026/10/14"));
}

#[test]
fn a_disabled_date_picker_with_default_open_stays_closed_and_blocks_selection() {
    let mut app = start(HarnessProps {
        disabled: true,
        default_open: true,
        presets: true,
        log_lifecycle: true,
        ..props()
    });
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(!app.shows("prev"));
    assert!(!app.shows("Today"));
    assert!(!app.shows("10-28"));
    let trigger = app.trigger();
    assert_eq!(trigger.accessibility.state.expanded, Some(false));
    assert!(trigger.accessibility.state.disabled);
    assert!(app.press("role:combobox").is_err());
    assert!(app.press("label:Today").is_err());

    app.press_key("right").unwrap();
    app.press_key("enter").unwrap();
    app.press_key("space").unwrap();
    app.press_key("delete").unwrap();
    app.press_key("backspace").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.log(), "");
    assert_eq!(app.heard(), None);

    // Enabling later must not ghost-open a `default_open` popup that was
    // suppressed while disabled.
    app.press_key("f10").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(!app.shows("prev"));
    assert!(!app.shows("Today"));
    assert_eq!(app.trigger().accessibility.state.expanded, Some(false));
    assert!(!app.trigger().accessibility.state.disabled);
    assert_eq!(app.log(), "");

    app.open();
    app.see("Today");
    app.press("label:Today").unwrap();
    app.closed();
    assert_eq!(app.heard().as_deref(), Some("2026/10/28"));
}

#[test]
fn a_controlled_open_date_picker_hides_and_blocks_selection_while_disabled() {
    // Disabling while controlled `open` is true hides the popup and blocks
    // selection; re-enabling while `open` is still true shows it cleanly.
    let mut app = start(HarnessProps {
        controlled_open: true,
        presets: true,
        log_lifecycle: true,
        ..props()
    });
    let trigger = app.trigger_id();
    app.press_key("tab").unwrap();
    app.press_key("enter").unwrap();
    app.see("10-28^");
    app.see("Today");
    app.log_ends("open");

    app.press_key("f10").unwrap();
    app.closed();
    app.log_ends("close");
    assert!(!app.shows("Today"));
    assert!(!app.sent(trigger, &Command::Focus));
    let trigger_props = app.trigger();
    assert_eq!(trigger_props.accessibility.state.expanded, Some(false));
    assert!(trigger_props.accessibility.state.disabled);

    let log_after_disable = app.log();
    assert!(app.press("role:combobox").is_err());
    assert!(app.press("label:Today").is_err());
    app.press_key("right").unwrap();
    app.press_key("enter").unwrap();
    app.press_key("space").unwrap();
    app.press_key("tab").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.log(), log_after_disable);
    assert!(!app.shows("prev"));
    assert_eq!(app.heard(), None);

    app.press_key("f10").unwrap();
    app.see("prev");
    app.see("Today");
    app.log_ends("open");
    assert_eq!(app.trigger().accessibility.state.expanded, Some(true));
    assert!(!app.trigger().accessibility.state.disabled);
    app.press("label:Today").unwrap();
    app.closed();
    app.log_ends("2026-10-28 open:false:Select close");
    assert_eq!(app.heard().as_deref(), Some("2026/10/28"));

    // Setting controlled `open = true` while already disabled stays hidden
    // and blocks selection until re-enabled.
    let mut app = start(HarnessProps {
        controlled_open: true,
        disabled: true,
        presets: true,
        log_lifecycle: true,
        ..props()
    });
    app.press_key("f12").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(!app.shows("prev"));
    assert!(!app.shows("Today"));
    assert_eq!(app.trigger().accessibility.state.expanded, Some(false));
    assert!(app.trigger().accessibility.state.disabled);

    app.press_key("right").unwrap();
    app.press_key("enter").unwrap();
    app.press_key("space").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(app.log(), "");
    assert_eq!(app.heard(), None);

    app.press_key("f10").unwrap();
    app.see("prev");
    app.see("10-28^");
    app.log_ends("open");
    app.press_key("right").unwrap();
    app.press_key("enter").unwrap();
    app.closed();
    assert_eq!(app.heard().as_deref(), Some("2026/10/29"));
}

#[test]
fn a_controlled_date_picker_keeps_its_selected_day_when_on_change_rejects_a_pick() {
    // With `timePrecision` on desktop, picking a day leaves the popup open;
    // when the controlled `onChange` rejects the pick, the open calendar stays
    // on the controlled value instead of highlighting the rejected day.
    let initial = DateTime::Single(Some(d(2026, 10, 14).and_hms_opt(9, 30, 0).unwrap()));
    let mut app = start(HarnessProps {
        controlled: true,
        initial,
        reject_change: true,
        time: true,
        ..props()
    });
    app.press("id:trigger").unwrap();
    app.see("10-14*^");
    app.press("label:2026-10-20").unwrap();
    app.log_ends("2026-10-20T09:30");
    app.see("10-14*");
    app.see("10-20");
    assert_eq!(app.heard().as_deref(), Some("2026/10/14 09:30"));
}
