//! `Calendar`: a month's days to pick a date or a range of dates from, with
//! no look of its own (`gpui-base`'s `Calendar` and `CalendarState`).
//!
//! - **The value** is a [`Date`]: one date, or with `range` a start and an
//!   end. JS passes ISO dates (`"2026-10-28"`, `[start, end]`). A press on
//!   a day selects it (`CalendarState::select_date`): with `range` the
//!   first press starts a range and the second ends it (an earlier day
//!   starts it again). `onChange({ value })` reports a complete value only
//!   (`CalendarEvent::Selected`); a half range shows until it completes,
//!   and `onChangeStart({ value })` reports it (`[start, null]`), so the
//!   app can show its start elsewhere and wait for the end. An app that
//!   sets `value` to it owns it: a value it sets next replaces it.
//! - **Views**: the days of `numberOfMonths` months side by side, the
//!   twelve months of the shown year (`monthToggle`) or a page of twenty
//!   years of `yearRange` (`yearToggle`); picking a month or a year goes
//!   back to the days. Previous and Next turn the month, or the page of
//!   years.
//! - **Disabled dates** (`disabledMatcher`, `gpui-base`'s `Matcher`): days
//!   of the week, before and after an interval, inside a range, or the
//!   app's function, asked about each shown day once, in the next JS turn:
//!   a turn of the months asks only the days it brings (a new function is
//!   asked again).
//! - **The keys** (beyond `gpui-base`, whose days take presses only): the
//!   days are one stop of Tab, on the selected day, else today, else the
//!   first; the arrows move a day or a week, Home and End to the week's
//!   ends, Page Up and Down a month (with Shift a year), Return and Space
//!   select. Disabled days take no focus: a move passes over them, and
//!   the stop is never on one. Moving past the shown months turns them.
//!   The month and the year views are one stop of Tab each too, on the
//!   shown month or year (else the page's first year): the arrows move a
//!   month or a year, or a row, Home and End to the row's ends, Page Up
//!   and Down (the year view) a page of years, a move past the page
//!   turning it; Return and Space pick, handing the focus to the days.
//! - **Items**: every control is an item the app draws (`renderItem`,
//!   [`CalendarEntry`]: what it is, its kind, value and date, never its
//!   state) and styles (`itemClass`): `selected:` on the selected date or
//!   every day of the range (as React Aria's range calendar), the shown
//!   month and year and the open view's toggle; `disabled:` on what takes
//!   no press; `focus-visible:` on the day with the keyboard; and the `data-*`
//!   attributes Tailwind's `data-*:` variants read (as shadcn's calendar):
//!   `data-range-start`, `data-range-end` and `data-range-middle` on a
//!   complete range's days (a half range's start is `selected:` alone),
//!   `data-range-preview-start`, `data-range-preview-end` and
//!   `data-range-preview-middle` on the days from a half range's start to
//!   the day the mouse or the keyboard is on (the range a pick there makes,
//!   as React Aria's range calendar highlights it; none before the start,
//!   where a pick starts again), `data-today`, `data-outside` on the days
//!   of the months around (`group-*:` inside, under `group`). So a drawing
//!   is made once per item: the keys, the mouse, a pick and the focus draw
//!   nothing again, and a turn of the months draws the days it brings once
//!   each (a day's drawing is kept by its month and date, so with several
//!   months the ones still shown keep theirs). Without `renderItem` an item
//!   shows its number, and Previous / Next `‹` / `›`, as `gpui-base`'s
//!   default labels.
//! - **Layout**: the grid fills the width it is given, as a table's
//!   columns do: the months share the body, and the weekdays, the days and
//!   the months and years to pick share their rows equally (`flex: 1`), so
//!   a calendar in a sheet as wide as a phone spans it, and one in a popup
//!   that fits its content keeps the items' own widths. The app's
//!   `itemClass` / `monthClass` (`flex-none`) take that back.
//! - **In a terminal** (`cal`'s month): each day column is two Cells, its
//!   number right-aligned, the columns two blank Cells apart (the
//!   terminal's layout keeps that much between controls side by side) and
//!   the months two further; the calendar draws the days, the years and
//!   the arrows as text and leaves out `itemClass` / `itemStyle` (the app's
//!   `renderItem` still draws the weekdays and the header's labels); today
//!   is bold and the days of the months around muted, and the painter
//!   bands the selected days from their state. The weekdays head their
//!   columns. The month and the year views (four years a row) are centered
//!   in the days' width, so the calendar, and a date picker's popup, keeps
//!   its width as the view changes.

use std::{collections::HashSet, rc::Rc};

use chrono::{Datelike, Days, Months, NaiveDate};
use nsh_core::{
    element::{
        Arg, Callback, JsHost, JsIn, JsKind, JsOwned, JsValue, PropError, Style, TextPartStyle,
        TsTypes, layout_rtl,
    },
    keymap::When,
    prelude::*,
};

use crate::{
    keys::directed,
    terminal::{Tone, cell_width, is_terminal, tone_color},
};

/// How many years a page of the year view shows (`gpui-base`'s 20).
const YEARS_PER_PAGE: usize = 20;
/// How many months a row of the month view has (`gpui-base`'s grid).
const MONTHS_PER_ROW: usize = 3;
/// How many years a row of the year view has.
const YEARS_PER_ROW: usize = 5;
/// How many years a row of a terminal's year view has: four years two
/// blank Cells apart fit in the width of a month of days, which five do not.
const TERMINAL_YEARS_PER_ROW: usize = 4;
/// The most weeks a month shows: a month's grid has this many rows, those
/// it does not use hidden, so that a turn changes what the cells show and
/// makes none.
const WEEKS: usize = 6;
/// The fewest weeks a month shows (a February from the week's first day).
const MIN_WEEKS: usize = 4;
/// The day cells of a month's grid.
const CELLS: usize = WEEKS * 7;
/// How many signals the days' stop of Tab is spread over for the days to
/// read ([`Grid::is_stop`]): more than the days two months show.
const LIT: usize = 96;

/// A calendar's value (`gpui-base`'s `Date`): one date, or a range's start
/// and end. TS `CalendarValue`: an ISO date (`"2026-10-28"`), `[start,
/// end]` for a range (either `null` while unset), `null` for none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Date {
    /// One date, or none.
    Single(Option<NaiveDate>),
    /// A range: its start and its end, each inclusive.
    Range(Option<NaiveDate>, Option<NaiveDate>),
}

impl Default for Date {
    fn default() -> Self {
        Self::Single(None)
    }
}

impl From<NaiveDate> for Date {
    fn from(value: NaiveDate) -> Self {
        Self::Single(Some(value))
    }
}

impl From<(NaiveDate, NaiveDate)> for Date {
    fn from((start, end): (NaiveDate, NaiveDate)) -> Self {
        Self::Range(Some(start), Some(end))
    }
}

impl Date {
    /// A date is set: the single one, or a range's start.
    pub fn is_some(&self) -> bool {
        matches!(self, Self::Single(Some(_)) | Self::Range(Some(_), _))
    }

    /// The value is whole: the single date, or both ends of a range.
    pub fn is_complete(&self) -> bool {
        matches!(self, Self::Single(Some(_)) | Self::Range(Some(_), Some(_)))
    }

    /// The single date, or a range's start.
    pub fn start(&self) -> Option<NaiveDate> {
        match self {
            Self::Single(v) | Self::Range(v, _) => *v,
        }
    }

    /// A range's end.
    pub fn end(&self) -> Option<NaiveDate> {
        match self {
            Self::Range(_, v) => *v,
            Self::Single(_) => None,
        }
    }

    /// One date, not a range.
    pub fn is_single(&self) -> bool {
        matches!(self, Self::Single(_))
    }

    /// `value` is the date, or an end of the range.
    pub fn is_active(&self, value: &NaiveDate) -> bool {
        match self {
            Self::Single(v) => *v == Some(*value),
            Self::Range(a, b) => *a == Some(*value) || *b == Some(*value),
        }
    }

    /// `value` is inside the complete range, its ends included.
    pub fn is_in_range(&self, value: &NaiveDate) -> bool {
        matches!(self, Self::Range(Some(a), Some(b)) if value >= a && value <= b)
    }

    /// A complete value in `format` (`chrono`'s, `"%Y/%m/%d"`), a range's
    /// ends joined by ` - `. None for an incomplete value, and for a format
    /// `chrono` cannot write (an unknown specifier, a lone `%`).
    pub fn format(&self, format: &str) -> Option<SharedString> {
        match self {
            Self::Single(Some(v)) => written(v.format(format)).map(Into::into),
            Self::Range(Some(a), Some(b)) => {
                let (a, b) = (written(a.format(format))?, written(b.format(format))?);
                Some(format!("{a} - {b}").into())
            }
            _ => None,
        }
    }

    /// The same dates as a single date (`range == false`: a range's start)
    /// or as a range (a single date its start).
    pub(crate) fn shaped(self, range: bool) -> Self {
        match (self, range) {
            (Self::Single(v), true) => Self::Range(v, None),
            (Self::Range(v, _), false) => Self::Single(v),
            (date, _) => date,
        }
    }

    /// The value once `day` is picked (`CalendarState::select_date`): a
    /// range starts at it, or ends at it from an earlier start.
    pub(crate) fn picked(self, day: NaiveDate) -> Self {
        match self {
            Self::Single(_) => Self::Single(Some(day)),
            Self::Range(Some(start), None) if day >= start => Self::Range(Some(start), Some(day)),
            Self::Range(..) => Self::Range(Some(day), None),
        }
    }
}

/// `value` as text, or none when it cannot be written: `chrono`'s formatted
/// values fail on a format they cannot follow, and `to_string` panics on it.
pub(crate) fn written(value: impl std::fmt::Display) -> Option<String> {
    use std::fmt::Write;
    let mut text = String::new();
    write!(text, "{value}").ok()?;
    Some(text)
}

/// An ISO date (`2026-10-28`).
pub(crate) fn parse_date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").ok()
}

/// `date` as an ISO date.
pub(crate) fn iso(date: NaiveDate) -> SharedString {
    date.format("%Y-%m-%d").to_string().into()
}

/// A JS date: an ISO string, or `null` / `undefined` for none.
fn date_from_js(value: JsIn<'_>) -> Result<Option<NaiveDate>, PropError> {
    if value.is_nullish() {
        return Ok(None);
    }
    value
        .as_string()
        .and_then(|s| parse_date(&s))
        .map(Some)
        .ok_or_else(|| value.expected("an ISO date (`2026-10-28`) or null"))
}

impl JsValue for Date {
    fn ts_type(types: &mut TsTypes) -> String {
        types.declare("CalendarValue", |_| {
            "/** A calendar's value: an ISO date (`\"2026-10-28\"`), `[start, end]` for a range (either `null` while unset), `null` for none. */\nexport type CalendarValue = string | [string | null, string | null] | null;\n".to_owned()
        })
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if let Some(len) = value.array_len()? {
            if len != 2 {
                return Err(value.expected("`[start, end]`"));
            }
            let start = date_from_js(value.index(0)?.get())?;
            let end = date_from_js(value.index(1)?.get())?;
            return Ok(Self::Range(start, end));
        }
        date_from_js(value).map(Self::Single)
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        match *self {
            Self::Single(v) => v.map(iso).to_js(host),
            Self::Range(a, b) => vec![a.map(iso), b.map(iso)].to_js(host),
        }
    }
}

/// A calendar's `value` prop: left out, it keeps its own value; set, the
/// app's ([`Date`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CalendarValue {
    /// Not set: the calendar keeps its own value (from `defaultValue`).
    #[default]
    Uncontrolled,
    /// Set by the app.
    Controlled(Date),
}

impl<T: Into<Date>> From<T> for CalendarValue {
    fn from(value: T) -> Self {
        Self::Controlled(value.into())
    }
}

impl JsValue for CalendarValue {
    fn ts_type(types: &mut TsTypes) -> String {
        <Date as JsValue>::ts_type(types)
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        match value.kind() {
            JsKind::Undefined => Ok(Self::Uncontrolled),
            _ => <Date as JsValue>::from_js(value).map(Self::Controlled),
        }
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        match self {
            Self::Uncontrolled => Ok(JsOwned::new(host, host.undefined())),
            Self::Controlled(date) => date.to_js(host),
        }
    }
}

