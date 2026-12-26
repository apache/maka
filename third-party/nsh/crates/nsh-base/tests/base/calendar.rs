//! `Calendar`: a press picks a day (a range from two), the value the app's
//! or the calendar's own; Previous / Next turn the month; the toggles show
//! the months and years to pick from; disabled dates take no press; the
//! days are one stop of Tab whose arrows move the keyboard (Left and Right
//! traded in a right-to-left layout, where the weeks run from the right);
//! a half range previews the range a pick makes up to the day the mouse or
//! the keyboard is on, and its start is reported, to keep as the app's
//! value (which a value the app sets next replaces); several months show
//! side by side from the week's first day; the items' states are their
//! classes (`selected:`, `data-range-*:`, `focus:`), never `renderItem`'s:
//! the keys, the mouse, a pick and the focus draw nothing again, a turn of
//! the months draws the days it brings once each and makes no views of the
//! calendar's. Today is 2026-10-28 (the engine's manual clock).

use std::{
    collections::{BTreeSet, HashMap},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime},
};

use chrono::{Datelike, Days, Months, NaiveDate};
use nsh_base::{
    CalendarEntry, CalendarItemKind, CalendarMonth, Date, Matcher, YearRange, calendar,
};
use nsh_core::{
    AccessibilityRole, MountItem, NodeId, Size, ViewStyle, element::Root, platform::Os, prelude::*,
    time::Clock,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    value: Date,
    controlled: bool,
    range: bool,
    months: u32,
    first_day: u32,
    weekends_disabled: bool,
    /// Controlled, the app sets `value` to a range's start too.
    holds_start: bool,
    /// Controlled, `on_change` records the pick without updating `value`.
    reject_change: bool,
    /// The years the year view pages through, else the default.
    years: Option<YearRange>,
    /// The month to show at first without a value, else today's.
    month: Option<CalendarMonth>,
}

fn props() -> HarnessProps {
    HarnessProps {
        value: Date::Single(None),
        controlled: false,
        range: false,
        months: 1,
        first_day: 0,
        weekends_disabled: false,
        holds_start: false,
        reject_change: false,
        years: None,
        month: None,
    }
}

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn show(v: &Date) -> String {
    let f = |d: Option<NaiveDate>| d.map(|d| d.to_string()).unwrap_or("-".into());
    match v {
        Date::Single(a) => f(*a),
        Date::Range(a, b) => format!("{}..{}", f(*a), f(*b)),
    }
}

/// An item as `renderItem` draws it here: what it is, its number, `@`
/// today and `°` a day of the months around.
fn item(e: &CalendarEntry) -> String {
    let kind = match e.kind {
        CalendarItemKind::Previous => "prev".to_owned(),
        CalendarItemKind::Next => "next".to_owned(),
        CalendarItemKind::MonthToggle => format!("M{}/{}", e.value, e.year),
        CalendarItemKind::YearToggle => format!("Y{}", e.value),
        CalendarItemKind::Weekday => format!("w{}", e.value),
        CalendarItemKind::Day => format!("{}-{}", e.month, e.value),
        CalendarItemKind::Month => format!("m{}", e.value),
        CalendarItemKind::Year => format!("y{}", e.value),
    };
    let today = if e.today { "@" } else { "" };
    let outside = if e.outside { "°" } else { "" };
    format!("{kind}{today}{outside}")
}

/// The classes the items show their states with, read back from their
/// styles ([`marks`]): `focus:` at half opacity, the range's start, end
/// and middle as a left, right and top border, today as a bottom one, a
/// half range's preview's start, end and middle as a top left, bottom
/// right and top right corner, a day of the months around in a background
/// color.
const ITEM_CLASS: &str = "focus:opacity-50 data-range-start:border-l data-range-end:border-r \
                          data-range-middle:border-t data-today:border-b \
                          data-range-preview-start:rounded-tl-[1px] \
                          data-range-preview-end:rounded-br-[1px] \
                          data-range-preview-middle:rounded-tr-[1px] \
                          data-outside:bg-[#010101]";

#[component]
fn Harness(props: HarnessProps) -> impl IntoElement {
    let initial = props.value;
    let value = signal(initial);
    let log = signal(Vec::<String>::new());
    let started = signal(Vec::<String>::new());
    let controlled = props.controlled;
    let holds_start = props.holds_start;
    let reject_change = props.reject_change;
    let mut el = calendar()
        .range(props.range)
        .number_of_months(props.months)
        .first_day_of_week(props.first_day)
        .previous_accessibility_label("Previous month")
        .next_accessibility_label("Next month")
        .item_class(ITEM_CLASS)
        .render_item(|e: &CalendarEntry| text(item(e)))
        .on_change(move |v: &Date| {
            log.update(|l| l.push(show(v)));
            if controlled && !reject_change {
                value.set(*v);
            }
        })
        .on_change_start(move |v: &Date| {
            started.update(|l| l.push(show(v)));
            if controlled && holds_start {
                value.set(*v);
            }
        });
    if props.weekends_disabled {
        el = el.disabled_matcher(Matcher::DayOfWeek(vec![0, 6]));
    }
    if let Some(years) = props.years {
        el = el.year_range(years);
    }
    if let Some(month) = props.month {
        el = el.default_month(month);
    }
    if props.controlled {
        el = el.value(move || value.get());
    } else {
        el = el.default_value(value.get_untracked());
    }
    view()
        .child(el)
        .child(text(move || format!("Log: {}", log.get().join(" "))))
        .child(text(move || {
            format!("Started: {}", started.get().join(" "))
        }))
        // The app's own control that sets the value back (a Cancel).
        .child(
            view()
                .role(AccessibilityRole::Button)
                .label("Reset")
                .on_press(move || value.set(initial))
                .child(text("Reset")),
        )
}

/// What the batches mounted: the texts, the views' parents, the items'
/// accessibility (selected, disabled) and their styles.
#[derive(Default)]
struct Seen {
    texts: HashMap<NodeId, String>,
    parents: HashMap<NodeId, NodeId>,
    /// The items (buttons and labels): selected, disabled.
    items: HashMap<NodeId, (bool, bool)>,
    /// Every view with a role: its role, disabled.
    roles: HashMap<NodeId, (AccessibilityRole, bool)>,
    styles: HashMap<NodeId, ViewStyle>,
    focusable: HashMap<NodeId, Option<bool>>,
    /// When set, tracks whether any mounted batch leaves no day cell focusable.
    watch_day_stop: bool,
    lost_day_stop: bool,
}

impl Seen {
    fn apply(&mut self, item: &MountItem) {
        match item {
            MountItem::Text { id, text, .. } => {
                self.texts.insert(*id, text.text.to_string());
            }
            MountItem::Insert { parent, child, .. } => {
                self.parents.insert(*child, *parent);
            }
            MountItem::Delete { id } => {
                self.texts.remove(id);
                self.parents.remove(id);
                self.items.remove(id);
                self.roles.remove(id);
                self.styles.remove(id);
                self.focusable.remove(id);
            }
            MountItem::ViewProps { id, props } => {
                self.focusable.insert(*id, props.focusable);
                let a = &props.accessibility;
                if a.role != AccessibilityRole::default() {
                    self.roles.insert(*id, (a.role, a.state.disabled));
                }
                // The items: the buttons, and the labels (the weekdays,
                // the months' titles).
                if matches!(
                    a.role,
                    AccessibilityRole::Button
                        | AccessibilityRole::ColumnHeader
                        | AccessibilityRole::Header
                ) {
                    self.items.insert(*id, (a.state.selected, a.state.disabled));
                }
            }
            MountItem::ViewStyle { id, style } => {
                self.styles.insert(*id, (**style).clone());
            }
            _ => {}
        }
    }

    /// The role and disabled state of the nearest view with a role around
    /// each text `text`.
    fn roles(&self, text: &str) -> Vec<(AccessibilityRole, bool)> {
        self.texts
            .iter()
            .filter(|(_, t)| *t == text)
            .filter_map(|(id, _)| {
                let mut at = *id;
                while !self.roles.contains_key(&at) {
                    at = *self.parents.get(&at)?;
                }
                Some(self.roles[&at])
            })
            .collect()
    }

