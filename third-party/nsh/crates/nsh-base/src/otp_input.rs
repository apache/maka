//! `OtpInput`: a fixed-length one-time code (an SMS code, an
//! authenticator's, digits by default, or letters and digits with
//! `validationType="alphanumeric"`), entered into cells, with no look of
//! its own.
//!
//! `gpui-base`'s `OtpState` keeps the code and edits it from key presses
//! (`otp_input.rs`); its styled counterpart draws the cells. Here one native
//! text field, transparent and over the cells, owns the keyboard: the
//! platform's typing, input methods, paste, the numeric keypad, the
//! one-time-code autofill of iOS and Android and the text field screen
//! readers know. The cells are parts that show the code.
//!
//! - **Edits** are read from what the field reports: the characters it lost
//!   at its end are removed from the code (Backspace removes the last
//!   digit), the digits it gained are added at the end while the code is
//!   shorter than `length` (full-width digits as ASCII ones, anything else
//!   dropped; with `Alphanumeric`, ASCII letters too, full-width ones
//!   mapped, upper-cased), and text bringing `length` digits or more at
//!   once (a paste, an autofilled code) replaces the code with its first
//!   `length`. The caret stays at the end, as in `gpui-base`, so nothing
//!   is edited in the middle.
//! - **Edits build on the code as the user typed it**: a controlled
//!   `value` comes back a JS turn after `onChange`, maybe after the next
//!   key; the changes the input reported coming back are not set again, a
//!   `value` the app sets otherwise is.
//! - **The field holds the code**: what the edit dropped is taken out of it
//!   again, in a task of its own, since the field's text has already moved
//!   on to what the user typed and the binding's last value is the code.
//! - **The cells**: the one that takes the next digit (`min(len, length -
//!   1)`) is `focus:` while the field has the focus, with a blinking caret
//!   while it is empty (`gpui-base`'s `BlinkCursor`: 500 ms, held for 300 ms
//!   after an edit; steady with reduced motion). A cell that holds a digit
//!   has the attribute `data-filled` (`data-filled:` classes, and
//!   `group-data-filled:` inside a `group` cell), masked or not. In a
//!   terminal an empty cell shows its slot, `·` muted
//!   ([`crate::terminal::OTP_EMPTY`]), a masked digit `●`
//!   ([`crate::terminal::OTP_MASK`]), and the terminal's own cursor is the
//!   caret, in the middle Cell of the cell that takes the next digit.

use std::time::Duration;

use nsh_core::{
    AutoFill, TouchEvent, TouchPhase,
    element::{Style, TextPartStyle},
    prelude::*,
};

use crate::input;

/// How long the caret shows and hides while it blinks (`gpui-base`'s
/// `BlinkCursor` `INTERVAL`).
const BLINK: Duration = Duration::from_millis(500);
/// How long the caret holds after an edit before it blinks again
/// (`BlinkCursor`'s `PAUSE_DELAY`).
const BLINK_PAUSE: Duration = Duration::from_millis(300);
/// What a filled cell shows while `masked`: the bullet the platforms' secure
/// fields show.
const MASK: &str = "\u{2022}";

/// Which characters an [`OtpInput`] takes (`validationType`, as Radix's
/// `OneTimePasswordField`), and the software keyboard it shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
pub enum OtpInputValidationType {
    /// Digits only, on the number pad (`inputmode="numeric"`).
    #[default]
    Numeric,
    /// ASCII letters and digits, on the full keyboard
    /// (`inputmode="text"`). Letters are upper-cased: the cells show, and
    /// `onChange` reports, `AB12CD34` for `ab12cd34`, so the app compares
    /// codes without case.
    Alphanumeric,
}

