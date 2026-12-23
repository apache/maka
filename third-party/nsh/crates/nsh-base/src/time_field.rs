//! `TimeField`: a time of day edited a segment at a time (the hour, the
//! minute, the second, AM / PM), with no look of its own (`gpui-base`'s
//! `TimeField` and `TimeFieldState`).
//!
//! - **The editing rules** are `gpui-base`'s (`SegmentEditor`): one segment
//!   is selected; Up / Down step it and wrap within it (no carry into the
//!   next unit); Left / Right and Tab / Shift+Tab move between segments (Tab
//!   leaves the field from the last one); digits are typed with a two-digit
//!   buffer that moves to the next segment once no further digit could fit;
//!   `a` / `p` set AM / PM; Backspace and Delete reset the segment.
//! - **One native text field**, transparent and behind the segments, owns
//!   the keyboard, as `OtpInput`'s does: the platforms' typing, the numeric
//!   keypad on phones and the field screen readers know. Its accessible
//!   value is the formatted time, independent of the keyboard buffer.
//! - **A press** on a segment selects it and focuses the field; on the
//!   selected AM / PM it switches them (a phone's keypad has no `a` / `p`).
//!   A press elsewhere on the field selects the first.
//! - **The value** is `value` and `onChange({ value })`, `"HH:MM"` or
//!   `"HH:MM:SS"` (24-hour, whatever the field shows), or the field's own
//!   from `defaultValue`. A value the app sets is shown unless it is the
//!   user's change coming back (a key or more behind, as `OtpInput`'s).
//! - **`min` and `max`** bound the time (both optional). A step that would
//!   go past a bound lands on it, and a typed time is held to the range
//!   when its segment completes (or the field is left). A `min` after
//!   `max` leaves both out.

use std::rc::Rc;

use chrono::{NaiveTime, Timelike};
use nsh_core::{
    element::{JsHost, JsIn, JsOwned, JsValue, PropError, TextPartStyle, TsTypes, input},
    keymap::When,
    prelude::*,
};

use crate::otp_input::{diff, digit, echoed, utf16_len};

/// The smallest unit a [`TimeField`] edits (`gpui-base`'s
/// `TimePrecision`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
pub enum TimePrecision {
    /// Hours and minutes, `09:30`.
    #[default]
    Minute,
    /// Hours, minutes and seconds, `09:30:15`.
    Second,
}

impl TimePrecision {
    /// The `chrono` format that shows a time at this precision and cycle.
    pub fn format(self, hour_cycle: HourCycle) -> &'static str {
        match (self, hour_cycle) {
            (Self::Minute, HourCycle::H23) => "%H:%M",
            (Self::Second, HourCycle::H23) => "%H:%M:%S",
            (Self::Minute, HourCycle::H12) => "%I:%M %p",
            (Self::Second, HourCycle::H12) => "%I:%M:%S %p",
        }
    }

    /// `time` without the parts finer than this precision.
    pub fn truncate(self, time: NaiveTime) -> NaiveTime {
        let second = match self {
            Self::Minute => 0,
            Self::Second => time.second(),
        };
        NaiveTime::from_hms_opt(time.hour(), time.minute(), second).unwrap_or(time)
    }
}

/// How a [`TimeField`] counts the hours (`gpui-base`'s `HourCycle`, the
/// Unicode `hourCycle` values).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
pub enum HourCycle {
    /// `00` to `23`.
    #[default]
    H23,
    /// `12` to `11`, with an AM / PM segment.
    H12,
}

/// One segment of a [`TimeField`] (`gpui-base`'s `TimeSegment`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
pub enum TimeSegment {
    /// The hour.
    #[default]
    Hour,
    /// The minute.
    Minute,
    /// The second.
    Second,
    /// AM or PM, with [`HourCycle::H12`].
    Period,
}

/// A time of day as JS passes it (TS `string`): `"HH:MM"` or
/// `"HH:MM:SS"`, 24-hour.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TimeOfDay(pub NaiveTime);

impl From<NaiveTime> for TimeOfDay {
    fn from(time: NaiveTime) -> Self {
        Self(time)
    }
}

/// `"HH:MM"` or `"HH:MM:SS"`.
pub(crate) fn parse_time(text: &str) -> Option<NaiveTime> {
    let text = text.trim();
    NaiveTime::parse_from_str(text, "%H:%M:%S")
        .or_else(|_| NaiveTime::parse_from_str(text, "%H:%M"))
        .ok()
}