    /// The state marks of each item showing `text` (by its drawing):
    /// `*` selected, `[` a range's start, `]` its end, `~` its middle, `(`
    /// a half range's preview's start, `)` its end, `=` its middle, `!`
    /// disabled (a day), `^` the keyboard's.
    fn marks(&self, text: &str) -> Vec<String> {
        self.texts
            .iter()
            .filter(|(_, t)| *t == text)
            .filter_map(|(id, _)| {
                let mut at = *id;
                while !self.items.contains_key(&at) {
                    at = *self.parents.get(&at)?;
                }
                Some(at)
            })
            .map(|at| {
                let (selected, disabled) = self.items[&at];
                let style = self.styles.get(&at).cloned().unwrap_or_default();
                let w = style.borders.widths;
                let corner = |c: Option<Points>| c.is_some_and(|c| c.0 > 0.0);
                let r = style.corner_radius;
                [
                    (selected, '*'),
                    (w.left.0 > 0.0, '['),
                    (w.right.0 > 0.0, ']'),
                    (w.top.0 > 0.0, '~'),
                    (corner(r.top_left), '('),
                    (corner(r.bottom_right), ')'),
                    (corner(r.top_right), '='),
                    (disabled && text.contains('-'), '!'),
                    (style.opacity < 1.0 && style.opacity > 0.0, '^'),
                ]
                .iter()
                .filter(|(on, _)| *on)
                .map(|(_, c)| *c)
                .collect()
            })
            .collect()
    }

    /// Shown own-month day labels currently marked as a Tab stop (`focusable == Some(true)`).
    fn focusable_days(&self) -> Vec<String> {
        let mut days: Vec<String> = self
            .texts
            .iter()
            .filter(|(_, t)| t.contains('-') && !t.ends_with('°'))
            .filter_map(|(id, t)| {
                let mut at = *id;
                while !self.items.contains_key(&at) {
                    at = *self.parents.get(&at)?;
                }
                (self.focusable.get(&at).copied().flatten() == Some(true)).then(|| t.clone())
            })
            .collect();
        days.sort();
        days
    }
}

/// The app and what its batches mounted.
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

/// On a Mac (a pointer, Tab stops at pressables), at noon UTC on
/// 2026-10-28.
fn start(props: HarnessProps) -> App {
    let mut app = launch(nsh_testing::windowed_root_with::<Harness>(move || {
        props.clone()
    }));
    app.wait_for("text:prev").unwrap();
    app
}

/// `root` on a Mac at noon UTC on 2026-10-28, rendered, what it mounts
/// seen.
fn launch(root: Root) -> App {
    launch_in(root, false)
}

/// [`launch`] in a right-to-left layout with `rtl`.
fn launch_in(root: Root, rtl: bool) -> App {
    let mut app = launch_headless(root, rtl);
    let seen = Arc::new(Mutex::new(Seen::default()));
    let into = seen.clone();
    app.observe(move |_, batch| {
        let mut seen = into.lock().unwrap();
        for item in &batch.items {
            seen.apply(item);
        }
        if seen.watch_day_stop && seen.focusable_days().is_empty() {
            seen.lost_day_stop = true;
        }
    });
    app.first_render().unwrap();
    App { app, seen }
}

/// `root` on a Mac at noon UTC on 2026-10-28, not rendered yet, in a
/// right-to-left layout with `rtl`.
fn launch_headless(root: Root, rtl: bool) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(844.0)),
        ..EngineConfig::new(root)
    };
    config.environment.os = Os::MacOs;
    config.environment.rtl = rtl;
    config.clock = Clock::manual(SystemTime::UNIX_EPOCH + Duration::from_secs(1_793_188_800));
    Headless::start(config).expect("the engine starts")
}

fn log(app: &Headless) -> String {
    app.screen()
        .texts()
        .into_iter()
        .find_map(|t| t.strip_prefix("Log: ").map(str::to_owned))
        .unwrap_or_default()
}

/// The range starts `onChangeStart` reported, in order.
fn started(app: &Headless) -> String {
    app.screen()
        .texts()
        .into_iter()
        .find_map(|t| t.strip_prefix("Started: ").map(str::to_owned))
        .unwrap_or_default()
}

/// Waits until an item shows `spec`: its drawing ([`item`]), then the
/// marks of its states ([`Seen::marks`]), those and no others.
fn see(app: &mut App, spec: &str) {
    let text = spec.trim_end_matches(['*', '[', ']', '~', '(', ')', '=', '!', '^']);
    let marks = &spec[text.len()..];
    let seen = app.seen.clone();
    let found = app.app.wait_until(
        &format!("an item showing `{spec}`"),
        Duration::from_secs(5),
        |s| s.shows(text) && seen.lock().unwrap().marks(text).iter().any(|m| m == marks),
    );
    if let Err(e) = found {
        let marks = app.seen.lock().unwrap().marks(text);
        panic!(
            "{e}; `{text}` marked {marks:?}; shown: {:?}",
            app.screen().texts()
        );
    }
}

#[test]
fn a_press_picks_a_day_and_the_header_turns_the_month() {
    for controlled in [false, true] {
        let mut app = start(HarnessProps {
            controlled,
            ..props()
        });
        // Today's month, today marked.
        see(&mut app, "M10/2026");
        see(&mut app, "10-28@");
        // The days of the months around, marked.
        see(&mut app, "10-27°");
        app.press("label:2026-10-14").unwrap();
        see(&mut app, "10-14*");
        assert_eq!(log(&app), "2026-10-14");
        app.press("label:Next month").unwrap();
        see(&mut app, "M11/2026");
        see(&mut app, "11-30");
        // A day of the month after belongs to it: picking it turns there.
        app.press("label:2026-12-01").unwrap();
        see(&mut app, "M12/2026");
        see(&mut app, "12-1*");
        app.press("label:Previous month").unwrap();
        app.press("label:Previous month").unwrap();
        see(&mut app, "M10/2026");
        assert_eq!(log(&app), "2026-10-14 2026-12-01");
        assert_eq!(started(&app), "", "one date has no start");
    }
}

#[test]
fn a_value_the_app_sets_shows_its_month() {
    let mut app = start(HarnessProps {
        value: d(2027, 3, 9).into(),
        controlled: true,
        ..props()
    });
    see(&mut app, "M3/2027");
    see(&mut app, "3-9*");
    assert_eq!(log(&app), "", "the app's value is not reported");
}

#[test]
fn a_calendar_without_a_value_starts_on_its_default_month() {
    // An event some months away: its month shows, not today's (2026-10).
    let mut app = start(HarnessProps {
        month: Some(d(2027, 3, 20).into()),
        ..props()
    });
    see(&mut app, "M3/2027");
    // It is where the calendar starts, not a value: no day is selected,
    // nothing is reported, and the header turns from there.
    see(&mut app, "3-20");
    assert_eq!(log(&app), "");
    app.press("label:Next month").unwrap();
    see(&mut app, "M4/2027");
    app.press("label:2027-04-02").unwrap();
    see(&mut app, "4-2*");
    assert_eq!(log(&app), "2027-04-02");
}

#[test]
fn a_value_comes_before_the_default_month() {
    for controlled in [false, true] {
        let mut app = start(HarnessProps {
            value: d(2026, 12, 17).into(),
            controlled,
            month: Some(d(2027, 3, 1).into()),
            ..props()
        });
        see(&mut app, "M12/2026");
        see(&mut app, "12-17*");
    }
}

#[test]
fn a_range_takes_two_presses_and_reports_once_complete() {
    for controlled in [false, true] {
        let mut app = start(HarnessProps {
            value: Date::Range(None, None),
            controlled,
            range: true,
            ..props()
        });
        app.press("label:2026-10-20").unwrap();
        // Half a range: its start, selected, no range marked yet; no
        // value, its start reported apart.
        see(&mut app, "10-20*");
        assert_eq!(log(&app), "", "half a range is no value");
        assert_eq!(started(&app), "2026-10-20..-");
        app.press("label:2026-10-23").unwrap();
        // Every day of the range is selected (React Aria's), its ends and
        // the days between marked (shadcn's `data-range-*`).
        see(&mut app, "10-23*]");
        see(&mut app, "10-21*~");
        see(&mut app, "10-20*[");
        see(&mut app, "10-19");
        assert_eq!(log(&app), "2026-10-20..2026-10-23");
        // A third press starts again.
        app.press("label:2026-10-05").unwrap();
        see(&mut app, "10-5*");
        see(&mut app, "10-21");
        assert_eq!(log(&app), "2026-10-20..2026-10-23");
        assert_eq!(started(&app), "2026-10-20..- 2026-10-05..-");
        // A day before the start starts it again there.
        app.press("label:2026-10-02").unwrap();
        see(&mut app, "10-2*");
        see(&mut app, "10-5");
        assert_eq!(started(&app), "2026-10-20..- 2026-10-05..- 2026-10-02..-");
        assert_eq!(log(&app), "2026-10-20..2026-10-23");
    }
}