/// The dates a calendar does not let the user pick (`gpui-base`'s
/// `Matcher`). TS `DateMatcher`: days of the week (`[0, 6]`, Sunday 0),
/// `{ before, after }` (the days before `before` and after `after`), `{
/// from, to }` (the days from `from` to `to`, inclusive), or the app's
/// function of an ISO date, called once per shown date in the next JS
/// turn, and not again for it while it is the matcher (so it is pure: the
/// same date, the same answer).
#[derive(Clone)]
pub enum Matcher {
    /// The days of the week, `0` Sunday to `6` Saturday.
    DayOfWeek(Vec<u32>),
    /// The days before `before` and after `after`.
    Interval {
        /// The days before it.
        before: Option<NaiveDate>,
        /// The days after it.
        after: Option<NaiveDate>,
    },
    /// The days from `from` to `to`, inclusive (an unset end is open).
    Range {
        /// The first day.
        from: Option<NaiveDate>,
        /// The last day.
        to: Option<NaiveDate>,
    },
    /// A Rust function.
    Custom(Rc<dyn Fn(&NaiveDate) -> bool>),
    /// The app's JS function, asked in the next JS turn.
    Js(Callback<SharedString, bool>),
}

impl Matcher {
    /// The days before `before` and after `after`.
    pub fn interval(before: Option<NaiveDate>, after: Option<NaiveDate>) -> Self {
        Self::Interval { before, after }
    }

    /// The days from `from` to `to`, inclusive.
    pub fn range(from: Option<NaiveDate>, to: Option<NaiveDate>) -> Self {
        Self::Range { from, to }
    }

    /// The days `f` says.
    pub fn custom(f: impl Fn(&NaiveDate) -> bool + 'static) -> Self {
        Self::Custom(Rc::new(f))
    }

    /// Whether `date` is disabled; `None` for the app's JS function, which
    /// answers later.
    pub fn matched(&self, date: &NaiveDate) -> Option<bool> {
        Some(match self {
            Self::DayOfWeek(days) => days.contains(&date.weekday().num_days_from_sunday()),
            Self::Interval { before, after } => {
                before.is_some_and(|x| *date < x) || after.is_some_and(|x| *date > x)
            }
            Self::Range { from, to } => {
                !from.is_some_and(|x| *date < x) && !to.is_some_and(|x| *date > x)
            }
            Self::Custom(f) => f(date),
            Self::Js(_) => return None,
        })
    }
}

impl From<Vec<u32>> for Matcher {
    fn from(days: Vec<u32>) -> Self {
        Self::DayOfWeek(days)
    }
}

impl std::fmt::Debug for Matcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DayOfWeek(days) => f.debug_tuple("DayOfWeek").field(days).finish(),
            Self::Interval { before, after } => f
                .debug_struct("Interval")
                .field("before", before)
                .field("after", after)
                .finish(),
            Self::Range { from, to } => f
                .debug_struct("Range")
                .field("from", from)
                .field("to", to)
                .finish(),
            Self::Custom(_) => f.write_str("Custom"),
            Self::Js(_) => f.write_str("Js"),
        }
    }
}

/// Functions are told apart by what they answer, so a function set again
/// (an arrow function in JSX is a new one at each render) is asked again.
impl PartialEq for Matcher {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::DayOfWeek(a), Self::DayOfWeek(b)) => a == b,
            (
                Self::Interval {
                    before: a,
                    after: b,
                },
                Self::Interval {
                    before: c,
                    after: d,
                },
            ) => a == c && b == d,
            (Self::Range { from: a, to: b }, Self::Range { from: c, to: d }) => a == c && b == d,
            (Self::Custom(a), Self::Custom(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl JsValue for Matcher {
    fn ts_type(types: &mut TsTypes) -> String {
        types.declare("DateMatcher", |_| {
            "/** The dates a calendar does not let the user pick: days of the week (`[0, 6]`, Sunday 0), the days before `before` and after `after`, the days `from` `to` (inclusive), or a function of an ISO date (called once per shown date, in the next JS turn, and not again for that date: the same date, the same answer). */\nexport type DateMatcher = number[] | { before?: string | null; after?: string | null } | { from?: string | null; to?: string | null } | ((date: string) => boolean);\n".to_owned()
        })
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        match value.kind() {
            JsKind::Function => {
                return <Callback<SharedString, bool> as Arg>::from_js(value).map(Self::Js);
            }
            JsKind::Array | JsKind::Object => {}
            _ => return Err(value.expected("a `DateMatcher`")),
        }
        if let Some(len) = value.array_len()? {
            let mut days = Vec::with_capacity(len);
            for i in 0..len {
                let day = value.index(i)?;
                match day.get().as_number() {
                    Some(d) if (0.0..7.0).contains(&d) && d.fract() == 0.0 => days.push(d as u32),
                    _ => return Err(value.expected("days of the week, 0 (Sunday) to 6")),
                }
            }
            return Ok(Self::DayOfWeek(days));
        }
        let date = |key: &str| -> Result<Option<NaiveDate>, PropError> {
            let field = value.field(key)?;
            date_from_js(field.get())
        };
        let (from, to) = (date("from")?, date("to")?);
        if from.is_some() || to.is_some() {
            return Ok(Self::Range { from, to });
        }
        Ok(Self::Interval {
            before: date("before")?,
            after: date("after")?,
        })
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let object =
            || -> Result<JsOwned<'a>, PropError> { Ok(JsOwned::new(host, host.new_object()?)) };
        let set = |o: &JsOwned<'a>, key: &str, date: Option<NaiveDate>| -> Result<(), PropError> {
            let v = date.map(iso).to_js(host)?;
            host.set_field(o.get().raw(), key, v.into_raw())
        };
        match self {
            Self::DayOfWeek(days) => days.to_js(host),
            Self::Interval { before, after } => {
                let o = object()?;
                set(&o, "before", *before)?;
                set(&o, "after", *after)?;
                Ok(o)
            }
            Self::Range { from, to } => {
                let o = object()?;
                set(&o, "from", *from)?;
                set(&o, "to", *to)?;
                Ok(o)
            }
            // A function stays the app's: it is not handed back.
            Self::Custom(_) | Self::Js(_) => Ok(JsOwned::new(host, host.undefined())),
        }
    }
}

/// A month of a calendar, as a date in it (TS: an ISO date,
/// `"2026-12-01"`; the day is not used).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalendarMonth(pub NaiveDate);

impl From<NaiveDate> for CalendarMonth {
    fn from(date: NaiveDate) -> Self {
        Self(date)
    }
}

impl JsValue for CalendarMonth {
    fn ts_type(_types: &mut TsTypes) -> String {
        "string".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        value
            .as_string()
            .and_then(|s| parse_date(&s))
            .map(Self)
            .ok_or_else(|| value.expected("an ISO date (`2026-12-01`)"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        iso(self.0).to_js(host)
    }
}

/// The years a calendar's year view pages through (TS `[start, end]`):
/// `start` included, `end` not (`gpui-base`'s `year_range`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct YearRange {
    /// The first year.
    pub start: i32,
    /// The year after the last.
    pub end: i32,
}

impl YearRange {
    /// The years from `start` to the one before `end`.
    pub fn new(start: i32, end: i32) -> Self {
        Self { start, end }
    }
}

impl JsValue for YearRange {
    fn ts_type(_types: &mut TsTypes) -> String {
        "[number, number]".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        let year = |i: usize| -> Result<Option<i32>, PropError> {
            let v = value.index(i)?;
            Ok(v.get()
                .as_number()
                .filter(|n| n.fract() == 0.0 && n.abs() < 1e6)
                .map(|n| n as i32))
        };
        match (value.array_len()?, year(0)?, year(1)?) {
            (Some(2), Some(start), Some(end)) if start < end => Ok(Self { start, end }),
            _ => Err(value.expected("`[start, end]`, two years, the end after the start")),
        }
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        vec![self.start, self.end].to_js(host)
    }
}

/// What a calendar's item is (`gpui-base`'s `CalendarItemKind`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
pub enum CalendarItemKind {
    /// The previous month, or page of years.
    Previous,
    /// The shown month: shows the month view (with several months, each
    /// month's title, which takes no press).
    MonthToggle,
    /// The shown year: shows the year view.
    YearToggle,
    /// The next month, or page of years.
    Next,
    /// A day of the week over the days: its column's header (a column
    /// header for screen readers), which takes no press.
    Weekday,
    /// A day.
    #[default]
    Day,
    /// A month of the month view.
    Month,
    /// A year of the year view.
    Year,
}

/// An item as `renderItem` draws it: what it is (`gpui-base`'s
/// `CalendarItemState` without its states), so the drawing is made once
/// and kept while the item's state changes. The states are the item's
/// classes: `selected:` (the date, every day of a range, the shown month
/// or year, the open view's toggle), `disabled:` (a day, an arrow that
/// takes no press; the weekdays and the months' titles are labels, never
/// disabled), `focus-visible:` (the day with the keyboard), and on the days the `data-*`
/// attributes `data-range-start`, `data-range-end`, `data-range-middle`,
/// `data-range-preview-start`, `data-range-preview-end`,
/// `data-range-preview-middle`, `data-today` and `data-outside`
/// (`group-selected:`, `group-data-range-start:`, ... inside, under `group`
/// in `itemClass`).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct CalendarEntry {
    /// What it is.
    pub kind: CalendarItemKind,
    /// Its number: the day of the month, the month (1 to 12), the year,
    /// the day of the week (`0` Sunday to `6`); `0` for Previous and Next.
    pub value: i32,
    /// A day's ISO date.
    #[prop(skip_none)]
    pub date: Option<SharedString>,
    /// The year of the month it belongs to: a day's (that of the month
    /// whose weeks show it), a month toggle's or title's, a month's of the
    /// month view; a year toggle's and a year's own. `0` for Previous,
    /// Next and the weekdays.
    pub year: i32,
    /// The month it belongs to, 1 to 12: a day's (that of the month whose
    /// weeks show it), a month toggle's or title's, a month's of the month
    /// view. `0` for the others.
    pub month: u32,
    /// The day is today (also `data-today` on the item).
    pub today: bool,
    /// The day is of the month before or after the one whose weeks show it
    /// (also `data-outside` on the item).
    pub outside: bool,
}

/// The props of [`Calendar`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct CalendarProps {
    /// The value (controlled): the app owns it and sets it in `onChange`.
    /// Without it the calendar keeps its own value.
    #[prop(default)]
    pub value: Prop<CalendarValue>,
    /// The value at first, while `value` is not set.
    #[prop(default)]
    pub default_value: Prop<Date>,
    /// The month the calendar shows at first while it has no value, as a
    /// date in it (default: today's month). A value's month comes first.
    pub default_month: Prop<Option<CalendarMonth>>,
    /// Pick a range: the first press starts it, the second ends it.
    #[prop(default)]
    pub range: Prop<bool>,
    /// How many months show side by side (`gpui-base`'s
    /// `number_of_months`), at least 1.
    #[prop(default = 1)]
    pub number_of_months: Prop<u32>,
    /// The day the weeks start on, `0` Sunday (the default) to `6`
    /// Saturday (`gpui-base`'s `first_day_of_week`).
    #[prop(default)]
    pub first_day_of_week: Prop<u32>,
    /// The dates that cannot be picked (`gpui-base`'s `disabled_matcher`).
    pub disabled_matcher: Prop<Option<Matcher>>,
    /// The years the year view pages through, `[start, end)` (default: 50
    /// years before this one to 50 after).
    pub year_range: Prop<Option<YearRange>>,
    /// What screen readers say for Previous.
    pub previous_accessibility_label: Prop<Option<SharedString>>,
    /// What screen readers say for Next.
    pub next_accessibility_label: Prop<Option<SharedString>>,
    /// The classes of the header: Previous, the toggles (or the months'
    /// titles), Next, in a row.
    pub header_class: Prop<Option<SharedString>>,
    /// The inline style of the header, over its classes.
    #[prop(default)]
    pub header_style: Prop<Style>,
    /// The classes of the body: the months side by side, or the month or
    /// year view's rows.
    pub body_class: Prop<Option<SharedString>>,
    /// The inline style of the body, over its classes.
    #[prop(default)]
    pub body_style: Prop<Style>,
    /// The classes of each month of the day view: its weekdays and weeks.
    pub month_class: Prop<Option<SharedString>>,
    /// The inline style of each month, over its classes.
    #[prop(default)]
    pub month_style: Prop<Style>,
    /// The classes of each row: the weekdays, a week, a row of months or
    /// years.
    pub row_class: Prop<Option<SharedString>>,
    /// The inline style of each row, over its classes.
    #[prop(default)]
    pub row_style: Prop<Style>,
    /// The classes of each item: `selected:` while selected (the date,
    /// every day of a range, the shown month or year, the open view's
    /// toggle), `disabled:` while a day or an arrow takes no press (the
    /// weekdays and the months' titles are labels, never disabled),
    /// `focus-visible:` with the keyboard on it; on the days `data-range-start:`,
    /// `data-range-end:`, `data-range-middle:` (a range's days),
    /// `data-range-preview-start:`, `data-range-preview-end:`,
    /// `data-range-preview-middle:` (while a range is half picked, the days
    /// from its start to the day the mouse or the keyboard is on),
    /// `data-today:` and `data-outside:` (a day of the months around); with `group`, the
    /// content follows them (`group-selected:`, `group-data-today:`, ...).
    pub item_class: Prop<Option<SharedString>>,
    /// The inline style of each item, over its classes: its text styles
    /// too, which its number inherits.
    #[prop(default)]
    pub item_style: Prop<TextPartStyle>,
    /// Draws each item's content (`gpui-base`'s item slot) from what the
    /// item is, never its state (the item's classes are): month and
    /// weekday names, today's mark, the range's band (`group-data-range-*:`).
    pub render_item: Prop<Option<Renderer<CalendarEntry>>>,
}