/// `time` as `"HH:MM"`, with its seconds at [`TimePrecision::Second`].
pub(crate) fn format_time(time: NaiveTime, precision: TimePrecision) -> SharedString {
    let format = match precision {
        TimePrecision::Minute => "%H:%M",
        TimePrecision::Second => "%H:%M:%S",
    };
    time.format(format).to_string().into()
}

impl JsValue for TimeOfDay {
    fn ts_type(_types: &mut TsTypes) -> String {
        "string".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        value
            .as_string()
            .and_then(|s| parse_time(&s))
            .map(Self)
            .ok_or_else(|| value.expected("a time of day (`09:30`, `09:30:15`)"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let precision = if self.0.second() == 0 {
            TimePrecision::Minute
        } else {
            TimePrecision::Second
        };
        format_time(self.0, precision).to_js(host)
    }
}

/// A segment as `renderSegment` draws it: which it is and what it shows
/// (`gpui-base`'s `TimeFieldSegmentState` without its states), so the
/// drawing changes only with the time. The states are the segment's
/// (`focus:` while the keys edit it, `disabled:` with the field; with
/// `group` in `segmentClass`, its content's `group-focus:`,
/// `group-disabled:`): moving between the segments, the focus coming and
/// going and `disabled` draw nothing again.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct TimeFieldSegmentEntry {
    /// Which segment it is.
    pub segment: TimeSegment,
    /// Its value: the hour on the field's clock, the minute or the second,
    /// `0` for AM and `1` for PM.
    pub value: u32,
    /// What it shows: two digits, or `AM` / `PM`.
    pub label: SharedString,
}

/// The editing rules of a time field (`gpui-base`'s `SegmentEditor`),
/// apart from the focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SegmentEditor {
    pub(crate) time: NaiveTime,
    precision: TimePrecision,
    hour_cycle: HourCycle,
    pub(crate) segment: TimeSegment,
    /// The first digit typed into the selected segment, awaiting a second.
    pending_digit: Option<u32>,
    /// The earliest and latest times a step or a typed time stays within.
    min: Option<NaiveTime>,
    max: Option<NaiveTime>,
}

impl SegmentEditor {
    pub(crate) fn new(time: NaiveTime, precision: TimePrecision, hour_cycle: HourCycle) -> Self {
        Self {
            time: precision.truncate(time),
            precision,
            hour_cycle,
            segment: TimeSegment::Hour,
            pending_digit: None,
            min: None,
            max: None,
        }
    }

    /// Sets the bounds a step or a typed time stays within, `min` not after
    /// `max` (the field leaves both out when it is).
    pub(crate) fn set_bounds(&mut self, min: Option<NaiveTime>, max: Option<NaiveTime>) {
        self.min = min;
        self.max = max;
    }

    /// `time` held to the bounds, at the field's precision.
    fn held(&self, time: NaiveTime) -> NaiveTime {
        let time = self.precision.truncate(time);
        let time = match (self.min, self.max) {
            (Some(min), Some(max)) => time.max(min).min(max),
            (Some(min), None) => time.max(min),
            (None, Some(max)) => time.min(max),
            (None, None) => time,
        };
        self.precision.truncate(time)
    }

    /// Holds the time to the bounds: a typed time's commit, or a step past
    /// one.
    pub(crate) fn hold(&mut self) -> bool {
        self.pending_digit = None;
        let time = self.held(self.time);
        let changed = time != self.time;
        self.time = time;
        changed
    }