#[test]
fn the_keys_report_a_range_start_as_a_press_does() {
    for controlled in [false, true] {
        let mut app = start(HarnessProps {
            value: Date::Range(None, None),
            controlled,
            range: true,
            ..props()
        });
        // Previous, the toggles, Next, then the days on today.
        for _ in 0..5 {
            app.press_key("tab").unwrap();
        }
        see(&mut app, "10-28@^");
        // The start, previewed to itself (the keyboard's day).
        app.press_key("space").unwrap();
        see(&mut app, "10-28@*()^");
        assert_eq!(started(&app), "2026-10-28..-");
        assert_eq!(log(&app), "");
        app.press_key("right").unwrap();
        app.press_key("enter").unwrap();
        see(&mut app, "10-29*]^");
        assert_eq!(log(&app), "2026-10-28..2026-10-29");
        // Return on a complete range starts the next one.
        app.press_key("left").unwrap();
        app.press_key("left").unwrap();
        app.press_key("enter").unwrap();
        see(&mut app, "10-27*()^");
        assert_eq!(started(&app), "2026-10-28..- 2026-10-27..-");
        assert_eq!(log(&app), "2026-10-28..2026-10-29");
    }
}

#[test]
fn an_app_that_keeps_a_range_start_as_its_value_replaces_it_with_the_next() {
    let mut app = start(HarnessProps {
        value: (d(2026, 10, 5), d(2026, 10, 7)).into(),
        controlled: true,
        range: true,
        holds_start: true,
        ..props()
    });
    see(&mut app, "10-6*~");
    // The app keeps the start as its value (`[start, null]`).
    app.press("label:2026-10-20").unwrap();
    see(&mut app, "10-20*");
    see(&mut app, "10-6");
    assert_eq!(started(&app), "2026-10-20..-");
    // The app's Cancel sets the range before back: the start is gone.
    app.press("label:Reset").unwrap();
    see(&mut app, "10-6*~");
    see(&mut app, "10-20");
    // So the next press starts a range again, not ends that one.
    app.press("label:2026-10-21").unwrap();
    see(&mut app, "10-21*");
    see(&mut app, "10-6");
    assert_eq!(started(&app), "2026-10-20..- 2026-10-21..-");
    app.press("label:2026-10-23").unwrap();
    see(&mut app, "10-22*~");
    assert_eq!(log(&app), "2026-10-21..2026-10-23");
}

#[test]
fn a_half_range_previews_to_the_day_the_mouse_or_the_keyboard_is_on() {
    for controlled in [false, true] {
        let mut app = start(HarnessProps {
            value: Date::Range(None, None),
            controlled,
            range: true,
            weekends_disabled: true,
            ..props()
        });
        // Nothing to preview before a range starts.
        app.hover("label:2026-10-22").unwrap();
        app.press("label:2026-10-20").unwrap();
        // The mouse over a later day: the days from the start to it are
        // the range a press there makes, previewed, and not selected.
        app.hover("label:2026-10-23").unwrap();
        see(&mut app, "10-20*(");
        see(&mut app, "10-21=");
        see(&mut app, "10-22=");
        see(&mut app, "10-23)");
        see(&mut app, "10-26");
        // A disabled day takes no press: the preview stays where it was.
        // 2026-10-24 is a Saturday.
        app.hover("label:2026-10-24").unwrap();
        see(&mut app, "10-24!");
        see(&mut app, "10-23)");
        // Before the start a press starts again: no range to preview.
        app.hover("label:2026-10-16").unwrap();
        see(&mut app, "10-20*");
        see(&mut app, "10-21");
        // On the start: a range of one day, both ends.
        app.hover("label:2026-10-20").unwrap();
        see(&mut app, "10-20*()");
        // The keyboard's day, once it moves, wins over the mouse's.
        app.hover("label:2026-10-27").unwrap();
        see(&mut app, "10-27)");
        for _ in 0..5 {
            app.press_key("tab").unwrap();
        }
        see(&mut app, "10-20*()^");
        see(&mut app, "10-27");
        app.press_key("right").unwrap();
        see(&mut app, "10-21)^");
        see(&mut app, "10-20*(");
        // The mouse moving over the days again takes the preview, which
        // stays where it was left when the mouse leaves them.
        app.hover("label:2026-10-23").unwrap();
        see(&mut app, "10-23)");
        see(&mut app, "10-21=^");
        app.hover("label:Next month").unwrap();
        see(&mut app, "M10/2026");
        see(&mut app, "10-23)");
        // The keyboard moving takes it back.
        app.press_key("right").unwrap();
        see(&mut app, "10-22)^");
        see(&mut app, "10-23");
        assert_eq!(log(&app), "", "half a range is not reported");
        // The second pick ends the range: marked, the preview gone.
        app.press_key("enter").unwrap();
        see(&mut app, "10-22*]^");
        see(&mut app, "10-21*~");
        see(&mut app, "10-20*[");
        assert_eq!(log(&app), "2026-10-20..2026-10-22");
        // A complete range previews nothing.
        app.hover("label:2026-10-23").unwrap();
        see(&mut app, "10-23");
    }
}

#[test]
fn disabled_dates_take_no_press() {
    for range in [false, true] {
        let mut app = start(HarnessProps {
            value: if range {
                Date::Range(None, None)
            } else {
                Date::Single(None)
            },
            range,
            weekends_disabled: true,
            ..props()
        });
        // 2026-10-24 is a Saturday.
        see(&mut app, "10-24!");
        assert!(app.press("label:2026-10-24").is_err(), "it takes no press");
        assert_eq!(started(&app), "", "a disabled day starts no range");
        app.press("label:2026-10-23").unwrap();
        see(&mut app, "10-23*");
        if range {
            assert_eq!(log(&app), "");
            assert_eq!(started(&app), "2026-10-23..-");
        } else {
            assert_eq!(log(&app), "2026-10-23");
        }
    }
}

#[test]
fn the_toggles_pick_a_month_and_a_year() {
    let mut app = start(props());
    app.press("text:M10/2026").unwrap();
    see(&mut app, "m10*");
    see(&mut app, "m1");
    app.press("text:m3").unwrap();
    see(&mut app, "M3/2026");
    see(&mut app, "3-31");
    app.press("text:Y2026").unwrap();
    see(&mut app, "y2026*");
    // The page of twenty years with 2026: 2016 to 2035 from 1976.
    see(&mut app, "y2016");
    see(&mut app, "y2035");
    assert!(!app.shows("y2036"));
    app.press("label:Next month").unwrap();
    see(&mut app, "y2036");
    app.press("text:y2040").unwrap();
    see(&mut app, "M3/2040");
}

#[test]
fn a_month_picked_with_the_keyboard_hands_the_focus_to_the_days() {
    let mut app = start(HarnessProps {
        value: d(2026, 10, 30).into(),
        ..props()
    });
    app.press("text:M10/2026").unwrap();
    see(&mut app, "m10*");
    // The toggles (Previous and Next take no press in the month view), then
    // the months, one stop on the shown month (the press left the focus
    // before the toggles).
    for _ in 0..3 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "m10*^");
    // The arrows move the keyboard a month or a row, Home and End to the
    // row's ends; a move past the months goes nowhere.
    app.press_key("left").unwrap();
    see(&mut app, "m9^");
    see(&mut app, "m10*");
    app.press_key("up").unwrap();
    see(&mut app, "m6^");
    app.press_key("home").unwrap();
    see(&mut app, "m4^");
    app.press_key("up").unwrap();
    app.press_key("up").unwrap();
    see(&mut app, "m1^");
    app.press_key("end").unwrap();
    see(&mut app, "m3^");
    app.press_key("space").unwrap();
    see(&mut app, "M3/2026");
    // The days' stop has the keyboard: the arrows move it.
    see(&mut app, "3-1^");
    app.press_key("right").unwrap();
    see(&mut app, "3-2^");
}