/// The props of [`OtpInput`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct OtpInputProps {
    /// How many digits the code has: one cell each.
    pub length: Prop<u32>,
    /// Which characters the code takes: digits (the default) or ASCII
    /// letters and digits, letters upper-cased; full-width ones (an East
    /// Asian input method's) are taken as ASCII, anything else is dropped.
    #[prop(default)]
    pub validation_type: Prop<OtpInputValidationType>,
    /// The code (controlled): the app owns it and sets it in `onChange`.
    /// Shown as it is, unfiltered (as `gpui-base`'s `set_value`). Without
    /// it the input keeps its own code.
    pub value: Prop<Option<SharedString>>,
    /// The code at first, while `value` is not set.
    pub default_value: Prop<Option<SharedString>>,
    /// Filled cells show a bullet instead of their digit, and the field is
    /// a secure one: screen readers do not read the code, and the system
    /// keeps it out of its suggestions.
    #[prop(default)]
    pub masked: Prop<bool>,
    /// No focus and no editing; `disabled:` styles apply to the input and
    /// its parts, and screen readers say it is dimmed.
    #[prop(default)]
    pub disabled: Prop<bool>,
    /// How many groups the cells are split into, as evenly as they go
    /// (`gpui-component`'s `OtpInput::groups`): 3 + 3 for six digits in two.
    /// At least one, at most one per cell.
    #[prop(default = 1)]
    pub groups: Prop<u32>,
    /// What screen readers say for the field: what the code is for, and how
    /// many digits it has (the cells are hidden from them).
    pub accessibility_label: Prop<Option<SharedString>>,
    /// The element whose text describes the field for screen readers (its
    /// error or help line), read after its name each time it is focused, as
    /// a view's `accessibilityDescribedBy`.
    pub accessibility_described_by: Prop<Option<nsh_core::element::ElementTarget>>,
    /// The Tailwind classes of each cell: its size, border and text.
    /// `focus:` styles the cell that takes the next digit while the input
    /// has the focus, `data-filled:` the cells that hold a digit (masked or
    /// not), `disabled:` follows the input.
    pub cell_class: Prop<Option<SharedString>>,
    /// The style of each cell, over `cellClass`: its text styles too
    /// (`color`, `fontSize`), which its digit inherits.
    #[prop(default)]
    pub cell_style: Prop<TextPartStyle>,
    /// The Tailwind classes of each group of cells (`flex-row gap-2`).
    /// `disabled:` follows the input.
    pub group_class: Prop<Option<SharedString>>,
    /// The style of each group, over `groupClass`.
    #[prop(default)]
    pub group_style: Prop<Style>,
    /// The Tailwind classes of the caret, in the empty cell that takes the
    /// next digit while the input has the focus: its width, height and
    /// color (`h-5 w-0.5 bg-foreground`). It blinks unless the user asked
    /// for less motion.
    pub caret_class: Prop<Option<SharedString>>,
    /// The style of the caret, over `caretClass`.
    #[prop(default)]
    pub caret_style: Prop<Style>,
}

/// What [`OtpInputEvent::Complete`] reports.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct OtpInputCompleteEvent {
    /// The code, `length` digits.
    pub value: SharedString,
}

/// The events of an [`OtpInput`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum OtpInputEvent {
    /// The user changed the code (typed, deleted, pasted, autofilled): the
    /// new code. A `value` the app passes is never reported.
    #[args(value)]
    Change(SharedString),
    /// The user's change filled the last cell, after its `onChange`: the
    /// code, to verify.
    #[args(event)]
    Complete(OtpInputCompleteEvent),
    /// The input took the keyboard focus.
    Focus,
    /// The input lost the keyboard focus.
    Blur,
}

/// The methods of an [`OtpInput`]'s ref.
pub struct OtpInputApi {
    field: ElementRef,
    disabled: Prop<bool>,
}

#[methods]
impl OtpInputApi {
    /// Takes the keyboard focus (showing the software keyboard), as a
    /// press on the input does (`gpui-base`'s `OtpState::focus`). A disabled
    /// input stays unfocused.
    pub fn focus(&self) {
        if !self.disabled.get_untracked() {
            self.field.focus();
        }
    }
}

/// The code, the app's or the input's own.
#[derive(Clone, Copy)]
struct Code {
    controlled: Prop<Option<SharedString>>,
    own: Signal<SharedString>,
}

impl Code {
    fn get(self) -> SharedString {
        self.controlled.get().unwrap_or_else(|| self.own.get())
    }

