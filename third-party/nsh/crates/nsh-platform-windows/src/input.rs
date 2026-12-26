//! Pointer, wheel and keyboard input of a surface: hit testing over the
//! views, touches for the JS responder system, presses, hover / pressed
//! states, cursors, native pan / pinch / rotation values, routing wheel,
//! touchpad and touchscreen scrolling to the scroll views, and keys.
//!
//! The window procedure ([`crate::window`]) turns Win32 messages into the
//! events here (root coordinates, points; times in seconds of the
//! surface's clock), and so does the test agent's input
//! (`crate::synth`): real and simulated input share every handler.
//!
//! Hit testing walks the views ([`pick`]), as the Linux backend does:
//! points go into children through their frames, the parent's scroll
//! offset and sticky shift ([`ViewState::child_origin`]) and their
//! transforms (inverted with [`crate::geom::Mat4::unproject`], so 3D transforms hit
//! where they are drawn). Hidden and concealed views, `pointerEvents`,
//! `hitSlop` and `overflow: hidden` are honored; outside a view's bounds,
//! only the area its descendants cover (`MountItem::Overflow`: a dropdown
//! under its field) is looked into, as on iOS and Android. The items a
//! view hosts ([`ViewState::natives`]: editors, headers, dialogs) are drawn
//! above its children and take the pointer first.
//!
//! Items, text fields and selectable text get the pointer events
//! themselves ([`Item`]): a press on them goes to them until it ends.
//! Presses, pans and scroll drags never start on hosted items and text
//! fields (they handle their own clicks, focus and selection drags), as
//! native widgets keep theirs on Linux, except that an `Input` listening
//! to presses hears its own (a view around it does not); mouse drags over
//! selectable text select it rather than pan.
//!
//! Presses follow React Native and the other backends: the innermost view
//! listening to press events gets them (or the pressable text span under
//! the pointer; how it looks while pressed is the app's `activeStyle`,
//! applied by the core from the reported states); inside scroll views a
//! touch reports `onPressDown` only after ~130 ms, as it may start a
//! scroll. A move beyond 6 pt starts the innermost pan or scroll view that
//! takes that direction (only touches and pens drag scroll views: the
//! mouse scrolls with the wheel, the touchpad, the keyboard and the
//! indicator, and its drags go to pans, responders and text selection);
//! beyond 10 pt the press is over.
//!
//! A view with a `panActivation` around the first pointer gates it
//! ([`Gate`], `PanActivation::decide` on every move): the scroll views
//! around the view wait until its pan fails, and never take the drag once
//! it activates; the activation goes to JS with the move's touches
//! (`TouchEvent::activated`), where the view becomes the responder.
//!
//! A scroll stays on the scroll view it began in (a touchpad gesture until
//! it pauses, mouse wheel notches while they come within 200 ms), as in
//! browsers: inner views passing under the pointer do not take it over, and
//! its view reaching an edge does not hand the rest to an outer one.
//! Windows has no touchpad gesture phases for wheel messages: a precise
//! scroll ends once its deltas pause, and the system's own inertia comes as
//! more deltas. Precision touchpads pinch as Ctrl + wheel, which pinches
//! the view under the pointer like a mouse's Ctrl + wheel.
//!
//! The decisions over plain data (what a pointer going down may start, a
//! press's events, hover changes, hit areas, pinches, wheel latching) are
//! [`nsh_core::input`]'s, shared by the desktop backends.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use nsh_core::{
    AuxClickButton, AuxClickEvent, Command, EventKind, EventPayload, GestureValues, MouseButton,
    NodeId, PayloadValue, PointerEvents, Points, ROOT_ID, TouchEvent, TouchPhase, TouchPoint,
    ViewKind,
    geometry::point,
    input::{
        self, AuxClickTracker, Candidate, CrossScroll, Gate, Grab, GrabOptions, HitArea, Link,
        PAN_SLOP, PRESS_SLOP, Pinch, SCROLL_PRESS_DELAY, TOUCHPAD_IDLE, TapCounter,
        VelocityTracker, WheelLatch, WheelStep, ZOOM_IDLE, ZOOM_NOTCH, has_press, laid_out,
        latch_holds, touchpad_wait, transforms,
    },
    platform::InputModality,
    scroll::wheel_glide::Notches,
    tailwind::state::{HOVERED, PRESSED},
};
use rustc_hash::{FxHashMap, FxHashSet};
use windows::Win32::{Foundation::HWND, UI::Input::KeyboardAndMouse::GetDoubleClickTime};

use crate::{
    surface::Surface,
    view::{ItemPointer, Native, NshView, ViewState},
};

type Press = input::Press<NshView>;

/// A pinch / rotation in progress.
#[derive(Clone)]
struct Transform {
    view: NshView,
    pinch: bool,
    rotation: bool,
    /// It zooms `view`, a zoomable scroll view, rather than driving its
    /// pinch values.
    zoom: bool,
    scale: f32,
    degrees: f32,
    /// Where the pinch is centered (root coordinates).
    at: (f32, f32),
}

/// Two touchscreen fingers transforming a view.
struct TwoFinger {
    keys: [Key; 2],
    pinch: Pinch,
    transform: Transform,
}

/// `VK_TAB`.
const VK_TAB: u16 = 0x09;
/// `VK_MENU` (Alt).
const VK_MENU: u16 = 0x12;
/// `VK_APPS` (the Menu key).
pub(crate) const VK_APPS: u16 = 0x5D;
/// The modifier keys' virtual key codes: Shift, Ctrl and Alt (and their
/// left and right ones), and the Windows keys.
const MODIFIER_KEYS: [u16; 11] = [
    0x10, 0x11, VK_MENU, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x5B, 0x5C,
];

pub(crate) fn is_modifier(vk: u16) -> bool {
    MODIFIER_KEYS.contains(&vk)
}

/// What a pointer did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PointerKind {
    /// A button (or a finger, a pen) went down.
    Down,
    /// It moved (with or without buttons).
    Move,
    /// The button went up.
    Up,
    /// The gesture was taken away (capture lost).
    Cancel,
    /// The mouse left the window.
    Leave,
}

/// Modifier keys.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Modifiers {
    /// Shift.
    pub(crate) shift: bool,
    /// Ctrl.
    pub(crate) ctrl: bool,
    /// Alt.
    pub(crate) alt: bool,
    /// The Windows key.
    pub(crate) meta: bool,
}

impl Modifiers {
    /// As the core's modifiers (`meta` is its `cmd`).
    pub(crate) fn core(self) -> nsh_core::keymap::Modifiers {
        nsh_core::keymap::Modifiers {
            ctrl: self.ctrl,
            alt: self.alt,
            shift: self.shift,
            cmd: self.meta,
            alt_graph: false,
        }
    }
}

/// A mouse, touch or pen event.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PointerEvent {
    /// What happened.
    pub(crate) kind: PointerKind,
    /// Where (points, root coordinates).
    pub(crate) x: f32,
    /// Where.
    pub(crate) y: f32,
    /// The button: 0 left, 1 right, 2 middle, 3 back (X1), 4 forward (X2).
    pub(crate) button: u8,
    /// The mouse buttons held, bit `n` for button `n` as [`Self::button`]
    /// numbers them (moves tell `onMouseMove` which one drags).
    pub(crate) buttons: u8,
    /// Which pointer: 1 is the mouse, touch and pen contacts have their own.
    pub(crate) pointer: u32,
    /// A finger.
    pub(crate) touch: bool,
    /// A pen.
    pub(crate) pen: bool,
    /// When (seconds, the surface's clock).
    pub(crate) time: f64,
    /// Modifiers held.
    pub(crate) modifiers: Modifiers,
    /// Consecutive clicks at the same place (presses).
    pub(crate) clicks: u32,
}

/// A wheel or touchpad scroll.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WheelEvent {
    /// Where the pointer is (points, root coordinates).
    pub(crate) x: f32,
    /// Where.
    pub(crate) y: f32,
    /// How far to scroll the content (points; positive toward the end:
    /// right, down).
    pub(crate) dx: f32,
    /// How far, vertically.
    pub(crate) dy: f32,
    /// From a precision touchpad or a high-resolution wheel (not whole
    /// notches).
    pub(crate) precise: bool,
    /// Modifiers held (Ctrl + wheel zooms, Shift + wheel scrolls
    /// sideways).
    pub(crate) modifiers: Modifiers,
    /// When (seconds, the surface's clock).
    pub(crate) time: f64,
}

/// A key going down or up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct KeyEvent {
    /// The virtual key code (`VK_*`).
    pub(crate) vk: u16,
    /// Down (or up).
    pub(crate) down: bool,
    /// An auto-repeat of a key held down (the message's previous-key-state
    /// bit).
    pub(crate) repeat: bool,
    /// Modifiers held.
    pub(crate) modifiers: Modifiers,
    /// The scan code the message carries (0 when it carries none: input
    /// injected as text, `VK_PACKET`).
    pub(crate) scan: u16,
    /// The key is an extended one (the message's extended bit).
    pub(crate) extended: bool,
    /// It came as `WM_SYSKEYDOWN` / `WM_SYSKEYUP`: an Alt combination,
    /// whose `TranslateMessage` character is a `WM_SYSCHAR`.
    pub(crate) sys: bool,
    /// `TranslateMessage` ran for the message and may have queued its
    /// character (`WM_CHAR` / `WM_SYSCHAR`): only then may a consuming
    /// shortcut remove the characters it made. False for an untranslated
    /// private message ([`crate::window::WM_NSH_KEYDOWN`] /
    /// [`crate::window::WM_NSH_SYSKEYDOWN`]) and for input synthesized
    /// inside the backend, which queued nothing.
    pub(crate) translated: bool,
    /// When the message was posted (`GetMessageTime`: `GetTickCount`'s
    /// milliseconds), or `None` for input the backend made, timed when
    /// reported ([`Surface::event_time`](crate::surface::Surface::event_time)).
    pub(crate) time: Option<u32>,
}

#[cfg(any(test, feature = "terminal"))]
impl KeyEvent {
    /// A backend-injected key has no Windows message or translated character.
    pub(crate) fn synthetic(vk: u16, down: bool, repeat: bool, modifiers: Modifiers) -> Self {
        Self {
            vk,
            down,
            repeat,
            modifiers,
            scan: 0,
            extended: false,
            sys: false,
            translated: false,
            time: None,
        }
    }
}

/// The mouse cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Cursor {
    /// The arrow.
    #[default]
    Arrow,
    /// A hand (`cursor: pointer`: links).
    Hand,
    /// The I-beam (text).
    Text,
    /// The I-beam on its side (vertical text).
    VerticalText,
    /// A crosshair.
    Crosshair,
    /// Four arrows.
    Move,
    /// Not allowed.
    NotAllowed,
    /// Resize left and right.
    ResizeEw,
    /// Resize up and down.
    ResizeNs,
    /// Resize northwest and southeast.
    ResizeNwse,
    /// Resize northeast and southwest.
    ResizeNesw,
    /// Busy.
    Wait,
    /// Working in the background.
    Progress,
    /// Help.
    Help,
    /// No cursor (`cursor: none`).
    Hidden,
    /// A cursor of the system's or a page's (an `HCURSOR`): a web view's.
    #[cfg_attr(not(feature = "webview"), allow(dead_code))]
    Native(isize),
}

/// Which device a pointer is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Key {
    /// The mouse (or touchpad clicks).
    #[default]
    Mouse,
    /// A finger, by its pointer id.
    Touch(u32),
    /// A pen, by its pointer id.
    Pen(u32),
}

impl Key {
    /// Pointer metadata `(pointer, touch, pen)` matching [`PointerEvent`].
    fn meta(self) -> (u32, bool, bool) {
        match self {
            Key::Mouse => (1, false, false),
            Key::Touch(id) => (id, true, false),
            Key::Pen(id) => (id, false, true),
        }
    }
}

/// The pointer input state of a surface.
#[derive(Default)]
pub(crate) struct Input {
    /// The pointers that are down.
    pointers: RefCell<Vec<Pointer>>,
    /// The mouse buttons held as of the last mouse message
    /// ([`PointerEvent::buttons`]): presses of the right, middle and side
    /// buttons hold no pointer.
    pub(crate) mouse_buttons: Cell<u8>,
    /// The taps of fingers, for their presses' click count.
    taps: RefCell<TapCounter>,
    /// Non-primary mouse button presses tracked for `onAuxClick`.
    aux_clicks: RefCell<AuxClickTracker<NshView, NodeId, Key>>,
    /// Two fingers pinching / rotating on the touchscreen.
    two: RefCell<Option<TwoFinger>>,
    /// A pinch by Ctrl + wheel (or a precision touchpad's pinch), with the
    /// generation of its end timer.
    zoom: RefCell<Option<(Transform, u64)>>,
    /// A precise (touchpad) scroll.
    wheel: RefCell<Option<Wheel>>,
    /// A timer watches the precise scroll for its pause.
    wheel_watch: Cell<bool>,
    /// The scroll view mouse wheel notches go to while they keep coming,
    /// whether they scroll horizontally, and when the last one came (ms).
    latch: RefCell<Option<(NshView, bool, f64)>>,
    /// The `onWheel` listener a scroll went to, which keeps the rest of it.
    wheel_listener: RefCell<WheelLatch<NshView>>,
    /// Views that track `HOVERED`.
    hover_tracked: RefCell<FxHashSet<NodeId>>,
    /// Views listening to mouse motion; other apps skip the extra hit test.
    mouse_tracked: RefCell<FxHashSet<NodeId>>,
    /// Views marked `windowDrag` (on), `windowControl` or `windowResize`
    /// ([`window_part`]). Without any, asking what part of the frame the
    /// pointer is over (`WM_NCHITTEST`, on every mouse move) picks nothing.
    /// A deleted view's id stays until a view made with that id is told of
    /// its props, or the app stops: a stale one only costs the hit test it
    /// would have saved.
    window_parts: RefCell<FxHashSet<NodeId>>,
    /// Views that are hovered now.
    hovered: RefCell<Vec<NshView>>,
    /// The innermost view the pointer hit when [`Self::hovered`] was set.
    /// Kept separately so scroll steps can verify the actual hit target (for
    /// example, a non-hoverable child inside a `BoxNone` hover wrapper).
    hover_target: RefCell<Option<NshView>>,
    /// The link of a text the mouse is over, with its text view
    /// ([`hover_link`]).
    link_hovered: RefCell<Option<(NshView, nsh_core::TextLink)>>,
    /// The hosted item under the mouse or pen (it gets moves and a leave).
    hover_item: RefCell<Option<Item>>,
    /// The pointer device hovering [`Self::hover_item`], so its `Leave` event
    /// preserves that pointer's identity.
    hover_item_key: Cell<Key>,
    /// The [`crate::view::Hosted::raw`] items (web views) pointers went
    /// down on, with the buttons held: they get those pointers until
    /// released.
    raw: RefCell<Vec<(Key, Item, u8)>>,
    /// Native gesture values by view.
    gestures: RefCell<FxHashMap<NodeId, (NshView, GestureValues)>>,
    /// The JS responder blocks native scrolling and pans.
    js_block: Cell<bool>,
    /// Where the mouse or pen last was, with the root id of the window it was
    /// in: keyboard scrolling, deferred hover recovery, and modifier-only
    /// `onMouseMove` updates only apply when the receiving window matches
    /// that root.
    last: Cell<Option<(NodeId, f32, f32)>>,
    /// The pointer device of [`Self::last`] (mouse or pen), used by
    /// content-driven hover repicks.
    last_key: Cell<Key>,
    /// The pen state of the last mouse-style pointer event at [`Self::last`],
    /// `None` when the mouse moved last (used for modifier-only `onMouseMove`).
    last_pen: Cell<Option<PenPointer>>,
    /// A view's `cursor` changed in the batch being applied.
    cursor_changed: Cell<bool>,
    /// Hover must be re-evaluated once the current batch finishes applying.
    hover_dirty: Cell<bool>,
    /// A trailing hover/cursor repick is armed ([`content_moved`]).
    repick: Cell<bool>,
    /// When the armed repick lands (monotonic ms, [`Surface::real_now_ms`]).
    repick_at: Cell<f64>,
    /// Generation of the armed repick so `reset` invalidates stale timers.
    repick_gen: Cell<u64>,
    /// A key with Alt was taken: Alt's release must not open the window
    /// menu.
    alt_combo: Cell<bool>,
    /// The Menu key or Shift+F10 opened a context menu: the
    /// `WM_CONTEXTMENU` Windows sends the window after the key is answered
    /// ([`keyboard_context_menu_opened`]), so that it does not go on to the
    /// window an embedded surface is in.
    context_key: Cell<bool>,
    /// Next touch identifier.
    next_id: Cell<u32>,
    /// Next press generation (invalidates callbacks of earlier ones).
    next_gen: Cell<u64>,
    /// A press on a view that drags the window, held until it becomes a
    /// click or the window's move ([`crate::chrome::WindowPress`]).
    pub(crate) window_press: RefCell<Option<crate::chrome::WindowPress>>,
}

/// What a pointer is doing.
#[derive(Debug, Clone, PartialEq)]
enum Mode {
    /// Not past the pan slop yet.
    Idle,
    /// Past it, with nothing to drag.
    Free,
    /// Dragging a pan view.
    Pan(NshView),
    /// Scrolling a scroll view, with where the pointer was at the last
    /// move (the scroll module takes deltas).
    Scroll(NshView, (f32, f32)),
    /// Dragging a scroll view's indicator as a scroll bar's thumb (the
    /// mouse), from where the drag began.
    Thumb(NshView, (f32, f32)),
    /// One of two fingers pinching / rotating.
    TwoFinger,
}

/// Something that takes pointer events itself.
#[derive(Clone)]
enum Item {
    /// An item `view` hosts.
    Hosted(NshView, Native),
    /// A text field.
    Input(NshView),
    /// Selectable text (mouse selection).
    Text(NshView),
    /// A selectable view (mouse selection across its texts), with the view
    /// pressed in it.
    Area(NshView, NshView),
}

impl Item {
    fn view(&self) -> &NshView {
        match self {
            Item::Hosted(view, _) | Item::Input(view) | Item::Text(view) | Item::Area(view, _) => {
                view
            }
        }
    }

    fn same(&self, other: &Item) -> bool {
        match (self, other) {
            (Item::Hosted(_, a), Item::Hosted(_, b)) => Rc::ptr_eq(&a.item, &b.item),
            (Item::Input(a), Item::Input(b))
            | (Item::Text(a), Item::Text(b))
            | (Item::Area(a, _), Item::Area(b, _)) => a == b,
            _ => false,
        }
    }

    /// Sends a pointer event at `(x, y)` (root coordinates) in the item's
    /// coordinates; true when it took it.
    #[allow(clippy::too_many_arguments)]
    fn send(
        &self,
        surface: &Rc<Surface>,
        kind: PointerKind,
        (x, y): (f32, f32),
        clicks: u32,
        modifiers: Modifiers,
        key: Key,
        button: u8,
    ) -> bool {
        let (lx, ly) = local(self.view(), x, y);
        let (pointer, touch, pen) = key.meta();
        let mut event = ItemPointer {
            kind,
            x: lx,
            y: ly,
            clicks,
            modifiers,
            button,
            pointer,
            touch,
            pen,
        };
        match self {
            Item::Hosted(_, native) => {
                event.x -= native.rect.origin.x.0;
                event.y -= native.rect.origin.y.0;
                native.item.pointer(&event)
            }
            Item::Input(view) => crate::text_input::pointer(surface, view, &event),
            Item::Text(view) => crate::text::pointer(surface, view, &event),
            Item::Area(area, target) => {
                crate::selectable_view::pointer(surface, area, target, &event)
            }
        }
    }
}

/// What a touch or pen contact last reported besides its position
/// (`WM_POINTER*`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PenSample {
    /// A pen rather than a finger.
    pub(crate) pen: bool,
    /// From 0 to 1, when the device senses it.
    pub(crate) pressure: Option<f32>,
    /// A pen's tilt in degrees (x, y).
    pub(crate) tilt: (f32, f32),
    /// The pen's eraser end (or inverted pen) touches.
    pub(crate) eraser: bool,
    /// The pen's barrel button is held.
    pub(crate) barrel: bool,
    /// The samples the system merged into this message, oldest first, the
    /// message's own one left out (`GetPointerPenInfoHistory`).
    pub(crate) merged: Vec<MergedSample>,
}

/// A pen sample the system merged into a later `WM_POINTER*` message.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MergedSample {
    /// Position in the surface (points).
    pub(crate) x: f32,
    pub(crate) y: f32,
    /// As [`PenSample::pressure`].
    pub(crate) pressure: Option<f32>,
    /// As [`PenSample::tilt`].
    pub(crate) tilt: (f32, f32),
    /// When the device took it, in the clock of [`PointerEvent::time`].
    pub(crate) time: f64,
}

/// The pen state carried by a mouse-style event (`onMouseEnter` /
/// `onMouseMove` / `onMouseLeave` / `onMouseUp`), `None` for the mouse.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PenPointer {
    pressure: Option<f32>,
    tilt: (f32, f32),
}

thread_local! {
    static PEN_SAMPLES: RefCell<Vec<(u32, PenSample)>> = const { RefCell::new(Vec::new()) };
}

/// Keeps what contact `pointer` ([`PointerEvent::pointer`]) reported,
/// `None` once it left range or was cancelled.
pub(crate) fn set_pen_sample(pointer: u32, sample: Option<PenSample>) {
    PEN_SAMPLES.with_borrow_mut(|samples| {
        samples.retain(|(id, _)| *id != pointer);
        if let Some(sample) = sample {
            samples.push((pointer, sample));
        }
    });
}

/// Returns whether a previously seen `pointer` ([`PointerEvent::pointer`])
/// is a pen (`Some(true)`) or a finger (`Some(false)`), or `None` if no
/// sample is cached for it.
pub(crate) fn known_pointer_is_pen(pointer: u32) -> Option<bool> {
    PEN_SAMPLES.with_borrow(|samples| {
        samples
            .iter()
            .find(|(id, _)| *id == pointer)
            .map(|(_, s)| s.pen)
    })
}

fn pen_sample(pointer: u32) -> Option<PenSample> {
    PEN_SAMPLES.with_borrow(|samples| {
        samples
            .iter()
            .find(|(id, _)| *id == pointer)
            .map(|(_, s)| s.clone())
    })
}

/// The pen metadata of `pointer` for a mouse-style event of `kind`.
/// Release, leave and cancel always report zero pressure while keeping tilt.
fn pen_pointer(pointer: u32, kind: PointerKind) -> PenPointer {
    let sample = pen_sample(pointer);
    PenPointer {
        pressure: if matches!(
            kind,
            PointerKind::Up | PointerKind::Leave | PointerKind::Cancel
        ) {
            Some(0.0)
        } else {
            sample.as_ref().and_then(|s| s.pressure)
        },
        tilt: sample.as_ref().map_or((0.0, 0.0), |s| s.tilt),
    }
}

/// `event` with the pen's `pointerType`, pressure and tilt when a pen drove it.
fn with_pen(event: nsh_core::MouseEvent, pen: Option<PenPointer>) -> nsh_core::MouseEvent {
    match pen {
        Some(pen) => event.with_pointer(
            nsh_core::PointerType::Pen,
            pen.pressure.unwrap_or(event.pressure),
            pen.tilt.0,
            pen.tilt.1,
        ),
        None => event,
    }
}

/// A pointer that is down.
struct Pointer {
    key: Key,
    /// Touch identifier for JS.
    id: u32,
    /// The button that started this press ([`PointerEvent::button`]).
    button: u8,
    /// Behaves like a finger (delayed press-in, two-finger gestures).
    touch: bool,
    x: f32,
    y: f32,
    start: (f32, f32),
    /// When it went down (ms).
    start_time: f64,
    /// When it last moved (ms).
    time: f64,
    velocity: VelocityTracker,
    /// The innermost view under it when it went down.
    target: NshView,
    /// The views around it that listen to touches, target outwards.
    path: Vec<NodeId>,
    /// Its touches are reported to JS.
    reporting: bool,
    press: Option<Press>,
    /// Local coordinates and size captured at pointer-down so passive layout
    /// shifts do not drop clicks.
    press_origin: Option<((f32, f32), nsh_core::Size<Points>)>,
    /// The item that took it, which gets its moves and its release.
    item: Option<Item>,
    /// Modifiers when it went down (for its item's events).
    modifiers: Modifiers,
    /// What a drag may start, innermost first.
    candidates: Vec<(NshView, Candidate)>,
    /// The undecided `panActivation` around it.
    gate: Option<Gate>,
    /// The view a second finger would pinch / rotate.
    pinch: Option<NshView>,
    /// Views that track `PRESSED` and are pressed by it.
    pressed: Vec<NshView>,
    mode: Mode,
    /// It moved (a JS responder granted now took it from a native press).
    moved: bool,
}

/// A precise (touchpad) scroll.
struct Wheel {
    view: NshView,
    /// Its other axis.
    cross: CrossScroll<NshView>,
    /// When its last delta came (ms).
    last: f64,
}

// --- Timers -------------------------------------------------------------------------

thread_local! {
    /// Callbacks of pending thread timers, by timer id.
    static TIMERS: RefCell<FxHashMap<usize, Box<dyn FnOnce()>>> = RefCell::default();
}

/// Runs `f` on this (main) thread after `ms` milliseconds, from the
/// message loop (a thread timer: no window and no frames needed).
/// Returns `false` if `SetTimer` fails.
pub(crate) fn after_ms(ms: u64, f: impl FnOnce() + 'static) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::SetTimer;
    // SAFETY: a thread timer with a callback; `on_timer` only touches this
    // thread's table.
    let id = unsafe { SetTimer(None, 0, ms.min(u32::MAX as u64) as u32, Some(on_timer)) };
    if id == 0 {
        log::warn!(target: "nsh::input", "SetTimer failed");
        return false;
    }
    TIMERS.with(|t| t.borrow_mut().insert(id, Box::new(f)));
    true
}

unsafe extern "system" fn on_timer(
    _hwnd: windows::Win32::Foundation::HWND,
    _msg: u32,
    id: usize,
    _time: u32,
) {
    use windows::Win32::UI::WindowsAndMessaging::KillTimer;
    // SAFETY: the timer was made by `after_ms` on this thread; timers
    // repeat until killed.
    let _ = unsafe { KillTimer(None, id) };
    let f = TIMERS.with(|t| t.borrow_mut().remove(&id));
    if let Some(f) = f {
        f();
    }
}

// --- The views' hooks ---------------------------------------------------------------

/// Reload pause: ends active pointer, gesture, and drag state while keeping
/// mounted view registrations so a cancelled reload resumes intact.
pub(crate) fn cancel_active(surface: &Surface) {
    crate::file_drop::clear(surface);
    let input = &surface.input;
    input.window_press.borrow_mut().take();
    for mut pointer in std::mem::take(&mut *input.pointers.borrow_mut()) {
        release_pressed(surface, &mut pointer);
    }
    input.two.borrow_mut().take();
    input.zoom.borrow_mut().take();
    input.wheel.borrow_mut().take();
    input.latch.borrow_mut().take();
    input.raw.borrow_mut().clear();
    input.js_block.set(false);
    input.hover_dirty.set(false);
}

/// Forgets every gesture and the keyboard focus (the app stopped).
pub(crate) fn reset(surface: &Surface) {
    crate::file_drop::reset(surface);
    crate::keyboard::reset(surface);
    let input = &surface.input;
    crate::chrome::reset_hover(surface);
    input.pointers.borrow_mut().clear();
    input.mouse_buttons.set(0);
    input.taps.take();
    input.aux_clicks.borrow_mut().cancel_all();
    input.two.borrow_mut().take();
    input.zoom.borrow_mut().take();
    input.wheel.borrow_mut().take();
    input.latch.borrow_mut().take();
    input.wheel_listener.borrow_mut().clear();
    input.hover_tracked.borrow_mut().clear();
    input.mouse_tracked.borrow_mut().clear();
    input.window_parts.borrow_mut().clear();
    input.hovered.borrow_mut().clear();
    input.hover_target.borrow_mut().take();
    input.link_hovered.borrow_mut().take();
    input.hover_item.borrow_mut().take();
    input.hover_item_key.set(Key::Mouse);
    input.raw.borrow_mut().clear();
    input.gestures.borrow_mut().clear();
    input.js_block.set(false);
    input.hover_dirty.set(false);
    input.last.set(None);
    input.last_key.set(Key::Mouse);
    input.last_pen.set(None);
    input.cursor_changed.set(false);
    input.repick.set(false);
    input.repick_at.set(0.0);
    input.repick_gen.set(input.repick_gen.get().wrapping_add(1));
}

/// `TrackStates`.
pub(crate) fn track_states(surface: &Rc<Surface>, view: &NshView, states: u16) {
    {
        let mut s = view.state_mut();
        s.tracked = states;
        // The core keeps the states still reported and forgets the rest
        // (`Core::update_tracking`): so do we, or a change it was not told
        // about (the pointer leaving a view whose hover was tracked
        // throughout) would never reach it. The focus is reported
        // whatever is tracked, so it stays.
        s.states &= input::reported_states(states);
    }
    update_hover_tracking(surface, view);
}

/// Whether hovering `view` matters: for its `hover:` styles (the
/// `HOVERED` state) or its `onMouseEnter` / `onMouseLeave` /
/// `onMouseMove`.
fn hoverable(view: &NshView) -> bool {
    let s = view.state();
    input::hoverable(s.tracked, s.events)
}

fn update_hover_tracking(surface: &Surface, view: &NshView) {
    let id = view.state().id;
    if view.state().events.contains(EventKind::MouseMove) {
        surface.input.mouse_tracked.borrow_mut().insert(id);
    } else {
        surface.input.mouse_tracked.borrow_mut().remove(&id);
    }
    let mut tracked = surface.input.hover_tracked.borrow_mut();
    if hoverable(view) {
        tracked.insert(id);
    } else {
        tracked.remove(&id);
        // Not hovered as far as anyone knows: picked again if hovering it
        // matters again under the pointer.
        surface.input.hovered.borrow_mut().retain(|v| v != view);
    }
}

/// `view` was removed or deleted: it and the views in it leave the hover,
/// active pointer/gesture captures, and the focus at once (a removal
/// animation keeps them in the tree), with hover/focus states cleared
/// without a leave or blur, as a removed DOM element. A JS cycle through a
/// ref can keep a removed view, and its gone component's handlers, alive
/// until a collection. Returns the view that had the focus, which hears the
/// blur only if the batch puts it back (`Mounter::report_moved_blurs`).
pub(crate) fn removed(surface: &Rc<Surface>, view: &NshView) -> Option<NshView> {
    let input = &surface.input;
    if matches!(
        view.state().style.cursor,
        nsh_core::Cursor::Grab | nsh_core::Cursor::Grabbing
    ) {
        input.cursor_changed.set(true);
    }
    crate::file_drop::invalidate_subtree(surface, view);
    // Before the presses and the hover: a state report carries every state of
    // its view, and the core, which blurred the removed view, would take
    // `FOCUSED` for a new focus. A modal reports the blur in it as it is
    // dismissed.
    let focused = if view.kind() == ViewKind::Modal {
        None
    } else {
        crate::keyboard::forget(surface, view)
    };
    let focused = crate::text_input::removed(surface, view).or(focused);
    clear_removed_captures(surface, view);
    let mut left = Vec::new();
    input.hovered.borrow_mut().retain(|v| {
        let inside = holds(view, v);
        if inside {
            left.push(v.clone());
        }
        !inside
    });
    for v in &left {
        set_state(surface, v, HOVERED, false);
    }
    if input
        .hover_target
        .borrow()
        .as_ref()
        .is_some_and(|v| holds(view, v))
    {
        input.hover_target.borrow_mut().take();
    }
    let link_left = input
        .link_hovered
        .borrow()
        .as_ref()
        .is_some_and(|(v, _)| holds(view, v));
    if link_left {
        input.link_hovered.borrow_mut().take();
    }
    if input.last.get().is_some_and(|(w, _, _)| w == view.id()) {
        input.last.set(None);
        input.last_key.set(Key::Mouse);
        input.last_pen.set(None);
    }
    focused
}

/// Whether node `id` is `root` or a mounted descendant of `root`.
fn id_inside(surface: &Surface, root: &NshView, id: NodeId) -> bool {
    id == root.id() || surface.view(id).is_some_and(|target| holds(root, &target))
}

/// Cancels a removed view's transform gesture without starting a zoom spring on
/// a removed scroll view, clamping any rubber-banded zoom back within limits.
fn abort_removed_transform(surface: &Rc<Surface>, transform: &Transform) {
    if transform.zoom {
        crate::scroll::cancel_input(surface, &transform.view);
    } else {
        transform_end(surface, transform);
    }
}

/// A text view's inline content changed: cancel any active press or link hover
/// whose inline span `NodeId` is no longer present.
pub(crate) fn text_changed(surface: &Rc<Surface>, view: &NshView) {
    let input = &surface.input;
    let link_still_pressable = |node: NodeId| {
        view.state().text.as_ref().is_some_and(|t| {
            t.text
                .links
                .iter()
                .any(|link| link.node == node && has_press(link.events))
        })
    };
    if !input.pointers.borrow().is_empty() {
        let keys: Vec<_> = input
            .pointers
            .borrow()
            .iter()
            .filter(|p| {
                p.press.as_ref().is_some_and(|press| {
                    press.view == *view
                        && press.node != view.id()
                        && !link_still_pressable(press.node)
                })
            })
            .map(|p| p.key)
            .collect();
        for key in keys {
            let Some(mut p) = take(surface, key) else {
                continue;
            };
            cancel_press(surface, &mut p);
            // The text view itself is still mounted and the pointer is still
            // down (e.g. a second finger may still start a two-finger pinch).
            put(surface, p);
        }
    }
    let link_gone = input
        .link_hovered
        .borrow()
        .as_ref()
        .is_some_and(|(v, link)| {
            v == view
                && !view
                    .state()
                    .text
                    .as_ref()
                    .is_some_and(|t| t.text.links.iter().any(|cur| cur.node == link.node))
        });
    if link_gone {
        input.link_hovered.borrow_mut().take();
    }
}

/// Cancels or reparents active pointer and gesture captures targeting a
/// removed subtree before its node ids can be reused.
fn clear_removed_captures(surface: &Rc<Surface>, view: &NshView) {
    let input = &surface.input;
    let inside = |candidate: &NshView| holds(view, candidate);
    input.aux_clicks.borrow_mut().cancel_removed(&inside);
    let item_inside = |item: &Item| {
        inside(item.view()) || matches!(item, Item::Area(_, target) if inside(target))
    };
    let removed_id = view.id();

    // Break a two-finger gesture whose owner is being removed once up front,
    // releasing both fingers to `Mode::Free` so each finger's own target/path
    // is evaluated independently of `pointers` iteration order.
    let removed_two = {
        let mut two = input.two.borrow_mut();
        if two.as_ref().is_some_and(|t| inside(&t.transform.view)) {
            two.take()
        } else {
            None
        }
    };
    if let Some(two) = removed_two {
        for p in input.pointers.borrow_mut().iter_mut() {
            if two.keys.contains(&p.key) {
                p.mode = Mode::Free;
            }
        }
        abort_removed_transform(surface, &two.transform);
    }

    if !input.pointers.borrow().is_empty() {
        let keys: Vec<_> = input
            .pointers
            .borrow()
            .iter()
            .filter(|p| {
                inside(&p.target)
                    || p.press.as_ref().is_some_and(|press| {
                        inside(&press.view)
                            || press
                                .long_node
                                .is_some_and(|long_id| id_inside(surface, view, long_id))
                    })
                    || p.item.as_ref().is_some_and(item_inside)
                    || p.candidates.iter().any(|(v, _)| inside(v))
                    || p.pressed.iter().any(&inside)
                    || p.pinch.as_ref().is_some_and(inside)
                    || (p.reporting && p.path.contains(&removed_id))
                    || match &p.mode {
                        Mode::Pan(v) | Mode::Scroll(v, _) | Mode::Thumb(v, _) => inside(v),
                        Mode::TwoFinger | Mode::Idle | Mode::Free => false,
                    }
            })
            .map(|p| p.key)
            .collect();

        for key in keys {
            let Some(mut p) = take(surface, key) else {
                continue;
            };
            let mode_removed = match &p.mode {
                Mode::Pan(v) | Mode::Scroll(v, _) | Mode::Thumb(v, _) => inside(v),
                Mode::TwoFinger | Mode::Idle | Mode::Free => false,
            };
            if mode_removed {
                // `removed` runs while the mounter applies a batch: end Pan
                // without `write_animations()` (which re-borrows the mounter)
                // and cancel Scroll/Thumb via `scroll::cancel_input` so
                // unloading a pulled list never fires `Refresh` or starts a
                // glide while clamping rubber-banded state back to limits.
                match std::mem::replace(&mut p.mode, Mode::Free) {
                    Mode::Pan(pan_view) => pan_end(surface, &pan_view, &p, false, false),
                    Mode::Scroll(scroll_view, _) | Mode::Thumb(scroll_view, _) => {
                        crate::scroll::cancel_input(surface, &scroll_view);
                    }
                    Mode::TwoFinger | Mode::Idle | Mode::Free => {}
                }
                finish(surface, p, true);
                continue;
            }
            let target_removed = inside(&p.target);
            if p.reporting && (target_removed || p.path.contains(&removed_id)) {
                report(surface, TouchPhase::Cancel, &p, None);
                p.reporting = false;
                p.path.clear();
            }
            if p.press.as_ref().is_some_and(|press| inside(&press.view)) {
                cancel_press(surface, &mut p);
            } else if let Some(press) = &mut p.press
                && press
                    .long_node
                    .is_some_and(|long_id| id_inside(surface, view, long_id))
            {
                press.long_node = None;
                press.events.set(EventKind::LongPress, false);
            }
            if p.item.as_ref().is_some_and(item_inside)
                && let Some(item) = p.item.take()
            {
                item.send(
                    surface,
                    PointerKind::Cancel,
                    (p.x, p.y),
                    0,
                    p.modifiers,
                    p.key,
                    p.button,
                );
            }
            let mut released = Vec::new();
            p.pressed.retain(|v| {
                if inside(v) {
                    released.push(v.clone());
                    false
                } else {
                    true
                }
            });
            for v in &released {
                set_state(surface, v, PRESSED, false);
            }
            let before = p.candidates.len();
            p.candidates.retain(|(v, _)| !inside(v));
            if p.candidates.len() != before || target_removed {
                p.gate = None;
            }
            if p.pinch.as_ref().is_some_and(inside) {
                p.pinch = None;
            }
            let active_owner = match &p.mode {
                Mode::Pan(v) | Mode::Scroll(v, _) | Mode::Thumb(v, _) => Some(v.clone()),
                Mode::TwoFinger => input
                    .two
                    .borrow()
                    .as_ref()
                    .map(|two| two.transform.view.clone()),
                Mode::Idle | Mode::Free => None,
            };
            let live_owner = active_owner
                .or_else(|| p.press.as_ref().map(|press| press.view.clone()))
                .or_else(|| p.item.as_ref().map(|item| item.view().clone()))
                .or_else(|| p.candidates.first().map(|(v, _)| v.clone()))
                .or_else(|| p.pressed.first().cloned())
                .or_else(|| p.pinch.clone())
                .or_else(|| p.reporting.then(|| p.target.clone()));
            if let Some(owner) = live_owner {
                if target_removed {
                    p.target = owner;
                }
                put(surface, p);
            }
        }
    }

    if !input.raw.borrow().is_empty() {
        let raw_keys: Vec<_> = input
            .raw
            .borrow()
            .iter()
            .filter(|(_, item, _)| item_inside(item))
            .map(|(key, _, _)| *key)
            .collect();
        let at =
            last_in(surface, crate::app_window::window_of(surface, view)).unwrap_or((0.0, 0.0));
        for key in raw_keys {
            let (pointer, touch, pen) = key.meta();
            raw_pointer(
                surface,
                key,
                &PointerEvent {
                    kind: PointerKind::Cancel,
                    x: at.0,
                    y: at.1,
                    button: 0,
                    buttons: input.mouse_buttons.get(),
                    pointer,
                    touch,
                    pen,
                    time: surface.clock(),
                    modifiers: Modifiers::default(),
                    clicks: 0,
                },
            );
        }
    }
    let zoom = {
        let mut zoom = input.zoom.borrow_mut();
        if zoom.as_ref().is_some_and(|(t, _)| inside(&t.view)) {
            zoom.take()
        } else {
            None
        }
    };
    if let Some((transform, _)) = zoom {
        abort_removed_transform(surface, &transform);
    }
    let wheel = {
        let mut wheel = input.wheel.borrow_mut();
        if wheel.as_ref().is_some_and(|w| inside(&w.view)) {
            wheel.take()
        } else {
            None
        }
    };
    if let Some(wheel) = wheel {
        crate::scroll::cancel_input(surface, &wheel.view);
        // One that stays shown ends its scroll as when the fingers lift.
        match wheel.cross.joined() {
            Some(across) if inside(across) => crate::scroll::cancel_input(surface, across),
            Some(across) => crate::scroll::wheel_settle(surface, across),
            None => {}
        }
    }
    let across = {
        let mut wheel = input.wheel.borrow_mut();
        wheel.as_mut().and_then(|w| w.cross.leave(inside))
    };
    if let Some(across) = across {
        crate::scroll::cancel_input(surface, &across);
    }
    if input
        .latch
        .borrow()
        .as_ref()
        .is_some_and(|(v, _, _)| inside(v))
    {
        input.latch.borrow_mut().take();
    }
    if input.wheel_listener.borrow().taker().is_some_and(inside) {
        input.wheel_listener.borrow_mut().clear();
    }
    if input.hover_item.borrow().as_ref().is_some_and(item_inside) {
        let at =
            last_in(surface, crate::app_window::window_of(surface, view)).unwrap_or((0.0, 0.0));
        set_hover_item(surface, None, Key::Mouse, at, Modifiers::default(), true);
    }
}

/// Whether `inner` is `outer` or inside it.
pub(crate) fn holds(outer: &NshView, inner: &NshView) -> bool {
    let mut v = Some(inner.clone());
    while let Some(current) = v {
        if &current == outer {
            return true;
        }
        v = current.parent_view();
    }
    false
}

/// Sets (or clears) interaction state `bit` of `view` (pressed, hovered,
/// focused), reporting it when tracked and changed.
pub(crate) fn set_state(surface: &Surface, view: &NshView, bit: u16, on: bool) {
    let (id, next) = {
        let mut s = view.state_mut();
        let Some(next) = input::next_states(s.tracked, s.states, bit, on) else {
            return;
        };
        s.states = next;
        (s.id, next)
    };
    surface.control(|c| c.set_states(id, next));
}

/// `Gestures`.
pub(crate) fn gestures(surface: &Rc<Surface>, view: &NshView, values: GestureValues) {
    let id = view.state().id;
    let mut gestures = surface.input.gestures.borrow_mut();
    if values.is_empty() {
        gestures.remove(&id);
    } else {
        // Entries of views that were removed would keep them alive.
        gestures.retain(|_, (v, _)| v.attached());
        gestures.insert(id, (view.clone(), values));
    }
}

/// The view's events changed.
pub(crate) fn events_changed(surface: &Rc<Surface>, view: &NshView) {
    // Press listeners and the cursor are read when a pointer goes down or
    // the window asks for the cursor (`WM_SETCURSOR`, on every move);
    // hover handlers have the view hovered (from the next move).
    update_hover_tracking(surface, view);
}

/// The view's props changed.
pub(crate) fn props_changed(surface: &Rc<Surface>, view: &NshView) {
    // `pointerEvents`, `hitSlop` and `delayLongPress` are
    // read from the state when a pointer goes down.
    let marks = {
        let p = &view.state().props;
        p.window_drag == Some(true) || p.window_control.is_some() || p.window_resize.is_some()
    };
    let mut parts = surface.input.window_parts.borrow_mut();
    if marks {
        parts.insert(view.id());
    } else {
        parts.remove(&view.id());
    }
}

/// The view's style changed.
pub(crate) fn style_changed(_view: &NshView) {
    // Cursor changes are coalesced by the mounter until the batch ends.
}

/// A view's `cursor` changed: it shows once the batch is applied, without
/// waiting for the mouse to move.
pub(crate) fn cursor_changed(surface: &Surface) {
    surface.input.cursor_changed.set(true);
}

/// A batch was applied.
pub(crate) fn batch_applied(surface: &Rc<Surface>) {
    if surface.input.hover_dirty.take()
        && let Some((root, x, y)) = surface.input.last.get()
    {
        let button = pressed_button(surface.input.mouse_buttons.get());
        let key = surface.input.last_key.get();
        let pen = surface.input.last_pen.get();
        if root == ROOT_ID {
            hover(surface, key, x, y, Modifiers::default(), button, pen);
        } else if let Some(_root) = crate::app_window::enter(surface, root) {
            hover(surface, key, x, y, Modifiers::default(), button, pen);
        }
    }
    if surface.input.cursor_changed.take() {
        crate::window::refresh_cursor(surface);
    }
    crate::keyboard::release_hidden_focus(surface);
}

/// `SetJsResponder` / `ClearJsResponder`. Runs while the mounter applies a
/// batch: it must not write animations (that borrows the mounter).
/// `responder` is the view of the responder that took the touches.
pub(crate) fn command(surface: &Rc<Surface>, responder: Option<&NshView>, command: &Command) {
    match command {
        Command::SetJsResponder { block } => {
            surface.input.js_block.set(*block);
            let mut pointers = std::mem::take(&mut *surface.input.pointers.borrow_mut());
            if *block {
                surface.input.hover_dirty.set(false);
                let at = pointers
                    .iter()
                    .find(|p| p.key == Key::Mouse)
                    .or_else(|| pointers.first())
                    .map(|p| (p.x, p.y))
                    .or_else(|| surface.input.last.get().map(|(_, x, y)| (x, y)))
                    .unwrap_or((0.0, 0.0));
                let last_key = surface.input.last_key.get();
                let last_pen = surface.input.last_pen.get();
                if !surface.input.hovered.borrow().is_empty() {
                    set_hovered(
                        surface,
                        Vec::new(),
                        at,
                        Modifiers::default(),
                        None,
                        last_pen,
                    );
                }
                if surface.input.link_hovered.borrow().is_some() {
                    hover_link(
                        surface,
                        None,
                        at,
                        Modifiers::default(),
                        None,
                        last_pen,
                        false,
                    );
                }
                if surface.input.hover_item.borrow().is_some() {
                    set_hover_item(surface, None, last_key, at, Modifiers::default(), false);
                }
            }
            for p in &mut pointers {
                // A responder inside the view the press selects in (a scroll
                // bar's thumb or track over a `TextView`, a slider in a
                // selectable view) took the drag: it drags that control and
                // selects no text. The grant comes from the core thread, so
                // a selection the first moves started goes again here.
                if let Some(item @ (Item::Text(_) | Item::Area(..))) = &p.item
                    && responder.is_some_and(|r| holds(item.view(), r))
                {
                    let item = item.clone();
                    item.send(
                        surface,
                        PointerKind::Cancel,
                        (p.x, p.y),
                        1,
                        p.modifiers,
                        p.key,
                        p.button,
                    );
                    crate::selectable_view::clear();
                    crate::text::clear_selected();
                    p.item = None;
                }
                // Granted on a move: the JS gesture takes over from the native
                // press (a grant when the finger lands leaves inner presses be,
                // as they would have won the negotiation in React Native).
                if p.moved {
                    cancel_press(surface, p);
                    release_pressed(surface, p);
                }
                if *block && let Mode::Pan(view) = &p.mode {
                    let view = view.clone();
                    pan_end(surface, &view, p, false, false);
                    p.mode = Mode::Free;
                }
            }
            let mut current = surface.input.pointers.borrow_mut();
            pointers.append(&mut current);
            *current = pointers;
        }
        Command::ClearJsResponder if surface.input.js_block.replace(false) => {
            surface.input.cursor_changed.set(true);
            surface.input.hover_dirty.set(true);
        }
        _ => {}
    }
}

// --- Cursors ------------------------------------------------------------------------

/// The cursor of a CSS `cursor` value, `None` to inherit the parent's.
pub(crate) fn css_cursor(cursor: nsh_core::Cursor) -> Option<Cursor> {
    use nsh_core::Cursor as C;
    Some(match cursor {
        C::Auto => return None,
        C::Default => Cursor::Arrow,
        C::Pointer => Cursor::Hand,
        C::Text => Cursor::Text,
        C::VerticalText => Cursor::VerticalText,
        C::Wait => Cursor::Wait,
        C::Progress => Cursor::Progress,
        C::Help => Cursor::Help,
        C::Crosshair => Cursor::Crosshair,
        C::Move => Cursor::Move,
        // Windows has no grab cursors: the hand offers to take, the four
        // arrows show it is being moved.
        C::Grab => Cursor::Hand,
        C::Grabbing => Cursor::Move,
        C::NotAllowed => Cursor::NotAllowed,
        // Nor zoom cursors.
        C::ZoomIn | C::ZoomOut => Cursor::Crosshair,
        // Nor single-arrow or barred resize cursors: each resize cursor
        // shows its axis's double arrow.
        C::ColResize | C::EwResize | C::EResize | C::WResize => Cursor::ResizeEw,
        C::RowResize | C::NsResize | C::NResize | C::SResize => Cursor::ResizeNs,
        C::NwseResize | C::NwResize | C::SeResize => Cursor::ResizeNwse,
        C::NeswResize | C::NeResize | C::SwResize => Cursor::ResizeNesw,
        C::None => Cursor::Hidden,
    })
}

/// A view's own cursor: its style's, the I-beam over text fields and
/// selectable text (a press target keeps the hand), or `None`.
fn view_cursor(s: &ViewState) -> Option<Cursor> {
    css_cursor(s.style.cursor).or_else(|| {
        (s.kind == ViewKind::Input || crate::text::selectable(s)).then_some(Cursor::Text)
    })
}

/// Whether `(x, y)` (root coordinates) is on a pressable link span of text
/// view `view` that sets no cursor of its own: the pointer there wins over
/// the I-beam of selectable text and the arrow of plain text, as on the
/// other desktops (#759).
fn over_link(view: &NshView, x: f32, y: f32) -> bool {
    {
        let s = view.state();
        if css_cursor(s.style.cursor).is_some()
            || s.text.as_ref().is_none_or(|t| t.text.links.is_empty())
        {
            return false;
        }
    }
    let (lx, ly) = local(view, x, y);
    let s = view.state();
    let Some(text) = s.text.as_ref() else {
        return false;
    };
    crate::text::char_at(&s, lx, ly)
        .and_then(|i| text.text.link_at(i))
        .is_some_and(|link| has_press(link.events))
}

/// The cursor over `(x, y)` (root coordinates): the hosted item's there,
/// else the innermost view's that has one.
pub(crate) fn cursor(surface: &Rc<Surface>, x: f32, y: f32) -> Cursor {
    // A scroll bar is the window's chrome, not the content's: dragging its
    // thumb shows an arrow wherever the pointer goes.
    if surface
        .input
        .pointers
        .borrow()
        .iter()
        .any(|p| !p.touch && matches!(p.mode, Mode::Thumb(..)))
    {
        return Cursor::Arrow;
    }
    let Some(hit) = pick(&surface.input_root(), x, y, true) else {
        return Cursor::Arrow;
    };
    // Over a thumb the mouse would grab, an arrow too (as a press there
    // drags the thumb, see `down`), whatever the content's cursor is.
    if hit.item.is_none()
        && chain(&hit.view).iter().any(|v| {
            let (lx, ly) = local(v, x, y);
            crate::scroll::grabs_thumb(v, lx, ly)
        })
    {
        return Cursor::Arrow;
    }
    if let Some(native) = &hit.item {
        let (lx, ly) = local(&hit.view, x, y);
        if let Some(c) = native
            .item
            .cursor(lx - native.rect.origin.x.0, ly - native.rect.origin.y.0)
        {
            return c;
        }
    }
    if over_link(&hit.view, x, y) {
        return Cursor::Hand;
    }
    let mut view = Some(hit.view);
    while let Some(v) = view {
        if let Some(c) = view_cursor(&v.state()) {
            return c;
        }
        if crate::selectable_view::is_area_text(&v) {
            return Cursor::Text;
        }
        view = v.parent_view();
    }
    Cursor::Arrow
}

/// What a view of the app's marks as part of its window's frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowPart {
    /// `windowResize`: an edge or corner that resizes the window.
    Resize(nsh_core::desktop::ResizeEdge),
    /// `windowControl`: a button that minimizes, maximizes or closes it.
    Control(nsh_core::desktop::WindowControl),
    /// `windowDrag`: pressing it moves the window.
    Drag,
}

/// What pressing `(x, y)` (the input root's coordinates) does to the
/// window: the nearest view marked `windowResize`, `windowControl` or
/// `windowDrag` says so (`windowDrag: false` stops the search), unless a
/// text field, a hosted item (editors, web views) or a view with press or
/// touch handlers is nearer.
pub(crate) fn window_part(surface: &Surface, x: f32, y: f32) -> Option<WindowPart> {
    window_part_at(surface, x, y).map(|(_, part)| part)
}

/// The innermost view at `(x, y)` (the input root's coordinates) when
/// pressing there drags the window ([`WindowPart::Drag`]).
pub(crate) fn drag_view(surface: &Surface, x: f32, y: f32) -> Option<NshView> {
    let (view, part) = window_part_at(surface, x, y)?;
    (part == WindowPart::Drag).then_some(view)
}

fn window_part_at(surface: &Surface, x: f32, y: f32) -> Option<(NshView, WindowPart)> {
    // No view marks a part of the frame: nothing to find, and no hit test
    // (`WM_NCHITTEST` asks on every mouse move).
    if surface.input.window_parts.borrow().is_empty() {
        return None;
    }
    let hit = pick(&surface.input_root(), x, y, true)?;
    if hit.item.is_some() {
        return None;
    }
    let mut view = Some(hit.view.clone());
    while let Some(v) = view {
        {
            let s = v.state();
            if let Some(edge) = s.props.window_resize {
                return Some((hit.view, WindowPart::Resize(edge)));
            }
            if let Some(control) = s.props.window_control {
                return Some((hit.view, WindowPart::Control(control)));
            }
            if let Some(drag) = s.props.window_drag {
                return drag.then_some((hit.view, WindowPart::Drag));
            }
            if s.kind == ViewKind::Input
                || has_press(s.events)
                || s.events.contains(EventKind::Touch)
            {
                return None;
            }
        }
        view = v.parent_view();
    }
    None
}

/// The selectable area whose text gives the app its context menu: a
/// listener on the area or between it and the text replaces the native
/// edit menu. A listener outside the area leaves that menu alone.
fn menu_area(view: &NshView) -> Option<NshView> {
    let area = crate::selectable_view::area_of(view)?;
    let mut at = Some(view.clone());
    while let Some(view) = at {
        if view.state().kind == ViewKind::Input {
            return None;
        }
        if view.state().events.contains(EventKind::ContextMenu) {
            return Some(area);
        }
        if view == area {
            break;
        }
        at = view.parent_view();
    }
    None
}

pub(crate) fn show_context_menu_span(
    surface: &Rc<Surface>,
    view: &NshView,
    node: Option<NodeId>,
    range: std::ops::Range<u32>,
) -> bool {
    if let Some(link_node) = node {
        let rtl = surface.mounter.try_borrow().is_ok_and(|m| m.rtl);
        let anchor = {
            let s = view.state();
            let listens = s.text.as_ref().is_some_and(|t| {
                t.text
                    .links
                    .iter()
                    .any(|l| l.node == link_node && l.events.contains(EventKind::ContextMenu))
            });
            listens.then(|| {
                crate::text::range_bounds(&s, range.start, range.end).map_or_else(
                    || nsh_core::input::context_menu_anchor(s.frame.size, rtl),
                    |b| {
                        let x = if rtl {
                            b.origin.x + b.size.width
                        } else {
                            b.origin.x
                        };
                        point(x, b.origin.y + b.size.height)
                    },
                )
            })
        };
        if let Some(position) = anchor {
            surface.chrome.context_area.replace(menu_area(view));
            let (page_x, page_y) = view
                .to_root()
                .and_then(|m| m.map(position.x.0, position.y.0))
                .unwrap_or((position.x.0, position.y.0));
            let event = nsh_core::ContextMenuEvent::new(
                position,
                point(Points(page_x), Points(page_y)),
                Default::default(),
                None,
            );
            surface.event(
                link_node,
                EventKind::ContextMenu,
                EventPayload::ContextMenu(event),
            );
            return true;
        }
    }
    show_context_menu(surface, view)
}

/// A context menu asked for on `view` without a pointer (UI Automation's
/// `ShowContextMenu`): the view, or the nearest around it that listens to
/// `onContextMenu`, hears it with no pointer at its bottom-start corner
/// ([`nsh_core::input::context_menu_anchor`]), unless a text field or
/// selectable text is nearer (selectable text whose selectable view
/// listens excepted: [`menu_area`]). True when a view
/// heard it.
pub(crate) fn show_context_menu(surface: &Rc<Surface>, view: &NshView) -> bool {
    surface.chrome.context_area.take();
    let menu_area = menu_area(view);
    let app_menu = menu_area.is_some();
    let rtl = surface.mounter.try_borrow().is_ok_and(|m| m.rtl);
    let mut at = Some(view.clone());
    while let Some(v) = at {
        let (id, listens, field, selectable, size) = {
            let s = v.state();
            (
                s.id,
                s.events.contains(EventKind::ContextMenu),
                s.kind == ViewKind::Input,
                crate::text::selectable(&s) || s.props.selectable_view,
                s.frame.size,
            )
        };
        let stop = field || (selectable && !app_menu);
        if listens {
            surface.chrome.context_area.replace(menu_area);
            let position = nsh_core::input::context_menu_anchor(size, rtl);
            let (page_x, page_y) = v
                .to_root()
                .and_then(|m| m.map(position.x.0, position.y.0))
                .unwrap_or((position.x.0, position.y.0));
            let event = nsh_core::ContextMenuEvent::new(
                position,
                point(Points(page_x), Points(page_y)),
                Default::default(),
                None,
            );
            surface.event(id, EventKind::ContextMenu, EventPayload::ContextMenu(event));
            return true;
        }
        if stop {
            return false;
        }
        at = v.parent_view();
    }
    false
}

/// A secondary click at `(x, y)` (root coordinates): the nearest view
/// around the one under it that listens to `onContextMenu` hears it,
/// unless a text field or selectable text is nearer: that shows its edit
/// menu, but where its selectable view, or a view between them, listens
/// ([`nsh_core::input::context_menu_target`], as on Linux and macOS; the
/// listener's menu acts on that view's selection: [`menu_area`]).
/// Returns `true` when a view or edit menu handled the click.
pub(crate) fn context_menu(surface: &Rc<Surface>, x: f32, y: f32, modifiers: Modifiers) -> bool {
    context_menu_for(surface, x, y, modifiers, nsh_core::PointerType::Mouse)
}

fn context_menu_for(
    surface: &Rc<Surface>,
    x: f32,
    y: f32,
    modifiers: Modifiers,
    pointer_type: nsh_core::PointerType,
) -> bool {
    if crate::system::context_menu(surface, x, y) {
        return true;
    }
    let Some(hit) = pick(&surface.input_root(), x, y, true) else {
        return false;
    };
    surface.chrome.context_area.take();
    let mut views = Vec::new();
    let mut at = Some(hit.view);
    while let Some(v) = at {
        at = v.parent_view();
        views.push(v);
    }
    let hops: Vec<_> = views
        .iter()
        .map(|v| {
            let s = v.state();
            nsh_core::input::ContextMenuHop {
                listens: s.events.contains(EventKind::ContextMenu),
                field: s.kind == ViewKind::Input,
                selectable_text: crate::text::selectable(&s),
                selectable_view: s.props.selectable_view,
                press_outside: s.events.contains(EventKind::PressOutside),
            }
        })
        .collect();
    let target = nsh_core::input::context_menu_target(&hops);
    if hit.item.is_none() && !matches!(target, Some(nsh_core::input::ContextMenuTarget::Dismiss(_)))
    {
        let has_links = views[0]
            .state()
            .text
            .as_ref()
            .is_some_and(|text| !text.text.links.is_empty());
        if has_links {
            let (lx, ly) = local(&views[0], x, y);
            let span = {
                let state = views[0].state();
                crate::text::char_at(&state, lx, ly).and_then(|at| {
                    state
                        .text
                        .as_ref()
                        .and_then(|text| nsh_core::input::context_menu_link(&text.text.links, at))
                })
            };
            if let Some(link) = span {
                surface.chrome.context_area.replace(menu_area(&views[0]));
                let event = nsh_core::ContextMenuEvent::new(
                    point(Points(lx), Points(ly)),
                    point(Points(x), Points(y)),
                    modifiers.core(),
                    Some(pointer_type),
                );
                surface.event(
                    link.node,
                    EventKind::ContextMenu,
                    EventPayload::ContextMenu(event),
                );
                return true;
            }
        }
    }
    match target {
        Some(nsh_core::input::ContextMenuTarget::Listener(i)) => {
            let v = &views[i];
            surface.chrome.context_area.replace(menu_area(&views[0]));
            let (location_x, location_y) = local(v, x, y);
            let event = nsh_core::ContextMenuEvent::new(
                point(Points(location_x), Points(location_y)),
                point(Points(x), Points(y)),
                modifiers.core(),
                Some(pointer_type),
            );
            let id = v.state().id;
            surface.event(id, EventKind::ContextMenu, EventPayload::ContextMenu(event));
            true
        }
        Some(nsh_core::input::ContextMenuTarget::Dismiss(i)) => {
            // Outside the open overlays: it only closes them.
            let at = point(Points(x), Points(y));
            let event =
                nsh_core::ContextMenuEvent::new(at, at, modifiers.core(), Some(pointer_type));
            let id = views[i].state().id;
            surface.event(id, EventKind::ContextMenu, EventPayload::ContextMenu(event));
            true
        }
        Some(nsh_core::input::ContextMenuTarget::Field(i)) => {
            crate::text_input::context_menu(surface, &views[i], None);
            true
        }
        Some(nsh_core::input::ContextMenuTarget::EditMenu(i)) => {
            // Text in a selectable view has the area's menu.
            let v = &views[i];
            match crate::selectable_view::area_of(v) {
                Some(area) => crate::selectable_view::context_menu(surface, &area),
                None => crate::text::context_menu(surface, v),
            }
            true
        }
        None => false,
    }
}

// --- Events from the window ---------------------------------------------------------

/// A pointer event from the window.
pub(crate) fn pointer(surface: &Rc<Surface>, event: PointerEvent) {
    if surface.input_paused.get() {
        return;
    }
    // Before the press acts: the focus it moves does not show
    // (`focus-visible:`).
    if event.kind == PointerKind::Down {
        surface.chrome.context_area.take();
        surface.control(|c| c.set_input_modality(InputModality::Pointer));
        if let Some(owner) = crate::text_input::focused_view(surface)
            && crate::app_window::window_of(surface, &owner) != surface.input_root().id()
        {
            crate::text_input::blur_all(surface);
        }
    }
    let key = if event.pen {
        Key::Pen(event.pointer)
    } else if event.touch {
        Key::Touch(event.pointer)
    } else {
        Key::Mouse
    };
    let hovers = !matches!(key, Key::Touch(_));
    let pen = event.pen.then(|| pen_pointer(event.pointer, event.kind));
    let root = surface.input_root();
    let root_id = root.id();
    let hover_move = hovers && event.kind == PointerKind::Move;
    let button = pressed_button(event.buttons);
    let same_root = surface
        .input
        .last
        .get()
        .is_some_and(|(w, _, _)| w == root_id);
    if hovers
        && match event.kind {
            PointerKind::Leave => same_root,
            PointerKind::Cancel => surface.input.last.get().is_none() || same_root,
            _ => true,
        }
    {
        surface.input.mouse_buttons.set(event.buttons);
        if !matches!(event.kind, PointerKind::Leave | PointerKind::Cancel) {
            surface.input.last_key.set(key);
            surface.input.last_pen.set(pen);
        }
    }
    if raw_pointer(surface, key, &event) {
        if event.kind == PointerKind::Cancel {
            surface
                .input
                .aux_clicks
                .borrow_mut()
                .cancel_pointer(&root_id, &key);
            if event.pen {
                leave(surface, &root, event.x, event.y, event.modifiers, pen);
            }
        } else if event.kind == PointerKind::Down
            && let Some(aux) =
                released_button(event.button).and_then(AuxClickButton::from_mouse_button)
        {
            surface
                .input
                .aux_clicks
                .borrow_mut()
                .cancel_button(&root_id, &key, aux);
        }
        // A captured drag still moves over the views around it.
        if hover_move {
            surface.input.aux_clicks.borrow_mut().move_pointer(
                &root_id,
                &key,
                point(Points(event.x), Points(event.y)),
            );
            mouse_moved(surface, event.x, event.y, event.modifiers, button, pen);
        }
        return;
    }
    let (x, y) = (event.x, event.y);
    let time = event.time * 1000.0;
    match event.kind {
        PointerKind::Down => {
            if hovers && event.button == 1 {
                surface.input.last.set(Some((root_id, x, y)));
                let pointer_type = if event.pen {
                    nsh_core::PointerType::Pen
                } else {
                    nsh_core::PointerType::Mouse
                };
                if !context_menu_for(surface, x, y, event.modifiers, pointer_type) {
                    aux_click_down(surface, key, x, y, AuxClickButton::Right);
                } else {
                    surface.input.aux_clicks.borrow_mut().cancel_button(
                        &root_id,
                        &key,
                        AuxClickButton::Right,
                    );
                }
                return;
            }
            // Any press elsewhere clears a text selection, except on a
            // control, which may act on it.
            if !keeps_selection(surface, x, y, key != Key::Mouse) {
                crate::text::window_pressed(surface, x, y);
                crate::selectable_view::window_pressed(surface, x, y);
            }
            if hovers {
                surface.input.last.set(Some((root_id, x, y)));
                match event.button {
                    0 => {}
                    // The mouse's or stylus's back button goes back, as in browsers.
                    3 => {
                        if !crate::navigation::go_back(surface) {
                            aux_click_down(surface, key, x, y, AuxClickButton::Back);
                        } else {
                            surface.input.aux_clicks.borrow_mut().cancel_button(
                                &root_id,
                                &key,
                                AuxClickButton::Back,
                            );
                        }
                        return;
                    }
                    other => {
                        if let Some(aux) =
                            released_button(other).and_then(AuxClickButton::from_mouse_button)
                        {
                            aux_click_down(surface, key, x, y, aux);
                        }
                        return;
                    }
                }
            }
            down(
                surface,
                key,
                event.button,
                x,
                y,
                time,
                event.clicks,
                event.modifiers,
            );
        }
        PointerKind::Move => {
            if hovers {
                surface.input.last.set(Some((root_id, x, y)));
                surface.input.aux_clicks.borrow_mut().move_pointer(
                    &root_id,
                    &key,
                    point(Points(x), Points(y)),
                );
                // The move that brings the pointer over a view enters it
                // first, as in the DOM.
                hover(surface, key, x, y, event.modifiers, button, pen);
                mouse_moved(surface, x, y, event.modifiers, button, pen);
            }
            motion(surface, key, x, y, time);
        }
        PointerKind::Up => {
            if hovers {
                surface.input.last.set(Some((root_id, x, y)));
                if let Some(released) = released_button(event.button) {
                    mouse_up(surface, x, y, event.modifiers, released, pen);
                    if let Some(aux) = AuxClickButton::from_mouse_button(released) {
                        aux_click_up(surface, key, x, y, event.modifiers, aux);
                    }
                }
                if event.button != 0 {
                    return;
                }
            }
            let released = up(surface, key, Some((x, y)), time, false);
            if hovers {
                hover_in(
                    surface,
                    &surface.input_root(),
                    Some(key),
                    x,
                    y,
                    event.modifiers,
                    button,
                    pen,
                    HoverMode::Release(released),
                );
                crate::window::refresh_cursor(surface);
            }
        }
        // Where a cancel happens means nothing: the pointer stays where it
        // last was. A pen losing capture (`WM_POINTERCAPTURECHANGED`) may
        // never see a matching `WM_POINTERLEAVE`, so its hover clears here.
        PointerKind::Cancel => {
            surface
                .input
                .aux_clicks
                .borrow_mut()
                .cancel_pointer(&root_id, &key);
            up(surface, key, None, time, true);
            if event.pen {
                leave(surface, &root, x, y, event.modifiers, pen);
            }
        }
        PointerKind::Leave => {
            leave(surface, &root, x, y, event.modifiers, pen);
        }
    }
}

/// Clears hover, link hover, hosted-item hover and the remembered pointer
/// position for `root` when the mouse or pen leaves it, a pen loses capture,
/// or its window deactivates or hides.
fn leave(
    surface: &Rc<Surface>,
    root: &NshView,
    x: f32,
    y: f32,
    modifiers: Modifiers,
    pen: Option<PenPointer>,
) {
    clear_root_pointer(surface, root, (x, y), modifiers, pen);
}

#[cfg(test)]
thread_local! {
    pub(crate) static NATIVE_PRESSES: RefCell<Vec<(NodeId, f32, f32)>> = const { RefCell::new(Vec::new()) };
}

/// Native content took the press. Overlays outside its path still hear
/// it, without picking or dispatching the press a second time.
pub(crate) fn press_on_native(surface: &Surface, id: NodeId, x: f32, y: f32) {
    #[cfg(test)]
    NATIVE_PRESSES.with_borrow_mut(|log| log.push((id, x, y)));
    surface.control(|c| c.press_on_native(id, point(Points(x), Points(y))));
}

/// Gives `event` to the raw item its pointer went down on, or
/// the one it goes down on: every button, moves and the release, as they
/// come. False when no raw item takes it (moves of the mouse over one
/// reach it as hover moves, [`set_hover_item`]).
fn raw_pointer(surface: &Rc<Surface>, key: Key, event: &PointerEvent) -> bool {
    let input = &surface.input;
    let (x, y) = (event.x, event.y);
    let captured = input
        .raw
        .borrow()
        .iter()
        .find(|(k, _, _)| *k == key)
        .map(|(_, item, buttons)| (item.clone(), *buttons));
    let (item, buttons) = match captured {
        Some((item, buttons)) => {
            if event.kind == PointerKind::Leave && !holds(&surface.input_root(), item.view()) {
                return false;
            }
            (item, buttons)
        }
        None => {
            if event.kind != PointerKind::Down {
                return false;
            }
            let Some(hit) = pick(&surface.input_root(), x, y, true) else {
                return false;
            };
            if let Some(focused) = crate::keyboard::focused_in(surface, surface.input_root().id())
                && focused.kind() == ViewKind::PluginSurface
                && focused != hit.view
            {
                crate::keyboard::blur(surface, &focused);
            }
            match hit.item {
                Some(native)
                    if native.item.raw()
                        || (key == Key::Mouse
                            && !event.pen
                            && event.button != 0
                            && event.buttons & 1 == 0
                            && native.item.accepts_aux_buttons()) =>
                {
                    (Item::Hosted(hit.view, native), 0)
                }
                _ => return false,
            }
        }
    };
    let Item::Hosted(view, native) = &item else {
        return false;
    };
    let offer = buttons == 0 && !native.item.raw();
    let notify_press = || {
        // A press anywhere clears a text selection.
        crate::text::window_pressed(surface, x, y);
        crate::selectable_view::window_pressed(surface, x, y);
        press_on_native(surface, view.id(), x, y);
    };
    if !offer && event.kind == PointerKind::Down {
        notify_press();
    }
    let (lx, ly) = local(view, x, y);
    let handled = native.item.pointer(&ItemPointer {
        kind: event.kind,
        x: lx - native.rect.origin.x.0,
        y: ly - native.rect.origin.y.0,
        clicks: event.clicks,
        modifiers: event.modifiers,
        button: event.button,
        pointer: event.pointer,
        touch: event.touch,
        pen: event.pen,
    });
    if offer {
        if !handled {
            return false;
        }
        notify_press();
    }
    let bit = 1u8 << event.button.min(7);
    let held = match event.kind {
        PointerKind::Down => buttons | bit,
        PointerKind::Up => buttons & !bit,
        PointerKind::Leave if view.kind() == ViewKind::PluginSurface => buttons,
        PointerKind::Cancel | PointerKind::Leave => 0,
        PointerKind::Move => buttons,
    };
    let mut raw = input.raw.borrow_mut();
    raw.retain(|(k, _, _)| *k != key);
    if held != 0 {
        raw.push((key, item, held));
    }
    true
}

/// True when a press at `(x, y)` (root coordinates) goes to a raw item (a
/// web view), which takes the keyboard focus itself.
pub(crate) fn raw_at(surface: &Rc<Surface>, x: f32, y: f32) -> bool {
    pick(&surface.input_root(), x, y, true)
        .and_then(|hit| hit.item)
        .is_some_and(|n| n.item.raw())
}

/// Gives a wheel or touchpad scroll to the raw item (a web view) under the
/// pointer, or to an item the view under the pointer draws that wants it (a
/// native component that zooms), unless a scroll of nsh's scroll views is
/// going on (one scroll stays on its view, as in browsers). False when none
/// takes it.
fn raw_wheel(surface: &Rc<Surface>, event: &WheelEvent) -> bool {
    let input = &surface.input;
    let root = surface.input_root();
    let time = event.time * 1000.0;
    let horizontal = event.dx.abs() > event.dy.abs();
    if wheel_latched_in(input, &root, horizontal, time) {
        return false;
    }
    let Some(hit) = pick(&root, event.x, event.y, true) else {
        return false;
    };
    let (lx, ly) = local(&hit.view, event.x, event.y);
    if let Some(native) = hit.item.filter(|n| n.item.raw()) {
        return native.item.wheel(
            lx - native.rect.origin.x.0,
            ly - native.rect.origin.y.0,
            event,
        );
    }
    // Items that take no pointer (a native component draws in its view and
    // leaves presses to it) may still take the wheel; raw ones only under
    // the pointer, above. Cloned: an item's code may change the view.
    let natives = hit.view.state().natives.clone();
    natives.iter().filter(|n| !n.item.raw()).any(|n| {
        n.item
            .wheel(lx - n.rect.origin.x.0, ly - n.rect.origin.y.0, event)
    })
}

/// `onWheel` for a wheel from the window: the nearest view around the one
/// under the pointer that listens hears it ([`input::wheel_listener`]),
/// in lines of 16 points for notches (`WM_MOUSEWHEEL`'s default), in
/// points for precise deltas, and one scroll stays where it went
/// ([`WheelLatch`]: a view that took it keeps it while it keeps coming; a
/// scroll going on in a scroll view is only observed). Returns whether
/// that view takes the wheel, so nothing scrolls or zooms natively.
fn wheel_event(surface: &Rc<Surface>, event: &WheelEvent) -> bool {
    let (x, y) = (event.x, event.y);
    if event.dx == 0.0 && event.dy == 0.0 {
        return false;
    }
    let input = &surface.input;
    let time = event.time * 1000.0;
    // The axis the scroll views take it on: Shift turns a mouse's vertical
    // notches horizontal (`wheel`), and the latch is kept on that axis.
    let horizontal = if !event.precise && event.dx == 0.0 && event.modifiers.shift {
        true
    } else {
        event.dx.abs() > event.dy.abs()
    };
    // Windows reports no gesture phases: every event is a step.
    let step = WheelStep::Discrete {
        horizontal,
        precise: event.precise,
        time,
    };
    let root = surface.input_root();
    let scrolling = wheel_latched_in(input, &root, horizontal, time);
    let routed = input.wheel_listener.borrow_mut().route(
        step,
        true,
        scrolling,
        |v| shown_in(&root, v) && v.state().events.contains(EventKind::Wheel),
        || {
            let hit = pick(&root, x, y, true)?;
            let (view, takes) = input::wheel_listener(
                chain(&hit.view),
                |v| v.state().events.contains(EventKind::Wheel),
                // A multiline field scrolls its own lines.
                |v| v.kind() == ViewKind::Scroll || crate::text_input::scrolls_text(v),
            )?;
            let along = input::wheel_along(
                view.state().props.pan_activation,
                horizontal,
                event.modifiers.ctrl,
            );
            Some((view, takes && along))
        },
    );
    let Some((view, takes)) = routed else {
        return false;
    };
    let delta = if event.precise {
        nsh_core::WheelDelta::Points(nsh_core::geometry::point(
            Points(event.dx),
            Points(event.dy),
        ))
    } else {
        nsh_core::WheelDelta::Lines(nsh_core::geometry::point(event.dx / 16.0, event.dy / 16.0))
    };
    let (location_x, location_y) = local(&view, x, y);
    let wheel = nsh_core::WheelEvent::new(
        nsh_core::geometry::point(Points(location_x), Points(location_y)),
        nsh_core::geometry::point(Points(x), Points(y)),
        delta,
        event.modifiers.core(),
    );
    let id = view.state().id;
    surface.event(id, EventKind::Wheel, EventPayload::Wheel(wheel));
    takes
}

/// A wheel event from the window.
pub(crate) fn wheel(surface: &Rc<Surface>, event: WheelEvent) {
    if surface.input_paused.get() {
        return;
    }
    let (x, y) = (event.x, event.y);
    if raw_wheel(surface, &event) {
        return;
    }
    surface
        .input
        .last
        .set(Some((surface.input_root().id(), x, y)));
    if wheel_event(surface, &event) {
        return;
    }
    let (mut dx, mut dy) = (event.dx, event.dy);
    // Mice have no pinch: Ctrl + wheel pinches, as it zooms on desktops
    // (precision touchpads pinch this way too).
    if event.modifiers.ctrl && dy != 0.0 && wheel_zoom(surface, x, y, dy) {
        return;
    }
    // A notch is as many lines as the user set for its axis.
    let notches = (dx / (16.0 * crate::window::chars_per_notch()))
        .abs()
        .max((dy / (16.0 * crate::window::lines_per_notch())).abs());
    if !event.precise && dx == 0.0 && event.modifiers.shift {
        (dx, dy) = (dy, dx);
    }
    let kind = if event.precise {
        WheelInput::Touchpad
    } else {
        WheelInput::Step { notches }
    };
    wheel_input(surface, x, y, dx, dy, event.time * 1000.0, kind);
}

/// A key from the window; true when handled.
///
/// A key down goes, in order, to the window's shortcuts, the dialogs the
/// surface shows, the app's keymap, the focused custom view's raw
/// `KeyDown` and `capture_keys` rules ([`crate::keyboard`]), the
/// application menu's shortcuts, and the native defaults (a focused
/// field's editing, selectable text, navigation, scrolling, Tab), Return
/// and Space pressing a focused control and the Menu key or Shift+F10
/// opening the focus' context menu first. A
/// capture consumes the key before the menu's shortcuts and defaults; a
/// key the keymap took is not reported to the raw listeners too. A key up
/// is reported to the focused custom view (or heard for Alt's release)
/// and runs nothing else.
pub(crate) fn key(surface: &Rc<Surface>, event: KeyEvent) -> bool {
    if surface.input_paused.get() && !crate::text_input::is_replaying(surface) {
        return true;
    }
    if let Some(child) = crate::keyboard::focused_plugin(surface, surface.input_root().id()) {
        return key(&child, event) || (event.down && tab(surface, &event));
    }
    if event.down
        && event.vk == 0x1B
        && !crate::text_input::composing_focused_in(surface, surface.input_root().id())
    {
        crate::text_input::disarm(surface);
    }
    if crate::text_input::hold_key(surface, &event) {
        if event.down && event.translated {
            crate::keymap::drop_char(surface, surface.input_root().id());
        }
        return true;
    }
    key_now(surface, event)
}

pub(crate) fn key_now(surface: &Rc<Surface>, event: KeyEvent) -> bool {
    let input = &surface.input;
    if MODIFIER_KEYS.contains(&event.vk) && !event.repeat {
        modifiers_changed(surface, event.modifiers);
    } else if event.down && !crate::keyboard::holds_shortcut(&event) {
        // Before the key acts: the focus it moves shows (`focus-visible:`),
        // unless the key is a shortcut (held with Ctrl, Alt or the Windows
        // key, not typing AltGr's character).
        surface.control(|c| c.set_input_modality(InputModality::Keyboard));
    }
    if !event.down {
        // The view with the focus hears the release, whichever view (or
        // none) heard the press.
        crate::keyboard::release(surface, &event);
        // `DefWindowProc` opens the window menu when Alt is released after
        // it saw no other key: swallow the release once Alt + key was ours.
        return event.vk == VK_MENU && input.alt_combo.replace(false);
    }
    let window = surface.input_root().id();
    let m = event.modifiers;
    if event.vk == 0x1B
        && !m.ctrl
        && !m.alt
        && !m.shift
        && !m.meta
        && crate::text_input::focused_in(surface, window).is_some()
        && !crate::text_input::focused_has_selection(surface)
        && !crate::text_input::composing_focused_in(surface, window)
        && (crate::text::has_selection(surface) || crate::selectable_view::has_selection(surface))
        && (crate::text::key(surface, &event) || crate::selectable_view::key(surface, &event))
    {
        if event.translated {
            crate::keymap::drop_char(surface, window);
        }
        return true;
    }
    if !MODIFIER_KEYS.contains(&event.vk) {
        surface.chrome.context_area.take();
        // Only the `WM_CONTEXTMENU` of this key is NSH's to answer.
        input.context_key.set(false);
        crate::access::key_pressed(surface);
    }
    // The window's shortcuts (full screen, the dev host's reload) work
    // wherever the focus is, except on a view that captures the key (a
    // shortcut recorder records F11 rather than going full screen).
    let shortcut = !crate::keyboard::captured(surface, &event)
        && surface.shortcuts.borrow().iter().any(|f| f(&event));
    let handled = shortcut
        || crate::system::key(surface, &event)
        // The app's bindings come first (a focused view's raw path runs
        // them itself, once, through the same table).
        || crate::keymap::key(surface, &event)
        // The focused custom view's raw keys, and the capture rules that
        // take a key before the menu's shortcuts and the defaults.
        || crate::keyboard::press(surface, &event)
        || crate::keyboard::activate(surface, &event)
        || {
            let opened = crate::keyboard::context_menu(surface, &event);
            if opened {
                input.context_key.set(true);
            }
            opened
        }
        || crate::chrome::shortcut(surface, &event)
        || crate::text_input::key(surface, &event)
        || crate::text::key(surface, &event)
        || crate::selectable_view::key(surface, &event)
        || crate::app_window::escape(surface, &event)
        || crate::navigation::key_pressed(surface, &event)
        || {
            let (x, y) = last_in(surface, surface.input_root().id()).unwrap_or((-1.0, -1.0));
            crate::scroll::key(surface, &event, x, y)
        }
        || tab(surface, &event);
    if handled && event.modifiers.alt {
        input.alt_combo.set(true);
    }
    handled
}

/// Whether a key (the Menu key or Shift+F10) opened a context menu since
/// the last time this was asked: Windows then sends the window a
/// `WM_CONTEXTMENU` of its own for the key, which the window answers
/// rather than handing it to `DefWindowProc` (which passes it on to the
/// parent window of an embedded surface, where the host could open a menu
/// of its own over NSH's).
pub(crate) fn keyboard_context_menu_opened(surface: &Surface) -> bool {
    surface.input.context_key.replace(false)
}

/// Notes that a keyboard shortcut opened a context menu so the follow-up
/// `WM_CONTEXTMENU` (`lparam == -1`) is swallowed.
pub(crate) fn mark_keyboard_context_menu_opened(surface: &Surface) {
    surface.input.context_key.set(true);
}

/// Tab and Shift + Tab move the keyboard focus between the stops, in tree
/// order (GTK's focus chain does this on Linux), within the newest modal
/// of the window the input is in: the text fields and the focusable custom
/// views ([`crate::keyboard::is_stop`]). The field reached has its text
/// selected, as in Windows' dialogs; a custom view reports its focus and
/// scrolls into view.
pub(crate) fn tab(surface: &Rc<Surface>, event: &KeyEvent) -> bool {
    let m = event.modifiers;
    if event.vk != VK_TAB || m.ctrl || m.alt || m.meta {
        return false;
    }
    tab_from(surface, None, m.shift)
}

/// Moves the keyboard focus to the stop after (before, with `back`) `from`,
/// or the focused stop when `None`, as Tab does: a native component hands
/// the focus back with it ([`crate::ComponentContext::focus_next`]). True
/// when there was a stop to move to.
pub(crate) fn tab_from(surface: &Rc<Surface>, from: Option<&NshView>, back: bool) -> bool {
    let mut stops = Vec::new();
    let scope = crate::navigation::focus_scope(surface);
    collect_stops(&scope, from, &mut stops);
    let window = surface.input_root().id();
    let current = match from {
        Some(from) => stops.iter().position(|v| v == from),
        None => crate::keyboard::focused_in(surface, window)
            .and_then(|f| stops.iter().position(|v| *v == f))
            .or_else(|| {
                crate::text_input::focused_in(surface, window)
                    .and_then(|f| stops.iter().position(|v| *v == f))
            }),
    };
    let wrap = surface.portal.get().is_none() || scope != surface.root;
    let Some(next) = input::tab_stop(current, stops.len(), back, wrap) else {
        return false;
    };
    let target = &stops[next];
    if target.kind() == ViewKind::Input {
        crate::text_input::tab_to(target);
    } else {
        let direction = if back {
            nsh_core::FocusDirection::Backward
        } else {
            nsh_core::FocusDirection::Forward
        };
        crate::keyboard::focus_control_toward(surface, target, direction);
    }
    true
}

fn focusable(state: &ViewState) -> bool {
    let input = state.kind == ViewKind::Input
        && (state.props.pointer_events != PointerEvents::None
            || state.input.as_ref().is_none_or(|input| input.editable()));
    !state.props.accessibility.state.disabled
        && state
            .props
            .focusable
            .unwrap_or(input || has_press(state.events))
}

/// The enabled focus stops shown under `view`, in tree order (a scroll
/// view's content as it is on screen; a shown overlay's content after the
/// view it follows, [`input::tab_order`]).
/// `from`, when it is shown, is among them where it is in the order (a
/// component that is no stop hands the focus on from its place).
fn collect_stops(view: &NshView, from: Option<&NshView>, out: &mut Vec<NshView>) {
    let skipped = |view: &NshView| {
        let s = view.state();
        // A disabled view takes everything in it out of the order, as a
        // browser's disabled `fieldset` does (#4612). `pointerEvents:
        // "none"` keeps a text field in it, as in CSS: a RichEditor's
        // keyboard sink is such a field (#7229).
        s.style.hidden
            || s.concealed
            || (s.props.pointer_events == PointerEvents::None && s.kind != ViewKind::Input)
            || s.props.accessibility.state.disabled
    };
    let order = input::tab_order(
        view.clone(),
        |view| {
            if skipped(view) {
                return Vec::new();
            }
            view.with_children_in_reading_order(<[NshView]>::to_vec)
        },
        NshView::id,
        |view| view.state().props.tab_after,
    );
    out.extend(order.into_iter().filter(|view| {
        if skipped(view) {
            return false;
        }
        if from == Some(view) {
            return true;
        }
        if view.kind() == ViewKind::Input {
            // A field in a `display: none` view has no area, as a custom stop
            // there has none (`keyboard::has_area`).
            crate::keyboard::has_area(view) && focusable(&view.state())
        } else {
            crate::keyboard::is_stop(view)
        }
    }));
}

// --- Hit testing --------------------------------------------------------------------

/// What is under a point.
struct Hit {
    /// The innermost view.
    view: NshView,
    /// The item it hosts that the point is on.
    item: Option<Native>,
}

/// Finds the nearest mounted destination, bounded by the native modal root.
pub(crate) fn file_drop_target(surface: &Surface, x: f32, y: f32) -> Option<NshView> {
    let mut view = pick(&surface.input_root(), x, y, false)?.view;
    loop {
        if view.state().events.contains(EventKind::FileDrop) {
            return Some(view);
        }
        if view.kind() == ViewKind::Modal || view.id() == ROOT_ID {
            return None;
        }
        view = view.parent_view()?;
    }
}

/// Whether a press at `(x, y)` (root coordinates) lands on a view in
/// `root` that takes it, the root aside, as if it were `box-none`: where a
/// window whose `pointerEvents` is `"box-none"` takes the pointer.
pub(crate) fn takes_pointer(root: &NshView, x: f32, y: f32) -> bool {
    pick(root, x, y, true).is_some_and(|hit| hit.item.is_some() || hit.view.id() != root.id())
}

/// The innermost view at `(x, y)` (root coordinates).
pub(crate) fn pick_view(root: &NshView, x: f32, y: f32) -> Option<NshView> {
    pick(root, x, y, true).map(|hit| hit.view)
}

/// Whether `(x, y)` (root coordinates) is covered for `own`: what the
/// hit lands on paints after `own` (later siblings and their subtrees,
/// dialogs above it, a hosted item of an ancestor drawn over it),
/// rather than `own` itself, its subtree, an ancestor's own paint
/// (below it), or content painted before it. An embedded surface's
/// window over that view then lets the pointer pass to its host window
/// ([`window::handle`](crate::window)).
pub(crate) fn is_covered(root: &NshView, own: &NshView, x: f32, y: f32) -> bool {
    let Some(hit) = pick(root, x, y, true) else {
        return false;
    };
    // In `own`'s subtree: only another hosted item of `own` itself
    // paints over the component.
    let mut view = Some(hit.view.clone());
    let mut in_subtree = false;
    while let Some(v) = view {
        if v.id() == own.id() {
            in_subtree = true;
            break;
        }
        view = v.parent_view();
    }
    if in_subtree {
        return hit.view.id() == own.id() && hit.item.is_some();
    }
    // A hosted item of an ancestor paints after all its descendants.
    if hit.item.is_some() {
        let mut view = own.parent_view();
        while let Some(v) = view {
            if v.id() == hit.view.id() {
                return true;
            }
            view = v.parent_view();
        }
    }
    paint_after(root, &hit.view, own)
}

/// Whether `a` paints after `b` in `root`'s tree (children in order):
/// the sibling paths' first differing index decides, a descendant
/// paints after its ancestor. `false` when either view is not under
/// `root`. Paths are built on the stack; trees deeper than the stack
/// buffer take the allocating path at the bottom.
fn paint_after(root: &NshView, a: &NshView, b: &NshView) -> bool {
    const MAX_DEPTH: usize = 64;
    fn path(view: &NshView, root: &NshView) -> Option<([usize; MAX_DEPTH], usize)> {
        let mut buf = [0usize; MAX_DEPTH];
        let mut len = 0;
        let mut current = view.clone();
        while current.id() != root.id() {
            let parent = current.parent_view()?;
            let at = parent
                .with_children(|kids| kids.iter().position(|kid| kid.id() == current.id()))?;
            if len >= MAX_DEPTH {
                return None;
            }
            buf[len] = at;
            len += 1;
            current = parent;
        }
        Some((buf, len))
    }
    fn path_slow(view: &NshView, root: &NshView) -> Option<Vec<usize>> {
        let mut index = Vec::new();
        let mut current = view.clone();
        while current.id() != root.id() {
            let parent = current.parent_view()?;
            let at = parent
                .with_children(|kids| kids.iter().position(|kid| kid.id() == current.id()))?;
            index.push(at);
            current = parent;
        }
        index.reverse();
        Some(index)
    }
    match (path(a, root), path(b, root)) {
        (Some((pa, la)), Some((pb, lb))) => {
            // Paths are leaf-first: compare from the root end.
            for depth in 0..la.min(lb) {
                let (x, y) = (pa[la - 1 - depth], pb[lb - 1 - depth]);
                if x != y {
                    return x > y;
                }
            }
            la > lb
        }
        _ => match (path_slow(a, root), path_slow(b, root)) {
            (Some(pa), Some(pb)) => {
                for (x, y) in pa.iter().zip(&pb) {
                    if x != y {
                        return x > y;
                    }
                }
                pa.len() > pb.len()
            }
            _ => false,
        },
    }
}

/// The innermost view at `(x, y)` (root coordinates); hosted items are
/// looked at only with `items`.
fn pick(root: &NshView, x: f32, y: f32, items: bool) -> Option<Hit> {
    pick_in(root, x, y, items)
}

fn can_target_state(s: &ViewState) -> bool {
    !(s.style.hidden
        || s.concealed
        || s.props.pointer_events == PointerEvents::None
        || s.live.as_ref().is_some_and(|l| l.dying()))
}

fn view_hit(s: &ViewState, x: f32, y: f32) -> (PointerEvents, bool, bool, bool) {
    let pe = s.props.pointer_events;
    let at = point(Points(x), Points(y));
    let HitArea {
        inside,
        in_slop,
        children,
        ..
    } = input::hit_area(
        at,
        s.frame.size,
        s.props.hit_slop,
        s.overflow,
        s.clips(),
        laid_out(s.kind, s.id),
    )
    .clipped(s.style.clip_path(), at, s.frame.size);
    (pe, inside, in_slop, children)
}

fn into_child(parent: &ViewState, child: &ViewState, x: f32, y: f32) -> Option<(f32, f32)> {
    // Zoomed, or scaled by a shared element's move.
    let zoomed = parent.child_scale() != 1.0 || parent.content_scale().is_some();
    match child.transform() {
        None if !zoomed => {
            let (ox, oy) = parent.child_origin(child.frame, child.shift);
            Some((x - ox, y - oy))
        }
        _ => parent.child_matrix(child).unproject(x, y),
    }
}

fn pick_in(view: &NshView, x: f32, y: f32, items: bool) -> Option<Hit> {
    let s = view.state();
    // Views animating out after their removal are gone for the pointer.
    if !can_target_state(&s) {
        return None;
    }
    let clip = s.clips() || s.style.clip_path().is_some();
    let (pe, inside, in_slop, children) = view_hit(&s, x, y);
    // Hosted items are drawn above the children, clipped with them.
    let check_all = pe != PointerEvents::BoxOnly && children;
    if items
        && !s.natives.is_empty()
        && (!clip || inside)
        && (check_all || s.natives.iter().any(|n| n.item.bypasses_box_only()))
    {
        let natives = s.natives.clone();
        drop(s);
        for native in natives.iter().rev() {
            if !check_all && !native.item.bypasses_box_only() {
                continue;
            }
            let r = native.rect;
            if native.item.hit(
                x - r.origin.x.0,
                y - r.origin.y.0,
                (r.size.width.0, r.size.height.0),
            ) {
                return Some(Hit {
                    view: view.clone(),
                    item: Some(native.clone()),
                });
            }
        }
    } else {
        drop(s);
    }
    let own = || {
        (pe != PointerEvents::BoxNone && in_slop).then(|| Hit {
            view: view.clone(),
            item: None,
        })
    };
    if !children || pe == PointerEvents::BoxOnly {
        return own();
    }
    let found = view.with_children(|kids| {
        let s = view.state();
        kids.iter().rev().find_map(|child| {
            let (cx, cy) = {
                let c = child.state();
                into_child(&s, &c, x, y)?
            };
            pick_in(child, cx, cy, items)
        })
    });
    found.or_else(own)
}

/// `view` and its ancestors, innermost first.
fn chain(view: &NshView) -> Vec<NshView> {
    let mut out = vec![view.clone()];
    let mut current = view.parent_view();
    while let Some(v) = current {
        current = v.parent_view();
        out.push(v);
    }
    out
}

/// `leaf` and its ancestors up to `root` (innermost first), or `None` when
/// `leaf` is not mounted inside `root`.
fn chain_to(leaf: &NshView, root: &NshView) -> Option<Vec<NshView>> {
    let mut out = vec![leaf.clone()];
    if leaf == root {
        return Some(out);
    }
    let mut current = leaf.parent_view();
    while let Some(v) = current {
        let done = &v == root;
        current = v.parent_view();
        out.push(v);
        if done {
            return Some(out);
        }
    }
    None
}

/// Walks `chain_to(leaf, root)` once from `root` to `leaf` under live scroll
/// offsets, sticky shifts, transforms, and clipping. Returns the chain
/// (innermost first), whether `(x, y)` still reaches each view or its
/// unclipped subtree (`may_hit`, including overflow bounds), and `leaf`'s
/// local coordinates when `leaf` itself still takes a direct hit
/// (`pe != PointerEvents::BoxNone`).
fn trace_hit(
    leaf: &NshView,
    root: &NshView,
    x: f32,
    y: f32,
) -> (Vec<NshView>, Vec<bool>, Option<(f32, f32)>) {
    let Some(views) = chain_to(leaf, root) else {
        return (Vec::new(), Vec::new(), None);
    };
    let mut may_hit = vec![false; views.len()];
    let mut direct = None;
    let mut p = (x, y);
    for i in (0..views.len()).rev() {
        let s = views[i].state();
        if !can_target_state(&s) {
            break;
        }
        let (pe, _inside, in_slop, children) = view_hit(&s, p.0, p.1);
        may_hit[i] = match pe {
            PointerEvents::Auto => in_slop || children,
            PointerEvents::BoxNone => children,
            PointerEvents::BoxOnly => in_slop,
            PointerEvents::None => false,
        };
        if i == 0 {
            direct = (pe != PointerEvents::BoxNone && in_slop).then_some(p);
            break;
        }
        if !children || pe == PointerEvents::BoxOnly {
            break;
        }
        let next = {
            let c = views[i - 1].state();
            into_child(&s, &c, p.0, p.1)
        };
        let Some(next) = next else {
            break;
        };
        p = next;
    }
    (views, may_hit, direct)
}

/// A point in root coordinates in `view`'s.
fn local(view: &NshView, x: f32, y: f32) -> (f32, f32) {
    view.to_root()
        .and_then(|m| m.unproject(x, y))
        .unwrap_or((x, y))
}

fn gesture_values(surface: &Surface, view: &NshView, id: NodeId) -> GestureValues {
    surface
        .input
        .gestures
        .borrow()
        .get(&id)
        .filter(|(v, _)| v == view)
        .map(|(_, values)| *values)
        .unwrap_or_default()
}

// --- Pointers -----------------------------------------------------------------------

fn take(surface: &Surface, key: Key) -> Option<Pointer> {
    let mut pointers = surface.input.pointers.borrow_mut();
    let i = pointers.iter().position(|p| p.key == key)?;
    Some(pointers.swap_remove(i))
}

fn put(surface: &Surface, p: Pointer) {
    surface.input.pointers.borrow_mut().push(p);
}

#[allow(clippy::too_many_arguments)]
fn down(
    surface: &Rc<Surface>,
    key: Key,
    button: u8,
    x: f32,
    y: f32,
    time: f64,
    clicks: u32,
    modifiers: Modifiers,
) {
    // A release we never saw (the window lost the capture).
    if let Some(stale) = take(surface, key) {
        finish(surface, stale, true);
    }
    let Some(mut hit) = pick(&surface.input_root(), x, y, true) else {
        return;
    };
    let touch = key != Key::Mouse;
    let mut item = None;
    if let Some(native) = hit.item.take() {
        let hosted = Item::Hosted(hit.view.clone(), native);
        if hosted.send(
            surface,
            PointerKind::Down,
            (x, y),
            clicks,
            modifiers,
            key,
            button,
        ) {
            item = Some(hosted);
        } else {
            // The item declined: the views below it get the press.
            let Some(below) = pick(&surface.input_root(), x, y, false) else {
                return;
            };
            hit = below;
        }
    }
    // The mouse drags an indicator as a scroll bar: its thumb follows the
    // pointer, where a drag on the content moves the content with it.
    let thumb = (!touch && item.is_none())
        .then(|| {
            chain(&hit.view).into_iter().find(|v| {
                let (lx, ly) = local(v, x, y);
                crate::scroll::grabs_thumb(v, lx, ly)
            })
        })
        .flatten();
    if let Some(view) = thumb {
        surface.control(|c| c.press_on_native(hit.view.id(), point(Points(x), Points(y))));
        let input = &surface.input;
        if input.pointers.borrow().is_empty() {
            input.js_block.set(false);
        }
        let id = input.next_id.get();
        input.next_id.set(id.wrapping_add(1));
        let mut p = Pointer {
            key,
            id,
            button,
            touch,
            x,
            y,
            start: (x, y),
            start_time: time,
            time,
            velocity: VelocityTracker::default(),
            target: view.clone(),
            path: Vec::new(),
            reporting: false,
            press: None,
            press_origin: None,
            item: None,
            modifiers,
            candidates: Vec::new(),
            gate: None,
            pinch: None,
            pressed: Vec::new(),
            mode: Mode::Thumb(view.clone(), (x, y)),
            moved: false,
        };
        p.velocity.add(time, point(Points(x), Points(y)));
        crate::scroll::thumb_begin(surface, &view);
        put(surface, p);
        return;
    }
    if item.is_none() {
        let candidate = if hit.view.kind() == ViewKind::Input {
            Some(Item::Input(hit.view.clone()))
        } else if !touch && let Some(area) = crate::selectable_view::target(&hit.view) {
            // Mouse drags in a selectable view select across its texts.
            Some(Item::Area(area, hit.view.clone()))
        } else if !touch && crate::text::selectable(&hit.view.state()) {
            // Mouse drags over selectable text select it rather than
            // pan.
            Some(Item::Text(hit.view.clone()))
        } else {
            None
        };
        if let Some(c) = candidate {
            c.send(
                surface,
                PointerKind::Down,
                (x, y),
                clicks,
                modifiers,
                key,
                button,
            );
            item = Some(c);
        }
    }
    let native = matches!(item, Some(Item::Hosted(..) | Item::Input(_)));
    let selects = matches!(item, Some(Item::Text(_) | Item::Area(..)));
    let input = &surface.input;
    if input.pointers.borrow().is_empty() {
        input.js_block.set(false);
    }
    let views = chain(&hit.view);
    // The gate follows the first pointer only, as on the other platforms.
    let first = input.pointers.borrow().is_empty();
    // Where the pointer is from the edges of the root it is measured in.
    let root_size = surface.input_root().state().frame.size;
    let options = GrabOptions::new(touch, native, selects, first)
        .start(point(Points(x), Points(y)), root_size);
    let mut grab = Grab::default();
    for v in &views {
        let s = v.state();
        let link = Link::new(
            s.id,
            s.events,
            s.tracked,
            gesture_values(surface, v, s.id),
            s.scroll.as_ref().map(|scroll| scroll.horizontal),
            s.props.pan_activation,
        );
        grab.add(v, &link, options);
    }
    let Grab {
        path,
        candidates,
        pinch,
        pressed,
        in_scroll,
        gate,
        ..
    } = grab;
    // A zoomable scroll view nearer than a view with pinch values is what
    // two fingers zoom.
    let pinch = views
        .iter()
        .find(|v| pinch.as_ref() == Some(*v) || crate::scroll::pinches(surface, v))
        .cloned();
    // A pointer down that stops a glide or snap is no press, as a finger
    // catching one on iOS.
    let mut caught = false;
    for v in views.iter().filter(|v| v.kind() == ViewKind::Scroll) {
        caught |= crate::scroll::catch(surface, v);
    }
    let pressed = if caught { Vec::new() } else { pressed };
    // A text field takes its own clicks (focus, caret, selection drags);
    // the `Input` itself hears them as a press too (a combobox opens its
    // list), but no view around it does.
    let input_view = matches!(item, Some(Item::Input(_)));
    let press = if (native && !input_view) || caught {
        None
    } else {
        let pressable = if input_view {
            std::slice::from_ref(&hit.view)
        } else {
            &views[..]
        };
        find_press(surface, &hit.view, pressable, x, y).map(|p| {
            // The window counts the mouse's and a pen's clicks, not a
            // finger's: its taps count here, for the press's events only (a
            // text field's editing and a hosted item get single clicks).
            let clicks = if matches!(key, Key::Touch(_)) {
                // SAFETY: a plain system query.
                let interval = unsafe { GetDoubleClickTime() };
                let start = point(Points(x), Points(y));
                let mut taps = input.taps.borrow_mut();
                taps.press(p.node, start, time, interval as f64)
            } else {
                clicks
            };
            p.clicked(modifiers.core(), clicks)
        })
    };
    let press_origin = press.as_ref().map(|press| {
        let pos = local(&press.view, x, y);
        let size = press.view.state().frame.size;
        (pos, size)
    });
    if matches!(key, Key::Touch(_)) && press.is_none() {
        input.taps.take();
    }
    let id = input.next_id.get();
    input.next_id.set(id.wrapping_add(1));
    let mut p = Pointer {
        key,
        id,
        button,
        touch,
        x,
        y,
        start: (x, y),
        start_time: time,
        time,
        velocity: VelocityTracker::default(),
        target: hit.view,
        reporting: !path.is_empty(),
        path,
        press,
        press_origin,
        item,
        modifiers,
        candidates,
        gate,
        pinch,
        pressed,
        mode: Mode::Idle,
        moved: false,
    };
    // A mouse-down listener can capture the field's selection before the
    // default focus transfer blurs it. Native items handle their own down.
    let mouse_down = p
        .press
        .as_ref()
        .filter(|press| !touch && p.item.is_none() && press.events.contains(EventKind::PressDown));
    let focus_after_press = mouse_down.is_some();
    let focus = |p: &Pointer| {
        // The press gives the keyboard focus to the stop it is on (the view or
        // its nearest focusable ancestor), as a click does on a desktop; a
        // hosted item (a video's controls, a component's window) or a field
        // keeps the keys for itself.
        match &p.item {
            Some(Item::Input(_)) => {}
            Some(Item::Hosted(..)) => crate::keyboard::blur_window(
                surface,
                crate::app_window::window_of(surface, &p.target),
            ),
            // A press in a `focusable(false)` view (a completion list, a format
            // toolbar, a field's clear button) leaves the focus where it is, as
            // on macOS and Linux: the field keeps its caret and selection.
            _ if chain(&p.target)
                .iter()
                .any(|v| v.state().props.focusable == Some(false)) => {}
            _ => {
                if let Some(target) = crate::keyboard::focus_target(surface, &p.target) {
                    crate::keyboard::focus_pointer(surface, &target);
                } else if !matches!(p.item, Some(Item::Text(_) | Item::Area(..)))
                    && let Some(field) = crate::text_input::focused(surface)
                    && crate::app_window::window_of(surface, &field)
                        == crate::app_window::window_of(surface, &p.target)
                {
                    // A press on no stop (blank space) leaves the field of its
                    // window, as one on a stop does: the field is drawn here,
                    // not a system control that would lose the focus to the
                    // click itself. A press that starts a text selection keeps
                    // the field focused, so Ctrl+C copies the selection around
                    // a chat's composer (copy-selection-windows.test.tsx).
                    crate::text_input::blur(&field);
                }
            }
        }
    };
    if !focus_after_press {
        focus(&p);
    }
    p.velocity.add(time, point(Points(x), Points(y)));
    if p.reporting {
        report(surface, TouchPhase::Start, &p, None);
    }
    for v in &p.pressed {
        set_state(surface, v, PRESSED, true);
    }
    if matches!(key, Key::Touch(_)) && start_two_finger(surface, &mut p) {
        put(surface, p);
        return;
    }
    if let Some(press) = &mut p.press {
        let generation = press.generation;
        if touch && in_scroll {
            after(
                surface,
                key,
                generation,
                SCROLL_PRESS_DELAY,
                |surface, p| {
                    if let Some(press) = &mut p.press {
                        press_in(surface, press, (p.x, p.y));
                    }
                },
            );
        } else {
            press_in(surface, press, (x, y));
        }
        if press.events.contains(EventKind::LongPress) {
            let delay = press.long_delay.max(0.0) as u64;
            after(surface, key, generation, delay, |surface, p| {
                let Some(press) = &mut p.press else { return };
                if !press.events.contains(EventKind::LongPress) {
                    return;
                }
                press_in(surface, press, (p.x, p.y));
                press.long = true;
                press_event(surface, press, EventKind::LongPress, (p.x, p.y));
            });
        }
    }
    if focus_after_press {
        focus(&p);
    }
    put(surface, p);
}

fn motion(surface: &Rc<Surface>, key: Key, x: f32, y: f32, time: f64) {
    let Some(mut p) = take(surface, key) else {
        return;
    };
    if p.x == x && p.y == y {
        put(surface, p);
        return;
    }
    p.x = x;
    p.y = y;
    p.time = time;
    p.velocity.add(time, point(Points(x), Points(y)));
    if let Some(item) = &p.item {
        item.send(
            surface,
            PointerKind::Move,
            (x, y),
            1,
            p.modifiers,
            p.key,
            p.button,
        );
    }
    let moved = std::mem::replace(&mut p.moved, true);
    let (tx, ty) = (x - p.start.0, y - p.start.1);
    let activated = Gate::step(&mut p.gate, &mut p.candidates, Points(tx), Points(ty));
    // The view's JS responder takes the drag over: nothing native starts
    // meanwhile, but the view's own pan.
    if p.mode == Mode::Idle && input::activation_frees(activated, &p.candidates) {
        p.mode = Mode::Free;
    }
    if p.reporting {
        report(surface, TouchPhase::Move, &p, activated);
    }
    if p.mode == Mode::TwoFinger {
        put(surface, p);
        two_finger_moved(surface);
        return;
    }
    let distance = tx.hypot(ty);
    // JS hears of the first move only now: give its responder a chance to
    // take the gesture (and block native drags) before one starts.
    let js_pending = p.reporting && !moved;
    if p.mode == Mode::Idle && distance > PAN_SLOP.0 && !js_pending {
        // While the gate decides, or a pan's `panActivation`, the candidates
        // around wait (the pointer stays idle and they are asked again on
        // the next move).
        if !input::waits(&p.candidates, p.gate.as_ref(), Points(tx), Points(ty)) {
            p.mode = Mode::Free;
        }
        let started = if surface.input.js_block.get() {
            None
        } else {
            input::startable(&p.candidates, p.gate.as_ref(), Points(tx), Points(ty)).cloned()
        };
        match started {
            Some((view, Candidate::Pan { .. })) => {
                p.gate = None;
                pan_start(surface, &view, &p);
                p.mode = Mode::Pan(view);
            }
            Some((view, Candidate::Scroll { .. })) => {
                // The scroll view takes the touches over from JS.
                if p.reporting {
                    report(surface, TouchPhase::Cancel, &p, None);
                    p.reporting = false;
                }
                p.gate = None;
                crate::scroll::drag_begin(surface, &view);
                // The drag scrolls from where it began: the slop is not lost.
                crate::scroll::drag_move(surface, &view, tx, ty);
                p.mode = Mode::Scroll(view, (x, y));
                cancel_press(surface, &mut p);
                release_pressed(surface, &mut p);
                put(surface, p);
                return;
            }
            None => {}
        }
    }
    if matches!(p.mode, Mode::Pan(_) | Mode::Scroll(..)) || distance > PRESS_SLOP.0 {
        cancel_press(surface, &mut p);
        release_pressed(surface, &mut p);
    }
    match &mut p.mode {
        Mode::Pan(view) => {
            let view = view.clone();
            pan_move(surface, &view, tx, ty);
        }
        Mode::Scroll(view, last) => {
            let (dx, dy) = (x - last.0, y - last.1);
            *last = (x, y);
            let view = view.clone();
            crate::scroll::drag_move(surface, &view, dx, dy);
        }
        Mode::Thumb(view, origin) => {
            let view = view.clone();
            crate::scroll::thumb_move(surface, &view, x - origin.0, y - origin.1);
        }
        _ => {}
    }
    put(surface, p);
}

/// The pointer lifted at `at` (or was cancelled where it last was).
fn up(
    surface: &Rc<Surface>,
    key: Key,
    at: Option<(f32, f32)>,
    time: f64,
    cancelled: bool,
) -> Option<Item> {
    let mut p = take(surface, key)?;
    if let Some((x, y)) = at {
        // The release's own movement still scrolls or pans.
        if let Mode::Scroll(view, last) = &mut p.mode
            && (x, y) != *last
        {
            let (dx, dy) = (x - last.0, y - last.1);
            *last = (x, y);
            let view = view.clone();
            crate::scroll::drag_move(surface, &view, dx, dy);
        }
        if let Mode::Thumb(view, origin) = &p.mode {
            let view = view.clone();
            crate::scroll::thumb_move(surface, &view, x - origin.0, y - origin.1);
        }
        p.x = x;
        p.y = y;
    }
    p.time = time;
    p.velocity.add(time, point(Points(p.x), Points(p.y)));
    finish(surface, p, cancelled)
}

/// The pointer lifted (or was cancelled): ends what it did.
fn finish(surface: &Rc<Surface>, mut p: Pointer, cancelled: bool) -> Option<Item> {
    let released = p.item.take();
    if let Some(item) = &released {
        let kind = if cancelled {
            PointerKind::Cancel
        } else {
            PointerKind::Up
        };
        item.send(surface, kind, (p.x, p.y), 1, p.modifiers, p.key, p.button);
    }
    if p.reporting {
        let phase = if cancelled {
            TouchPhase::Cancel
        } else {
            TouchPhase::End
        };
        report(surface, phase, &p, None);
    }
    release_pressed(surface, &mut p);
    let mode = std::mem::replace(&mut p.mode, Mode::Free);
    match mode {
        Mode::TwoFinger => end_two_finger(surface),
        Mode::Pan(view) => {
            pan_move(surface, &view, p.x - p.start.0, p.y - p.start.1);
            pan_end(surface, &view, &p, true, cancelled);
        }
        Mode::Scroll(view, _) => {
            let (vx, vy) = p.velocity.velocity();
            crate::scroll::drag_end(surface, &view, vx, vy);
        }
        Mode::Thumb(view, _) => crate::scroll::thumb_end(surface, &view),
        Mode::Idle | Mode::Free => {
            if let Some(mut press) = p.press.take() {
                let at = (p.x, p.y);
                if cancelled {
                    press_out(surface, &mut press, false, at);
                } else {
                    let can_release = can_release_press(surface, &press.view);
                    if can_release {
                        // A quick tap inside a scroll view: the press in now.
                        press_in(surface, &mut press, at);
                    }
                    let inside = can_release
                        && (released_inside(&press.view, p.x, p.y)
                            || released_inside_after_shift(&press.view, &p));
                    if matches!(p.key, Key::Touch(_)) && inside && !press.long {
                        surface.input.taps.borrow_mut().tapped(
                            press.node,
                            point(Points(p.start.0), Points(p.start.1)),
                            p.start_time,
                            press.clicks,
                        );
                    }
                    press_out(surface, &mut press, inside, at);
                }
            }
        }
    }
    released
}

/// Sends the touches of the reporting pointers, `changed` being the one
/// that `phase` is about (it is not in the list while it is handled), and
/// the view whose pan activation fired with it.
fn report(surface: &Surface, phase: TouchPhase, changed: &Pointer, activated: Option<NodeId>) {
    let points = {
        let pointers = surface.input.pointers.borrow();
        pointers
            .iter()
            .chain(std::iter::once(changed))
            .filter(|p| p.reporting)
            .map(|p| {
                let is_changed = std::ptr::eq(p, changed);
                let (lx, ly) = local(&p.target, p.x, p.y);
                let sample = match p.key {
                    Key::Touch(id) | Key::Pen(id) => pen_sample(id),
                    Key::Mouse => None,
                };
                let sample = sample.as_ref();
                let mut touch = TouchPoint {
                    id: p.id,
                    target: p.target.id(),
                    // JS keeps a finger's path from its start.
                    path: if phase == TouchPhase::Start && is_changed {
                        p.path.clone()
                    } else {
                        Vec::new()
                    },
                    page: point(Points(p.x), Points(p.y)),
                    location: point(Points(lx), Points(ly)),
                    changed: is_changed,
                    pointer_type: match (p.key, sample.map(|s| s.pen)) {
                        (Key::Mouse, _) => nsh_core::PointerType::Mouse,
                        (Key::Pen(_), _) | (Key::Touch(_), Some(true)) => {
                            nsh_core::PointerType::Pen
                        }
                        (Key::Touch(_), _) => nsh_core::PointerType::Touch,
                    },
                    pressure: match sample.and_then(|s| s.pressure) {
                        Some(pressure)
                            if !(is_changed
                                && matches!(phase, TouchPhase::End | TouchPhase::Cancel)) =>
                        {
                            pressure
                        }
                        _ => TouchPoint::default_pressure(phase, is_changed),
                    },
                    tilt_x: sample.map_or(0.0, |s| s.tilt.0),
                    tilt_y: sample.map_or(0.0, |s| s.tilt.1),
                    coalesced: Vec::new(),
                    eraser: sample.is_some_and(|s| s.eraser),
                    barrel: sample.is_some_and(|s| s.barrel),
                };
                // The merged samples belong to the message being handled: a
                // cancel follows another report of the same message.
                if is_changed && phase != TouchPhase::Cancel {
                    for m in sample.map_or(&[][..], |s| s.merged.as_slice()) {
                        let pressure = m
                            .pressure
                            .unwrap_or_else(|| TouchPoint::default_pressure(phase, false));
                        touch.push_coalesced(
                            point(Points(m.x), Points(m.y)),
                            pressure,
                            m.tilt.0,
                            m.tilt.1,
                            m.time * 1000.0,
                        );
                    }
                }
                touch
            })
            .collect()
    };
    let event = TouchEvent {
        phase,
        // `Pointer::time` is already in milliseconds (`pointer()` converted `PointerEvent::time`).
        timestamp: changed.time,
        points,
        modifiers: changed.modifiers.core(),
        activated,
    };
    surface.event(
        ROOT_ID,
        EventKind::Touch,
        EventPayload::Touch(Box::new(event)),
    );
}

/// Runs `f` on pointer `key` after `ms` unless its press `generation` ended.
fn after(
    surface: &Rc<Surface>,
    key: Key,
    generation: u64,
    ms: u64,
    f: impl FnOnce(&Rc<Surface>, &mut Pointer) + 'static,
) {
    let weak = Rc::downgrade(surface);
    after_ms(ms, move || {
        let Some(surface) = weak.upgrade() else {
            return;
        };
        let Some(mut p) = take(&surface, key) else {
            return;
        };
        if p.press
            .as_ref()
            .is_some_and(|press| press.generation == generation)
        {
            f(&surface, &mut p);
        }
        put(&surface, p);
    });
}

fn release_pressed(surface: &Surface, p: &mut Pointer) {
    for v in p.pressed.drain(..) {
        set_state(surface, &v, PRESSED, false);
    }
}

// --- Presses ------------------------------------------------------------------------

/// Whether a press at `(x, y)` (root coordinates) leaves the text selected
/// elsewhere selected: it is on a link or a control
/// ([`nsh_core::input::keeps_selection`]) and selects no text itself.
fn keeps_selection(surface: &Surface, x: f32, y: f32, touch: bool) -> bool {
    let Some(hit) = pick(&surface.input_root(), x, y, true) else {
        return false;
    };
    if hit.item.is_some()
        || !touch
            && (crate::selectable_view::target(&hit.view).is_some()
                || crate::text::selectable(&hit.view.state()))
    {
        return false;
    }
    let (lx, ly) = local(&hit.view, x, y);
    let link = {
        let s = hit.view.state();
        s.text
            .as_ref()
            .filter(|text| !text.text.links.is_empty())
            .and_then(|text| text.text.link_at(crate::text::char_at(&s, lx, ly)?))
            .is_some_and(|l| has_press(l.events))
    };
    link || nsh_core::input::keeps_selection(chain(&hit.view).iter().map(|v| {
        let s = v.state();
        (s.kind, s.events, s.props.focusable)
    }))
}

/// The press a pointer down at `(x, y)` on `target` starts: the pressable
/// text span under it, else the innermost enabled view listening to
/// presses.
fn find_press(
    surface: &Surface,
    target: &NshView,
    views: &[NshView],
    x: f32,
    y: f32,
) -> Option<Press> {
    let generation = surface.input.next_gen.get();
    surface.input.next_gen.set(generation + 1);
    {
        let s = target.state();
        if let Some(text) = &s.text
            && !text.text.links.is_empty()
        {
            drop(s);
            let (lx, ly) = local(target, x, y);
            let s = target.state();
            let text = s.text.as_ref()?;
            let link = crate::text::char_at(&s, lx, ly).and_then(|i| text.text.link_at(i));
            if let Some(link) = link
                && has_press(link.events)
            {
                return Some(Press::new(
                    target.clone(),
                    link.node,
                    link.events,
                    s.props.long_press_delay,
                    generation,
                ));
            }
        }
    }
    nsh_core::input::pick_press(
        views.iter().map(|v| {
            let s = v.state();
            (
                v.clone(),
                s.id,
                s.events,
                s.props.long_press_delay,
                s.props.accessibility.state.disabled,
            )
        }),
        generation,
    )
}

/// Presses in: `onPressDown`, the first time. `at` is the pointer in root
/// coordinates.
fn press_in(surface: &Rc<Surface>, press: &mut Press, at: (f32, f32)) {
    if let Some(kind) = press.press_in() {
        press_event(surface, press, kind, at);
    }
}

/// Ends a press: `onPressUp`, then `onPress` if `fire` (released inside)
/// and it was no long press.
fn press_out(surface: &Rc<Surface>, press: &mut Press, fire: bool, at: (f32, f32)) {
    for kind in press.press_out(fire) {
        press_event(surface, press, kind, at);
    }
}

/// Sends `kind` of `press` with the pointer at `(x, y)` (root coordinates).
fn press_event(surface: &Surface, press: &Press, kind: EventKind, (x, y): (f32, f32)) {
    log::debug!(target: "nsh::input", "{} on {}", kind.prop_name(), press.node);
    let (location_x, location_y) = local(&press.view, x, y);
    let event = nsh_core::PressEvent {
        position: point(Points(location_x), Points(location_y)),
        page_position: point(Points(x), Points(y)),
        modifiers: press.modifiers,
        clicks: press.clicks,
    };
    surface.event(press.target(kind), kind, EventPayload::Press(event));
}

fn cancel_press(surface: &Rc<Surface>, p: &mut Pointer) {
    if let Some(mut press) = p.press.take() {
        press_out(surface, &mut press, false, (p.x, p.y));
    }
}

/// Whether `view` is still eligible to complete a press at pointer release:
/// enabled, attached under the active input root, and neither itself nor any
/// ancestor hidden, concealed, animating out, or blocking pointer events.
fn can_release_press(surface: &Surface, view: &NshView) -> bool {
    if view.state().props.accessibility.state.disabled {
        return false;
    }
    let root = surface.input_root();
    let mut at = Some(view.clone());
    while let Some(v) = at {
        let s = v.state();
        if s.style.hidden
            || s.concealed
            || s.props.pointer_events == PointerEvents::None
            || s.live.as_ref().is_some_and(|l| l.dying())
        {
            return false;
        }
        if v != *view && s.props.pointer_events == PointerEvents::BoxOnly {
            return false;
        }
        drop(s);
        if v == root {
            return true;
        }
        at = v.parent_view();
    }
    false
}

/// Whether a release at `(x, y)` (root coordinates) is on `view`, its hit
/// slop and a small tolerance around them.
fn released_inside(view: &NshView, x: f32, y: f32) -> bool {
    let (lx, ly) = local(view, x, y);
    let s = view.state();
    input::released_inside(
        point(Points(lx), Points(ly)),
        s.frame.size,
        s.props.hit_slop,
    )
}

/// Whether `view` is mounted and still reachable by pointer hit testing.
fn can_target(view: &NshView) -> bool {
    if !view.attached() {
        return false;
    }
    let mut current = Some(view.clone());
    while let Some(v) = current {
        {
            let s = v.state();
            if s.style.hidden
                || s.concealed
                || s.props.pointer_events == PointerEvents::None
                || s.live.as_ref().is_some_and(|l| l.dying())
            {
                return false;
            }
        }
        current = v.parent_view();
    }
    true
}

/// Recovers a press when the target view moved passively between pointer-down
/// and pointer-up while the pointer stayed inside its original hit box.
fn released_inside_after_shift(view: &NshView, p: &Pointer) -> bool {
    let Some(((down_lx, down_ly), down_size)) = p.press_origin else {
        return false;
    };
    if !can_target(view) {
        return false;
    }
    let (start_lx, start_ly) = local(view, p.start.0, p.start.1);
    if (start_lx - down_lx).hypot(start_ly - down_ly) < 0.5 {
        return false;
    }
    let dx = p.x - p.start.0;
    let dy = p.y - p.start.1;
    input::released_inside(
        point(Points(down_lx + dx), Points(down_ly + dy)),
        down_size,
        view.state().props.hit_slop,
    )
}

// --- Pans ---------------------------------------------------------------------------

fn pan_payload(
    surface: &Surface,
    id: NodeId,
    p: &Pointer,
    t: (f32, f32),
    cancelled: bool,
) -> EventPayload {
    let (value_x, value_y) = surface.anim.borrow().pan_values(id);
    pan_event(
        p.start,
        t,
        p.velocity.velocity(),
        value_x,
        value_y,
        cancelled,
    )
}

fn pan_event(
    origin: (f32, f32),
    translation: (f32, f32),
    velocity: (f32, f32),
    value_x: Option<f32>,
    value_y: Option<f32>,
    cancelled: bool,
) -> EventPayload {
    let origin = point(Points(origin.0), Points(origin.1));
    let translation = point(Points(translation.0), Points(translation.1));
    let (velocity_x, velocity_y) = velocity;
    let value_x = value_x.map(Points);
    let value_y = value_y.map(Points);
    if cancelled {
        EventPayload::PanCancelled {
            origin,
            translation,
            velocity_x,
            velocity_y,
            value_x,
            value_y,
        }
    } else {
        EventPayload::Pan {
            origin,
            translation,
            velocity_x,
            velocity_y,
            value_x,
            value_y,
        }
    }
}

fn pan_start(surface: &Rc<Surface>, view: &NshView, p: &Pointer) {
    let (id, events) = {
        let s = view.state();
        (s.id, s.events)
    };
    surface.anim.borrow_mut().pan_began(id);
    if events.contains(EventKind::PanStart) {
        let payload = pan_payload(surface, id, p, (0.0, 0.0), false);
        surface.event(id, EventKind::PanStart, payload);
    }
}

fn pan_move(surface: &Rc<Surface>, view: &NshView, tx: f32, ty: f32) {
    let id = view.state().id;
    surface.anim.borrow_mut().pan_moved(id, tx, ty);
    surface.write_animations();
    surface.ensure_ticking();
}

/// Reports the end of a pan (`write`: the values may be written now; not
/// while a batch is applied).
fn pan_end(surface: &Rc<Surface>, view: &NshView, p: &Pointer, write: bool, cancelled: bool) {
    let (id, events) = {
        let s = view.state();
        (s.id, s.events)
    };
    if write {
        surface.write_animations();
    }
    if events.contains(EventKind::PanEnd) {
        let t = (p.x - p.start.0, p.y - p.start.1);
        let payload = pan_payload(surface, id, p, t, cancelled);
        surface.event(id, EventKind::PanEnd, payload);
    }
}

// --- Pinch and rotation -------------------------------------------------------------

fn transform_payload(key: &'static str, amount: f32) -> EventPayload {
    EventPayload::Map(vec![
        (key, PayloadValue::Number(amount as f64)),
        ("velocity", PayloadValue::Number(0.0)),
    ])
}

fn transform_view(surface: &Rc<Surface>, view: &NshView) -> Transform {
    let (id, events) = {
        let s = view.state();
        (s.id, s.events)
    };
    let (pinch, rotation) = transforms(&gesture_values(surface, view, id), events);
    let zoom = crate::scroll::pinches(surface, view);
    Transform {
        view: view.clone(),
        pinch: pinch && !zoom,
        rotation: rotation && !zoom,
        zoom,
        scale: 1.0,
        degrees: 0.0,
        at: (0.0, 0.0),
    }
}

fn transform_begin(surface: &Rc<Surface>, t: &Transform) {
    if t.zoom {
        return crate::scroll::pinch_begin(surface, &t.view);
    }
    let (id, events) = {
        let s = t.view.state();
        (s.id, s.events)
    };
    {
        let mut anim = surface.anim.borrow_mut();
        if t.pinch {
            anim.transform_began(id, false);
        }
        if t.rotation {
            anim.transform_began(id, true);
        }
    }
    if t.pinch && events.contains(EventKind::PinchStart) {
        surface.event(id, EventKind::PinchStart, transform_payload("scale", 1.0));
    }
    if t.rotation && events.contains(EventKind::RotationStart) {
        let payload = transform_payload("rotation", 0.0);
        surface.event(id, EventKind::RotationStart, payload);
    }
}

fn transform_move(surface: &Rc<Surface>, t: &Transform) {
    if t.zoom {
        let (x, y) = local(&t.view, t.at.0, t.at.1);
        return crate::scroll::pinch(surface, &t.view, t.scale, x, y);
    }
    let id = t.view.state().id;
    {
        let mut anim = surface.anim.borrow_mut();
        if t.pinch {
            anim.transform_moved(id, false, t.scale);
        }
        if t.rotation {
            anim.transform_moved(id, true, t.degrees);
        }
    }
    surface.write_animations();
    surface.ensure_ticking();
}

fn transform_end(surface: &Rc<Surface>, t: &Transform) {
    if t.zoom {
        let (x, y) = local(&t.view, t.at.0, t.at.1);
        return crate::scroll::pinch_end(surface, &t.view, x, y);
    }
    let (id, events) = {
        let s = t.view.state();
        (s.id, s.events)
    };
    if t.pinch && events.contains(EventKind::PinchEnd) {
        surface.event(id, EventKind::PinchEnd, transform_payload("scale", t.scale));
    }
    if t.rotation && events.contains(EventKind::RotationEnd) {
        let payload = transform_payload("rotation", t.degrees);
        surface.event(id, EventKind::RotationEnd, payload);
    }
}

/// A second finger went down (`p`, not in the list yet): pinches /
/// rotates the view either finger would, ending what the first one did.
fn start_two_finger(surface: &Rc<Surface>, p: &mut Pointer) -> bool {
    let other = {
        let pointers = surface.input.pointers.borrow();
        let mut touches = pointers.iter().filter(|o| matches!(o.key, Key::Touch(_)));
        match (touches.next(), touches.next()) {
            (Some(o), None) => o.key,
            _ => return false,
        }
    };
    let Some(mut o) = take(surface, other) else {
        return false;
    };
    let Some(view) = p.pinch.clone().or_else(|| o.pinch.clone()) else {
        put(surface, o);
        return false;
    };
    for q in [&mut *p, &mut o] {
        cancel_press(surface, q);
        release_pressed(surface, q);
    }
    match std::mem::replace(&mut o.mode, Mode::TwoFinger) {
        Mode::Pan(pan) => pan_end(surface, &pan, &o, true, false),
        Mode::Scroll(scroll, _) => crate::scroll::drag_end(surface, &scroll, 0.0, 0.0),
        _ => {}
    }
    p.mode = Mode::TwoFinger;
    let transform = transform_view(surface, &view);
    transform_begin(surface, &transform);
    *surface.input.two.borrow_mut() = Some(TwoFinger {
        keys: [o.key, p.key],
        pinch: Pinch::new(
            point(Points(o.x), Points(o.y)),
            point(Points(p.x), Points(p.y)),
        ),
        transform,
    });
    put(surface, o);
    true
}

fn two_finger_moved(surface: &Rc<Surface>) {
    let transform = {
        let mut two = surface.input.two.borrow_mut();
        let Some(t) = two.as_mut() else { return };
        let positions = {
            let pointers = surface.input.pointers.borrow();
            let at = |key: Key| {
                let p = pointers.iter().find(|p| p.key == key)?;
                Some(point(Points(p.x), Points(p.y)))
            };
            at(t.keys[0]).zip(at(t.keys[1]))
        };
        let Some((a, b)) = positions else { return };
        let (scale, rotation) = t.pinch.at(a, b);
        t.transform.scale = scale;
        t.transform.at = ((a.x.0 + b.x.0) / 2.0, (a.y.0 + b.y.0) / 2.0);
        t.transform.degrees = rotation.0.to_degrees();
        t.transform.clone()
    };
    transform_move(surface, &transform);
}

/// A finger of the pair lifted: the gesture ends, the other finger does
/// nothing more until it lifts.
fn end_two_finger(surface: &Rc<Surface>) {
    let Some(t) = surface.input.two.borrow_mut().take() else {
        return;
    };
    for p in surface.input.pointers.borrow_mut().iter_mut() {
        if t.keys.contains(&p.key) {
            p.mode = Mode::Free;
        }
    }
    transform_end(surface, &t.transform);
}

/// A Ctrl + wheel step of `dy` points (negative: zooms in) at `(x, y)`:
/// pinches the view under it that pinches, ending once the steps stop.
/// Returns whether a view took it.
fn wheel_zoom(surface: &Rc<Surface>, x: f32, y: f32, dy: f32) -> bool {
    let input = &surface.input;
    let root = surface.input_root();
    let generation = input.next_gen.get();
    input.next_gen.set(generation + 1);
    let taken = input.zoom.borrow_mut().take();
    let current = match taken {
        Some((t, _)) if shown_in(&root, &t.view) => Some(t),
        Some((stale, _)) => {
            transform_end(surface, &stale);
            None
        }
        None => None,
    };
    let mut t = match current {
        Some(t) => t,
        None => {
            let Some(hit) = pick(&root, x, y, true) else {
                return false;
            };
            // A zoomable scroll view nearer than a view with pinch values
            // zooms around the pointer.
            let view = chain(&hit.view).into_iter().find(|v| {
                if crate::scroll::pinches(surface, v) {
                    return true;
                }
                let s = v.state();
                transforms(&gesture_values(surface, v, s.id), s.events).0
            });
            let Some(view) = view else { return false };
            let mut t = transform_view(surface, &view);
            t.rotation = false;
            transform_begin(surface, &t);
            t
        }
    };
    t.scale *= zoom_factor(dy);
    t.at = (x, y);
    transform_move(surface, &t);
    *input.zoom.borrow_mut() = Some((t, generation));
    let weak = Rc::downgrade(surface);
    after_ms(ZOOM_IDLE, move || {
        let Some(surface) = weak.upgrade() else {
            return;
        };
        let ended = {
            let mut zoom = surface.input.zoom.borrow_mut();
            match zoom.as_ref() {
                Some((_, g)) if *g == generation => zoom.take(),
                _ => None,
            }
        };
        if let Some((t, _)) = ended {
            transform_end(&surface, &t);
        }
    });
    true
}

/// The scale a Ctrl + wheel scroll of `dy` points pinches by: one notch is
/// one [`input::ZOOM_STEP`], scrolling up zooms in.
fn zoom_factor(dy: f32) -> f32 {
    input::zoom_factor(dy / ZOOM_NOTCH.0)
}

// --- Hover --------------------------------------------------------------------------

/// A repick waits this long after the last scroll step (ms): each repick
/// is a full hit test, and a scroll calls `content_moved` per step — the
/// burst re-arms the deadline so the pick lands once, when it settles.
const REPICK_MS: f64 = 120.0;

fn root_view(surface: &Surface, root: NodeId) -> Option<NshView> {
    if root == ROOT_ID {
        Some(surface.root.clone())
    } else {
        crate::app_window::root_view(surface, root)
    }
}

/// Returns the cached pen metadata for `root_id` with zero pressure (keeping
/// tilt) when the resting pointer in `root_id` is a pen.
fn zero_pressure_pen(surface: &Surface, root_id: NodeId) -> Option<PenPointer> {
    if !surface
        .input
        .last
        .get()
        .is_some_and(|(w, _, _)| w == root_id)
    {
        return None;
    }
    surface.input.last_pen.get().map(|pen| PenPointer {
        pressure: Some(0.0),
        tilt: pen.tilt,
    })
}

/// Clears retained pointer ownership and hover state inside `root` without
/// affecting other windows of the surface.
fn clear_root_pointer(
    surface: &Surface,
    root: &NshView,
    fallback: (f32, f32),
    modifiers: Modifiers,
    pen: Option<PenPointer>,
) {
    let root_id = root.id();
    let at = match surface.input.last.get() {
        Some((w, lx, ly)) if w == root_id => {
            surface.input.last.set(None);
            surface.input.last_key.set(Key::Mouse);
            surface.input.last_pen.set(None);
            (lx, ly)
        }
        _ => fallback,
    };
    if surface
        .input
        .hover_target
        .borrow()
        .as_ref()
        .is_some_and(|v| holds(root, v))
    {
        surface.input.hover_target.borrow_mut().take();
    }
    let remaining_hovered: Option<Vec<NshView>> = {
        let hovered = surface.input.hovered.borrow();
        hovered.iter().any(|v| holds(root, v)).then(|| {
            hovered
                .iter()
                .filter(|v| !holds(root, v))
                .cloned()
                .collect()
        })
    };
    if let Some(remaining) = remaining_hovered {
        set_hovered(surface, remaining, at, modifiers, None, pen);
    }
    if surface
        .input
        .link_hovered
        .borrow()
        .as_ref()
        .is_some_and(|(v, _)| holds(root, v))
    {
        hover_link(surface, None, at, modifiers, None, pen, false);
    }
    if surface
        .input
        .hover_item
        .borrow()
        .as_ref()
        .is_some_and(|item| holds(root, item.view()))
    {
        if let Some(rc) = Surface::by_key(surface.key()) {
            set_hover_item(&rc, None, Key::Mouse, fallback, modifiers, true);
        } else {
            surface.input.hover_item.borrow_mut().take();
            surface.input.hover_item_key.set(Key::Mouse);
        }
    }
}

/// The resting pointer and the root view of the window that owns it, when
/// that window is eligible for a hover/cursor repick.
fn pointer_root(surface: &Surface) -> Option<((f32, f32), NshView)> {
    let (root_id, x, y) = surface.input.last.get()?;
    let (root, hwnd) = if root_id == ROOT_ID {
        (surface.root.clone(), surface.hwnd())
    } else {
        let root = crate::app_window::root_view(surface, root_id)?;
        let hwnd = crate::app_window::hwnd_of(surface, root_id)?;
        (root, hwnd)
    };
    let input = &surface.input;
    if input.mouse_buttons.get() != 0
        || input
            .pointers
            .borrow()
            .iter()
            .any(|p| matches!(p.key, Key::Mouse | Key::Pen(_)))
        || !input.raw.borrow().is_empty()
        || input.window_press.borrow().is_some()
    {
        return None;
    }
    if !hwnd.is_invalid() {
        if crate::window::shell(hwnd).is_some_and(|s| s.sizing.get()) {
            return None;
        }
        if !surface.testing()
            && (!crate::window::is_paintable(hwnd)
                || crate::window::is_transparent_to_mouse(hwnd)
                || !crate::window::cursor_over(surface, hwnd))
        {
            return None;
        }
    }
    Some(((x, y), root))
}

/// Content moved under a stationary pointer (a mount batch, a scroll step,
/// or a settled geometry transition/animation).
///
/// A scroll step (`scrolled: Some(scroll)`) immediately clears hover for
/// scrolled descendants that actually moved out from under the pointer so
/// stale hover styles and tooltips do not linger mid-scroll, while leaving
/// discovery of newly entered targets to a single debounced trailing repick.
/// Non-scroll changes coalesce into one repick on the next message-loop turn.
pub(crate) fn content_moved(surface: &Surface, scrolled: Option<&NshView>) {
    let input = &surface.input;
    let Some(((x, y), root)) = pointer_root(surface) else {
        return;
    };
    if let Some(scroll) = scrolled
        && holds(&root, scroll)
    {
        let mut traced: Option<(NshView, Option<(f32, f32)>)> = None;
        let kept = {
            let hovered = input.hovered.borrow();
            let in_scroll = |v: &NshView| v != scroll && holds(scroll, v);
            if hovered.first().is_some_and(in_scroll) {
                let target = input.hover_target.borrow().clone();
                let leaf = target
                    .as_ref()
                    .filter(|t| holds(&hovered[0], t))
                    .unwrap_or(&hovered[0]);
                let has_target = target.as_ref().is_some_and(|t| std::ptr::eq(leaf, t));
                let (views, in_bounds, direct) = trace_hit(leaf, &root, x, y);
                traced = Some((leaf.clone(), direct));
                let moved = if has_target && direct.is_some() {
                    0
                } else {
                    let mut idx = 0;
                    hovered
                        .iter()
                        .take_while(|view| {
                            if !in_scroll(view) {
                                return false;
                            }
                            while idx < views.len() && &views[idx] != *view {
                                idx += 1;
                            }
                            !in_bounds.get(idx).copied().unwrap_or(false)
                        })
                        .count()
                };
                (moved > 0).then(|| hovered[moved..].to_vec())
            } else {
                None
            }
        };
        let modifiers = crate::window::modifiers();
        let pen = zero_pressure_pen(surface, root.id());
        if let Some(kept) = kept {
            input.hover_target.borrow_mut().take();
            set_hovered(surface, kept, (x, y), modifiers, None, pen);
        }
        let leaves_link = input
            .link_hovered
            .borrow()
            .as_ref()
            .is_some_and(|(view, link)| {
                if view == scroll || !holds(scroll, view) {
                    return false;
                }
                let direct = match &traced {
                    Some((leaf, direct)) if leaf == view => *direct,
                    _ => trace_hit(view, &root, x, y).2,
                };
                !direct.is_some_and(|(lx, ly)| {
                    link_at_local(view, lx, ly).is_some_and(|hit| hit.node == link.node)
                })
            });
        if leaves_link {
            hover_link(surface, None, (x, y), modifiers, None, pen, false);
        }
        let leaves_item = input.hover_item.borrow().as_ref().is_some_and(|item| {
            let view = item.view();
            if view == scroll || !holds(scroll, view) {
                return false;
            }
            let direct = match &traced {
                Some((leaf, direct)) if leaf == view => *direct,
                _ => trace_hit(view, &root, x, y).2,
            };
            match (direct, item) {
                (Some((lx, ly)), Item::Hosted(_, native)) => {
                    let r = native.rect;
                    !native.item.hit(
                        lx - r.origin.x.0,
                        ly - r.origin.y.0,
                        (r.size.width.0, r.size.height.0),
                    )
                }
                (Some(_), _) => false,
                (None, _) => true,
            }
        });
        if leaves_item && let Some(rc) = Surface::by_key(surface.key()) {
            set_hover_item(&rc, None, Key::Mouse, (x, y), modifiers, true);
        }
    }
    let t = surface.real_now_ms();
    let armed = input.repick.replace(true);
    let at = repick_deadline(armed, input.repick_at.get(), t, scrolled.is_some());
    input.repick_at.set(at);
    if armed {
        return;
    }
    let generation = input.repick_gen.get().wrapping_add(1);
    input.repick_gen.set(generation);
    schedule_repick(surface, (at - t).max(0.0), generation);
}

/// When the repick lands, `content_moved` at `t`: a scroll step pushes it
/// [`REPICK_MS`] on; a batch or animation settle keeps an armed one's
/// deadline (batches arriving during a scroll do not push it out for good
/// nor fire early), else it picks on the next turn.
fn repick_deadline(armed: bool, at: f64, t: f64, scrolled: bool) -> f64 {
    if scrolled {
        t + REPICK_MS
    } else if armed {
        at
    } else {
        t
    }
}

fn schedule_repick(surface: &Surface, wait_ms: f64, generation: u64) {
    let key = surface.key();
    if wait_ms <= 0.0 {
        surface.ui_thread().invoke(move || repick(key, generation));
    } else if !after_ms(wait_ms.ceil().max(1.0) as u64, move || {
        repick(key, generation);
    }) {
        surface.input.repick.set(false);
    }
}

/// The armed repick: waits out the deadline `content_moved` keeps pushing
/// while content scrolls under the mouse, then updates hover and cursor once.
fn repick(key: u64, generation: u64) {
    let Some(surface) = Surface::by_key(key) else {
        return;
    };
    if !surface.input.repick.get() || surface.input.repick_gen.get() != generation {
        return;
    }
    let wait = surface.input.repick_at.get() - surface.real_now_ms();
    if wait > 1.0 {
        if !after_ms(wait.ceil().max(2.0) as u64, move || {
            repick(key, generation);
        }) {
            surface.input.repick.set(false);
        }
        return;
    }
    surface.input.repick.set(false);
    if let Some(((x, y), root)) = pointer_root(&surface) {
        let _root_guard = (root.id() != ROOT_ID)
            .then(|| crate::app_window::enter(&surface, root.id()))
            .flatten();
        hover_in(
            &surface,
            &root,
            None,
            x,
            y,
            crate::window::modifiers(),
            None,
            zero_pressure_pen(&surface, root.id()),
            HoverMode::Repick,
        );
        crate::window::refresh_cursor(&surface);
    }
}

/// The mouse or pen moved to `(x, y)` with `button` held: updates `HOVERED`
/// along the views under it and the hosted item under it.
enum HoverMode {
    Move,
    Repick,
    Release(Option<Item>),
}

fn hover(
    surface: &Rc<Surface>,
    key: Key,
    x: f32,
    y: f32,
    modifiers: Modifiers,
    button: Option<MouseButton>,
    pen: Option<PenPointer>,
) {
    hover_in(
        surface,
        &surface.input_root(),
        Some(key),
        x,
        y,
        modifiers,
        button,
        pen,
        HoverMode::Move,
    );
}

/// Updates `HOVERED`, link hover, and hosted-item hover under `(x, y)` in
/// `root`. `real_move` is true for actual mouse or pen motion (which also
/// reveals scroll thumbs and forwards moves to hovered links/items) and false
/// for content-driven repicks.
#[allow(clippy::too_many_arguments)]
fn hover_in(
    surface: &Rc<Surface>,
    root: &NshView,
    key: Option<Key>,
    x: f32,
    y: f32,
    modifiers: Modifiers,
    button: Option<MouseButton>,
    pen: Option<PenPointer>,
    mode: HoverMode,
) {
    let input = &surface.input;
    if input.js_block.get() {
        return;
    }
    let real_move = matches!(mode, HoverMode::Move);
    let tracking = !input.hover_tracked.borrow().is_empty() || !input.hovered.borrow().is_empty();
    let pressed = key.is_some_and(|k| input.pointers.borrow().iter().any(|p| p.key == k));
    let hit = pick(root, x, y, true);
    // Reveal only the scroll thumb under the pointer, including in nested scroll views.
    if real_move && let Some(hit) = &hit {
        for v in chain(&hit.view)
            .iter()
            .filter(|v| v.kind() == ViewKind::Scroll)
        {
            let (lx, ly) = local(v, x, y);
            crate::scroll::hovered(surface, v, lx, ly);
        }
    }
    if tracking {
        let (target, views) = match &hit {
            Some(hit) => {
                let views = chain(&hit.view).into_iter().filter(hoverable).collect();
                (Some(hit.view.clone()), views)
            }
            None => (None, Vec::new()),
        };
        *input.hover_target.borrow_mut() = target;
        set_hovered(surface, views, (x, y), modifiers, button, pen);
    }
    // The same pick says which link of a text the pointer is over.
    let link = hit
        .as_ref()
        .filter(|h| h.item.is_none())
        .and_then(|h| link_under(&h.view, x, y).map(|l| (h.view.clone(), l)));
    hover_link(surface, link, (x, y), modifiers, button, pen, real_move);
    // While this pointer is down, its moves go to what it pressed.
    if !pressed {
        let item = hit.and_then(|h| h.item.map(|n| Item::Hosted(h.view, n)));
        let hover_key = key.unwrap_or_else(|| input.last_key.get());
        set_hover_item_with(surface, item, hover_key, (x, y), modifiers, mode);
    }
}

/// The views under the pointer at `at` (root coordinates) are `views`
/// (innermost first): those it left hear so from the inside out, then
/// those it came over from the outside in, as with the DOM's
/// `pointerleave` / `pointerenter`.
fn set_hovered(
    surface: &Surface,
    views: Vec<NshView>,
    at: (f32, f32),
    modifiers: Modifiers,
    button: Option<MouseButton>,
    pen: Option<PenPointer>,
) {
    if views.is_empty() {
        surface.input.hover_target.borrow_mut().take();
    }
    let old = std::mem::replace(&mut *surface.input.hovered.borrow_mut(), views.clone());
    let (left, entered) = input::hover_changes(&old, &views);
    for v in left {
        set_state(surface, v, HOVERED, false);
        hover_event(
            surface,
            v,
            EventKind::MouseLeave,
            at,
            modifiers,
            button,
            pen,
        );
    }
    for v in entered {
        set_state(surface, v, HOVERED, true);
        hover_event(
            surface,
            v,
            EventKind::MouseEnter,
            at,
            modifiers,
            button,
            pen,
        );
    }
}

/// The link of `view`'s text at `(lx, ly)` (view coordinates), if any.
fn link_at_local(view: &NshView, lx: f32, ly: f32) -> Option<nsh_core::TextLink> {
    let s = view.state();
    let text = s.text.as_ref()?;
    if text.text.links.is_empty() {
        return None;
    }
    crate::text::char_at(&s, lx, ly).and_then(|i| text.text.link_at(i).copied())
}

/// The link of `view`'s text under the mouse at `(x, y)` (root
/// coordinates), if any.
fn link_under(view: &NshView, x: f32, y: f32) -> Option<nsh_core::TextLink> {
    if view
        .state()
        .text
        .as_ref()
        .is_none_or(|t| t.text.links.is_empty())
    {
        return None;
    }
    let (lx, ly) = local(view, x, y);
    link_at_local(view, lx, ly)
}

/// The pointer at `at` (root coordinates) is over `link` of a text view
/// (none: no link): a link listening hears `onMouseEnter` when the pointer
/// comes over its characters and `onMouseLeave` when it leaves them, as a
/// view does (the core shows a link's hint, its URL, by them).
fn hover_link(
    surface: &Surface,
    link: Option<(NshView, nsh_core::TextLink)>,
    at: (f32, f32),
    modifiers: Modifiers,
    button: Option<MouseButton>,
    pen: Option<PenPointer>,
    moved_event: bool,
) {
    let input = &surface.input;
    let same = input.link_hovered.borrow().as_ref().map(|(_, l)| l.node)
        == link.as_ref().map(|(_, l)| l.node);
    if same && !moved_event {
        return;
    }
    let moved = same.then_some(EventKind::MouseMove);
    let old = if same {
        None
    } else {
        input.link_hovered.replace(link.clone())
    };
    for (kind, hovered) in [
        (EventKind::MouseLeave, old),
        (moved.unwrap_or(EventKind::MouseEnter), link),
    ] {
        // A move tells a link that hears the pointer coming (its hint
        // follows the pointer while it waits).
        let listens = |l: &nsh_core::TextLink| {
            l.events.contains(if kind == EventKind::MouseMove {
                EventKind::MouseEnter
            } else {
                kind
            })
        };
        if let Some((view, l)) = hovered
            && listens(&l)
        {
            surface.event(
                l.node,
                kind,
                mouse_payload(&view, at, modifiers, button, pen),
            );
        }
    }
}

/// `onMouseEnter` / `onMouseLeave` of `view`, if it listens, with the
/// pointer at `at` (root coordinates).
fn hover_event(
    surface: &Surface,
    view: &NshView,
    kind: EventKind,
    at: (f32, f32),
    modifiers: Modifiers,
    button: Option<MouseButton>,
    pen: Option<PenPointer>,
) {
    let (id, listens) = {
        let s = view.state();
        (s.id, s.events.contains(kind))
    };
    if listens {
        surface.event(id, kind, mouse_payload(view, at, modifiers, button, pen));
    }
}

/// `onMouseMove` of the views under the pointer at `(x, y)` (root
/// coordinates) and the views they are inside, inside out, each with the
/// pointer in it, `button` held (a drag) or none. Real pointer motion and
/// modifier changes only: content re-picking must not synthesize moves.
fn mouse_moved(
    surface: &Surface,
    x: f32,
    y: f32,
    modifiers: Modifiers,
    button: Option<MouseButton>,
    pen: Option<PenPointer>,
) {
    if surface.input.mouse_tracked.borrow().is_empty() {
        return;
    }
    let Some(hit) = pick(&surface.input_root(), x, y, true) else {
        return;
    };
    for view in chain(&hit.view) {
        let id = {
            let state = view.state();
            if !state.events.contains(EventKind::MouseMove) {
                continue;
            }
            state.id
        };
        let payload = mouse_payload(&view, (x, y), modifiers, button, pen);
        surface.event(id, EventKind::MouseMove, payload);
    }
}

/// `onMouseUp` of the views under the pointer at `(x, y)` (root coordinates)
/// and the views they are inside, inside out, each with the pointer in it and
/// the button that was released. A real release only: a cancelled press is
/// not one.
fn mouse_up(
    surface: &Surface,
    x: f32,
    y: f32,
    modifiers: Modifiers,
    button: MouseButton,
    pen: Option<PenPointer>,
) {
    let Some(hit) = pick(&surface.input_root(), x, y, true) else {
        return;
    };
    for view in chain(&hit.view) {
        let id = {
            let state = view.state();
            if !state.events.contains(EventKind::MouseUp) {
                continue;
            }
            state.id
        };
        let (location_x, location_y) = local(&view, x, y);
        let event = with_pen(
            nsh_core::MouseEvent::released(
                point(Points(location_x), Points(location_y)),
                point(Points(x), Points(y)),
                modifiers.core(),
                button,
            ),
            pen,
        );
        surface.event(id, EventKind::MouseUp, EventPayload::Mouse(event));
    }
}

/// Cancels tracked non-primary presses, clears `alt_combo`, and clears retained
/// pointer ownership and hover in `root` when its window loses activation
/// (`WM_ACTIVATE` with `WA_INACTIVE`), unless activation moved to one of
/// `host`'s own overlay popups (matching macOS `window_resigned_key`).
pub(crate) fn window_deactivated(surface: &Surface, root: NodeId, host: HWND, activated: HWND) {
    surface.input.aux_clicks.borrow_mut().cancel_surface(&root);
    surface.input.alt_combo.set(false);
    if !activated.is_invalid() && crate::popup::is_popup_of_host(surface, host, activated) {
        return;
    }
    if let Some(view) = root_view(surface, root) {
        clear_root_pointer(
            surface,
            &view,
            (-1.0, -1.0),
            Modifiers::default(),
            zero_pressure_pen(surface, root),
        );
    }
}

/// The application lost activation (`WM_ACTIVATEAPP` with `false`): clears
/// `alt_combo`, any held drag-region press, tracked non-primary presses, and
/// retained pointer ownership and hover across the main root and every
/// secondary window root.
pub(crate) fn app_deactivated(surface: &Surface) {
    surface.input.alt_combo.set(false);
    surface.input.window_press.borrow_mut().take();
    let main_id = surface.root.id();
    surface
        .input
        .aux_clicks
        .borrow_mut()
        .cancel_surface(&main_id);
    clear_root_pointer(
        surface,
        &surface.root,
        (-1.0, -1.0),
        Modifiers::default(),
        zero_pressure_pen(surface, main_id),
    );
    for root in crate::app_window::roots(surface) {
        let id = root.id();
        surface.input.aux_clicks.borrow_mut().cancel_surface(&id);
        clear_root_pointer(
            surface,
            &root,
            (-1.0, -1.0),
            Modifiers::default(),
            zero_pressure_pen(surface, id),
        );
    }
}

/// A hidden or minimized window no longer owns the pointer, retained hover, or
/// an in-progress Alt shortcut sequence.
pub(crate) fn window_hidden(surface: &Surface, root: NodeId) {
    surface.input.aux_clicks.borrow_mut().cancel_surface(&root);
    surface.input.alt_combo.set(false);
    if let Some(view) = root_view(surface, root) {
        clear_root_pointer(
            surface,
            &view,
            (-1.0, -1.0),
            Modifiers::default(),
            zero_pressure_pen(surface, root),
        );
    }
}

/// A window of the app's own is closing: clears retained pointer ownership
/// and hover in its tree.
pub(crate) fn window_closed(surface: &Surface, root: &NshView) {
    surface
        .input
        .aux_clicks
        .borrow_mut()
        .cancel_surface(&root.id());
    clear_root_pointer(
        surface,
        root,
        (-1.0, -1.0),
        Modifiers::default(),
        zero_pressure_pen(surface, root.id()),
    );
}

fn aux_click_down(surface: &Surface, key: Key, x: f32, y: f32, button: AuxClickButton) {
    let root = surface.input_root();
    let Some(hit) = pick(&root, x, y, true) else {
        surface
            .input
            .aux_clicks
            .borrow_mut()
            .cancel_button(&root.id(), &key, button);
        return;
    };
    surface.input.aux_clicks.borrow_mut().press(
        root.id(),
        key,
        button,
        point(Points(x), Points(y)),
        chain(&hit.view),
    );
}

fn aux_click_up(
    surface: &Surface,
    key: Key,
    x: f32,
    y: f32,
    modifiers: Modifiers,
    button: AuxClickButton,
) {
    let root = surface.input_root();
    let release_chain = pick(&root, x, y, true)
        .map(|hit| chain(&hit.view))
        .unwrap_or_default();
    let Some(release) = surface.input.aux_clicks.borrow_mut().release(
        &root.id(),
        &key,
        button,
        point(Points(x), Points(y)),
        &release_chain,
        |view| holds(&root, view),
        |view| view.state().events.contains(EventKind::AuxClick),
    ) else {
        return;
    };
    let target_id = release.target.id();
    for view in release.listeners {
        if !holds(&root, &view) {
            continue;
        }
        let id = {
            let state = view.state();
            if !state.events.contains(EventKind::AuxClick) {
                continue;
            }
            state.id
        };
        let (location_x, location_y) = local(&view, x, y);
        let payload = EventPayload::AuxClick(
            AuxClickEvent::new(
                point(Points(location_x), Points(location_y)),
                point(Points(x), Points(y)),
                modifiers.core(),
                button,
            )
            .with_press_target(release.sequence, target_id),
        );
        surface.event(id, EventKind::AuxClick, payload);
    }
}

/// The `MouseButton` of [`PointerEvent::button`] (its index).
pub(crate) fn released_button(button: u8) -> Option<MouseButton> {
    match button {
        0 => Some(MouseButton::Left),
        1 => Some(MouseButton::Right),
        2 => Some(MouseButton::Middle),
        3 => Some(MouseButton::Back),
        4 => Some(MouseButton::Forward),
        _ => None,
    }
}

/// The pointer at `(x, y)` (root coordinates) over `view`, as its
/// `onMouseEnter` / `onMouseMove` / `onMouseLeave` hear it: the position
/// in the view (its transforms undone) and in the root view.
fn mouse_payload(
    view: &NshView,
    (x, y): (f32, f32),
    modifiers: Modifiers,
    button: Option<MouseButton>,
    pen: Option<PenPointer>,
) -> EventPayload {
    let (location_x, location_y) = local(view, x, y);
    EventPayload::Mouse(with_pen(
        nsh_core::MouseEvent::new(
            point(Points(location_x), Points(location_y)),
            point(Points(x), Points(y)),
            modifiers.core(),
            button,
        ),
        pen,
    ))
}

/// The button of [`PointerEvent::buttons`] a drag reports: the first held
/// of left, right, middle, back and forward.
fn pressed_button(buttons: u8) -> Option<MouseButton> {
    const BUTTONS: [MouseButton; 5] = [
        MouseButton::Left,
        MouseButton::Right,
        MouseButton::Middle,
        MouseButton::Back,
        MouseButton::Forward,
    ];
    BUTTONS
        .into_iter()
        .enumerate()
        .find(|(bit, _)| buttons & (1 << bit) != 0)
        .map(|(_, button)| button)
}

fn last_in(surface: &Surface, root: NodeId) -> Option<(f32, f32)> {
    match surface.input.last.get() {
        Some((window, x, y)) if window == root => Some((x, y)),
        _ => None,
    }
}

/// A modifier key went down or up (`modifiers` held now): while the mouse
/// rests over the surface with no button down, the views listening to
/// `onMouseMove` under it hear it again where it is, with the new
/// modifiers (an editor underlines a definition while Ctrl is held), as
/// they would on the next move.
fn modifiers_changed(surface: &Surface, modifiers: Modifiers) {
    let input = &surface.input;
    if input.mouse_buttons.get() != 0
        || input
            .pointers
            .borrow()
            .iter()
            .any(|p| matches!(p.key, Key::Mouse | Key::Pen(_)))
    {
        return;
    }
    if let Some((x, y)) = last_in(surface, surface.input_root().id()) {
        mouse_moved(surface, x, y, modifiers, None, input.last_pen.get());
    }
}

/// The hosted item under the mouse or pen is `item`: the one it left hears so,
/// the one under it gets the move (skipped for an unchanged item on a
/// content-driven repick).
fn set_hover_item(
    surface: &Rc<Surface>,
    item: Option<Item>,
    key: Key,
    at: (f32, f32),
    modifiers: Modifiers,
    move_same: bool,
) {
    let mode = if move_same {
        HoverMode::Move
    } else {
        HoverMode::Repick
    };
    set_hover_item_with(surface, item, key, at, modifiers, mode);
}

fn set_hover_item_with(
    surface: &Rc<Surface>,
    item: Option<Item>,
    key: Key,
    at: (f32, f32),
    modifiers: Modifiers,
    mode: HoverMode,
) {
    let old = surface.input.hover_item.borrow_mut().take();
    let same_item = |candidate: &Option<Item>| {
        old.as_ref()
            .is_some_and(|o| candidate.as_ref().is_some_and(|i| i.same(o)))
    };
    let same = same_item(&item);
    let next = match (&mode, item) {
        (HoverMode::Release(Some(released)), Some(item)) if !same && item.same(released) => None,
        (_, item) => item,
    };
    let same = same_item(&next);
    *surface.input.hover_item.borrow_mut() = next.clone();
    let next_key = if next.is_some() { key } else { Key::Mouse };
    let old_key = surface.input.hover_item_key.replace(next_key);
    if let Some(old) = old
        && !same
    {
        old.send(surface, PointerKind::Leave, at, 0, modifiers, old_key, 0);
    }
    if let Some(item) = next
        && (matches!(mode, HoverMode::Move) || !same)
    {
        item.send(surface, PointerKind::Move, at, 0, modifiers, key, 0);
    }
}

// --- Wheel and touchpad scrolling ---------------------------------------------------

/// How a scroll event scrolls.
#[derive(Debug, Clone, Copy, PartialEq)]
enum WheelInput {
    /// A mouse wheel moved by points, turned by so many notches.
    Step { notches: f32 },
    /// A precise (touchpad) scroll moved by points.
    Touchpad,
    /// The precise scroll paused: it ended.
    Stop,
}

/// The innermost scroll view at `(x, y)` that can move by `(dx, dy)`
/// (nested views fall through to outer ones at their edges). Scroll views
/// along the wheel's axis take it: a vertical wheel over a carousel
/// scrolls the page around it, as in browsers; horizontal views take
/// vertical wheels only where nothing around scrolls vertically.
fn scroll_target(surface: &Surface, x: f32, y: f32, dx: f32, dy: f32) -> Option<NshView> {
    let hit = pick(&surface.input_root(), x, y, true)?;
    let delta = nsh_core::geometry::point(Points(dx), Points(dy));
    input::scroll_target(
        chain(&hit.view),
        delta.x,
        delta.y,
        scroll_axis,
        |v| takes_delta(v, delta),
        crate::scroll::listens_to_scroll_intent,
    )
}

/// Where a touchpad scroll beginning at `(x, y)` by `(dx, dy)` goes: the
/// view [`scroll_target`] picks, and those that take its other axis.
fn touchpad_target(
    surface: &Surface,
    x: f32,
    y: f32,
    dx: f32,
    dy: f32,
) -> Option<(NshView, CrossScroll<NshView>)> {
    let hit = pick(&surface.input_root(), x, y, true)?;
    let views = chain(&hit.view);
    let delta = nsh_core::geometry::point(Points(dx), Points(dy));
    let takes = |v: &NshView| takes_delta(v, delta);
    let target = input::scroll_target(
        views.clone(),
        delta.x,
        delta.y,
        scroll_axis,
        takes,
        crate::scroll::listens_to_scroll_intent,
    );
    input::touchpad_target(views, target, delta, scroll_axis, takes_delta, |v| {
        v.kind() == ViewKind::Scroll
            && v.state()
                .scroll
                .as_ref()
                .is_some_and(|s| s.behavior.pans_freely())
    })
}

/// The axis `view` scrolls along (horizontal or not), if it scrolls. A
/// multiline input scrolls its text vertically, before the scroll views
/// around it (a textarea in browsers).
fn scroll_axis(view: &NshView) -> Option<bool> {
    match view.state().scroll.as_ref() {
        Some(s) => Some(s.horizontal),
        None => crate::text_input::scrolls_text(view).then_some(false),
    }
}

/// Whether `view` can scroll by `delta`.
fn takes_delta(view: &NshView, delta: nsh_core::Point<Points>) -> bool {
    let (dx, dy) = (delta.x.0, delta.y.0);
    (view.kind() == ViewKind::Scroll && crate::scroll::can_scroll(view, dx, dy))
        || (dx.abs() <= dy.abs() && crate::text_input::can_wheel(view, dy))
}

/// Scrolls `view` (a scroll view, or a multiline input scrolling its own
/// text) by a wheel's `(dx, dy)`.
fn scroll_wheel(surface: &Rc<Surface>, view: &NshView, dx: f32, dy: f32) {
    if view.kind() == ViewKind::Scroll {
        crate::scroll::wheel(surface, view, dx, dy);
    } else {
        crate::text_input::wheel(view, dy);
    }
}

/// Whether `view` is still shown inside `root`.
fn shown_in(root: &NshView, view: &NshView) -> bool {
    if !view.attached() {
        return false;
    }
    let mut current = Some(view.clone());
    let mut in_root = false;
    while let Some(v) = current {
        if &v == root {
            in_root = true;
        }
        {
            let s = v.state();
            if s.style.hidden || s.concealed {
                return false;
            }
        }
        current = v.parent_view();
    }
    in_root
}

/// Whether a native wheel or touchpad scroll is currently latched inside `root`.
fn wheel_latched_in(input: &Input, root: &NshView, horizontal: bool, time: f64) -> bool {
    input
        .wheel
        .borrow()
        .as_ref()
        .is_some_and(|w| shown_in(root, &w.view))
        || input
            .latch
            .borrow()
            .as_ref()
            .is_some_and(|(view, h, last)| {
                latch_holds(*h, *last, horizontal, time) && shown_in(root, view)
            })
}

/// A scroll event at `(x, y)` (`time` in ms); returns whether a scroll
/// view took it.
fn wheel_input(
    surface: &Rc<Surface>,
    x: f32,
    y: f32,
    dx: f32,
    dy: f32,
    time: f64,
    kind: WheelInput,
) -> bool {
    let input = &surface.input;
    match kind {
        WheelInput::Step { notches } => {
            if dx == 0.0 && dy == 0.0 {
                return false;
            }
            // One scroll stays on its view, as in browsers: an inner view
            // passing under the pointer does not take it over, and the view
            // reaching its edge does not hand the rest to an outer one.
            let root = surface.input_root();
            let horizontal = dx.abs() > dy.abs();
            let latched = match &*input.latch.borrow() {
                Some((view, h, last))
                    if latch_holds(*h, *last, horizontal, time) && shown_in(&root, view) =>
                {
                    Some(view.clone())
                }
                _ => None,
            };
            let Some(view) = latched.or_else(|| scroll_target(surface, x, y, dx, dy)) else {
                input.latch.borrow_mut().take();
                return false;
            };
            *input.latch.borrow_mut() = Some((view.clone(), horizontal, time));
            if crate::scroll::listens_to_scroll_intent(&view) {
                surface.event(
                    view.id(),
                    EventKind::ScrollIntent,
                    EventPayload::Map(vec![("intent", PayloadValue::Str("scroll".into()))]),
                );
            }
            // Lines of 16 points (`WM_MOUSEWHEEL`'s default), or the view's
            // own (`wheelLineHeight`); a `smoothWheel` view glides them on
            // Chromium's curve, a `wheelMomentum` one with momentum.
            let notch = if view.kind() == ViewKind::Scroll {
                let line = nsh_core::geometry::point(Points(16.0), Points(16.0));
                let turned = Notches::new(notches, time);
                crate::scroll::wheel_notch(surface, &view, dx, dy, line, turned)
            } else {
                Some((dx, dy))
            };
            let Some((dx, dy)) = notch else {
                return true;
            };
            if view.kind() == ViewKind::Scroll && !surface.environment.get().reduce_motion {
                // A notch glides, as in Windows' own apps and browsers
                // (unless the system's animations are off).
                crate::scroll::wheel_step(surface, &view, dx, dy);
            } else {
                // Without a begin, the scroll module takes it as a mouse
                // wheel: it settles (and snaps) by itself once the notches
                // stop.
                scroll_wheel(surface, &view, dx, dy);
            }
            true
        }
        WheelInput::Touchpad => {
            let root = surface.input_root();
            if dx == 0.0 && dy == 0.0 {
                return input
                    .wheel
                    .borrow()
                    .as_ref()
                    .is_some_and(|w| shown_in(&root, &w.view));
            }
            let stale = {
                let mut wheel = input.wheel.borrow_mut();
                if wheel.as_ref().is_some_and(|w| !shown_in(&root, &w.view)) {
                    wheel.take()
                } else {
                    None
                }
            };
            if let Some(w) = stale {
                settle_wheel(surface, &w);
            }
            if input.wheel.borrow().is_none() {
                let Some((view, cross)) = touchpad_target(surface, x, y, dx, dy) else {
                    return false;
                };
                *input.wheel.borrow_mut() = Some(Wheel {
                    view: view.clone(),
                    cross,
                    last: time,
                });
                if view.kind() == ViewKind::Scroll {
                    crate::scroll::wheel_begin(surface, &view);
                }
                watch_touchpad(surface);
            }
            // Windows sends the two axes as events of their own: each goes
            // to the view that scrolls its way.
            let (view, step) = {
                let mut wheel = input.wheel.borrow_mut();
                let Some(w) = wheel.as_mut() else {
                    return false;
                };
                w.last = time;
                let delta = nsh_core::geometry::point(Points(dx), Points(dy));
                (w.view.clone(), w.cross.step(delta, takes_delta))
            };
            if step.own != nsh_core::Point::default() {
                scroll_wheel(surface, &view, step.own.x.0, step.own.y.0);
            }
            if let Some((across, by)) = step.across {
                if step.joins {
                    crate::scroll::wheel_begin(surface, &across);
                }
                crate::scroll::wheel(surface, &across, by.x.0, by.y.0);
            }
            true
        }
        WheelInput::Stop => {
            let Some(w) = input.wheel.borrow_mut().take() else {
                return false;
            };
            settle_wheel(surface, &w);
            true
        }
    }
}

/// Precise scroll `wheel` ended. The system glides on by itself (its
/// inertia comes as more deltas, which the scroll took): no velocity to
/// add, and a snapping view settles where it came to rest.
fn settle_wheel(surface: &Rc<Surface>, wheel: &Wheel) {
    if wheel.view.kind() == ViewKind::Scroll {
        crate::scroll::wheel_settle(surface, &wheel.view);
    }
    if let Some(across) = wheel.cross.joined() {
        crate::scroll::wheel_settle(surface, across);
    }
}

/// Watches the precise scroll for the pause that ends it.
fn watch_touchpad(surface: &Rc<Surface>) {
    if surface.input.wheel_watch.replace(true) {
        return;
    }
    check_touchpad(surface, TOUCHPAD_IDLE);
}

fn check_touchpad(surface: &Rc<Surface>, ms: f64) {
    let weak = Rc::downgrade(surface);
    after_ms(ms.ceil() as u64, move || {
        let Some(surface) = weak.upgrade() else {
            return;
        };
        let now = surface.clock() * 1000.0;
        let last = surface.input.wheel.borrow().as_ref().map(|w| w.last);
        match touchpad_wait(last, now) {
            Some(wait) => check_touchpad(&surface, wait),
            None => {
                surface.input.wheel_watch.set(false);
                if last.is_some() {
                    wheel_input(&surface, 0.0, 0.0, 0.0, 0.0, now, WheelInput::Stop);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    /// A hosted item that takes the pointer everywhere in its rect.
    struct Taker;
    impl Hosted for Taker {
        fn draw(&self, _cx: &mut crate::render::DrawCx<'_>, _size: (f32, f32)) {}
        fn hit(&self, _x: f32, _y: f32, _size: (f32, f32)) -> bool {
            true
        }
    }

    /// Coverage follows paint order: a sibling painted before the panel
    /// does not cover it, one painted after does, a hosted item of an
    /// ancestor paints over it, and the panel's own subtree never does.
    #[test]
    fn cover_follows_paint_order() {
        use crate::geom::rect;

        let root = NshView::new(ROOT_ID, ViewKind::View);
        root.state_mut().frame = rect(0.0, 0.0, 300.0, 300.0);
        view(&root, 2, ViewKind::View, rect(10.0, 10.0, 100.0, 100.0));
        let panel = view(&root, 3, ViewKind::Native, rect(50.0, 50.0, 100.0, 100.0));
        view(&panel, 4, ViewKind::View, rect(0.0, 0.0, 40.0, 40.0));
        view(&root, 5, ViewKind::View, rect(100.0, 100.0, 100.0, 100.0));

        assert!(!is_covered(&root, &panel, 20.0, 20.0), "painted before");
        assert!(!is_covered(&root, &panel, 70.0, 70.0), "inside the panel");
        assert!(!is_covered(&root, &panel, 120.0, 60.0), "panel alone");
        assert!(is_covered(&root, &panel, 140.0, 140.0), "painted after");

        let root = NshView::new(ROOT_ID, ViewKind::View);
        root.state_mut().frame = rect(0.0, 0.0, 300.0, 300.0);
        let panel = view(&root, 3, ViewKind::Native, rect(10.0, 10.0, 100.0, 100.0));
        let taker: Rc<dyn Hosted> = Rc::new(Taker);
        root.set_native(&taker, rect(10.0, 10.0, 100.0, 100.0));
        assert!(is_covered(&root, &panel, 20.0, 20.0), "ancestor's item");
    }

    #[test]
    fn a_cancelled_pan_reports_cancellation_with_its_final_values() {
        let payload = pan_event(
            (12.0, 30.0),
            (4.0, 150.0),
            (0.0, 900.0),
            None,
            Some(150.0),
            true,
        );
        assert_eq!(
            payload,
            EventPayload::PanCancelled {
                origin: point(Points(12.0), Points(30.0)),
                translation: point(Points(4.0), Points(150.0)),
                velocity_x: 0.0,
                velocity_y: 900.0,
                value_x: None,
                value_y: Some(Points(150.0)),
            }
        );
        assert!(matches!(
            pan_event((0.0, 0.0), (1.0, 2.0), (3.0, 4.0), None, None, false),
            EventPayload::Pan { .. }
        ));
    }

    use nsh_core::{Bounds, EdgeInsets, Points, TransformKind};

    use super::*;
    use crate::view::Hosted;

    fn view(parent: &NshView, id: NodeId, kind: ViewKind, frame: Bounds<Points>) -> NshView {
        let v = NshView::new(id, kind);
        v.state_mut().frame = frame;
        v.insert_before(parent, None);
        v
    }

    fn root() -> NshView {
        let root = NshView::new(ROOT_ID, ViewKind::View);
        root.state_mut().frame = crate::geom::rect(0.0, 0.0, 400.0, 400.0);
        root.set_invalidate(Rc::new(|_| {}));
        root
    }

    fn at(root: &NshView, x: f32, y: f32) -> Option<NodeId> {
        pick(root, x, y, true).map(|h| h.view.id())
    }

    use crate::geom::rect;

    #[test]
    fn touch_event_timestamps_stay_in_milliseconds() {
        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        let listener = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(0.0, 0.0, 400.0, 400.0),
        );
        listener.state_mut().events.set(EventKind::Touch, true);
        surface.record_events();
        let event = |kind, x, y, time, buttons| PointerEvent {
            kind,
            x,
            y,
            button: 0,
            buttons,
            pointer: 3,
            touch: true,
            pen: false,
            time,
            clicks: 1,
            modifiers: Modifiers::default(),
        };
        pointer(&surface, event(PointerKind::Down, 10.0, 20.0, 1.0, 1));
        pointer(&surface, event(PointerKind::Move, 30.0, 40.0, 2.0, 1));
        pointer(&surface, event(PointerKind::Up, 60.0, 80.0, 3.0, 0));
        let timestamps: Vec<f64> = surface
            .take_events()
            .into_iter()
            .filter_map(|(_, _, payload)| match payload {
                EventPayload::Touch(touch) => Some(touch.timestamp),
                _ => None,
            })
            .collect();
        assert_eq!(timestamps, [1000.0, 2000.0, 3000.0]);

        let sample = |merged| PenSample {
            pen: true,
            pressure: Some(0.5),
            tilt: (1.0, 2.0),
            eraser: false,
            barrel: false,
            merged,
        };
        set_pen_sample(3, Some(sample(Vec::new())));
        pointer(&surface, event(PointerKind::Down, 10.0, 20.0, 4.0, 1));
        set_pen_sample(
            3,
            Some(sample(vec![MergedSample {
                x: 35.0,
                y: 45.0,
                pressure: Some(0.25),
                tilt: (1.0, 2.0),
                time: 4.5,
            }])),
        );
        pointer(&surface, event(PointerKind::Move, 40.0, 50.0, 5.0, 1));
        pointer(&surface, event(PointerKind::Cancel, 90.0, 100.0, 6.0, 0));
        set_pen_sample(3, None);
        let touches: Vec<_> = surface
            .take_events()
            .into_iter()
            .filter_map(|(_, _, payload)| match payload {
                EventPayload::Touch(touch) => Some(*touch),
                _ => None,
            })
            .collect();
        assert_eq!(
            touches.iter().map(|t| t.timestamp).collect::<Vec<_>>(),
            [4000.0, 5000.0, 6000.0]
        );
        let moved = touches[1].points.iter().find(|p| p.changed).unwrap();
        assert_eq!(moved.coalesced.len(), 1);
        assert_eq!(moved.coalesced[0].timestamp, 4500.0);
        assert_eq!(touches[2].phase, TouchPhase::Cancel);
    }

    /// A finger's quick taps on a view count up in its presses' `clicks`, as
    /// on iOS and Android.
    #[test]
    fn a_fingers_consecutive_taps_count_up() {
        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        for (id, y) in [(2, 0.0), (4, 100.0)] {
            let v = view(
                &surface.root,
                id,
                ViewKind::View,
                rect(0.0, y, 200.0, 100.0),
            );
            v.state_mut().events.set(EventKind::Press, true);
            v.state_mut().events.set(EventKind::PressDown, true);
        }
        surface.record_events();
        // SAFETY: a plain system query.
        let interval = f64::from(unsafe { GetDoubleClickTime() }) / 1000.0;
        let send = |kind, finger, x, y, time| {
            pointer(
                &surface,
                PointerEvent {
                    kind,
                    x,
                    y,
                    button: 0,
                    buttons: u8::from(kind != PointerKind::Up),
                    pointer: finger,
                    touch: true,
                    pen: false,
                    time,
                    // What the window sends for every finger.
                    clicks: 1,
                    modifiers: Modifiers::default(),
                },
            );
            let clicks = |events: Vec<(NodeId, EventKind, EventPayload)>| {
                events
                    .into_iter()
                    .filter_map(|(_, _, payload)| match payload {
                        EventPayload::Press(press) => Some(press.clicks),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            clicks(surface.take_events())
        };
        let tap = |x, y, time| {
            let mut clicks = send(PointerKind::Down, 3, x, y, time);
            clicks.extend(send(PointerKind::Up, 3, x, y, time + 0.02));
            clicks
        };
        // Quick taps at one place (as near as a finger lands), a pause: the
        // press in and the press of each.
        let quick = interval / 2.0;
        assert_eq!(tap(50.0, 50.0, 0.0), [1, 1]);
        assert_eq!(tap(62.0, 56.0, quick), [2, 2]);
        assert_eq!(tap(50.0, 50.0, quick + interval + 0.1), [1, 1]);
        // Elsewhere on the view, then on another one close by.
        assert_eq!(tap(50.0, 50.0, 100.0), [1, 1]);
        assert_eq!(tap(150.0, 95.0, 100.0 + quick), [1, 1]);
        assert_eq!(tap(150.0, 105.0, 100.0 + interval), [1, 1]);
        // A tap on nothing pressable between two breaks the run.
        assert_eq!(tap(50.0, 50.0, 150.0), [1, 1]);
        assert!(tap(300.0, 300.0, 150.05).is_empty());
        assert_eq!(tap(50.0, 50.0, 150.1), [1, 1]);
        // Two fingers down together are no double tap.
        assert_eq!(send(PointerKind::Down, 3, 50.0, 50.0, 200.0), [1]);
        assert_eq!(send(PointerKind::Down, 4, 55.0, 50.0, 200.01), [1]);
        assert_eq!(send(PointerKind::Up, 3, 50.0, 50.0, 200.02), [1]);
        assert_eq!(send(PointerKind::Up, 4, 55.0, 50.0, 200.03), [1]);
        // A drag is no tap to count on from.
        assert_eq!(send(PointerKind::Down, 3, 50.0, 50.0, 300.0), [1]);
        send(PointerKind::Move, 3, 50.0, 80.0, 300.01);
        send(PointerKind::Up, 3, 50.0, 80.0, 300.02);
        assert_eq!(tap(50.0, 50.0, 300.0 + quick), [1, 1]);
        // Nor is a long press.
        assert_eq!(send(PointerKind::Down, 3, 50.0, 50.0, 400.0), [1]);
        let long = |p: &mut Pointer| p.press.as_mut().unwrap().long = true;
        surface
            .input
            .pointers
            .borrow_mut()
            .iter_mut()
            .for_each(long);
        assert!(send(PointerKind::Up, 3, 50.0, 50.0, 400.02).is_empty());
        assert_eq!(tap(50.0, 50.0, 400.0 + quick), [1, 1]);
    }

    /// Selectable text shows its edit menu, unless its selectable view, or
    /// a view between them, listens to `onContextMenu`, which hears the
    /// menu asked for instead; a listener around the selectable view does
    /// not take it.
    #[test]
    fn a_selectable_views_listener_takes_its_texts_menu() {
        let root = root();
        let row = view(&root, 2, ViewKind::View, rect(0.0, 0.0, 200.0, 100.0));
        let area = view(&row, 4, ViewKind::View, rect(0.0, 0.0, 200.0, 100.0));
        area.state_mut().props.selectable_view = true;
        let block = view(&area, 6, ViewKind::View, rect(0.0, 0.0, 200.0, 40.0));
        let text = view(&block, 8, ViewKind::Text, rect(0.0, 0.0, 200.0, 20.0));
        assert!(menu_area(&text).is_none());
        row.state_mut().events.set(EventKind::ContextMenu, true);
        assert!(menu_area(&text).is_none());
        area.state_mut().events.set(EventKind::ContextMenu, true);
        assert!(menu_area(&text).is_some());
        // The app's menu is for that area: its edit roles act on it.
        assert!(menu_area(&text).is_some_and(|a| a == area));
        area.state_mut().events.set(EventKind::ContextMenu, false);
        block.state_mut().events.set(EventKind::ContextMenu, true);
        assert!(menu_area(&text).is_some());
        // Selectable text in no selectable view keeps its own menu.
        let alone = view(&row, 10, ViewKind::Text, rect(0.0, 50.0, 200.0, 20.0));
        assert!(menu_area(&alone).is_none());
        // A field's own menu edits the field, even inside a listening area.
        area.state_mut().events.set(EventKind::ContextMenu, true);
        let input = view(&area, 12, ViewKind::Input, rect(0.0, 60.0, 200.0, 20.0));
        input.state_mut().events.set(EventKind::ContextMenu, true);
        assert!(menu_area(&input).is_none());
    }

    /// A JS responder inside the selectable view the mouse selects in (an
    /// app scroll bar's thumb over a `TextView`) takes the drag: the press
    /// stops selecting, as on macOS. One around the area leaves it be.
    #[test]
    fn a_responder_inside_the_selection_stops_selecting() {
        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        let area = view(
            &surface.root,
            4,
            ViewKind::View,
            rect(0.0, 0.0, 200.0, 200.0),
        );
        area.state_mut().props.selectable_view = true;
        let scroll = view(&area, 6, ViewKind::View, rect(0.0, 0.0, 200.0, 200.0));
        let bar = view(&scroll, 8, ViewKind::View, rect(188.0, 0.0, 12.0, 200.0));
        let event = |kind, x: f32, y: f32| PointerEvent {
            kind,
            x,
            y,
            button: 0,
            buttons: if kind == PointerKind::Up { 0 } else { 1 },
            pointer: 1,
            touch: false,
            pen: false,
            time: 0.0,
            clicks: 1,
            modifiers: Modifiers::default(),
        };
        let selecting = || {
            surface
                .input
                .pointers
                .borrow()
                .iter()
                .any(|p| matches!(p.item, Some(Item::Area(..) | Item::Text(_))))
        };
        for (responder, stops) in [(&bar, true), (&surface.root.clone(), false)] {
            pointer(&surface, event(PointerKind::Down, 194.0, 20.0));
            pointer(&surface, event(PointerKind::Move, 194.0, 60.0));
            assert!(selecting());
            command(
                &surface,
                Some(responder),
                &Command::SetJsResponder { block: true },
            );
            assert_eq!(selecting(), !stops, "responder {}", responder.id());
            pointer(&surface, event(PointerKind::Move, 194.0, 100.0));
            assert_eq!(selecting(), !stops, "responder {}", responder.id());
            pointer(&surface, event(PointerKind::Up, 194.0, 100.0));
            command(&surface, None, &Command::ClearJsResponder);
        }
    }

    /// A click on a text field starts a press on its `Input` when it
    /// listens (a combobox opens its list), never on a view around it.
    /// A text field with `pointerEvents: "none"` (a RichEditor's keyboard
    /// sink) stays a Tab stop, as in CSS (#7229); a custom view with it
    /// does not, since the pointer could not reach it.
    #[test]
    fn tab_stops_keep_a_field_the_pointer_passes() {
        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        let stop = |id, y| {
            let v = view(&surface.root, id, ViewKind::View, rect(0.0, y, 200.0, 40.0));
            v.state_mut().events.set(EventKind::Press, true);
            v
        };
        let before = stop(2, 0.0);
        let sink = view(
            &surface.root,
            3,
            ViewKind::Input,
            rect(0.0, 50.0, 1.0, 20.0),
        );
        sink.state_mut().props.pointer_events = PointerEvents::None;
        let passed = stop(4, 80.0);
        passed.state_mut().props.pointer_events = PointerEvents::None;
        let after = stop(5, 130.0);
        let mut stops = Vec::new();
        collect_stops(&surface.root, None, &mut stops);
        assert_eq!(stops, vec![before, sink, after]);
    }

    #[test]
    fn a_click_on_an_input_presses_only_the_input() {
        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        let row = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(0.0, 0.0, 400.0, 100.0),
        );
        row.state_mut().events.set(EventKind::Press, true);
        let listening = view(&row, 4, ViewKind::Input, rect(0.0, 0.0, 200.0, 40.0));
        listening.state_mut().events.set(EventKind::Press, true);
        view(&row, 6, ViewKind::Input, rect(0.0, 50.0, 200.0, 40.0));
        let pressed = |y: f32| {
            let event = |kind| PointerEvent {
                kind,
                x: 10.0,
                y,
                button: 0,
                buttons: if kind == PointerKind::Down { 1 } else { 0 },
                pointer: 1,
                touch: false,
                pen: false,
                time: 0.0,
                clicks: 1,
                modifiers: Modifiers::default(),
            };
            pointer(&surface, event(PointerKind::Down));
            let node = surface
                .input
                .pointers
                .borrow()
                .first()
                .and_then(|p| p.press.as_ref().map(|press| press.node));
            pointer(&surface, event(PointerKind::Up));
            node
        };
        assert_eq!(pressed(10.0), Some(4));
        // A field that does not listen: the row around it is not pressed.
        assert_eq!(pressed(60.0), None);
    }

    /// A click on blank space (no stop of the keyboard focus) blurs the
    /// field that has the focus; a click on the field keeps it.
    #[test]
    fn a_drag_on_editor_content_keeps_focus_but_blank_space_blurs_the_field() {
        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        let field = view(
            &surface.root,
            2,
            ViewKind::Input,
            rect(0.0, 0.0, 200.0, 40.0),
        );
        crate::text_input::create(&surface, &field);
        // A field left focused reaches thread-locals the test thread has
        // already dropped as it ends: blurred however the test ends.
        struct Blurred(Rc<Surface>);
        impl Drop for Blurred {
            fn drop(&mut self) {
                crate::text_input::blur_all(&self.0);
            }
        }
        let _blurred = Blurred(surface.clone());
        view(
            &surface.root,
            4,
            ViewKind::View,
            rect(0.0, 100.0, 400.0, 200.0),
        );
        let area = view(
            &surface.root,
            5,
            ViewKind::View,
            rect(0.0, 300.0, 400.0, 100.0),
        );
        area.state_mut().props.selectable_view = true;
        let click = |x: f32, y: f32| {
            let event = |kind| PointerEvent {
                kind,
                x,
                y,
                button: 0,
                buttons: if kind == PointerKind::Down { 1 } else { 0 },
                pointer: 1,
                touch: false,
                pen: false,
                time: 0.0,
                clicks: 1,
                modifiers: Modifiers::default(),
            };
            pointer(&surface, event(PointerKind::Down));
            pointer(&surface, event(PointerKind::Up));
        };
        click(10.0, 10.0);
        assert_eq!(crate::text_input::focused(&surface), Some(field.clone()));
        click(10.0, 10.0);
        assert_eq!(crate::text_input::focused(&surface), Some(field.clone()));
        // A press that starts a selection keeps the field focused, so
        // Ctrl+C copies the selection around it.
        click(200.0, 350.0);
        assert_eq!(crate::text_input::focused(&surface), Some(field.clone()));
        // A press in a `focusable(false)` row, on a button in it or on the
        // row itself, keeps the field focused (#4001).
        let row = view(
            &surface.root,
            6,
            ViewKind::View,
            rect(200.0, 0.0, 200.0, 40.0),
        );
        row.state_mut().props.focusable = Some(false);
        let button = view(&row, 7, ViewKind::View, rect(0.0, 0.0, 100.0, 40.0));
        button.state_mut().events.set(EventKind::Press, true);
        click(10.0, 10.0);
        assert_eq!(crate::text_input::focused(&surface), Some(field.clone()));
        click(250.0, 20.0);
        assert_eq!(crate::text_input::focused(&surface), Some(field.clone()));
        click(350.0, 20.0);
        assert_eq!(crate::text_input::focused(&surface), Some(field.clone()));
        click(200.0, 200.0);
        assert_eq!(crate::text_input::focused(&surface), None);
    }

    fn drag_text(surface: &Rc<Surface>, y: f32) {
        for (kind, x, buttons, time) in [
            (PointerKind::Down, 1.0, 1, 0.0),
            (PointerKind::Move, 180.0, 1, 0.1),
            (PointerKind::Up, 180.0, 0, 0.2),
        ] {
            pointer(
                surface,
                PointerEvent {
                    kind,
                    x,
                    y,
                    button: 0,
                    buttons,
                    pointer: 1,
                    touch: false,
                    pen: false,
                    time,
                    clicks: 1,
                    modifiers: Modifiers::default(),
                },
            );
        }
    }

    #[test]
    fn selecting_in_another_window_does_not_type_into_the_old_field() {
        use nsh_core::{AttributedText, TextEngine, desktop::DesktopCommand};
        use windows::Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::WindowsAndMessaging::{DestroyWindow, SendMessageW, WM_CHAR},
        };

        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let field = view(
            &surface.root,
            2,
            ViewKind::Input,
            rect(0.0, 0.0, 200.0, 40.0),
        );
        crate::text_input::create(surface, &field);
        crate::text_input::focus(&field);
        crate::text_input::char_input(surface, "draft");
        let value = || crate::text_input::accessible_value(&field).unwrap().text;
        assert_eq!(value(), "draft");

        let second = NshView::new(3, ViewKind::Modal);
        second.insert_before(&surface.root, None);
        crate::app_window::command(
            surface,
            second.id(),
            Some(&second),
            &DesktopCommand::OpenWindow(Default::default()),
        );
        let hwnd = crate::app_window::hwnd_of(surface, second.id()).unwrap();
        let bounds = rect(0.0, 0.0, 200.0, 40.0);
        let reply = view(&second, 4, ViewKind::Text, bounds);
        let mut text = AttributedText::default();
        text.push("reply text", Default::default());
        text.selectable = Some(true);
        let engine = crate::text::DWriteTextEngine::new(crate::text::ui_family());
        let prepared = engine.prepare(&text);
        let layout = engine.layout(&prepared, engine.measure(&prepared, Some(Points(200.0))));
        crate::text::set(&reply, &std::sync::Arc::new(text), &layout, bounds);
        {
            let _root = crate::app_window::enter(surface, second.id()).unwrap();
            drag_text(surface, 10.0);
            assert!(crate::text::has_selection(surface));
        }
        // SAFETY: these HWNDs belong to this thread and the message has no pointer payload.
        unsafe { SendMessageW(hwnd, WM_CHAR, Some(WPARAM(b'x' as usize)), Some(LPARAM(1))) };
        assert_eq!(value(), "draft");
        app.stop();
        // SAFETY: the host HWND belongs to this test.
        unsafe {
            let _ = DestroyWindow(app.hwnd());
        }
    }

    #[cfg(feature = "rich-editor")]
    #[test]
    fn rich_editor_and_reply_copy_follows_the_newest_selection() {
        use nsh_base::rich_editor::{
            extensions::starter,
            model::Schema,
            state::{EditorState, EditorStateConfig},
            view::{EditorSession, NodeViews, rich_editor},
        };
        use nsh_core::prelude::{IntoElement, ParentElement, Styled, component, px, text};
        use std::time::Duration;
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        fn settle(surface: &Rc<Surface>) {
            let (tx, rx) = std::sync::mpsc::channel();
            surface.control(|c| c.flush(move |_| tx.send(()).unwrap()));
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
            surface.drain();
        }

        fn sink(view: &NshView) -> Option<NshView> {
            if view.kind() == ViewKind::Input {
                return Some(view.clone());
            }
            view.with_children(|children| children.iter().find_map(sink))
        }

        #[component]
        fn Page() -> impl IntoElement {
            let schema = Schema::new(starter::schema_spec()).unwrap();
            let doc = schema.node_from_json(&serde_json::json!({
                "type": "doc",
                "content": [{"type": "paragraph", "content": [{"type": "text", "text": "draft words"}]}]
            })).unwrap();
            let state = EditorState::create(EditorStateConfig::new(schema).doc(doc)).unwrap();
            let editor = EditorSession::new(state, NodeViews::new());
            nsh_core::prelude::view()
                .child(text("reply text").select_text().text_size(px(18.0)))
                .child(rich_editor().editor(editor))
        }

        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.resized((400, 300), 1.0);
        app.load(crate::App::Rust(crate::Root::of::<Page>()));
        settle(surface);
        let sink = sink(&surface.root).expect("the rich editor's native sink");
        crate::text_input::focus(&sink);
        settle(surface);
        let press = |vk, ctrl| {
            key(
                surface,
                KeyEvent::synthetic(
                    vk,
                    true,
                    false,
                    Modifiers {
                        ctrl,
                        ..Default::default()
                    },
                ),
            );
            settle(surface);
        };
        let before = crate::system::clipboard_text();
        // Direction 1: select the editor document first, then drag across the reply.
        // The newer reply selection owns Ctrl+C while the editor stays focused (nsh#6663).
        press(0x41, true);
        assert!(!crate::text_input::focused_has_selection(surface));
        drag_text(surface, 10.0);
        assert!(crate::text::has_selection(surface));
        assert_eq!(crate::text_input::focused(surface), Some(sink));
        settle(surface);
        press(0x43, true);
        let reply_after_draft = crate::system::clipboard_text();

        // Direction 2: acting in the focused editor clears the older reply selection,
        // and selecting the document again makes Ctrl+C copy the editor's draft.
        press(0x27, false); // Collapse the editor selection (clears reply selection).
        assert!(!crate::text::has_selection(surface));
        press(0x41, true); // Select the editor document.
        press(0x43, true);
        let draft_after_reply = crate::system::clipboard_text();
        if let Some(before) = before {
            crate::system::set_clipboard_text(app.hwnd(), &before);
        }
        app.stop();
        // SAFETY: the HWND belongs to this test.
        unsafe {
            let _ = DestroyWindow(app.hwnd());
        }
        assert_eq!(reply_after_draft.as_deref(), Some("reply text"));
        assert_eq!(draft_after_reply.as_deref(), Some("draft words"));
    }

    #[test]
    fn a_right_click_captures_only_the_selectable_areas_own_request() {
        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        let outside = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(0.0, 0.0, 200.0, 100.0),
        );
        outside.state_mut().events.set(EventKind::ContextMenu, true);
        let area = view(&outside, 4, ViewKind::View, rect(0.0, 0.0, 200.0, 100.0));
        area.state_mut().props.selectable_view = true;
        view(&area, 6, ViewKind::Text, rect(0.0, 0.0, 200.0, 20.0));
        for listens in [true, false] {
            area.state_mut().events.set(EventKind::ContextMenu, listens);
            pointer(
                &surface,
                PointerEvent {
                    kind: PointerKind::Down,
                    x: 10.0,
                    y: 10.0,
                    button: 1,
                    buttons: 2,
                    pointer: 1,
                    touch: false,
                    pen: false,
                    time: 0.0,
                    clicks: 1,
                    modifiers: Modifiers::default(),
                },
            );
            assert_eq!(
                surface
                    .chrome
                    .context_area
                    .borrow()
                    .as_ref()
                    .map(NshView::id),
                listens.then_some(area.id())
            );
        }
    }

    /// A view removed under the mouse leaves the hover with the views in
    /// it, their `HOVERED` cleared, so the next move tells none of them the
    /// mouse left; the view around it stays hovered.
    #[test]
    fn a_removed_view_leaves_the_hover_without_a_leave() {
        use nsh_core::MountItem;
        let surface = Surface::new(Default::default());
        surface.without_shader_renderer();
        let apply = |item: MountItem| surface.mounter.borrow_mut().apply(&surface, &item);
        for (id, parent) in [(2, ROOT_ID), (4, 2), (6, 4)] {
            apply(MountItem::Create {
                id,
                kind: ViewKind::View,
            });
            apply(MountItem::Insert {
                parent,
                child: id,
                before: None,
            });
            apply(MountItem::TrackStates {
                id,
                states: HOVERED,
            });
        }
        let views: Vec<NshView> = [6, 4, 2]
            .iter()
            .map(|&id| surface.view(id).expect("mounted"))
            .collect();
        let hovered = |v: &NshView| v.state().states & HOVERED != 0;
        set_hovered(
            &surface,
            views.clone(),
            (1.0, 1.0),
            Modifiers::default(),
            None,
            None,
        );
        assert!(views.iter().all(hovered));
        apply(MountItem::Remove { id: 4 });
        let ids: Vec<NodeId> = surface
            .input
            .hovered
            .borrow()
            .iter()
            .map(NshView::id)
            .collect();
        assert_eq!(ids, [2]);
        assert!(!hovered(&views[0]) && !hovered(&views[1]) && hovered(&views[2]));
    }

    #[test]
    fn selecting_output_keeps_the_field_focused_and_routes_selection_keys() {
        use nsh_core::{AttributedText, InputConfig, TextEngine};

        for area in [false, true] {
            let surface = Surface::new(Default::default());
            surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
            let field = view(
                &surface.root,
                2,
                ViewKind::Input,
                rect(0.0, 0.0, 200.0, 40.0),
            );
            crate::text_input::create(&surface, &field);
            crate::text_input::config(&surface, &field, &InputConfig::default());
            let container = view(
                &surface.root,
                3,
                ViewKind::View,
                rect(0.0, 80.0, 200.0, 40.0),
            );
            container.state_mut().props.selectable_view = area;
            let output = view(&container, 4, ViewKind::Text, rect(0.0, 0.0, 200.0, 40.0));
            let mut text = AttributedText::default();
            text.push("Model output", Default::default());
            text.selectable = Some(true);
            let engine = crate::text::DWriteTextEngine::new(crate::text::ui_family());
            let prepared = engine.prepare(&text);
            let size = engine.measure(&prepared, Some(Points(200.0)));
            let layout = engine.layout(&prepared, size);
            crate::text::set(
                &output,
                &std::sync::Arc::new(text),
                &layout,
                rect(0.0, 0.0, 200.0, 40.0),
            );
            crate::text_input::focus_view(&surface, &field);
            crate::text_input::char_input(&surface, "draft");
            assert_eq!(
                crate::text_input::focused_view(&surface),
                Some(field.clone())
            );

            down(
                &surface,
                Key::Mouse,
                0,
                10.0,
                90.0,
                0.0,
                2,
                Modifiers::default(),
            );
            up(&surface, Key::Mouse, Some((10.0, 90.0)), 1.0, false);
            assert_eq!(
                crate::text_input::focused_view(&surface),
                Some(field.clone())
            );
            assert!(
                crate::text::has_selection(&surface)
                    || crate::selectable_view::has_selection(&surface)
            );
            assert!(key(
                &surface,
                KeyEvent::synthetic(0x1B, true, false, Modifiers::default())
            ));
            assert!(
                !crate::text::has_selection(&surface)
                    && !crate::selectable_view::has_selection(&surface)
            );

            // An empty field selection leaves Ctrl+C to the output until
            // another key edits or selects in the field.
            down(
                &surface,
                Key::Mouse,
                0,
                10.0,
                90.0,
                0.0,
                2,
                Modifiers::default(),
            );
            up(&surface, Key::Mouse, Some((10.0, 90.0)), 1.0, false);
            assert!(
                crate::text::has_selection(&surface)
                    || crate::selectable_view::has_selection(&surface)
            );
            crate::keymap::set(
                &surface,
                std::sync::Arc::new(nsh_core::keymap::Keymap::new(vec![
                    nsh_core::keymap::KeyBinding::new(
                        1,
                        nsh_core::keymap::Keystroke::parse(
                            "ctrl+c",
                            nsh_core::platform::Os::Windows,
                        )
                        .unwrap(),
                        nsh_core::keymap::When::Always,
                        false,
                    ),
                ])),
            );
            // Pressing bare Control before C must not clear the output selection.
            let _ = key(
                &surface,
                KeyEvent::synthetic(
                    0x11,
                    true,
                    false,
                    Modifiers {
                        ctrl: true,
                        ..Default::default()
                    },
                ),
            );
            assert!(
                crate::text::has_selection(&surface)
                    || crate::selectable_view::has_selection(&surface)
            );

            let sent_before_copy = surface.events_sent();
            assert!(key(
                &surface,
                KeyEvent::synthetic(
                    0x43,
                    true,
                    false,
                    Modifiers {
                        ctrl: true,
                        ..Default::default()
                    }
                )
            ));
            assert_eq!(surface.events_sent(), sent_before_copy);

            // An explicit app Ctrl+Shift+C shortcut fires even with external text selected
            // (nsh#6759), while an unmatched Ctrl+Shift+C copies the selection without clearing it.
            surface.record_events();
            surface.take_events();
            crate::keymap::set(
                &surface,
                std::sync::Arc::new(nsh_core::keymap::Keymap::new(vec![
                    nsh_core::keymap::KeyBinding::new(
                        2,
                        nsh_core::keymap::Keystroke::parse(
                            "ctrl+c",
                            nsh_core::platform::Os::Windows,
                        )
                        .unwrap(),
                        nsh_core::keymap::When::Always,
                        false,
                    )
                    .focus_keys(true),
                    nsh_core::keymap::KeyBinding::new(
                        3,
                        nsh_core::keymap::Keystroke::parse(
                            "ctrl+shift+c",
                            nsh_core::platform::Os::Windows,
                        )
                        .unwrap(),
                        nsh_core::keymap::When::Always,
                        false,
                    ),
                ])),
            );
            assert!(key(
                &surface,
                KeyEvent::synthetic(
                    0x43,
                    true,
                    false,
                    Modifiers {
                        ctrl: true,
                        shift: true,
                        ..Default::default()
                    }
                )
            ));
            assert_eq!(
                surface.take_events(),
                vec![(
                    ROOT_ID,
                    EventKind::KeyCommand,
                    EventPayload::Value(PayloadValue::Number(3.0)),
                )],
                "explicit app Ctrl+Shift+C must fire with external text selected"
            );
            assert!(
                crate::text::has_selection(&surface)
                    || crate::selectable_view::has_selection(&surface),
                "app Ctrl+Shift+C must preserve the selection"
            );

            // Without a Ctrl+Shift+C binding, Ctrl+Shift+C copies the external selection;
            // plain Ctrl+C also copies the external selection (nsh#6680) until Escape clears it,
            // after which plain Ctrl+C reaches the focused binding.
            crate::keymap::set(
                &surface,
                std::sync::Arc::new(nsh_core::keymap::Keymap::new(vec![
                    nsh_core::keymap::KeyBinding::new(
                        2,
                        nsh_core::keymap::Keystroke::parse(
                            "ctrl+c",
                            nsh_core::platform::Os::Windows,
                        )
                        .unwrap(),
                        nsh_core::keymap::When::Always,
                        false,
                    )
                    .focus_keys(true),
                ])),
            );
            assert!(key(
                &surface,
                KeyEvent::synthetic(
                    0x43,
                    true,
                    false,
                    Modifiers {
                        ctrl: true,
                        shift: true,
                        ..Default::default()
                    }
                )
            ));
            assert!(
                surface.take_events().is_empty(),
                "Ctrl+Shift+C must not fire the focused ctrl+c binding"
            );
            assert!(
                crate::text::has_selection(&surface)
                    || crate::selectable_view::has_selection(&surface),
                "Ctrl+Shift+C must preserve the selection while copying it"
            );
            assert!(key(
                &surface,
                KeyEvent::synthetic(
                    0x43,
                    true,
                    false,
                    Modifiers {
                        ctrl: true,
                        ..Default::default()
                    }
                )
            ));
            assert!(
                surface.take_events().is_empty(),
                "plain Ctrl+C copies external selection over the focused binding (nsh#6680)"
            );
            assert!(key(
                &surface,
                KeyEvent::synthetic(0x1B, true, false, Modifiers::default())
            ));
            assert!(
                !crate::text::has_selection(&surface)
                    && !crate::selectable_view::has_selection(&surface),
                "bare Escape clears the external selection"
            );
            assert!(key(
                &surface,
                KeyEvent::synthetic(
                    0x43,
                    true,
                    false,
                    Modifiers {
                        ctrl: true,
                        ..Default::default()
                    }
                )
            ));
            assert_eq!(
                surface.take_events(),
                vec![(
                    ROOT_ID,
                    EventKind::KeyCommand,
                    EventPayload::Value(PayloadValue::Number(2.0)),
                )],
                "after Escape clears external selection, plain Ctrl+C fires the focused binding"
            );

            assert!(key(
                &surface,
                KeyEvent::synthetic(
                    0x41,
                    true,
                    false,
                    Modifiers {
                        ctrl: true,
                        ..Default::default()
                    }
                )
            ));
            assert!(
                !crate::text::has_selection(&surface)
                    && !crate::selectable_view::has_selection(&surface)
            );
            assert!(crate::text_input::focused_has_selection(&surface));
            crate::text_input::blur_all(&surface);
        }
    }

    #[test]
    fn tab_visits_buttons_and_explicit_stops_but_skips_disabled_and_opted_out_controls() {
        let surface = Surface::new(Default::default());
        let first = view(&surface.root, 2, ViewKind::View, rect(0.0, 0.0, 50.0, 20.0));
        first.state_mut().events.set(EventKind::Press, true);
        let disabled = view(
            &surface.root,
            3,
            ViewKind::View,
            rect(0.0, 20.0, 50.0, 20.0),
        );
        disabled.state_mut().props.focusable = Some(true);
        disabled.state_mut().props.accessibility.state.disabled = true;
        let second = view(
            &surface.root,
            4,
            ViewKind::View,
            rect(0.0, 40.0, 50.0, 20.0),
        );
        second.state_mut().props.focusable = Some(true);
        let opted_out = view(
            &surface.root,
            6,
            ViewKind::View,
            rect(0.0, 60.0, 50.0, 20.0),
        );
        opted_out.state_mut().events.set(EventKind::Press, true);
        opted_out.state_mut().props.focusable = Some(false);
        let readonly_sink = view(
            &surface.root,
            7,
            ViewKind::Input,
            rect(0.0, 80.0, 1.0, 16.0),
        );
        readonly_sink.state_mut().props.pointer_events = PointerEvents::None;
        crate::text_input::create(&surface, &readonly_sink);
        crate::text_input::config(
            &surface,
            &readonly_sink,
            &nsh_core::InputConfig {
                editable: false,
                caret_hidden: true,
                multiline: true,
                ..Default::default()
            },
        );
        let editable_sink = view(
            &surface.root,
            8,
            ViewKind::Input,
            rect(0.0, 96.0, 1.0, 16.0),
        );
        editable_sink.state_mut().props.pointer_events = PointerEvents::None;
        crate::text_input::create(&surface, &editable_sink);
        crate::text_input::config(
            &surface,
            &editable_sink,
            &nsh_core::InputConfig {
                editable: true,
                caret_hidden: true,
                multiline: true,
                ..Default::default()
            },
        );
        let focused_id = || {
            crate::text_input::focused_view(&surface)
                .or_else(|| crate::keyboard::focused_in(&surface, ROOT_ID))
                .map(|v| v.id())
        };
        let mut event = KeyEvent::synthetic(0x09, true, false, Modifiers::default());
        assert!(tab(&surface, &event));
        assert_eq!(focused_id(), Some(first.id()));
        assert!(tab(&surface, &event));
        assert_eq!(focused_id(), Some(second.id()));
        assert!(tab(&surface, &event));
        assert_eq!(focused_id(), Some(editable_sink.id()));
        event.modifiers.shift = true;
        assert!(tab(&surface, &event));
        assert_eq!(focused_id(), Some(second.id()));
        assert!(tab(&surface, &event));
        assert_eq!(focused_id(), Some(first.id()));
        crate::text_input::blur_all(&surface);
        surface.stop();
    }

    #[test]
    fn picks_the_innermost_topmost_view() {
        let root = root();
        let a = view(&root, 2, ViewKind::View, rect(10.0, 10.0, 100.0, 100.0));
        view(&a, 4, ViewKind::View, rect(10.0, 10.0, 20.0, 20.0));
        // Above `a`, overlapping it.
        view(&root, 6, ViewKind::View, rect(80.0, 80.0, 50.0, 50.0));
        assert_eq!(at(&root, 25.0, 25.0), Some(4));
        assert_eq!(at(&root, 50.0, 50.0), Some(2));
        assert_eq!(at(&root, 90.0, 90.0), Some(6));
        assert_eq!(at(&root, 300.0, 300.0), Some(ROOT_ID));
    }

    #[test]
    fn hidden_and_concealed_views_are_not_hit() {
        let root = root();
        let a = view(&root, 2, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        a.state_mut().style.hidden = true;
        let b = view(&root, 4, ViewKind::View, rect(200.0, 0.0, 100.0, 100.0));
        b.state_mut().concealed = true;
        assert_eq!(at(&root, 50.0, 50.0), Some(ROOT_ID));
        assert_eq!(at(&root, 250.0, 50.0), Some(ROOT_ID));
    }

    #[test]
    fn pointer_events() {
        let root = root();
        let a = view(&root, 2, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        view(&a, 4, ViewKind::View, rect(0.0, 0.0, 50.0, 50.0));
        a.state_mut().props.pointer_events = PointerEvents::BoxNone;
        assert_eq!(at(&root, 25.0, 25.0), Some(4));
        assert_eq!(at(&root, 75.0, 75.0), Some(ROOT_ID));
        a.state_mut().props.pointer_events = PointerEvents::BoxOnly;
        assert_eq!(at(&root, 25.0, 25.0), Some(2));
        a.state_mut().props.pointer_events = PointerEvents::None;
        assert_eq!(at(&root, 25.0, 25.0), Some(ROOT_ID));
    }

    #[test]
    fn a_box_none_window_takes_the_pointer_over_its_views_only() {
        let root = root();
        // A panel at the top of a window larger than it.
        let panel = view(&root, 2, ViewKind::View, rect(100.0, 0.0, 200.0, 80.0));
        view(&panel, 4, ViewKind::View, rect(10.0, 10.0, 40.0, 40.0));
        assert!(takes_pointer(&root, 120.0, 20.0));
        assert!(takes_pointer(&root, 250.0, 60.0));
        // Below and beside it: the root's own, so nothing.
        assert!(!takes_pointer(&root, 200.0, 200.0));
        assert!(!takes_pointer(&root, 20.0, 20.0));
        // A view filling the root takes it, as in a `box-none` view, unless
        // it is `box-none` itself.
        let fill = view(&root, 6, ViewKind::View, rect(0.0, 0.0, 400.0, 400.0));
        assert!(takes_pointer(&root, 200.0, 200.0));
        fill.state_mut().props.pointer_events = PointerEvents::BoxNone;
        assert!(!takes_pointer(&root, 200.0, 200.0));
        // Views the pointer cannot reach take nothing.
        let hidden = view(&fill, 8, ViewKind::View, rect(0.0, 300.0, 100.0, 100.0));
        hidden.state_mut().style.hidden = true;
        let none = view(&fill, 10, ViewKind::View, rect(200.0, 300.0, 100.0, 100.0));
        none.state_mut().props.pointer_events = PointerEvents::None;
        assert!(!takes_pointer(&root, 50.0, 350.0));
        assert!(!takes_pointer(&root, 250.0, 350.0));
        // The panel's hit slop reaches past its frame.
        panel.state_mut().props.hit_slop = EdgeInsets {
            bottom: Points(10.0),
            ..Default::default()
        };
        assert!(takes_pointer(&root, 200.0, 85.0));
        assert!(!takes_pointer(&root, 200.0, 95.0));
    }

    #[test]
    fn hit_slop_extends_the_view() {
        let root = root();
        let a = view(&root, 2, ViewKind::View, rect(100.0, 100.0, 20.0, 20.0));
        a.state_mut().props.hit_slop = EdgeInsets::all(Points(10.0));
        assert_eq!(at(&root, 95.0, 125.0), Some(2));
        assert_eq!(at(&root, 85.0, 125.0), Some(ROOT_ID));
    }

    #[test]
    fn overflow_hidden_clips_and_overflow_areas_extend() {
        let root = root();
        let a = view(&root, 2, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        // A dropdown below its field.
        view(&a, 4, ViewKind::View, rect(0.0, 100.0, 100.0, 50.0));
        assert_eq!(at(&root, 50.0, 120.0), Some(ROOT_ID));
        a.state_mut().overflow = Some(rect(0.0, 0.0, 100.0, 150.0));
        assert_eq!(at(&root, 50.0, 120.0), Some(4));
        a.state_mut().style.overflow_hidden = true;
        assert_eq!(at(&root, 50.0, 120.0), Some(ROOT_ID));
    }

    #[test]
    fn scroll_offsets_and_mirrored_lists() {
        let root = root();
        let s = view(&root, 2, ViewKind::Scroll, rect(0.0, 0.0, 200.0, 200.0));
        view(&s, 4, ViewKind::View, rect(0.0, 300.0, 200.0, 50.0));
        assert_eq!(at(&root, 100.0, 20.0), Some(2));
        s.state_mut().scroll.as_mut().unwrap().y = Points(290.0);
        assert_eq!(at(&root, 100.0, 20.0), Some(4));
        let m = view(&root, 6, ViewKind::Scroll, rect(0.0, 250.0, 200.0, 100.0));
        view(&m, 8, ViewKind::View, rect(0.0, 0.0, 50.0, 100.0));
        m.state_mut().scroll.as_mut().unwrap().mirrored = true;
        assert_eq!(at(&root, 175.0, 300.0), Some(8));
        assert_eq!(at(&root, 25.0, 300.0), Some(6));
    }

    #[test]
    fn transforms_move_the_hit_area() {
        let root = root();
        let a = view(&root, 2, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        a.state_mut()
            .style
            .transform
            .push(TransformKind::TranslateX, 200.0);
        assert_eq!(at(&root, 50.0, 50.0), Some(ROOT_ID));
        assert_eq!(at(&root, 250.0, 50.0), Some(2));
        // Scaled around its center: 50..150 becomes 0..200.
        let b = view(&root, 4, ViewKind::View, rect(50.0, 250.0, 100.0, 100.0));
        b.state_mut()
            .style
            .transform
            .push(TransformKind::Scale, 2.0);
        assert_eq!(at(&root, 10.0, 210.0), Some(4));
        // Rotated in 3D with perspective: still hit at its middle, but not
        // at the corner that turned away.
        let c = view(&root, 6, ViewKind::View, rect(250.0, 250.0, 100.0, 100.0));
        {
            let mut s = c.state_mut();
            s.style.transform.push(TransformKind::Perspective, 300.0);
            s.style.transform.push(TransformKind::RotateY, 60.0);
        }
        assert_eq!(at(&root, 300.0, 300.0), Some(6));
        assert_eq!(at(&root, 252.0, 300.0), Some(ROOT_ID));
    }

    struct Square;

    impl Hosted for Square {
        fn draw(&self, _cx: &mut crate::render::DrawCx<'_>, _size: (f32, f32)) {}
    }

    #[test]
    fn hosted_items_are_above_children() {
        let root = root();
        let a = view(&root, 2, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        view(&a, 4, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        let item: Rc<dyn Hosted> = Rc::new(Square);
        a.set_native(&item, rect(0.0, 0.0, 50.0, 50.0));
        let hit = pick(&root, 25.0, 25.0, true).unwrap();
        assert_eq!(hit.view.id(), 2);
        assert!(hit.item.is_some_and(|n| Rc::ptr_eq(&n.item, &item)));
        let below = pick(&root, 25.0, 25.0, false).unwrap();
        assert_eq!(below.view.id(), 4);
        assert!(below.item.is_none());
        assert_eq!(at(&root, 75.0, 75.0), Some(4));
    }

    struct Overlay;

    impl Hosted for Overlay {
        fn draw(&self, _cx: &mut crate::render::DrawCx<'_>, _size: (f32, f32)) {}

        fn bypasses_box_only(&self) -> bool {
            true
        }
    }

    #[test]
    fn box_only_skips_hosted_items() {
        let root = root();
        let a = view(&root, 2, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        let item: Rc<dyn Hosted> = Rc::new(Square);
        a.set_native(&item, rect(0.0, 0.0, 50.0, 50.0));

        let auto_hit = pick(&root, 25.0, 25.0, true).unwrap();
        assert_eq!(auto_hit.view.id(), 2);
        assert!(auto_hit.item.is_some_and(|n| Rc::ptr_eq(&n.item, &item)));

        a.state_mut().props.pointer_events = PointerEvents::BoxOnly;
        let box_only_hit = pick(&root, 25.0, 25.0, true).unwrap();
        assert_eq!(box_only_hit.view.id(), 2);
        assert!(box_only_hit.item.is_none());
    }

    #[test]
    fn overlay_bypasses_box_only_on_root() {
        let root = root();
        root.state_mut().props.pointer_events = PointerEvents::BoxOnly;
        let overlay: Rc<dyn Hosted> = Rc::new(Overlay);
        let regular: Rc<dyn Hosted> = Rc::new(Square);
        root.set_native(&overlay, rect(0.0, 0.0, 50.0, 50.0));
        root.set_native(&regular, rect(0.0, 0.0, 50.0, 50.0));

        let hit = pick(&root, 25.0, 25.0, true).unwrap();
        assert_eq!(hit.view.id(), ROOT_ID);
        assert!(hit.item.is_some_and(|n| Rc::ptr_eq(&n.item, &overlay)));
        assert!(takes_pointer(&root, 25.0, 25.0));

        let miss = pick(&root, 75.0, 75.0, true).unwrap();
        assert_eq!(miss.view.id(), ROOT_ID);
        assert!(miss.item.is_none());
        assert!(!takes_pointer(&root, 75.0, 75.0));
    }

    #[test]
    fn clip_path_excludes_hosted_items() {
        use std::sync::Arc;

        let root = root();
        let a = view(&root, 2, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        let item: Rc<dyn Hosted> = Rc::new(Square);
        a.set_native(&item, rect(0.0, 0.0, 100.0, 100.0));
        a.state_mut().style.effects = Some(Arc::new(nsh_core::Effects {
            clip_path: Some(
                nsh_core::ClipInset::new()
                    .left(nsh_core::geometry::percentage(0.5))
                    .into(),
            ),
            ..Default::default()
        }));

        let clipped = pick(&root, 25.0, 50.0, true).unwrap();
        assert_eq!(clipped.view.id(), ROOT_ID);
        assert!(clipped.item.is_none());

        let inside = pick(&root, 75.0, 50.0, true).unwrap();
        assert_eq!(inside.view.id(), 2);
        assert!(inside.item.is_some_and(|n| Rc::ptr_eq(&n.item, &item)));
    }

    #[test]
    fn a_tall_scroll_views_bar_stays_in_view() {
        // A horizontal scroll view 1000 tall in a vertical one 200 tall
        // scrolled down by 600: the bar runs along the bottom of what is
        // visible of it, where the mouse grabs it.
        let root = root();
        let outer = view(&root, 2, ViewKind::Scroll, rect(10.0, 10.0, 200.0, 200.0));
        outer.state_mut().scroll.as_mut().unwrap().y = Points(600.0);
        let inner = view(&outer, 4, ViewKind::Scroll, rect(0.0, 0.0, 200.0, 1000.0));
        {
            let mut s = inner.state_mut();
            let scroll = s.scroll.as_mut().unwrap();
            scroll.horizontal = true;
            scroll.indicator = true;
            scroll.content = nsh_core::geometry::size(Points(800.0), Points(1000.0));
        }
        let visible = inner.visible_bounds();
        assert!((visible.origin.y.0 - 600.0).abs() < 1e-3, "{visible:?}");
        assert!((visible.size.height.0 - 200.0).abs() < 1e-3, "{visible:?}");
        assert!((visible.size.width.0 - 200.0).abs() < 1e-3, "{visible:?}");
        assert!(crate::scroll::grabs_thumb(&inner, 20.0, 797.0));
        assert!(!crate::scroll::grabs_thumb(&inner, 20.0, 997.0));
    }

    #[test]
    fn a_built_in_bar_follows_its_scroll_views_resize_after_its_clips() {
        use nsh_core::{MountItem, StickyCell};

        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 300.0);
        let apply = |items: Vec<MountItem>| {
            let mut mounter = surface.mounter.borrow_mut();
            mounter.begin_batch();
            for item in &items {
                mounter.apply(&surface, item);
            }
            mounter.end_batch(&surface);
        };
        let frame = |id, x, w, h| MountItem::Frame {
            id,
            frame: rect(x, 0.0, w, h),
        };
        // View 2 clips scroll view 4, which holds content 6 and its built-in
        // bar 8: a cell as large as 4, pinned, with the track 10 that takes
        // presses along its right edge.
        let mut items = Vec::new();
        for (id, kind, parent) in [
            (2, ViewKind::View, ROOT_ID),
            (4, ViewKind::Scroll, 2),
            (6, ViewKind::View, 4),
            (8, ViewKind::View, 4),
            (10, ViewKind::View, 8),
        ] {
            items.push(MountItem::Create { id, kind });
            items.push(MountItem::Insert {
                parent,
                child: id,
                before: None,
            });
        }
        items.extend([
            frame(2, 0.0, 400.0, 300.0),
            frame(4, 0.0, 400.0, 300.0),
            frame(6, 0.0, 400.0, 1000.0),
            frame(8, 0.0, 400.0, 300.0),
            frame(10, 384.0, 16.0, 300.0),
            MountItem::ScrollContent {
                id: 4,
                size: nsh_core::geometry::size(Points(400.0), Points(1000.0)),
            },
        ]);
        let mut bar = StickyCell::default();
        bar.cell = 8;
        bar.pinned = true;
        items.push(MountItem::StickyCells {
            id: 4,
            cells: vec![bar],
        });
        apply(items);
        surface.view(2).unwrap().state_mut().style.overflow_hidden = true;
        let bar = surface.view(8).unwrap();
        bar.state_mut().props.pointer_events = PointerEvents::BoxNone;
        let shifted = |x: f32| {
            let shift = bar.state().shift;
            assert!((shift.0 - x).abs() < 1e-3 && shift.1 == 0.0, "{shift:?}");
        };
        assert_eq!(at(&surface.root, 390.0, 100.0), Some(10));
        assert_eq!(at(&surface.root, 190.0, 100.0), Some(6));

        // Narrower: the core sends the clip's frame before the scroll
        // view's, so the bar is first pinned against the new clip with the
        // old, wider scroll view (100 to the left). The scroll view's own
        // resize puts it back on its right edge.
        apply(vec![
            frame(2, 0.0, 300.0, 300.0),
            frame(4, 0.0, 300.0, 300.0),
            frame(6, 0.0, 300.0, 1000.0),
            frame(8, 0.0, 300.0, 300.0),
            frame(10, 284.0, 16.0, 300.0),
        ]);
        shifted(0.0);
        assert_eq!(at(&surface.root, 190.0, 100.0), Some(6));
        assert_eq!(at(&surface.root, 290.0, 100.0), Some(10));

        // An ancestor that only moves takes the scroll view partly out of
        // the clip: the batch pins the bar again on the part still in sight.
        apply(vec![frame(4, 100.0, 300.0, 300.0)]);
        shifted(-100.0);
        assert_eq!(at(&surface.root, 290.0, 100.0), Some(10));
        apply(vec![frame(4, 0.0, 300.0, 300.0)]);
        shifted(0.0);
        assert_eq!(at(&surface.root, 190.0, 100.0), Some(6));
    }

    #[test]
    fn local_points_go_through_the_chain() {
        let root = root();
        let s = view(&root, 2, ViewKind::Scroll, rect(10.0, 10.0, 200.0, 200.0));
        s.state_mut().scroll.as_mut().unwrap().y = Points(40.0);
        let c = view(&s, 4, ViewKind::View, rect(5.0, 50.0, 50.0, 50.0));
        let (x, y) = local(&c, 20.0, 30.0);
        assert!((x - 5.0).abs() < 1e-4 && (y - 10.0).abs() < 1e-4, "{x} {y}");
    }

    #[test]
    fn drags_report_the_first_button_held() {
        assert_eq!(pressed_button(0), None);
        assert_eq!(pressed_button(0b1), Some(MouseButton::Left));
        assert_eq!(pressed_button(0b10), Some(MouseButton::Right));
        assert_eq!(pressed_button(0b110), Some(MouseButton::Right));
        assert_eq!(pressed_button(0b100), Some(MouseButton::Middle));
        assert_eq!(pressed_button(0b1_1000), Some(MouseButton::Back));
        assert_eq!(pressed_button(0b1_0000), Some(MouseButton::Forward));
    }

    #[test]
    fn mouse_events_are_local_to_the_view() {
        let root = root();
        let s = view(&root, 2, ViewKind::Scroll, rect(10.0, 10.0, 200.0, 200.0));
        s.state_mut().scroll.as_mut().unwrap().y = Points(40.0);
        let c = view(&s, 4, ViewKind::View, rect(5.0, 50.0, 50.0, 50.0));
        let modifiers = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let EventPayload::Mouse(e) =
            mouse_payload(&c, (20.0, 30.0), modifiers, Some(MouseButton::Left), None)
        else {
            panic!("not a mouse event");
        };
        assert!((e.position.x.0 - 5.0).abs() < 1e-4, "{:?}", e.position);
        assert!((e.position.y.0 - 10.0).abs() < 1e-4, "{:?}", e.position);
        assert_eq!((e.page_position.x.0, e.page_position.y.0), (20.0, 30.0));
        assert!(e.modifiers.ctrl && !e.modifiers.shift);
        assert_eq!(e.pressed_button, Some(MouseButton::Left));
    }

    #[test]
    fn cursors() {
        use nsh_core::Cursor as C;
        assert_eq!(css_cursor(C::Auto), None);
        assert_eq!(css_cursor(C::Default), Some(Cursor::Arrow));
        assert_eq!(css_cursor(C::Pointer), Some(Cursor::Hand));
        assert_eq!(css_cursor(C::NotAllowed), Some(Cursor::NotAllowed));
        assert_eq!(css_cursor(C::None), Some(Cursor::Hidden));
        assert_eq!(css_cursor(C::NwseResize), Some(Cursor::ResizeNwse));
        assert_eq!(css_cursor(C::NeswResize), Some(Cursor::ResizeNesw));
        assert_eq!(css_cursor(C::VerticalText), Some(Cursor::VerticalText));
    }

    #[test]
    fn ctrl_wheel_zooms_by_notches() {
        assert!((zoom_factor(-ZOOM_NOTCH.0) - 1.1).abs() < 1e-5);
        assert!((zoom_factor(2.0 * ZOOM_NOTCH.0) - 1.0 / 1.21).abs() < 1e-5);
    }

    #[test]
    fn retiring_a_held_press_owner_cancels_after_its_hit_child_moves() {
        use nsh_core::{MountItem, ViewKind};

        for retirement in [
            None,
            Some(MountItem::Remove { id: 2 }),
            Some(MountItem::Delete { id: 2 }),
        ] {
            let surface = Surface::new(nsh_engine::Environment::default());
            surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
            for (id, parent, frame) in [
                (2, ROOT_ID, rect(0.0, 0.0, 100.0, 100.0)),
                (6, ROOT_ID, rect(200.0, 0.0, 100.0, 100.0)),
                (4, 2, rect(0.0, 0.0, 50.0, 50.0)),
            ] {
                for item in [
                    MountItem::Create {
                        id,
                        kind: ViewKind::View,
                    },
                    MountItem::Frame { id, frame },
                    MountItem::Insert {
                        parent,
                        child: id,
                        before: None,
                    },
                ] {
                    surface.mounter.borrow_mut().apply(&surface, &item);
                }
            }
            let owner = surface.view(2).unwrap();
            owner.state_mut().events.set(EventKind::Press, true);
            track_states(&surface, &owner, PRESSED);
            let mouse = |kind| {
                pointer(
                    &surface,
                    PointerEvent {
                        kind,
                        x: 20.0,
                        y: 20.0,
                        button: 0,
                        pointer: 1,
                        touch: false,
                        pen: false,
                        time: surface.clock(),
                        modifiers: Modifiers::default(),
                        clicks: 1,
                        buttons: u8::from(matches!(kind, PointerKind::Down | PointerKind::Move)),
                    },
                )
            };
            mouse(PointerKind::Down);
            assert_eq!(owner.state().states & PRESSED, PRESSED);
            surface.mounter.borrow_mut().apply(
                &surface,
                &MountItem::Insert {
                    parent: 6,
                    child: 4,
                    before: None,
                },
            );
            // The hit child moved away, but the original press is still held
            // by A. Removing or deleting A must revoke it before Up can
            // fire press_out.
            assert_eq!(surface.input.pointers.borrow().len(), 1);
            if let Some(item) = retirement {
                surface.mounter.borrow_mut().apply(&surface, &item);
                assert!(surface.input.pointers.borrow().is_empty());
                assert_eq!(owner.state().states & PRESSED, 0);
            } else {
                surface.mounter.borrow_mut().apply(
                    &surface,
                    &MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: Some(6),
                    },
                );
                assert_eq!(surface.input.pointers.borrow().len(), 1);
                assert_eq!(owner.state().states & PRESSED, PRESSED);
            }
            mouse(PointerKind::Up);
            assert!(surface.input.pointers.borrow().is_empty());
            assert_eq!(owner.state().states & PRESSED, 0);
        }
    }

    #[test]
    fn drag_view_picks_the_innermost_view_in_a_drag_region() {
        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 100.0);
        let bar = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(0.0, 0.0, 200.0, 40.0),
        );
        bar.state_mut().props.window_drag = Some(true);
        props_changed(&surface, &bar);
        let child = view(&bar, 4, ViewKind::View, rect(10.0, 5.0, 50.0, 30.0));
        let excluded = view(&bar, 6, ViewKind::View, rect(70.0, 5.0, 50.0, 30.0));
        excluded.state_mut().props.window_drag = Some(false);
        props_changed(&surface, &excluded);
        let button = view(&bar, 8, ViewKind::View, rect(130.0, 5.0, 50.0, 30.0));
        button.state_mut().events.set(EventKind::Press, true);

        assert_eq!(window_part(&surface, 5.0, 5.0), Some(WindowPart::Drag));
        assert_eq!(drag_view(&surface, 5.0, 5.0), Some(bar));
        assert_eq!(drag_view(&surface, 20.0, 15.0), Some(child));
        assert_eq!(window_part(&surface, 80.0, 15.0), None);
        assert_eq!(drag_view(&surface, 80.0, 15.0), None);
        assert_eq!(window_part(&surface, 140.0, 15.0), None);
        assert_eq!(drag_view(&surface, 140.0, 15.0), None);
    }

    /// The hit test for the window's parts runs only while a view marks one
    /// (`props_changed`, as the mounter tells it each view's props).
    #[test]
    fn window_parts_are_looked_for_only_while_a_view_marks_one() {
        use nsh_core::desktop::{ResizeEdge, WindowControl};

        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 100.0);
        let bar = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(0.0, 0.0, 200.0, 40.0),
        );
        assert!(surface.input.window_parts.borrow().is_empty());
        assert_eq!(window_part(&surface, 5.0, 5.0), None);

        // Marked, but not told: the views are not looked at.
        bar.state_mut().props.window_drag = Some(true);
        assert_eq!(window_part(&surface, 5.0, 5.0), None);
        props_changed(&surface, &bar);
        assert_eq!(window_part(&surface, 5.0, 5.0), Some(WindowPart::Drag));

        bar.state_mut().props.window_drag = None;
        bar.state_mut().props.window_control = Some(WindowControl::Close);
        props_changed(&surface, &bar);
        assert_eq!(
            window_part(&surface, 5.0, 5.0),
            Some(WindowPart::Control(WindowControl::Close))
        );

        bar.state_mut().props.window_control = None;
        bar.state_mut().props.window_resize = Some(ResizeEdge::Top);
        props_changed(&surface, &bar);
        assert_eq!(
            window_part(&surface, 5.0, 5.0),
            Some(WindowPart::Resize(ResizeEdge::Top))
        );

        // `windowDrag: false` only stops a search: nothing to look for.
        bar.state_mut().props.window_resize = None;
        bar.state_mut().props.window_drag = Some(false);
        props_changed(&surface, &bar);
        assert!(surface.input.window_parts.borrow().is_empty());
        assert_eq!(window_part(&surface, 5.0, 5.0), None);

        // A view marked, then the app stopped: its views are gone.
        bar.state_mut().props.window_drag = Some(true);
        props_changed(&surface, &bar);
        assert!(!surface.input.window_parts.borrow().is_empty());
        reset(&surface);
        assert!(surface.input.window_parts.borrow().is_empty());
    }

    #[test]
    fn a_scroll_bar_thumb_shows_an_arrow_over_text_content() {
        // #6001: content with an I-beam must not lend it to the thumb,
        // neither under the pointer nor while dragging it off the bar.
        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        let scroll = view(
            &surface.root,
            2,
            ViewKind::Scroll,
            rect(0.0, 0.0, 200.0, 200.0),
        );
        {
            let mut s = scroll.state_mut();
            let st = s.scroll.as_mut().unwrap();
            st.indicator = true;
            st.content = nsh_core::geometry::size(Points(200.0), Points(1000.0));
        }
        let text = view(&scroll, 4, ViewKind::View, rect(0.0, 0.0, 200.0, 1000.0));
        text.state_mut().style.cursor = nsh_core::Cursor::Text;
        assert!(crate::scroll::grabs_thumb(&scroll, 197.0, 10.0));

        assert_eq!(cursor(&surface, 50.0, 10.0), Cursor::Text);
        assert_eq!(cursor(&surface, 197.0, 10.0), Cursor::Arrow);

        down(
            &surface,
            Key::Mouse,
            0,
            197.0,
            10.0,
            0.0,
            1,
            Modifiers::default(),
        );
        assert!(matches!(
            surface.input.pointers.borrow()[0].mode,
            Mode::Thumb(..)
        ));
        assert_eq!(cursor(&surface, 50.0, 100.0), Cursor::Arrow);
        up(&surface, Key::Mouse, Some((50.0, 100.0)), 0.1, false);
        assert_eq!(cursor(&surface, 50.0, 100.0), Cursor::Text);
    }

    #[test]
    fn removing_pressed_view_clears_capture_and_pressed_state() {
        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 100.0);
        let button = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(10.0, 10.0, 80.0, 40.0),
        );
        button.state_mut().events.set(EventKind::Press, true);
        button.state_mut().tracked = PRESSED;

        down(
            &surface,
            Key::Mouse,
            0,
            20.0,
            20.0,
            0.0,
            1,
            Modifiers::default(),
        );
        assert_eq!(surface.input.pointers.borrow().len(), 1);
        assert_ne!(button.state().states & PRESSED, 0);

        removed(&surface, &button);
        assert!(surface.input.pointers.borrow().is_empty());
        assert_eq!(button.state().states & PRESSED, 0);
    }

    #[test]
    fn removing_child_inside_pressed_view_keeps_outer_press() {
        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 100.0);
        let button = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(10.0, 10.0, 80.0, 40.0),
        );
        button.state_mut().events.set(EventKind::Press, true);
        button.state_mut().tracked = PRESSED;
        let label = view(&button, 3, ViewKind::View, rect(0.0, 0.0, 80.0, 40.0));

        down(
            &surface,
            Key::Mouse,
            0,
            20.0,
            20.0,
            0.0,
            1,
            Modifiers::default(),
        );
        assert_eq!(surface.input.pointers.borrow()[0].target, label);

        removed(&surface, &label);
        let pointers = surface.input.pointers.borrow();
        assert_eq!(pointers.len(), 1);
        assert_eq!(pointers[0].target, button);
        assert!(pointers[0].press.is_some());
        assert_ne!(button.state().states & PRESSED, 0);
    }

    #[test]
    fn removing_row_inside_scrolling_view_keeps_scroll_alive() {
        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        let scroll = view(
            &surface.root,
            2,
            ViewKind::Scroll,
            rect(0.0, 0.0, 200.0, 200.0),
        );
        let row = view(&scroll, 3, ViewKind::View, rect(0.0, 0.0, 200.0, 60.0));
        let btn = view(&row, 4, ViewKind::View, rect(0.0, 0.0, 200.0, 60.0));
        btn.state_mut().events.set(EventKind::Press, true);
        btn.state_mut().events.set(EventKind::Touch, true);

        down(
            &surface,
            Key::Touch(1),
            0,
            20.0,
            20.0,
            0.0,
            1,
            Modifiers::default(),
        );
        assert!(surface.input.pointers.borrow()[0].reporting);
        surface.input.pointers.borrow_mut()[0].mode = Mode::Scroll(scroll.clone(), (20.0, 20.0));

        removed(&surface, &row);
        let pointers = surface.input.pointers.borrow();
        assert_eq!(pointers.len(), 1);
        assert_eq!(pointers[0].target, scroll);
        assert!(matches!(pointers[0].mode, Mode::Scroll(ref v, _) if *v == scroll));
        assert!(pointers[0].press.is_none());
        assert!(!pointers[0].reporting);
    }

    #[test]
    fn removing_active_pan_view_through_mounter_does_not_reborrow_mounter() {
        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        {
            let mut mounter = surface.mounter.borrow_mut();
            mounter.apply(
                &surface,
                &nsh_core::MountItem::Create {
                    id: 10,
                    kind: ViewKind::View,
                },
            );
            mounter.apply(
                &surface,
                &nsh_core::MountItem::Insert {
                    parent: ROOT_ID,
                    child: 10,
                    before: None,
                },
            );
        }
        let pan = surface.view(10).expect("mounted pan view");
        pan.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        pan.state_mut().events.set(EventKind::PanEnd, true);

        down(
            &surface,
            Key::Mouse,
            0,
            20.0,
            20.0,
            0.0,
            1,
            Modifiers::default(),
        );
        surface.input.pointers.borrow_mut()[0].mode = Mode::Pan(pan);

        // Removing inside Mounter::apply holds a mutable borrow of surface.mounter.
        surface
            .mounter
            .borrow_mut()
            .apply(&surface, &nsh_core::MountItem::Remove { id: 10 });
        assert!(surface.input.pointers.borrow().is_empty());
    }

    #[test]
    fn removing_long_press_child_cancels_long_press_and_preserves_parent_tap() {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, WM_TIMER,
        };

        let surface = Surface::new(Default::default());
        surface.record_events();
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 100.0);
        {
            let mut mounter = surface.mounter.borrow_mut();
            for id in [2, 4, 3] {
                mounter.apply(
                    &surface,
                    &nsh_core::MountItem::Create {
                        id,
                        kind: ViewKind::View,
                    },
                );
            }
            for (parent, child) in [(ROOT_ID, 2), (2, 4), (4, 3)] {
                mounter.apply(
                    &surface,
                    &nsh_core::MountItem::Insert {
                        parent,
                        child,
                        before: None,
                    },
                );
            }
        }
        let parent = surface.view(2).expect("mounted parent");
        parent.state_mut().frame = rect(10.0, 10.0, 100.0, 40.0);
        parent.state_mut().events.set(EventKind::Press, true);
        parent.state_mut().events.set(EventKind::PressDown, true);
        parent.state_mut().events.set(EventKind::PressUp, true);
        let wrapper = surface.view(4).expect("mounted wrapper");
        wrapper.state_mut().frame = rect(0.0, 0.0, 100.0, 40.0);
        let child = surface.view(3).expect("mounted child");
        child.state_mut().frame = rect(0.0, 0.0, 100.0, 40.0);
        child.state_mut().events.set(EventKind::LongPress, true);
        child.state_mut().props.long_press_delay = Some(15.0);

        down(
            &surface,
            Key::Mouse,
            0,
            20.0,
            20.0,
            0.0,
            1,
            Modifiers::default(),
        );
        assert_eq!(
            surface.input.pointers.borrow()[0]
                .press
                .as_ref()
                .and_then(|p| p.long_node),
            Some(3)
        );

        // Removing the ancestor wrapper must clear the descendant long-press
        // target via O(depth) surface lookup while preserving the parent tap.
        surface
            .mounter
            .borrow_mut()
            .apply(&surface, &nsh_core::MountItem::Remove { id: 4 });

        // Pump Win32 thread timers past the 15 ms long-press deadline.
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
        while TIMERS.with(|t| !t.borrow().is_empty()) && std::time::Instant::now() < deadline {
            let mut msg = MSG::default();
            // SAFETY: pumps WM_TIMER messages for this test thread.
            while unsafe { PeekMessageW(&mut msg, None, WM_TIMER, WM_TIMER, PM_REMOVE) }.as_bool() {
                unsafe {
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            TIMERS.with(|t| t.borrow().is_empty()),
            "timer must have fired"
        );

        up(&surface, Key::Mouse, Some((20.0, 20.0)), 0.05, false);
        let events = surface.take_events();
        assert!(
            !events
                .iter()
                .any(|(_, kind, _)| *kind == EventKind::LongPress),
            "removed child must not fire LongPress: {events:?}"
        );
        let parent_presses = events
            .iter()
            .filter(|(id, kind, _)| *id == 2 && *kind == EventKind::Press)
            .count();
        assert_eq!(
            parent_presses, 1,
            "parent tap must still fire once: {events:?}"
        );
    }

    #[test]
    fn updating_text_cancels_pressed_inline_link_span() {
        use std::sync::Arc;

        use nsh_core::{AttributedText, EventMask, TextLayout, TextLink};

        let surface = Surface::new(Default::default());
        surface.record_events();
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 100.0);
        {
            let mut mounter = surface.mounter.borrow_mut();
            mounter.apply(
                &surface,
                &nsh_core::MountItem::Create {
                    id: 20,
                    kind: ViewKind::Text,
                },
            );
            mounter.apply(
                &surface,
                &nsh_core::MountItem::Insert {
                    parent: ROOT_ID,
                    child: 20,
                    before: None,
                },
            );
        }
        let text_view = surface.view(20).expect("mounted text view");
        text_view.state_mut().frame = rect(0.0, 0.0, 200.0, 40.0);

        let mut link_events = EventMask::default();
        link_events.set(EventKind::Press, true);
        link_events.set(EventKind::PressDown, true);
        link_events.set(EventKind::PressUp, true);

        let with_link = AttributedText {
            text: "click".into(),
            links: vec![TextLink {
                start: 0,
                end: 5,
                node: 99,
                events: link_events,
                focus_stop: true,
            }],
            ..AttributedText::default()
        };
        surface.mounter.borrow_mut().apply(
            &surface,
            &nsh_core::MountItem::Text {
                id: 20,
                text: Arc::new(with_link),
                layout: TextLayout(Arc::new(())),
                content: rect(0.0, 0.0, 200.0, 40.0),
            },
        );

        let pinch_sibling = view(
            &surface.root,
            21,
            ViewKind::View,
            rect(0.0, 50.0, 200.0, 50.0),
        );
        pinch_sibling
            .state_mut()
            .events
            .set(EventKind::PinchStart, true);

        let mut press = Press::new(text_view.clone(), 99, link_events, None, 1);
        press.pressed = true;
        put(
            &surface,
            Pointer {
                key: Key::Touch(1),
                id: 1,
                button: 0,
                touch: true,
                x: 10.0,
                y: 10.0,
                start: (10.0, 10.0),
                start_time: 0.0,
                time: 0.0,
                velocity: VelocityTracker::default(),
                target: text_view.clone(),
                path: Vec::new(),
                reporting: false,
                press: Some(press),
                press_origin: None,
                item: None,
                modifiers: Modifiers::default(),
                candidates: Vec::new(),
                gate: None,
                pinch: None,
                pressed: Vec::new(),
                mode: Mode::Idle,
                moved: false,
            },
        );

        let without_link = AttributedText {
            text: "plain".into(),
            ..AttributedText::default()
        };
        surface.mounter.borrow_mut().apply(
            &surface,
            &nsh_core::MountItem::Text {
                id: 20,
                text: Arc::new(without_link),
                layout: TextLayout(Arc::new(())),
                content: rect(0.0, 0.0, 200.0, 40.0),
            },
        );
        {
            let pointers = surface.input.pointers.borrow();
            assert_eq!(
                pointers.len(),
                1,
                "first finger stays tracked while the text view remains mounted"
            );
            assert!(pointers[0].press.is_none());
        }

        // A second finger landing on a pinchable view still pairs with the held
        // first finger to start a two-finger pinch.
        down(
            &surface,
            Key::Touch(2),
            0,
            100.0,
            70.0,
            0.01,
            1,
            Modifiers::default(),
        );
        assert!(
            surface.input.two.borrow().is_some(),
            "held first finger must still participate in two-finger pinch"
        );

        up(&surface, Key::Touch(1), Some((10.0, 10.0)), 0.02, false);
        up(&surface, Key::Touch(2), Some((100.0, 70.0)), 0.02, false);
        let events = surface.take_events();
        assert!(
            !events
                .iter()
                .any(|(id, kind, _)| *id == 99 && *kind == EventKind::Press),
            "removed inline span must not fire Press: {events:?}"
        );
    }

    #[test]
    fn removing_pulled_scroll_view_aborts_without_refresh_and_clears_wheel_phase() {
        let surface = Surface::new(Default::default());
        surface.record_events();

        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        let scroll = view(
            &surface.root,
            2,
            ViewKind::Scroll,
            rect(0.0, 0.0, 200.0, 200.0),
        );
        scroll.state_mut().scroll.as_mut().unwrap().content =
            nsh_core::geometry::size(Points(200.0), Points(600.0));
        scroll.state_mut().events.set(EventKind::Refresh, true);

        // Part A: removing a pulled scroll view must not trigger pull-to-refresh.
        down(
            &surface,
            Key::Touch(1),
            0,
            20.0,
            20.0,
            0.0,
            1,
            Modifiers::default(),
        );
        crate::scroll::drag_begin(&surface, &scroll);
        crate::scroll::drag_move(&surface, &scroll, 0.0, 180.0);
        surface.input.pointers.borrow_mut()[0].mode = Mode::Scroll(scroll.clone(), (20.0, 200.0));

        removed(&surface, &scroll);
        assert!(surface.input.pointers.borrow().is_empty());
        let events = surface.take_events();
        assert!(
            !events
                .iter()
                .any(|(_, kind, _)| *kind == EventKind::Refresh),
            "unmounting a pulled scroll view must not trigger Refresh: {events:?}"
        );

        // Part B: removing a scroll view during a touchpad gesture clears
        // Phase::Wheel { gesture: true } so later mouse wheel steps still work.
        scroll.state_mut().scroll.as_mut().unwrap().y = Points(0.0);
        crate::scroll::wheel_begin(&surface, &scroll);
        *surface.input.wheel.borrow_mut() = Some(Wheel {
            view: scroll.clone(),
            cross: CrossScroll::default(),
            last: 0.0,
        });
        removed(&surface, &scroll);
        assert!(surface.input.wheel.borrow().is_none());

        crate::scroll::wheel_step(&surface, &scroll, 0.0, 40.0);
        std::thread::sleep(std::time::Duration::from_millis(20));
        surface.tick();
        assert!(
            scroll.state().scroll.as_ref().unwrap().y.0 > 0.0,
            "Phase::Wheel must be cleared so subsequent wheel_step scrolls"
        );
    }

    #[test]
    fn removing_wheel_listener_clears_wheel_latch() {
        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        let container = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(0.0, 0.0, 200.0, 200.0),
        );
        let child = view(&container, 3, ViewKind::View, rect(0.0, 0.0, 200.0, 200.0));

        let latched = surface.input.wheel_listener.borrow_mut().route(
            WheelStep::Begin,
            true,
            false,
            |_| true,
            || Some((child.clone(), true)),
        );
        assert!(latched.is_some());
        assert_eq!(surface.input.wheel_listener.borrow().taker(), Some(&child));

        removed(&surface, &container);
        assert!(surface.input.wheel_listener.borrow().taker().is_none());
    }

    #[test]
    fn removing_two_finger_pinch_view_is_order_independent() {
        for reverse in [false, true] {
            let surface = Surface::new(Default::default());
            surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
            let live_view = view(
                &surface.root,
                2,
                ViewKind::View,
                rect(0.0, 0.0, 100.0, 200.0),
            );
            live_view.state_mut().events.set(EventKind::Touch, true);
            let pinch_view = view(
                &surface.root,
                3,
                ViewKind::View,
                rect(100.0, 0.0, 100.0, 200.0),
            );
            pinch_view.state_mut().events.set(EventKind::Touch, true);
            pinch_view.state_mut().events.set(EventKind::PinchEnd, true);

            let make = |key: Key, id: u32, target: NshView| Pointer {
                key,
                id,
                button: 0,
                touch: true,
                x: 20.0,
                y: 20.0,
                start: (20.0, 20.0),
                start_time: 0.0,
                time: 0.0,
                velocity: VelocityTracker::default(),
                path: vec![target.id()],
                target,
                reporting: true,
                press: None,
                press_origin: None,
                item: None,
                modifiers: Modifiers::default(),
                candidates: Vec::new(),
                gate: None,
                pinch: None,
                pressed: Vec::new(),
                mode: Mode::TwoFinger,
                moved: false,
            };

            let finger_a = make(Key::Touch(1), 1, live_view.clone());
            let finger_b = make(Key::Touch(2), 2, pinch_view.clone());
            if reverse {
                put(&surface, finger_b);
                put(&surface, finger_a);
            } else {
                put(&surface, finger_a);
                put(&surface, finger_b);
            }
            *surface.input.two.borrow_mut() = Some(TwoFinger {
                keys: [Key::Touch(1), Key::Touch(2)],
                pinch: Pinch::new(
                    point(Points(20.0), Points(20.0)),
                    point(Points(120.0), Points(20.0)),
                ),
                transform: Transform {
                    view: pinch_view.clone(),
                    pinch: true,
                    rotation: false,
                    zoom: false,
                    scale: 1.0,
                    degrees: 0.0,
                    at: (70.0, 20.0),
                },
            });

            removed(&surface, &pinch_view);
            assert!(surface.input.two.borrow().is_none());
            let pointers = surface.input.pointers.borrow();
            assert_eq!(pointers.len(), 1, "reverse={reverse}");
            assert_eq!(pointers[0].key, Key::Touch(1), "reverse={reverse}");
            assert!(
                pointers[0].reporting,
                "surviving finger must keep reporting (reverse={reverse})"
            );
            assert_eq!(pointers[0].mode, Mode::Free, "reverse={reverse}");
        }
    }

    /// Columns that scroll across rows that do, over 2000 points each way.
    fn two_axes() -> (Rc<Surface>, NshView, NshView) {
        let surface = Surface::new(nsh_core::platform::Environment::default());
        let frame = rect(0.0, 0.0, 300.0, 400.0);
        surface.root.state_mut().frame = frame;
        let rows = view(&surface.root, 2, ViewKind::Scroll, frame);
        let columns = view(&rows, 4, ViewKind::Scroll, rect(0.0, 0.0, 300.0, 2000.0));
        for (v, horizontal) in [(&rows, false), (&columns, true)] {
            let mut state = v.state_mut();
            let s = state.scroll.as_mut().unwrap();
            s.horizontal = horizontal;
            s.content = nsh_core::geometry::size(Points(2000.0), Points(2000.0));
            s.behavior.enabled = true;
        }
        (surface, rows, columns)
    }

    #[test]
    fn a_touchpad_scroll_moves_a_view_along_each_axis() {
        let at = |rows: &NshView, columns: &NshView| {
            let x = columns.state().scroll.as_ref().unwrap().x.0;
            (x, rows.state().scroll.as_ref().unwrap().y.0)
        };
        let pan = |surface: &Rc<Surface>, dx: f32, dy: f32, time: f64| {
            wheel_input(surface, 100.0, 100.0, dx, dy, time, WheelInput::Touchpad)
        };
        let end = |surface: &Rc<Surface>, time: f64| {
            wheel_input(surface, 100.0, 100.0, 0.0, 0.0, time, WheelInput::Stop)
        };
        let (surface, rows, columns) = two_axes();
        for i in 0..10 {
            assert!(pan(&surface, 8.0, 10.0, 1000.0 + f64::from(i)));
        }
        assert_eq!(at(&rows, &columns), (80.0, 100.0));
        assert!(end(&surface, 1020.0));

        // As events of their own, as Windows sends the two axes.
        let (surface, rows, columns) = two_axes();
        for i in 0..10 {
            let time = 1000.0 + 2.0 * f64::from(i);
            assert!(pan(&surface, 0.0, 10.0, time));
            assert!(pan(&surface, 8.0, 0.0, time + 1.0));
        }
        assert_eq!(at(&rows, &columns), (80.0, 100.0));
        // The columns are removed: the rows go on alone.
        removed(&surface, &columns);
        assert!(pan(&surface, 8.0, 10.0, 1030.0));
        assert_eq!(at(&rows, &columns), (80.0, 110.0));
        assert!(end(&surface, 1040.0));

        // Columns that come under the pointer during the scroll stay still.
        let (surface, rows, columns) = two_axes();
        columns.state_mut().frame.origin.y = Points(150.0);
        for i in 0..10 {
            assert!(pan(&surface, 8.0, 10.0, 1000.0 + f64::from(i)));
        }
        assert_eq!(at(&rows, &columns), (0.0, 100.0));

        // One that drifts sideways leaves the columns.
        let (surface, rows, columns) = two_axes();
        for i in 0..10 {
            assert!(pan(&surface, 2.0, 10.0, 1000.0 + f64::from(i)));
        }
        assert_eq!(at(&rows, &columns), (0.0, 100.0));
    }

    #[test]
    fn removing_and_reinserting_overzoomed_scroll_clamps_zoom_to_max() {
        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        {
            let mut mounter = surface.mounter.borrow_mut();
            mounter.apply(
                &surface,
                &nsh_core::MountItem::Create {
                    id: 30,
                    kind: ViewKind::Scroll,
                },
            );
            mounter.apply(
                &surface,
                &nsh_core::MountItem::Insert {
                    parent: ROOT_ID,
                    child: 30,
                    before: None,
                },
            );
        }
        let scroll = surface.view(30).expect("mounted scroll view");
        scroll.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        crate::scroll::content(
            &surface,
            &scroll,
            nsh_core::Size::new(Points(400.0), Points(400.0)),
        );
        let behavior = nsh_core::ScrollBehavior {
            min_zoom: 1.0,
            max_zoom: 2.0,
            bounces_zoom: true,
            pinch: true,
            ..Default::default()
        };
        crate::scroll::behavior(&surface, &scroll, &behavior);

        crate::scroll::pinch_begin(&surface, &scroll);
        crate::scroll::pinch(&surface, &scroll, 3.0, 100.0, 100.0);
        assert!(
            scroll.state().scroll.as_ref().unwrap().zoom > 2.0,
            "bounces_zoom must allow rubber-banding past max_zoom"
        );
        *surface.input.zoom.borrow_mut() = Some((
            Transform {
                view: scroll.clone(),
                pinch: false,
                rotation: false,
                zoom: true,
                scale: 3.0,
                degrees: 0.0,
                at: (100.0, 100.0),
            },
            1,
        ));

        {
            let mut mounter = surface.mounter.borrow_mut();
            mounter.apply(&surface, &nsh_core::MountItem::Remove { id: 30 });
            mounter.apply(
                &surface,
                &nsh_core::MountItem::Insert {
                    parent: ROOT_ID,
                    child: 30,
                    before: None,
                },
            );
        }
        assert!(surface.input.zoom.borrow().is_none());
        assert_eq!(
            scroll.state().scroll.as_ref().unwrap().zoom,
            2.0,
            "Remove -> Insert must clamp over-zoomed scroll back to max_zoom"
        );
        surface.tick();
        assert_eq!(scroll.state().scroll.as_ref().unwrap().zoom, 2.0);
    }

    #[test]
    fn right_click_on_inline_link_dispatches_to_link_span_and_respects_dismiss() {
        use std::sync::Arc;

        use nsh_core::{
            AttributedText, EventMask, ResolvedTextStyle, TextEngine, TextLink, TextPosition,
        };

        let surface = Surface::new(Default::default());
        surface.record_events();
        surface.root.state_mut().frame = rect(0.0, 0.0, 300.0, 120.0);

        {
            let mut mounter = surface.mounter.borrow_mut();
            mounter.apply(
                &surface,
                &nsh_core::MountItem::Create {
                    id: 2,
                    kind: ViewKind::View,
                },
            );
            mounter.apply(
                &surface,
                &nsh_core::MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            );
            mounter.apply(
                &surface,
                &nsh_core::MountItem::Create {
                    id: 20,
                    kind: ViewKind::Text,
                },
            );
            mounter.apply(
                &surface,
                &nsh_core::MountItem::Insert {
                    parent: 2,
                    child: 20,
                    before: None,
                },
            );
        }
        let outer = surface.view(2).expect("mounted outer view");
        outer.state_mut().frame = rect(0.0, 0.0, 300.0, 120.0);
        outer.state_mut().events.set(EventKind::ContextMenu, true);
        let text_view = surface.view(20).expect("mounted text view");
        text_view.state_mut().frame = rect(0.0, 0.0, 300.0, 40.0);

        let mut link_events = EventMask::default();
        link_events.set(EventKind::ContextMenu, true);
        let mut hover_only = EventMask::default();
        hover_only.set(EventKind::MouseEnter, true);

        let mut attributed = AttributedText::default();
        attributed.push(
            "Plain link end",
            ResolvedTextStyle {
                font_size: Points(14.0),
                ..Default::default()
            },
        );
        // Outer link spans "link" (6..10); inner hover-only span covers "in" (7..9).
        attributed.links = vec![
            TextLink {
                start: 6,
                end: 10,
                node: 99,
                events: link_events,
                focus_stop: true,
            },
            TextLink {
                start: 7,
                end: 9,
                node: 100,
                events: hover_only,
                focus_stop: false,
            },
        ];

        let engine = crate::text::DWriteTextEngine::new(crate::text::ui_family());
        let prepared = engine.prepare(&attributed);
        let measured = engine.measure(&prepared, Some(Points(300.0)));
        let layout = engine.layout(&prepared, measured);
        let link_caret = engine
            .caret_rect(
                &layout,
                TextPosition::new(7, nsh_core::Affinity::Downstream),
            )
            .expect("caret inside link");
        let plain_caret = engine
            .caret_rect(
                &layout,
                TextPosition::new(1, nsh_core::Affinity::Downstream),
            )
            .expect("caret inside plain text");

        surface.mounter.borrow_mut().apply(
            &surface,
            &nsh_core::MountItem::Text {
                id: 20,
                text: Arc::new(attributed),
                layout,
                content: rect(0.0, 0.0, measured.width.0, measured.height.0),
            },
        );
        let _ = text_view;

        let link_x = link_caret.origin.x.0 + 1.0;
        let link_y = link_caret.origin.y.0 + link_caret.size.height.0 * 0.5;
        let plain_x = plain_caret.origin.x.0 + 1.0;
        let plain_y = plain_caret.origin.y.0 + plain_caret.size.height.0 * 0.5;

        // 1. Right-click inside the nested hover-only span dispatches to the enclosing link span (99).
        assert!(context_menu(&surface, link_x, link_y, Modifiers::default()));
        let events = surface.take_events();
        assert_eq!(
            events
                .iter()
                .filter(|(_, kind, _)| *kind == EventKind::ContextMenu)
                .map(|(id, _, _)| *id)
                .collect::<Vec<_>>(),
            vec![99],
            "expected inline link span 99 to receive ContextMenu: {events:?}"
        );

        // 2. Right-click on plain text falls through to outer View (2).
        assert!(context_menu(
            &surface,
            plain_x,
            plain_y,
            Modifiers::default()
        ));
        let events = surface.take_events();
        assert_eq!(
            events
                .iter()
                .filter(|(_, kind, _)| *kind == EventKind::ContextMenu)
                .map(|(id, _, _)| *id)
                .collect::<Vec<_>>(),
            vec![2],
            "expected outer view 2 to receive ContextMenu on non-link text: {events:?}"
        );

        // 3. When root is watching PressOutside (an open overlay), right-clicking the link only dismisses it.
        surface
            .root
            .state_mut()
            .events
            .set(EventKind::PressOutside, true);
        assert!(context_menu(&surface, link_x, link_y, Modifiers::default()));
        let events = surface.take_events();
        assert_eq!(
            events
                .iter()
                .filter(|(_, kind, _)| *kind == EventKind::ContextMenu)
                .map(|(id, _, _)| *id)
                .collect::<Vec<_>>(),
            vec![ROOT_ID],
            "expected Dismiss on ROOT_ID while overlay watches PressOutside: {events:?}"
        );
    }

    #[test]
    fn js_responder_block_clears_and_suppresses_hover_until_cleared() {
        let surface = Surface::new(Default::default());
        surface.record_events();
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        let button = view(
            &surface.root,
            40,
            ViewKind::View,
            rect(10.0, 10.0, 80.0, 40.0),
        );
        button.state_mut().events.set(EventKind::MouseEnter, true);
        button.state_mut().events.set(EventKind::MouseLeave, true);
        events_changed(&surface, &button);

        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Move,
                x: 20.0,
                y: 20.0,
                button: 0,
                buttons: 0,
                pointer: 1,
                touch: false,
                pen: false,
                time: 0.01,
                modifiers: Modifiers::default(),
                clicks: 0,
            },
        );
        assert_eq!(
            surface.input.hovered.borrow().as_slice(),
            std::slice::from_ref(&button)
        );
        let _ = surface.take_events();

        command(
            &surface,
            Some(&button),
            &Command::SetJsResponder { block: true },
        );
        assert!(surface.input.hovered.borrow().is_empty());
        let leave_events = surface.take_events();
        assert!(
            leave_events
                .iter()
                .any(|(id, kind, _)| *id == 40 && *kind == EventKind::MouseLeave),
            "blocking JS responder must emit MouseLeave: {leave_events:?}"
        );

        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Move,
                x: 25.0,
                y: 25.0,
                button: 0,
                buttons: 1,
                pointer: 1,
                touch: false,
                pen: false,
                time: 0.02,
                modifiers: Modifiers::default(),
                clicks: 0,
            },
        );
        assert!(
            surface.input.hovered.borrow().is_empty(),
            "hover must stay suppressed while js_block is active"
        );

        command(&surface, None, &Command::ClearJsResponder);
        batch_applied(&surface);
        assert_eq!(surface.input.hovered.borrow().as_slice(), &[button]);
    }

    #[test]
    fn js_responder_clear_restores_hover_in_app_window_root() {
        use nsh_core::desktop::DesktopCommand;
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        // Decoy button at the same coordinates in the hidden host root.
        let host_decoy = view(
            &surface.root,
            41,
            ViewKind::View,
            rect(10.0, 10.0, 80.0, 40.0),
        );
        host_decoy
            .state_mut()
            .events
            .set(EventKind::MouseEnter, true);
        events_changed(&surface, &host_decoy);

        let window_root = NshView::new(42, ViewKind::Modal);
        window_root.insert_before(&surface.root, None);
        crate::app_window::command(
            &surface,
            window_root.id(),
            Some(&window_root),
            &DesktopCommand::OpenWindow(Default::default()),
        );
        window_root.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        let button = view(
            &window_root,
            43,
            ViewKind::View,
            rect(10.0, 10.0, 80.0, 40.0),
        );
        button.state_mut().events.set(EventKind::MouseEnter, true);
        button.state_mut().events.set(EventKind::MouseLeave, true);
        events_changed(&surface, &button);

        {
            let _root = crate::app_window::enter(&surface, window_root.id()).unwrap();
            pointer(
                &surface,
                PointerEvent {
                    kind: PointerKind::Move,
                    x: 20.0,
                    y: 20.0,
                    button: 0,
                    buttons: 0,
                    pointer: 1,
                    touch: false,
                    pen: false,
                    time: 0.01,
                    modifiers: Modifiers::default(),
                    clicks: 0,
                },
            );
        }
        assert_eq!(
            surface.input.hovered.borrow().as_slice(),
            std::slice::from_ref(&button)
        );

        // Blocking JS responder clears hover; ClearJsResponder + batch_applied run
        // outside `app_window::enter`, as during real batch application.
        command(
            &surface,
            Some(&button),
            &Command::SetJsResponder { block: true },
        );
        assert!(surface.input.hovered.borrow().is_empty());

        {
            let _root = crate::app_window::enter(&surface, window_root.id()).unwrap();
            pointer(
                &surface,
                PointerEvent {
                    kind: PointerKind::Move,
                    x: 25.0,
                    y: 25.0,
                    button: 0,
                    buttons: 1,
                    pointer: 1,
                    touch: false,
                    pen: false,
                    time: 0.02,
                    modifiers: Modifiers::default(),
                    clicks: 0,
                },
            );
        }
        assert!(surface.input.hovered.borrow().is_empty());

        command(&surface, None, &Command::ClearJsResponder);
        batch_applied(&surface);
        assert_eq!(
            surface.input.hovered.borrow().as_slice(),
            &[button],
            "batch_applied must restore hover against the pointer's app_window root, not surface.root"
        );

        app.stop();
        // SAFETY: the host HWND belongs to this test.
        unsafe {
            let _ = DestroyWindow(app.hwnd());
        }
    }

    #[test]
    fn press_recovers_after_passive_layout_shift_and_ignores_disabled_on_release() {
        let surface = Surface::new(Default::default());
        surface.record_events();
        surface.root.state_mut().frame = rect(0.0, 0.0, 300.0, 300.0);
        let button = view(
            &surface.root,
            50,
            ViewKind::View,
            rect(10.0, 10.0, 80.0, 40.0),
        );
        button.state_mut().events.set(EventKind::Press, true);
        button.state_mut().events.set(EventKind::PressDown, true);
        button.state_mut().events.set(EventKind::PressUp, true);

        let fired_press = |surface: &Surface| {
            surface
                .take_events()
                .iter()
                .any(|(id, kind, _)| *id == 50 && *kind == EventKind::Press)
        };

        down(
            &surface,
            Key::Mouse,
            0,
            25.0,
            25.0,
            0.0,
            1,
            Modifiers::default(),
        );
        // Simulate a streaming layout shift moving the button out from under the pointer.
        button.state_mut().frame = rect(10.0, 120.0, 80.0, 40.0);
        up(&surface, Key::Mouse, Some((25.0, 25.0)), 10.0, false);
        assert!(
            fired_press(&surface),
            "passive layout shift must still fire Press"
        );

        // Releasing outside a stationary button must not trigger shift recovery.
        button.state_mut().frame = rect(10.0, 10.0, 80.0, 40.0);
        down(
            &surface,
            Key::Mouse,
            0,
            25.0,
            25.0,
            20.0,
            1,
            Modifiers::default(),
        );
        up(&surface, Key::Mouse, Some((200.0, 200.0)), 30.0, false);
        assert!(
            !fired_press(&surface),
            "releasing outside a stationary button must not fire Press"
        );

        // If the button becomes disabled before pointer-up, Press must not fire.
        down(
            &surface,
            Key::Mouse,
            0,
            25.0,
            25.0,
            40.0,
            1,
            Modifiers::default(),
        );
        button.state_mut().props.accessibility.state.disabled = true;
        up(&surface, Key::Mouse, Some((25.0, 25.0)), 50.0, false);
        assert!(
            !fired_press(&surface),
            "button disabled before release must not fire Press"
        );
        button.state_mut().props.accessibility.state.disabled = false;

        // Shifted button that became hidden before release must not recover Press.
        down(
            &surface,
            Key::Mouse,
            0,
            25.0,
            25.0,
            60.0,
            1,
            Modifiers::default(),
        );
        button.state_mut().frame = rect(10.0, 120.0, 80.0, 40.0);
        button.state_mut().style.hidden = true;
        up(&surface, Key::Mouse, Some((25.0, 25.0)), 70.0, false);
        assert!(
            !fired_press(&surface),
            "hidden shifted button must not fire Press"
        );
        button.state_mut().style.hidden = false;

        // Shifted button with pointerEvents="none" must not recover Press.
        button.state_mut().frame = rect(10.0, 10.0, 80.0, 40.0);
        down(
            &surface,
            Key::Mouse,
            0,
            25.0,
            25.0,
            80.0,
            1,
            Modifiers::default(),
        );
        button.state_mut().frame = rect(10.0, 120.0, 80.0, 40.0);
        button.state_mut().props.pointer_events = PointerEvents::None;
        up(&surface, Key::Mouse, Some((25.0, 25.0)), 90.0, false);
        assert!(
            !fired_press(&surface),
            "pointerEvents=none shifted button must not fire Press"
        );
        button.state_mut().props.pointer_events = PointerEvents::Auto;

        // Shifted button that detached before release must not recover Press.
        button.state_mut().frame = rect(10.0, 10.0, 80.0, 40.0);
        down(
            &surface,
            Key::Mouse,
            0,
            25.0,
            25.0,
            100.0,
            1,
            Modifiers::default(),
        );
        button.state_mut().frame = rect(10.0, 120.0, 80.0, 40.0);
        button.unparent();
        up(&surface, Key::Mouse, Some((25.0, 25.0)), 110.0, false);
        assert!(
            !fired_press(&surface),
            "detached shifted button must not fire Press"
        );
    }

    #[test]
    fn release_suppresses_press_when_target_becomes_disabled_hidden_non_interactive_or_detached() {
        let surface = Surface::new(Default::default());
        surface.record_events();
        surface.root.state_mut().frame = rect(0.0, 0.0, 300.0, 300.0);
        let container = view(
            &surface.root,
            40,
            ViewKind::View,
            rect(0.0, 0.0, 200.0, 200.0),
        );
        let button = view(&container, 50, ViewKind::View, rect(10.0, 10.0, 80.0, 40.0));
        button.state_mut().events.set(EventKind::Press, true);
        button.state_mut().events.set(EventKind::PressDown, true);
        button.state_mut().events.set(EventKind::PressUp, true);

        let take_kinds = |surface: &Surface| -> Vec<EventKind> {
            surface
                .take_events()
                .into_iter()
                .filter(|(id, kind, _)| {
                    *id == 50
                        && matches!(
                            kind,
                            EventKind::PressDown | EventKind::PressUp | EventKind::Press
                        )
                })
                .map(|(_, kind, _)| kind)
                .collect()
        };

        // Control: enabled, visible, attached button fires PressDown, PressUp, Press.
        down(
            &surface,
            Key::Mouse,
            0,
            25.0,
            25.0,
            0.0,
            1,
            Modifiers::default(),
        );
        up(&surface, Key::Mouse, Some((25.0, 25.0)), 10.0, false);
        assert_eq!(
            take_kinds(&surface),
            vec![EventKind::PressDown, EventKind::PressUp, EventKind::Press]
        );

        // pointerEvents="box-none" on the pressed container itself remains eligible.
        button.state_mut().props.pointer_events = PointerEvents::BoxNone;
        assert!(can_release_press(&surface, &button));
        button.state_mut().props.pointer_events = PointerEvents::Auto;

        // Disabled before release emits PressUp to pair with PressDown but suppresses Press.
        down(
            &surface,
            Key::Mouse,
            0,
            25.0,
            25.0,
            20.0,
            1,
            Modifiers::default(),
        );
        button.state_mut().props.accessibility.state.disabled = true;
        up(&surface, Key::Mouse, Some((25.0, 25.0)), 30.0, false);
        assert_eq!(
            take_kinds(&surface),
            vec![EventKind::PressDown, EventKind::PressUp]
        );
        button.state_mut().props.accessibility.state.disabled = false;

        // Hidden on self or ancestor suppresses Press.
        down(
            &surface,
            Key::Mouse,
            0,
            25.0,
            25.0,
            40.0,
            1,
            Modifiers::default(),
        );
        container.state_mut().style.hidden = true;
        up(&surface, Key::Mouse, Some((25.0, 25.0)), 50.0, false);
        assert_eq!(
            take_kinds(&surface),
            vec![EventKind::PressDown, EventKind::PressUp]
        );
        container.state_mut().style.hidden = false;

        // pointerEvents="none" on self or "box-only" on ancestor suppresses Press.
        down(
            &surface,
            Key::Mouse,
            0,
            25.0,
            25.0,
            60.0,
            1,
            Modifiers::default(),
        );
        button.state_mut().props.pointer_events = PointerEvents::None;
        up(&surface, Key::Mouse, Some((25.0, 25.0)), 70.0, false);
        assert_eq!(
            take_kinds(&surface),
            vec![EventKind::PressDown, EventKind::PressUp]
        );
        button.state_mut().props.pointer_events = PointerEvents::Auto;

        down(
            &surface,
            Key::Mouse,
            0,
            25.0,
            25.0,
            80.0,
            1,
            Modifiers::default(),
        );
        container.state_mut().props.pointer_events = PointerEvents::BoxOnly;
        up(&surface, Key::Mouse, Some((25.0, 25.0)), 90.0, false);
        assert_eq!(
            take_kinds(&surface),
            vec![EventKind::PressDown, EventKind::PressUp]
        );
        container.state_mut().props.pointer_events = PointerEvents::Auto;

        // Detaching before release suppresses Press.
        down(
            &surface,
            Key::Mouse,
            0,
            25.0,
            25.0,
            100.0,
            1,
            Modifiers::default(),
        );
        button.unparent();
        up(&surface, Key::Mouse, Some((25.0, 25.0)), 110.0, false);
        assert_eq!(
            take_kinds(&surface),
            vec![EventKind::PressDown, EventKind::PressUp]
        );
    }

    #[test]
    fn hold_key_skips_alt_graph_and_replay_does_not_double_drop_wm_char() {
        use nsh_core::{
            EventKind, EventPayload, PayloadValue, ROOT_ID,
            keymap::{KeyBinding, Keymap, Keystroke, When},
            platform::Os,
        };
        use std::sync::Arc;
        use windows::Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW, PostMessageW, WM_CHAR},
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.record_events();
        crate::keymap::set(
            surface,
            Arc::new(Keymap::new(vec![KeyBinding::new(
                9,
                Keystroke::parse("backspace", Os::Windows).unwrap(),
                When::Always,
                false,
            )])),
        );
        let hwnd = surface.hwnd();

        // Arm behind the engine (as happens right after a consumed terminal key).
        crate::text_input::arm_behind_for_test(surface);

        let mut msg = MSG::default();

        // A held Backspace with `translated: true` drops its own WM_CHAR once on hold;
        //    replaying it on `engine_caught_up` must NOT drop a subsequent unrelated WM_CHAR('a').
        let backspace = KeyEvent {
            vk: 0x08,
            down: true,
            repeat: false,
            modifiers: Modifiers::default(),
            scan: 0x0E,
            extended: false,
            sys: false,
            translated: true,
            time: None,
        };
        // SAFETY: posts Backspace's WM_CHAR followed by an unrelated 'a' WM_CHAR.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CHAR, WPARAM(0x08), LPARAM(0));
            let _ = PostMessageW(Some(hwnd), WM_CHAR, WPARAM('a' as usize), LPARAM(0));
        }
        assert!(key(surface, backspace));
        assert!(crate::text_input::has_pending(surface));

        crate::text_input::clear_behind_for_test(surface);
        crate::text_input::engine_caught_up(surface);
        assert!(!crate::text_input::has_pending(surface));
        assert_eq!(
            surface.take_events(),
            vec![(
                ROOT_ID,
                EventKind::KeyCommand,
                EventPayload::Value(PayloadValue::Number(9.0)),
            )]
        );
        // SAFETY: verifies 'a' survived replay of the held Backspace.
        let kept =
            unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_CHAR, WM_CHAR, PM_REMOVE).as_bool() };
        assert!(
            kept,
            "replayed Held::Key must not double-drop the next WM_CHAR"
        );
        assert_eq!(msg.wParam.0, 'a' as usize);
        crate::text_input::stopped(surface);
    }

    #[test]
    fn aux_click_dispatches_after_mouse_up_bubbles_from_common_ancestor_and_cancels() {
        let surface = Surface::new(Default::default());
        surface.record_events();
        surface.root.state_mut().frame = rect(0.0, 0.0, 300.0, 300.0);
        let strip = view(
            &surface.root,
            40,
            ViewKind::View,
            rect(0.0, 0.0, 200.0, 60.0),
        );
        strip.state_mut().events.set(EventKind::MouseUp, true);
        strip.state_mut().events.set(EventKind::AuxClick, true);
        let tab_a = view(&strip, 41, ViewKind::View, rect(0.0, 0.0, 50.0, 40.0));
        tab_a.state_mut().events.set(EventKind::Press, true);
        tab_a.state_mut().events.set(EventKind::MouseUp, true);
        tab_a.state_mut().events.set(EventKind::AuxClick, true);
        let tab_b = view(&strip, 42, ViewKind::View, rect(50.0, 0.0, 50.0, 40.0));
        tab_b.state_mut().events.set(EventKind::MouseUp, true);
        tab_b.state_mut().events.set(EventKind::AuxClick, true);

        let send = |kind: PointerKind, x: f32, y: f32, button: u8, buttons: u8| {
            pointer(
                &surface,
                PointerEvent {
                    kind,
                    x,
                    y,
                    button,
                    buttons,
                    pointer: 1,
                    touch: false,
                    pen: false,
                    time: 0.0,
                    modifiers: Modifiers::default(),
                    clicks: 1,
                },
            );
        };
        let summary = |surface: &Surface| -> Vec<(NodeId, EventKind, Option<AuxClickButton>)> {
            surface
                .take_events()
                .into_iter()
                .filter(|(_, k, _)| {
                    matches!(
                        k,
                        EventKind::Press
                            | EventKind::ContextMenu
                            | EventKind::MouseUp
                            | EventKind::AuxClick
                    )
                })
                .map(|(id, k, p)| {
                    let btn = match p {
                        EventPayload::AuxClick(e) => Some(e.button),
                        _ => None,
                    };
                    (id, k, btn)
                })
                .collect()
        };

        // 1. Middle click on tab_a: MouseUp inner->outer, then AuxClick inner->outer, no Press.
        send(PointerKind::Down, 20.0, 20.0, 2, 1 << 2);
        send(PointerKind::Up, 20.0, 20.0, 2, 0);
        assert_eq!(
            summary(&surface),
            vec![
                (41, EventKind::MouseUp, None),
                (40, EventKind::MouseUp, None),
                (41, EventKind::AuxClick, Some(AuxClickButton::Middle)),
                (40, EventKind::AuxClick, Some(AuxClickButton::Middle)),
            ]
        );

        // 2. Press middle on tab_a (46, 20), release on tab_b (54, 26) within 10pt slop (hypot(8, 6) == 10):
        // only shared parent strip (40) receives AuxClick.
        send(PointerKind::Down, 46.0, 20.0, 2, 1 << 2);
        send(PointerKind::Up, 54.0, 26.0, 2, 0);
        assert_eq!(
            summary(&surface),
            vec![
                (42, EventKind::MouseUp, None),
                (40, EventKind::MouseUp, None),
                (40, EventKind::AuxClick, Some(AuxClickButton::Middle)),
            ]
        );

        // 3. Moving past 10pt slop and returning irreversibly cancels AuxClick.
        send(PointerKind::Down, 20.0, 20.0, 2, 1 << 2);
        send(PointerKind::Move, 31.0, 20.0, 0, 1 << 2);
        send(PointerKind::Move, 20.0, 20.0, 0, 1 << 2);
        send(PointerKind::Up, 20.0, 20.0, 2, 0);
        assert_eq!(
            summary(&surface),
            vec![
                (41, EventKind::MouseUp, None),
                (40, EventKind::MouseUp, None),
            ]
        );

        // 4. Right click: unconsumed emits AuxClick(Right); consumed by ContextMenu does not.
        send(PointerKind::Down, 20.0, 20.0, 1, 1 << 1);
        send(PointerKind::Up, 20.0, 20.0, 1, 0);
        assert_eq!(
            summary(&surface),
            vec![
                (41, EventKind::MouseUp, None),
                (40, EventKind::MouseUp, None),
                (41, EventKind::AuxClick, Some(AuxClickButton::Right)),
                (40, EventKind::AuxClick, Some(AuxClickButton::Right)),
            ]
        );
        strip.state_mut().events.set(EventKind::ContextMenu, true);
        send(PointerKind::Down, 20.0, 20.0, 1, 1 << 1);
        send(PointerKind::Up, 20.0, 20.0, 1, 0);
        assert_eq!(
            summary(&surface),
            vec![
                (40, EventKind::ContextMenu, None),
                (41, EventKind::MouseUp, None),
                (40, EventKind::MouseUp, None),
            ]
        );
        strip.state_mut().events.set(EventKind::ContextMenu, false);

        // 5. Capture loss (Cancel), window deactivation, and target removal cancel AuxClick.
        send(PointerKind::Down, 20.0, 20.0, 4, 1 << 4);
        send(PointerKind::Cancel, -1.0, -1.0, 0, 0);
        send(PointerKind::Up, 20.0, 20.0, 4, 0);
        assert_eq!(
            summary(&surface),
            vec![
                (41, EventKind::MouseUp, None),
                (40, EventKind::MouseUp, None),
            ]
        );

        send(PointerKind::Down, 20.0, 20.0, 4, 1 << 4);
        window_deactivated(&surface, ROOT_ID, HWND::default(), HWND::default());
        send(PointerKind::Up, 20.0, 20.0, 4, 0);
        assert_eq!(
            summary(&surface),
            vec![
                (41, EventKind::MouseUp, None),
                (40, EventKind::MouseUp, None),
            ]
        );

        send(PointerKind::Down, 20.0, 20.0, 2, 1 << 2);
        removed(&surface, &tab_a);
        tab_a.unparent();
        send(PointerKind::Up, 20.0, 20.0, 2, 0);
        assert_eq!(summary(&surface), vec![(40, EventKind::MouseUp, None)]);
    }

    #[test]
    fn late_leave_and_last_pointer_stay_scoped_to_their_window() {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.record_events();
        let mut env = surface.environment.get();
        env.reduce_motion = true;
        surface.environment.set(env);
        let _ = crate::app_window::tests::open_test_window(surface, 7, None);
        let _ = crate::app_window::tests::open_test_window(surface, 8, None);
        let win7 = crate::app_window::root_view(surface, 7).expect("window 7");
        let win8 = crate::app_window::root_view(surface, 8).expect("window 8");
        win7.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        win8.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);

        let top7 = view(&win7, 73, ViewKind::Scroll, rect(0.0, 0.0, 80.0, 80.0));
        let mid7 = view(&win7, 74, ViewKind::Scroll, rect(80.0, 80.0, 120.0, 120.0));
        for s in [&top7, &mid7] {
            crate::scroll::content(surface, s, nsh_core::Size::new(Points(80.0), Points(600.0)));
        }
        let v7 = view(&top7, 70, ViewKind::View, rect(0.0, 0.0, 80.0, 80.0));
        let v8 = view(&win8, 80, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        for v in [&v7, &v8] {
            track_states(surface, v, HOVERED);
            {
                let mut state = v.state_mut();
                state.events.set(EventKind::MouseEnter, true);
                state.events.set(EventKind::MouseLeave, true);
                state.events.set(EventKind::MouseMove, true);
            }
            update_hover_tracking(surface, v);
        }

        let move_in = |win: NodeId, x: f32, y: f32| {
            let _guard = crate::app_window::enter(surface, win);
            pointer(
                surface,
                PointerEvent {
                    kind: PointerKind::Move,
                    x,
                    y,
                    button: 0,
                    buttons: 0,
                    pointer: 1,
                    touch: false,
                    pen: false,
                    time: 1.0,
                    modifiers: Modifiers::default(),
                    clicks: 0,
                },
            );
        };
        let leave_in = |win: NodeId| {
            let _guard = crate::app_window::enter(surface, win);
            pointer(
                surface,
                PointerEvent {
                    kind: PointerKind::Leave,
                    x: -1.0,
                    y: -1.0,
                    button: 0,
                    buttons: 0,
                    pointer: 1,
                    touch: false,
                    pen: false,
                    time: 1.0,
                    modifiers: Modifiers::default(),
                    clicks: 0,
                },
            );
        };

        // Cursor moves from window 7 directly into window 8 (window 8's move
        // arrives before window 7's queued WM_MOUSELEAVE).
        move_in(7, 20.0, 20.0);
        move_in(8, 30.0, 30.0);
        let _ = surface.take_events();

        // Late WM_MOUSELEAVE from window 7 must not clear window 8's hover or `last`.
        leave_in(7);
        let hovered_8_after_late_leave = v8.state().states & HOVERED != 0;
        let events_after_late_leave: Vec<_> = surface
            .take_events()
            .into_iter()
            .map(|(id, kind, _)| (id, kind))
            .collect();

        // Pressing Ctrl in window 7 while the cursor rests in window 8 must not
        // synthesize a phantom MouseMove on window 7 at window 8's coordinates.
        let ctrl_key = KeyEvent {
            vk: windows::Win32::UI::Input::KeyboardAndMouse::VK_CONTROL.0,
            scan: 0,
            extended: false,
            sys: false,
            translated: false,
            time: None,
            down: true,
            repeat: false,
            modifiers: Modifiers {
                ctrl: true,
                ..Default::default()
            },
        };
        {
            let _guard = crate::app_window::enter(surface, 7);
            let _ = key(surface, ctrl_key);
        }
        let events_after_ctrl_in_7: Vec<_> = surface
            .take_events()
            .into_iter()
            .map(|(id, kind, _)| (id, kind))
            .collect();

        // Keyboard scrolling in window 7 while the cursor rests at (30, 30) in
        // window 8 must ignore window 8's coordinates and fall back to window 7's
        // center (`mid7`), not `top7`.
        let down_key = KeyEvent {
            vk: windows::Win32::UI::Input::KeyboardAndMouse::VK_DOWN.0,
            scan: 0,
            extended: true,
            sys: false,
            translated: false,
            time: None,
            down: true,
            repeat: false,
            modifiers: Modifiers::default(),
        };
        {
            let _guard = crate::app_window::enter(surface, 7);
            let _ = key(surface, down_key);
        }
        surface.step_frame_clients_at(surface.clock() + 1.0);
        let top7_y = top7.state().scroll.as_ref().unwrap().y.0;
        let mid7_y = mid7.state().scroll.as_ref().unwrap().y.0;

        // Pressing Ctrl in window 8 (where the cursor actually rests) still reports MouseMove.
        {
            let _guard = crate::app_window::enter(surface, 8);
            let _ = key(surface, ctrl_key);
        }
        let events_after_ctrl_in_8: Vec<_> = surface
            .take_events()
            .into_iter()
            .map(|(id, kind, _)| (id, kind))
            .collect();

        // A real leave of window 8 still clears window 8's hover and emits MouseLeave.
        leave_in(8);
        let hovered_8_after_real_leave = v8.state().states & HOVERED != 0;
        let events_after_real_leave: Vec<_> = surface
            .take_events()
            .into_iter()
            .map(|(id, kind, _)| (id, kind))
            .collect();

        reset(surface);
        crate::app_window::close_all(surface);
        // SAFETY: destroying the test app host window.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd());
        }

        assert!(
            hovered_8_after_late_leave,
            "late WM_MOUSELEAVE from window 7 must not clear window 8's HOVERED state"
        );
        assert!(
            events_after_late_leave.is_empty(),
            "late WM_MOUSELEAVE from window 7 must not emit MouseLeave for window 8: {events_after_late_leave:?}"
        );
        assert!(
            events_after_ctrl_in_7.is_empty(),
            "modifier key in window 7 must not synthesize MouseMove using window 8's last pointer: {events_after_ctrl_in_7:?}"
        );
        assert_eq!(
            top7_y, 0.0,
            "keyboard scrolling in window 7 must not pick top7 using window 8's (30, 30) cursor"
        );
        assert!(
            mid7_y > 0.0,
            "keyboard scrolling in window 7 must fall back to window 7's center (mid7)"
        );
        assert_eq!(
            events_after_ctrl_in_8,
            vec![(80, EventKind::MouseMove)],
            "modifier key in window 8 must still re-report MouseMove at window 8's cursor"
        );
        assert!(
            !hovered_8_after_real_leave,
            "real WM_MOUSELEAVE of window 8 must clear HOVERED"
        );
        assert_eq!(
            events_after_real_leave,
            vec![(80, EventKind::MouseLeave)],
            "real WM_MOUSELEAVE of window 8 must emit MouseLeave"
        );
    }

    #[test]
    fn wheel_touchpad_on_wheel_and_zoom_latches_stay_in_receiving_window() {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.record_events();
        let mut env = surface.environment.get();
        env.reduce_motion = true;
        surface.environment.set(env);

        let _ = crate::app_window::tests::open_test_window(surface, 7, None);
        let _ = crate::app_window::tests::open_test_window(surface, 8, None);
        let win7 = crate::app_window::root_view(surface, 7).expect("window 7");
        let win8 = crate::app_window::root_view(surface, 8).expect("window 8");
        win7.state_mut().frame = rect(0.0, 0.0, 200.0, 400.0);
        win8.state_mut().frame = rect(0.0, 0.0, 200.0, 400.0);

        let scroll7 = view(&win7, 70, ViewKind::Scroll, rect(0.0, 0.0, 100.0, 100.0));
        let scroll8 = view(&win8, 80, ViewKind::Scroll, rect(0.0, 0.0, 100.0, 100.0));
        for s in [&scroll7, &scroll8] {
            crate::scroll::content(
                surface,
                s,
                nsh_core::Size::new(Points(100.0), Points(600.0)),
            );
        }

        let wheel_v7 = view(&win7, 71, ViewKind::View, rect(0.0, 120.0, 100.0, 100.0));
        let wheel_v8 = view(&win8, 81, ViewKind::View, rect(0.0, 120.0, 100.0, 100.0));
        wheel_v7.state_mut().events.set(EventKind::Wheel, true);
        wheel_v8.state_mut().events.set(EventKind::Wheel, true);

        let zoom_v7 = view(&win7, 72, ViewKind::View, rect(0.0, 240.0, 100.0, 100.0));
        let zoom_v8 = view(&win8, 82, ViewKind::View, rect(0.0, 240.0, 100.0, 100.0));
        for z in [&zoom_v7, &zoom_v8] {
            let mut state = z.state_mut();
            state.events.set(EventKind::PinchStart, true);
            state.events.set(EventKind::Pinch, true);
            state.events.set(EventKind::PinchEnd, true);
        }

        let send_wheel = |win: NodeId, y: f32, dy: f32, precise: bool, ctrl: bool, time: f64| {
            let _guard = crate::app_window::enter(surface, win);
            wheel(
                surface,
                WheelEvent {
                    x: 50.0,
                    y,
                    dx: 0.0,
                    dy,
                    precise,
                    time,
                    modifiers: Modifiers {
                        ctrl,
                        ..Default::default()
                    },
                },
            );
        };
        let scroll_y = |v: &NshView| v.state().scroll.as_ref().unwrap().y.0;

        // 1. Step wheel latch must not keep scrolling window 7 when window 8 receives wheel.
        send_wheel(7, 50.0, 48.0, false, false, 1.0);
        let y7_after_step_1 = scroll_y(&scroll7);
        send_wheel(8, 50.0, 48.0, false, false, 1.05);
        let y7_after_step_2 = scroll_y(&scroll7);
        let y8_after_step_2 = scroll_y(&scroll8);

        // 2. Touchpad (`precise = true`) scroll latch must not bleed into window 8.
        send_wheel(7, 50.0, 20.0, true, false, 2.0);
        let y7_after_tp_1 = scroll_y(&scroll7);
        send_wheel(8, 50.0, 20.0, true, false, 2.05);
        let y7_after_tp_2 = scroll_y(&scroll7);
        let y8_after_tp_2 = scroll_y(&scroll8);
        // End the active touchpad scroll before testing `onWheel`.
        wheel_input(surface, 0.0, 0.0, 0.0, 0.0, 3.0, WheelInput::Stop);

        // 3. `onWheel` listener latch must not keep delivering to window 7's listener.
        send_wheel(7, 150.0, 16.0, false, false, 4.0);
        let _ = surface.take_events();
        send_wheel(8, 150.0, 16.0, false, false, 4.05);
        let wheel_listener_events: Vec<_> = surface
            .take_events()
            .into_iter()
            .filter(|(_, kind, _)| *kind == EventKind::Wheel)
            .map(|(id, kind, _)| (id, kind))
            .collect();

        // 4. Ctrl+wheel zoom latch must end window 7's pinch and start window 8's.
        send_wheel(7, 260.0, -48.0, false, true, 5.0);
        let _ = surface.take_events();
        send_wheel(8, 260.0, -48.0, false, true, 5.05);
        let zoom_owner_after = surface
            .input
            .zoom
            .borrow()
            .as_ref()
            .map(|(t, _)| (t.view.id(), t.scale));
        let zoom_events: Vec<_> = surface
            .take_events()
            .into_iter()
            .filter(|(_, kind, _)| {
                matches!(
                    kind,
                    EventKind::PinchStart | EventKind::Pinch | EventKind::PinchEnd
                )
            })
            .map(|(id, kind, _)| (id, kind))
            .collect();

        reset(surface);
        crate::app_window::close_all(surface);
        // SAFETY: destroying the test app host window.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd());
        }

        assert!(
            y7_after_step_1 > 0.0,
            "window 7 scroll view should scroll first"
        );
        assert_eq!(
            y7_after_step_2, y7_after_step_1,
            "step wheel in window 8 must not scroll latched window 7 view"
        );
        assert!(
            y8_after_step_2 > 0.0,
            "step wheel in window 8 must scroll window 8's scroll view"
        );
        assert!(
            y7_after_tp_1 > y7_after_step_2,
            "window 7 touchpad scroll should move"
        );
        assert_eq!(
            y7_after_tp_2, y7_after_tp_1,
            "touchpad scroll in window 8 must not scroll latched window 7 view"
        );
        assert!(
            y8_after_tp_2 > y8_after_step_2,
            "touchpad scroll in window 8 must scroll window 8's scroll view"
        );
        assert_eq!(
            wheel_listener_events,
            vec![(81, EventKind::Wheel)],
            "onWheel latch in window 7 must not hijack wheel events in window 8"
        );
        assert_eq!(
            zoom_events,
            vec![(72, EventKind::PinchEnd), (82, EventKind::PinchStart)],
            "Ctrl+wheel zoom in window 8 must end window 7's pinch and start window 8's"
        );
        assert!(
            matches!(zoom_owner_after, Some((82, scale)) if scale > 1.0),
            "Ctrl+wheel zoom latch must move to window 8's view: {zoom_owner_after:?}"
        );
    }

    #[test]
    fn wheel_over_single_line_input_reaches_ancestor_wheel_listener() {
        let surface = Surface::new(Default::default());
        surface.record_events();
        let host = view(
            &surface.root,
            901,
            ViewKind::View,
            rect(0.0, 0.0, 300.0, 200.0),
        );
        host.state_mut().events.set(EventKind::Wheel, true);

        let single = view(&host, 902, ViewKind::Input, rect(10.0, 10.0, 200.0, 32.0));
        crate::text_input::create(&surface, &single);
        crate::text_input::config(
            &surface,
            &single,
            &nsh_core::InputConfig {
                multiline: false,
                ..Default::default()
            },
        );

        let multi = view(&host, 903, ViewKind::Input, rect(10.0, 60.0, 200.0, 80.0));
        crate::text_input::create(&surface, &multi);
        crate::text_input::config(
            &surface,
            &multi,
            &nsh_core::InputConfig {
                multiline: true,
                ..Default::default()
            },
        );

        // Single-line input is not scrollable: ancestor onWheel takes and latches the event.
        assert!(wheel_event(
            &surface,
            &WheelEvent {
                x: 50.0,
                y: 20.0,
                dx: 0.0,
                dy: 48.0,
                precise: false,
                modifiers: Modifiers::default(),
                time: 1.0,
            },
        ));
        let single_events: Vec<_> = surface
            .take_events()
            .into_iter()
            .filter(|(_, k, _)| *k == EventKind::Wheel)
            .map(|(id, _, _)| id)
            .collect();
        assert_eq!(single_events, vec![901]);
        assert_eq!(
            surface
                .input
                .wheel_listener
                .borrow()
                .taker()
                .map(|v| v.id()),
            Some(901)
        );

        // Multiline input scrolls its own text: ancestor observes the wheel without taking/latching it.
        reset(&surface);
        assert!(!wheel_event(
            &surface,
            &WheelEvent {
                x: 50.0,
                y: 90.0,
                dx: 0.0,
                dy: 48.0,
                precise: false,
                modifiers: Modifiers::default(),
                time: 2.0,
            },
        ));
        let multi_events: Vec<_> = surface
            .take_events()
            .into_iter()
            .filter(|(_, k, _)| *k == EventKind::Wheel)
            .map(|(id, _, _)| id)
            .collect();
        assert_eq!(multi_events, vec![901]);
        assert!(surface.input.wheel_listener.borrow().taker().is_none());
    }

    #[test]
    fn pen_hover_enter_move_and_leave_deliver_hovered_state_and_pen_metadata() {
        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 200.0);
        let first = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(0.0, 0.0, 100.0, 100.0),
        );
        let second = view(
            &surface.root,
            3,
            ViewKind::View,
            rect(120.0, 0.0, 100.0, 100.0),
        );
        for v in [&first, &second] {
            track_states(&surface, v, HOVERED);
            {
                let mut state = v.state_mut();
                state.events.set(EventKind::MouseEnter, true);
                state.events.set(EventKind::MouseMove, true);
                state.events.set(EventKind::MouseLeave, true);
            }
            update_hover_tracking(&surface, v);
        }
        surface.record_events();

        let pen_id = 11;
        set_pen_sample(
            pen_id,
            Some(PenSample {
                pen: true,
                pressure: Some(0.0),
                tilt: (12.0, -8.0),
                eraser: false,
                barrel: false,
                merged: Vec::new(),
            }),
        );
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Move,
                x: 40.0,
                y: 50.0,
                button: 0,
                buttons: 0,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 1.0,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        assert_ne!(first.state().states & HOVERED, 0);
        assert_eq!(second.state().states & HOVERED, 0);
        let entered = surface.take_events();
        assert_eq!(entered.len(), 2);
        assert_eq!(entered[0].0, 2);
        assert_eq!(entered[0].1, EventKind::MouseEnter);
        let EventPayload::Mouse(enter_ev) = &entered[0].2 else {
            panic!("expected MouseEnter payload");
        };
        assert_eq!(enter_ev.pointer_type, nsh_core::PointerType::Pen);
        assert_eq!(enter_ev.pressed_button, None);
        assert_eq!(enter_ev.pressure, 0.0);
        assert_eq!((enter_ev.tilt_x, enter_ev.tilt_y), (12.0, -8.0));
        assert_eq!(entered[1].0, 2);
        assert_eq!(entered[1].1, EventKind::MouseMove);
        let EventPayload::Mouse(move_ev) = &entered[1].2 else {
            panic!("expected MouseMove payload");
        };
        assert_eq!(move_ev.pointer_type, nsh_core::PointerType::Pen);
        assert_eq!(move_ev.pressed_button, None);
        assert_eq!(move_ev.pressure, 0.0);
        assert_eq!((move_ev.tilt_x, move_ev.tilt_y), (12.0, -8.0));

        // Moving across to `second` leaves `first` and enters `second` with updated pen tilt.
        set_pen_sample(
            pen_id,
            Some(PenSample {
                pen: true,
                pressure: Some(0.0),
                tilt: (-6.0, 14.0),
                eraser: true,
                barrel: false,
                merged: Vec::new(),
            }),
        );
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Move,
                x: 150.0,
                y: 50.0,
                button: 0,
                buttons: 0,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 1.1,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        assert_eq!(first.state().states & HOVERED, 0);
        assert_ne!(second.state().states & HOVERED, 0);
        let moved = surface.take_events();
        assert_eq!(
            moved
                .iter()
                .map(|(id, kind, _)| (*id, *kind))
                .collect::<Vec<_>>(),
            vec![
                (2, EventKind::MouseLeave),
                (3, EventKind::MouseEnter),
                (3, EventKind::MouseMove),
            ]
        );
        for (_, _, payload) in &moved {
            let EventPayload::Mouse(ev) = payload else {
                panic!("expected Mouse payload");
            };
            assert_eq!(ev.pointer_type, nsh_core::PointerType::Pen);
            assert_eq!(ev.pressed_button, None);
            assert_eq!(ev.pressure, 0.0);
            assert_eq!((ev.tilt_x, ev.tilt_y), (-6.0, 14.0));
        }

        // Pressing a modifier key while the pen hovers still re-emits MouseMove with pen metadata.
        let ctrl_key = KeyEvent {
            vk: windows::Win32::UI::Input::KeyboardAndMouse::VK_CONTROL.0,
            scan: 0,
            extended: false,
            sys: false,
            translated: false,
            time: None,
            down: true,
            repeat: false,
            modifiers: Modifiers {
                ctrl: true,
                ..Default::default()
            },
        };
        let _ = key(&surface, ctrl_key);
        let mod_events = surface.take_events();
        assert_eq!(mod_events.len(), 1);
        assert_eq!(
            (mod_events[0].0, mod_events[0].1),
            (3, EventKind::MouseMove)
        );
        let EventPayload::Mouse(mod_ev) = &mod_events[0].2 else {
            panic!("expected MouseMove payload");
        };
        assert_eq!(mod_ev.pointer_type, nsh_core::PointerType::Pen);
        assert!(mod_ev.modifiers.ctrl);
        assert_eq!((mod_ev.tilt_x, mod_ev.tilt_y), (-6.0, 14.0));

        // Pen leaving proximity clears HOVERED and emits MouseLeave with PointerType::Pen.
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Leave,
                x: 150.0,
                y: 50.0,
                button: 0,
                buttons: 0,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 1.2,
                modifiers: Modifiers::default(),
                clicks: 0,
            },
        );
        set_pen_sample(pen_id, None);
        assert_eq!(second.state().states & HOVERED, 0);
        assert!(surface.input.last.get().is_none());
        assert!(surface.input.last_pen.get().is_none());
        let left = surface.take_events();
        assert_eq!(left.len(), 1);
        assert_eq!((left[0].0, left[0].1), (3, EventKind::MouseLeave));
        let EventPayload::Mouse(leave_ev) = &left[0].2 else {
            panic!("expected MouseLeave payload");
        };
        assert_eq!(leave_ev.pointer_type, nsh_core::PointerType::Pen);
        assert_eq!(leave_ev.pressure, 0.0);
        assert_eq!((leave_ev.tilt_x, leave_ev.tilt_y), (-6.0, 14.0));

        // A subsequent mouse move must report PointerType::Mouse (no leaked pen metadata).
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Move,
                x: 40.0,
                y: 50.0,
                button: 0,
                buttons: 0,
                pointer: 1,
                touch: false,
                pen: false,
                time: 1.3,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        let mouse_events = surface.take_events();
        assert_eq!(mouse_events.len(), 2);
        for (_, _, payload) in &mouse_events {
            let EventPayload::Mouse(ev) = payload else {
                panic!("expected Mouse payload");
            };
            assert_eq!(ev.pointer_type, nsh_core::PointerType::Mouse);
            assert_eq!((ev.tilt_x, ev.tilt_y), (0.0, 0.0));
        }
        reset(&surface);
    }

    #[test]
    fn pen_tip_down_drag_and_up_deliver_mouse_and_touch_pen_metadata_and_keep_hover() {
        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 200.0);
        let target = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(0.0, 0.0, 200.0, 200.0),
        );
        track_states(&surface, &target, HOVERED | PRESSED);
        {
            let mut state = target.state_mut();
            state.events.set(EventKind::MouseEnter, true);
            state.events.set(EventKind::MouseMove, true);
            state.events.set(EventKind::MouseLeave, true);
            state.events.set(EventKind::MouseUp, true);
            state.events.set(EventKind::PressDown, true);
            state.events.set(EventKind::PressUp, true);
            state.events.set(EventKind::Press, true);
            state.events.set(EventKind::Touch, true);
        }
        update_hover_tracking(&surface, &target);
        surface.record_events();

        let pen_id = 12;
        set_pen_sample(
            pen_id,
            Some(PenSample {
                pen: true,
                pressure: Some(0.0),
                tilt: (5.0, -4.0),
                eraser: false,
                barrel: false,
                merged: Vec::new(),
            }),
        );
        // Hover enter.
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Move,
                x: 50.0,
                y: 50.0,
                button: 0,
                buttons: 0,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 1.0,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        assert_ne!(target.state().states & HOVERED, 0);
        let _ = surface.take_events();

        // Tip down with pressure, tilt and eraser flag.
        set_pen_sample(
            pen_id,
            Some(PenSample {
                pen: true,
                pressure: Some(0.6),
                tilt: (10.0, 20.0),
                eraser: true,
                barrel: false,
                merged: Vec::new(),
            }),
        );
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Down,
                x: 50.0,
                y: 50.0,
                button: 0,
                buttons: 0b01,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 1.1,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        assert_ne!(target.state().states & PRESSED, 0);
        assert_ne!(target.state().states & HOVERED, 0);
        let down_events = surface.take_events();
        let down_touch = down_events
            .iter()
            .find_map(|(_, _, p)| match p {
                EventPayload::Touch(t) => Some(t),
                _ => None,
            })
            .expect("expected TouchPhase::Start");
        assert_eq!(down_touch.phase, TouchPhase::Start);
        let pt = &down_touch.points[0];
        assert_eq!(pt.pointer_type, nsh_core::PointerType::Pen);
        assert_eq!(pt.pressure, 0.6);
        assert_eq!((pt.tilt_x, pt.tilt_y), (10.0, 20.0));
        assert!(pt.eraser);
        assert!(!pt.barrel);
        assert!(
            down_events
                .iter()
                .any(|(id, kind, _)| *id == 2 && *kind == EventKind::PressDown)
        );

        // Drag within press slop with updated pressure, tilt and barrel flag.
        set_pen_sample(
            pen_id,
            Some(PenSample {
                pen: true,
                pressure: Some(0.8),
                tilt: (14.0, 22.0),
                eraser: true,
                barrel: true,
                merged: Vec::new(),
            }),
        );
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Move,
                x: 54.0,
                y: 52.0,
                button: 0,
                buttons: 0b01,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 1.2,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        let drag_events = surface.take_events();
        let drag_mouse = drag_events
            .iter()
            .find_map(|(id, kind, p)| match (*id, *kind, p) {
                (2, EventKind::MouseMove, EventPayload::Mouse(ev)) => Some(*ev),
                _ => None,
            })
            .expect("expected MouseMove during pen drag");
        assert_eq!(drag_mouse.pointer_type, nsh_core::PointerType::Pen);
        assert_eq!(drag_mouse.pressed_button, Some(MouseButton::Left));
        assert_eq!(drag_mouse.pressure, 0.8);
        assert_eq!((drag_mouse.tilt_x, drag_mouse.tilt_y), (14.0, 22.0));
        let drag_touch = drag_events
            .iter()
            .find_map(|(_, _, p)| match p {
                EventPayload::Touch(t) => Some(t),
                _ => None,
            })
            .expect("expected TouchPhase::Move");
        assert_eq!(drag_touch.phase, TouchPhase::Move);
        assert_eq!(
            drag_touch.points[0].pointer_type,
            nsh_core::PointerType::Pen
        );
        assert_eq!(drag_touch.points[0].pressure, 0.8);
        assert!(drag_touch.points[0].eraser);
        assert!(drag_touch.points[0].barrel);

        // Tip up: emits MouseUp(Left, Pen, pressure=0), TouchPhase::End(Pen, pressure=0),
        // PressUp + Press, clears PRESSED, and keeps HOVERED cleanly.
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Up,
                x: 54.0,
                y: 52.0,
                button: 0,
                buttons: 0,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 1.3,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        assert_eq!(target.state().states & PRESSED, 0);
        assert_ne!(target.state().states & HOVERED, 0);
        assert_eq!(surface.input.mouse_buttons.get(), 0);
        let up_events = surface.take_events();
        let up_mouse = up_events
            .iter()
            .find_map(|(id, kind, p)| match (*id, *kind, p) {
                (2, EventKind::MouseUp, EventPayload::Mouse(ev)) => Some(*ev),
                _ => None,
            })
            .expect("expected MouseUp on pen lift");
        assert_eq!(up_mouse.pointer_type, nsh_core::PointerType::Pen);
        assert_eq!(up_mouse.button, Some(MouseButton::Left));
        assert_eq!(up_mouse.pressed_button, None);
        assert_eq!(up_mouse.pressure, 0.0);
        assert_eq!((up_mouse.tilt_x, up_mouse.tilt_y), (14.0, 22.0));
        let up_touch = up_events
            .iter()
            .find_map(|(_, _, p)| match p {
                EventPayload::Touch(t) => Some(t),
                _ => None,
            })
            .expect("expected TouchPhase::End");
        assert_eq!(up_touch.phase, TouchPhase::End);
        assert_eq!(up_touch.points[0].pointer_type, nsh_core::PointerType::Pen);
        assert_eq!(up_touch.points[0].pressure, 0.0);
        assert!(
            up_events
                .iter()
                .any(|(id, kind, _)| *id == 2 && *kind == EventKind::PressUp)
        );
        assert!(
            up_events
                .iter()
                .any(|(id, kind, _)| *id == 2 && *kind == EventKind::Press)
        );

        // Post-release hover move reports pressedButton == None and keeps HOVERED.
        set_pen_sample(
            pen_id,
            Some(PenSample {
                pen: true,
                pressure: Some(0.0),
                tilt: (6.0, 4.0),
                eraser: false,
                barrel: false,
                merged: Vec::new(),
            }),
        );
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Move,
                x: 60.0,
                y: 52.0,
                button: 0,
                buttons: 0,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 1.4,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        let post_move = surface.take_events();
        assert_eq!(post_move.len(), 1);
        let EventPayload::Mouse(hover_ev) = &post_move[0].2 else {
            panic!("expected MouseMove payload");
        };
        assert_eq!(hover_ev.pointer_type, nsh_core::PointerType::Pen);
        assert_eq!(hover_ev.pressed_button, None);
        assert_eq!(hover_ev.pressure, 0.0);
        assert_ne!(target.state().states & HOVERED, 0);

        set_pen_sample(pen_id, None);
        reset(&surface);
    }

    #[test]
    fn pen_cancel_clears_active_press_responder_buttons_and_hover() {
        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 200.0);
        let target = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(0.0, 0.0, 200.0, 200.0),
        );
        track_states(&surface, &target, HOVERED | PRESSED);
        {
            let mut state = target.state_mut();
            state.events.set(EventKind::MouseEnter, true);
            state.events.set(EventKind::MouseLeave, true);
            state.events.set(EventKind::MouseMove, true);
            state.events.set(EventKind::PressDown, true);
            state.events.set(EventKind::PressUp, true);
            state.events.set(EventKind::Press, true);
            state.events.set(EventKind::Touch, true);
            state.events.set(EventKind::AuxClick, true);
        }
        update_hover_tracking(&surface, &target);
        surface.record_events();

        let pen_id = 13;
        set_pen_sample(
            pen_id,
            Some(PenSample {
                pen: true,
                pressure: Some(0.5),
                tilt: (8.0, -3.0),
                eraser: false,
                barrel: false,
                merged: Vec::new(),
            }),
        );
        // Hover -> tip down -> chorded barrel down.
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Move,
                x: 40.0,
                y: 40.0,
                button: 0,
                buttons: 0,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 1.0,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Down,
                x: 40.0,
                y: 40.0,
                button: 0,
                buttons: 0b01,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 1.1,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Down,
                x: 40.0,
                y: 40.0,
                button: 1,
                buttons: 0b11,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 1.2,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        assert_ne!(target.state().states & HOVERED, 0);
        assert_ne!(target.state().states & PRESSED, 0);
        assert_eq!(surface.input.mouse_buttons.get(), 0b11);
        let _ = surface.take_events();

        // Capture lost (`WM_POINTERCAPTURECHANGED`).
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Cancel,
                x: 40.0,
                y: 40.0,
                button: 0,
                buttons: 0,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 1.3,
                modifiers: Modifiers::default(),
                clicks: 0,
            },
        );
        let cancel_events = surface.take_events();
        assert_eq!(target.state().states & PRESSED, 0);
        assert_eq!(target.state().states & HOVERED, 0);
        assert_eq!(surface.input.mouse_buttons.get(), 0);
        assert!(surface.input.pointers.borrow().is_empty());
        assert!(surface.input.hovered.borrow().is_empty());
        assert!(surface.input.last.get().is_none());
        assert!(surface.input.last_pen.get().is_none());

        let cancel_touch = cancel_events
            .iter()
            .find_map(|(_, _, p)| match p {
                EventPayload::Touch(t) => Some(t),
                _ => None,
            })
            .expect("expected TouchPhase::Cancel");
        assert_eq!(cancel_touch.phase, TouchPhase::Cancel);
        assert_eq!(
            cancel_touch.points[0].pointer_type,
            nsh_core::PointerType::Pen
        );
        assert_eq!(cancel_touch.points[0].pressure, 0.0);
        assert!(
            cancel_events
                .iter()
                .any(|(id, kind, _)| *id == 2 && *kind == EventKind::PressUp)
        );
        assert!(
            !cancel_events
                .iter()
                .any(|(_, kind, _)| *kind == EventKind::Press)
        );
        let leave_ev = cancel_events
            .iter()
            .find_map(|(id, kind, p)| match (*id, *kind, p) {
                (2, EventKind::MouseLeave, EventPayload::Mouse(ev)) => Some(*ev),
                _ => None,
            })
            .expect("expected MouseLeave on pen cancel");
        assert_eq!(leave_ev.pointer_type, nsh_core::PointerType::Pen);
        assert_eq!(leave_ev.pressure, 0.0);

        // A trailing WM_POINTERLEAVE after cancel must not emit a duplicate MouseLeave.
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Leave,
                x: 40.0,
                y: 40.0,
                button: 0,
                buttons: 0,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 1.4,
                modifiers: Modifiers::default(),
                clicks: 0,
            },
        );
        assert!(surface.take_events().is_empty());

        // A later secondary release must not emit a stale AuxClick from before cancel.
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Up,
                x: 40.0,
                y: 40.0,
                button: 1,
                buttons: 0,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 1.5,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        assert!(
            !surface
                .take_events()
                .iter()
                .any(|(_, kind, _)| *kind == EventKind::AuxClick)
        );

        set_pen_sample(pen_id, None);
        reset(&surface);
    }

    #[test]
    fn pen_barrel_button_delivers_context_menu_and_aux_click_without_breaking_touch_or_mouse() {
        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 200.0);
        let menu_view = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(0.0, 0.0, 100.0, 100.0),
        );
        let aux_view = view(
            &surface.root,
            3,
            ViewKind::View,
            rect(120.0, 0.0, 100.0, 100.0),
        );
        let touch_view = view(
            &surface.root,
            4,
            ViewKind::View,
            rect(240.0, 0.0, 100.0, 100.0),
        );
        for v in [&menu_view, &aux_view, &touch_view] {
            track_states(&surface, v, HOVERED | PRESSED);
            {
                let mut state = v.state_mut();
                state.events.set(EventKind::MouseEnter, true);
                state.events.set(EventKind::MouseMove, true);
                state.events.set(EventKind::MouseLeave, true);
                state.events.set(EventKind::MouseUp, true);
                state.events.set(EventKind::PressDown, true);
                state.events.set(EventKind::PressUp, true);
                state.events.set(EventKind::Press, true);
                state.events.set(EventKind::Touch, true);
                state.events.set(EventKind::AuxClick, true);
            }
            update_hover_tracking(&surface, v);
        }
        menu_view
            .state_mut()
            .events
            .set(EventKind::ContextMenu, true);
        surface.record_events();

        let pen_id = 14;
        set_pen_sample(
            pen_id,
            Some(PenSample {
                pen: true,
                pressure: Some(0.45),
                tilt: (-9.0, 7.0),
                eraser: false,
                barrel: true,
                merged: Vec::new(),
            }),
        );

        // 1. Barrel secondary press on a view listening to `onContextMenu` delivers
        //    `ContextMenuEvent` with `PointerType::Pen` and suppresses `AuxClick`.
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Down,
                x: 40.0,
                y: 40.0,
                button: 1,
                buttons: 0b10,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 1.0,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        let ctx_events = surface.take_events();
        assert_eq!(ctx_events.len(), 1);
        assert_eq!(
            (ctx_events[0].0, ctx_events[0].1),
            (2, EventKind::ContextMenu)
        );
        let EventPayload::ContextMenu(ctx) = &ctx_events[0].2 else {
            panic!("expected ContextMenu payload");
        };
        assert_eq!(ctx.pointer_type, Some(nsh_core::PointerType::Pen));
        assert!(surface.input.pointers.borrow().is_empty());

        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Up,
                x: 40.0,
                y: 40.0,
                button: 1,
                buttons: 0,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 1.1,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        let ctx_up = surface.take_events();
        assert_eq!(ctx_up.len(), 1);
        assert_eq!((ctx_up[0].0, ctx_up[0].1), (2, EventKind::MouseUp));
        let EventPayload::Mouse(up_ev) = &ctx_up[0].2 else {
            panic!("expected MouseUp payload");
        };
        assert_eq!(up_ev.pointer_type, nsh_core::PointerType::Pen);
        assert_eq!(up_ev.button, Some(MouseButton::Right));
        assert_eq!(up_ev.pressure, 0.0);

        // 2. Barrel secondary press on a view without `onContextMenu` delivers
        //    `MouseMove(Right, Pen)`, `MouseUp(Right, Pen)` and `AuxClick(Right)`.
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Down,
                x: 150.0,
                y: 40.0,
                button: 1,
                buttons: 0b10,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 2.0,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Move,
                x: 152.0,
                y: 42.0,
                button: 0,
                buttons: 0b10,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 2.1,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        let barrel_drag = surface.take_events();
        let drag_ev = barrel_drag
            .iter()
            .find_map(|(id, kind, p)| match (*id, *kind, p) {
                (3, EventKind::MouseMove, EventPayload::Mouse(ev)) => Some(*ev),
                _ => None,
            })
            .expect("expected MouseMove during barrel press");
        assert_eq!(drag_ev.pointer_type, nsh_core::PointerType::Pen);
        assert_eq!(drag_ev.pressed_button, Some(MouseButton::Right));
        assert_eq!(drag_ev.pressure, 0.45);

        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Up,
                x: 152.0,
                y: 42.0,
                button: 1,
                buttons: 0,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 2.2,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        let aux_up = surface.take_events();
        assert_eq!(
            aux_up
                .iter()
                .map(|(id, kind, _)| (*id, *kind))
                .collect::<Vec<_>>(),
            vec![(3, EventKind::MouseUp), (3, EventKind::AuxClick)]
        );
        let EventPayload::AuxClick(aux) = &aux_up[1].2 else {
            panic!("expected AuxClick payload");
        };
        assert_eq!(aux.button, AuxClickButton::Right);

        // 3. `PT_TOUCH` non-regression: finger touches report Touch + Press with
        //    `PointerType::Touch` and never hover or emit mouse events.
        let touch_id = 15;
        let last_before_touch = surface.input.last.get();
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Down,
                x: 260.0,
                y: 40.0,
                button: 0,
                buttons: 0,
                pointer: touch_id,
                touch: true,
                pen: false,
                time: 3.0,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Move,
                x: 263.0,
                y: 42.0,
                button: 0,
                buttons: 0,
                pointer: touch_id,
                touch: true,
                pen: false,
                time: 3.1,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Up,
                x: 263.0,
                y: 42.0,
                button: 0,
                buttons: 0,
                pointer: touch_id,
                touch: true,
                pen: false,
                time: 3.2,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        assert_eq!(touch_view.state().states & HOVERED, 0);
        assert_eq!(surface.input.last.get(), last_before_touch);
        let touch_events = surface.take_events();
        assert!(!touch_events.iter().any(|(_, kind, _)| matches!(
            kind,
            EventKind::MouseEnter
                | EventKind::MouseMove
                | EventKind::MouseLeave
                | EventKind::MouseUp
                | EventKind::ContextMenu
                | EventKind::AuxClick
        )));
        let touch_types: Vec<_> = touch_events
            .iter()
            .filter_map(|(_, _, p)| match p {
                EventPayload::Touch(t) => Some(t.points[0].pointer_type),
                _ => None,
            })
            .collect();
        assert_eq!(
            touch_types,
            vec![
                nsh_core::PointerType::Touch,
                nsh_core::PointerType::Touch,
                nsh_core::PointerType::Touch,
            ]
        );
        assert!(
            touch_events
                .iter()
                .any(|(id, kind, _)| *id == 4 && *kind == EventKind::Press)
        );

        // 4. `PT_MOUSE` non-regression: mouse right-click reports `PointerType::Mouse`.
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Down,
                x: 40.0,
                y: 40.0,
                button: 1,
                buttons: 0b10,
                pointer: 1,
                touch: false,
                pen: false,
                time: 4.0,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        let mouse_ctx = surface.take_events();
        assert_eq!(mouse_ctx.len(), 1);
        let EventPayload::ContextMenu(ev) = &mouse_ctx[0].2 else {
            panic!("expected ContextMenu payload");
        };
        assert_eq!(ev.pointer_type, Some(nsh_core::PointerType::Mouse));

        set_pen_sample(pen_id, None);
        reset(&surface);
    }

    fn pump_messages() {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
        };
        let mut msg = MSG::default();
        // SAFETY: pumps this test thread's own Win32 message queue.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    fn mouse_move_at(surface: &Rc<Surface>, x: f32, y: f32) {
        pointer(
            surface,
            PointerEvent {
                kind: PointerKind::Move,
                x,
                y,
                button: 0,
                buttons: 0,
                pointer: 1,
                touch: false,
                pen: false,
                time: 1.0,
                modifiers: Modifiers::default(),
                clicks: 0,
            },
        );
    }

    fn hover_events(surface: &Surface) -> Vec<(NodeId, EventKind)> {
        surface
            .take_events()
            .into_iter()
            .filter(|(_, kind, _)| {
                matches!(
                    kind,
                    EventKind::MouseEnter | EventKind::MouseLeave | EventKind::MouseMove
                )
            })
            .map(|(id, kind, _)| (id, kind))
            .collect()
    }

    #[test]
    fn repick_deadline_keeps_scroll_debounce_across_batches() {
        // Scroll steps arm and extend the 120 ms trailing debounce.
        let at = repick_deadline(false, 0.0, 1000.0, true);
        assert_eq!(at, 1000.0 + REPICK_MS);
        let at2 = repick_deadline(true, at, 1050.0, true);
        assert_eq!(at2, 1050.0 + REPICK_MS);
        // Non-scroll batches while armed preserve the scroll deadline instead
        // of pushing it out forever or firing early.
        let mut deadline = at2;
        for t in [1060.0, 1110.0, 1160.0] {
            deadline = repick_deadline(true, deadline, t, false);
        }
        assert_eq!(deadline, at2);
        // An unarmed non-scroll batch schedules immediately on the next turn.
        assert_eq!(repick_deadline(false, 0.0, 2000.0, false), 2000.0);
    }

    #[test]
    fn layout_and_style_mutations_repick_hover_and_cursor_under_resting_pointer() {
        use nsh_core::{Color, EventMask, MountBatch, MountItem, ViewStyle};

        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        surface.record_events();

        let mut hover_mask = EventMask::default();
        hover_mask.set(EventKind::MouseEnter, true);
        hover_mask.set(EventKind::MouseLeave, true);
        hover_mask.set(EventKind::MouseMove, true);

        let style_a = ViewStyle {
            cursor: nsh_core::Cursor::Pointer,
            ..Default::default()
        };
        let style_b = ViewStyle {
            cursor: nsh_core::Cursor::Crosshair,
            ..Default::default()
        };

        surface.apply_for_test(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::Frame {
                    id: 2,
                    frame: rect(0.0, 0.0, 100.0, 40.0),
                },
                MountItem::ViewStyle {
                    id: 2,
                    style: Box::new(style_a),
                },
                MountItem::TrackStates {
                    id: 2,
                    states: HOVERED,
                },
                MountItem::Events {
                    id: 2,
                    events: hover_mask,
                },
                MountItem::Create {
                    id: 3,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 3,
                    before: None,
                },
                MountItem::Frame {
                    id: 3,
                    frame: rect(120.0, 0.0, 100.0, 40.0),
                },
                MountItem::ViewStyle {
                    id: 3,
                    style: Box::new(style_b.clone()),
                },
                MountItem::TrackStates {
                    id: 3,
                    states: HOVERED,
                },
                MountItem::Events {
                    id: 3,
                    events: hover_mask,
                },
            ],
        });

        let box_a = surface.view(2).unwrap();
        let box_b = surface.view(3).unwrap();

        // Rest mouse over box_a at (50, 20).
        mouse_move_at(&surface, 50.0, 20.0);
        assert_ne!(box_a.state().states & HOVERED, 0);
        assert_eq!(box_b.state().states & HOVERED, 0);
        assert_eq!(cursor(&surface, 50.0, 20.0), Cursor::Hand);
        let _ = surface.take_events();

        // Swap box_a out and box_b under the stationary pointer without moving it.
        surface.apply_for_test(&MountBatch {
            items: vec![
                MountItem::Frame {
                    id: 2,
                    frame: rect(240.0, 0.0, 100.0, 40.0),
                },
                MountItem::Frame {
                    id: 3,
                    frame: rect(0.0, 0.0, 100.0, 40.0),
                },
            ],
        });
        assert!(surface.input.repick.get());
        pump_messages();
        assert!(!surface.input.repick.get());
        assert_eq!(box_a.state().states & HOVERED, 0);
        assert_ne!(box_b.state().states & HOVERED, 0);
        assert_eq!(
            hover_events(&surface),
            vec![(2, EventKind::MouseLeave), (3, EventKind::MouseEnter)],
            "repick must emit MouseLeave/MouseEnter without synthesizing MouseMove"
        );
        assert_eq!(cursor(&surface, 50.0, 20.0), Cursor::Crosshair);

        // Hiding box_b clears hover and restores arrow cursor without motion.
        let mut hidden_b = style_b.clone();
        hidden_b.hidden = true;
        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::ViewStyle {
                id: 3,
                style: Box::new(hidden_b),
            }],
        });
        pump_messages();
        assert_eq!(box_b.state().states & HOVERED, 0);
        assert_eq!(hover_events(&surface), vec![(3, EventKind::MouseLeave)]);
        assert_eq!(cursor(&surface, 50.0, 20.0), Cursor::Arrow);

        // Showing box_b again re-hovers it and restores its cursor.
        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::ViewStyle {
                id: 3,
                style: Box::new(style_b.clone()),
            }],
        });
        pump_messages();
        assert_ne!(box_b.state().states & HOVERED, 0);
        assert_eq!(hover_events(&surface), vec![(3, EventKind::MouseEnter)]);
        assert_eq!(cursor(&surface, 50.0, 20.0), Cursor::Crosshair);

        // Pure background color change does not schedule a redundant repick.
        let mut recolored_b = style_b;
        recolored_b.background_color = Color::rgba(59, 130, 246, 255);
        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::ViewStyle {
                id: 3,
                style: Box::new(recolored_b),
            }],
        });
        assert!(
            !surface.input.repick.get(),
            "pure visual color mutation must not arm a hover repick"
        );

        reset(&surface);
    }

    #[test]
    fn scroll_prunes_exited_hover_immediately_and_repicks_on_settle() {
        use std::time::{Duration, Instant};

        use nsh_core::{EventMask, MountBatch, MountItem, Size, StickyCell, ViewStyle};

        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 300.0, 300.0);
        let mut env = surface.environment.get();
        env.reduce_motion = true;
        surface.environment.set(env);
        surface.record_events();

        let mut hover_mask = EventMask::default();
        hover_mask.set(EventKind::MouseEnter, true);
        hover_mask.set(EventKind::MouseLeave, true);

        let row5_style = ViewStyle {
            cursor: nsh_core::Cursor::Pointer,
            ..Default::default()
        };

        surface.apply_for_test(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::Scroll,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::Frame {
                    id: 2,
                    frame: rect(0.0, 0.0, 280.0, 200.0),
                },
                MountItem::ScrollContent {
                    id: 2,
                    size: Size::new(Points(280.0), Points(1000.0)),
                },
                // Sticky header pinned at top (y = 0..40).
                MountItem::Create {
                    id: 3,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 2,
                    child: 3,
                    before: None,
                },
                MountItem::Frame {
                    id: 3,
                    frame: rect(0.0, 0.0, 280.0, 40.0),
                },
                MountItem::TrackStates {
                    id: 3,
                    states: HOVERED,
                },
                MountItem::Events {
                    id: 3,
                    events: hover_mask,
                },
                MountItem::StickyCells {
                    id: 2,
                    cells: vec![{
                        let mut c = StickyCell::default();
                        c.cell = 3;
                        c.start = Points(0.0);
                        c.end = Points(1000.0);
                        c
                    }],
                },
                // Row 1 (y = 40..80): BoxNone hover wrapper with plain child 5.
                MountItem::Create {
                    id: 4,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 2,
                    child: 4,
                    before: None,
                },
                MountItem::Frame {
                    id: 4,
                    frame: rect(0.0, 40.0, 280.0, 40.0),
                },
                MountItem::TrackStates {
                    id: 4,
                    states: HOVERED,
                },
                MountItem::Events {
                    id: 4,
                    events: hover_mask,
                },
                MountItem::Create {
                    id: 5,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 4,
                    child: 5,
                    before: None,
                },
                MountItem::Frame {
                    id: 5,
                    frame: rect(0.0, 0.0, 280.0, 40.0),
                },
                // Row 2 (y = 80..120): narrow wrapper (w=100) with stacked overflow children A & B at x=120..160.
                MountItem::Create {
                    id: 6,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 2,
                    child: 6,
                    before: None,
                },
                MountItem::Frame {
                    id: 6,
                    frame: rect(0.0, 80.0, 100.0, 40.0),
                },
                MountItem::Overflow {
                    id: 6,
                    extent: Some(rect(0.0, 0.0, 160.0, 40.0)),
                },
                MountItem::TrackStates {
                    id: 6,
                    states: HOVERED,
                },
                MountItem::Events {
                    id: 6,
                    events: hover_mask,
                },
                MountItem::Create {
                    id: 7,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 6,
                    child: 7,
                    before: None,
                },
                MountItem::Frame {
                    id: 7,
                    frame: rect(120.0, 0.0, 40.0, 20.0),
                },
                MountItem::Create {
                    id: 8,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 6,
                    child: 8,
                    before: None,
                },
                MountItem::Frame {
                    id: 8,
                    frame: rect(120.0, 20.0, 40.0, 20.0),
                },
                // Row 5 (y = 200..240): pointer cursor target scrolled under (50, 50).
                MountItem::Create {
                    id: 9,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 2,
                    child: 9,
                    before: None,
                },
                MountItem::Frame {
                    id: 9,
                    frame: rect(0.0, 200.0, 280.0, 40.0),
                },
                MountItem::ViewStyle {
                    id: 9,
                    style: Box::new(row5_style),
                },
                MountItem::TrackStates {
                    id: 9,
                    states: HOVERED,
                },
                MountItem::Events {
                    id: 9,
                    events: hover_mask,
                },
            ],
        });

        let scroll = surface.view(2).unwrap();
        let sticky = surface.view(3).unwrap();
        let row1 = surface.view(4).unwrap();
        let row2 = surface.view(6).unwrap();
        let row5 = surface.view(9).unwrap();
        row1.state_mut().props.pointer_events = PointerEvents::BoxNone;

        // 1. Hover Row 1 (BoxNone wrapper around child 5) at (50, 50).
        mouse_move_at(&surface, 50.0, 50.0);
        assert_ne!(row1.state().states & HOVERED, 0);
        let _ = surface.take_events();

        // Micro-scroll by 5pt keeps Row 1 hovered immediately.
        crate::scroll::scroll_by(&surface, &scroll, 0.0, 5.0);
        assert_ne!(
            row1.state().states & HOVERED,
            0,
            "micro-scroll inside BoxNone wrapper's child must keep hover"
        );
        assert!(hover_events(&surface).is_empty());

        // Scroll by 160pt (total 165pt): Row 1 leaves immediately, Row 5 waits
        // for the 120 ms trailing repick.
        crate::scroll::scroll_by(&surface, &scroll, 0.0, 160.0);
        assert_eq!(
            row1.state().states & HOVERED,
            0,
            "exited scrolled row must lose HOVERED immediately during scroll"
        );
        assert_eq!(row5.state().states & HOVERED, 0);
        assert_eq!(hover_events(&surface), vec![(4, EventKind::MouseLeave)]);
        assert!(surface.input.repick.get());

        // Wait for the trailing repick timer to settle and pick Row 5.
        let deadline = Instant::now() + Duration::from_secs(2);
        while surface.input.repick.get() {
            assert!(
                Instant::now() < deadline,
                "trailing scroll repick never fired"
            );
            pump_messages();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_ne!(
            row5.state().states & HOVERED,
            0,
            "trailing repick must hover Row 5 after scroll settles"
        );
        assert_eq!(hover_events(&surface), vec![(9, EventKind::MouseEnter)]);
        assert_eq!(cursor(&surface, 50.0, 50.0), Cursor::Hand);

        // 2. Pinned sticky header stays hovered during scroll.
        crate::scroll::scroll_by(&surface, &scroll, 0.0, -165.0);
        mouse_move_at(&surface, 50.0, 20.0);
        assert_ne!(sticky.state().states & HOVERED, 0);
        let _ = surface.take_events();
        crate::scroll::scroll_by(&surface, &scroll, 0.0, 100.0);
        assert_ne!(
            sticky.state().states & HOVERED,
            0,
            "pinned sticky header must stay hovered while scrolling"
        );
        assert!(hover_events(&surface).is_empty());

        // 3. Overflow sibling A -> B keeps wrapper hovered; scrolling past B clears immediately.
        crate::scroll::scroll_by(&surface, &scroll, 0.0, -100.0);
        mouse_move_at(&surface, 140.0, 90.0);
        assert_ne!(row2.state().states & HOVERED, 0);
        let _ = surface.take_events();
        crate::scroll::scroll_by(&surface, &scroll, 0.0, 20.0);
        assert_ne!(
            row2.state().states & HOVERED,
            0,
            "scrolling from overflow child A onto sibling B must keep wrapper hovered"
        );
        assert!(hover_events(&surface).is_empty());
        crate::scroll::scroll_by(&surface, &scroll, 0.0, 30.0);
        assert_eq!(
            row2.state().states & HOVERED,
            0,
            "scrolling past all overflow children must clear wrapper hover immediately"
        );
        assert_eq!(hover_events(&surface), vec![(6, EventKind::MouseLeave)]);

        reset(&surface);
    }

    #[test]
    fn geometry_transitions_and_animated_values_repick_only_on_settle() {
        use nsh_core::{
            EventMask, LayoutAnimation, LayoutCurve, LayoutTransition, MountBatch, MountItem,
            Style, StyleValue, Transform, ViewStyle,
            animation::{AnimationOp, AnimationProp, Driver, Easing},
        };

        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        surface.record_events();

        let mut hover_mask = EventMask::default();
        hover_mask.set(EventKind::MouseEnter, true);
        hover_mask.set(EventKind::MouseLeave, true);

        let btn2_style = ViewStyle {
            cursor: nsh_core::Cursor::Pointer,
            ..Default::default()
        };

        let make_transition_style = |prop: &str, tx: Option<f32>, opacity: f32, hand: bool| {
            let mut style = Style::default();
            style
                .set("transitionProperty", StyleValue::Str(prop))
                .unwrap();
            style
                .set("transitionDuration", StyleValue::Number(100.0))
                .unwrap();
            style
                .set("transitionTimingFunction", StyleValue::Str("linear"))
                .unwrap();
            let mut vs = style.view;
            if let Some(x) = tx {
                let mut t = Transform::IDENTITY;
                t.push(TransformKind::TranslateX, x);
                vs.transform = t;
            }
            vs.opacity = opacity;
            if hand {
                vs.cursor = nsh_core::Cursor::Pointer;
            }
            Box::new(vs)
        };

        let mut anim_box_style = ViewStyle::default();
        let mut anim_transform = Transform::IDENTITY;
        anim_transform.push(TransformKind::TranslateX, 0.0);
        anim_box_style.transform = anim_transform;
        anim_box_style.cursor = nsh_core::Cursor::Pointer;

        surface.apply_for_test(&MountBatch {
            items: vec![
                // A: LayoutAnimation row (item-1 at 0..100, item-2 at 100..200 with nested btn-2).
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::Frame {
                    id: 2,
                    frame: rect(0.0, 0.0, 100.0, 40.0),
                },
                MountItem::Create {
                    id: 3,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 3,
                    before: None,
                },
                MountItem::Frame {
                    id: 3,
                    frame: rect(100.0, 0.0, 100.0, 40.0),
                },
                MountItem::TrackStates {
                    id: 3,
                    states: HOVERED,
                },
                MountItem::Events {
                    id: 3,
                    events: hover_mask,
                },
                MountItem::Create {
                    id: 4,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 3,
                    child: 4,
                    before: None,
                },
                MountItem::Frame {
                    id: 4,
                    frame: rect(70.0, 10.0, 20.0, 20.0),
                },
                MountItem::ViewStyle {
                    id: 4,
                    style: Box::new(btn2_style),
                },
                MountItem::TrackStates {
                    id: 4,
                    states: HOVERED,
                },
                MountItem::Events {
                    id: 4,
                    events: hover_mask,
                },
                // B: CSS transform transition box (starts at translateX(120)).
                MountItem::Create {
                    id: 10,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 10,
                    before: None,
                },
                MountItem::Frame {
                    id: 10,
                    frame: rect(0.0, 60.0, 100.0, 40.0),
                },
                MountItem::ViewStyle {
                    id: 10,
                    style: make_transition_style("transform", Some(120.0), 1.0, true),
                },
                MountItem::TrackStates {
                    id: 10,
                    states: HOVERED,
                },
                MountItem::Events {
                    id: 10,
                    events: hover_mask,
                },
                // C: AnimatedValue translateX (node 100) + opacity (node 101).
                MountItem::Animation(AnimationOp::CreateValue {
                    node: 100,
                    value: 120.0,
                }),
                MountItem::Animation(AnimationOp::CreateValue {
                    node: 101,
                    value: 1.0,
                }),
                MountItem::Create {
                    id: 20,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 20,
                    before: None,
                },
                MountItem::Frame {
                    id: 20,
                    frame: rect(0.0, 120.0, 100.0, 40.0),
                },
                MountItem::ViewStyle {
                    id: 20,
                    style: Box::new(anim_box_style),
                },
                MountItem::AnimationBindings {
                    id: 20,
                    bindings: vec![
                        (AnimationProp::Transform(0), 100),
                        (AnimationProp::Opacity, 101),
                    ],
                },
                MountItem::TrackStates {
                    id: 20,
                    states: HOVERED,
                },
                MountItem::Events {
                    id: 20,
                    events: hover_mask,
                },
            ],
        });
        surface.write_animations();
        pump_messages();

        let item2 = surface.view(3).unwrap();
        let btn2 = surface.view(4).unwrap();
        let tbox = surface.view(10).unwrap();
        let abox = surface.view(20).unwrap();

        // --- A. LayoutAnimation: repick only once settled ---
        mouse_move_at(&surface, 80.0, 20.0);
        let _ = surface.take_events();
        surface.apply_for_test(&MountBatch {
            items: vec![
                MountItem::LayoutAnimation(LayoutAnimation {
                    update: Some(LayoutTransition::new(LayoutCurve::Linear, 100.0)),
                    ..Default::default()
                }),
                MountItem::Remove { id: 2 },
                MountItem::Frame {
                    id: 3,
                    frame: rect(0.0, 0.0, 100.0, 40.0),
                },
            ],
        });
        // Flush the Remove's batch repick: item-2 is still at x=100, not hovered yet.
        pump_messages();
        assert_eq!(item2.state().states & HOVERED, 0);
        assert_eq!(btn2.state().states & HOVERED, 0);
        let _ = surface.take_events();

        // Mid-animation at 50 ms (item-2 at x=50 overlaps (80, 20)): must NOT repick yet.
        surface.step_frame_clients_at(1.0);
        surface.step_frame_clients_at(1.05);
        assert!(
            !surface.input.repick.get(),
            "LayoutAnimation must not arm hover repick mid-animation"
        );
        assert_eq!(item2.state().states & HOVERED, 0);
        assert_eq!(btn2.state().states & HOVERED, 0);

        // Settled at 150 ms: arms repick once, hovering item-2 and nested btn-2.
        surface.step_frame_clients_at(1.15);
        assert!(surface.input.repick.get());
        pump_messages();
        assert_ne!(item2.state().states & HOVERED, 0);
        assert_ne!(btn2.state().states & HOVERED, 0);
        assert_eq!(
            hover_events(&surface),
            vec![(3, EventKind::MouseEnter), (4, EventKind::MouseEnter)]
        );
        assert_eq!(cursor(&surface, 80.0, 20.0), Cursor::Hand);

        // --- B. CSS transform transition vs pure opacity transition ---
        mouse_move_at(&surface, 50.0, 80.0);
        assert_eq!(tbox.state().states & HOVERED, 0);
        assert_eq!(cursor(&surface, 50.0, 80.0), Cursor::Arrow);
        let _ = surface.take_events();

        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::ViewStyle {
                id: 10,
                style: make_transition_style("transform", Some(0.0), 1.0, true),
            }],
        });
        assert!(
            !surface.input.repick.get(),
            "deferred transform transition must not arm repick in the batch"
        );
        surface.step_frame_clients_at(2.0);
        surface.step_frame_clients_at(2.05);
        assert!(
            !surface.input.repick.get(),
            "transform transition must not arm repick mid-animation"
        );
        surface.step_frame_clients_at(2.15);
        assert!(surface.input.repick.get());
        pump_messages();
        assert_ne!(tbox.state().states & HOVERED, 0);
        assert_eq!(hover_events(&surface), vec![(10, EventKind::MouseEnter)]);
        assert_eq!(cursor(&surface, 50.0, 80.0), Cursor::Hand);

        // Pure opacity transition must NEVER arm a repick, mid-flight or on settle.
        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::ViewStyle {
                id: 10,
                style: make_transition_style("opacity", Some(0.0), 0.4, true),
            }],
        });
        assert!(!surface.input.repick.get());
        surface.step_frame_clients_at(3.0);
        surface.step_frame_clients_at(3.05);
        surface.step_frame_clients_at(3.15);
        assert!(
            !surface.input.repick.get(),
            "pure opacity transition must not arm a hover repick on settle"
        );

        // --- C. AnimatedValue translateX timing vs opacity timing ---
        mouse_move_at(&surface, 50.0, 140.0);
        assert_eq!(abox.state().states & HOVERED, 0);
        let _ = surface.take_events();

        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::Animation(AnimationOp::Start {
                node: 100,
                animation: 1,
                driver: Driver::Timing {
                    to: 0.0,
                    duration_ms: 100.0,
                    easing: Easing::Linear,
                    delay_ms: 0.0,
                    frame_rate: None,
                },
            })],
        });
        surface.anim.borrow_mut().tick(4.0);
        surface.write_animations();
        surface.anim.borrow_mut().tick(4.05);
        surface.write_animations();
        assert!(
            !surface.input.repick.get(),
            "AnimatedValue translateX must not arm repick mid-animation"
        );
        surface.anim.borrow_mut().tick(4.15);
        surface.write_animations();
        assert!(surface.input.repick.get());
        pump_messages();
        assert_ne!(abox.state().states & HOVERED, 0);
        assert_eq!(hover_events(&surface), vec![(20, EventKind::MouseEnter)]);
        assert_eq!(cursor(&surface, 50.0, 140.0), Cursor::Hand);

        // Pure opacity AnimatedValue timing must never arm a repick.
        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::Animation(AnimationOp::Start {
                node: 101,
                animation: 2,
                driver: Driver::Timing {
                    to: 0.3,
                    duration_ms: 100.0,
                    easing: Easing::Linear,
                    delay_ms: 0.0,
                    frame_rate: None,
                },
            })],
        });
        surface.anim.borrow_mut().tick(5.0);
        surface.write_animations();
        surface.anim.borrow_mut().tick(5.05);
        surface.write_animations();
        surface.anim.borrow_mut().tick(5.15);
        surface.write_animations();
        assert!(
            !surface.input.repick.get(),
            "pure opacity AnimatedValue timing must not arm a hover repick"
        );

        reset(&surface);
    }

    #[test]
    fn repick_guards_skip_outside_pressed_hidden_sizing_and_other_window() {
        use nsh_core::{EventMask, MountBatch, MountItem};

        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        surface.record_events();

        let mut hover_mask = EventMask::default();
        hover_mask.set(EventKind::MouseEnter, true);
        hover_mask.set(EventKind::MouseLeave, true);

        surface.apply_for_test(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::Frame {
                    id: 2,
                    frame: rect(200.0, 0.0, 100.0, 40.0),
                },
                MountItem::TrackStates {
                    id: 2,
                    states: HOVERED,
                },
                MountItem::Events {
                    id: 2,
                    events: hover_mask,
                },
            ],
        });
        let target = surface.view(2).unwrap();

        // 1. Pointer outside window (no `last` after Leave): never repicks.
        mouse_move_at(&surface, 50.0, 20.0);
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Leave,
                x: -1.0,
                y: -1.0,
                button: 0,
                buttons: 0,
                pointer: 1,
                touch: false,
                pen: false,
                time: 1.0,
                modifiers: Modifiers::default(),
                clicks: 0,
            },
        );
        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::Frame {
                id: 2,
                frame: rect(0.0, 0.0, 100.0, 40.0),
            }],
        });
        assert!(!surface.input.repick.get());
        pump_messages();
        assert_eq!(target.state().states & HOVERED, 0);

        // Move target back out, rest pointer at (50, 20), press mouse button down.
        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::Frame {
                id: 2,
                frame: rect(200.0, 0.0, 100.0, 40.0),
            }],
        });
        mouse_move_at(&surface, 50.0, 20.0);
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Down,
                x: 50.0,
                y: 20.0,
                button: 0,
                buttons: 1,
                pointer: 1,
                touch: false,
                pen: false,
                time: 1.0,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        // 2. While pressed, moving a view under the pointer must not repick.
        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::Frame {
                id: 2,
                frame: rect(0.0, 0.0, 100.0, 40.0),
            }],
        });
        assert!(!surface.input.repick.get());
        assert_eq!(target.state().states & HOVERED, 0);
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Up,
                x: 50.0,
                y: 20.0,
                button: 0,
                buttons: 0,
                pointer: 1,
                touch: false,
                pen: false,
                time: 1.0,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );

        // 3. Deactivation and hiding both clear hover (matching macOS
        //    `window_resigned_key` / `window_hidden`) and block subsequent
        //    commits from re-hovering stale coordinates.
        mouse_move_at(&surface, 50.0, 20.0);
        assert_ne!(target.state().states & HOVERED, 0);
        let _ = surface.take_events();

        // Non-geometry commands (e.g. Focus) must not arm a repick.
        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::Command {
                id: 2,
                command: nsh_core::Command::Focus,
            }],
        });
        assert!(!surface.input.repick.get());

        window_deactivated(&surface, ROOT_ID, HWND::default(), HWND::default());
        assert_eq!(
            target.state().states & HOVERED,
            0,
            "deactivation must clear hover"
        );
        assert_eq!(surface.input.last.get(), None);
        assert!(surface.input.hover_target.borrow().is_none());
        assert_eq!(hover_events(&surface), vec![(2, EventKind::MouseLeave)]);
        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::Frame {
                id: 2,
                frame: rect(10.0, 0.0, 100.0, 40.0),
            }],
        });
        assert!(!surface.input.repick.get());
        pump_messages();
        assert_eq!(target.state().states & HOVERED, 0);

        mouse_move_at(&surface, 50.0, 20.0);
        assert_ne!(target.state().states & HOVERED, 0);
        let _ = surface.take_events();
        window_hidden(&surface, ROOT_ID);
        assert_eq!(target.state().states & HOVERED, 0);
        assert_eq!(surface.input.last.get(), None);
        assert!(surface.input.hover_target.borrow().is_none());
        assert_eq!(hover_events(&surface), vec![(2, EventKind::MouseLeave)]);
        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::Frame {
                id: 2,
                frame: rect(10.0, 0.0, 100.0, 40.0),
            }],
        });
        assert!(!surface.input.repick.get());
        pump_messages();
        assert_eq!(target.state().states & HOVERED, 0);
        reset(&surface);

        // 4. Hidden app window, move/size loop, window hide, and window close.
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.record_events();
        let hwnd7 = crate::app_window::tests::open_test_window(surface, 7, None);
        let _hwnd8 = crate::app_window::tests::open_test_window(surface, 8, None);
        let win7 = crate::app_window::root_view(surface, 7).expect("window 7");
        let win8 = crate::app_window::root_view(surface, 8).expect("window 8");
        win7.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        win8.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        let v7 = view(&win7, 70, ViewKind::View, rect(0.0, 0.0, 100.0, 40.0));
        let v8 = view(&win8, 80, ViewKind::View, rect(0.0, 0.0, 100.0, 40.0));
        for v in [&v7, &v8] {
            track_states(surface, v, HOVERED);
            {
                let mut state = v.state_mut();
                state.events.set(EventKind::MouseEnter, true);
                state.events.set(EventKind::MouseLeave, true);
            }
            update_hover_tracking(surface, v);
        }

        // Hidden window (never shown -> `!is_paintable`): `pointer_root` refuses to repick.
        {
            let _guard = crate::app_window::enter(surface, 7);
            mouse_move_at(surface, 20.0, 20.0);
        }
        assert!(
            pointer_root(surface).is_none(),
            "hidden window must not be eligible for repick"
        );
        content_moved(surface, None);
        assert!(!surface.input.repick.get());

        // Move/size loop active: `pointer_root` refuses to repick.
        if let Some(shell) = crate::window::shell(hwnd7) {
            shell.sizing.set(true);
            assert!(pointer_root(surface).is_none());
            shell.sizing.set(false);
        }

        // Hiding window 7 clears only window 7's hover and `last`.
        assert_ne!(v7.state().states & HOVERED, 0);
        window_hidden(surface, 7);
        assert_eq!(v7.state().states & HOVERED, 0);
        assert_eq!(surface.input.last.get(), None);

        // Closing window 8 clears only window 8's hover, leaving window 7 intact.
        {
            let _guard = crate::app_window::enter(surface, 7);
            mouse_move_at(surface, 20.0, 20.0);
        }
        assert_ne!(v7.state().states & HOVERED, 0);
        window_closed(surface, &win8);
        assert_ne!(
            v7.state().states & HOVERED,
            0,
            "closing window 8 must not clear window 7's hover"
        );
        assert_eq!(surface.input.last.get(), Some((7, 20.0, 20.0)));

        reset(surface);
        crate::app_window::close_all(surface);
        // SAFETY: destroying the test app host window.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd());
        }
    }

    #[test]
    fn multiple_mutations_coalesce_to_a_single_repick() {
        use nsh_core::{EventMask, MountBatch, MountItem};

        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        surface.record_events();

        let mut hover_mask = EventMask::default();
        hover_mask.set(EventKind::MouseEnter, true);
        hover_mask.set(EventKind::MouseLeave, true);

        surface.apply_for_test(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::Frame {
                    id: 2,
                    frame: rect(200.0, 0.0, 100.0, 40.0),
                },
                MountItem::TrackStates {
                    id: 2,
                    states: HOVERED,
                },
                MountItem::Events {
                    id: 2,
                    events: hover_mask,
                },
                MountItem::Create {
                    id: 3,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 3,
                    before: None,
                },
                MountItem::Frame {
                    id: 3,
                    frame: rect(200.0, 0.0, 100.0, 40.0),
                },
                MountItem::TrackStates {
                    id: 3,
                    states: HOVERED,
                },
                MountItem::Events {
                    id: 3,
                    events: hover_mask,
                },
            ],
        });

        mouse_move_at(&surface, 50.0, 20.0);
        let _ = surface.take_events();
        let gen_before = surface.input.repick_gen.get();

        // Two back-to-back batches before the next turn coalesce into one repick.
        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::Frame {
                id: 2,
                frame: rect(0.0, 0.0, 100.0, 40.0),
            }],
        });
        surface.apply_for_test(&MountBatch {
            items: vec![
                MountItem::Frame {
                    id: 2,
                    frame: rect(200.0, 0.0, 100.0, 40.0),
                },
                MountItem::Frame {
                    id: 3,
                    frame: rect(0.0, 0.0, 100.0, 40.0),
                },
            ],
        });
        assert_eq!(
            surface.input.repick_gen.get(),
            gen_before + 1,
            "multiple batches before the next turn must coalesce into one repick"
        );
        pump_messages();
        assert_eq!(
            hover_events(&surface),
            vec![(3, EventKind::MouseEnter)],
            "coalesced repick must only hover the final target without intermediate flicker"
        );

        reset(&surface);
    }

    #[test]
    fn pen_hover_repicks_with_pen_metadata_and_skips_while_pressed_or_left() {
        use nsh_core::{EventMask, MountBatch, MountItem, PointerType};

        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 200.0);
        surface.record_events();

        let mut hover_mask = EventMask::default();
        hover_mask.set(EventKind::MouseEnter, true);
        hover_mask.set(EventKind::MouseLeave, true);
        hover_mask.set(EventKind::MouseMove, true);

        surface.apply_for_test(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::Frame {
                    id: 2,
                    frame: rect(200.0, 0.0, 100.0, 40.0),
                },
                MountItem::TrackStates {
                    id: 2,
                    states: HOVERED,
                },
                MountItem::Events {
                    id: 2,
                    events: hover_mask,
                },
                MountItem::Create {
                    id: 3,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 3,
                    before: None,
                },
                MountItem::Frame {
                    id: 3,
                    frame: rect(200.0, 60.0, 100.0, 40.0),
                },
                MountItem::TrackStates {
                    id: 3,
                    states: HOVERED,
                },
                MountItem::Events {
                    id: 3,
                    events: hover_mask,
                },
            ],
        });
        let target = surface.view(2).unwrap();
        let other = surface.view(3).unwrap();
        let pen_id = 42;

        // 1. Hovering a pen and moving a view under it repicks with PointerType::Pen,
        //    pressure 0.0, and the cached tilt without synthesizing MouseMove.
        set_pen_sample(
            pen_id,
            Some(PenSample {
                pen: true,
                pressure: Some(0.35),
                tilt: (12.0, -7.0),
                merged: Vec::new(),
                eraser: false,
                barrel: false,
            }),
        );
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Move,
                x: 50.0,
                y: 20.0,
                button: 0,
                buttons: 0,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 1.0,
                modifiers: Modifiers::default(),
                clicks: 0,
            },
        );
        let _ = surface.take_events();
        assert_eq!(target.state().states & HOVERED, 0);
        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::Frame {
                id: 2,
                frame: rect(0.0, 0.0, 100.0, 40.0),
            }],
        });
        assert!(surface.input.repick.get());
        pump_messages();
        assert_ne!(target.state().states & HOVERED, 0);
        let events = surface.take_events();
        assert_eq!(events.len(), 1, "repick must not synthesize MouseMove");
        let (id, kind, EventPayload::Mouse(ev)) = &events[0] else {
            panic!("expected MouseEnter payload, got {events:?}");
        };
        assert_eq!((*id, *kind), (2, EventKind::MouseEnter));
        assert_eq!(ev.pointer_type, PointerType::Pen);
        assert_eq!(ev.pressure, 0.0);
        assert_eq!((ev.tilt_x, ev.tilt_y), (12.0, -7.0));

        // 2. While the pen tip is pressed (`Key::Pen`), `pointer_root` skips repick.
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Down,
                x: 50.0,
                y: 20.0,
                button: 0,
                buttons: 1,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 2.0,
                modifiers: Modifiers::default(),
                clicks: 1,
            },
        );
        assert!(pointer_root(&surface).is_none());
        let _ = surface.take_events();
        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::Frame {
                id: 3,
                frame: rect(0.0, 0.0, 100.0, 40.0),
            }],
        });
        assert!(!surface.input.repick.get());
        assert_eq!(other.state().states & HOVERED, 0);

        // 3. Pen Cancel clears active press, `last`, `last_pen`, `hover_target`, and
        //    `HOVERED`, preventing subsequent commits from repicking.
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Cancel,
                x: -1.0,
                y: -1.0,
                button: 0,
                buttons: 0,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 3.0,
                modifiers: Modifiers::default(),
                clicks: 0,
            },
        );
        assert_eq!(target.state().states & HOVERED, 0);
        assert_eq!(surface.input.last.get(), None);
        assert!(surface.input.last_pen.get().is_none());
        assert!(surface.input.hover_target.borrow().is_none());
        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::Frame {
                id: 3,
                frame: rect(10.0, 0.0, 100.0, 40.0),
            }],
        });
        assert!(!surface.input.repick.get());
        pump_messages();
        assert_eq!(other.state().states & HOVERED, 0);

        // 4. Pen Leave also clears `last`, `last_pen`, `hover_target`, and `HOVERED`
        //    and blocks subsequent commits from repicking.
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Move,
                x: 50.0,
                y: 20.0,
                button: 0,
                buttons: 0,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 4.0,
                modifiers: Modifiers::default(),
                clicks: 0,
            },
        );
        assert_ne!(other.state().states & HOVERED, 0);
        assert!(surface.input.last_pen.get().is_some());
        assert!(surface.input.hover_target.borrow().is_some());
        pointer(
            &surface,
            PointerEvent {
                kind: PointerKind::Leave,
                x: -1.0,
                y: -1.0,
                button: 0,
                buttons: 0,
                pointer: pen_id,
                touch: false,
                pen: true,
                time: 5.0,
                modifiers: Modifiers::default(),
                clicks: 0,
            },
        );
        assert_eq!(other.state().states & HOVERED, 0);
        assert_eq!(surface.input.last.get(), None);
        assert!(surface.input.last_pen.get().is_none());
        assert!(surface.input.hover_target.borrow().is_none());
        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::Frame {
                id: 2,
                frame: rect(20.0, 0.0, 100.0, 40.0),
            }],
        });
        assert!(!surface.input.repick.get());
        pump_messages();
        assert_eq!(target.state().states & HOVERED, 0);

        set_pen_sample(pen_id, None);
        reset(&surface);
    }

    fn scroll_scene(paging: bool) -> (Rc<Surface>, NshView, NshView) {
        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 300.0, 300.0);
        surface.record_events();
        let scroll = view(
            &surface.root,
            2,
            ViewKind::Scroll,
            rect(0.0, 0.0, 300.0, 300.0),
        );
        {
            let mut s = scroll.state_mut();
            let st = s.scroll.as_mut().unwrap();
            st.content = nsh_core::geometry::size(Points(300.0), Points(2000.0));
            st.behavior.paging = paging;
            s.events.set(EventKind::ScrollDragStart, true);
            s.events.set(EventKind::ScrollDragEnd, true);
            s.events.set(EventKind::MomentumStart, true);
            s.events.set(EventKind::MomentumEnd, true);
            s.events.set(EventKind::ScrollEnd, true);
        }
        let child = view(&scroll, 3, ViewKind::View, rect(0.0, 0.0, 300.0, 2000.0));
        {
            let mut s = child.state_mut();
            s.events.set(EventKind::PressDown, true);
            s.events.set(EventKind::PressUp, true);
            s.events.set(EventKind::Press, true);
            s.tracked = PRESSED;
        }
        (surface, scroll, child)
    }

    fn fling_vertical(surface: &Rc<Surface>, pointer_id: u32) {
        down(
            surface,
            Key::Touch(pointer_id),
            0,
            50.0,
            200.0,
            0.0,
            1,
            Modifiers::default(),
        );
        motion(surface, Key::Touch(pointer_id), 50.0, 170.0, 16.0);
        motion(surface, Key::Touch(pointer_id), 50.0, 130.0, 32.0);
        up(
            surface,
            Key::Touch(pointer_id),
            Some((50.0, 90.0)),
            48.0,
            false,
        );
    }

    #[test]
    fn catching_a_gliding_scroll_stops_it_and_suppresses_press() {
        for catch_key in [Key::Mouse, Key::Touch(2)] {
            let (surface, scroll, child) = scroll_scene(false);
            fling_vertical(&surface, 1);
            let base = surface.clock();
            surface.step_frame_clients_at(base + 0.05);
            let caught_y = scroll.state().scroll.as_ref().unwrap().y.0;
            assert!(caught_y > 110.0, "glide must advance offset: {caught_y}");
            let _ = surface.take_events();

            // Pointer down stops the glide in place without pressing the child.
            down(
                &surface,
                catch_key,
                0,
                50.0,
                50.0,
                100.0,
                1,
                Modifiers::default(),
            );
            let down_events = surface.take_events();
            let scroll_events: Vec<_> = down_events
                .iter()
                .filter(|(id, _, _)| *id == 2)
                .map(|(_, kind, _)| *kind)
                .collect();
            assert_eq!(
                scroll_events,
                [EventKind::MomentumEnd, EventKind::ScrollEnd],
                "catch_key={catch_key:?}"
            );
            assert!(
                !down_events.iter().any(|(_, kind, _)| matches!(
                    kind,
                    EventKind::PressDown | EventKind::PressUp | EventKind::Press
                )),
                "caught pointer down must not press child: {down_events:?}"
            );
            assert_eq!(child.state().states & PRESSED, 0);

            // Stepping frames after catching leaves the scroll offset stationary.
            surface.step_frame_clients_at(base + 0.15);
            assert_eq!(scroll.state().scroll.as_ref().unwrap().y.0, caught_y);

            // Releasing the catching pointer still fires no press.
            up(&surface, catch_key, Some((50.0, 50.0)), 120.0, false);
            let up_events = surface.take_events();
            assert!(
                !up_events.iter().any(|(_, kind, _)| matches!(
                    kind,
                    EventKind::PressDown | EventKind::PressUp | EventKind::Press
                )),
                "caught release must not press child: {up_events:?}"
            );

            // A second click/tap once stopped fires the press normally.
            down(
                &surface,
                catch_key,
                0,
                50.0,
                50.0,
                200.0,
                1,
                Modifiers::default(),
            );
            assert_ne!(child.state().states & PRESSED, 0);
            up(&surface, catch_key, Some((50.0, 50.0)), 220.0, false);
            let second_events = surface.take_events();
            let press_events: Vec<_> = second_events
                .iter()
                .filter(|(id, kind, _)| {
                    *id == 3
                        && matches!(
                            kind,
                            EventKind::PressDown | EventKind::PressUp | EventKind::Press
                        )
                })
                .map(|(_, kind, _)| *kind)
                .collect();
            assert_eq!(
                press_events,
                [EventKind::PressDown, EventKind::PressUp, EventKind::Press],
                "catch_key={catch_key:?}"
            );
            assert!(
                !second_events.iter().any(|(id, _, _)| *id == 2),
                "idle press must not emit scroll events: {second_events:?}"
            );

            reset(&surface);
        }
    }

    #[test]
    fn catching_a_momentum_snap_stops_it_and_suppresses_press() {
        let (surface, scroll, child) = scroll_scene(true);
        fling_vertical(&surface, 1);
        let base = surface.clock();
        surface.step_frame_clients_at(base + 0.05);
        let caught_y = scroll.state().scroll.as_ref().unwrap().y.0;
        assert!(
            caught_y > 110.0 && caught_y < 300.0,
            "snap must be mid-flight: {caught_y}"
        );
        let _ = surface.take_events();

        // Pointer down stops the momentum snap in place and suppresses press.
        down(
            &surface,
            Key::Mouse,
            0,
            50.0,
            50.0,
            100.0,
            1,
            Modifiers::default(),
        );
        let down_events = surface.take_events();
        let scroll_events: Vec<_> = down_events
            .iter()
            .filter(|(id, _, _)| *id == 2)
            .map(|(_, kind, _)| *kind)
            .collect();
        assert_eq!(
            scroll_events,
            [EventKind::MomentumEnd, EventKind::ScrollEnd]
        );
        assert!(
            !down_events.iter().any(|(_, kind, _)| matches!(
                kind,
                EventKind::PressDown | EventKind::PressUp | EventKind::Press
            )),
            "caught snap must not press child: {down_events:?}"
        );
        assert_eq!(child.state().states & PRESSED, 0);

        // Advancing past the original snap duration keeps the caught offset.
        surface.step_frame_clients_at(base + 0.50);
        assert_eq!(scroll.state().scroll.as_ref().unwrap().y.0, caught_y);

        up(&surface, Key::Mouse, Some((50.0, 50.0)), 120.0, false);
        let up_events = surface.take_events();
        assert!(
            !up_events.iter().any(|(_, kind, _)| matches!(
                kind,
                EventKind::PressDown | EventKind::PressUp | EventKind::Press
            )),
            "caught snap release must not press child: {up_events:?}"
        );

        reset(&surface);
    }

    #[test]
    fn touch_catch_followed_by_drag_starts_a_new_scroll_drag() {
        let (surface, scroll, child) = scroll_scene(false);
        fling_vertical(&surface, 1);
        let base = surface.clock();
        surface.step_frame_clients_at(base + 0.05);
        let caught_y = scroll.state().scroll.as_ref().unwrap().y.0;
        assert!(caught_y > 110.0, "glide must advance offset: {caught_y}");
        let _ = surface.take_events();

        // Finger lands to catch the glide; candidates stay intact for a drag.
        down(
            &surface,
            Key::Touch(2),
            0,
            50.0,
            180.0,
            100.0,
            1,
            Modifiers::default(),
        );
        let down_events = surface.take_events();
        let scroll_events: Vec<_> = down_events
            .iter()
            .filter(|(id, _, _)| *id == 2)
            .map(|(_, kind, _)| *kind)
            .collect();
        assert_eq!(
            scroll_events,
            [EventKind::MomentumEnd, EventKind::ScrollEnd]
        );
        assert_eq!(child.state().states & PRESSED, 0);
        {
            let pointers = surface.input.pointers.borrow();
            assert_eq!(pointers.len(), 1);
            assert!(pointers[0].press.is_none());
            assert!(!pointers[0].candidates.is_empty());
        }

        // Dragging past PAN_SLOP immediately enters Mode::Scroll from the caught offset.
        motion(&surface, Key::Touch(2), 50.0, 140.0, 116.0);
        assert!(matches!(
            surface.input.pointers.borrow()[0].mode,
            Mode::Scroll(ref v, _) if *v == scroll
        ));
        assert!(
            (scroll.state().scroll.as_ref().unwrap().y.0 - (caught_y + 40.0)).abs() < 0.01,
            "drag must continue from caught offset"
        );
        let drag_start_events: Vec<_> = surface
            .take_events()
            .into_iter()
            .filter(|(id, _, _)| *id == 2)
            .map(|(_, kind, _)| kind)
            .collect();
        assert_eq!(drag_start_events, [EventKind::ScrollDragStart]);

        // Continuing the drag and releasing without velocity settles cleanly.
        motion(&surface, Key::Touch(2), 50.0, 120.0, 132.0);
        up(&surface, Key::Touch(2), Some((50.0, 120.0)), 300.0, false);
        assert!(
            (scroll.state().scroll.as_ref().unwrap().y.0 - (caught_y + 60.0)).abs() < 0.01,
            "subsequent drag delta must apply cleanly"
        );
        let end_events = surface.take_events();
        let scroll_end_events: Vec<_> = end_events
            .iter()
            .filter(|(id, _, _)| *id == 2)
            .map(|(_, kind, _)| *kind)
            .collect();
        assert_eq!(
            scroll_end_events,
            [EventKind::ScrollDragEnd, EventKind::ScrollEnd]
        );
        assert!(
            !end_events.iter().any(|(_, kind, _)| matches!(
                kind,
                EventKind::PressDown | EventKind::PressUp | EventKind::Press
            )),
            "catch-and-drag must never fire press: {end_events:?}"
        );

        reset(&surface);
    }

    struct RecordingItem(Rc<RefCell<Vec<PointerKind>>>);

    impl Hosted for RecordingItem {
        fn draw(&self, _cx: &mut crate::render::DrawCx<'_>, _size: (f32, f32)) {}

        fn pointer(&self, event: &ItemPointer) -> bool {
            self.0.borrow_mut().push(event.kind);
            true
        }
    }

    fn hover_target(surface: &Rc<Surface>, parent: &NshView, id: NodeId) -> NshView {
        let v = view(parent, id, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        track_states(surface, &v, HOVERED);
        {
            let mut state = v.state_mut();
            state.events.set(EventKind::MouseEnter, true);
            state.events.set(EventKind::MouseLeave, true);
            state.events.set(EventKind::AuxClick, true);
        }
        update_hover_tracking(surface, &v);
        v
    }

    fn test_link(node: NodeId) -> nsh_core::TextLink {
        let mut events = nsh_core::EventMask::default();
        events.set(EventKind::MouseEnter, true);
        events.set(EventKind::MouseLeave, true);
        nsh_core::TextLink {
            start: 0,
            end: 4,
            node,
            events,
            focus_stop: false,
        }
    }

    /// A press on a button leaves what is selected elsewhere selected, for
    /// its action; one on a view that takes the keyboard or on blank space
    /// ends it.
    #[test]
    fn a_press_on_a_button_keeps_the_selection_it_acts_on() {
        std::thread::spawn(|| {
            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();
            surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
            let add = |id: NodeId, y: f32| {
                let view = NshView::new(id, ViewKind::View);
                view.state_mut().frame = rect(0.0, y, 100.0, 20.0);
                view.insert_before(&surface.root, None);
                view
            };
            let area = add(70, 0.0);
            area.state_mut().props.selectable_view = true;
            let text = NshView::new(71, ViewKind::Text);
            text.state_mut().frame = rect(0.0, 0.0, 100.0, 20.0);
            text.insert_before(&area, None);
            crate::text::set(
                &text,
                &std::sync::Arc::new(nsh_core::AttributedText {
                    text: "Quoted passage".into(),
                    ..Default::default()
                }),
                &nsh_core::TextLayout(std::sync::Arc::new(())),
                rect(0.0, 0.0, 100.0, 20.0),
            );
            let button = add(72, 40.0);
            button.state_mut().events.set(EventKind::Press, true);
            let editor = add(73, 80.0);
            editor.state_mut().events.set(EventKind::PressDown, true);
            editor.state_mut().props.focusable = Some(true);

            let selected = || crate::selectable_view::has_selection(surface);
            let select = || {
                crate::selectable_view::select_in(surface, &area);
                assert!(selected());
            };
            let click = |y: f32| {
                for kind in [PointerKind::Down, PointerKind::Up] {
                    pointer(
                        surface,
                        PointerEvent {
                            kind,
                            x: 10.0,
                            y,
                            button: 0,
                            buttons: u8::from(kind == PointerKind::Down),
                            pointer: 1,
                            touch: false,
                            pen: false,
                            time: 1.0,
                            modifiers: Modifiers::default(),
                            clicks: 1,
                        },
                    );
                }
            };
            select();
            click(50.0);
            assert!(selected(), "the button ended the selection");
            click(90.0);
            assert!(!selected(), "the editor kept the selection");
            select();
            click(130.0);
            assert!(!selected(), "blank space kept the selection");
        })
        .join()
        .unwrap();
    }

    #[test]
    fn window_deactivated_clears_only_deactivated_window_hover_state() {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.record_events();
        let hwnd7 = crate::app_window::tests::open_test_window(surface, 7, None);
        let _hwnd8 = crate::app_window::tests::open_test_window(surface, 8, None);
        let win7 = crate::app_window::root_view(surface, 7).expect("window 7");
        let win8 = crate::app_window::root_view(surface, 8).expect("window 8");
        win7.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        win8.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);

        let v7 = hover_target(surface, &win7, 70);
        let v8 = hover_target(surface, &win8, 80);
        let item7_log = Rc::new(RefCell::new(Vec::new()));
        let item7: Rc<dyn Hosted> = Rc::new(RecordingItem(item7_log.clone()));
        v7.set_native(&item7, rect(0.0, 0.0, 50.0, 50.0));
        let item8_log = Rc::new(RefCell::new(Vec::new()));
        let item8: Rc<dyn Hosted> = Rc::new(RecordingItem(item8_log.clone()));
        v8.set_native(&item8, rect(0.0, 0.0, 50.0, 50.0));

        let send_in = |win: NodeId, kind: PointerKind, x: f32, y: f32, button: u8, buttons: u8| {
            let _guard = crate::app_window::enter(surface, win);
            pointer(
                surface,
                PointerEvent {
                    kind,
                    x,
                    y,
                    button,
                    buttons,
                    pointer: 1,
                    touch: false,
                    pen: false,
                    time: 1.0,
                    modifiers: Modifiers::default(),
                    clicks: 1,
                },
            );
        };

        // Case 1: deactivating window 7 clears its hovered view, link, item, last, last_pen, hover_target, and alt_combo.
        send_in(7, PointerKind::Move, 20.0, 20.0, 0, 0);
        hover_link(
            surface,
            Some((v7.clone(), test_link(170))),
            (20.0, 20.0),
            Modifiers::default(),
            None,
            None,
            false,
        );
        send_in(7, PointerKind::Down, 20.0, 20.0, 2, 1 << 2);
        surface.input.last_pen.set(Some(PenPointer {
            pressure: Some(0.5),
            tilt: (3.0, -4.0),
        }));
        surface.input.alt_combo.set(true);
        let _ = surface.take_events();
        item7_log.borrow_mut().clear();

        window_deactivated(surface, 7, hwnd7, HWND::default());

        let v7_hovered = v7.state().states & HOVERED != 0;
        let link7_cleared = surface.input.link_hovered.borrow().is_none();
        let item7_cleared = surface.input.hover_item.borrow().is_none();
        let item7_events = item7_log.borrow().clone();
        let last_after_7 = surface.input.last.get();
        let last_pen_after_7 = surface.input.last_pen.get();
        let hover_target_after_7 = surface.input.hover_target.borrow().is_none();
        let alt_after_7 = surface.input.alt_combo.get();
        let events_after_7 = surface.take_events();
        send_in(7, PointerKind::Up, 20.0, 20.0, 2, 0);
        let aux_after_7 = surface
            .take_events()
            .into_iter()
            .any(|(_, k, _)| k == EventKind::AuxClick);

        // Case 2: deactivating window 7 preserves hover, link, item, last, and last_pen belonging to window 8.
        let win8_pen = PenPointer {
            pressure: Some(0.0),
            tilt: (5.0, -3.0),
        };
        send_in(8, PointerKind::Move, 30.0, 30.0, 0, 0);
        surface.input.last_pen.set(Some(win8_pen));
        hover_link(
            surface,
            Some((v8.clone(), test_link(180))),
            (30.0, 30.0),
            Modifiers::default(),
            None,
            None,
            false,
        );
        surface.input.hovered.borrow_mut().push(v7.clone());
        let _ = surface.take_events();
        item8_log.borrow_mut().clear();

        window_deactivated(surface, 7, hwnd7, HWND::default());

        let v8_still_hovered = v8.state().states & HOVERED != 0;
        let link8_kept = surface
            .input
            .link_hovered
            .borrow()
            .as_ref()
            .is_some_and(|(_, l)| l.node == 180);
        let item8_kept = surface
            .input
            .hover_item
            .borrow()
            .as_ref()
            .is_some_and(|item| item.view().id() == 80);
        let item8_events = item8_log.borrow().clone();
        let last_kept = surface.input.last.get();
        let last_pen_kept = surface.input.last_pen.get();
        let hover_target_kept = surface
            .input
            .hover_target
            .borrow()
            .as_ref()
            .is_some_and(|v| v.id() == 80);
        let events_scoped: Vec<_> = surface
            .take_events()
            .into_iter()
            .map(|(id, kind, _)| (id, kind))
            .collect();

        reset(surface);
        crate::app_window::close_all(surface);
        // SAFETY: destroying the test app host window.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd());
        }

        assert!(!v7_hovered, "window 7 HOVERED must clear on deactivation");
        assert!(
            link7_cleared,
            "window 7 link_hovered must clear on deactivation"
        );
        assert!(
            item7_cleared,
            "window 7 hover_item must clear on deactivation"
        );
        assert_eq!(item7_events, vec![PointerKind::Leave]);
        assert_eq!(last_after_7, None);
        assert_eq!(last_pen_after_7, None);
        assert!(hover_target_after_7);
        assert!(!alt_after_7, "alt_combo must clear on deactivation");
        assert!(!aux_after_7, "aux_clicks must be cancelled on deactivation");
        let leave_summary: Vec<_> = events_after_7
            .iter()
            .map(|(id, kind, p)| {
                let meta = match p {
                    EventPayload::Mouse(e) => Some((
                        e.page_position.x.0,
                        e.page_position.y.0,
                        e.pointer_type,
                        e.pressure,
                        e.tilt_x,
                        e.tilt_y,
                    )),
                    _ => None,
                };
                (*id, *kind, meta)
            })
            .collect();
        assert_eq!(
            leave_summary,
            vec![
                (
                    70,
                    EventKind::MouseLeave,
                    Some((20.0, 20.0, nsh_core::PointerType::Pen, 0.0, 3.0, -4.0)),
                ),
                (
                    170,
                    EventKind::MouseLeave,
                    Some((20.0, 20.0, nsh_core::PointerType::Pen, 0.0, 3.0, -4.0)),
                ),
            ]
        );
        assert!(
            v8_still_hovered,
            "window 8 HOVERED must survive window 7 deactivation"
        );
        assert!(
            link8_kept,
            "window 8 link_hovered must survive window 7 deactivation"
        );
        assert!(
            item8_kept,
            "window 8 hover_item must survive window 7 deactivation"
        );
        assert!(item8_events.is_empty());
        assert_eq!(last_kept, Some((8, 30.0, 30.0)));
        assert_eq!(last_pen_kept, Some(win8_pen));
        assert!(hover_target_kept);
        assert_eq!(events_scoped, vec![(70, EventKind::MouseLeave)]);
    }

    #[test]
    fn window_hidden_clears_window_hover_link_aux_last_and_alt_combo() {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.record_events();
        let _hwnd7 = crate::app_window::tests::open_test_window(surface, 7, None);
        let win7 = crate::app_window::root_view(surface, 7).expect("window 7");
        win7.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);

        let v7 = hover_target(surface, &win7, 70);
        let send_in_7 = |kind: PointerKind, x: f32, y: f32, button: u8, buttons: u8| {
            let _guard = crate::app_window::enter(surface, 7);
            pointer(
                surface,
                PointerEvent {
                    kind,
                    x,
                    y,
                    button,
                    buttons,
                    pointer: 1,
                    touch: false,
                    pen: false,
                    time: 1.0,
                    modifiers: Modifiers::default(),
                    clicks: 1,
                },
            );
        };

        send_in_7(PointerKind::Move, 25.0, 15.0, 0, 0);
        hover_link(
            surface,
            Some((v7.clone(), test_link(170))),
            (25.0, 15.0),
            Modifiers::default(),
            None,
            None,
            false,
        );
        send_in_7(PointerKind::Down, 25.0, 15.0, 2, 1 << 2);
        surface.input.last_pen.set(Some(PenPointer {
            pressure: Some(0.0),
            tilt: (4.0, -2.0),
        }));
        surface.input.alt_combo.set(true);
        let _ = surface.take_events();

        window_hidden(surface, 7);

        let hovered = v7.state().states & HOVERED != 0;
        let link_cleared = surface.input.link_hovered.borrow().is_none();
        let last = surface.input.last.get();
        let last_pen = surface.input.last_pen.get();
        let hover_target_cleared = surface.input.hover_target.borrow().is_none();
        let alt = surface.input.alt_combo.get();
        let events: Vec<_> = surface
            .take_events()
            .into_iter()
            .map(|(id, kind, _)| (id, kind))
            .collect();
        send_in_7(PointerKind::Up, 25.0, 15.0, 2, 0);
        let aux = surface
            .take_events()
            .into_iter()
            .any(|(_, k, _)| k == EventKind::AuxClick);

        reset(surface);
        crate::app_window::close_all(surface);
        // SAFETY: destroying the test app host window.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd());
        }

        assert!(!hovered, "HOVERED must clear when window hides");
        assert!(link_cleared, "link_hovered must clear when window hides");
        assert_eq!(last, None);
        assert_eq!(last_pen, None);
        assert!(hover_target_cleared);
        assert!(!alt, "alt_combo must clear when window hides");
        assert!(!aux, "aux_clicks must be cancelled when window hides");
        assert_eq!(
            events,
            vec![(70, EventKind::MouseLeave), (170, EventKind::MouseLeave)]
        );
    }

    #[test]
    fn app_deactivated_clears_hover_across_main_and_secondary_roots() {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.record_events();
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        let _hwnd7 = crate::app_window::tests::open_test_window(surface, 7, None);
        let win7 = crate::app_window::root_view(surface, 7).expect("window 7");
        win7.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);

        let v_main = hover_target(surface, &surface.root, 10);
        let v7 = hover_target(surface, &win7, 70);
        let send_in =
            |win: Option<NodeId>, kind: PointerKind, x: f32, y: f32, button: u8, buttons: u8| {
                let _guard = win.and_then(|id| crate::app_window::enter(surface, id));
                pointer(
                    surface,
                    PointerEvent {
                        kind,
                        x,
                        y,
                        button,
                        buttons,
                        pointer: 1,
                        touch: false,
                        pen: false,
                        time: 1.0,
                        modifiers: Modifiers::default(),
                        clicks: 1,
                    },
                );
            };

        // Main root link hover + window_press + secondary root hover/last/aux/alt_combo.
        send_in(None, PointerKind::Move, 10.0, 10.0, 0, 0);
        send_in(None, PointerKind::Down, 10.0, 10.0, 2, 1 << 2);
        send_in(Some(7), PointerKind::Move, 20.0, 20.0, 0, 0);
        send_in(Some(7), PointerKind::Down, 20.0, 20.0, 2, 1 << 2);
        surface.input.last_pen.set(Some(PenPointer {
            pressure: Some(0.0),
            tilt: (1.0, 2.0),
        }));
        surface.input.hovered.borrow_mut().push(v_main.clone());
        set_state(surface, &v_main, HOVERED, true);
        hover_link(
            surface,
            Some((v_main.clone(), test_link(110))),
            (10.0, 10.0),
            Modifiers::default(),
            None,
            None,
            false,
        );
        crate::chrome::set_window_press_for_test(surface, v_main.clone());
        surface.input.alt_combo.set(true);
        let _ = surface.take_events();

        app_deactivated(surface);

        let main_hovered_1 = v_main.state().states & HOVERED != 0;
        let win7_hovered_1 = v7.state().states & HOVERED != 0;
        let main_link_cleared = surface.input.link_hovered.borrow().is_none();
        let last_1 = surface.input.last.get();
        let last_pen_1 = surface.input.last_pen.get();
        let hover_target_1 = surface.input.hover_target.borrow().is_none();
        let window_press_cleared = surface.input.window_press.borrow().is_none();
        let alt_1 = surface.input.alt_combo.get();
        let events_1: Vec<_> = surface
            .take_events()
            .into_iter()
            .map(|(id, kind, _)| (id, kind))
            .collect();
        send_in(None, PointerKind::Up, 10.0, 10.0, 2, 0);
        send_in(Some(7), PointerKind::Up, 20.0, 20.0, 2, 0);
        let aux_1 = surface
            .take_events()
            .into_iter()
            .any(|(_, k, _)| k == EventKind::AuxClick);

        // Also confirm secondary root link hover clears when app deactivates.
        send_in(Some(7), PointerKind::Move, 15.0, 25.0, 0, 0);
        hover_link(
            surface,
            Some((v7.clone(), test_link(170))),
            (15.0, 25.0),
            Modifiers::default(),
            None,
            None,
            false,
        );
        let _ = surface.take_events();

        app_deactivated(surface);

        let win7_hovered_2 = v7.state().states & HOVERED != 0;
        let win7_link_cleared = surface.input.link_hovered.borrow().is_none();
        let events_2: Vec<_> = surface
            .take_events()
            .into_iter()
            .map(|(id, kind, _)| (id, kind))
            .collect();

        reset(surface);
        crate::app_window::close_all(surface);
        // SAFETY: destroying the test app host window.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd());
        }

        assert!(
            !main_hovered_1,
            "main root HOVERED must clear on app deactivation"
        );
        assert!(
            !win7_hovered_1,
            "secondary root HOVERED must clear on app deactivation"
        );
        assert!(
            main_link_cleared,
            "main root link_hovered must clear on app deactivation"
        );
        assert_eq!(last_1, None);
        assert_eq!(last_pen_1, None);
        assert!(hover_target_1);
        assert!(
            window_press_cleared,
            "window_press must clear on app deactivation"
        );
        assert!(!alt_1, "alt_combo must clear on app deactivation");
        assert!(
            !aux_1,
            "aux_clicks must be cancelled across roots on app deactivation"
        );
        assert_eq!(
            events_1,
            vec![
                (10, EventKind::MouseLeave),
                (110, EventKind::MouseLeave),
                (70, EventKind::MouseLeave),
            ]
        );
        assert!(!win7_hovered_2);
        assert!(win7_link_cleared);
        assert_eq!(
            events_2,
            vec![(70, EventKind::MouseLeave), (170, EventKind::MouseLeave)]
        );
    }

    struct PointerMetaItem {
        raw: bool,
        events: Rc<RefCell<Vec<ItemPointer>>>,
    }

    impl Hosted for PointerMetaItem {
        fn draw(&self, _cx: &mut crate::render::DrawCx<'_>, _size: (f32, f32)) {}

        fn raw(&self) -> bool {
            self.raw
        }

        fn pointer(&self, event: &ItemPointer) -> bool {
            self.events.borrow_mut().push(*event);
            true
        }
    }

    #[test]
    fn hosted_item_receives_real_pointer_metadata_for_mouse_touch_and_pen() {
        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        let host = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(0.0, 0.0, 100.0, 100.0),
        );
        let log = Rc::new(RefCell::new(Vec::new()));
        let item: Rc<dyn Hosted> = Rc::new(PointerMetaItem {
            raw: false,
            events: log.clone(),
        });
        host.set_native(&item, rect(0.0, 0.0, 100.0, 100.0));

        let send = |kind, x, y, button, buttons, pointer_id, touch, pen| {
            pointer(
                &surface,
                PointerEvent {
                    kind,
                    x,
                    y,
                    button,
                    buttons,
                    pointer: pointer_id,
                    touch,
                    pen,
                    time: 1.0,
                    modifiers: Modifiers::default(),
                    clicks: 1,
                },
            );
        };
        let summary = || -> Vec<(PointerKind, u8, u32, bool, bool)> {
            log.borrow_mut()
                .drain(..)
                .map(|e| (e.kind, e.button, e.pointer, e.touch, e.pen))
                .collect()
        };

        // Mouse left press -> drag -> release.
        send(PointerKind::Down, 20.0, 20.0, 0, 1, 1, false, false);
        send(PointerKind::Move, 30.0, 25.0, 0, 1, 1, false, false);
        send(PointerKind::Up, 30.0, 25.0, 0, 0, 1, false, false);
        assert_eq!(
            summary(),
            vec![
                (PointerKind::Down, 0, 1, false, false),
                (PointerKind::Move, 0, 1, false, false),
                (PointerKind::Up, 0, 1, false, false),
            ]
        );

        // Touch contact press -> move -> release, multi-touch ids, and cancel.
        send(PointerKind::Down, 20.0, 20.0, 0, 1, 42, true, false);
        send(PointerKind::Move, 35.0, 25.0, 0, 1, 42, true, false);
        send(PointerKind::Up, 35.0, 25.0, 0, 0, 42, true, false);
        assert_eq!(
            summary(),
            vec![
                (PointerKind::Down, 0, 42, true, false),
                (PointerKind::Move, 0, 42, true, false),
                (PointerKind::Up, 0, 42, true, false),
            ]
        );

        send(PointerKind::Down, 20.0, 20.0, 0, 1, 42, true, false);
        send(PointerKind::Down, 40.0, 40.0, 0, 1, 43, true, false);
        send(PointerKind::Cancel, 20.0, 20.0, 0, 0, 42, true, false);
        send(PointerKind::Up, 40.0, 40.0, 0, 0, 43, true, false);
        assert_eq!(
            summary(),
            vec![
                (PointerKind::Down, 0, 42, true, false),
                (PointerKind::Down, 0, 43, true, false),
                (PointerKind::Cancel, 0, 42, true, false),
                (PointerKind::Up, 0, 43, true, false),
            ]
        );

        // Pen press -> move -> release and cancel.
        send(PointerKind::Down, 20.0, 20.0, 0, 1, 55, false, true);
        send(PointerKind::Move, 30.0, 25.0, 0, 1, 55, false, true);
        send(PointerKind::Up, 30.0, 25.0, 0, 0, 55, false, true);
        assert_eq!(
            summary(),
            vec![
                (PointerKind::Down, 0, 55, false, true),
                (PointerKind::Move, 0, 55, false, true),
                (PointerKind::Up, 0, 55, false, true),
            ]
        );

        send(PointerKind::Down, 20.0, 20.0, 0, 1, 55, false, true);
        send(PointerKind::Cancel, 20.0, 20.0, 0, 0, 55, false, true);
        assert_eq!(
            summary(),
            vec![
                (PointerKind::Down, 0, 55, false, true),
                (PointerKind::Cancel, 0, 55, false, true),
            ]
        );

        // Removing the hosted view while a touch is active cancels with its metadata.
        send(PointerKind::Down, 20.0, 20.0, 0, 1, 44, true, false);
        let _ = summary();
        removed(&surface, &host);
        assert_eq!(summary(), vec![(PointerKind::Cancel, 0, 44, true, false)]);

        reset(&surface);
    }

    #[test]
    fn releasing_a_drag_onto_another_hosted_item_hovers_the_new_item() {
        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 300.0, 200.0);
        let host_a = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(0.0, 0.0, 100.0, 100.0),
        );
        let host_b = view(
            &surface.root,
            3,
            ViewKind::View,
            rect(120.0, 0.0, 100.0, 100.0),
        );
        let log_a = Rc::new(RefCell::new(Vec::new()));
        let log_b = Rc::new(RefCell::new(Vec::new()));
        let item_a: Rc<dyn Hosted> = Rc::new(PointerMetaItem {
            raw: false,
            events: log_a.clone(),
        });
        let item_b: Rc<dyn Hosted> = Rc::new(PointerMetaItem {
            raw: false,
            events: log_b.clone(),
        });
        host_a.set_native(&item_a, rect(0.0, 0.0, 100.0, 100.0));
        host_b.set_native(&item_b, rect(0.0, 0.0, 100.0, 100.0));

        let send = |kind, x, y, buttons| {
            pointer(
                &surface,
                PointerEvent {
                    kind,
                    x,
                    y,
                    button: 0,
                    buttons,
                    pointer: 1,
                    touch: false,
                    pen: false,
                    time: 1.0,
                    modifiers: Modifiers::default(),
                    clicks: 1,
                },
            );
        };
        let kinds = |log: &Rc<RefCell<Vec<crate::view::ItemPointer>>>| -> Vec<PointerKind> {
            log.borrow_mut().drain(..).map(|e| e.kind).collect()
        };

        // Hover A, press on A, drag across onto B, and release on B.
        send(PointerKind::Move, 20.0, 20.0, 0);
        send(PointerKind::Down, 20.0, 20.0, 1);
        send(PointerKind::Move, 150.0, 20.0, 1);
        send(PointerKind::Up, 150.0, 20.0, 0);

        assert_eq!(
            kinds(&log_a),
            vec![
                PointerKind::Move,
                PointerKind::Down,
                PointerKind::Move,
                PointerKind::Up,
                PointerKind::Leave,
            ]
        );
        assert_eq!(kinds(&log_b), vec![PointerKind::Move]);

        reset(&surface);
    }

    #[test]
    fn hosted_item_pen_hover_and_leave_preserve_pointer_metadata() {
        use nsh_core::{MountBatch, MountItem};

        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 300.0, 200.0);
        surface.apply_for_test(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::Frame {
                    id: 2,
                    frame: rect(0.0, 0.0, 100.0, 100.0),
                },
            ],
        });
        let host = surface.view(2).unwrap();
        let log = Rc::new(RefCell::new(Vec::new()));
        let item: Rc<dyn Hosted> = Rc::new(PointerMetaItem {
            raw: true,
            events: log.clone(),
        });
        host.set_native(&item, rect(0.0, 0.0, 100.0, 100.0));

        let send = |kind, x, y, pointer_id, pen| {
            pointer(
                &surface,
                PointerEvent {
                    kind,
                    x,
                    y,
                    button: 0,
                    buttons: 0,
                    pointer: pointer_id,
                    touch: false,
                    pen,
                    time: 1.0,
                    modifiers: Modifiers::default(),
                    clicks: 0,
                },
            );
        };
        let summary = || -> Vec<(PointerKind, u8, u32, bool, bool)> {
            log.borrow_mut()
                .drain(..)
                .map(|e| (e.kind, e.button, e.pointer, e.touch, e.pen))
                .collect()
        };

        // 1. Pen hovering over a `raw() == true` item and moving off preserves pen metadata.
        send(PointerKind::Move, 20.0, 20.0, 55, true);
        send(PointerKind::Move, 150.0, 20.0, 55, true);
        assert_eq!(
            summary(),
            vec![
                (PointerKind::Move, 0, 55, false, true),
                (PointerKind::Leave, 0, 55, false, true),
            ]
        );

        // 2. Pen leaving the window (`clear_root_pointer`) sends Leave with the pen's metadata.
        send(PointerKind::Move, 20.0, 20.0, 55, true);
        send(PointerKind::Leave, -1.0, -1.0, 55, true);
        assert_eq!(
            summary(),
            vec![
                (PointerKind::Move, 0, 55, false, true),
                (PointerKind::Leave, 0, 55, false, true),
            ]
        );

        // 3. Mouse moving off after a pen hovered still leaves with the pen's key.
        send(PointerKind::Move, 20.0, 20.0, 55, true);
        send(PointerKind::Move, 150.0, 20.0, 1, false);
        assert_eq!(
            summary(),
            vec![
                (PointerKind::Move, 0, 55, false, true),
                (PointerKind::Leave, 0, 55, false, true),
            ]
        );

        // 4. Content-driven repick under a resting pen delivers Move and later Leave with pen metadata.
        send(PointerKind::Move, 150.0, 20.0, 55, true);
        assert!(summary().is_empty());
        surface.apply_for_test(&MountBatch {
            items: vec![MountItem::Frame {
                id: 2,
                frame: rect(120.0, 0.0, 100.0, 100.0),
            }],
        });
        assert!(surface.input.repick.get());
        pump_messages();
        assert_eq!(summary(), vec![(PointerKind::Move, 0, 55, false, true)]);
        send(PointerKind::Leave, -1.0, -1.0, 55, true);
        assert_eq!(summary(), vec![(PointerKind::Leave, 0, 55, false, true)]);

        reset(&surface);
    }

    #[test]
    fn native_component_button_only_populates_for_mouse_presses() {
        use crate::native::{NativeComponent, Pointer as NativePointer, PointerKind as NativeKind};

        struct RecordingComponent(Rc<RefCell<Vec<NativePointer>>>);

        impl NativeComponent for RecordingComponent {
            fn set_prop(&mut self, _: &str, _: Option<&serde_json::Value>) {}

            fn hit(&self, x: f32, y: f32, size: (f32, f32)) -> bool {
                (0.0..size.0).contains(&x) && (0.0..size.1).contains(&y)
            }

            fn pointer(&mut self, event: &NativePointer) -> bool {
                self.0.borrow_mut().push(*event);
                true
            }
        }

        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 200.0);
        let host = view(
            &surface.root,
            2,
            ViewKind::Native,
            rect(0.0, 0.0, 100.0, 100.0),
        );
        let log = Rc::new(RefCell::new(Vec::new()));
        let item =
            crate::native::component_item_for_test(Box::new(RecordingComponent(log.clone())));
        host.set_native(&item, rect(0.0, 0.0, 100.0, 100.0));

        let send = |kind, x, y, button, buttons, pointer_id, touch, pen| {
            pointer(
                &surface,
                PointerEvent {
                    kind,
                    x,
                    y,
                    button,
                    buttons,
                    pointer: pointer_id,
                    touch,
                    pen,
                    time: 1.0,
                    modifiers: Modifiers::default(),
                    clicks: 1,
                },
            );
        };
        let summary = || -> Vec<(NativeKind, Option<MouseButton>)> {
            log.borrow_mut()
                .drain(..)
                .map(|e| (e.kind, e.button))
                .collect()
        };

        // Mouse left press: Down and Up carry Left, Move carries None.
        send(PointerKind::Down, 20.0, 20.0, 0, 1, 1, false, false);
        send(PointerKind::Move, 30.0, 20.0, 0, 1, 1, false, false);
        send(PointerKind::Up, 30.0, 20.0, 0, 0, 1, false, false);
        assert_eq!(
            summary(),
            vec![
                (NativeKind::Down, Some(MouseButton::Left)),
                (NativeKind::Move, None),
                (NativeKind::Up, Some(MouseButton::Left)),
            ]
        );

        // Touch press: Down, Move and Up must report button == None.
        send(PointerKind::Down, 20.0, 20.0, 0, 1, 42, true, false);
        send(PointerKind::Move, 30.0, 20.0, 0, 1, 42, true, false);
        send(PointerKind::Up, 30.0, 20.0, 0, 0, 42, true, false);
        assert_eq!(
            summary(),
            vec![
                (NativeKind::Down, None),
                (NativeKind::Move, None),
                (NativeKind::Up, None),
            ]
        );

        // Pen press: Down, Move, Up and Cancel must report button == None.
        send(PointerKind::Down, 20.0, 20.0, 0, 1, 55, false, true);
        send(PointerKind::Move, 30.0, 20.0, 0, 1, 55, false, true);
        send(PointerKind::Up, 30.0, 20.0, 0, 0, 55, false, true);
        assert_eq!(
            summary(),
            vec![
                (NativeKind::Down, None),
                (NativeKind::Move, None),
                (NativeKind::Up, None),
            ]
        );

        send(PointerKind::Down, 20.0, 20.0, 0, 1, 55, false, true);
        send(PointerKind::Cancel, 20.0, 20.0, 0, 0, 55, false, true);
        assert_eq!(
            summary(),
            vec![(NativeKind::Down, None), (NativeKind::Cancel, None)]
        );

        reset(&surface);
    }
}
