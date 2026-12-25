//! `DatePicker`: a date, a range of dates or a date and time, picked from a
//! calendar in a popup at the app's trigger, with no look of its own
//! (`gpui-base`'s `DatePicker` root, `gpui-component`'s `DatePicker` and
//! `DatePickerState`).
//!
//! - **The popup** is `Select`'s (`popup::dropdown`): at the trigger on
//!   the desktops, a sheet at the bottom on touch screens, or the one
//!   `presentation` picks on any device; a press outside,
//!   the backdrop, Escape and back close it, the trigger and Return open
//!   and close it. It holds the app's `header`, the presets (`presets`, a
//!   column of buttons, each its label and an optional description under
//!   it), the calendar (`calendar.rs`'s grid, every prop of `Calendar`'s
//!   passed on) and, with `timePrecision` for a single date, a time field
//!   (`time_field.rs`) under it, then the app's `footer`.
//! - **Picking** (`DatePickerState::select_date`): a complete date (a day,
//!   a range's end) is the value and closes the popup; a range's start
//!   keeps it open for the end, reported by `onChangeStart` as
//!   `Calendar`'s (a start the app does not set as `value` goes when the
//!   popup closes); with `timePrecision` the popup stays open for the time
//!   on the desktops, every change is reported, and a press on the
//!   selected day again closes it, while in a sheet (touch screens by
//!   default) a tap on a day picks it at its time and closes the sheet, as
//!   without a time. A preset is the value and closes it. Each close is asked
//!   through `onOpenChange` with its reason (`select` for a pick), so an
//!   app that controls `open` keeps the popup open on a pick and closes it
//!   from its `footer`'s Apply. With `cleanable`, the clear button and
//!   Delete / Backspace on the trigger clear it.
//! - **The value** is `value` and `onChange({ value })`: ISO dates, as
//!   HTML's `<input type="date">` (`"2026-10-28"`, `[start, end]`), or with
//!   `timePrecision` dates and times as `datetime-local`'s
//!   (`"2026-10-28T09:30"`). A date without a time takes `defaultTime`.
//! - **Screen readers** hear the trigger as a combobox, its value the
//!   value in `dateFormat` (`gpui-component`'s display format).

use std::rc::Rc;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use nsh_core::{
    AccessibilityValue,
    element::{JsHost, JsIn, JsKind, JsOwned, JsValue, PropError, Style, TextPartStyle, TsTypes},
    geometry::Axis,
    keymap::When,
    prelude::*,
};

use crate::{
    MenuPresentation,
    calendar::{
        self, CalendarEntry, CalendarMonth, Config, Date, Grid, Matcher, YearRange, iso,
        parse_date, written,
    },
    popup::{self, DropdownFrame, OpenChangeReason, OpenState, PopupPlatform, Presence},
    roving::{Pattern, Roving, member},
    time_field::{self, FieldConfig, HourCycle, TimeFieldSegmentEntry, TimeOfDay, TimePrecision},
};

/// A date picker's value (`gpui-component`'s `DateTime`): its date or
/// dates with their times of day. TS `DatePickerValue`: ISO dates
/// (`"2026-10-28"`) or dates and times (`"2026-10-28T09:30"`), `[start,
/// end]` for a range, `null` for none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateTime {
    /// One date and time, or none.
    Single(Option<NaiveDateTime>),
    /// A range's start and end.
    Range(Option<NaiveDateTime>, Option<NaiveDateTime>),
}

impl Default for DateTime {
    fn default() -> Self {
        Self::Single(None)
    }
}

impl From<NaiveDateTime> for DateTime {
    fn from(value: NaiveDateTime) -> Self {
        Self::Single(Some(value))
    }
}

impl From<(NaiveDateTime, NaiveDateTime)> for DateTime {
    fn from((start, end): (NaiveDateTime, NaiveDateTime)) -> Self {
        Self::Range(Some(start), Some(end))
    }
}

impl From<NaiveDate> for DateTime {
    fn from(value: NaiveDate) -> Self {
        Self::Single(Some(value.and_time(NaiveTime::MIN)))
    }
}

impl From<(NaiveDate, NaiveDate)> for DateTime {
    fn from((start, end): (NaiveDate, NaiveDate)) -> Self {
        Self::Range(
            Some(start.and_time(NaiveTime::MIN)),
            Some(end.and_time(NaiveTime::MIN)),
        )
    }
}

impl DateTime {
    /// The single date and time, or a range's start.
    pub fn start(&self) -> Option<NaiveDateTime> {
        match self {
            Self::Single(v) | Self::Range(v, _) => *v,
        }
    }

    /// A range's end.
    pub fn end(&self) -> Option<NaiveDateTime> {
        match self {
            Self::Range(_, v) => *v,
            Self::Single(_) => None,
        }
    }

    /// The dates of this value.
    pub fn date(&self) -> Date {
        match self {
            Self::Single(v) => Date::Single(v.map(|v| v.date())),
            Self::Range(a, b) => Date::Range(a.map(|v| v.date()), b.map(|v| v.date())),
        }
    }

    /// A complete value in `format` (`chrono`'s), a range's ends joined by
    /// ` - `. None for an incomplete value, and for a format `chrono` cannot
    /// write (an unknown specifier, a lone `%`).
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