/// The events of a [`Calendar`].
#[derive(Debug, Clone, PartialEq, Event)]
#[non_exhaustive]
pub enum CalendarEvent {
    /// The user picked a complete value (`gpui-base`'s `Selected`): a day,
    /// or a range's end. A `value` the app passes is never reported.
    #[args(value)]
    Change(Date),
    /// The user started a range (`[start, null]`): the first press, or a
    /// press that starts it again. It shows half picked until a press ends
    /// it, which `onChange` reports. An app that sets `value` to it owns
    /// it: a value the app sets next (the one before, on a Cancel)
    /// replaces it.
    #[args(value)]
    ChangeStart(Date),
}

/// Which view the calendar shows (`gpui-base`'s `CalendarView`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Day,
    Month,
    Year,
}

/// The first day the weeks of `month` (the first of it) show, the weeks
/// starting on `first_day` (`0` Sunday).
fn first_shown(month: NaiveDate, first_day: u32) -> NaiveDate {
    let offset = (month.weekday().num_days_from_sunday() + 7 - first_day % 7) % 7;
    month - Days::new(offset as u64)
}

/// The month of `day` (the first of it), for a page of the calendar. Two
/// years from either end of the dates there are, so the months and the days
/// around the page exist too: a value may be any date the app's data holds.
fn month_of(day: NaiveDate) -> NaiveDate {
    let first = NaiveDate::from_ymd_opt(NaiveDate::MIN.year() + 2, 1, 1);
    let last = NaiveDate::from_ymd_opt(NaiveDate::MAX.year() - 2, 12, 1);
    let day = day.clamp(first.unwrap_or(day), last.unwrap_or(day));
    day.with_day(1).unwrap_or(day)
}

/// How many weeks show `month` (the first of it), starting on `first_day`:
/// four to six.
fn week_count(month: NaiveDate, first_day: u32) -> usize {
    let next = month + Months::new(1);
    (((next - first_shown(month, first_day)).num_days() + 6) / 7) as usize
}

/// The weeks that show `month` (the first of it), starting on
/// `first_day` (`0` Sunday): whole weeks, the days of the months around
/// it filling the first and the last.
pub(crate) fn weeks(month: NaiveDate, first_day: u32) -> Vec<[NaiveDate; 7]> {
    let start = first_shown(month, first_day);
    (0..week_count(month, first_day))
        .map(|w| std::array::from_fn(|d| start + Days::new((w * 7) as u64 + d as u64)))
        .collect()
}

/// Today where the app runs: the engine's clock in the local time zone.
pub(crate) fn today() -> NaiveDate {
    let ms = nsh_core::time::unix_ms();
    let utc = chrono::DateTime::from_timestamp_millis(ms as i64).unwrap_or_default();
    #[cfg(not(target_arch = "wasm32"))]
    {
        use chrono::TimeZone;
        chrono::Local
            .from_utc_datetime(&utc.naive_utc())
            .date_naive()
    }
    #[cfg(target_arch = "wasm32")]
    {
        #[link(wasm_import_module = "nsh")]
        unsafe extern "C" {
            /// The offset of local time at `ms` in seconds east of UTC
            /// (`nsh.js` `localOffset`, the browser's).
            fn local_offset(ms: f64) -> f64;
        }
        // SAFETY: a pure host function.
        let east = unsafe { local_offset(ms) };
        let east = if east.is_finite() { east as i64 } else { 0 };
        (utc + chrono::TimeDelta::try_seconds(east).unwrap_or_default()).date_naive()
    }
}

/// What a calendar's grid takes: the props of a `Calendar`, or the ones a
/// `DatePicker` passes on.
#[derive(Clone, Copy)]
pub(crate) struct Config {
    pub(crate) default_month: Prop<Option<CalendarMonth>>,
    pub(crate) number_of_months: Prop<u32>,
    pub(crate) first_day_of_week: Prop<u32>,
    pub(crate) disabled_matcher: Prop<Option<Matcher>>,
    pub(crate) year_range: Prop<Option<YearRange>>,
    pub(crate) previous_accessibility_label: Prop<Option<SharedString>>,
    pub(crate) next_accessibility_label: Prop<Option<SharedString>>,
    pub(crate) header_class: Prop<Option<SharedString>>,
    pub(crate) header_style: Prop<Style>,
    pub(crate) body_class: Prop<Option<SharedString>>,
    pub(crate) body_style: Prop<Style>,
    pub(crate) month_class: Prop<Option<SharedString>>,
    pub(crate) month_style: Prop<Style>,
    pub(crate) row_class: Prop<Option<SharedString>>,
    pub(crate) row_style: Prop<Style>,
    pub(crate) item_class: Prop<Option<SharedString>>,
    pub(crate) item_style: Prop<TextPartStyle>,
    pub(crate) render_item: Prop<Option<Renderer<CalendarEntry>>>,
}

/// Where a key moves the keyboard from a day, the week starting on the
/// given day (`0` Sunday).
type Step = fn(NaiveDate, u32) -> Option<NaiveDate>;

/// A calendar's state (`gpui-base`'s `CalendarState`): what it shows and
/// the value as the user left it.
#[derive(Clone, Copy)]
pub(crate) struct Grid {
    config: Config,
    /// The committed value: the app's controlled value, or the calendar's own.
    value: Memo<Date>,
    /// An in-progress half range (`!Date::is_complete`) held locally until
    /// completed or replaced by a change to [`Grid::value`].
    draft: Signal<Option<Date>>,
    /// The value the user just picked and the day pressed: the value coming
    /// back shows that day, not the start of its range.
    picked: Stored<Option<(Date, NaiveDate)>>,
    view: Signal<Mode>,
    /// The first shown month (its first day).
    page: Signal<NaiveDate>,
    /// The first year of the shown page of years.
    year_page: Signal<i32>,
    today: NaiveDate,
    /// The day the keyboard is on while the days have the focus.
    cursor: Signal<Option<NaiveDate>>,
    /// The day a half range's preview reaches to ([`Marks::of`]): the
    /// enabled day the mouse moved over or the keyboard moved to, whichever
    /// came last. It stays when the mouse leaves the days: the keyboard's
    /// day is not the user's aim unless the keyboard moves (a date picker
    /// opening on the desktops puts it on today).
    reach: Signal<Option<NaiveDate>>,
    /// The day to give the focus to once it is made.
    focus_to: Signal<Option<NaiveDate>>,
    /// The days' stop of Tab as each day reads it ([`Grid::is_stop`]).
    stop_lit: Stored<[Signal<Option<NaiveDate>>; LIT]>,
    /// A day has the keyboard focus.
    days_focused: Signal<bool>,
    /// The cell with the keyboard focus (its month's offset times
    /// [`CELLS`], plus its place).
    focused_cell: Stored<Option<usize>>,
    /// A day asked for the focus while another has it: the other's blur is
    /// the keyboard moving, not leaving the days.
    moving: Stored<bool>,
    /// The month (its number) or the year the keyboard is on while an item
    /// of the month or the year view has the focus.
    pick_cursor: Signal<Option<i32>>,
    /// The month or the year to give the focus to once its item is made.
    pick_focus_to: Signal<Option<i32>>,
    /// An item of the month or the year view has the keyboard focus.
    picker_focused: Signal<bool>,
    /// The place of the month or the year view's item with the focus.
    picker_cell: Stored<Option<usize>>,
    /// An item of the view asked for the focus while another has it: the
    /// other's blur is the keyboard moving, not leaving the view.
    picker_moving: Stored<bool>,
    /// The days the app's JS function disabled (of every month it was
    /// asked about), read after [`Grid::js_answered`].
    js_disabled: Stored<HashSet<NaiveDate>>,
    /// Changes when the app's JS function's answers change.
    js_answered: Signal<u64>,
    /// The calendar shows its terminal form ([`is_terminal`]).
    terminal: bool,
}

impl Grid {
    /// A grid showing `value` (tracked: a value the app sets turns the
    /// page to it, as `CalendarState::set_date`; a day the user picks does
    /// only when its month is not shown).
    pub(crate) fn new(config: Config, value: impl Fn() -> Date + 'static) -> Self {
        let today = today();
        let value = computed(value);
        let start = value.get_untracked();
        // Read once: the month is where the calendar starts, and the
        // header's turns are the user's from then on.
        let first = start
            .start()
            .or_else(|| config.default_month.get_untracked().map(|month| month.0))
            .unwrap_or(today);
        let shown_month = month_of(first);
        let grid = Self {
            config,
            value,
            draft: signal(None),
            picked: stored(None),
            view: signal(Mode::Day),
            page: signal(shown_month),
            year_page: signal(0),
            today,
            cursor: signal(None),
            reach: signal(None),
            focus_to: signal(None),
            stop_lit: stored(std::array::from_fn(|_| signal(None))),
            days_focused: signal(false),
            focused_cell: stored(None),
            moving: stored(false),
            pick_cursor: signal(None),
            pick_focus_to: signal(None),
            picker_focused: signal(false),
            picker_cell: stored(None),
            picker_moving: stored(false),
            js_disabled: stored(HashSet::new()),
            js_answered: signal(0),
            terminal: is_terminal(),
        };
        let first = stored(true);
        effect(move || {
            let date = value.get();
            if first.replace(false) {
                return;
            }
            untracked(|| {
                grid.draft.set(None);
                match grid.picked.replace(None) {
                    Some((value, day)) if value == date => grid.show(day),
                    _ => grid.turn_to(date),
                }
            });
        });
        grid.light_stop();
        grid.ask_js();
        grid
    }

    /// Keeps [`Grid::stop_lit`] on the stop: a move of it notifies the two
    /// days it leaves and reaches, not every day (Solid's
    /// `createSelector`).
    fn light_stop(self) {
        let stop = untracked(|| self.stop());
        self.lit_of(stop).set(Some(stop));
        let was = stored(stop);
        effect(move || {
            let stop = self.stop();
            let old = was.replace(stop);
            if old != stop {
                untracked(|| {
                    batch(|| {
                        self.lit_of(old).set(None);
                        self.lit_of(stop).set(Some(stop));
                    })
                });
            }
        });
    }

    /// The signal of [`Grid::stop_lit`] that holds `day` while it is the
    /// stop.
    fn lit_of(self, day: NaiveDate) -> Signal<Option<NaiveDate>> {
        let at = day.num_days_from_ce().rem_euclid(LIT as i32) as usize;
        self.stop_lit.with(|lit| lit[at])
    }

    /// Whether `day` is the days' stop of Tab (tracked: a move of the stop
    /// notifies only the days it leaves and reaches, with the days shown
    /// fewer than [`LIT`] apart).
    fn is_stop(self, day: NaiveDate) -> bool {
        self.lit_of(day).get() == Some(day)
    }

    /// The value shown on the grid (tracked): an in-progress half range, else
    /// the committed value.
    fn shown(self) -> Date {
        self.draft.get().unwrap_or_else(|| self.value.get())
    }

    /// Untracked [`Grid::shown`].
    fn shown_untracked(self) -> Date {
        self.draft
            .get_untracked()
            .unwrap_or_else(|| self.value.get_untracked())
    }

    /// Turns the calendar to `date`'s month when it has one.
    fn turn_to(self, date: Date) {
        if let Some(start) = date.start() {
            self.page.set(month_of(start));
        }
    }

    /// Turns the calendar to `day`'s month unless it is shown.
    fn show(self, day: NaiveDate) {
        if !self.shows(day) {
            self.turn_to(day.into());
        }
    }

    fn months(self) -> u32 {
        self.config.number_of_months.get().max(1)
    }

    /// The effective `[start, end)` year range, falling back to the default
    /// 100-year span when unset or degenerate (`start >= end`) so callers can
    /// rely on `start < end` and `end > i32::MIN`.
    fn years(self) -> YearRange {
        self.config
            .year_range
            .get()
            .filter(|r| r.start < r.end)
            .unwrap_or(YearRange {
                start: self.today.year() - 50,
                end: self.today.year() + 50,
            })
    }