    /// The segments shown, in reading order.
    pub(crate) fn segments(&self) -> &'static [TimeSegment] {
        use TimeSegment::*;
        match (self.precision, self.hour_cycle) {
            (TimePrecision::Minute, HourCycle::H23) => &[Hour, Minute],
            (TimePrecision::Second, HourCycle::H23) => &[Hour, Minute, Second],
            (TimePrecision::Minute, HourCycle::H12) => &[Hour, Minute, Period],
            (TimePrecision::Second, HourCycle::H12) => &[Hour, Minute, Second, Period],
        }
    }

    /// The range a segment's shown value takes, inclusive.
    fn bounds(&self, segment: TimeSegment) -> (u32, u32) {
        match (segment, self.hour_cycle) {
            (TimeSegment::Hour, HourCycle::H23) => (0, 23),
            (TimeSegment::Hour, HourCycle::H12) => (1, 12),
            (TimeSegment::Minute | TimeSegment::Second, _) => (0, 59),
            (TimeSegment::Period, _) => (0, 1),
        }
    }

    /// A segment's shown value: the hour on the cycle, `0` AM and `1` PM.
    pub(crate) fn value(&self, segment: TimeSegment) -> u32 {
        let hour = self.time.hour();
        match (segment, self.hour_cycle) {
            (TimeSegment::Hour, HourCycle::H23) => hour,
            (TimeSegment::Hour, HourCycle::H12) => (hour + 11) % 12 + 1,
            (TimeSegment::Minute, _) => self.time.minute(),
            (TimeSegment::Second, _) => self.time.second(),
            (TimeSegment::Period, _) => hour / 12,
        }
    }

    pub(crate) fn label(&self, segment: TimeSegment) -> SharedString {
        match segment {
            TimeSegment::Period if self.value(segment) == 0 => "AM".into(),
            TimeSegment::Period => "PM".into(),
            _ => format!("{:02}", self.value(segment)).into(),
        }
    }

    fn with_value(&self, segment: TimeSegment, value: u32) -> NaiveTime {
        let time = self.time;
        let pm_offset = time.hour() / 12 * 12;
        match (segment, self.hour_cycle) {
            (TimeSegment::Hour, HourCycle::H23) => time.with_hour(value),
            // 12 AM is midnight and 12 PM is noon.
            (TimeSegment::Hour, HourCycle::H12) => time.with_hour(value % 12 + pm_offset),
            (TimeSegment::Minute, _) => time.with_minute(value),
            (TimeSegment::Second, _) => time.with_second(value),
            (TimeSegment::Period, _) => time.with_hour(time.hour() % 12 + value * 12),
        }
        .unwrap_or(time)
    }

    pub(crate) fn set_format(&mut self, precision: TimePrecision, hour_cycle: HourCycle) {
        self.precision = precision;
        self.hour_cycle = hour_cycle;
        self.time = precision.truncate(self.time);
        if !self.segments().contains(&self.segment) {
            self.segment = TimeSegment::Hour;
        }
        self.pending_digit = None;
    }

    /// Shows `time`; a half-typed segment stays when it is the same.
    pub(crate) fn set_time(&mut self, time: NaiveTime) -> bool {
        let time = self.precision.truncate(time);
        if self.time == time {
            return false;
        }
        self.time = time;
        self.pending_digit = None;
        true
    }

    pub(crate) fn select_segment(&mut self, segment: TimeSegment) -> bool {
        if !self.segments().contains(&segment) {
            return false;
        }
        self.segment = segment;
        self.pending_digit = None;
        true
    }

    /// Moves the selection by `offset`; `false` at either end.
    pub(crate) fn move_segment(&mut self, offset: isize) -> bool {
        let segments = self.segments();
        let ix = segments
            .iter()
            .position(|s| *s == self.segment)
            .unwrap_or(0);
        let Some(next) = ix
            .checked_add_signed(offset)
            .and_then(|ix| segments.get(ix))
        else {
            return false;
        };
        self.select_segment(*next)
    }

    /// Steps the selected segment by `delta`, wrapping within it; a step
    /// past a bound lands on it.
    pub(crate) fn step(&mut self, delta: i32) -> bool {
        self.pending_digit = None;
        // At a bound, a step out of the range does nothing: the segment
        // would otherwise wrap (09:00's minute down to 09:59) inside it.
        if (delta > 0 && self.max.is_some_and(|max| self.time >= max))
            || (delta < 0 && self.min.is_some_and(|min| self.time <= min))
        {
            return false;
        }
        let (min, max) = self.bounds(self.segment);
        let span = (max - min + 1) as i32;
        let value = (self.value(self.segment) as i32 - min as i32 + delta).rem_euclid(span);
        let before = self.time;
        self.replace_segment(value as u32 + min);
        self.hold();
        self.time != before
    }

    pub(crate) fn input_digit(&mut self, digit: u32) -> bool {
        if self.segment == TimeSegment::Period {
            return false;
        }
        let (min, max) = self.bounds(self.segment);
        let (value, complete) = match self.pending_digit.take() {
            Some(first) if (min..=max).contains(&(first * 10 + digit)) => {
                (first * 10 + digit, true)
            }
            // The two digits make no valid value: the new one starts over.
            _ => (digit, digit * 10 > max),
        };
        if !complete {
            self.pending_digit = Some(digit);
        }
        let before = self.time;
        self.replace_segment(value);
        if complete {
            // A digit held awaiting its second is no time yet: only a
            // complete segment's time is held to the bounds.
            self.hold();
            self.move_segment(1);
        }
        self.time != before
    }

    /// `a` or `p` typed into the AM / PM segment.
    pub(crate) fn input_period(&mut self, pm: bool) -> bool {
        if self.segment != TimeSegment::Period {
            return false;
        }
        let before = self.time;
        self.replace_segment(pm as u32);
        self.hold();
        self.time != before
    }

    /// Resets the selected segment: zero, or `12` / AM on a 12-hour clock.
    pub(crate) fn clear_segment(&mut self) -> bool {
        self.pending_digit = None;
        let before = self.time;
        self.replace_segment(0);
        self.hold();
        self.time != before
    }

    fn replace_segment(&mut self, value: u32) -> bool {
        let time = self.with_value(self.segment, value);
        let changed = time != self.time;
        self.time = time;
        changed
    }
}