    /// `date` with the times `start` and `end`.
    fn of(date: Date, start: NaiveTime, end: NaiveTime) -> Self {
        match date {
            Date::Single(d) => Self::Single(d.map(|d| d.and_time(start))),
            Date::Range(a, b) => {
                Self::Range(a.map(|d| d.and_time(start)), b.map(|d| d.and_time(end)))
            }
        }
    }
}

/// An ISO date, or a date and time (`2026-10-28T09:30[:15]`): `None` for
/// neither.
fn parse_date_time(text: &str) -> Option<NaiveDateTime> {
    let text = text.trim();
    if let Some((date, time)) = text.split_once(['T', ' ']) {
        return Some(parse_date(date)?.and_time(time_field::parse_time(time)?));
    }
    parse_date(text).map(|d| d.and_time(NaiveTime::MIN))
}

fn date_time_from_js(value: JsIn<'_>) -> Result<Option<NaiveDateTime>, PropError> {
    if value.is_nullish() {
        return Ok(None);
    }
    value
        .as_string()
        .and_then(|s| parse_date_time(&s))
        .map(Some)
        .ok_or_else(|| {
            value.expected(
                "an ISO date (`2026-10-28`), a date and time (`2026-10-28T09:30`) or null",
            )
        })
}

/// `value` as JS shows it: an ISO date, or with `precision` a date and
/// time.
fn date_time_text(value: NaiveDateTime, precision: Option<TimePrecision>) -> SharedString {
    match precision {
        None => iso(value.date()),
        Some(p) => format!(
            "{}T{}",
            value.date().format("%Y-%m-%d"),
            time_field::format_time(value.time(), p)
        )
        .into(),
    }
}

/// `value` in JS (a string, `[start, end]` or `null`).
fn date_time_to_js<'a>(
    value: &DateTime,
    precision: Option<TimePrecision>,
    host: &'a dyn JsHost,
) -> Result<JsOwned<'a>, PropError> {
    let text = |v: Option<NaiveDateTime>| v.map(|v| date_time_text(v, precision));
    match *value {
        DateTime::Single(v) => text(v).to_js(host),
        DateTime::Range(a, b) => vec![text(a), text(b)].to_js(host),
    }
}

impl JsValue for DateTime {
    fn ts_type(types: &mut TsTypes) -> String {
        types.declare("DatePickerValue", |_| {
            "/** A date picker's value: an ISO date (`\"2026-10-28\"`) or a date and time (`\"2026-10-28T09:30\"`), `[start, end]` for a range (either `null` while unset), `null` for none. */\nexport type DatePickerValue = string | [string | null, string | null] | null;\n".to_owned()
        })
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if let Some(len) = value.array_len()? {
            if len != 2 {
                return Err(value.expected("`[start, end]`"));
            }
            let start = date_time_from_js(value.index(0)?.get())?;
            let end = date_time_from_js(value.index(1)?.get())?;
            return Ok(Self::Range(start, end));
        }
        date_time_from_js(value).map(Self::Single)
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let precision = [self.start(), self.end()]
            .into_iter()
            .flatten()
            .any(|v| v.time() != NaiveTime::MIN)
            .then_some(TimePrecision::Second);
        date_time_to_js(self, precision, host)
    }
}

/// A date picker's `value` prop: left out, it keeps its own value; set,
/// the app's ([`DateTime`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DatePickerValue {
    /// Not set: the picker keeps its own value (from `defaultValue`).
    #[default]
    Uncontrolled,
    /// Set by the app.
    Controlled(DateTime),
}

impl<T: Into<DateTime>> From<T> for DatePickerValue {
    fn from(value: T) -> Self {
        Self::Controlled(value.into())
    }
}

impl JsValue for DatePickerValue {
    fn ts_type(types: &mut TsTypes) -> String {
        <DateTime as JsValue>::ts_type(types)
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        match value.kind() {
            JsKind::Undefined => Ok(Self::Uncontrolled),
            _ => <DateTime as JsValue>::from_js(value).map(Self::Controlled),
        }
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        match self {
            Self::Uncontrolled => Ok(JsOwned::new(host, host.undefined())),
            Self::Controlled(v) => v.to_js(host),
        }
    }
}

/// What `onChange` reports: the value, and the precision of the times it
/// shows (JS gets dates without `timePrecision`, dates and times with it).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PickedDate {
    /// The value.
    pub value: DateTime,
    /// The picker's `timePrecision`.
    pub time_precision: Option<TimePrecision>,
}

impl JsValue for PickedDate {
    fn ts_type(types: &mut TsTypes) -> String {
        <DateTime as JsValue>::ts_type(types)
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        <DateTime as JsValue>::from_js(value).map(|value| Self {
            value,
            time_precision: None,
        })
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        date_time_to_js(&self.value, self.time_precision, host)
    }
}

/// A preset of a date picker's popup (`gpui-component`'s
/// `DateRangePreset`): a button that sets the value.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct DateRangePreset {
    /// What the button shows and screen readers say.
    pub label: SharedString,
    /// What it sets: a date, a range or dates and times (kept as given).
    pub value: DateTime,
    /// A second line under the label (the dates it stands for, "Sep 1 –
    /// Sep 30"), a part of its own (`presetDescriptionClass`), which
    /// screen readers read after the label.
    #[prop(skip_none)]
    pub description: Option<SharedString>,
}