    /// Whether `date` cannot be picked (tracked).
    fn disabled(self, date: NaiveDate) -> bool {
        self.config.disabled_matcher.with(|m| match m {
            None => false,
            Some(m) => m.matched(&date).unwrap_or_else(|| {
                self.js_answered.with(|_| ());
                self.js_disabled.with(|d| d.contains(&date))
            }),
        })
    }

    /// Asks the app's JS function about the shown days it was not asked
    /// about yet, all in the next JS turn: a turn of the months asks only
    /// the days that came. The function is pure, so its answers stay while
    /// it does; a new function is asked again.
    fn ask_js(self) {
        effect(move || {
            let Some(Matcher::Js(f)) = self.config.disabled_matcher.get() else {
                self.js_disabled.with(HashSet::clear);
                return;
            };
            // What this function was asked, and whether it answered yet:
            // its first answers replace the last function's.
            let asked = stored(HashSet::<NaiveDate>::new());
            let fresh = stored(true);
            // Its answers come in even once the months turned on.
            let owner = Owner::current();
            effect(move || {
                let page = self.page.get();
                let months = self.months();
                let first = self.config.first_day_of_week.get();
                let days: Vec<NaiveDate> = asked.with(|asked| {
                    (0..months)
                        .flat_map(|m| weeks(page + Months::new(m), first))
                        .flatten()
                        .filter(|d| asked.insert(*d))
                        .collect()
                });
                if days.is_empty() {
                    return;
                }
                let answers: Vec<_> = days.iter().map(|d| f.call_async(iso(*d))).collect();
                owner.run(|| {
                    spawn(async move {
                        let mut disabled = Vec::new();
                        for (day, answer) in days.into_iter().zip(answers) {
                            if answer.await.unwrap_or(false) {
                                disabled.push(day);
                            }
                        }
                        let cleared = fresh.replace(false)
                            && !self.js_disabled.with(std::mem::take).is_empty();
                        if cleared || !disabled.is_empty() {
                            self.js_disabled.with(|d| d.extend(disabled));
                            self.js_answered.update(|n| *n += 1);
                        }
                    });
                });
            });
        });
    }

    /// The user picked `day`: the new value, reported to `changed`
    /// whether complete (`CalendarState::activate_date`) or a range's
    /// start.
    fn pick(self, day: NaiveDate, changed: &dyn Fn(Date)) {
        if untracked(|| self.disabled(day)) {
            return;
        }
        let next = self.shown_untracked().picked(day);
        self.picked.replace(Some((next, day)));
        if !next.is_complete() {
            self.draft.set(Some(next));
            self.show(day);
            changed(next);
            return;
        }
        batch(|| {
            // Re-picking the already-committed date from an outside cell leaves
            // `value` unchanged so the value effect does not turn: turn here
            // before `changed` can close and dispose a DatePicker popup.
            if self.value.get_untracked() == next {
                self.show(day);
            }
            self.draft.set(None);
            changed(next);
        });
    }

    /// The days are on screen: their month is shown.
    fn shows(self, day: NaiveDate) -> bool {
        let first = self.page.get_untracked();
        let last = first + Months::new(untracked(|| self.months()));
        day >= first && day < last
    }

    /// The day the days' stop of Tab is on: the keyboard's (while shown
    /// and enabled), else the selected one shown, else today, else the
    /// first shown.
    fn stop(self) -> NaiveDate {
        let page = self.page.get();
        let last = page + Months::new(self.months());
        let shown = |d: &NaiveDate| *d >= page && *d < last;
        if let Some(day) = self.cursor.get().filter(shown)
            && !self.disabled(day)
        {
            return day;
        }
        let day = self
            .shown()
            .start()
            .filter(shown)
            .or(Some(self.today).filter(shown))
            .unwrap_or(page);
        // A disabled day takes no focus: the stop is the next day that
        // does, else the one before.
        if !self.disabled(day) {
            return day;
        }
        day.iter_days()
            .take_while(shown)
            .chain(day.iter_days().rev().take_while(shown))
            .find(|d| !self.disabled(*d))
            .unwrap_or(day)
    }

    /// The day the keys reach from `to`, a move from `from`: `to` itself,
    /// else, a disabled day taking no focus, the first that does stepping
    /// on by `skip` days (in the direction of the move, back toward `from`
    /// for Home and End), none past `from` nor further than a year.
    fn enabled_toward(self, to: NaiveDate, from: NaiveDate, skip: i64) -> Option<NaiveDate> {
        let mut day = to;
        for _ in 0..=366 / skip.unsigned_abs() {
            if day == from || !untracked(|| self.disabled(day)) {
                return Some(day);
            }
            day = day.checked_add_signed(chrono::TimeDelta::days(skip))?;
        }
        None
    }

    /// Gives the days' stop the keyboard focus once it is made (a date
    /// picker's popup opening on the desktops).
    pub(crate) fn focus_days(self) {
        self.focus_to.set(Some(untracked(|| self.stop())));
    }

    /// Moves the keyboard to `day`, turning the months to it.
    fn move_to(self, day: NaiveDate) {
        batch(|| {
            if !self.shows(day) {
                let first = self.page.get_untracked();
                let month = month_of(day);
                self.page.set(if day < first {
                    month
                } else {
                    month_of(month - Months::new(untracked(|| self.months()) - 1))
                });
            }
            self.cursor.set(Some(day));
            self.focus_to.set(Some(day));
        });
    }

    /// The day keys while a day has the focus: bound when the focus comes
    /// to the days and kept while it moves among them. The weeks run from
    /// the right in a right-to-left layout, where Left is the next day and
    /// Right the previous.
    fn bind_keys(self, changed: Rc<dyn Fn(Date)>) {
        effect(move || {
            if !self.days_focused.get() {
                return;
            }
            let rtl = layout_rtl();
            // A disabled day takes no focus (and a focus sent to one would
            // leave the days, unbinding these keys): a move past it goes on
            // to the next day that takes it, `skip` days at a time.
            let by = move |f: Step, skip: i64| {
                move |_: &str| {
                    let first_day = self.config.first_day_of_week.get_untracked();
                    let from = untracked(|| self.stop());
                    if let Some(day) =
                        f(from, first_day).and_then(|to| self.enabled_toward(to, from, skip))
                    {
                        self.move_to(day);
                    }
                }
            };
            let keys: [(&str, Step, i64); 10] = [
                ("left", |d, _| d.pred_opt(), -1),
                ("right", |d, _| d.succ_opt(), 1),
                ("up", |d, _| d.checked_sub_days(Days::new(7)), -7),
                ("down", |d, _| d.checked_add_days(Days::new(7)), 7),
                (
                    "home",
                    |d, f| {
                        let back = (d.weekday().num_days_from_sunday() + 7 - f % 7) % 7;
                        d.checked_sub_days(Days::new(back as u64))
                    },
                    1,
                ),
                (
                    "end",
                    |d, f| {
                        let back = (d.weekday().num_days_from_sunday() + 7 - f % 7) % 7;
                        d.checked_add_days(Days::new(6 - back as u64))
                    },
                    -1,
                ),
                ("pageup", |d, _| d.checked_sub_months(Months::new(1)), -1),
                ("pagedown", |d, _| d.checked_add_months(Months::new(1)), 1),
                (
                    "shift+pageup",
                    |d, _| d.checked_sub_months(Months::new(12)),
                    -1,
                ),
                (
                    "shift+pagedown",
                    |d, _| d.checked_add_months(Months::new(12)),
                    1,
                ),
            ];
            for (key, f, skip) in keys {
                on_key_with(
                    &directed(key, rtl),
                    KeyOptions {
                        when: When::NotEditing,
                        repeat: true,
                        ..Default::default()
                    },
                    by(f, skip),
                );
            }
            for key in ["enter", "space"] {
                let changed = changed.clone();
                on_key_with(
                    key,
                    KeyOptions {
                        when: When::NotEditing,
                        repeat: false,
                        for_focus: true,
                        ..Default::default()
                    },
                    move |_| {
                        let day = untracked(|| self.stop());
                        self.pick(day, &*changed);
                    },
                );
            }
        });
    }

    /// The first year of the page of years with `year` (the pages run on
    /// from [`YearRange::start`] [`YEARS_PER_PAGE`] at a time).
    fn year_page_of(self, year: i32) -> i32 {
        let start = i64::from(self.years().start);
        let step = YEARS_PER_PAGE as i64;
        (start + (i64::from(year) - start).div_euclid(step) * step) as i32
    }

    /// Whether `page` starts a valid aligned page within `years`.
    fn year_page_valid(years: YearRange, page: i32) -> bool {
        (years.start..years.end).contains(&page)
            && (i64::from(page) - i64::from(years.start)).rem_euclid(YEARS_PER_PAGE as i64) == 0
    }

    /// The first year of the shown year page, realigned to `years` when
    /// `page` is out of range or misaligned after a `year_range` update.
    fn realign_year_page(self, years: YearRange, page: i32) -> i32 {
        if Self::year_page_valid(years, page) {
            return page;
        }
        let year = self
            .pick_cursor
            .get_untracked()
            .unwrap_or_else(|| self.page.get_untracked().year())
            .clamp(years.start, years.end - 1);
        self.year_page_of(year)
    }

    /// The first year of the shown year page (tracked), always aligned within
    /// [`Grid::years`].
    fn aligned_year_page(self) -> i32 {
        self.realign_year_page(self.years(), self.year_page.get())
    }

    /// How many years a row of the year view has.
    fn years_per_row(self) -> i32 {
        match self.terminal {
            true => TERMINAL_YEARS_PER_ROW as i32,
            false => YEARS_PER_ROW as i32,
        }
    }

    /// The years the shown page holds: within the effective year range
    /// (`years.start..years.end`).
    fn page_years(self) -> std::ops::Range<i32> {
        let years = self.years();
        let page = self.aligned_year_page();
        let start = page.max(years.start);
        let end = page.saturating_add(YEARS_PER_PAGE as i32).min(years.end);
        start..end
    }

    /// How many items a row of the month or the year view has.
    fn pick_per_row(self) -> i32 {
        match self.view.get_untracked() {
            Mode::Month => MONTHS_PER_ROW as i32,
            _ => self.years_per_row(),
        }
    }

    /// The first and the last month or year of the row of the month or the
    /// year view with `value`.
    fn pick_row(self, value: i32) -> (i32, i32) {
        let per = self.pick_per_row();
        let (first, last) = match self.view.get_untracked() {
            Mode::Month => (1, 12),
            _ => {
                let years = self.years();
                let page = self.aligned_year_page();
                (page.max(years.start), years.end - 1)
            }
        };
        let start = first + (value - first).div_euclid(per) * per;
        (start.max(first), (start + per - 1).min(last))
    }

    /// The month or the year view's stop of Tab (tracked): the keyboard's
    /// month or year, else the shown one, else (a page of years without
    /// it) the page's first.
    fn pick_stop(self) -> i32 {
        if self.view.get() == Mode::Month {
            return self
                .pick_cursor
                .get()
                .filter(|m| (1..=12).contains(m))
                .unwrap_or_else(|| self.page.with(NaiveDate::month) as i32);
        }
        let range = self.years();
        let years = self.page_years();
        let shown = self.page.with(NaiveDate::year);
        self.pick_cursor
            .get()
            .filter(|y| years.contains(y))
            .or(Some(shown).filter(|y| years.contains(y)))
            .unwrap_or_else(|| {
                if !years.is_empty() {
                    years.start
                } else {
                    shown.clamp(range.start, range.end - 1)
                }
            })
    }

    /// Picks month or year `value` of the month or the year view: the days
    /// of that month show, the keyboard's focus handed to them with
    /// `refocus`.
    fn choose(self, value: i32, refocus: bool) {
        let is_month = self.view.get_untracked() == Mode::Month;
        if !is_month {
            let years = untracked(|| self.years());
            if !(years.start..years.end).contains(&value) {
                return;
            }
        }
        self.page.update(|p| {
            let (year, month) = if is_month {
                (p.year(), value as u32)
            } else {
                (value, p.month())
            };
            *p = NaiveDate::from_ymd_opt(year, month, 1).map_or(*p, month_of);
        });
        self.view.set(Mode::Day);
        if refocus {
            self.focus_days();
        }
    }

