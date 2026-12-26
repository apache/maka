//! `Slider`: a value, or a range of two, picked along a track, with no
//! look of its own (`gpui-base`'s `slider.rs`).

use nsh_core::{
    AccessibilityActionDef, AccessibilityValue, KeyEvent,
    element::{JsHost, JsIn, JsOwned, JsValue, PropError, Renderer, Style, TsTypes, layout_rtl},
    geometry::{Along, Axis},
    prelude::*,
};

use self::SliderThumb as Thumb;
use crate::{
    keys::bind_while,
    numeric::{self, Range},
    terminal::{self, SLIDER_THUMB, columns_in, is_terminal, slider_track, track_cell},
};

/// A slider's value (TS `number | [number, number]`, `SliderValue`): one
/// number, or a range of two with one thumb each (`gpui-base`'s
/// `SliderValue`). A range's start is never past its end.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SliderValue {
    /// One value, one thumb.
    Single(f64),
    /// From a start to an end, a thumb at each.
    Range(f64, f64),
}

impl Default for SliderValue {
    /// One value, 0.
    fn default() -> Self {
        Self::Single(0.0)
    }
}

impl From<f64> for SliderValue {
    fn from(value: f64) -> Self {
        Self::Single(value)
    }
}

impl From<(f64, f64)> for SliderValue {
    fn from((start, end): (f64, f64)) -> Self {
        Self::Range(start, end)
    }
}

impl From<std::ops::Range<f64>> for SliderValue {
    fn from(range: std::ops::Range<f64>) -> Self {
        Self::Range(range.start, range.end)
    }
}

impl SliderValue {
    /// Whether it is a range of two values.
    pub fn is_range(&self) -> bool {
        matches!(self, Self::Range(..))
    }

    /// A range's start; a single value's value.
    pub fn start(&self) -> f64 {
        match *self {
            Self::Single(v) | Self::Range(v, _) => v,
        }
    }

    /// A range's end; a single value's value.
    pub fn end(&self) -> f64 {
        match *self {
            Self::Single(v) | Self::Range(_, v) => v,
        }
    }

    /// The value of `thumb`.
    fn of(&self, thumb: Thumb) -> f64 {
        match thumb {
            Thumb::Start => self.start(),
            Thumb::End => self.end(),
        }
    }

    /// The value as a slider shows it: in `range`, a range's ends in order.
    fn held(self, range: &Range) -> Self {
        match self {
            Self::Single(v) => Self::Single(range.clamp(v)),
            Self::Range(a, b) => {
                let (a, b) = (range.clamp(a), range.clamp(b));
                Self::Range(a.min(b), a.max(b))
            }
        }
    }

    /// The value with `thumb` at `v`: a range's thumbs never cross (the
    /// start stays at or before the end, the end at or after the start,
    /// as `gpui-base`'s `set_start` / `set_end`).
    fn with(self, thumb: Thumb, v: f64) -> Self {
        match (self, thumb) {
            (Self::Single(_), _) => Self::Single(v),
            (Self::Range(_, end), Thumb::Start) => Self::Range(v.min(end), end),
            (Self::Range(start, _), Thumb::End) => Self::Range(start, v.max(start)),
        }
    }
}

impl JsValue for SliderValue {
    fn ts_type(types: &mut TsTypes) -> String {
        types.declare("SliderValue", |_| {
            "/** A slider's value: one number, or a range of two (`[start, end]`), a thumb each. */\n\
             export type SliderValue = number | [number, number];\n"
                .to_owned()
        })
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if let Some(n) = value.as_number() {
            return Ok(Self::Single(n));
        }
        let wanted = "a number or `[start, end]`";
        if value.array_len()?.is_none() {
            return Err(value.expected(wanted));
        }
        match Vec::<f64>::from_js(value)?[..] {
            [start, end] => Ok(Self::Range(start, end)),
            _ => Err(value.expected(wanted)),
        }
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        match *self {
            Self::Single(v) => v.to_js(host),
            Self::Range(start, end) => vec![start, end].to_js(host),
        }
    }
}

/// How values spread along a slider's track (`gpui-base`'s
/// `SliderScale`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
pub enum SliderScale {
    /// Evenly: halfway along is halfway from `min` to `max`.
    #[default]
    Linear,
    /// By orders of magnitude, for a range over several (a volume, a
    /// frequency, a zoom): from 1 to 1000, a third of the way is 10 and
    /// two thirds 100. It needs `min` above 0; with a lower `min` the
    /// scale is linear.
    Logarithmic,
}

impl From<SliderScale> for numeric::Scale {
    fn from(scale: SliderScale) -> Self {
        match scale {
            SliderScale::Linear => Self::Linear,
            SliderScale::Logarithmic => Self::Logarithmic,
        }
    }
}

/// What a slider's `renderThumb` is told about the thumb it draws in:
/// which thumb it is, never its state (the thumb's classes follow that).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct SliderThumbContext {
    /// It is a range's start thumb; a range's end thumb and a single
    /// value's only thumb are not (`gpui-base`'s `SliderThumb::start`).
    pub start: bool,
}