    fn get_untracked(self) -> SharedString {
        self.controlled
            .get_untracked()
            .unwrap_or_else(|| self.own.get_untracked())
    }
}

/// How many reported codes the input waits to see come back as `value`:
/// a few keys a JS turn behind, not an app that keeps its code.
const ECHOES: usize = 16;

/// Takes `value` out of `echoes`, the codes the input reported and has not
/// seen come back, with those reported before it: whether it is one of
/// them (the app took the user's change, maybe a key or more behind).
pub(crate) fn echoed(echoes: &mut Vec<String>, value: &str) -> bool {
    match echoes.iter().position(|e| e == value) {
        Some(at) => {
            echoes.drain(..=at);
            true
        }
        None => false,
    }
}

/// The caret's blinking (`gpui-base`'s `BlinkCursor`): its opacity, moved
/// natively by a looping animation, so a blink costs the engine nothing
/// (no task wakes, no view comes or goes).
#[derive(Clone, Copy)]
struct Blink {
    opacity: AnimatedValue,
    run: Stored<Option<Animation>>,
}

impl Blink {
    fn new() -> Self {
        Self {
            opacity: animated_value(1.0),
            run: stored(None),
        }
    }

    /// Stops blinking, where it is.
    fn stop(self) {
        if let Some(run) = self.run.replace(None) {
            run.stop();
        }
    }

    /// Shows the caret, then blinks it after `hold` (none with reduced
    /// motion, nor in a terminal, whose own cursor stands for the caret):
    /// hidden for `BLINK`, shown for `BLINK`, and so on.
    fn start(self, hold: Duration) {
        self.stop();
        self.opacity.set(1.0);
        if untracked(reduce_motion) || crate::terminal::is_terminal() {
            return;
        }
        let ms = |d: Duration| d.as_secs_f32() * 1000.0;
        let jump = Easing::Steps(1, StepPosition::JumpEnd);
        let frames = [
            Keyframe::at(0.0, 0.0).ease(jump),
            Keyframe::at(0.5, 1.0).ease(jump),
            Keyframe::at(1.0, 0.0),
        ];
        let blink = Animation::keyframes(
            &self.opacity,
            frames,
            KeyframeTiming::new(2.0 * ms(BLINK))
                .easing(Easing::Linear)
                .infinite(),
        );
        // A delay before the loop, not the keyframes' own: theirs would
        // hold the first keyframe, hidden.
        let run = Animation::sequence([Animation::delay(ms(hold)), blink]);
        run.start();
        self.run.replace(Some(run));
    }
}