    /// The keys of the month and the year views while one of their items
    /// has the focus, as the days' ([`Grid::bind_keys`]): the arrows move a
    /// month or a year, or a row; Home and End to the row's ends; in the
    /// year view Page Up and Down a page, and a move past the page turns
    /// it; Return and Space pick.
    fn bind_pick_keys(self) {
        effect(move || {
            if !self.picker_focused.get() {
                return;
            }
            let rtl = layout_rtl();
            // Where a key moves the keyboard from `from`, `None` where the
            // view has no such move.
            type PickStep = fn(Grid, i32) -> Option<i32>;
            let keys: [(&str, PickStep); 8] = [
                ("left", |_, v| Some(v - 1)),
                ("right", |_, v| Some(v + 1)),
                ("up", |g, v| Some(v - g.pick_per_row())),
                ("down", |g, v| Some(v + g.pick_per_row())),
                ("home", |g, v| Some(g.pick_row(v).0)),
                ("end", |g, v| Some(g.pick_row(v).1)),
                ("pageup", |g, v| {
                    (g.view.get_untracked() == Mode::Year)
                        .then(|| v.saturating_sub(YEARS_PER_PAGE as i32).max(g.years().start))
                }),
                ("pagedown", |g, v| {
                    (g.view.get_untracked() == Mode::Year).then(|| {
                        v.saturating_add(YEARS_PER_PAGE as i32)
                            .min(g.years().end - 1)
                    })
                }),
            ];
            for (key, step) in keys {
                on_key_with(
                    &directed(key, rtl),
                    KeyOptions {
                        when: When::NotEditing,
                        repeat: true,
                        ..Default::default()
                    },
                    move |_| {
                        let from = untracked(|| self.pick_stop());
                        let Some(to) = untracked(|| step(self, from)) else {
                            return;
                        };
                        let fits = match self.view.get_untracked() {
                            Mode::Month => (1..=12).contains(&to),
                            _ => untracked(|| {
                                let years = self.years();
                                (years.start..years.end).contains(&to)
                            }),
                        };
                        if !fits || to == from {
                            return;
                        }
                        batch(|| {
                            if self.view.get_untracked() == Mode::Year
                                && !untracked(|| self.page_years()).contains(&to)
                            {
                                self.year_page.set(untracked(|| self.year_page_of(to)));
                            }
                            self.pick_cursor.set(Some(to));
                            self.pick_focus_to.set(Some(to));
                        });
                    },
                );
            }
            for key in ["enter", "space"] {
                on_key_with(
                    key,
                    KeyOptions {
                        when: When::NotEditing,
                        repeat: false,
                        for_focus: true,
                        ..Default::default()
                    },
                    move |_| self.choose(untracked(|| self.pick_stop()), true),
                );
            }
        });
    }
}

/// Makes a calendar: the header and the body of `grid`, reporting each
/// pick to `changed`: a complete value, or a range's start
/// ([`Date::is_complete`] tells them apart).
pub(crate) fn calendar_view(grid: Grid, changed: Rc<dyn Fn(Date)>) -> Vec<AnyElement> {
    let config = grid.config;
    grid.bind_keys(changed.clone());
    grid.bind_pick_keys();
    // A change of view tears down the previous view's items without firing
    // `on_blur`: release both grids' focus state here so their shortcuts
    // unbind. Keep a pending `focus_to` when entering the day view (set before
    // mount by `DatePicker` or by `choose`), clearing it when leaving.
    effect(move || {
        let view = grid.view.get();
        untracked(|| {
            grid.picker_cell.replace(None);
            grid.picker_moving.replace(false);
            grid.focused_cell.replace(None);
            grid.moving.replace(false);
            batch(|| {
                grid.pick_focus_to.set(None);
                grid.picker_focused.set(false);
                if view != Mode::Day {
                    grid.focus_to.set(None);
                }
                grid.days_focused.set(false);
            });
        });
    });
    // Realign the year page and picker focus when `year_range` changes while
    // the year view is open so the grid stays aligned, non-empty, and in range.
    effect(move || {
        if grid.view.get() != Mode::Year {
            return;
        }
        let years = grid.years();
        untracked(|| {
            let current = grid.year_page.get_untracked();
            let aligned = grid.realign_year_page(years, current);
            let page_end = aligned.saturating_add(YEARS_PER_PAGE as i32).min(years.end);
            let page_range = aligned..page_end;

            let picker_focused = grid.picker_focused.get_untracked();
            let cursor = grid.pick_cursor.get_untracked();
            let focus_to = grid.pick_focus_to.get_untracked();

            let next_cursor = if picker_focused {
                let target = cursor
                    .unwrap_or_else(|| grid.page.get_untracked().year())
                    .clamp(page_range.start, page_range.end - 1);
                Some(target)
            } else {
                cursor.filter(|y| page_range.contains(y))
            };

            let next_focus_to = if let Some(target) = next_cursor.filter(|_| picker_focused) {
                let target_cell = (target - aligned) as usize;
                if grid.picker_cell.get() != Some(target_cell) {
                    Some(target)
                } else {
                    focus_to.filter(|y| page_range.contains(y))
                }
            } else {
                focus_to.filter(|y| page_range.contains(y))
            };

            if current != aligned || cursor != next_cursor || focus_to != next_focus_to {
                batch(|| {
                    if current != aligned {
                        grid.year_page.set(aligned);
                    }
                    if cursor != next_cursor {
                        grid.pick_cursor.set(next_cursor);
                    }
                    if focus_to != next_focus_to {
                        grid.pick_focus_to.set(next_focus_to);
                    }
                });
            }
        });
    });
    // Shrinking `number_of_months` drops trailing months' day cells without
    // firing `on_blur`, while earlier months reconcile in place and keep their
    // focus: release day-grid focus only if the focused cell belonged to a
    // dropped month, and drop any pending `focus_to` outside the shown months.
    effect(move || {
        let months = grid.months() as usize;
        untracked(|| {
            let limit = months.saturating_mul(CELLS);
            let dropped_focus = grid.focused_cell.get().is_some_and(|id| id >= limit);
            let dropped_target = grid
                .focus_to
                .get_untracked()
                .is_some_and(|day| !grid.shows(day));
            if dropped_focus {
                grid.focused_cell.replace(None);
                grid.moving.replace(false);
            }
            if dropped_focus || dropped_target {
                batch(|| {
                    if dropped_target {
                        grid.focus_to.set(None);
                    }
                    if dropped_focus {
                        grid.days_focused.set(false);
                    }
                });
            }
        });
    });
    // Leaving the months or the years forgets where the keyboard was
    // there: the stop goes back to the shown one.
    effect(move || {
        if !grid.picker_focused.get() {
            untracked(|| grid.pick_cursor.set(None));
        }
    });
    // Leaving the days for the rest of the calendar forgets where the
    // keyboard was: the stop goes back to the selected day.
    effect(move || {
        if !grid.days_focused.get() {
            untracked(|| grid.cursor.set(None));
        }
    });
    // A move of the keyboard takes a half range's preview to its day, as
    // the mouse does to the day it moves over: the later one wins, and the
    // preview stays where it was left (React Aria's highlighted range).
    effect(move || {
        if let Some(day) = grid.cursor.get() {
            untracked(|| grid.reach.set(Some(day)));
        }
    });

    let titles = dynamic(move || {
        let months = grid.months();
        if months == 1 {
            return vec![
                toggle(grid, CalendarItemKind::MonthToggle),
                toggle(grid, CalendarItemKind::YearToggle),
            ];
        }
        (0..months).map(|m| title(grid, m)).collect()
    });
    // A terminal's header is `cal`'s: the month and the year together,
    // between the arrows at the calendar's ends.
    let titles = match grid.terminal {
        true => view()
            .flex_row()
            .gap(cells(1))
            .style_when(move || grid.months() > 1, |s| s.gap(cells(MONTH_GAP)))
            .child(titles)
            .into_element(),
        false => titles.into_element(),
    };
    let header = view()
        .flex_row()
        .items_center()
        .justify_between()
        .app_class(config.header_class)
        .inline_style(config.header_style)
        .child(nav(grid, CalendarItemKind::Previous))
        .child(titles)
        .child(nav(grid, CalendarItemKind::Next));

    // Made again only when the view or the number of months changes: a
    // turn of the months or of the years changes what the items show.
    let body = dynamic(move || match grid.view.get() {
        Mode::Day => {
            let months = grid.months();
            let changed = changed.clone();
            view()
                .flex_row()
                .when(grid.terminal, |v| v.gap(cells(MONTH_GAP)))
                .app_class(config.body_class)
                .inline_style(config.body_style)
                .children(
                    (0..months)
                        .map(|m| month(grid, m, changed.clone()))
                        .collect::<Vec<_>>(),
                )
                .into_element()
        }
        Mode::Month => centered(
            grid,
            rows(
                grid,
                (1..=12)
                    .map(|m| picker_item(grid, CalendarItemKind::Month, m as usize))
                    .collect(),
                MONTHS_PER_ROW,
            ),
        ),
        Mode::Year => centered(grid, year_view(grid)),
    });
    vec![header.into_element(), body]
}

/// The month or the year view, in a terminal centered in the width of the
/// day view's months: the calendar (a date picker's popup with it) keeps
/// its width as the view changes, and the header its arrows at the ends.
fn centered(grid: Grid, body: AnyElement) -> AnyElement {
    match grid.terminal {
        true => {
            let months = grid.months() as usize;
            let width = months * MONTH_CELLS + months.saturating_sub(1) * 2 * MONTH_GAP_CELLS;
            view()
                .w(cells(width))
                .flex_none()
                .items_center()
                .child(body)
                .into_element()
        }
        false => body,
    }
}

/// `items` in rows of `per_row`: the month view.
fn rows(grid: Grid, items: Vec<AnyElement>, per_row: usize) -> AnyElement {
    let config = grid.config;
    let mut rows = Vec::new();
    let mut items = items.into_iter().peekable();
    while items.peek().is_some() {
        let mut row: Vec<_> = items.by_ref().take(per_row).collect();
        // A short last row keeps the columns of the others.
        while row.len() < per_row {
            row.push(filler(grid).into_element());
        }
        rows.push(
            view()
                .flex_row()
                .when(grid.terminal, |v| v.gap(cells(1)))
                .app_class(config.row_class)
                .inline_style(config.row_style)
                .children(row)
                .into_element(),
        );
    }
    view()
        .app_class(config.body_class)
        .inline_style(config.body_style)
        .children(rows)
        .into_element()
}

/// The year view: a page of years in rows of [`YEARS_PER_ROW`] (in a
/// terminal [`TERMINAL_YEARS_PER_ROW`]), each place showing the year it
/// holds on the page (a turn of the pages changes the numbers); places past
/// the last year are empty, and rows of them go.
fn year_view(grid: Grid) -> AnyElement {
    let config = grid.config;
    let per_row = match grid.terminal {
        true => TERMINAL_YEARS_PER_ROW,
        false => YEARS_PER_ROW,
    };
    let page = computed(move || grid.aligned_year_page());
    let years = computed(move || grid.years());
    let holds = move |at: usize| {
        let years = years.get();
        page.get()
            .checked_add(at as i32)
            .is_some_and(|year| year >= years.start && year < years.end)
    };
    let row = move |r: usize| {
        let first = r * per_row;
        view()
            .flex_row()
            .app_class(config.row_class)
            .inline_style(config.row_style)
            .children(
                (first..first + per_row)
                    .map(|at| {
                        // A short last row keeps the columns of the others.
                        when(
                            move || holds(at),
                            move || picker_item(grid, CalendarItemKind::Year, at),
                        )
                        .otherwise(move || filler(grid))
                        .into_element()
                    })
                    .collect::<Vec<_>>(),
            )
    };
    view()
        .app_class(config.body_class)
        .inline_style(config.body_style)
        .children(
            (0..YEARS_PER_PAGE.div_ceil(per_row))
                .map(|r| match r {
                    // A page starts at a year of the range.
                    0 => row(r).into_element(),
                    _ => when(move || holds(r * per_row), move || row(r)).into_element(),
                })
                .collect::<Vec<_>>(),
        )
        .into_element()
}

/// How many Cells a terminal calendar's day column is: a day's number,
/// right-aligned (`cal`'s grid).
const DAY_CELLS: usize = 2;
/// How many blank Cells part two day columns: the terminal's layout keeps
/// two between controls side by side, which read as words.
const DAY_GAP: usize = 2;
/// The gap and the padding that part two months of a terminal calendar,
/// in Cells' points (24pt: two columns each).
const MONTH_GAP: usize = 3;
/// The blank columns [`MONTH_GAP`]'s padding makes.
const MONTH_GAP_CELLS: usize = 2;
/// How wide a month of a terminal calendar is, in Cells: seven day
/// columns [`DAY_GAP`] apart.
const MONTH_CELLS: usize = 7 * DAY_CELLS + 6 * DAY_GAP;