impl DateRangePreset {
    /// A preset of one date.
    pub fn single(label: impl Into<SharedString>, date: NaiveDate) -> Self {
        Self {
            label: label.into(),
            value: date.into(),
            description: None,
        }
    }

    /// A preset of a range.
    pub fn range(label: impl Into<SharedString>, start: NaiveDate, end: NaiveDate) -> Self {
        Self {
            label: label.into(),
            value: (start, end).into(),
            description: None,
        }
    }

    /// A preset of a date and time, or a range of them.
    pub fn date_time(label: impl Into<SharedString>, value: impl Into<DateTime>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            description: None,
        }
    }

    /// A second line under the label, which screen readers read after it.
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }
}

/// The props of [`DatePicker`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct DatePickerProps {
    /// The value (controlled): the app owns it and sets it in `onChange`.
    /// Without it the picker keeps its own value.
    #[prop(default)]
    pub value: Prop<DatePickerValue>,
    /// The value at first, while `value` is not set.
    #[prop(default)]
    pub default_value: Prop<DateTime>,
    /// Pick a range of dates (`DatePickerState::range`).
    #[prop(default)]
    pub range: Prop<bool>,
    /// Open (controlled): the app owns it and changes it in
    /// `onOpenChange`. Without it the picker keeps its own state.
    pub open: Prop<Option<bool>>,
    /// Open at first, while `open` is not set.
    #[prop(default)]
    pub default_open: Prop<bool>,
    /// It does not open: no presses, no keyboard focus, `disabled:` styles
    /// apply to the trigger and screen readers say it is dimmed.
    #[prop(default)]
    pub disabled: Prop<bool>,
    /// What screen readers call it.
    pub accessibility_label: Prop<Option<SharedString>>,
    /// The element whose text describes it for screen readers (its error
    /// or help line), read on the trigger after its name each time it is
    /// focused, as a view's `accessibilityDescribedBy`.
    pub accessibility_described_by: Prop<Option<nsh_core::element::ElementTarget>>,
    /// How screen readers hear the value (`chrono`'s format, default
    /// `"%Y/%m/%d"` and the time at `timePrecision`: `gpui-component`'s
    /// `date_format`).
    pub date_format: Prop<Option<SharedString>>,
    /// Edit the time of day too, down to this (`gpui-component`'s
    /// `time_precision`): a time field under the calendar of a single
    /// date. Picking a day then keeps the popup open (the selected day
    /// again closes it); in a sheet (touch screens by default) a tap on a
    /// day still closes the sheet, which opens again for the time.
    pub time_precision: Prop<Option<TimePrecision>>,
    /// How the time field counts the hours (default `"h23"`).
    #[prop(default)]
    pub hour_cycle: Prop<HourCycle>,
    /// The time a date gets before the user sets one (default `00:00`).
    pub default_time: Prop<Option<TimeOfDay>>,
    /// The month the calendar opens on while there is no value, as a date
    /// in it (default: today's month).
    pub default_month: Prop<Option<CalendarMonth>>,
    /// A clear button while there is a value (`gpui-component`'s
    /// `cleanable`): a press clears it, reported by `onChange(null)`, as
    /// do Delete and Backspace on the trigger.
    #[prop(default)]
    pub cleanable: Prop<bool>,
    /// Buttons in the popup that set the value (`gpui-component`'s
    /// `presets`): today, the last seven days.
    #[prop(default)]
    pub presets: Prop<Vec<DateRangePreset>>,
    /// How many months the calendar shows side by side, at least 1.
    #[prop(default = 1)]
    pub number_of_months: Prop<u32>,
    /// The day the calendar's weeks start on, `0` Sunday to `6` Saturday.
    #[prop(default)]
    pub first_day_of_week: Prop<u32>,
    /// The dates that cannot be picked.
    pub disabled_matcher: Prop<Option<Matcher>>,
    /// The years the calendar's year view pages through, `[start, end)`.
    pub year_range: Prop<Option<YearRange>>,
    /// How the calendar presents itself: `"auto"` (default, a popup at the
    /// trigger on the desktops, a sheet at the bottom on phones and
    /// tablets), `"popover"` (always a popup at the trigger) or `"sheet"`
    /// (always a sheet at the bottom over a backdrop), as `Menu`'s
    /// `presentation`. A change while it is open or on its way out applies
    /// at its next opening.
    #[prop(default)]
    pub presentation: Prop<MenuPresentation>,
    /// As a popup: the side of the trigger the popup goes on (default
    /// `"bottom"`).
    #[prop(default)]
    pub placement: Prop<Placement>,
    /// As a popup: how it lines up with the trigger (default `"start"`).
    #[prop(default = Align::Start)]
    pub align: Prop<Align>,
    /// As a popup: the gap between the trigger and the popup.
    #[prop(default)]
    pub offset: Prop<Points>,
    /// As a popup: the distance it keeps from the edges of the safe area.
    #[prop(default)]
    pub margin: Prop<Points>,
    /// The classes of the popup or sheet.
    pub popup_class: Prop<Option<SharedString>>,
    /// The inline style of the popup or sheet, over its classes.
    #[prop(default)]
    pub popup_style: Prop<Style>,
    /// The popup's macOS-only view props, as a view's `macos={{…}}` (a
    /// sheet's panel's too):
    /// `backdrop` gives it a material, `{ material: "menu", blending:
    /// "behindWindow" }` the system's menu material. The popup is a window
    /// of its own, so `behindWindow` shows what is behind that window; give
    /// the popup a translucent background, or none, for it to show.
    #[prop(default)]
    pub popup_macos: Prop<MacOsViewProps>,
    /// The popup's Windows-only view props, as a view's `windows={{…}}` (a
    /// sheet's panel's too):
    /// `backdrop` gives it the system's blur of what is behind it on
    /// Windows 11 and later, as a flyout's Acrylic, under a translucent
    /// popup background.
    #[prop(default)]
    pub popup_windows: Prop<WindowsViewProps>,
    /// As a popup: classes the popup has in its first frame, which its
    /// `transition` classes animate from (Tailwind's `starting:`, CSS's
    /// `@starting-style`): its entrance. A state's classes apply over
    /// `popupClass` and `popupStyle`, as a state's styles do. A sheet
    /// comes in with its own motion.
    pub popup_starting_class: Prop<Option<SharedString>>,
    /// As a popup: the inline style of the popup in its first frame, over
    /// `popupStyle`.
    #[prop(default)]
    pub popup_starting_style: Prop<Style>,
    /// As a popup: classes the popup has while it goes: it stays, taking no
    /// presses, until the transitions it has then ran (`onClose` after),
    /// so they run its exit.
    pub popup_ending_class: Prop<Option<SharedString>>,
    /// As a popup: the inline style of the popup while it goes, over
    /// `popupStyle`.
    #[prop(default)]
    pub popup_ending_style: Prop<Style>,
    /// As a sheet: the classes of the backdrop behind the sheet.
    pub backdrop_class: Prop<Option<SharedString>>,
    /// The inline style of the backdrop, over its classes.
    #[prop(default)]
    pub backdrop_style: Prop<Style>,
    /// The classes of the popup's content: the presets beside the calendar
    /// and the time (`flex-row`).
    pub content_class: Prop<Option<SharedString>>,
    /// The inline style of the content, over its classes.
    #[prop(default)]
    pub content_style: Prop<Style>,
    /// The classes of the presets' column.
    pub presets_class: Prop<Option<SharedString>>,
    /// The inline style of the presets' column, over its classes.
    #[prop(default)]
    pub presets_style: Prop<Style>,
    /// The classes of each preset's button.
    pub preset_class: Prop<Option<SharedString>>,
    /// The inline style of each preset, over its classes: its text styles
    /// too, which its label inherits.
    #[prop(default)]
    pub preset_style: Prop<TextPartStyle>,
    /// The classes of each preset's description, its second line.
    pub preset_description_class: Prop<Option<SharedString>>,
    /// The inline style of each preset's description, over its classes
    /// and the text styles it inherits from the preset.
    #[prop(default)]
    pub preset_description_style: Prop<TextPartStyle>,
    /// The classes of the calendar.
    pub calendar_class: Prop<Option<SharedString>>,
    /// The inline style of the calendar, over its classes.
    #[prop(default)]
    pub calendar_style: Prop<Style>,
    /// What screen readers say for the calendar's Previous.
    pub previous_accessibility_label: Prop<Option<SharedString>>,
    /// What screen readers say for the calendar's Next.
    pub next_accessibility_label: Prop<Option<SharedString>>,
    /// The calendar's header classes (`Calendar`'s `headerClass`).
    pub header_class: Prop<Option<SharedString>>,
    /// The calendar's header style.
    #[prop(default)]
    pub header_style: Prop<Style>,
    /// The calendar's body classes.
    pub body_class: Prop<Option<SharedString>>,
    /// The calendar's body style.
    #[prop(default)]
    pub body_style: Prop<Style>,
    /// The classes of each month of the calendar.
    pub month_class: Prop<Option<SharedString>>,
    /// The style of each month.
    #[prop(default)]
    pub month_style: Prop<Style>,
    /// The classes of each row of the calendar.
    pub row_class: Prop<Option<SharedString>>,
    /// The style of each row.
    #[prop(default)]
    pub row_style: Prop<Style>,
    /// The classes of each item of the calendar (`selected:`, `disabled:`,
    /// `focus-visible:` and the days' `data-range-start:`, `data-range-end:`,
    /// `data-range-middle:`, `data-range-preview-start:`,
    /// `data-range-preview-end:`, `data-range-preview-middle:`,
    /// `data-today:`, `data-outside:` as `Calendar`'s).
    pub item_class: Prop<Option<SharedString>>,
    /// The style of each item, its text styles too.
    #[prop(default)]
    pub item_style: Prop<TextPartStyle>,
    /// Draws each item of the calendar from what it is, never its state
    /// (`Calendar`'s `renderItem`).
    pub render_item: Prop<Option<Renderer<CalendarEntry>>>,
    /// The classes of the time's row: its label at the start and the field
    /// at the end (`flex-row items-center justify-between`, `gpui-component`'s).
    pub time_class: Prop<Option<SharedString>>,
    /// The inline style of the time's row, over its classes.
    #[prop(default)]
    pub time_style: Prop<Style>,
    /// What the time's row shows before the field (`gpui-component`'s
    /// "Time"): the app's words.
    pub time_label: Prop<Option<Slot>>,
    /// The classes of the time field (`flex-row`).
    pub time_field_class: Prop<Option<SharedString>>,
    /// The inline style of the time field, over its classes.
    #[prop(default)]
    pub time_field_style: Prop<Style>,
    /// What screen readers call the time field.
    pub time_accessibility_label: Prop<Option<SharedString>>,
    /// The classes of each segment of the time field.
    pub segment_class: Prop<Option<SharedString>>,
    /// The style of each segment, its text styles too.
    #[prop(default)]
    pub segment_style: Prop<TextPartStyle>,
    /// The classes of each `:` of the time field.
    pub separator_class: Prop<Option<SharedString>>,
    /// The style of each `:`.
    #[prop(default)]
    pub separator_style: Prop<TextPartStyle>,
    /// Draws each segment of the time field from what it is and shows,
    /// never its state (`TimeField`'s `renderSegment`).
    pub render_segment: Prop<Option<Renderer<TimeFieldSegmentEntry>>>,
    /// The classes of the clear button, a sibling after the trigger.
    pub clear_button_class: Prop<Option<SharedString>>,
    /// The inline style of the clear button, over its classes.
    #[prop(default)]
    pub clear_button_style: Prop<Style>,
    /// The content of the clear button.
    pub clear_button: Prop<Option<Slot>>,
    /// What screen readers call the clear button.
    pub clear_button_accessibility_label: Prop<Option<SharedString>>,
    /// What opens the popup when pressed: the app's element (showing the
    /// value, a placeholder, an icon), which the popup is placed against.
    pub trigger: Prop<Option<Slot>>,
    /// What the popup (or sheet) shows above the presets and the calendar
    /// (`gpui-component`'s `Command::header`): typed start and end fields,
    /// a title. The app's element, styled by its own classes
    /// (`headerClass` stays the calendar's header, as `Calendar`'s). Its
    /// keyboard stops come before the calendar's.
    pub header: Prop<Option<Slot>>,
    /// What the popup (or sheet) shows below the presets, the calendar and
    /// the time (`gpui-component`'s `Combobox::footer`): Cancel and Apply.
    /// Its keyboard stops come after the calendar's.
    pub footer: Prop<Option<Slot>>,
}