/// The props of [`TimeField`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct TimeFieldProps {
    /// The time (controlled): the app owns it and sets it in `onChange`.
    /// Without it the field keeps its own.
    pub value: Prop<Option<TimeOfDay>>,
    /// The time at first, while `value` is not set (default `00:00`).
    #[prop(default)]
    pub default_value: Prop<TimeOfDay>,
    /// The earliest time (default none), as `value` writes one. A step that
    /// would go before it lands on it, and a typed time before it is held
    /// to it. Ignored with a `max` earlier than it.
    pub min: Prop<Option<TimeOfDay>>,
    /// The latest time (default none). As `min`, from above.
    pub max: Prop<Option<TimeOfDay>>,
    /// The smallest unit it edits (default `"minute"`).
    #[prop(default)]
    pub precision: Prop<TimePrecision>,
    /// How it counts the hours (default `"h23"`).
    #[prop(default)]
    pub hour_cycle: Prop<HourCycle>,
    /// No focus and no editing; `disabled:` styles apply to the field and
    /// its segments, and screen readers say it is dimmed.
    #[prop(default)]
    pub disabled: Prop<bool>,
    /// What screen readers call the field, followed by its formatted time.
    pub accessibility_label: Prop<Option<SharedString>>,
    /// The element whose text describes the field for screen readers (its
    /// error or help line), read after its name each time it is focused, as
    /// a view's `accessibilityDescribedBy`.
    pub accessibility_described_by: Prop<Option<nsh_core::element::ElementTarget>>,
    /// The classes of each segment: `focus:` on the selected one while the
    /// field has the focus, `disabled:` with the field; with `group`, its
    /// content follows them (`group-focus:`, `group-disabled:`).
    pub segment_class: Prop<Option<SharedString>>,
    /// The inline style of each segment, over its classes: its text styles
    /// too, which its label inherits.
    #[prop(default)]
    pub segment_style: Prop<TextPartStyle>,
    /// The classes of the `:` between the numbers.
    pub separator_class: Prop<Option<SharedString>>,
    /// The inline style of each `:`, over its classes.
    #[prop(default)]
    pub separator_style: Prop<TextPartStyle>,
    /// Draws each segment's content from what it is and shows, never its
    /// state (`gpui-base`'s `render_segment`): drawn again only when its
    /// value changes.
    pub render_segment: Prop<Option<Renderer<TimeFieldSegmentEntry>>>,
}

/// The events of a [`TimeField`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum TimeFieldEvent {
    /// The user changed the time (`gpui-base`'s `Change`). A `value` the
    /// app passes is never reported.
    #[args(value)]
    Change(TimeOfDay),
}

/// What a time field takes: the props of a `TimeField`, or the ones a
/// `DatePicker` passes on.
#[derive(Clone, Copy)]
pub(crate) struct FieldConfig {
    pub(crate) min: Prop<Option<TimeOfDay>>,
    pub(crate) max: Prop<Option<TimeOfDay>>,
    pub(crate) precision: Prop<TimePrecision>,
    pub(crate) hour_cycle: Prop<HourCycle>,
    pub(crate) disabled: Prop<bool>,
    pub(crate) accessibility_label: Prop<Option<SharedString>>,
    pub(crate) accessibility_described_by: Prop<Option<nsh_core::element::ElementTarget>>,
    pub(crate) segment_class: Prop<Option<SharedString>>,
    pub(crate) segment_style: Prop<TextPartStyle>,
    pub(crate) separator_class: Prop<Option<SharedString>>,
    pub(crate) separator_style: Prop<TextPartStyle>,
    pub(crate) render_segment: Prop<Option<Renderer<TimeFieldSegmentEntry>>>,
}