/// A one-time-code input: a fixed number of digits entered into cells (a
/// verification code from a text message, an authenticator's code). It owns
/// its behavior (typing, Backspace, paste and the system's code autofill,
/// digits only, the length, the focus, the caret, the masked state, one
/// text field for screen readers) and leaves its look to the app: no
/// colors, sizes, borders or label of its own. The code is the app's
/// (`value` and `onChange`) or its own (`defaultValue`); `onComplete` tells
/// when the user filled it. Its parts are the cells (`cellClass` /
/// `cellStyle`, `focus:` on the one that takes the next digit while
/// focused, `data-filled:` on those that hold a digit), the groups they
/// are split into (`groups`, `groupClass` / `groupStyle`) and the caret
/// (`caretClass` / `caretStyle`); the app's
/// `class` and `style` lay out and style the input (`flex-row gap-4` for
/// its groups in a row). A press anywhere on it focuses it.
#[component(methods = OtpInputApi)]
pub fn OtpInput(props: OtpInputProps, cx: Scope<OtpInputEvent>) -> impl IntoElement {
    let code = Code {
        controlled: props.value,
        own: signal(props.default_value.get_untracked().unwrap_or_default()),
    };
    // What the field holds, as far as the input knows: the code, or what
    // the user just typed until it is taken back to the code.
    let field = signal(code.get_untracked().to_string());
    // The code as the user edited it: what the next edit applies to. A
    // controlled `value` comes back a JS turn later, so keys typed before
    // it does build on this, not on the `value` shown.
    let typed = stored(code.get_untracked().to_string());
    // The codes reported and not yet seen come back as `value`.
    let echoes = stored(Vec::<String>::new());
    let correction = stored(None::<Spawned<()>>);
    let focused = signal(false);
    let blink = Blink::new();
    let field_ref = element_ref();
    let disabled = props.disabled;
    cx.methods(OtpInputApi {
        field: field_ref,
        disabled,
    });

    // Turning disabled while focused drops the keyboard focus, hides the
    // caret and stops blinking immediately so no platform can leave a stale
    // focus or running blink animation behind.
    effect(move || {
        if disabled.get() {
            untracked(move || {
                blink.stop();
                if focused.get() {
                    focused.set(false);
                    field_ref.blur();
                    cx.emit(OtpInputEvent::Blur);
                }
            });
        }
    });

    // A code the app sets (or the own one) is the code edits apply to and
    // the field's text, unless it is a change the user made coming back:
    // newer keys may have built on it already.
    effect(move || {
        let value = code.get().to_string();
        untracked(move || {
            if echoes.with(|echoes| echoed(echoes, &value)) {
                return;
            }
            echoes.with(Vec::clear);
            typed.replace(value.clone());
            if field.get() != value {
                field.set(value);
            }
        });
    });

    let parts = Cells {
        length: props.length,
        masked: props.masked,
        disabled: props.disabled,
        class: props.cell_class,
        style: props.cell_style,
        caret_class: props.caret_class,
        caret_style: props.caret_style,
        code,
        focused,
        blink,
        terminal: crate::terminal::is_terminal(),
        frames: signal(Vec::new()),
    };

    let changed = move |text: &str| {
        if let Some(task) = correction.replace(None) {
            task.cancel();
        }
        let before = field.get_untracked();
        let shown = typed.get();
        if disabled.get_untracked() {
            if shown != before {
                field.set(shown);
            } else if shown != text {
                // The binding's last value is the code already: go through
                // `text` first, then back in a run of its own, so the field
                // does not drift from the displayed code.
                field.set(text.to_owned());
                let task = spawn(async move {
                    field.set(typed.get());
                });
                correction.replace(Some(task));
            }
            return;
        }
        let (deleted, inserted) = diff(&before, text);
        let next = edit(
            &shown,
            deleted,
            inserted,
            props.length.get_untracked() as usize,
            props.validation_type.get_untracked(),
        );
        if next != shown {
            typed.replace(next.clone());
            echoes.with(|echoes| {
                if echoes.len() == ECHOES {
                    echoes.remove(0);
                }
                echoes.push(next.clone());
            });
            if code.controlled.get_untracked().is_none() {
                code.own.set(next.clone().into());
            }
            if focused.get_untracked() {
                blink.start(BLINK_PAUSE);
            }
            cx.emit(OtpInputEvent::Change(next.clone().into()));
            if next.chars().count() == props.length.get_untracked() as usize {
                cx.emit(OtpInputEvent::Complete(OtpInputCompleteEvent {
                    value: next.clone().into(),
                }));
            }
        }
        if next == text {
            field.set(next);
        } else if next != before {
            // The binding's last value differs: setting it sends it.
            field.set(next.clone());
            field_ref.set_selection(utf16_len(&next), utf16_len(&next));
        } else {
            // The binding's last value is the code already (the edit
            // changed nothing): the field's text goes there first, then
            // back, in a run of its own, so the field gets the code.
            field.set(text.to_owned());
            let task = spawn(async move {
                field.set(next.clone());
                if !disabled.get_untracked() {
                    field_ref.set_selection(utf16_len(&next), utf16_len(&next));
                }
            });
            correction.replace(Some(task));
        }
    };

    let (groups, group_class, group_style) = (props.groups, props.group_class, props.group_style);
    let group_of = move |ix: usize| {
        let length = parts.length.get() as usize;
        group_index(ix, length, group_count(length, groups.get() as usize))
    };
    // A terminal shows its own cursor at the input (`caret(false)`, no
    // width): on the cell that takes the next digit, where it goes.
    let group_frames = signal(Vec::new());
    let sink = computed(move || {
        let ix = parts.active();
        let cell = parts
            .frames
            .with(|f: &Vec<Bounds<Points>>| f.get(ix).copied())?;
        let group = group_frames.with(|f: &Vec<Bounds<Points>>| f.get(group_of(ix)).copied())?;
        let metrics = text_metrics("", "0");
        let (width, height) = (metrics.width, metrics.height);
        let middle = |size: Points, step: Points| {
            step * (crate::terminal::columns_in(size, step).saturating_sub(1) / 2) as f32
        };
        Some(Point::new(
            group.origin.x + cell.origin.x + middle(cell.size.width, width),
            group.origin.y + cell.origin.y + middle(cell.size.height, height),
        ))
    });
    let cells = dynamic(move || {
        let length = parts.length.get() as usize;
        let mut rows: Vec<Vec<AnyElement>> = Vec::new();
        for ix in 0..length {
            if rows.len() <= group_of(ix) {
                rows.push(Vec::new());
            }
            rows.last_mut().expect("a group").push(parts.cell(ix));
        }
        rows.into_iter()
            .enumerate()
            .map(|(g, cells)| {
                // The field tells screen readers the code.
                view()
                    .when(parts.terminal, |v| {
                        v.on_layout(move |b: &Bounds<Points>| put(group_frames, g, *b))
                    })
                    .accessibility_elements_hidden(true)
                    .project_disabled(parts.disabled)
                    .app_class(group_class)
                    .inline_style(group_style)
                    .children(cells)
            })
            .collect::<Vec<_>>()
    });

    view()
        .disabled(props.disabled)
        // In a terminal the field is no wider than a Cell, under none of
        // the cells: a press on them gives it the keys, as the field
        // over them does elsewhere.
        .when(parts.terminal, |v| {
            v.on_touch(move |e: &TouchEvent| {
                if e.phase == TouchPhase::Start && !parts.disabled.get_untracked() {
                    field_ref.focus();
                }
            })
        })
        .child(cells)
        .child(
            input()
                .element_ref(&field_ref)
                .absolute()
                .when(!parts.terminal, |v| v.inset_0())
                .when(parts.terminal, |v| {
                    let at = move || sink.get().unwrap_or_default();
                    v.left(move || Length::from(at().x))
                        .top(move || Length::from(at().y))
                        .w(px(0.0))
                        .h(crate::terminal::cell_height())
                })
                .p_0()
                .border(px(0.0))
                .bg(AdaptiveColor::TRANSPARENT)
                .text_color(AdaptiveColor::TRANSPARENT)
                .selection_color(transparent_black())
                .caret(false)
                .keyboard_type(move || match props.validation_type.get() {
                    OtpInputValidationType::Numeric => KeyboardType::Number,
                    OtpInputValidationType::Alphanumeric => KeyboardType::Default,
                })
                .auto_fill(AutoFill::OneTimeCode)
                .auto_correct(false)
                // The keyboard's capitals match the cells' upper case.
                .auto_capitalize(move || match props.validation_type.get() {
                    OtpInputValidationType::Numeric => AutoCapitalize::None,
                    OtpInputValidationType::Alphanumeric => AutoCapitalize::Characters,
                })
                .masked(props.masked)
                // A disabled field takes no edits either (the platforms' text
                // fields stay editable under a disabled view).
                .readonly(disabled)
                .disabled(disabled)
                .optional_label(props.accessibility_label)
                .accessibility_described_by_target(props.accessibility_described_by)
                .value(move || field.get())
                .on_change(move |text: &str| changed(text))
                .on_selection_change(move |selection: &Selection| {
                    if disabled.get_untracked() {
                        return;
                    }
                    // The caret stays at the end: nothing is edited in the
                    // middle. A caret past the end is at the end of an
                    // edit not reported yet (AppKit tells of the caret
                    // before the text): taking it back would put the next
                    // key before this one.
                    let end = utf16_len(&field.get_untracked());
                    let ahead = selection.start == selection.end && selection.start > end;
                    if !ahead && (selection.start, selection.end) != (end, end) {
                        field_ref.set_selection(end, end);
                    }
                })
                .on_focus(move || {
                    if disabled.get_untracked() {
                        field_ref.blur();
                        return;
                    }
                    focused.set(true);
                    blink.start(BLINK);
                    cx.emit(OtpInputEvent::Focus);
                })
                .on_blur(move || {
                    let was_focused = focused.get_untracked();
                    focused.set(false);
                    blink.stop();
                    if was_focused {
                        cx.emit(OtpInputEvent::Blur);
                    }
                }),
        )
}