/// The events of a [`DatePicker`].
#[derive(Debug, Clone, PartialEq, Event)]
#[non_exhaustive]
pub enum DatePickerEvent {
    /// The user changed the value (a day, a range's end, a preset, the
    /// time, the clear button). With `timePrecision`, every edit while the
    /// popup is open.
    #[args(value)]
    Change(PickedDate),
    /// The user started a range in the popup (`[start, null]`, as
    /// `Calendar`'s `onChangeStart`): the popup stays open for its end,
    /// reported by `onChange`. A start the app does not set as `value`
    /// goes when the popup closes.
    #[args(value)]
    ChangeStart(PickedDate),
    /// The popup opened or closed, with why: set `open` to follow it.
    #[args(open, reason)]
    OpenChange(bool, OpenChangeReason),
    /// The popup is shown (a sheet once it came in).
    Open,
    /// The popup is gone.
    Close,
    /// The user tried to close the popup without a choice (Escape or back,
    /// a press outside or on the backdrop).
    Cancel,
}

/// The format screen readers hear the value in by default
/// (`gpui-component`'s `display_format`).
fn display_format(precision: Option<TimePrecision>, cycle: HourCycle) -> String {
    match precision {
        None => "%Y/%m/%d".to_owned(),
        Some(p) => format!("%Y/%m/%d {}", p.format(cycle)),
    }
}