/// Applies an edit to the shown time, reporting it when it changed it.
type Edit = Rc<dyn Fn(&dyn Fn(&mut SegmentEditor) -> bool)>;

/// How many reported times the field waits to see come back as `value`.
const ECHOES: usize = 16;

/// The bounds a field's edits stay within: none for a `min` after `max`.
fn bounds(config: FieldConfig) -> (Option<NaiveTime>, Option<NaiveTime>) {
    let min = config.min.get();
    let max = config.max.get();
    match (min, max) {
        (Some(min), Some(max)) if max.0 < min.0 => (None, None),
        _ => (min.map(|t| t.0), max.map(|t| t.0)),
    }
}

/// A time field's content: its segments over its native field, showing
/// `time` (tracked; the app's) and reporting the user's edits to
/// `changed`.
pub(crate) fn field(
    config: FieldConfig,
    time: impl Fn() -> NaiveTime + 'static,
    changed: Rc<dyn Fn(NaiveTime)>,
) -> Vec<AnyElement> {
    let editor = signal(SegmentEditor::new(
        untracked(&time),
        config.precision.get_untracked(),
        config.hour_cycle.get_untracked(),
    ));
    let shown =
        move || editor.with(|e| e.time.format(e.precision.format(e.hour_cycle)).to_string());
    // Formatting the input itself races edits already queued by the platform.
    // Keep the keyboard buffer independent of the selected segment and time.
    const SINK_LIMIT: usize = 256;
    let sink = signal(String::new());
    let reset = signal(false);
    let echoes = stored(Vec::<String>::new());
    let focused = signal(false);
    let field_ref = element_ref();

    effect(move || {
        let (precision, cycle) = (config.precision.get(), config.hour_cycle.get());
        untracked(|| editor.update(|e| e.set_format(precision, cycle)));
    });
    // A time the app sets shows unless it is the user's own coming back.
    effect(move || {
        let t = time();
        untracked(|| {
            let key = t.to_string();
            if echoes.with(|e| echoed(e, &key)) {
                return;
            }
            echoes.with(Vec::clear);
            editor.update(|e| {
                e.set_time(t);
            });
        });
    });
    // Turning disabled while focused drops the keyboard focus immediately so
    // no platform can leave a stale focus behind. Also discard any half-typed
    // digit because `on_blur` skips `hold()` while disabled.
    effect(move || {
        if config.disabled.get() {
            untracked(|| {
                if editor.with(|e| e.pending_digit.is_some()) {
                    editor.update(|e| e.pending_digit = None);
                }
                if focused.get() {
                    focused.set(false);
                    field_ref.blur();
                }
            });
        }
    });

    let edit: Edit = Rc::new(move |f| {
        let mut e = editor.get_untracked();
        let (min, max) = untracked(|| bounds(config));
        e.set_bounds(min, max);
        let did = f(&mut e);
        editor.set(e);
        if did {
            let key = e.time.to_string();
            echoes.with(|echoes| {
                if echoes.len() == ECHOES {
                    echoes.remove(0);
                }
                echoes.push(key);
            });
            changed(e.time);
        }
    });

    let insert = {
        let edit = edit.clone();
        move |inserted: &str| {
            if config.disabled.get_untracked() {
                return;
            }
            for c in inserted.chars() {
                if let Some(d) = digit(c) {
                    let d = d as u32 - '0' as u32;
                    edit(&move |e: &mut SegmentEditor| e.input_digit(d));
                } else if matches!(c, 'a' | 'A' | 'p' | 'P') {
                    let pm = matches!(c, 'p' | 'P');
                    edit(&move |e: &mut SegmentEditor| e.input_period(pm));
                }
            }
        }
    };
    let paste = insert.clone();
    let clear = edit.clone();
    let backspace = edit.clone();

    // The keys while the field has the focus: bound again only when the
    // focus or `disabled` change, not on every edit.
    let keys_edit = edit.clone();
    effect(move || {
        if !focused.get() || config.disabled.get() {
            return;
        }
        let up = keys_edit.clone();
        bind_key("up", true, move || up(&|e| e.step(1)));
        let down = keys_edit.clone();
        bind_key("down", true, move || down(&|e| e.step(-1)));
        let left = keys_edit.clone();
        bind_key("left", true, move || {
            left(&|e| {
                let held = e.hold();
                e.move_segment(-1);
                held
            })
        });
        let right = keys_edit.clone();
        bind_key("right", true, move || {
            right(&|e| {
                let held = e.hold();
                e.move_segment(1);
                held
            })
        });
    });
    // Tab walks the segments, and leaves the field from the last one (the
    // first one for Shift+Tab): unbound there. Bound again only when the
    // selection reaches or leaves an end.
    let ends = computed(move || {
        editor.with(|e| {
            let segments = e.segments();
            (
                segments.first() == Some(&e.segment),
                segments.last() == Some(&e.segment),
            )
        })
    });
    let tab_edit = edit.clone();
    effect(move || {
        if !focused.get() || config.disabled.get() {
            return;
        }
        let (first, last) = ends.get();
        if !last {
            let next = tab_edit.clone();
            bind_key("tab", false, move || {
                next(&|e| {
                    let held = e.hold();
                    e.move_segment(1);
                    held
                })
            });
        }
        if !first {
            let previous = tab_edit.clone();
            bind_key("shift+tab", false, move || {
                previous(&|e| {
                    let held = e.hold();
                    e.move_segment(-1);
                    held
                })
            });
        }
    });

    // Leaving the field holds a half-typed time to the bounds.
    let commit = edit.clone();
    let native = input()
        .element_ref(&field_ref)
        .absolute()
        .inset_0()
        .p_0()
        .border(px(0.0))
        .bg(AdaptiveColor::TRANSPARENT)
        .text_color(AdaptiveColor::TRANSPARENT)
        .selection_color(transparent_black())
        .caret(false)
        .keyboard_type(KeyboardType::Number)
        .auto_correct(false)
        .auto_capitalize(AutoCapitalize::None)
        // A disabled field takes no edits either (the platforms' text
        // fields stay editable under a disabled view).
        .readonly(config.disabled)
        .disabled(config.disabled)
        // Native editors expose the keyboard buffer as their value, so
        // include the formatted time in the name they actually announce.
        .label(move || -> SharedString {
            match config.accessibility_label.get() {
                Some(label) => format!("{label}, {}", shown()).into(),
                None => shown().into(),
            }
        })
        .accessibility_described_by_target(config.accessibility_described_by)
        .accessibility_value(move || {
            Some(nsh_core::AccessibilityValue {
                text: Some(shown().into()),
                ..Default::default()
            })
        })
        .paste_behavior(PasteBehavior::Report)
        .on_paste(move |event: &PasteEvent| paste(&event.text))
        .value(move || {
            if reset.get() {
                String::new()
            } else {
                sink.get()
            }
        })
        .on_key_press(move |key: &str| {
            if key == "Backspace"
                && !config.disabled.get_untracked()
                && (reset.get_untracked() || sink.with_untracked(String::is_empty))
            {
                backspace(&SegmentEditor::clear_segment);
            }
        })
        .on_change(move |text: &str| {
            // After emptying a long buffer, queued edits can still arrive with
            // the old contents. A new short edit starts in the empty field.
            let was_reset = reset.get_untracked();
            let (deleted, inserted) = sink.with_untracked(|before| {
                if was_reset && text.len() < SINK_LIMIT {
                    (0, text)
                } else {
                    diff(before, text)
                }
            });
            if inserted.is_empty() && deleted > 0 && !config.disabled.get_untracked() {
                clear(&SegmentEditor::clear_segment);
            }
            insert(inserted);
            // Echo even an oversized report before clearing it next frame.
            // Otherwise a stale clear and the next clear deduplicate to "".
            if text.len() > SINK_LIMIT
                && (was_reset || sink.with_untracked(|s| s.len() <= SINK_LIMIT))
            {
                request_animation_frame(move |_| {
                    if sink.with_untracked(|s| s.len() > SINK_LIMIT) {
                        reset.set(true);
                    }
                });
            }
            reset.set(false);
            sink.set(text.to_owned());
        })
        .on_selection_change(move |selection: &Selection| {
            if config.disabled.get_untracked() {
                return;
            }
            let end = if reset.get_untracked() {
                0
            } else {
                sink.with_untracked(|s| utf16_len(s))
            };
            // AppKit can report the new caret before the corresponding edit.
            let ahead = selection.start == selection.end && selection.start > end;
            if !ahead && (selection.start, selection.end) != (end, end) {
                field_ref.set_selection(end, end);
            }
        })
        .on_focus(move || {
            if config.disabled.get_untracked() {
                field_ref.blur();
                return;
            }
            focused.set(true);
        })
        .on_blur(move || {
            let was_focused = focused.get_untracked();
            sink.set(String::new());
            reset.set(false);
            focused.set(false);
            if !was_focused || config.disabled.get_untracked() {
                return;
            }
            commit(&SegmentEditor::hold);
        })
        .into_element();

    // The segments change with the precision and the hour cycle only: an
    // edit updates their texts, it makes no views.
    let list = computed(move || editor.with(|e| e.segments()));
    let segments = dynamic(move || {
        let edit = edit.clone();
        let list = list.get();
        let mut out = Vec::with_capacity(list.len() * 2);
        for (ix, &segment) in list.iter().enumerate() {
            if ix > 0 && segment != TimeSegment::Period {
                out.push(
                    text(":")
                        .accessibility_elements_hidden(true)
                        .project_disabled(config.disabled)
                        .app_class(config.separator_class)
                        .inline_style(move || config.separator_style.get())
                        .into_element(),
                );
            }
            out.push(segment_view(
                config,
                editor,
                focused,
                field_ref,
                segment,
                edit.clone(),
            ));
        }
        out
    });
    vec![native, segments]
}