/// `n` Cells of a terminal's grid.
fn cells(n: usize) -> Points {
    cell_width() * n as f32
}

/// A short row's place for an item it does not have: the share of the
/// width an item takes (none in a terminal, whose items keep their own).
fn filler(grid: Grid) -> View {
    view().when(!grid.terminal, |v| v.flex_1())
}

/// A day column's place in a row of a month: an equal share of the width,
/// or in a terminal [`DAY_CELLS`] Cells, its content right-aligned.
trait Column {
    fn column(self, grid: Grid) -> Self;
}

impl Column for View {
    fn column(self, grid: Grid) -> Self {
        match grid.terminal {
            true => self.w(cells(DAY_CELLS)).flex_none().items_end(),
            false => self.flex_1(),
        }
    }
}

/// The shown year and month, `offset` months on.
fn page_at(grid: Grid, offset: u32) -> NaiveDate {
    grid.page.get() + Months::new(offset)
}

/// An item's states, which its classes read: `selected` and `disabled`
/// (screen readers hear them too), and what screen readers call it.
#[derive(Clone, Copy)]
struct States {
    selected: Memo<bool>,
    disabled: Memo<bool>,
    /// A button, but for the labels that take no press.
    role: AccessibilityRole,
}

impl States {
    /// A label that takes no press, `role` for screen readers (a weekday
    /// heads its column, a month's title its month): neither selected nor
    /// disabled, as nothing about it is unavailable (screen readers, and
    /// terminals without colors, would call a disabled one so).
    fn label(role: AccessibilityRole) -> Self {
        Self {
            selected: computed(|| false),
            disabled: computed(|| false),
            role,
        }
    }
}

/// An item that screen readers call `label`: what the app's `renderItem`
/// draws of `entry`, under the key `key` gives, else `content` (the label
/// when `None`); its states are its classes'. The app's function draws
/// nothing while `shown` says the item is hidden (a row of days the month
/// does not use), and draws again only when the entry (or the key)
/// changes.
fn item(
    grid: Grid,
    key: impl Fn() -> SharedString + 'static,
    entry: Memo<CalendarEntry>,
    states: States,
    label: impl Fn() -> SharedString + 'static,
    content: Option<Rc<dyn Fn() -> SharedString>>,
    shown: Option<Memo<bool>>,
) -> View {
    let config = grid.config;
    // A terminal draws the numbers and glyphs itself (the days, the years,
    // Previous and Next), as text on the grid; the app's function draws
    // the labels it names (the weekdays, the toggles, the months).
    let own = grid.terminal
        && matches!(
            untracked(|| entry.with(|e| e.kind)),
            CalendarItemKind::Day
                | CalendarItemKind::Year
                | CalendarItemKind::Previous
                | CalendarItemKind::Next
        );
    let custom = computed(move || !own && config.render_item.with(Option::is_some));
    let label = Rc::new(label);
    let content = content.unwrap_or_else(|| label.clone());
    let key = Rc::new(key);
    let States {
        selected,
        disabled,
        role,
    } = states;
    view()
        .role(role)
        .disabled(disabled)
        .accessibility_state(move || AccessibilityState {
            selected: selected.get(),
            disabled: disabled.get(),
            ..AccessibilityState::default()
        })
        .label(move || label())
        .when(!grid.terminal, |v| {
            v.app_class(config.item_class)
                .inline_style(move || config.item_style.get())
        })
        .child(dynamic(move || {
            if custom.get() {
                let key = key.clone();
                return dynamic(move || {
                    if !shown.is_none_or(|shown| shown.get()) {
                        return None;
                    }
                    let render = config.render_item.get()?;
                    Some(render.render(key(), entry.get()))
                });
            }
            let content = content.clone();
            text(move || content()).into_element()
        }))
}

/// Previous or Next.
fn nav(grid: Grid, kind: CalendarItemKind) -> AnyElement {
    let config = grid.config;
    let previous = kind == CalendarItemKind::Previous;
    let disabled = computed(move || match grid.view.get() {
        Mode::Day => false,
        Mode::Month => true,
        Mode::Year => {
            let years = grid.years();
            let page = grid.aligned_year_page();
            if previous {
                page <= years.start
            } else {
                page.saturating_add(YEARS_PER_PAGE as i32) >= years.end
            }
        }
    });
    let entry = computed(move || CalendarEntry {
        kind,
        ..CalendarEntry::default()
    });
    let states = States {
        selected: computed(|| false),
        disabled,
        role: AccessibilityRole::Button,
    };
    let label = if previous {
        config.previous_accessibility_label
    } else {
        config.next_accessibility_label
    };
    let key: SharedString = if previous { "previous" } else { "next" }.into();
    item(
        grid,
        move || key.clone(),
        entry,
        states,
        move || {
            label
                .get()
                .unwrap_or_else(|| if previous { "‹" } else { "›" }.into())
        },
        grid.terminal.then(|| -> Rc<dyn Fn() -> SharedString> {
            Rc::new(move || if previous { "‹" } else { "›" }.into())
        }),
        None,
    )
    .on_press(move || {
        if disabled.get_untracked() {
            return;
        }
        let step = |forward: bool| match grid.view.get_untracked() {
            Mode::Day => grid.page.update(|p| {
                *p = month_of(if forward {
                    *p + Months::new(1)
                } else {
                    *p - Months::new(1)
                })
            }),
            _ => {
                let years = untracked(|| grid.years());
                let current = untracked(|| grid.aligned_year_page());
                let step = YEARS_PER_PAGE as i32;
                let target = if forward {
                    current.saturating_add(step).min(years.end - 1)
                } else {
                    current.saturating_sub(step).max(years.start)
                };
                grid.year_page.set(untracked(|| grid.year_page_of(target)));
            }
        };
        step(!previous);
    })
    .into_element()
}

/// The month or the year toggle of a one-month calendar.
fn toggle(grid: Grid, kind: CalendarItemKind) -> AnyElement {
    let month = kind == CalendarItemKind::MonthToggle;
    let opens = if month { Mode::Month } else { Mode::Year };
    let entry = computed(move || {
        let page = grid.page.get();
        CalendarEntry {
            kind,
            value: if month {
                page.month() as i32
            } else {
                page.year()
            },
            year: page.year(),
            month: if month { page.month() } else { 0 },
            ..CalendarEntry::default()
        }
    });
    let states = States {
        selected: computed(move || grid.view.get() == opens),
        disabled: computed(|| false),
        role: AccessibilityRole::Button,
    };
    let key: SharedString = if month { "month-toggle" } else { "year-toggle" }.into();
    item(
        grid,
        move || key.clone(),
        entry,
        states,
        move || entry.with(|e| e.value.to_string().into()),
        None,
        None,
    )
    .on_press(move || {
        let next = if grid.view.get_untracked() == opens {
            Mode::Day
        } else {
            opens
        };
        batch(|| {
            if next == Mode::Year {
                // The page of years with the shown one.
                let years = grid.years();
                let year = grid
                    .page
                    .get_untracked()
                    .year()
                    .clamp(years.start, years.end - 1);
                grid.year_page.set(grid.year_page_of(year));
            }
            grid.view.set(next);
        });
    })
    .into_element()
}

/// The title of month `offset` of a calendar of several: a month toggle
/// that takes no press, its month's header (`gpui-base` shows each month's
/// label there).
fn title(grid: Grid, offset: u32) -> AnyElement {
    let entry = computed(move || {
        let page = page_at(grid, offset);
        CalendarEntry {
            kind: CalendarItemKind::MonthToggle,
            value: page.month() as i32,
            year: page.year(),
            month: page.month(),
            ..CalendarEntry::default()
        }
    });
    let key: SharedString = format!("title-{offset}").into();
    item(
        grid,
        move || key.clone(),
        entry,
        States::label(AccessibilityRole::Header),
        move || entry.with(|e| format!("{} {}", e.month, e.year).into()),
        None,
        None,
    )
    // Over its month in a terminal: the month's width and the blank Cells
    // before it ([`month`]'s), less the arrow and its two blank Cells
    // beside the first and the last.
    .when(grid.terminal, |v| {
        let last = offset + 1 == untracked(|| grid.months());
        let lead = if offset > 0 { MONTH_GAP_CELLS } else { 0 };
        let arrows = 3 * (usize::from(offset == 0) + usize::from(last));
        v.w(cells(lead + MONTH_CELLS - arrows))
            .when(offset > 0, |v| v.pl(cells(MONTH_GAP)))
            .flex_none()
            .items_center()
    })
    .into_element()
}

/// A month of the month view (`at` its number), or the year at place `at`
/// of the year view's page.
fn picker_item(grid: Grid, kind: CalendarItemKind, at: usize) -> AnyElement {
    let is_month = kind == CalendarItemKind::Month;
    let value = move || {
        if is_month {
            at as i32
        } else {
            grid.aligned_year_page() + at as i32
        }
    };
    let entry = computed(move || {
        let value = value();
        CalendarEntry {
            kind,
            value,
            year: if is_month {
                grid.page.with(NaiveDate::year)
            } else {
                value
            },
            month: if is_month { value as u32 } else { 0 },
            ..CalendarEntry::default()
        }
    });
    let states = States {
        selected: computed(move || {
            let page = grid.page.get();
            if is_month {
                page.month() as i32 == value()
            } else {
                page.year() == value()
            }
        }),
        disabled: computed(|| false),
        role: AccessibilityRole::Button,
    };
    let key: SharedString = format!("{}-{at}", if is_month { "month" } else { "year" }).into();
    // The view is one stop of Tab, on the keyboard's month or year, else
    // the shown one ([`Grid::pick_stop`]); the arrows move the focus among
    // its items ([`Grid::bind_pick_keys`]).
    let is_stop = computed(move || value() == grid.pick_stop());
    let me = element_ref();
    let laid_out = signal(false);
    effect(move || {
        if !laid_out.get() || !is_stop.get() || grid.pick_focus_to.get() != Some(untracked(value)) {
            return;
        }
        untracked(|| {
            grid.pick_focus_to.set(None);
            let held = grid.picker_cell.get();
            if held == Some(at) {
                // The page of years turned under the item with the focus.
                return;
            }
            if held.is_some() {
                grid.picker_moving.replace(true);
            }
            me.focus();
        });
    });
    let focused = stored(false);
    item(
        grid,
        move || key.clone(),
        entry,
        states,
        move || entry.with(|e| e.value.to_string().into()),
        None,
        None,
    )
    .when(!grid.terminal, |v| v.flex_1())
    // A terminal's month numbers (without the app's labels) are right-aligned
    // in two Cells, as the days are: the rows are as wide as each other and
    // center as a block, `10 11 12` under `1 2 3`.
    .when(grid.terminal && is_month, |v| {
        v.min_w(cells(DAY_CELLS)).items_end()
    })
    .element_ref(&me)
    .on_layout(move |_: &Bounds<Points>| {
        if !laid_out.get_untracked() {
            laid_out.set(true);
        }
    })
    .focusable(move || is_stop.get())
    // The pressed item goes with its view: a keyboard pick (or a press
    // where presses take the focus) hands the focus on to the days' stop,
    // with the modality of the pick; a press that left the focus elsewhere
    // (macOS, iOS) leaves it there.
    .on_focus(move || {
        focused.replace(true);
        grid.picker_moving.replace(false);
        grid.picker_cell.replace(Some(at));
        batch(|| {
            grid.picker_focused.set(true);
            grid.pick_cursor.set(Some(untracked(value)));
        });
    })
    .on_blur(move || {
        focused.replace(false);
        match grid.picker_cell.get() {
            // Another item has the focus already.
            Some(held) if held != at => return,
            _ => grid.picker_cell.replace(None),
        };
        // The keyboard moves to another item, whose focus comes next: the
        // keys stay bound.
        if grid.picker_moving.replace(false) {
            return;
        }
        grid.picker_focused.set(false);
    })
    .on_press(move || grid.choose(untracked(value), focused.get()))
    .into_element()
}