/// What the cells show and read.
#[derive(Clone, Copy)]
struct Cells {
    length: Prop<u32>,
    masked: Prop<bool>,
    disabled: Prop<bool>,
    class: Prop<Option<SharedString>>,
    style: Prop<TextPartStyle>,
    caret_class: Prop<Option<SharedString>>,
    caret_style: Prop<Style>,
    code: Code,
    focused: Signal<bool>,
    blink: Blink,
    /// In a terminal: the cells' frames (in their group), for its cursor.
    terminal: bool,
    frames: Signal<Vec<Bounds<Points>>>,
}

/// Keeps `bounds` as the frame of item `ix`.
fn put(frames: Signal<Vec<Bounds<Points>>>, ix: usize, bounds: Bounds<Points>) {
    if frames.with_untracked(|f| f.get(ix) == Some(&bounds)) {
        return;
    }
    frames.update(|f| {
        if f.len() <= ix {
            f.resize(ix + 1, Bounds::default());
        }
        f[ix] = bounds;
    });
}

impl Cells {
    /// The cell that takes the next digit (`gpui-component`'s `cursor_ix`).
    fn active(self) -> usize {
        let length = self.length.get() as usize;
        self.code
            .get()
            .chars()
            .count()
            .min(length.saturating_sub(1))
    }