/// Binds `key` while the current owner lives, firing on any focus.
fn bind_key(key: &str, repeat: bool, f: impl Fn() + 'static) {
    on_key_with(
        key,
        KeyOptions {
            when: When::Always,
            repeat,
            ..Default::default()
        },
        move |_| f(),
    );
}

/// A segment: the app's `renderSegment`, else its label.
fn segment_view(
    config: FieldConfig,
    editor: Signal<SegmentEditor>,
    focused: Signal<bool>,
    field_ref: ElementRef,
    segment: TimeSegment,
    edit: Edit,
) -> AnyElement {
    // What the segment shows, apart from its state: a move between the
    // segments or the focus changes only `selected`, which draws nothing.
    let entry = computed(move || {
        editor.with(|e| TimeFieldSegmentEntry {
            segment,
            value: e.value(segment),
            label: e.label(segment),
        })
    });
    let selected = computed(move || focused.get() && editor.with(|e| e.segment == segment));
    let custom = computed(move || config.render_segment.with(Option::is_some));
    view()
        // The field tells screen readers the time.
        .accessibility_elements_hidden(true)
        .focusable(false)
        .project_disabled(config.disabled)
        .project_focused(selected)
        .app_class(config.segment_class)
        .inline_style(move || config.segment_style.get())
        .on_press(move || {
            if config.disabled.get_untracked() {
                return;
            }
            if selected.get_untracked() && segment == TimeSegment::Period {
                edit(&|e| {
                    let pm = e.value(TimeSegment::Period) == 0;
                    e.input_period(pm)
                });
            } else {
                edit(&|e| {
                    let held = e.hold();
                    e.select_segment(segment);
                    held
                });
            }
            field_ref.focus();
        })
        .child(dynamic(move || {
            if custom.get() {
                return dynamic(move || {
                    let render = config.render_segment.get()?;
                    Some(render.render(format!("segment-{segment:?}"), entry.get()))
                });
            }
            text(move || entry.with(|e| e.label.clone())).into_element()
        }))
        .into_element()
}