/// A date, a range of dates or a date and time picked from a calendar in a
/// popup at the app's `trigger` (`gpui-component`'s `DatePicker`): on the
/// desktops at the trigger, on phones and tablets a sheet at the bottom
/// (`presentation` picks one on any device).
/// Picking a complete date sets the value and closes it; with
/// `timePrecision` a time field under the calendar edits the time, and on
/// the desktops the popup stays open after a day is picked (the selected
/// day again closes it), while on touch screens a tap on a day closes it.
/// `presets` add buttons that set the value, `cleanable` a button that
/// clears it; `header` and `footer` are the app's content above and
/// below them in the popup. An app that controls `open` keeps it open on a
/// pick (`onOpenChange` with the reason `select`) and closes it from its
/// `footer` (Cancel / Apply, a pending value committed on Apply). The
/// value is `value` and `onChange` (or the picker's own, from
/// `defaultValue`); `onChangeStart` reports a range's start while its end
/// is still to pick. Every prop of `Calendar` passes on to its calendar.
/// It looks like nothing: the app styles every part.
///
/// In a terminal the trigger shows a `Select`'s marks over the end of its
/// band: `▾` on the Cell before its last and, while there is a date to clear, `×` three
/// Cells before it in place of `clearButton`; the app's `trigger` leaves
/// those Cells free.
#[component]
pub fn DatePicker(props: DatePickerProps, cx: Scope<DatePickerEvent>) -> impl IntoElement {
    let open = OpenState::new(props.open, props.default_open);
    // A disabled date picker never shows its popup, even with `defaultOpen` or
    // a controlled `open = true`.
    let shown = move || open.get() && !props.disabled.get();
    let shown_untracked = move || open.get_untracked() && !props.disabled.get_untracked();
    let own = signal(props.default_value.get_untracked());
    let current = computed(move || match props.value.get() {
        DatePickerValue::Controlled(v) => v,
        DatePickerValue::Uncontrolled => own.get(),
    });
    let default_time = move || props.default_time.get().map_or(NaiveTime::MIN, |t| t.0);
    // The times of the start and end, as the user left them: a value's
    // own, else the default. A time the user set that the value does not
    // hold (no day picked yet, or the app keeps its value) shows until the
    // value changes: derived, not copied by an effect.
    let edited = signal(None::<(DateTime, (NaiveTime, NaiveTime))>);
    let times = computed(move || {
        let v = current.get();
        if let Some(times) = edited.with(|e| e.filter(|(at, _)| *at == v).map(|(_, t)| t)) {
            return times;
        }
        let fallback = default_time();
        let start = v.start().map_or(fallback, |v| v.time());
        let end = v.end().map_or(start, |v| v.time());
        (start, end)
    });
    let set_times = move |t: (NaiveTime, NaiveTime)| {
        edited.set(Some((current.get_untracked(), t)));
    };
    let date = computed(move || current.with(DateTime::date).shaped(props.range.get()));
    // The popup edits the time: a single date with a precision.
    let edits_time = computed(move || props.time_precision.get().is_some() && !props.range.get());

    let anchor = element_ref();
    // Opened by a pointer, the list gives the keyboard focus back where it
    // was as it closes, not to the trigger (`back`).
    crate::popup::note_focus_origin(shown, anchor);
    let width = signal(None::<Points>);
    let focused = signal(false);
    // Turning disabled closes an uncontrolled popup (so re-enabling later
    // does not reopen it) and drops any keyboard focus on the trigger.
    effect(move || {
        if props.disabled.get() {
            untracked(|| {
                open.reset_own();
                if focused.get_untracked() {
                    focused.set(false);
                    anchor.blur();
                }
            });
        }
    });
    let change: Rc<dyn Fn(bool, OpenChangeReason)> = Rc::new(move |next, reason| {
        if props.disabled.get_untracked() {
            return;
        }
        if open.get_untracked() == next {
            return;
        }
        // The reason a close keeps says where the keyboard goes (`back`):
        // none once the app kept it open, so its own close later (its
        // `footer`'s Apply) gives the focus back.
        open.request_for(next, reason, || {
            cx.emit(DatePickerEvent::OpenChange(next, reason))
        });
    });
    let report = move |next: DateTime| {
        if matches!(props.value.get_untracked(), DatePickerValue::Uncontrolled) {
            own.set(next);
        }
        cx.emit(DatePickerEvent::Change(PickedDate {
            value: next,
            time_precision: props.time_precision.get_untracked(),
        }));
    };
    let with_times = move |d: Date| {
        let (start, end) = times.get_untracked();
        DateTime::of(d, start, end)
    };
    let clear = {
        let change = change.clone();
        Rc::new(move || {
            if props.disabled.get_untracked() {
                return;
            }
            // Nothing to clear: Delete / Backspace on an empty trigger (or a
            // second press before the button unmounts) must not emit a change.
            if !date.with_untracked(Date::is_some) {
                return;
            }
            let t = untracked(default_time);
            set_times((t, t));
            let none = Date::Single(None).shaped(props.range.get_untracked());
            report(DateTime::of(none, t, t));
            change(false, OpenChangeReason::Select);
        })
    };

    // The trigger's keys while it has the focus: Return opens and closes
    // (`gpui-base`'s `Confirm`), Delete and Backspace clear a `cleanable`
    // value, as its clear button does.
    {
        let (change, clear) = (change.clone(), clear.clone());
        effect(move || {
            if !focused.get() || props.disabled.get() {
                return;
            }
            let change = change.clone();
            on_key_with(
                "enter",
                KeyOptions {
                    when: When::NotEditing,
                    repeat: false,
                    for_focus: true,
                    ..Default::default()
                },
                move |_| change(!shown_untracked(), OpenChangeReason::TriggerPress),
            );
            for key in ["delete", "backspace"] {
                let clear = clear.clone();
                on_key_with(
                    key,
                    KeyOptions {
                        when: When::NotEditing,
                        repeat: false,
                        ..Default::default()
                    },
                    move |_| {
                        if !shown_untracked() && props.cleanable.get_untracked() {
                            clear();
                        }
                    },
                );
            }
        });
    }

    let dismiss: Rc<dyn Fn(OpenChangeReason)> = {
        let change = change.clone();
        Rc::new(move |reason| {
            cx.emit(DatePickerEvent::Cancel);
            change(false, reason);
        })
    };
    let presence = Presence {
        open: Rc::new(shown),
        dismiss,
        shown: Rc::new(move |shown| {
            if shown {
                cx.emit(DatePickerEvent::Open);
                return;
            }
            cx.emit(DatePickerEvent::Close);
        }),
        // Back to the trigger, unless a press outside, disabling the picker or
        // the app's `onChange` took the keyboard somewhere else.
        back: Rc::new(move |popup| {
            let reason = open.take_closed_by();
            if !props.disabled.get_untracked() && reason != Some(OpenChangeReason::PressOutside) {
                anchor.focus_back(popup);
            }
        }),
        position: None,
    };
    let frame = DropdownFrame {
        presentation: props.presentation,
        placement: props.placement,
        align: props.align,
        offset: props.offset,
        margin: props.margin,
        popup_class: props.popup_class,
        popup_style: props.popup_style,
        popup_starting_class: props.popup_starting_class,
        popup_starting_style: props.popup_starting_style,
        popup_ending_class: props.popup_ending_class,
        popup_ending_style: props.popup_ending_style,
        backdrop_class: props.backdrop_class,
        backdrop_style: props.backdrop_style,
        platform: PopupPlatform {
            macos: props.popup_macos,
            windows: props.popup_windows,
        },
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
    let field_config = FieldConfig {
        min: Prop::bind(|| None),
        max: Prop::bind(|| None),
        precision: Prop::bind(move || props.time_precision.get().unwrap_or_default()),
        hour_cycle: props.hour_cycle,
        disabled: props.disabled,
        accessibility_label: props.time_accessibility_label,
        accessibility_described_by: Prop::bind(|| None),
        segment_class: props.segment_class,
        segment_style: props.segment_style,
        separator_class: props.separator_class,
        separator_style: props.separator_style,
        render_segment: props.render_segment,
    };

    let content = {
        let change = change.clone();
        Rc::new(move |sheet: bool| -> Vec<AnyElement> {
            let grid = Grid::new(config, move || date.get());
            if !sheet {
                grid.focus_days();
            }
            let picked: Rc<dyn Fn(Date)> = {
                let change = change.clone();
                Rc::new(move |d: Date| {
                    if props.disabled.get_untracked() {
                        return;
                    }
                    // A range's start: the popup stays for its end.
                    if !d.is_complete() {
                        cx.emit(DatePickerEvent::ChangeStart(PickedDate {
                            value: with_times(d),
                            time_precision: props.time_precision.get_untracked(),
                        }));
                        return;
                    }
                    // On the desktops the popup stays for the time and a
                    // press on the selected day again confirms it
                    // (`gpui-component`'s double click). A touch screen
                    // has no double click to close with: a tap picks the
                    // day at its time and closes the sheet, which opens
                    // again for the time.
                    if edits_time.get_untracked() && !sheet {
                        if d == date.get_untracked() {
                            change(false, OpenChangeReason::Select);
                            return;
                        }
                        report(with_times(d));
                        return;
                    }
                    report(with_times(d));
                    change(false, OpenChangeReason::Select);
                })
            };
            let presets = {
                let change = change.clone();
                dynamic(move || {
                    let presets = props.presets.get();
                    if presets.is_empty() {
                        return None;
                    }
                    let change = change.clone();
                    // One stop of Tab for the column: Up / Down (Home /
                    // End) move between the presets, Return / Space
                    // chooses one (WAI-ARIA's dialog has every control in
                    // the tab sequence).
                    let group = Roving::new(Pattern::Toolbar(Axis::Vertical), None);
                    let buttons = presets
                        .into_iter()
                        .map(|p| {
                            let change = change.clone();
                            let label = p.label.clone();
                            let description = p.description.clone();
                            let node = element_ref();
                            let item = group.register(node, false.into(), props.disabled, || {});
                            member(view(), &node, Some(item))
                                .role(AccessibilityRole::Button)
                                .label(label.clone())
                                .when_some(description.clone(), |v, d| {
                                    v.accessibility_description(d)
                                })
                                .disabled(props.disabled)
                                .app_class(props.preset_class)
                                .inline_style(move || props.preset_style.get())
                                .on_press(move || {
                                    if props.disabled.get_untracked() {
                                        return;
                                    }
                                    let v = p.value;
                                    let (start, end) = (
                                        v.start().map_or(untracked(default_time), |v| v.time()),
                                        v.end().map_or(untracked(default_time), |v| v.time()),
                                    );
                                    set_times((start, end));
                                    report(v);
                                    change(false, OpenChangeReason::Select);
                                })
                                .child(text(label))
                                .when_some(description, |v, d| {
                                    v.child(
                                        text(d)
                                            .app_class(props.preset_description_class)
                                            .inline_style(move || {
                                                props.preset_description_style.get()
                                            }),
                                    )
                                })
                                .into_element()
                        })
                        .collect::<Vec<_>>();
                    Some(
                        view()
                            .app_class(props.presets_class)
                            .inline_style(props.presets_style)
                            .children(buttons)
                            .into_element(),
                    )
                })
            };
            let time = when(
                move || edits_time.get(),
                move || {
                    let field_time = move || times.get().0;
                    let changed: Rc<dyn Fn(NaiveTime)> = Rc::new(move |t| {
                        if props.disabled.get_untracked() {
                            return;
                        }
                        set_times((t, times.get_untracked().1));
                        let d = date.get_untracked();
                        if d.is_complete() {
                            report(with_times(d));
                        }
                    });
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .app_class(props.time_class)
                        .inline_style(props.time_style)
                        .child(props.time_label.place(|l| l))
                        .child(
                            view()
                                .flex_row()
                                .disabled(props.disabled)
                                .app_class(props.time_field_class)
                                .inline_style(props.time_field_style)
                                .children(time_field::field(field_config, field_time, changed)),
                        )
                },
            );
            let calendar = view()
                .app_class(props.calendar_class)
                .inline_style(props.calendar_style)
                .children(calendar::calendar_view(grid, picked));
            // The app's header and footer around the content, so the
            // keyboard's stops go header, calendar, footer.
            vec![
                props.header.place(|h| h),
                view()
                    .app_class(props.content_class)
                    .inline_style(props.content_style)
                    .child(presets)
                    .child(view().child(calendar).child(time))
                    .into_element(),
                props.footer.place(|f| f),
            ]
        })
    };

    // The terminal's marks are lit while the trigger has the keys or the
    // calendar is open.
    let lit = move || !props.disabled.get() && (focused.get() || shown());
    let toggle = change;
    let trigger = props.trigger.place({
        let toggle = toggle.clone();
        move |t| {
            let toggle = toggle.clone();
            t.element_ref(&anchor)
                .role(AccessibilityRole::Combobox)
                .optional_label(props.accessibility_label)
                .accessibility_described_by_target(props.accessibility_described_by)
                .disabled(props.disabled)
                .focusable(move || !props.disabled.get())
                .accessibility_state(move || AccessibilityState {
                    expanded: Some(shown()),
                    has_popup: true,
                    disabled: props.disabled.get(),
                    ..AccessibilityState::default()
                })
                .accessibility_value(move || {
                    let format = props
                        .date_format
                        .get()
                        .map(|f| f.to_string())
                        .unwrap_or_else(|| {
                            display_format(props.time_precision.get(), props.hour_cycle.get())
                        });
                    let (start, end) = times.get();
                    DateTime::of(date.get(), start, end)
                        .format(&format)
                        .map(|text| AccessibilityValue {
                            text: Some(text.as_str().into()),
                            ..AccessibilityValue::default()
                        })
                })
                .on_layout(move |frame: &Bounds<Points>| width.set(Some(frame.size.width)))
                .on_focus(move || {
                    if props.disabled.get_untracked() {
                        anchor.blur();
                        return;
                    }
                    focused.set(true);
                })
                .on_blur(move || focused.set(false))
                .on_press(move || {
                    if props.disabled.get_untracked() {
                        return;
                    }
                    toggle(!shown_untracked(), OpenChangeReason::TriggerPress);
                })
        }
    });
    let terminal = crate::terminal::is_terminal();
    let clear_button = when(
        move || props.cleanable.get() && date.with(Date::is_some),
        move || {
            let clear = clear.clone();
            view()
                .role(AccessibilityRole::Button)
                .optional_label(props.clear_button_accessibility_label)
                .focusable(false)
                .disabled(props.disabled)
                .on_press(move || clear())
                .map(|v| match terminal {
                    // The terminal's own `×`, one of the trigger's marks.
                    true => crate::terminal::mark_slot(v, crate::terminal::CLEAR.trim_start(), lit),
                    false => v
                        .app_class(props.clear_button_class)
                        .inline_style(props.clear_button_style)
                        .child(props.clear_button.place(|c| c)),
                })
        },
    );
    let dropdown = popup::dropdown(anchor, width, None, frame, presence, content);
    match terminal {
        // The app's trigger with the terminal's marks over its band's end
        // (`trigger_marks`), as a `Select`'s; dimmed with it.
        true => view().child(view().disabled(props.disabled).child(trigger).child(
            crate::terminal::trigger_marks(clear_button, lit, move || {
                if props.disabled.get_untracked() {
                    return;
                }
                toggle(!shown_untracked(), OpenChangeReason::TriggerPress);
            }),
        )),
        false => view().child(trigger).child(clear_button),
    }
    .child(dropdown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_dates_with_times_parse() {
        let d = NaiveDate::from_ymd_opt(2026, 10, 28).unwrap();
        assert_eq!(
            parse_date_time("2026-10-28"),
            Some(d.and_hms_opt(0, 0, 0).unwrap())
        );
        assert_eq!(
            parse_date_time("2026-10-28T09:30"),
            Some(d.and_hms_opt(9, 30, 0).unwrap())
        );
        assert_eq!(
            parse_date_time("2026-10-28 09:30:15"),
            Some(d.and_hms_opt(9, 30, 15).unwrap())
        );
        assert_eq!(parse_date_time("2026-10-28T25:00"), None);
        assert_eq!(parse_date_time("tomorrow"), None);
    }

    #[test]
    fn a_format_chrono_cannot_write_gives_no_text() {
        let v = NaiveDate::from_ymd_opt(2026, 10, 28)
            .unwrap()
            .and_hms_opt(9, 5, 0)
            .unwrap();
        let single = DateTime::Single(Some(v));
        let range = DateTime::Range(Some(v), Some(v));
        assert_eq!(single.format("%H:%M").as_deref(), Some("09:05"));
        for format in ["%Q", "%Z", "%"] {
            assert_eq!(single.format(format), None, "{format}");
            assert_eq!(range.format(format), None, "{format}");
        }
    }

    #[test]
    fn values_show_as_dates_or_dates_and_times() {
        let v = NaiveDate::from_ymd_opt(2026, 10, 28)
            .unwrap()
            .and_hms_opt(9, 5, 0)
            .unwrap();
        assert_eq!(date_time_text(v, None), "2026-10-28");
        assert_eq!(
            date_time_text(v, Some(TimePrecision::Minute)),
            "2026-10-28T09:05"
        );
        assert_eq!(
            date_time_text(v, Some(TimePrecision::Second)),
            "2026-10-28T09:05:00"
        );
    }
}