/// The props of [`Slider`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct SliderProps {
    /// The value (controlled): a number, or `[start, end]` for a range
    /// with two thumbs. The app owns it and sets the one `onChange`
    /// reports; without it the slider keeps its own, from
    /// `defaultValue`. Shown held to `min` and `max`, a range's ends in
    /// order.
    pub value: Prop<Option<SliderValue>>,
    /// The value at first, while `value` is not set (default `0`).
    #[prop(default)]
    pub default_value: Prop<SliderValue>,
    /// The smallest value (default `0`).
    #[prop(default)]
    pub min: Prop<f64>,
    /// The largest value (default `100`); one below `min` is `min`.
    #[prop(default = 100.0)]
    pub max: Prop<f64>,
    /// The step the user's values snap to, counted from `min` (default
    /// `1`); `max` is always reachable, the last step shorter when the
    /// range is not a whole number of steps. `0`: any value.
    #[prop(default = 1.0)]
    pub step: Prop<f64>,
    /// How values spread along the track (default `"linear"`).
    #[prop(default)]
    pub scale: Prop<SliderScale>,
    /// The direction of the track (default `"horizontal"`, `min` at the
    /// start: the left, the right in a right-to-left layout, where Left
    /// raises the value and Right lowers it); a vertical slider has `min`
    /// at the bottom. Read when the slider is made.
    #[prop(default = Axis::Horizontal)]
    pub axis: Prop<Axis>,
    /// No pointer, keyboard or screen reader changes; `disabled:` styles
    /// apply to the slider and its parts, and screen readers say its
    /// thumbs are dimmed.
    #[prop(default)]
    pub disabled: Prop<bool>,
    /// What screen readers say for the thumb (on a range, the end's).
    pub accessibility_label: Prop<Option<SharedString>>,
    /// What screen readers say for a range's start thumb (default
    /// `accessibilityLabel`).
    pub start_accessibility_label: Prop<Option<SharedString>>,
    /// The element whose text describes the slider for screen readers (its
    /// error or help line), read on each thumb after its name, as a view's
    /// `accessibilityDescribedBy`.
    pub accessibility_described_by: Prop<Option<nsh_core::element::ElementTarget>>,
    /// The Tailwind classes of the track: the area that takes presses and
    /// drags, around the indicator (taller than it for a finger:
    /// `h-6 justify-center`). `active:` while a press on it drags, and it
    /// is a `group` for its parts' `group-hover:` / `group-active:`.
    pub track_class: Prop<Option<SharedString>>,
    /// The style of the track, over `trackClass`.
    #[prop(default)]
    pub track_style: Prop<Style>,
    /// The Tailwind classes of the indicator, inside the track: the rail
    /// whose length the values map onto (`h-1.5 rounded-full bg-muted`);
    /// the range and the thumbs are placed on it. It fills the track until
    /// these classes size it, so a rail drawn on the track alone still has
    /// its thumbs centered on it.
    pub indicator_class: Prop<Option<SharedString>>,
    /// The style of the indicator, over `indicatorClass`.
    #[prop(default)]
    pub indicator_style: Prop<Style>,
    /// The Tailwind classes of the range, inside the indicator: the
    /// stretch from `min` to the thumb (on a range, between the thumbs),
    /// placed by the slider (`rounded-full bg-primary`).
    pub range_class: Prop<Option<SharedString>>,
    /// The style of the range, over `rangeClass`.
    #[prop(default)]
    pub range_style: Prop<Style>,
    /// The Tailwind classes of each thumb, centered on its value on the
    /// indicator (`size-4 rounded-full bg-background`); `hover:` under the
    /// pointer, `active:` while it is dragged, `data-dragging:` while a
    /// press on it or on the track moves it (from the press, before any
    /// move, to the release), `focus-visible:` with the keyboard focus
    /// (`focus:` after a press or a drag too), `disabled:` with the
    /// slider. Each thumb is a `group`: the content `renderThumb` draws in
    /// it follows these with `group-hover:`, `group-active:`,
    /// `group-data-dragging:` and `group-focus-visible:`.
    pub thumb_class: Prop<Option<SharedString>>,
    /// The style of each thumb, over `thumbClass`.
    #[prop(default)]
    pub thumb_style: Prop<Style>,
    /// Draws content in each thumb (`gpui-base`'s `SliderThumb` children)
    /// from which thumb it is, never its state: a value bubble above it,
    /// which moves with the thumb in the same frame as the pointer, and
    /// shows with `group-hover:`, `group-data-dragging:` and
    /// `group-focus-visible:` classes. Drawn once per thumb, laid out in
    /// the thumb's box (over it, never sizing it); the content takes no
    /// pointer (presses go to the thumb or the track under it) and is
    /// hidden from screen readers (the thumb tells its label and value).
    /// A range's end thumb draws over its start thumb. A terminal shows
    /// its own thumb glyph without it.
    pub render_thumb: Prop<Option<Renderer<SliderThumbContext>>>,
    /// The content after the track: a label, the value as text.
    pub children: Prop<Children>,
}