/// Month `offset` of the day view: the weekdays over [`WEEKS`] rows of
/// cells. A turn of the months changes the dates the cells show (and hides
/// the rows past the month's weeks): it makes and drops no view.
fn month(grid: Grid, offset: u32, changed: Rc<dyn Fn(Date)>) -> AnyElement {
    let config = grid.config;
    let first_day = config.first_day_of_week;
    // The month (its first day), and the first day its weeks show.
    let page = computed(move || page_at(grid, offset));
    let start = computed(move || first_shown(page.get(), first_day.get()));
    let count = computed(move || week_count(page.get(), first_day.get()));
    let row = move || {
        view()
            .flex_row()
            .app_class(config.row_class)
            .inline_style(config.row_style)
    };
    // The weekdays are labels, which the terminal's layout keeps no
    // blank Cells between as it does the days' buttons: a gap of 24pt (two
    // columns) keeps them over their days.
    let weekdays = row().when(grid.terminal, |v| v.gap(cells(3))).children(
        (0..7)
            .map(|at| weekday(grid, offset, at))
            .collect::<Vec<_>>(),
    );
    let weeks = (0..WEEKS)
        .map(|w| {
            let shown = (w >= MIN_WEEKS).then(|| computed(move || w < count.get()));
            let week = row().children(
                (0..7)
                    .map(|d| {
                        let at = w * 7 + d;
                        let cell = Cell {
                            page,
                            start,
                            at,
                            id: offset as usize * CELLS + at,
                            shown,
                        };
                        day(grid, cell, changed.clone())
                    })
                    .collect::<Vec<_>>(),
            );
            match shown {
                Some(shown) => week.style_when(move || !shown.get(), |s| s.hidden()),
                None => week,
            }
            .into_element()
        })
        .collect::<Vec<_>>();
    view()
        .when(!grid.terminal, |v| v.flex_1())
        // The body's gap and as many blank Cells again: two months apart,
        // as their days are.
        .when(grid.terminal && offset > 0, |v| v.pl(cells(MONTH_GAP)))
        .app_class(config.month_class)
        .inline_style(config.month_style)
        .child(weekdays)
        .children(weeks)
        .into_element()
}

/// The weekday at place `at` of month `offset`'s weekdays.
fn weekday(grid: Grid, offset: u32, at: u32) -> AnyElement {
    let first_day = grid.config.first_day_of_week;
    let day = computed(move || ((first_day.get() + at) % 7) as i32);
    let entry = computed(move || CalendarEntry {
        kind: CalendarItemKind::Weekday,
        value: day.get(),
        ..CalendarEntry::default()
    });
    let key: SharedString = format!("weekday-{offset}-{at}").into();
    item(
        grid,
        move || key.clone(),
        entry,
        States::label(AccessibilityRole::ColumnHeader),
        move || day.get().to_string().into(),
        None,
        None,
    )
    .column(grid)
    .into_element()
}

/// What the value makes of a day.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Marks {
    /// The date, or a day of the range (its ends included, as React Aria's
    /// range calendar selects them); a half range's start.
    selected: bool,
    /// A complete range's start (`data-range-start`).
    start: bool,
    /// A complete range's end (`data-range-end`); a range of one day is
    /// both.
    end: bool,
    /// A day inside a complete range, not an end (`data-range-middle`).
    middle: bool,
    /// The range a pick would make of a half one, as [`Marks::start`],
    /// [`Marks::end`] and [`Marks::middle`] mark a complete one
    /// (`data-range-preview-start`, `-end`, `-middle`).
    preview: Span,
}

/// Where a day is in a range: its start, its end (a range of one day is
/// both), or a day between them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Span {
    start: bool,
    end: bool,
    middle: bool,
}

impl Span {
    fn of(day: NaiveDate, start: NaiveDate, end: NaiveDate) -> Self {
        Self {
            start: day == start,
            end: day == end,
            middle: day > start && day < end,
        }
    }
}

impl Marks {
    /// What `value` makes of `day`; while a range is half picked, the range
    /// a pick of `reach()`'s day would end it with (read only then, so the
    /// mouse and the keyboard change no day's marks otherwise).
    fn of(value: &Date, day: NaiveDate, reach: impl FnOnce() -> Option<NaiveDate>) -> Self {
        match *value {
            Date::Single(v) => Self {
                selected: v == Some(day),
                ..Self::default()
            },
            Date::Range(Some(start), Some(end)) => {
                let span = Span::of(day, start, end);
                Self {
                    selected: day >= start && day <= end,
                    start: span.start,
                    end: span.end,
                    middle: span.middle,
                    ..Self::default()
                }
            }
            // Half a range: its start is selected, and the range a pick
            // makes previews up to the day reached; a pick before the start
            // starts again, so none shows there.
            Date::Range(Some(start), None) => Self {
                selected: day == start,
                preview: reach()
                    .filter(|reach| *reach >= start)
                    .map(|reach| Span::of(day, start, reach))
                    .unwrap_or_default(),
                ..Self::default()
            },
            Date::Range(None, _) => Self::default(),
        }
    }
}

/// Where a day cell is: its month, the first day the month's weeks show,
/// its place among the month's cells and its id among the calendar's.
#[derive(Clone, Copy)]
struct Cell {
    page: Memo<NaiveDate>,
    start: Memo<NaiveDate>,
    at: usize,
    id: usize,
    /// Whether its row shows, for a row a month may not use.
    shown: Option<Memo<bool>>,
}

/// A day cell: the date at its place of its month's weeks, whichever month
/// shows.
fn day(grid: Grid, cell: Cell, changed: Rc<dyn Fn(Date)>) -> AnyElement {
    let Cell {
        page,
        start,
        at,
        id,
        shown,
    } = cell;
    let date = computed(move || start.get() + Days::new(at as u64));
    // Not a day of the month around it, which that month shows as its own.
    let own = computed(move || date.get().month() == page.with(NaiveDate::month));
    let label = computed(move || iso(date.get()));
    let disabled = computed(move || grid.disabled(date.get()));
    let is_stop = computed(move || own.get() && grid.is_stop(date.get()));
    // What the value makes of the day: a pick (or, while a range is half
    // picked, a move of the mouse or the keyboard) checks every day, and
    // changes the states of those it changed only.
    let marks = computed(move || {
        let date = date.get();
        let shown = grid.shown();
        Marks::of(&shown, date, || grid.reach.get())
    });
    let entry = computed(move || {
        let (date, page) = (date.get(), page.get());
        CalendarEntry {
            kind: CalendarItemKind::Day,
            value: date.day() as i32,
            date: Some(label.get()),
            year: page.year(),
            month: page.month(),
            today: date == grid.today,
            outside: !own.get(),
        }
    });
    // Its drawing is kept by its month and date: a turn of the months
    // draws the days it brings, and those still shown keep theirs.
    let key = move || -> SharedString {
        let page = page.get();
        format!("day-{}-{:02}-{}", page.year(), page.month(), label.get()).into()
    };
    let states = States {
        selected: computed(move || marks.get().selected),
        disabled,
        role: AccessibilityRole::Button,
    };
    let me = element_ref();
    let laid_out = signal(false);
    // The keyboard comes here once the day is laid out: a ref reaches its
    // view only once it is made, and a popup's only once it is placed.
    // Only the stop reads the request.
    effect(move || {
        if !laid_out.get() || !is_stop.get() || grid.focus_to.get() != Some(date.get_untracked()) {
            return;
        }
        untracked(|| {
            grid.focus_to.set(None);
            let held = grid.focused_cell.get();
            if held == Some(id) {
                // The months turned under the cell with the focus.
                return;
            }
            if held.is_some() && !disabled.get() {
                grid.moving.replace(true);
            }
            me.focus();
        });
    });
    // Screen readers hear the whole date (`gpui-base`'s `aria_label`).
    item(
        grid,
        key,
        entry,
        states,
        move || label.get(),
        Some(Rc::new(move || date.get().day().to_string().into())),
        shown,
    )
    .project_data("range-start", move || marks.get().start)
    .project_data("range-end", move || marks.get().end)
    .project_data("range-middle", move || marks.get().middle)
    .project_data("range-preview-start", move || marks.get().preview.start)
    .project_data("range-preview-end", move || marks.get().preview.end)
    .project_data("range-preview-middle", move || marks.get().preview.middle)
    .project_data("today", move || entry.with(|e| e.today))
    .project_data("outside", move || entry.with(|e| e.outside))
    .column(grid)
    // A terminal marks today bold and the other months' days muted; the
    // painter bands the selected days and fades the disabled ones.
    .when(grid.terminal, |v| {
        v.style_when(
            move || entry.with(|e| e.outside),
            |s| s.text_color(tone_color(Tone::Muted)),
        )
        .style_when(
            move || entry.with(|e| e.today),
            |s| s.font_weight(FontWeight::BOLD),
        )
    })
    .element_ref(&me)
    .on_layout(move |_: &Bounds<Points>| {
        if !laid_out.get_untracked() {
            laid_out.set(true);
        }
    })
    .focusable(move || is_stop.get() && !disabled.get())
    .on_focus(move || {
        grid.moving.replace(false);
        grid.focused_cell.replace(Some(id));
        batch(|| {
            grid.days_focused.set(true);
            grid.cursor.set(Some(date.get_untracked()));
        });
    })
    .on_blur(move || {
        match grid.focused_cell.get() {
            // Another day has the focus already.
            Some(held) if held != id => return,
            _ => grid.focused_cell.replace(None),
        };
        // The keyboard moves to another day, whose focus comes next: the
        // keys stay bound.
        if grid.moving.replace(false) {
            return;
        }
        grid.days_focused.set(false);
    })
    // Where a half range's preview reaches: a move rather than an entry,
    // so a cell whose date changed under a still mouse (a pick of a day of
    // the months around turns them) is taken at its date on the next move.
    // A disabled day takes no pick, so the preview stays where it was.
    .on_mouse_move(move |_: &MouseEvent| {
        let day = date.get_untracked();
        if grid.reach.get_untracked() != Some(day) && !disabled.get_untracked() {
            grid.reach.set(Some(day));
        }
    })
    .on_press(move || grid.pick(date.get_untracked(), &*changed))
    .into_element()
}
/// A month's days to pick a date or a range from (`gpui-base`'s
/// `Calendar`): a header with Previous, the month and year toggles (or the
/// months' titles) and Next over the weekdays and weeks of
/// `numberOfMonths` months; the toggles show the months of the year or a
/// page of years to pick from. The value is `value` and `onChange` (or the
/// calendar's own, from `defaultValue`): one date, or with `range` a start
/// and an end (`onChangeStart` reports the start while the end is still to
/// pick); `disabledMatcher` says which dates cannot be picked. The
/// arrows, Home, End and Page Up / Down move among the days, Return and
/// Space pick. It looks like nothing: the app styles the parts or draws the
/// items (`renderItem`).
#[component]
pub fn Calendar(props: CalendarProps, cx: Scope<CalendarEvent>) -> impl IntoElement {
    let own = signal(
        props
            .default_value
            .get_untracked()
            .shaped(props.range.get_untracked()),
    );
    let value = move || {
        match props.value.get() {
            CalendarValue::Controlled(date) => date,
            CalendarValue::Uncontrolled => own.get(),
        }
        .shaped(props.range.get())
    };
    let config = Config {
        default_month: props.default_month,
        number_of_months: props.number_of_months,
        first_day_of_week: props.first_day_of_week,
        disabled_matcher: props.disabled_matcher,
        year_range: props.year_range,
        previous_accessibility_label: props.previous_accessibility_label,
        next_accessibility_label: props.next_accessibility_label,
        header_class: props.header_class,
        header_style: props.header_style,
        body_class: props.body_class,
        body_style: props.body_style,
        month_class: props.month_class,
        month_style: props.month_style,
        row_class: props.row_class,
        row_style: props.row_style,
        item_class: props.item_class,
        item_style: props.item_style,
        render_item: props.render_item,
    };
    let grid = Grid::new(config, value);
    let changed: Rc<dyn Fn(Date)> = Rc::new(move |date: Date| {
        // A half range is the grid's until it completes: the own value
        // stays the last complete one.
        if !date.is_complete() {
            cx.emit(CalendarEvent::ChangeStart(date));
            return;
        }
        if matches!(props.value.get_untracked(), CalendarValue::Uncontrolled) {
            own.set(date);
        }
        cx.emit(CalendarEvent::Change(date));
    });
    view().children(calendar_view(grid, changed))
}

#[cfg(test)]
mod tests {
    use nsh_core::element::{Runtime, create_root};

    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn a_format_chrono_cannot_write_gives_no_text() {
        let day = d(2025, 2, 10);
        assert_eq!(
            Date::Single(Some(day)).format("%Y/%m/%d").as_deref(),
            Some("2025/02/10")
        );
        // An unknown specifier, one a date has no value for (a zone) and a
        // lone `%` make `chrono`'s `Display` fail.
        for format in ["%Q", "%Z", "%"] {
            assert_eq!(Date::Single(Some(day)).format(format), None, "{format}");
            assert_eq!(
                Date::Range(Some(day), Some(day)).format(format),
                None,
                "{format}"
            );
        }
    }