#[test]
fn the_months_are_one_stop_of_tab() {
    let mut app = start(HarnessProps {
        value: d(2026, 10, 30).into(),
        ..props()
    });
    app.press("text:M10/2026").unwrap();
    // The toggles, then the months.
    for _ in 0..3 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "m10*^");
    // Past the last row: nowhere.
    app.press_key("down").unwrap();
    see(&mut app, "m10*^");
    app.press_key("up").unwrap();
    see(&mut app, "m7^");
    // Tab leaves the months, which forget where the keyboard was: back,
    // the stop is on the shown month again.
    app.press_key("tab").unwrap();
    see(&mut app, "m7");
    see(&mut app, "m10*");
    app.press_key("shift+tab").unwrap();
    see(&mut app, "m10*^");
    // Return picks.
    app.press_key("right").unwrap();
    app.press_key("enter").unwrap();
    see(&mut app, "M11/2026");
    see(&mut app, "11-1^");
    assert_eq!(log(&app), "", "a month is no value");
}

#[test]
fn the_years_are_one_stop_whose_keys_turn_the_pages() {
    let mut app = start(HarnessProps {
        value: d(2026, 10, 30).into(),
        ..props()
    });
    app.press("text:Y2026").unwrap();
    see(&mut app, "y2026*");
    // Previous, the toggles, Next, then the years on the shown one.
    for _ in 0..5 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "y2026*^");
    app.press_key("right").unwrap();
    see(&mut app, "y2027^");
    // Rows of five, 2016 to 2035.
    app.press_key("down").unwrap();
    see(&mut app, "y2032^");
    app.press_key("home").unwrap();
    see(&mut app, "y2031^");
    app.press_key("end").unwrap();
    see(&mut app, "y2035^");
    // Past the page: the next one shows.
    app.press_key("right").unwrap();
    see(&mut app, "y2036^");
    assert!(!app.shows("y2035"));
    app.press_key("left").unwrap();
    see(&mut app, "y2035^");
    see(&mut app, "y2016");
    // A page of twenty years.
    app.press_key("pagedown").unwrap();
    see(&mut app, "y2055^");
    app.press_key("pageup").unwrap();
    app.press_key("pageup").unwrap();
    see(&mut app, "y2015^");
    see(&mut app, "y1996");
    // Not past the range (1976 to 2075, 50 years around today).
    for _ in 0..3 {
        app.press_key("pageup").unwrap();
    }
    see(&mut app, "y1976^");
    app.press_key("left").unwrap();
    see(&mut app, "y1976^");
    app.press_key("enter").unwrap();
    see(&mut app, "M10/1976");
    see(&mut app, "10-1^");
    assert_eq!(log(&app), "", "a year is no value");
}

#[test]
fn a_month_picked_with_the_keyboard_takes_the_months_keys_away() {
    let mut app = start(HarnessProps {
        value: d(2026, 10, 30).into(),
        ..props()
    });
    app.press("text:M10/2026").unwrap();
    // The toggles, then the months.
    for _ in 0..3 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "m10*^");
    app.press_key("left").unwrap();
    see(&mut app, "m9^");
    app.press_key("space").unwrap();
    see(&mut app, "M9/2026");
    see(&mut app, "9-1^");
    // The months went with their view, and their keys with them: Next's
    // Space turns the month, picking none (a month 9 of the shown year,
    // read as a year, was year 9).
    app.press_key("shift+tab").unwrap();
    see(&mut app, "next^");
    app.press_key("space").unwrap();
    assert!(!app.shows("M9/9"), "the months' Space picked over Next's");
    see(&mut app, "M10/2026");
}

#[test]
fn leaving_the_day_view_takes_the_days_keys_away() {
    let mut app = start(HarnessProps {
        value: d(2026, 10, 31).into(),
        ..props()
    });
    // Previous, the toggles, Next, then the selected day (2026-10-31).
    for _ in 0..5 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "10-31*^");
    // Activate the month toggle without moving focus off the day cell first
    // (as a macOS click or assistive-technology `AXPress` does): the days are
    // torn down without firing `on_blur`, and their keys must unbind with them.
    let month_toggle = app.screen().press_target("text:M10/2026").unwrap().unwrap();
    app.engine()
        .control()
        .dispatch_event(month_toggle, EventKind::Press, EventPayload::None);
    see(&mut app, "m10*");
    app.press_key("space").unwrap();
    app.press_key("right").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    assert_eq!(log(&app), "", "the days' Space picked a hidden day");
    see(&mut app, "M10/2026*");
    see(&mut app, "m10*");
    // Same when entering the year view from a focused day.
    app.press("text:M10/2026").unwrap();
    see(&mut app, "10-31*");
    for _ in 0..5 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "10-31*^");
    let year_toggle = app.screen().press_target("text:Y2026").unwrap().unwrap();
    app.engine()
        .control()
        .dispatch_event(year_toggle, EventKind::Press, EventPayload::None);
    see(&mut app, "y2026*");
    app.press_key("enter").unwrap();
    app.press_key("right").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    assert_eq!(log(&app), "", "the days' Enter picked a hidden day");
    see(&mut app, "M10/2026");
    see(&mut app, "y2026*");
}

#[test]
fn a_year_picked_with_the_keyboard_leaves_the_months_their_stop() {
    let mut app = start(HarnessProps {
        value: d(2026, 10, 30).into(),
        ..props()
    });
    app.press("text:Y2026").unwrap();
    // Previous, the toggles, Next, then the years.
    for _ in 0..5 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "y2026*^");
    app.press_key("right").unwrap();
    see(&mut app, "y2027^");
    app.press_key("enter").unwrap();
    see(&mut app, "M10/2027");
    see(&mut app, "10-1^");
    // The month view by the mouse: the years' keyboard went with their
    // view, and the stop is on the shown month, which Tab reaches.
    app.press("text:M10/2027").unwrap();
    see(&mut app, "m10*");
    let seen = app.seen.clone();
    let reached = (0..8).any(|_| {
        app.press_key("tab").unwrap();
        app.app
            .wait_until("a month with the focus", Duration::from_millis(300), |_| {
                let seen = seen.lock().unwrap();
                (1..=12).any(|m| seen.marks(&format!("m{m}")).iter().any(|k| k.contains('^')))
            })
            .is_ok()
    });
    assert!(reached, "no Tab reached the months");
    see(&mut app, "m10*^");
}

#[test]
fn a_move_onto_a_short_last_page_of_years_keeps_the_focus() {
    let mut app = start(HarnessProps {
        value: d(2019, 6, 15).into(),
        years: Some(YearRange::new(2000, 2030)),
        ..props()
    });
    app.press("text:Y2019").unwrap();
    // The toggles, Next, then the years (Previous goes nowhere on the
    // range's first page).
    for _ in 0..4 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "y2019*^");
    // Past the page of 2000 to 2019: the last page, ten years, takes the
    // focus on its first while the place the focus left goes.
    app.press_key("right").unwrap();
    see(&mut app, "y2020^");
    see(&mut app, "y2029");
    assert!(!app.shows("y2019"));
    app.press_key("left").unwrap();
    see(&mut app, "y2019*^");
    app.press_key("right").unwrap();
    app.press_key("enter").unwrap();
    see(&mut app, "M6/2020");
    see(&mut app, "6-1^");
}

#[test]
fn right_to_left_left_is_the_next_month() {
    let mut app = launch_in(
        nsh_testing::windowed_root_with::<Harness>(|| HarnessProps {
            value: d(2026, 10, 30).into(),
            ..props()
        }),
        true,
    );
    app.wait_for("text:prev").unwrap();
    app.press("text:M10/2026").unwrap();
    for _ in 0..3 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "m10*^");
    app.press_key("left").unwrap();
    see(&mut app, "m11^");
    app.press_key("right").unwrap();
    app.press_key("right").unwrap();
    see(&mut app, "m9^");
}

#[test]
fn the_days_are_one_stop_whose_arrows_move_the_keyboard() {
    let mut app = start(HarnessProps {
        value: d(2026, 10, 30).into(),
        ..props()
    });
    // Previous, the toggles and Next come first; then the selected day.
    for _ in 0..5 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "10-30*^");
    app.press_key("right").unwrap();
    see(&mut app, "10-31^");
    // Past the month: the next one shows.
    app.press_key("right").unwrap();
    see(&mut app, "M11/2026");
    see(&mut app, "11-1^");
    app.press_key("up").unwrap();
    see(&mut app, "M10/2026");
    see(&mut app, "10-25^");
    app.press_key("pagedown").unwrap();
    see(&mut app, "11-25^");
    app.press_key("enter").unwrap();
    see(&mut app, "11-25*^");
    assert_eq!(log(&app), "2026-11-25");
}