/// The events of a [`Slider`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum SliderEvent {
    /// The user changed the value (a press on the track, a drag, a key, a
    /// screen reader's increment): the value it asks for, snapped to the
    /// step, as many times as it changes during a drag.
    #[args(value)]
    Change(SliderValue),
    /// The user's change ended (the pointer lifted, a key or a screen
    /// reader's step done): the value it ended at, once (`gpui-base`'s
    /// `SliderEvent::Release`).
    #[args(value)]
    ChangeEnd(SliderValue),
}

/// Which thumb of a range to focus, in value order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum SliderThumb {
    /// The lower value.
    Start,
    /// The upper value, or a single slider's only value.
    End,
}

/// The methods of a [`Slider`]'s ref.
pub struct SliderApi {
    start: ElementRef,
    end: ElementRef,
    disabled: Prop<bool>,
}

#[methods]
impl SliderApi {
    /// Moves keyboard focus to the thumb without changing its value.
    /// A range defaults to its start, the first Tab stop. A single
    /// value always focuses its only thumb. A disabled slider does nothing.
    pub fn focus(&self, thumb: Option<SliderThumb>) {
        if self.disabled.get_untracked() {
            return;
        }
        if thumb != Some(Thumb::End) && self.start.node().is_some() {
            self.start.focus();
        } else {
            self.end.focus();
        }
    }
}

/// What a key or a screen reader's action does to the focused thumb.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Nudge {
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Min,
    Max,
}

/// WAI-ARIA's slider keys (Right and Up raise, also on a vertical slider;
/// Left and Up on a horizontal one in a right-to-left layout, which has its
/// `min` at the right); arrows and pages repeat while held.
const KEYS: &[(&str, bool, Nudge)] = &[
    ("right", true, Nudge::Right),
    ("up", true, Nudge::Up),
    ("left", true, Nudge::Left),
    ("down", true, Nudge::Down),
    ("pageup", true, Nudge::PageUp),
    ("pagedown", true, Nudge::PageDown),
    ("home", false, Nudge::Min),
    ("end", false, Nudge::Max),
];

/// A pointer's drag, from the grant to the release.
#[derive(Debug, Clone, Copy)]
struct Drag {
    /// The thumb it moves.
    thumb: Thumb,
    /// Where it started along the indicator, in points from the `min`
    /// end: the pointer on the track, or the thumb's value (a thumb is
    /// moved by the pointer's offset, so it does not jump under it).
    from: f64,
    /// The value as the drag has it (the app may not have set it yet).
    value: SliderValue,
    /// It set a value: the release reports its end.
    moved: bool,
    /// It started on a range's two thumbs at one value: its first move
    /// picks the one that can go the pointer's way, which it then keeps.
    undecided: bool,
}

/// What the slider's parts and listeners share.
#[derive(Clone, Copy)]
struct Ctl {
    controlled: Prop<Option<SliderValue>>,
    own: Signal<SliderValue>,
    min: Prop<f64>,
    max: Prop<f64>,
    step: Prop<f64>,
    scale: Prop<SliderScale>,
    disabled: Prop<bool>,
    axis: Axis,
    /// The track runs from the right: a horizontal slider in a
    /// right-to-left layout.
    mirrored: Memo<bool>,
    /// The indicator's frame in the track.
    rail: Stored<Bounds<Points>>,
    drag: Stored<Option<Drag>>,
    /// The value a held key has moved the focused thumb to, reported as the
    /// change's end when the key comes up: a key's auto-repeats are one
    /// change, as a drag's moves are.
    key_end: Stored<Option<SliderValue>>,
    /// The thumb a pointer's drag moves, from the press to the release
    /// (its `data-dragging`).
    dragging: Signal<Option<Thumb>>,
    /// The drag's value, shown from its first move until the app has
    /// answered the drag's last change: the thumb and the range follow the
    /// pointer in the same frame, natively, rather than after `onChange` has
    /// gone through the app and come back as `value` (pointer-driven motion,
    /// `docs/dev/animation.md`). After the drag's end the app's value shows
    /// once it has handled every change ([`after_answer`]): a TSX app hears
    /// the last move's change after the core has handled the release, so no
    /// frame shows its answer to an earlier move; an app that kept another
    /// value (or held the drag's) shows it.
    pending: Signal<Option<SliderValue>>,
    /// The slider's owner: the drag's value is let go of under it, so a
    /// thumb that went with the drag (a range made a single value) does not
    /// keep it.
    owner: Owner,
    cx: Scope<SliderEvent>,
}

impl Ctl {
    /// The range of values (tracked).
    fn range(self) -> Range {
        Range::new(
            self.min.get(),
            self.max.get(),
            self.step.get(),
            self.scale.get().into(),
        )
    }

    /// The value shown (tracked): a drag's, else the app's, else its own.
    fn shown(self) -> SliderValue {
        let raw = self
            .pending
            .get()
            .or_else(|| self.controlled.get())
            .unwrap_or_else(|| self.own.get());
        raw.held(&self.range())
    }

    /// The value shown, now.
    fn current(self) -> SliderValue {
        untracked(|| self.shown())
    }

    /// Where `thumb` sits along the indicator, from 0 to 1 (tracked).
    fn fraction(self, thumb: Thumb) -> f64 {
        self.range().fraction(self.shown().of(thumb))
    }