    /// Cell `ix`: its digit (a bullet while masked) and `data-filled`, or
    /// the caret while it is the empty cell that takes the next digit and
    /// the input has the focus.
    fn cell(self, ix: usize) -> AnyElement {
        let digit = move || self.code.get().chars().nth(ix);
        let frames = self.frames;
        view()
            .when(self.terminal, |v| {
                v.on_layout(move |b: &Bounds<Points>| put(frames, ix, *b))
            })
            .project_focused(move || {
                self.focused.get() && !self.disabled.get() && self.active() == ix
            })
            .project_disabled(self.disabled)
            .project_data("filled", move || digit().is_some())
            .app_class(self.class)
            .inline_style(move || self.style.get())
            .child(
                when(
                    move || digit().is_some(),
                    move || {
                        text(move || match digit() {
                            Some(_) if self.masked.get() => match self.terminal {
                                true => crate::terminal::OTP_MASK.to_owned(),
                                false => MASK.to_owned(),
                            },
                            Some(c) => c.to_string(),
                            None => String::new(),
                        })
                    },
                )
                .otherwise(move || {
                    // A terminal's empty cell shows its slot, muted; its
                    // caret is the terminal's own cursor, at the field (the
                    // sink above), over the slot's Cell.
                    if self.terminal {
                        return Some(
                            text(crate::terminal::OTP_EMPTY)
                                .text_color(crate::terminal::tone_color(
                                    crate::terminal::Tone::Muted,
                                ))
                                .into_element(),
                        );
                    }
                    // Mounted while the cell takes the next digit; it
                    // blinks natively.
                    Some(
                        when(
                            move || {
                                !self.terminal
                                    && self.focused.get()
                                    && !self.disabled.get()
                                    && self.active() == ix
                            },
                            move || {
                                view()
                                    .app_class(self.caret_class)
                                    .inline_style(self.caret_style)
                                    .bind_opacity(&self.blink.opacity)
                            },
                        )
                        .into_element(),
                    )
                }),
            )
            .into_element()
    }
}

/// How many groups `requested` splits `length` cells into (`gpui-component`'s
/// `OtpInput::resolved_groups`): at least one, at most one per cell.
fn group_count(length: usize, requested: usize) -> usize {
    requested.max(1).min(length.max(1))
}