#[test]
fn the_keys_pass_over_disabled_days() {
    // Fridays 2026-10-30 and 2026-11-06, the weekends disabled: a disabled
    // day takes no focus, so a move goes on to the next day that does.
    let mut app = start(HarnessProps {
        value: d(2026, 10, 30).into(),
        weekends_disabled: true,
        ..props()
    });
    for _ in 0..5 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "10-30*^");
    // Over Saturday and Sunday, into the next month.
    app.press_key("right").unwrap();
    see(&mut app, "M11/2026");
    see(&mut app, "11-2^");
    // The week's end is a Saturday: back to its Friday.
    app.press_key("end").unwrap();
    see(&mut app, "11-6^");
    // Its start a Sunday: on to its Monday.
    app.press_key("home").unwrap();
    see(&mut app, "11-2^");
    app.press_key("left").unwrap();
    see(&mut app, "M10/2026");
    see(&mut app, "10-30*^");
    app.press_key("down").unwrap();
    see(&mut app, "11-6^");
    app.press_key("enter").unwrap();
    see(&mut app, "11-6*^");
    assert_eq!(log(&app), "2026-11-06");
}

#[test]
fn a_disabled_selected_day_leaves_the_stop_to_one_that_takes_the_focus() {
    // The app's value a Saturday the matcher disables: the stop is the
    // shown day before it that is not.
    let mut app = start(HarnessProps {
        value: d(2026, 10, 31).into(),
        controlled: true,
        weekends_disabled: true,
        ..props()
    });
    for _ in 0..5 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "10-30^");
    app.press_key("right").unwrap();
    see(&mut app, "11-2^");
}

#[test]
fn right_to_left_left_is_the_next_day_and_right_the_previous() {
    let props = HarnessProps {
        value: d(2026, 10, 30).into(),
        ..props()
    };
    let mut app = launch_in(
        nsh_testing::windowed_root_with::<Harness>(move || props.clone()),
        true,
    );
    app.wait_for("text:prev").unwrap();
    for _ in 0..5 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "10-30*^");
    app.press_key("left").unwrap();
    see(&mut app, "10-31^");
    app.press_key("left").unwrap();
    see(&mut app, "M11/2026");
    see(&mut app, "11-1^");
    app.press_key("right").unwrap();
    see(&mut app, "M10/2026");
    see(&mut app, "10-31^");
    // Up and Down keep the weeks.
    app.press_key("up").unwrap();
    see(&mut app, "10-24^");
}

#[test]
fn several_months_show_side_by_side_from_the_first_day_of_the_week() {
    let mut app = start(HarnessProps {
        months: 2,
        first_day: 1,
        ..props()
    });
    see(&mut app, "M10/2026");
    see(&mut app, "M11/2026");
    let texts = app.screen().texts();
    let first = texts.iter().position(|t| t.starts_with('w')).unwrap();
    assert_eq!(texts[first], "w1", "the week starts on Monday");
    assert_eq!(texts[first + 6], "w0");
    app.press("label:Next month").unwrap();
    see(&mut app, "M12/2026");
}

#[test]
fn the_weekdays_and_the_months_titles_are_labels_not_buttons() {
    let mut app = start(HarnessProps {
        months: 2,
        ..props()
    });
    see(&mut app, "M10/2026");
    let seen = app.seen.lock().unwrap();
    for day in 0..7 {
        let roles = seen.roles(&format!("w{day}"));
        assert_eq!(roles.len(), 2, "w{day} heads a column of each month");
        for (role, disabled) in roles {
            assert_eq!(role, AccessibilityRole::ColumnHeader, "w{day}");
            assert!(!disabled, "w{day} is not disabled");
        }
    }
    for title in ["M10/2026", "M11/2026"] {
        for (role, disabled) in seen.roles(title) {
            assert_eq!(role, AccessibilityRole::Header, "{title}");
            assert!(!disabled, "{title} is not disabled");
        }
    }
    drop(seen);
    assert!(app.press("text:w1").is_err(), "a weekday takes no press");
}

#[test]
fn one_months_title_is_its_toggle() {
    let mut app = start(props());
    see(&mut app, "M10/2026");
    let seen = app.seen.lock().unwrap();
    assert_eq!(
        seen.roles("M10/2026"),
        vec![(AccessibilityRole::Button, false)]
    );
}

// The cost of turns and keys.

#[derive(Clone, PartialEq, Props)]
struct PlainProps {
    months: u32,
    value: Date,
}

/// A calendar without `renderItem`: its items show their numbers.
#[component]
fn Plain(props: PlainProps) -> impl IntoElement {
    view().child(
        calendar()
            .number_of_months(props.months)
            .default_value(props.value)
            .previous_accessibility_label("Previous month")
            .next_accessibility_label("Next month"),
    )
}

/// The views made and dropped, and the mount items sent, since the count
/// was reset.
#[derive(Default)]
struct Cost {
    made: AtomicUsize,
    items: AtomicUsize,
}

impl Cost {
    fn reset(&self) {
        self.made.store(0, Ordering::Relaxed);
        self.items.store(0, Ordering::Relaxed);
    }

    fn made(&self) -> usize {
        self.made.load(Ordering::Relaxed)
    }

    fn items(&self) -> usize {
        self.items.load(Ordering::Relaxed)
    }
}

/// A plain calendar of `months` showing `value`, with its cost counted.
fn start_plain(months: u32, value: Date) -> (Headless, Arc<Cost>) {
    let mut app = launch_headless(
        nsh_testing::windowed_root_with::<Plain>(move || PlainProps { months, value }),
        false,
    );
    let cost = Arc::new(Cost::default());
    let seen = cost.clone();
    app.observe(move |_, batch| {
        let made = batch
            .items
            .iter()
            .filter(|i| matches!(i, MountItem::Create { .. } | MountItem::Delete { .. }))
            .count();
        seen.made.fetch_add(made, Ordering::Relaxed);
        seen.items.fetch_add(batch.items.len(), Ordering::Relaxed);
    });
    app.first_render().unwrap();
    app.wait_for("label:Next month").unwrap();
    (app, cost)
}

#[test]
fn a_turn_of_the_months_makes_no_views() {
    for months in [1, 2] {
        let (mut app, cost) = start_plain(months, d(2026, 10, 10).into());
        app.wait_for("label:2026-10-31").unwrap();
        app.idle(Duration::from_millis(50)).unwrap();
        cost.reset();
        // November and December take five weeks from Sunday, January 2027
        // six, February five: the cells stay, the sixth row hides and shows.
        for (turn, last) in ["2026-11-30", "2026-12-31", "2027-01-31", "2027-02-28"]
            .into_iter()
            .enumerate()
        {
            app.press("label:Next month").unwrap();
            app.wait_for(&format!("label:{last}")).unwrap();
            app.idle(Duration::from_millis(50)).unwrap();
            println!(
                "{months} month(s), turn {}: {} mount items",
                turn + 1,
                cost.items()
            );
            assert_eq!(cost.made(), 0, "a turn makes and drops no view");
            cost.reset();
        }
        if months == 1 {
            // The rows past the month's weeks are hidden: February 2027's
            // grid ends on Saturday, March 6.
            assert!(app.screen().matches("label:2027-03-06").unwrap());
            assert!(!app.screen().matches("label:2027-03-07").unwrap());
        }
    }
}

#[test]
fn held_page_keys_make_no_views() {
    let (mut app, cost) = start_plain(1, d(2026, 10, 10).into());
    // Previous, the toggles and Next, then the selected day.
    for _ in 0..5 {
        app.press_key("tab").unwrap();
    }
    app.idle(Duration::from_millis(50)).unwrap();
    cost.reset();
    // Each moves the focus to a cell of the next month: the keys stay
    // bound all the way to February.
    for _ in 0..4 {
        app.press_key("pagedown").unwrap();
    }
    app.wait_for("label:2027-02-10").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    println!("four Page Downs: {} mount items", cost.items());
    assert_eq!(cost.made(), 0, "Page Down makes and drops no view");
}

/// The entries each app's `renderItem` drew (by its `run`): tests run
/// side by side, each app on an engine thread of its own.
static DRAWN: Mutex<Vec<Vec<CalendarEntry>>> = Mutex::new(Vec::new());

#[derive(Clone, PartialEq, Props)]
struct CountedProps {
    /// Where its `renderItem` calls go ([`DRAWN`]).
    run: u32,
}