    /// The user asks for `next`: the slider keeps it when the app does not
    /// control the value, and reports it — unless nobody hears changes, in
    /// which case building and routing each drag step's event is waste the
    /// kept value does not need.
    fn request(self, next: SliderValue) {
        if self.controlled.get_untracked().is_none() {
            self.own.set(next);
        }
        if self.cx.has_listeners() {
            self.cx.emit(SliderEvent::Change(next));
        }
    }

    /// A screen reader's step on `thumb`: a whole change, so it reports its
    /// end too. Nothing when it changes nothing.
    fn nudge(self, thumb: Thumb, nudge: Nudge) {
        if let Some(next) = self.step(thumb, nudge) {
            self.cx.emit(SliderEvent::ChangeEnd(next));
        }
    }

    /// Moves `thumb` as `nudge` says and reports the change; the value it
    /// set, none when it changes nothing.
    fn step(self, thumb: Thumb, nudge: Nudge) -> Option<SliderValue> {
        if self.disabled.get_untracked() {
            return None;
        }
        let range = untracked(|| self.range());
        let now = self.current();
        let v = now.of(thumb);
        let to = match nudge {
            Nudge::Up => range.step_by(v, 1.0),
            Nudge::Down => range.step_by(v, -1.0),
            Nudge::Left | Nudge::Right => {
                let raises = (nudge == Nudge::Right) != self.mirrored.get_untracked();
                range.step_by(v, if raises { 1.0 } else { -1.0 })
            }
            Nudge::PageUp => range.page(v, 1.0),
            Nudge::PageDown => range.page(v, -1.0),
            Nudge::Min => range.min(),
            Nudge::Max => range.max(),
        };
        let next = now.with(thumb, to);
        (next != now).then(|| {
            self.request(next);
            next
        })
    }

    /// The end of a keyboard change (its key came up, the thumb lost the
    /// focus, the slider was disabled): reports the value it left, once.
    fn end_keys(self) {
        if let Some(value) = self.key_end.replace(None) {
            self.cx.emit(SliderEvent::ChangeEnd(value));
        }
    }

    /// The indicator's length along the axis.
    fn length(self) -> f64 {
        f64::from(self.rail.get().size.along(self.axis).0)
    }

    /// Points from the indicator's `min` end of `at`, a point in the
    /// track (bottom up on a vertical slider, right to left on a mirrored
    /// one).
    fn along(self, at: Point<Points>) -> f64 {
        let rail = self.rail.get();
        f64::from(match self.axis {
            Axis::Horizontal if self.mirrored.get_untracked() => {
                (rail.origin.x + rail.size.width - at.x).0
            }
            Axis::Horizontal => (at.x - rail.origin.x).0,
            Axis::Vertical => (rail.origin.y + rail.size.height - at.y).0,
        })
    }

    /// How far a drag went toward `max`.
    fn offset(self, e: &ResponderEvent) -> f64 {
        f64::from(match self.axis {
            Axis::Horizontal if self.mirrored.get_untracked() => -e.gesture.delta.x.0,
            Axis::Horizontal => e.gesture.delta.x.0,
            Axis::Vertical => -e.gesture.delta.y.0,
        })
    }

    /// The value at `points` from the `min` end, snapped; none before the
    /// indicator is laid out.
    fn value_at(self, points: f64) -> Option<f64> {
        let length = self.length();
        if length <= 0.0 {
            return None;
        }
        let range = untracked(|| self.range());
        Some(range.snap(range.value_at(points / length)))
    }

    /// The thumb a drag moves is now `thumb` (none once it ends).
    fn set_dragging(self, thumb: Option<Thumb>) {
        if self.dragging.get_untracked() != thumb {
            self.dragging.set(thumb);
        }
    }

    /// Drops any active drag without emitting `ChangeEnd`.
    fn cancel_drag(self) {
        self.drag.replace(None);
        self.set_dragging(None);
        if self.pending.get_untracked().is_some() {
            self.pending.set(None);
        }
    }

    /// A press on the track: the nearer thumb (a single value's only one)
    /// jumps to the value under the pointer, and a drag goes on from there.
    fn press_track(self, e: &ResponderEvent) {
        if self.disabled.get_untracked() {
            return;
        }
        let now = self.current();
        let at = self.along(e.location);
        let thumb = match now {
            SliderValue::Range(..) => {
                // Before the middle of the two thumbs: the start's
                // (`gpui-base`'s `is_nearer_start`).
                let (s, t) = untracked(|| (self.fraction(Thumb::Start), self.fraction(Thumb::End)));
                if at < (s + t) / 2.0 * self.length() {
                    Thumb::Start
                } else {
                    Thumb::End
                }
            }
            SliderValue::Single(_) => Thumb::End,
        };
        self.drag.replace(Some(Drag {
            thumb,
            from: at,
            value: now,
            moved: false,
            undecided: false,
        }));
        self.set_dragging(Some(thumb));
        self.drag_to(0.0);
    }

    /// A press on `thumb`: a drag moves it by the pointer's offset.
    fn press_thumb(self, thumb: Thumb) {
        if self.disabled.get_untracked() {
            return;
        }
        let now = self.current();
        let from = untracked(|| self.fraction(thumb)) * self.length();
        let undecided = matches!(now, SliderValue::Range(start, end) if start == end);
        self.drag.replace(Some(Drag {
            thumb,
            from,
            value: now,
            moved: false,
            undecided,
        }));
        self.set_dragging(Some(thumb));
    }