    #[test]
    fn a_range_starts_ends_and_starts_again() {
        let (a, b) = (d(2025, 2, 10), d(2025, 2, 12));
        let v = Date::Range(None, None).picked(a);
        assert_eq!(v, Date::Range(Some(a), None));
        let v = v.picked(b);
        assert_eq!(v, Date::Range(Some(a), Some(b)));
        assert_eq!(v.picked(a), Date::Range(Some(a), None));
        // An earlier day than the start starts the range there.
        assert_eq!(
            Date::Range(Some(b), None).picked(a),
            Date::Range(Some(a), None)
        );
    }

    #[test]
    fn a_half_range_previews_from_its_start_to_the_day_reached() {
        let (start, reach) = (d(2026, 10, 20), d(2026, 10, 23));
        let half = Date::Range(Some(start), None);
        let marks = |day, reach: Option<NaiveDate>| Marks::of(&half, day, || reach);
        let span = |start, end, middle| Span { start, end, middle };
        assert_eq!(marks(start, Some(reach)).preview, span(true, false, false));
        assert!(marks(start, Some(reach)).selected);
        assert_eq!(
            marks(d(2026, 10, 21), Some(reach)).preview,
            span(false, false, true)
        );
        assert!(!marks(d(2026, 10, 21), Some(reach)).selected);
        assert_eq!(marks(reach, Some(reach)).preview, span(false, true, false));
        assert_eq!(marks(d(2026, 10, 24), Some(reach)).preview, Span::default());
        // On the start: a range of one day. Before it: a pick starts again.
        assert_eq!(marks(start, Some(start)).preview, span(true, true, false));
        assert_eq!(marks(start, Some(d(2026, 10, 19))).preview, Span::default());
        assert_eq!(marks(start, None).preview, Span::default());
        // A complete range previews nothing and never reads the reach.
        let whole = Date::Range(Some(start), Some(reach));
        let m = Marks::of(&whole, d(2026, 10, 21), || unreachable!());
        assert!(m.selected && m.middle && m.preview == Span::default());
        // Ends the wrong way round select nothing between them.
        let inverted = Date::Range(Some(reach), Some(start));
        assert!(!Marks::of(&inverted, start, || None).selected);
    }

    #[test]
    fn six_week_months_are_whole_and_weeks_start_on_the_first_day() {
        // August 2025 starts on a Friday: six weeks from Sunday.
        let w = weeks(d(2025, 8, 1), 0);
        assert_eq!(w.len(), 6);
        assert_eq!(w[0][0], d(2025, 7, 27));
        assert_eq!(w[5][0], d(2025, 8, 31));
        // From Monday the same month takes five.
        let w = weeks(d(2025, 8, 1), 1);
        assert_eq!(w.len(), 5);
        assert_eq!(w[0][0], d(2025, 7, 28));
        assert_eq!(w[4][6], d(2025, 8, 31));
    }

    #[test]
    fn matchers_disable_what_they_say() {
        let sunday = d(2026, 10, 25);
        assert_eq!(Matcher::DayOfWeek(vec![0, 6]).matched(&sunday), Some(true));
        assert_eq!(Matcher::DayOfWeek(vec![6]).matched(&sunday), Some(false));
        let i = Matcher::interval(Some(d(2026, 10, 10)), Some(d(2026, 10, 20)));
        assert_eq!(i.matched(&d(2026, 10, 9)), Some(true));
        assert_eq!(i.matched(&d(2026, 10, 10)), Some(false));
        assert_eq!(i.matched(&d(2026, 10, 21)), Some(true));
        let r = Matcher::range(Some(d(2026, 10, 10)), None);
        assert_eq!(r.matched(&d(2026, 10, 9)), Some(false));
        assert_eq!(r.matched(&d(2030, 1, 1)), Some(true));
    }

    fn grid_for_stop(
        today: NaiveDate,
        shown: Signal<Date>,
        page: NaiveDate,
        months: Signal<u32>,
        disabled_matcher: Signal<Option<Matcher>>,
    ) -> Grid {
        let config = Config {
            default_month: Prop::default(),
            number_of_months: Prop::from(months),
            first_day_of_week: Prop::new(0),
            disabled_matcher: Prop::from(disabled_matcher),
            year_range: Prop::default(),
            previous_accessibility_label: Prop::default(),
            next_accessibility_label: Prop::default(),
            header_class: Prop::default(),
            header_style: Prop::default(),
            body_class: Prop::default(),
            body_style: Prop::default(),
            month_class: Prop::default(),
            month_style: Prop::default(),
            row_class: Prop::default(),
            row_style: Prop::default(),
            item_class: Prop::default(),
            item_style: Prop::default(),
            render_item: Prop::default(),
        };
        let grid = Grid {
            config,
            value: computed(move || shown.get()),
            draft: signal(None),
            picked: stored(None),
            view: signal(Mode::Day),
            page: signal(page),
            year_page: signal(0),
            today,
            cursor: signal(None),
            reach: signal(None),
            focus_to: signal(None),
            stop_lit: stored(std::array::from_fn(|_| signal(None))),
            days_focused: signal(false),
            focused_cell: stored(None),
            moving: stored(false),
            pick_cursor: signal(None),
            pick_focus_to: signal(None),
            picker_focused: signal(false),
            picker_cell: stored(None),
            picker_moving: stored(false),
            js_disabled: stored(HashSet::new()),
            js_answered: signal(0),
            terminal: false,
        };
        grid.light_stop();
        grid
    }

    #[test]
    fn any_date_a_text_holds_has_a_page() {
        for (text, day) in [
            ("+262142-12-31", NaiveDate::MAX),
            ("-262143-01-01", NaiveDate::MIN),
        ] {
            assert_eq!(parse_date(text), Some(day));
            assert!((4..=6).contains(&weeks(month_of(day), 1).len()));
        }
        assert_eq!(month_of(d(2026, 10, 28)), d(2026, 10, 1));
        // Turning past an end stays there.
        let (first, last) = (month_of(NaiveDate::MIN), month_of(NaiveDate::MAX));
        assert_eq!(month_of(first - Months::new(1)), first);
        assert_eq!(month_of(last + Months::new(1)), last);
    }

    #[test]
    fn stop_ignores_stale_cursor_outside_shown_months() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, (grid, shown, months, disabled)) = create_root(|| {
            let shown = signal(d(2026, 10, 15).into());
            let months = signal(1_u32);
            let disabled = signal(None::<Matcher>);
            let grid = grid_for_stop(d(2026, 10, 28), shown, d(2026, 10, 1), months, disabled);
            (grid, shown, months, disabled)
        });
        assert_eq!(grid.stop(), d(2026, 10, 15));
        assert!(grid.is_stop(d(2026, 10, 15)));

        // Focus moves within the shown month.
        grid.cursor.set(Some(d(2026, 10, 20)));
        assert_eq!(grid.stop(), d(2026, 10, 20));
        assert!(grid.is_stop(d(2026, 10, 20)));
        assert!(!grid.is_stop(d(2026, 10, 15)));

        // Controlled value changes to another month while `cursor` still holds
        // the old month's day: the Tab stop moves to the new month's selected day.
        shown.set(d(2026, 12, 10).into());
        grid.turn_to(d(2026, 12, 10).into());
        assert_eq!(grid.stop(), d(2026, 12, 10));
        assert!(grid.is_stop(d(2026, 12, 10)));
        assert!(!grid.is_stop(d(2026, 10, 20)));

        // Turning to a month with neither selected nor today falls back to the
        // first enabled day on the page.
        disabled.set(Some(Matcher::interval(Some(d(2027, 1, 4)), None)));
        grid.page.set(d(2027, 1, 1));
        assert_eq!(grid.stop(), d(2027, 1, 4));
        assert!(grid.is_stop(d(2027, 1, 4)));

        // Shrinking `numberOfMonths` drops the second month's cursor out of the
        // shown range and moves the stop back to the remaining shown month.
        disabled.set(None);
        months.set(2);
        shown.set(Date::Single(None));
        grid.page.set(d(2026, 10, 1));
        grid.cursor.set(Some(d(2026, 11, 15)));
        assert_eq!(grid.stop(), d(2026, 11, 15));
        assert!(grid.is_stop(d(2026, 11, 15)));

        months.set(1);
        assert_eq!(grid.stop(), d(2026, 10, 28));
        assert!(grid.is_stop(d(2026, 10, 28)));
        assert!(!grid.is_stop(d(2026, 11, 15)));
        owner.dispose();
    }

    #[test]
    fn stop_ignores_disabled_cursor_and_tracks_matcher_updates() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, (grid, shown, disabled)) = create_root(|| {
            let shown = signal(d(2026, 10, 15).into());
            let months = signal(1_u32);
            let disabled = signal(None::<Matcher>);
            let grid = grid_for_stop(d(2026, 10, 28), shown, d(2026, 10, 1), months, disabled);
            (grid, shown, disabled)
        });
        grid.cursor.set(Some(d(2026, 10, 20)));
        assert_eq!(grid.stop(), d(2026, 10, 20));
        assert!(grid.is_stop(d(2026, 10, 20)));

        // Disabling the cursor day via interval matcher falls back to the shown
        // selected day and updates `stop_lit` reactively.
        disabled.set(Some(Matcher::interval(None, Some(d(2026, 10, 19)))));
        assert_eq!(grid.stop(), d(2026, 10, 15));
        assert!(grid.is_stop(d(2026, 10, 15)));
        assert!(!grid.is_stop(d(2026, 10, 20)));

        // When the fallback day is also disabled, the stop moves to the nearest
        // enabled day on the page.
        disabled.set(Some(Matcher::interval(None, Some(d(2026, 10, 14)))));
        assert_eq!(grid.stop(), d(2026, 10, 14));
        assert!(grid.is_stop(d(2026, 10, 14)));

        // Disabling the focused today via a custom predicate moves the stop to
        // the next enabled day.
        disabled.set(None);
        shown.set(Date::Single(None));
        grid.cursor.set(Some(d(2026, 10, 28)));
        assert_eq!(grid.stop(), d(2026, 10, 28));
        assert!(grid.is_stop(d(2026, 10, 28)));

        disabled.set(Some(Matcher::custom(|day| *day == d(2026, 10, 28))));
        assert_eq!(grid.stop(), d(2026, 10, 29));
        assert!(grid.is_stop(d(2026, 10, 29)));
        assert!(!grid.is_stop(d(2026, 10, 28)));
        owner.dispose();
    }

    #[test]
    fn pick_stop_ignores_out_of_range_cursor() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, grid) = create_root(|| {
            grid_for_stop(
                d(2026, 10, 28),
                signal(Date::Single(None)),
                d(2026, 10, 1),
                signal(1_u32),
                signal(None::<Matcher>),
            )
        });
        grid.view.set(Mode::Month);
        grid.pick_cursor.set(Some(2027));
        assert_eq!(grid.pick_stop(), 10);
        grid.pick_cursor.set(Some(4));
        assert_eq!(grid.pick_stop(), 4);

        grid.view.set(Mode::Year);
        grid.year_page.set(2016);
        grid.pick_cursor.set(Some(2040));
        assert_eq!(grid.pick_stop(), 2026);
        grid.pick_cursor.set(Some(2020));
        assert_eq!(grid.pick_stop(), 2020);
        owner.dispose();
    }

    #[test]
    fn year_page_and_pick_stop_stay_within_dynamic_year_range() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, (grid, years)) = create_root(|| {
            let years = signal(None::<YearRange>);
            let mut grid = grid_for_stop(
                d(2026, 10, 28),
                signal(Date::Single(None)),
                d(2026, 10, 1),
                signal(1_u32),
                signal(None::<Matcher>),
            );
            grid.config.year_range = Prop::from(years);
            (grid, years)
        });
        grid.view.set(Mode::Year);
        grid.year_page.set(2016);
        assert_eq!(grid.page_years(), 2016..2036);
        assert_eq!(grid.pick_stop(), 2026);

        // Shrinking `year_range` below `year_page` realigns `page_years` and
        // never returns stale 2016 from `pick_stop`.
        years.set(Some(YearRange::new(1990, 2010)));
        assert_eq!(grid.page_years(), 1990..2010);
        assert_eq!(grid.pick_stop(), 1990);

        // A stale `year_page` below `years.start` never exposes years < start.
        grid.year_page.set(1976);
        assert_eq!(grid.page_years(), 1990..2010);
        assert!(grid.page_years().start >= 1990);

        // Shifting `year_range` above `year_page` realigns immediately.
        years.set(Some(YearRange::new(2020, 2050)));
        assert_eq!(grid.page_years(), 2020..2040);
        assert_eq!(grid.pick_stop(), 2026);

        // `choose` rejects out-of-range years in `Mode::Year`.
        grid.choose(2016, false);
        assert_eq!(grid.view.get_untracked(), Mode::Year);
        assert_eq!(grid.page.get_untracked(), d(2026, 10, 1));
        owner.dispose();
    }
}