/// A range calendar whose `renderItem` notes each entry it draws and whose
/// items' classes read every state, the value as `Log: …`.
#[component]
fn Counted(props: CountedProps) -> impl IntoElement {
    let run = props.run as usize;
    let log = signal(String::new());
    view()
        .child(
            calendar()
                .range(true)
                .previous_accessibility_label("Previous month")
                .next_accessibility_label("Next month")
                .item_class(format!(
                    "{ITEM_CLASS} selected:bg-[#000000] disabled:opacity-25"
                ))
                .on_change(move |v: &Date| log.set(show(v)))
                .render_item(move |e: &CalendarEntry| {
                    DRAWN.lock().unwrap()[run].push(e.clone());
                    text(item(e))
                }),
        )
        .child(text(move || format!("Log: {}", log.get())))
}

/// The days the weeks of `month` (its first day) show from Sunday.
fn grid(month: NaiveDate) -> BTreeSet<String> {
    let back = month.weekday().num_days_from_sunday();
    let first = month - Days::new(back.into());
    let next = month + Months::new(1);
    let mut days = BTreeSet::new();
    let mut day = first;
    while day < next || day.weekday().num_days_from_sunday() != 0 {
        days.insert(day.to_string());
        day = day + Days::new(1);
    }
    days
}

#[test]
fn states_draw_nothing_and_a_turn_draws_the_days_it_brings_once() {
    let run = {
        let mut drawn = DRAWN.lock().unwrap();
        drawn.push(Vec::new());
        drawn.len() - 1
    };
    let mut app = launch_headless(
        nsh_testing::windowed_root_with::<Counted>(move || CountedProps { run: run as u32 }),
        false,
    );
    let made = Arc::new(AtomicUsize::new(0));
    let seen = made.clone();
    app.observe(move |_, batch| {
        let n = batch
            .items
            .iter()
            .filter(|i| matches!(i, MountItem::Create { .. } | MountItem::Delete { .. }))
            .count();
        seen.fetch_add(n, Ordering::Relaxed);
    });
    app.first_render().unwrap();
    app.wait_for("text:10-28@").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    let take = || std::mem::take(&mut DRAWN.lock().unwrap()[run]);
    let days = |drawn: &[CalendarEntry]| -> BTreeSet<String> {
        drawn
            .iter()
            .filter(|e| e.kind == CalendarItemKind::Day)
            .filter_map(|e| e.date.as_ref().map(|d| d.to_string()))
            .collect()
    };
    let day_count = |drawn: &[CalendarEntry]| {
        drawn
            .iter()
            .filter(|e| e.kind == CalendarItemKind::Day)
            .count()
    };
    // October 2026 takes five weeks from Sunday: the sixth row is hidden
    // and drawn by nobody.
    let first = take();
    assert_eq!(days(&first), grid(d(2026, 10, 1)));
    assert_eq!(day_count(&first), 35, "each day drawn once");

    // The focus coming (Tab: Previous, the toggles and Next, then today),
    // the arrows, a range picked with Return, a press, the mouse
    // previewing the range, the focus going.
    made.store(0, Ordering::Relaxed);
    for _ in 0..5 {
        app.press_key("tab").unwrap();
    }
    app.press_key("enter").unwrap();
    // Within October: 29, 30, 23, 30, 31.
    for key in ["right", "right", "up", "down", "right"] {
        app.press_key(key).unwrap();
    }
    app.press_key("enter").unwrap();
    app.wait_for("text:Log: 2026-10-28..2026-10-31").unwrap();
    app.press("label:2026-10-12").unwrap();
    app.hover("label:2026-10-14").unwrap();
    app.hover("label:2026-10-15").unwrap();
    app.press("label:2026-10-16").unwrap();
    app.wait_for("text:Log: 2026-10-12..2026-10-16").unwrap();
    app.press_key("shift+tab").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    let states = take();
    assert!(states.is_empty(), "states draw nothing: {states:?}");
    assert_eq!(made.load(Ordering::Relaxed), 0, "nor make or drop views");

    // Each turn draws the days it brings, each once, and the month
    // toggle: November and December take five weeks, January 2027 six,
    // February five again (its sixth row hidden, not drawn).
    for (month, weeks) in [
        (d(2026, 11, 1), 5),
        (d(2026, 12, 1), 5),
        (d(2027, 1, 1), 6),
        (d(2027, 2, 1), 5),
    ] {
        app.press("label:Next month").unwrap();
        let toggle = format!("text:M{}/{}", month.month(), month.year());
        app.wait_for(&toggle).unwrap();
        app.idle(Duration::from_millis(50)).unwrap();
        let drawn = take();
        assert_eq!(days(&drawn), grid(month), "{month}");
        assert_eq!(day_count(&drawn), weeks * 7, "{month}: each day once");
        let others: Vec<_> = drawn
            .iter()
            .filter(|e| e.kind != CalendarItemKind::Day)
            .map(|e| e.kind)
            .collect();
        // The year toggle only when the year changes.
        let toggles = if month.month() == 1 {
            vec![CalendarItemKind::MonthToggle, CalendarItemKind::YearToggle]
        } else {
            vec![CalendarItemKind::MonthToggle]
        };
        let mut others = others;
        others.sort_by_key(|k| *k as u8);
        assert_eq!(others, toggles, "{month}");
    }
}

#[derive(Clone, PartialEq, Props)]
struct DynamicCalendarProps {
    months: u32,
    value: Date,
}

#[component]
fn DynamicCalendar(props: DynamicCalendarProps) -> impl IntoElement {
    let value = signal(props.value);
    let months = signal(props.months);
    let matcher = signal(None::<Matcher>);
    let log = signal(Vec::<String>::new());
    // Keys update reactive props without moving keyboard focus off the days grid.
    on_key("f5", move |_| value.set(d(2026, 12, 15).into()));
    on_key("f6", move |_| {
        matcher.set(Some(Matcher::interval(None, Some(d(2026, 10, 29)))));
    });
    on_key("f7", move |_| months.set(1));
    view()
        .child(
            calendar()
                .value(move || value.get())
                .number_of_months(move || months.get())
                .disabled_matcher(move || matcher.get())
                .previous_accessibility_label("Previous month")
                .next_accessibility_label("Next month")
                .item_class(ITEM_CLASS)
                .on_change(move |v: &Date| log.update(|l| l.push(show(v))))
                .render_item(|e: &CalendarEntry| text(item(e))),
        )
        .child(text(move || format!("Log: {}", log.get().join(" "))))
}

#[test]
fn a_controlled_month_change_moves_the_tab_stop_off_a_stale_cursor() {
    let mut app = launch(nsh_testing::windowed_root_with::<DynamicCalendar>(|| {
        DynamicCalendarProps {
            months: 1,
            value: d(2026, 10, 30).into(),
        }
    }));
    app.wait_for("text:prev").unwrap();
    // Tab to the selected day so `cursor` tracks 2026-10-30.
    for _ in 0..5 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "10-30*^");
    assert_eq!(app.seen.lock().unwrap().focusable_days(), vec!["10-30"]);

    // Controlled `value` jumps to December while focus stays in the grid.
    app.press_key("f5").unwrap();
    see(&mut app, "M12/2026");
    see(&mut app, "12-15*");
    assert_eq!(app.seen.lock().unwrap().focusable_days(), vec!["12-15"]);

    // Arrow navigation starts from the new month's stop rather than snapping
    // back to the stale October cursor.
    app.press_key("right").unwrap();
    see(&mut app, "M12/2026");
    see(&mut app, "12-16^");
}

#[test]
fn shrinking_number_of_months_moves_the_tab_stop_off_an_unshown_cursor() {
    let mut app = launch(nsh_testing::windowed_root_with::<DynamicCalendar>(|| {
        DynamicCalendarProps {
            months: 2,
            value: d(2026, 10, 15).into(),
        }
    }));
    app.wait_for("text:prev").unwrap();
    // With two months, the header titles are labels: Previous, Next, then the days.
    for _ in 0..3 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "10-15*^");
    // Move the cursor into the second shown month (November).
    app.press_key("pagedown").unwrap();
    see(&mut app, "11-15^");

    // Shrink back to one month: November is dropped without blurring, so
    // `cursor` still points to 2026-11-15, yet October keeps a Tab stop.
    app.press_key("f7").unwrap();
    see(&mut app, "Y2026");
    assert_eq!(app.seen.lock().unwrap().focusable_days(), vec!["10-15"]);

    for _ in 0..5 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "10-15*^");
}