    /// The drag moved `offset` points toward `max` since it started.
    fn drag_to(self, offset: f64) {
        if self.disabled.get_untracked() {
            self.cancel_drag();
            return;
        }
        let Some(mut drag) = self.drag.get() else {
            return;
        };
        let Some(v) = self.value_at(drag.from + offset) else {
            return;
        };
        // Pressed on two thumbs at one value: the one that can go where the
        // pointer goes, so they never stick together. Once picked, a drag
        // keeps its thumb, which stops at the other (`gpui-base`'s
        // `set_start` / `set_end`).
        if drag.undecided
            && let SliderValue::Range(start, _) = drag.value
            && v != start
        {
            drag.thumb = if v < start { Thumb::Start } else { Thumb::End };
            drag.undecided = false;
            self.set_dragging(Some(drag.thumb));
        }
        drag.moved = true;
        let next = drag.value.with(drag.thumb, v);
        let changed = next != drag.value;
        drag.value = next;
        self.drag.replace(Some(drag));
        if changed {
            // Shown at once, natively: no wait for the app's `value`.
            self.pending.set(Some(next));
            self.request(next);
        }
    }

    /// The pointer lifted (or the system took the drag): the change ends.
    fn release(self) {
        if self.disabled.get_untracked() {
            self.cancel_drag();
            return;
        }
        if let Some(drag) = self.drag.replace(None)
            && drag.moved
        {
            self.cx.emit(SliderEvent::ChangeEnd(drag.value));
        }
        self.set_dragging(None);
        if self.pending.get_untracked().is_some() {
            let (pending, drag) = (self.pending, self.drag);
            self.owner.run(|| {
                after_answer(move || {
                    // A drag that started since shows its own value.
                    if drag.get().is_none() {
                        pending.set(None);
                    }
                });
            });
        }
    }

    /// What screen readers get of `thumb`: its value as text, between
    /// the values it can take (a range's start up to the end, the end
    /// from the start).
    fn accessibility_value(self, thumb: Thumb) -> AccessibilityValue {
        let range = self.range();
        let value = self.shown();
        let (low, high) = match (value, thumb) {
            (SliderValue::Range(_, end), Thumb::Start) => (range.min(), end),
            (SliderValue::Range(start, _), Thumb::End) => (start, range.max()),
            (SliderValue::Single(_), _) => (range.min(), range.max()),
        };
        let now = value.of(thumb);
        AccessibilityValue {
            min: Some(low as f32),
            max: Some(high as f32),
            now: Some(now as f32),
            text: Some(range.format(now).into()),
            ..Default::default()
        }
    }
}