/// The group cell `ix` of `length` falls in when they are split into `count`
/// groups as evenly as they go: the first `length % count` groups take one
/// cell more, so 4 cells in 3 groups are 2 + 1 + 1, never 2 + 2 + 0.
fn group_index(ix: usize, length: usize, count: usize) -> usize {
    let count = count.max(1);
    let (base, extra) = (length / count, length % count);
    let wide = extra * (base + 1);
    match ix < wide {
        true => ix / (base + 1),
        false => extra + (ix - wide) / base.max(1),
    }
}

/// `c` as an ASCII digit: itself, or a full-width digit's (`０`–`９`, an
/// East Asian input method's) as `gpui-base`'s `to_digit_char` maps them.
pub(crate) fn digit(c: char) -> Option<char> {
    if c.is_ascii_digit() {
        return Some(c);
    }
    let n = (c as u32).checked_sub('０' as u32)?;
    char::from_digit(n, 10)
}

/// `c` as a character of an alphanumeric code: an ASCII letter (upper-cased)
/// or digit, a full-width one (`Ａ`, `ａ`, `１`) as the ASCII one.
pub(crate) fn alphanumeric(c: char) -> Option<char> {
    let c = match c {
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0)?,
        c => c,
    };
    c.is_ascii_alphanumeric().then(|| c.to_ascii_uppercase())
}

/// `c` as a character of a code of `validation`, or none if it takes none.
fn code_char(c: char, validation: OtpInputValidationType) -> Option<char> {
    match validation {
        OtpInputValidationType::Numeric => digit(c),
        OtpInputValidationType::Alphanumeric => alphanumeric(c),
    }
}

/// What the field lost at its end (characters) and what it gained, from
/// `before` to `after`.
pub(crate) fn diff<'a>(before: &str, after: &'a str) -> (usize, &'a str) {
    let prefix = before
        .char_indices()
        .zip(after.chars())
        .find(|((_, a), b)| a != b)
        .map_or_else(|| before.len().min(after.len()), |((i, _), _)| i);
    // `prefix` is a boundary of both: the strings agree up to it.
    let deleted = before[prefix..].chars().count();
    (deleted, &after[prefix..])
}

/// The code after an edit of `shown` that removed `deleted` characters at
/// its end and inserted `inserted`: the characters of it `validation`
/// takes appended while the code is shorter than `length`, or, `length` of
/// them at once, the code replaced by the first `length`.
fn edit(
    shown: &str,
    deleted: usize,
    inserted: &str,
    length: usize,
    validation: OtpInputValidationType,
) -> String {
    let digits: Vec<char> = inserted
        .chars()
        .filter_map(|c| code_char(c, validation))
        .collect();
    if length > 0 && digits.len() >= length {
        return digits[..length].iter().collect();
    }
    let mut chars: Vec<char> = shown.chars().collect();
    chars.truncate(chars.len().saturating_sub(deleted));
    for d in digits {
        if chars.len() >= length {
            break;
        }
        chars.push(d);
    }
    chars.into_iter().collect()
}

/// `text`'s length in UTF-16 units, as inputs count their selection.
pub(crate) fn utf16_len(text: &str) -> u32 {
    text.encode_utf16().count() as u32
}

#[cfg(test)]
mod tests {
    use super::{
        OtpInputValidationType, alphanumeric, diff, digit, echoed, group_count, group_index,
    };

    fn edit(shown: &str, deleted: usize, inserted: &str, length: usize) -> String {
        super::edit(
            shown,
            deleted,
            inserted,
            length,
            OtpInputValidationType::Numeric,
        )
    }

    fn edit_alphanumeric(shown: &str, deleted: usize, inserted: &str, length: usize) -> String {
        super::edit(
            shown,
            deleted,
            inserted,
            length,
            OtpInputValidationType::Alphanumeric,
        )
    }