#[test]
fn disabling_the_focused_day_moves_the_tab_stop_to_an_enabled_day() {
    let mut app = launch(nsh_testing::windowed_root_with::<DynamicCalendar>(|| {
        DynamicCalendarProps {
            months: 1,
            value: d(2026, 10, 30).into(),
        }
    }));
    app.wait_for("text:prev").unwrap();
    for _ in 0..5 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "10-30*^");
    assert_eq!(app.seen.lock().unwrap().focusable_days(), vec!["10-30"]);

    // Disable 2026-10-30 and 2026-10-31 while 2026-10-30 has focus: the Tab
    // stop must move immediately in the same commit, without leaving the grid
    // with zero focusable days.
    app.seen.lock().unwrap().watch_day_stop = true;
    app.press_key("f6").unwrap();
    see(&mut app, "10-30*!");
    {
        let seen = app.seen.lock().unwrap();
        assert!(
            !seen.lost_day_stop,
            "disabling the focused day left no day cell focusable"
        );
        assert_eq!(seen.focusable_days(), vec!["10-29"]);
    }

    for _ in 0..5 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "10-29^");
}

#[test]
fn shrinking_number_of_months_takes_the_dropped_months_keys_away() {
    let mut app = launch(nsh_testing::windowed_root_with::<DynamicCalendar>(|| {
        DynamicCalendarProps {
            months: 2,
            value: d(2026, 10, 31).into(),
        }
    }));
    app.wait_for("text:prev").unwrap();
    // With two months, the header titles are labels: Previous, Next, then the days.
    for _ in 0..3 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "10-31*^");
    // Move focus into the second shown month (November).
    app.press_key("right").unwrap();
    see(&mut app, "11-1^");

    // Shrinking `number_of_months` drops November without blurring its focused
    // day cell, so the day shortcuts must unbind.
    app.press_key("f7").unwrap();
    see(&mut app, "Y2026");
    see(&mut app, "10-31*");

    app.press_key("space").unwrap();
    app.press_key("right").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    assert_eq!(log(&app), "", "the days' Space picked after month drop");
    see(&mut app, "M10/2026");
    see(&mut app, "10-31*");
}

#[test]
fn shrinking_number_of_months_keeps_focus_on_a_kept_month() {
    let mut app = launch(nsh_testing::windowed_root_with::<DynamicCalendar>(|| {
        DynamicCalendarProps {
            months: 2,
            value: d(2026, 10, 31).into(),
        }
    }));
    app.wait_for("text:prev").unwrap();
    for _ in 0..3 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "10-31*^");

    // Shrinking from 2 to 1 keeps the first month's reconciled nodes and
    // focus: arrow navigation must still work without re-tabbing.
    app.press_key("f7").unwrap();
    see(&mut app, "Y2026");
    see(&mut app, "10-31*^");

    app.press_key("right").unwrap();
    see(&mut app, "M11/2026");
    see(&mut app, "11-1^");
}

#[test]
fn degenerate_year_ranges_fall_back_to_the_default_year_view() {
    for years in [
        YearRange::default(),
        YearRange::new(2025, 2025),
        YearRange::new(2030, 2020),
        YearRange::new(i32::MIN, i32::MIN),
    ] {
        let mut app = start(HarnessProps {
            value: d(2026, 10, 30).into(),
            years: Some(years),
            ..props()
        });
        app.press("text:Y2026").unwrap();
        // Falls back to the default 100-year span around today (1976..2076),
        // showing the 20-year page 2016..=2035 containing 2026.
        see(&mut app, "y2026*");
        see(&mut app, "y2016");
        see(&mut app, "y2035");
        // Previous, the toggles, Next, then the years on the shown one.
        for _ in 0..5 {
            app.press_key("tab").unwrap();
        }
        see(&mut app, "y2026*^");
        app.press_key("end").unwrap();
        see(&mut app, "y2030^");
        app.press_key("home").unwrap();
        see(&mut app, "y2026*^");
        app.press_key("pagedown").unwrap();
        see(&mut app, "y2046^");
        app.press_key("end").unwrap();
        see(&mut app, "y2050^");
        app.press_key("enter").unwrap();
        see(&mut app, "M10/2050");
        see(&mut app, "10-1^");
    }
}

#[test]
fn a_controlled_calendar_stays_on_its_value_when_on_change_rejects_a_pick() {
    let mut app = start(HarnessProps {
        value: d(2026, 10, 14).into(),
        controlled: true,
        reject_change: true,
        ..props()
    });
    see(&mut app, "M10/2026");
    see(&mut app, "10-14*");

    // Picking another day in the same month reports the attempt but leaves the
    // controlled value selected when the app does not update `value`.
    app.press("label:2026-10-20").unwrap();
    assert_eq!(log(&app), "2026-10-20");
    see(&mut app, "10-14*");
    see(&mut app, "10-20");

    // Picking an outside day from the previous month neither selects it nor
    // jumps the shown month when `onChange` rejects the change.
    app.press("label:2026-09-30").unwrap();
    assert_eq!(log(&app), "2026-10-20 2026-09-30");
    see(&mut app, "M10/2026");
    see(&mut app, "10-14*");
}

#[test]
fn a_controlled_range_calendar_reverts_when_on_change_rejects_a_completed_range() {
    let mut app = start(HarnessProps {
        value: (d(2026, 10, 5), d(2026, 10, 7)).into(),
        controlled: true,
        range: true,
        reject_change: true,
        ..props()
    });
    see(&mut app, "10-5*[");
    see(&mut app, "10-6*~");
    see(&mut app, "10-7*]");

    // Starting a new range shows the half range locally and reports onChangeStart.
    app.press("label:2026-10-20").unwrap();
    assert_eq!(started(&app), "2026-10-20..-");
    see(&mut app, "10-20*");
    see(&mut app, "10-6");

    // Completing the range reports onChange; when the app rejects it, the grid
    // reverts to the controlled range instead of sticking on the rejected one.
    app.press("label:2026-10-23").unwrap();
    assert_eq!(log(&app), "2026-10-20..2026-10-23");
    see(&mut app, "10-5*[");
    see(&mut app, "10-6*~");
    see(&mut app, "10-7*]");
    see(&mut app, "10-20");
    see(&mut app, "10-23");
}

#[test]
fn repicking_the_committed_date_from_an_outside_cell_turns_to_its_month() {
    for controlled in [false, true] {
        let mut app = start(HarnessProps {
            value: d(2026, 9, 30).into(),
            controlled,
            ..props()
        });
        see(&mut app, "M9/2026");
        see(&mut app, "9-30*");

        // October 2026 shows 2026-09-30 as a leading outside day.
        app.press("label:Next month").unwrap();
        see(&mut app, "M10/2026");

        // Re-picking the already-committed date from that outside cell still
        // turns back to its month even though `value` did not change.
        app.press("label:2026-09-30").unwrap();
        see(&mut app, "M9/2026");
        see(&mut app, "9-30*");
        assert_eq!(log(&app), "2026-09-30");
    }
}

#[derive(Clone, PartialEq, Props)]
struct DynamicYearRangeProps {
    value: Date,
    years: Option<YearRange>,
}

#[component]
fn DynamicYearRangeCalendar(props: DynamicYearRangeProps) -> impl IntoElement {
    let years = signal(props.years);
    // Keys update `year_range` reactively without moving keyboard focus off the year grid.
    on_key("f5", move |_| years.set(Some(YearRange::new(1990, 2010))));
    on_key("f6", move |_| years.set(Some(YearRange::new(2020, 2050))));
    on_key("f7", move |_| years.set(Some(YearRange::new(1990, 2005))));
    on_key("f8", move |_| years.set(Some(YearRange::new(2000, 2040))));
    view().child(
        calendar()
            .default_value(props.value)
            .year_range(move || years.get())
            .previous_accessibility_label("Previous month")
            .next_accessibility_label("Next month")
            .item_class(ITEM_CLASS)
            .render_item(|e: &CalendarEntry| text(item(e))),
    )
}

fn shown_years(app: &Headless) -> Vec<i32> {
    app.screen()
        .texts()
        .into_iter()
        .filter_map(|t| t.strip_prefix('y')?.parse::<i32>().ok())
        .collect()
}