/// A control that picks a value, or a range of two, along a track: a
/// volume, a brightness, a price range. It owns its behavior (presses on
/// the track and drags of its thumbs, on touch screens too; the keyboard
/// on each thumb, WAI-ARIA's slider keys; the step and the scale; each
/// thumb's role, label and value for screen readers and their increment and
/// decrement) and leaves its look to the app: no colors, sizes, radii or
/// motion of its own. Its parts are a track, the indicator inside it, the
/// range and the thumbs on the indicator, then its children; the app's
/// `class` and `style` style the slider, `<part>Class` / `<part>Style` the
/// parts, whose `disabled:` follow the slider and whose thumbs show
/// `hover:`, `active:`, `data-dragging:` and `focus-visible:`. Content the
/// app draws in a thumb (`renderThumb`: a value bubble) moves with it and
/// shows each thumb's own states through `group-*:` classes, natively: a
/// range's bubble follows the thumb the pointer or the keyboard is on.
///
/// In a terminal it shows the terminal's slider in place of the parts: a
/// row of `─` as wide as the slider, `━` from `min` to the value (a range:
/// between its thumbs), and a `●` for each thumb on the Cell of its value;
/// a vertical slider is a column of `│` and `┃` ([`crate::terminal`]).
#[component(methods = SliderApi)]
pub fn Slider(props: SliderProps, cx: Scope<SliderEvent>) -> impl IntoElement {
    let axis = props.axis.get_untracked();
    let track_ref = (axis == Axis::Horizontal).then(element_ref);
    let rtl = track_ref.map(|track| track.layout_rtl());
    let ctl = Ctl {
        controlled: props.value,
        own: signal(props.default_value.get_untracked()),
        min: props.min,
        max: props.max,
        step: props.step,
        scale: props.scale,
        disabled: props.disabled,
        axis,
        mirrored: computed(move || rtl.is_some_and(|rtl| rtl.get().unwrap_or_else(layout_rtl))),
        rail: stored(Bounds::default()),
        drag: stored(None),
        key_end: stored(None),
        dragging: signal(None),
        pending: signal(None),
        owner: Owner::current(),
        cx,
    };
    // While a drag moves the thumbs and no screen reader runs, the value
    // screen readers get waits for the drag's end: no props item per move.
    let quiet = computed(move || ctl.pending.with(Option::is_some) && !screen_reader());
    let disabled = props.disabled;
    // In a terminal: the Cell grid the terminal's slider is drawn on.
    let grid = is_terminal().then(Grid::new);
    let start = element_ref();
    let end = element_ref();
    cx.methods(SliderApi {
        start,
        end,
        disabled,
    });
    let focused = signal(None::<Thumb>);
    let is_range = computed(move || ctl.shown().is_range());
    // A key's change ends when it comes up (its auto-repeats are one
    // change); a terminal reports no release, so each key ends its own.
    let releases = !is_terminal();
    let nudge = move |nudge| {
        if let Some(thumb) = focused.get_untracked()
            && let Some(next) = ctl.step(thumb, nudge)
        {
            if releases {
                ctl.key_end.replace(Some(next));
            } else {
                ctl.cx.emit(SliderEvent::ChangeEnd(next));
            }
        }
    };
    // Disabling cancels any active drag immediately and drops keyboard focus
    // so no thumb stays dragging or holds key bindings while disabled.
    effect(move || {
        if disabled.get() {
            untracked(|| {
                ctl.cancel_drag();
                ctl.end_keys();
                if let Some(which) = focused.get_untracked() {
                    focused.set(None);
                    match which {
                        Thumb::Start => start.blur(),
                        Thumb::End => end.blur(),
                    }
                }
            });
        }
    });
    // Switching from a range to a single value unmounts the start thumb
    // without firing blur or responder terminate; drop its focus and drag
    // state so stale key bindings or drags never survive the unmount.
    effect(move || {
        if !is_range.get() {
            untracked(|| {
                if focused.get_untracked() == Some(Thumb::Start) {
                    ctl.end_keys();
                    focused.set(None);
                    start.blur();
                }
                if ctl.drag.get().is_some_and(|d| d.thumb == Thumb::Start)
                    || ctl.dragging.get_untracked() == Some(Thumb::Start)
                {
                    ctl.cancel_drag();
                }
            });
        }
    });
    // A horizontal slider runs along the reading direction, a vertical one
    // keeps Right raising (WAI-ARIA's keys).
    bind_while(
        move || focused.get().is_some() && !disabled.get(),
        KEYS,
        nudge,
    );
    let thumb = move |which: Thumb| {
        let thumb_ref = match which {
            Thumb::Start => start,
            Thumb::End => end,
        };
        let label = move || match which {
            Thumb::Start => props
                .start_accessibility_label
                .get()
                .or_else(|| props.accessibility_label.get()),
            Thumb::End => props.accessibility_label.get(),
        };
        let action = |name: &str| AccessibilityActionDef {
            name: name.into(),
            label: None,
        };
        let said = stored(None::<AccessibilityValue>);
        view()
            .element_ref(&thumb_ref)
            .absolute()
            .map(|v| match grid {
                // On the Cell the value falls on, one glyph.
                Some(grid) => v
                    .style_with(move |s| {
                        let (x, y) = grid.thumb_at(ctl, which);
                        s.left(x).top(y)
                    })
                    // In the accent while it has the keyboard focus: a
                    // terminal marks no Adjustable view's focus itself.
                    .child(text(SLIDER_THUMB).text_color(move || {
                        if focused.get() == Some(which) && !disabled.get() {
                            terminal::ACCENT.into()
                        } else {
                            crate::theme::theme().foreground
                        }
                    })),
                None => v
                    .map(|v| match ctl.axis {
                        Axis::Horizontal => v.top(relative(0.5)),
                        Axis::Vertical => v.left(relative(0.5)),
                    })
                    .translate_x(relative(-0.5))
                    .translate_y(relative(-0.5))
                    .style_with(move |s| {
                        let f = ctl.fraction(which) as f32;
                        match ctl.axis {
                            Axis::Horizontal if ctl.mirrored.get() => s.left(relative(1.0 - f)),
                            Axis::Horizontal => s.left(relative(f)),
                            Axis::Vertical => s.top(relative(1.0 - f)),
                        }
                    }),
            })
            .disabled(disabled)
            .accessible(true)
            .role(AccessibilityRole::Adjustable)
            .accessibility_orientation(Some(axis))
            .optional_label(label)
            .accessibility_described_by_target(props.accessibility_described_by)
            .accessibility_value(move || {
                if quiet.get()
                    && let Some(value) = said.get()
                {
                    return Some(value);
                }
                let value = ctl.accessibility_value(which);
                said.replace(Some(value.clone()));
                Some(value)
            })
            .accessibility_actions(vec![action("increment"), action("decrement")])
            .on_accessibility_action(move |name: &str| match name {
                "increment" => ctl.nudge(which, Nudge::Up),
                "decrement" => ctl.nudge(which, Nudge::Down),
                _ => {}
            })
            // A press makes it a stop of the keyboard focus (Tab) on the
            // platforms that move it between pressables; the drag is the
            // responder's.
            .on_press(|| {})
            .on_focus(move || {
                if disabled.get_untracked() || (which == Thumb::Start && !is_range.get_untracked())
                {
                    thumb_ref.blur();
                    return;
                }
                focused.set(Some(which));
            })
            .on_key_up(move |_: &KeyEvent| ctl.end_keys())
            .on_blur(move || {
                ctl.end_keys();
                if focused.get_untracked() == Some(which) {
                    focused.set(None);
                }
            })
            .claim_touches(TouchClaim::on_start().ask(move |request: &ClaimRequest| {
                if !disabled.get_untracked() {
                    request.claim();
                }
            }))
            // A scroll view around it does not take the drag over.
            .keep_touches(true)
            .on_responder_grant(move |_: &ResponderEvent| ctl.press_thumb(which))
            .on_responder_move(move |e: &ResponderEvent| ctl.drag_to(ctl.offset(e)))
            .on_responder_release(move |_: &ResponderEvent| ctl.release())
            .on_responder_terminate(move |_: &ResponderEvent| ctl.release())
            .map(|v| match grid {
                Some(_) => v,
                None => v
                    .group()
                    .project_data("dragging", move || ctl.dragging.get() == Some(which))
                    .app_class(props.thumb_class)
                    .inline_style(props.thumb_style)
                    .child(dynamic(move || {
                        props.render_thumb.get().map(|render| {
                            let (key, start) = match which {
                                Thumb::Start => ("start", true),
                                Thumb::End => ("end", false),
                            };
                            // Over the thumb's box, so the content places
                            // itself from the thumb (a bubble above it)
                            // without sizing it. Decoration: the drag is
                            // the thumb's, a press beside it the track's,
                            // and screen readers hear the thumb's own
                            // label and value, never a bubble's text
                            // taken for the thumb's name.
                            render
                                .render(key, SliderThumbContext { start })
                                .absolute()
                                .top(px(0.0))
                                .right(px(0.0))
                                .bottom(px(0.0))
                                .left(px(0.0))
                                .pointer_events(PointerEvents::None)
                                .accessibility_elements_hidden(true)
                        })
                    })),
            })
    };
    if let Some(grid) = grid {
        return terminal_slider(ctl, grid, disabled, thumb, props.children);
    }
    let range = view()
        .absolute()
        .pointer_events(PointerEvents::None)
        .project_disabled(disabled)
        .map(|v| match ctl.axis {
            Axis::Horizontal => v.top(px(0.0)).bottom(px(0.0)),
            Axis::Vertical => v.left(px(0.0)).right(px(0.0)),
        })
        .style_with(move |s| {
            let start = match ctl.shown() {
                SliderValue::Range(..) => ctl.fraction(Thumb::Start) as f32,
                SliderValue::Single(_) => 0.0,
            };
            let end = ctl.fraction(Thumb::End) as f32;
            match ctl.axis {
                Axis::Horizontal if ctl.mirrored.get() => {
                    s.left(relative(1.0 - end)).right(relative(start))
                }
                Axis::Horizontal => s.left(relative(start)).right(relative(1.0 - end)),
                Axis::Vertical => s.bottom(relative(start)).top(relative(1.0 - end)),
            }
        })
        .app_class(props.range_class)
        .inline_style(props.range_style);
    let indicator = view()
        // Presses go through it to the track (or to a thumb).
        .pointer_events(PointerEvents::BoxNone)
        .project_disabled(disabled)
        .on_layout(move |frame: &Bounds<Points>| {
            ctl.rail.replace(*frame);
        })
        // The track's box until `indicatorClass` sizes it: an app that draws
        // the rail on the track alone keeps its thumbs centered on it, where
        // an unsized indicator would hang them from the track's top edge.
        .size_full()
        .app_class(props.indicator_class)
        .inline_style(props.indicator_style)
        .child(range)
        .child(when(
            move || ctl.shown().is_range(),
            move || thumb(Thumb::Start),
        ))
        .child(thumb(Thumb::End));
    let track = view()
        .when_some(track_ref, |view, track| view.element_ref(&track))
        .group()
        .project_disabled(disabled)
        .claim_touches(TouchClaim::on_start().ask(move |request: &ClaimRequest| {
            if !disabled.get_untracked() {
                request.claim();
            }
        }))
        .keep_touches(true)
        .on_responder_grant(move |e: &ResponderEvent| ctl.press_track(e))
        .on_responder_move(move |e: &ResponderEvent| ctl.drag_to(ctl.offset(e)))
        .on_responder_release(move |_: &ResponderEvent| ctl.release())
        .on_responder_terminate(move |_: &ResponderEvent| ctl.release())
        .app_class(props.track_class)
        .inline_style(props.track_style)
        .child(indicator);
    view()
        .disabled(disabled)
        .child(track)
        .child(props.children)
        .into_element()
}