    #[test]
    fn alphanumeric_codes_take_ascii_letters_and_digits_upper_cased() {
        assert_eq!(alphanumeric('a'), Some('A'));
        assert_eq!(alphanumeric('Z'), Some('Z'));
        assert_eq!(alphanumeric('7'), Some('7'));
        assert_eq!(alphanumeric('ａ'), Some('A'));
        assert_eq!(alphanumeric('Ｂ'), Some('B'));
        assert_eq!(alphanumeric('３'), Some('3'));
        assert_eq!(alphanumeric('-'), None);
        assert_eq!(alphanumeric('－'), None);
        assert_eq!(alphanumeric('é'), None);
        assert_eq!(alphanumeric('中'), None);
        assert_eq!(edit_alphanumeric("AB", 0, "c", 8), "ABC");
        assert_eq!(edit_alphanumeric("AB", 1, "", 8), "A");
        assert_eq!(edit_alphanumeric("", 0, "ab12-cd34", 8), "AB12CD34");
        // Numeric codes still drop letters.
        assert_eq!(edit("", 0, "ab12", 8), "12");
    }

    #[test]
    fn a_reported_code_coming_back_late_is_an_echo() {
        let mut echoes = vec!["1".to_owned(), "13".to_owned(), "135".to_owned()];
        // The app took "1" while "13" and "135" were typed.
        assert!(echoed(&mut echoes, "1"));
        assert_eq!(echoes, ["13", "135"]);
        assert!(echoed(&mut echoes, "135"));
        assert!(echoes.is_empty());
        // A code the app sets itself is none.
        assert!(!echoed(&mut echoes, ""));
    }

    #[test]
    fn keys_append_digits_up_to_the_length_and_backspace_removes_the_last() {
        // `gpui-base`'s `keyboard_editing_backspaces_and_stops_at_length`.
        assert_eq!(edit("12", 1, "", 4), "1");
        assert_eq!(edit("12", 0, "３", 4), "123");
        assert_eq!(edit("1234", 0, "5", 4), "1234");
        assert_eq!(edit("12", 0, "a", 4), "12");
        assert_eq!(edit("", 1, "", 4), "");
    }

    #[test]
    fn a_whole_code_at_once_replaces_the_code() {
        assert_eq!(edit("12", 0, "987-654", 6), "987654");
        assert_eq!(edit("123456", 0, "9876543", 6), "987654");
        // Fewer digits than the length are appended.
        assert_eq!(edit("12", 0, "3-4", 6), "1234");
        assert_eq!(edit("1234", 0, "5678", 6), "123456");
    }

    #[test]
    fn full_width_digits_are_ascii_and_nothing_else_is_a_digit() {
        assert_eq!(digit('０'), Some('0'));
        assert_eq!(digit('９'), Some('9'));
        assert_eq!(digit('7'), Some('7'));
        assert_eq!(digit('a'), None);
        assert_eq!(digit('٣'), None);
        assert_eq!(digit('-'), None);
    }

    #[test]
    fn the_field_reports_what_it_lost_and_gained_at_its_end() {
        assert_eq!(diff("12", "123"), (0, "3"));
        assert_eq!(diff("123", "12"), (1, ""));
        assert_eq!(diff("12", "12"), (0, ""));
        assert_eq!(diff("123", ""), (3, ""));
        assert_eq!(diff("1２", "1２3"), (0, "3"));
        assert_eq!(diff("1２", "13"), (1, "3"));
        // A secure field typed in again starts over.
        assert_eq!(diff("1234", "5"), (4, "5"));
    }

    #[test]
    fn cells_split_evenly_over_the_groups() {
        let split = |length: usize, groups: usize| {
            let count = group_count(length, groups);
            let mut sizes = vec![0; count];
            for ix in 0..length {
                sizes[group_index(ix, length, count)] += 1;
            }
            sizes
        };
        assert_eq!(split(4, 3), vec![2, 1, 1]);
        assert_eq!(split(5, 4), vec![2, 1, 1, 1]);
        assert_eq!(split(6, 2), vec![3, 3]);
        assert_eq!(split(7, 3), vec![3, 2, 2]);
        assert_eq!(split(6, 6), vec![1; 6]);
    }

    #[test]
    fn invalid_group_counts_are_safely_clamped() {
        // `gpui-component`'s test of `resolved_groups`.
        assert_eq!(group_count(6, 0), 1);
        assert_eq!(group_count(6, 20), 6);
        assert_eq!(group_count(0, 0), 1);
        assert_eq!(group_count(5, 2), 2);
    }
}