#[test]
fn shrinking_year_range_below_open_year_page_realigns_and_guards_navigation() {
    let mut app = launch(nsh_testing::windowed_root_with::<DynamicYearRangeCalendar>(
        || DynamicYearRangeProps {
            value: d(2026, 10, 30).into(),
            years: None,
        },
    ));
    app.wait_for("text:prev").unwrap();
    app.press("text:Y2026").unwrap();
    see(&mut app, "y2026*");
    see(&mut app, "y2016");
    see(&mut app, "y2035");

    // Previous, the toggles, Next, then the focused year (2026).
    for _ in 0..5 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "y2026*^");

    // Dynamically shrink `year_range` below the open `year_page` (2016).
    app.press_key("f5").unwrap();
    see(&mut app, "y1990");
    see(&mut app, "y2009^");
    assert_eq!(shown_years(&app), (1990..2010).collect::<Vec<_>>());
    {
        let seen = app.seen.lock().unwrap();
        assert_eq!(
            seen.roles("prev"),
            vec![(AccessibilityRole::Button, true)],
            "Previous must be disabled at years.start"
        );
        assert_eq!(
            seen.roles("next"),
            vec![(AccessibilityRole::Button, true)],
            "Next must be disabled when the single page covers the full range"
        );
    }
    assert!(
        app.press("label:Previous month").is_err(),
        "Previous must not step before years.start"
    );
    assert_eq!(shown_years(&app), (1990..2010).collect::<Vec<_>>());

    // Enter must pick the clamped in-range year (2009), never the stale 2016.
    app.press_key("enter").unwrap();
    see(&mut app, "M10/2009");
    see(&mut app, "10-1^");
}

#[test]
fn changing_year_range_while_unfocused_realigns_pages_and_prevents_underflow() {
    let mut app = launch(nsh_testing::windowed_root_with::<DynamicYearRangeCalendar>(
        || DynamicYearRangeProps {
            value: d(2026, 10, 30).into(),
            years: None,
        },
    ));
    app.wait_for("text:prev").unwrap();
    app.press("text:Y2026").unwrap();
    see(&mut app, "y2016");
    see(&mut app, "y2035");

    // Change `year_range` to 2000..2040 (misaligned with `year_page = 2016`):
    // the open page realigns to 2020..2040 and Previous steps cleanly to 2000..2020.
    app.press_key("f8").unwrap();
    see(&mut app, "y2020");
    see(&mut app, "y2026*");
    see(&mut app, "y2039");
    assert_eq!(shown_years(&app), (2020..2040).collect::<Vec<_>>());

    app.press("label:Previous month").unwrap();
    see(&mut app, "y2000");
    see(&mut app, "y2019");
    assert_eq!(shown_years(&app), (2000..2020).collect::<Vec<_>>());
    assert!(
        app.press("label:Previous month").is_err(),
        "Previous must stop at 2000 and never show years < start"
    );

    // Shrink below the open page while unfocused: grid stays non-empty and in range.
    app.press_key("f5").unwrap();
    see(&mut app, "y1990");
    see(&mut app, "y2009");
    assert_eq!(shown_years(&app), (1990..2010).collect::<Vec<_>>());
    app.press("text:y1995").unwrap();
    see(&mut app, "M10/1995");
}

#[test]
fn shifting_year_range_above_open_year_page_realigns_immediately() {
    let mut app = launch(nsh_testing::windowed_root_with::<DynamicYearRangeCalendar>(
        || DynamicYearRangeProps {
            value: d(2005, 6, 15).into(),
            years: Some(YearRange::new(1996, 2016)),
        },
    ));
    app.wait_for("text:prev").unwrap();
    app.press("text:Y2005").unwrap();
    see(&mut app, "y1996");
    see(&mut app, "y2005*");
    see(&mut app, "y2015");

    // Previous and Next are disabled on a single 20-year page: MonthToggle,
    // YearToggle, then the focused year (2005).
    for _ in 0..3 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "y2005*^");

    // Shift `year_range` forward to 2020..2050: no years < 2020 remain shown
    // or selectable, and focus clamps to 2020.
    app.press_key("f6").unwrap();
    see(&mut app, "y2020^");
    see(&mut app, "y2039");
    assert_eq!(shown_years(&app), (2020..2040).collect::<Vec<_>>());
    assert!(
        app.press("label:Previous month").is_err(),
        "Previous must be disabled at the new start 2020"
    );

    app.press_key("enter").unwrap();
    see(&mut app, "M6/2020");
    see(&mut app, "6-1^");
}

#[test]
fn realigning_and_cropping_year_range_keeps_keyboard_focus_in_range() {
    let mut app = launch(nsh_testing::windowed_root_with::<DynamicYearRangeCalendar>(
        || DynamicYearRangeProps {
            value: d(2026, 10, 30).into(),
            years: None,
        },
    ));
    app.wait_for("text:prev").unwrap();
    app.press("text:Y2026").unwrap();
    for _ in 0..5 {
        app.press_key("tab").unwrap();
    }
    see(&mut app, "y2026*^");

    // Realign to 2000..2040 while 2026 is still in range: page shifts from
    // 2016..2036 to 2020..2040 and focus follows 2026 to its new slot.
    app.press_key("f8").unwrap();
    see(&mut app, "y2020");
    see(&mut app, "y2026*^");
    app.press_key("right").unwrap();
    see(&mut app, "y2027^");

    // Move focus onto the last slot (at = 19, y2039) then crop to 1990..2005
    // (15 years, slots 15..20 unmounted): focus clamps cleanly onto y2004.
    app.press_key("end").unwrap();
    app.press_key("down").unwrap();
    app.press_key("down").unwrap();
    see(&mut app, "y2039^");

    app.press_key("f7").unwrap();
    see(&mut app, "y1990");
    see(&mut app, "y2004^");
    assert_eq!(shown_years(&app), (1990..2005).collect::<Vec<_>>());

    app.press_key("enter").unwrap();
    see(&mut app, "M10/2004");
    see(&mut app, "10-1^");
}

#[test]
fn a_press_on_a_shown_day_leaves_the_months_where_they_are() {
    let first = |app: &App| app.screen().texts()[1].to_string();
    for (range, controlled) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut app = start(HarnessProps {
            value: if range {
                Date::Range(None, None)
            } else {
                Date::Single(None)
            },
            range,
            controlled,
            holds_start: controlled,
            months: 2,
            ..props()
        });
        see(&mut app, "M10/2026");
        // A day of the second month: a date, or a range's start.
        app.press("label:2026-11-10").unwrap();
        app.settle();
        assert_eq!(first(&app), "M10/2026", "{range} {controlled}");
        // A range's end, its start no longer shown.
        app.press("label:Next month").unwrap();
        app.press("label:Next month").unwrap();
        see(&mut app, "M12/2026");
        app.press("label:2027-01-12").unwrap();
        app.settle();
        assert_eq!(first(&app), "M12/2026", "{range} {controlled}");
    }
}

#[test]
fn a_ranges_end_on_an_outside_day_turns_to_that_days_month() {
    for controlled in [false, true] {
        let mut app = start(HarnessProps {
            value: Date::Range(None, None),
            range: true,
            controlled,
            holds_start: controlled,
            ..props()
        });
        app.press("label:2026-10-20").unwrap();
        app.press("label:Next month").unwrap();
        see(&mut app, "M11/2026");
        // November 2026 shows 2026-12-03 as a trailing outside day.
        app.press("label:2026-12-03").unwrap();
        see(&mut app, "M12/2026");
        assert_eq!(log(&app), "2026-10-20..2026-12-03", "{controlled}");
    }
}

#[test]
fn a_value_the_app_sets_turns_to_its_month_after_a_pick() {
    let mut app = start(HarnessProps {
        value: d(2026, 10, 5).into(),
        controlled: true,
        months: 2,
        ..props()
    });
    app.press("label:Next month").unwrap();
    see(&mut app, "M12/2026");
    app.press("label:2026-12-08").unwrap();
    see(&mut app, "12-8*");
    see(&mut app, "M11/2026");
    app.press("label:Reset").unwrap();
    see(&mut app, "M10/2026");
    see(&mut app, "10-5*");
}

/// A value is the app's data, a server's perhaps: any date there is shows
/// without a panic, and the months still turn from the last ones.
#[test]
fn a_value_at_the_end_of_the_dates_shows() {
    for (value, turn) in [
        (NaiveDate::MAX, "label:Next month"),
        (NaiveDate::MIN, "label:Previous month"),
    ] {
        for (range, months) in [(false, 1), (false, 2), (true, 2)] {
            let value = if range {
                Date::Range(Some(value), Some(value))
            } else {
                value.into()
            };
            let mut app = start(HarnessProps {
                value,
                range,
                months,
                ..props()
            });
            for _ in 0..30 {
                app.press(turn).unwrap();
            }
            app.settle();
            // Set after it was mounted too.
            let mut app = start(HarnessProps {
                controlled: true,
                range,
                months,
                value,
                ..props()
            });
            app.press("label:Reset").unwrap();
            app.settle();
        }
    }
}