/// The Cells a slider's terminal form is drawn on.
#[derive(Clone, Copy)]
struct Grid {
    /// One Cell, as the terminal's text engine measures one glyph.
    cell: Size<Points>,
    /// How many Cells the track is along the slider's axis.
    cells: Signal<usize>,
}

impl Grid {
    fn new() -> Self {
        let metrics = text_metrics("", "0");
        Self {
            cell: Size::new(metrics.width, metrics.height),
            cells: signal(0),
        }
    }

    /// The Cell `thumb` is on (tracked), from the `min` end.
    fn cell_of(self, ctl: Ctl, thumb: Thumb) -> usize {
        track_cell(Percentage(ctl.fraction(thumb) as f32), self.cells.get())
    }

    /// Where `thumb` sits in the track (tracked): the top left of its Cell.
    fn thumb_at(self, ctl: Ctl, thumb: Thumb) -> (Points, Points) {
        let cells = self.cells.get();
        let at = self.cell_of(ctl, thumb);
        // The Cell from the track's start: a mirrored track runs from the
        // right, a vertical one from the bottom.
        let from_start = match ctl.axis {
            Axis::Horizontal if !ctl.mirrored.get() => at,
            _ => cells.saturating_sub(1).saturating_sub(at),
        };
        match ctl.axis {
            Axis::Horizontal => (self.cell.width * from_start as f32, px(0.0)),
            Axis::Vertical => (px(0.0), self.cell.height * from_start as f32),
        }
    }