/// A time of day edited a segment at a time (`gpui-base`'s `TimeField`):
/// the hour, the minute, with `precision="second"` the second, with
/// `hourCycle="h12"` AM / PM, separated by `:`. The keys edit the selected
/// segment (digits, Up / Down, `a` / `p`, Backspace) and move between them
/// (Left / Right, Tab); a press selects one. The time is `value` and
/// `onChange` (or the field's own, from `defaultValue`), within the optional
/// `min` and `max`. It looks like nothing: the app's `class` and `style` lay
/// out the field (`flex-row`), the parts style the segments and separators,
/// or `renderSegment` draws them.
#[component]
pub fn TimeField(props: TimeFieldProps, cx: Scope<TimeFieldEvent>) -> impl IntoElement {
    let own = signal(props.default_value.get_untracked().0);
    let time = move || props.value.get().map(|t| t.0).unwrap_or_else(|| own.get());
    let changed: Rc<dyn Fn(NaiveTime)> = Rc::new(move |t| {
        if props.value.get_untracked().is_none() {
            own.set(t);
        }
        cx.emit(TimeFieldEvent::Change(TimeOfDay(t)));
    });
    let config = FieldConfig {
        min: props.min,
        max: props.max,
        precision: props.precision,
        hour_cycle: props.hour_cycle,
        disabled: props.disabled,
        accessibility_label: props.accessibility_label,
        accessibility_described_by: props.accessibility_described_by,
        segment_class: props.segment_class,
        segment_style: props.segment_style,
        separator_class: props.separator_class,
        separator_style: props.separator_style,
        render_segment: props.render_segment,
    };
    view()
        .flex_row()
        .disabled(props.disabled)
        .children(field(config, time, changed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(h: u32, m: u32, s: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, s).unwrap()
    }

    fn editor(precision: TimePrecision, cycle: HourCycle) -> SegmentEditor {
        SegmentEditor::new(t(9, 30, 0), precision, cycle)
    }

    #[test]
    fn digits_fill_a_segment_and_move_on_once_no_digit_fits() {
        // `gpui-base`'s `typing_digits_advances_segments`.
        let mut e = editor(TimePrecision::Minute, HourCycle::H23);
        assert!(e.input_digit(1));
        assert_eq!((e.time, e.segment), (t(1, 30, 0), TimeSegment::Hour));
        e.input_digit(4);
        assert_eq!((e.time, e.segment), (t(14, 30, 0), TimeSegment::Minute));
        // No minute is 7x: 7 completes it (the last segment: it stays).
        e.input_digit(7);
        assert_eq!((e.time, e.segment), (t(14, 7, 0), TimeSegment::Minute));
        // An hour digit above 2 completes the hour at once.
        e.select_segment(TimeSegment::Hour);
        e.input_digit(5);
        assert_eq!((e.time, e.segment), (t(5, 7, 0), TimeSegment::Minute));
    }

    #[test]
    fn steps_wrap_within_a_segment_without_carrying() {
        let mut e = SegmentEditor::new(t(23, 59, 0), TimePrecision::Minute, HourCycle::H23);
        e.select_segment(TimeSegment::Minute);
        e.step(1);
        assert_eq!(e.time, t(23, 0, 0));
        e.select_segment(TimeSegment::Hour);
        e.step(1);
        assert_eq!(e.time, t(0, 0, 0));
        e.step(-1);
        assert_eq!(e.time, t(23, 0, 0));
    }

    #[test]
    fn a_twelve_hour_clock_keeps_noon_and_midnight_apart() {
        let mut e = SegmentEditor::new(t(0, 15, 0), TimePrecision::Minute, HourCycle::H12);
        assert_eq!(e.label(TimeSegment::Hour), "12");
        assert_eq!(e.label(TimeSegment::Period), "AM");
        e.select_segment(TimeSegment::Period);
        e.input_period(true);
        assert_eq!(e.time, t(12, 15, 0));
        e.select_segment(TimeSegment::Hour);
        e.input_digit(1);
        e.input_digit(1);
        assert_eq!(e.time, t(23, 15, 0));
        e.select_segment(TimeSegment::Hour);
        e.clear_segment();
        assert_eq!(e.time, t(12, 15, 0), "12 PM: the hour resets, PM stays");
    }

    #[test]
    fn segments_follow_the_precision_and_the_cycle() {
        let mut e = editor(TimePrecision::Second, HourCycle::H12);
        assert_eq!(
            e.segments(),
            [
                TimeSegment::Hour,
                TimeSegment::Minute,
                TimeSegment::Second,
                TimeSegment::Period
            ]
        );
        e.select_segment(TimeSegment::Second);
        e.set_format(TimePrecision::Minute, HourCycle::H23);
        assert_eq!(
            e.segment,
            TimeSegment::Hour,
            "a segment gone selects the hour"
        );
        assert!(!e.move_segment(2));
        assert!(e.move_segment(1));
        assert!(!e.move_segment(1));
    }
}