    /// The track's glyphs (tracked), from its start: the filled part
    /// [`terminal::SLIDER_FILL`], the rest [`terminal::SLIDER_TRACK`].
    fn track(self, ctl: Ctl) -> String {
        let cells = self.cells.get();
        if cells == 0 {
            return String::new();
        }
        let end = self.cell_of(ctl, Thumb::End);
        let start = match ctl.shown() {
            SliderValue::Range(..) => self.cell_of(ctl, Thumb::Start),
            SliderValue::Single(_) => 0,
        };
        let row = slider_track(cells, start, end);
        match ctl.axis {
            Axis::Horizontal if !ctl.mirrored.get() => row,
            // From the right, or top down (`max` first).
            _ => row.chars().rev().collect(),
        }
    }
}

/// A slider's track glyphs `row` (from the track's start) in the slider's
/// axis: one row, or one glyph a row, with the vertical glyphs, on a
/// vertical slider.
fn axis_glyphs(row: &str, axis: Axis) -> String {
    match axis {
        Axis::Horizontal => row.into(),
        Axis::Vertical => row
            .chars()
            .map(|c| match c {
                terminal::SLIDER_FILL => '┃',
                _ => '│',
            })
            .map(String::from)
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// A slider's terminal form, in place of the app's parts: the track as a
/// row of glyphs over the slider's width (a column over its height when
/// vertical), each thumb a view of its own on the Cell of its value, then
/// the children. Presses on the track and drags of the thumbs work as they
/// do elsewhere, on the Cells.
fn terminal_slider(
    ctl: Ctl,
    grid: Grid,
    disabled: Prop<bool>,
    thumb: impl Fn(Thumb) -> View + Copy + 'static,
    children: Prop<Children>,
) -> AnyElement {
    // The track in three texts: the muted rest around the filled part in
    // the accent.
    let parts = computed(move || terminal::split_run(&grid.track(ctl), terminal::SLIDER_TRACK));
    let part = move |at: usize| {
        text(move || SharedString::from(parts.with(|p| axis_glyphs(&p[at], ctl.axis))))
            .when(ctl.axis == Axis::Horizontal, |t| t.number_of_lines(1u32))
            .text_overflow(nsh_core::EllipsizeMode::Clip)
            .text_color(move || match at {
                1 => terminal::ACCENT.into(),
                _ => crate::theme::theme().muted_foreground,
            })
    };
    let line = view()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .map(|v| match ctl.axis {
            Axis::Horizontal => v.right(px(0.0)).flex_row(),
            Axis::Vertical => v.bottom(px(0.0)).flex_col(),
        })
        .overflow_hidden()
        .pointer_events(PointerEvents::None)
        .child(part(0))
        .child(part(1))
        .child(part(2));
    // A horizontal track stretches across the slider; a vertical one
    // grows down it.
    let fill = move |v: View| match ctl.axis {
        Axis::Horizontal => v,
        Axis::Vertical => v.flex_grow(1.0),
    };
    let rail = view()
        .pointer_events(PointerEvents::BoxNone)
        .map(fill)
        .on_layout(move |frame: &Bounds<Points>| {
            ctl.rail.replace(*frame);
            let n = match ctl.axis {
                Axis::Horizontal => columns_in(frame.size.width, grid.cell.width),
                Axis::Vertical => columns_in(frame.size.height, grid.cell.height),
            };
            if grid.cells.get_untracked() != n {
                grid.cells.set(n);
            }
        })
        // One Cell by itself: the slider's size is the app's.
        .child(text(" "))
        .child(line)
        .child(when(
            move || ctl.shown().is_range(),
            move || thumb(Thumb::Start),
        ))
        .child(thumb(Thumb::End));
    let track = view()
        .map(fill)
        .claim_touches(TouchClaim::on_start().ask(move |request: &ClaimRequest| {
            if !disabled.get_untracked() {
                request.claim();
            }
        }))
        .keep_touches(true)
        .on_responder_grant(move |e: &ResponderEvent| ctl.press_track(e))
        .on_responder_move(move |e: &ResponderEvent| ctl.drag_to(ctl.offset(e)))
        .on_responder_release(move |_: &ResponderEvent| ctl.release())
        .on_responder_terminate(move |_: &ResponderEvent| ctl.release())
        .child(rail);
    view()
        .disabled(disabled)
        .child(track)
        .child(children)
        .into_element()
}
