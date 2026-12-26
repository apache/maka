//! Pointer input of a surface: hit testing, touches for the JS responder
//! system, presses, hover / pressed states, cursors, native pan / pinch /
//! rotation values, and routing wheel, touchpad and touchscreen scrolling
//! to the scroll views.
//!
//! One `EventControllerLegacy` on the root, in the capture phase, sees
//! every pointer event before the widgets under it. It never stops button,
//! motion or touch events, so hosted native widgets (text fields) still get
//! their clicks, focus and selection drags; presses, pans and scroll drags
//! simply do not start on them, except that an `Input` listening to
//! presses hears its own (a view around it does not). Wheel and touchpad
//! scrolls it routes are stopped, unless they land on a native widget that
//! scrolls itself.
//!
//! Hit testing walks the views itself rather than using `gtk_widget_pick`:
//! GTK's picking knows nothing of `overflow: hidden` (the views clip in
//! `snapshot`), hidden views or `box-only`. Points go into children through
//! their allocation transforms (frame, scroll offset, shift, transform).
//! Outside a view's bounds, only the area its descendants cover
//! (`MountItem::Overflow`: a dropdown under its field) is looked into, as
//! on iOS and Android. GTK still delivers events by its own picking, so
//! presses, hovers and wheels GTK would send to a web view's page where
//! nsh does not show it (clipped off, hidden) are kept from the page
//! (`shields_page`), after nsh handled them.
//!
//! Presses follow React Native and the other backends: the innermost view
//! listening to press events gets them (or the pressable text span under
//! the pointer; how it looks while pressed is the app's `activeStyle`,
//! applied by the core from the reported states); inside scroll
//! views a touch reports `onPressDown` only after ~130 ms, as it may start a
//! scroll. A move beyond 6 pt starts the innermost pan or scroll view that
//! takes that direction (only touches drag scroll views: the mouse scrolls
//! with the wheel, the touchpad, the keyboard and the indicator, and its
//! drags go to pans, responders and text selection); beyond 10 pt the
//! press is over.
//!
//! A view with a `panActivation` around the first pointer gates it
//! ([`Gate`], `PanActivation::decide` on every move): the scroll views
//! around the view wait until its pan fails, and never take the drag once
//! it activates; the activation goes to JS with the move's touches
//! (`TouchEvent::activated`), where the view becomes the responder.
//!
//! A scroll stays on the scroll view it began in (a touchpad gesture until
//! it ends, mouse wheel notches while they come within 200 ms), as in
//! browsers: inner views passing under the pointer do not take it over, and
//! its view reaching an edge does not hand the rest to an outer one.
//!
//! Real and simulated input ([`simulate`]) share the same handlers, which
//! take root coordinates and millisecond timestamps.
//!
//! The decisions over plain data (what a pointer going down may start, a
//! press's events, hover changes, hit areas, pinches, wheel latching) are
//! [`nsh_core::input`]'s, shared by the desktop backends.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use gtk4::{self as gtk, gdk, gio, glib, glib::translate::ToGlibPtr, graphene, prelude::*};
use nsh_core::{
    AuxClickButton, AuxClickEvent, Command, Cursor, EventKind, EventPayload, GestureValues,
    MouseButton, NodeId, PayloadValue, PointerEvents, ROOT_ID, TouchEvent, TouchPhase, TouchPoint,
    ViewKind,
    desktop::{ResizeEdge, WindowControl},
    element::PropEnum,
    geometry::{Point, Points, point},
    input::{
        self, AuxClickTracker, Candidate, ContextMenuTarget, CrossScroll, Gate, Grab, GrabOptions,
        HitArea, Link, PAN_SLOP, PRESS_SLOP, Pinch, SCROLL_PRESS_DELAY, TapCounter,
        VelocityTracker, WheelLatch, WheelStep, ZOOM_IDLE, has_press, laid_out, latch_holds,
        transforms,
    },
    scroll::wheel_glide::Notches,
    tailwind::state::{HOVERED, PRESSED},
};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{surface::Surface, view::NshView};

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

/// Which device a pointer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    /// The mouse (or touchpad clicks).
    Mouse,
    /// A touchscreen finger, by its event sequence.
    Touch(usize),
}

/// A background press tied to the native view where it began.
struct WindowPress {
    event: gdk::Event,
    x: f32,
    y: f32,
    view: NshView,
}

/// Pointer state of one surface.
#[derive(Default)]
pub(crate) struct Input {
    /// The last GDK event time read ([`event_time`]): later times count
    /// on from it.
    event_clock: Cell<Option<GdkTime>>,
    /// A draggable background press waiting to become a click or native drag.
    window_press: RefCell<Option<WindowPress>>,
    /// The root view of the window the event being handled happened in:
    /// a window of the app's own (`Window.open`), or `None` for the
    /// surface's root.
    window_root: RefCell<Option<NshView>>,
    /// A primary press on a view marked `windowControl`: its button acts
    /// when the press is released over the same view.
    control_press: RefCell<Option<(NshView, WindowControl)>>,
    /// The pointers that are down.
    pointers: RefCell<Vec<Pointer>>,
    /// The taps of fingers, for their presses' click count.
    taps: RefCell<TapCounter>,
    /// Non-primary mouse button presses tracked for `onAuxClick`.
    aux_clicks: RefCell<AuxClickTracker<NshView, NodeId, u32>>,
    /// The views shown with the arrow while the mouse is on a scroll bar
    /// thumb or drags one, whatever their own cursor ([`thumb_cursor`]).
    thumb_arrow: RefCell<Vec<NshView>>,
    /// Two fingers pinching / rotating on the touchscreen.
    two: RefCell<Option<TwoFinger>>,
    /// A touchpad pinch.
    pinch: RefCell<Option<Transform>>,
    /// A pinch by Ctrl + mouse wheel, with the generation of its end timer.
    zoom: RefCell<Option<(Transform, u64)>>,
    /// A touchpad scroll gesture.
    wheel: RefCell<Option<Wheel>>,
    /// The scroll view mouse wheel notches go to while they keep coming,
    /// whether they scroll horizontally, and when the last one came (ms).
    latch: RefCell<Option<(NshView, bool, f64)>>,
    /// The `onWheel` listener a scroll went to, which keeps the rest of it.
    wheel_listener: RefCell<WheelLatch<NshView>>,
    /// The `onPinch` listener a touchpad pinch went to, to its end, and the
    /// scale it was at (GDK's is the gesture's own, from 1).
    pinch_listener: RefCell<WheelLatch<NshView>>,
    pinch_scale: std::cell::Cell<f32>,
    /// Views that track `HOVERED` or listen to `onMouseEnter` /
    /// `onMouseLeave` / `onMouseMove` (hover is only tested while there
    /// are).
    hover_tracked: RefCell<FxHashSet<NodeId>>,
    /// Views listening to `onMouseMove`; other apps skip looking for
    /// listeners on every move.
    mouse_tracked: RefCell<FxHashSet<NodeId>>,
    /// Views that are hovered now.
    hovered: RefCell<Vec<NshView>>,
    /// The link of a text the mouse is over, with its text view
    /// ([`hover_link`]).
    link_hovered: RefCell<Option<(NshView, nsh_core::TextLink)>>,
    /// Native gesture values by view.
    gestures: RefCell<FxHashMap<NodeId, (glib::WeakRef<NshView>, GestureValues)>>,
    /// The JS responder blocks native scrolling and pans.
    js_block: Cell<bool>,
    /// Where the pointer last was (root coordinates), for events GTK
    /// gives no position (wheels, touchpad gestures).
    last: Cell<Option<(f32, f32)>>,
    /// The modifier and button state of the last pointer or modifier key
    /// event, for the mouse events of views the pointer comes over or
    /// leaves.
    last_state: Cell<Option<gdk::ModifierType>>,
    /// The mouse button pressed and not yet released, as GDK's events or
    /// a simulated press said (the side buttons have no state mask, and
    /// simulated moves no state).
    button: Cell<Option<MouseButton>>,
    /// The last mouse press (time, root position, click count), for
    /// counting double and triple clicks.
    click: Cell<Option<(f64, f32, f32, u32)>>,
    /// Next touch identifier.
    next_id: Cell<u32>,
    /// Next press generation (invalidates callbacks of earlier ones).
    next_gen: Cell<u64>,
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
    /// Scrolling a scroll view, from where the drag began.
    Scroll(NshView, (f32, f32)),
    /// Dragging a scroll view's indicator as a scroll bar's thumb (the
    /// mouse), from where the drag began.
    Thumb(NshView, (f32, f32)),
    /// One of two fingers pinching / rotating.
    TwoFinger,
}

/// A pointer that is down.
struct Pointer {
    key: Key,
    /// Touch identifier for JS.
    id: u32,
    /// Behaves like a finger (scroll drags, delayed press-in).
    touch: bool,
    x: f32,
    y: f32,
    start: (f32, f32),
    /// When it went down (ms).
    start_time: f64,
    time: f64,
    velocity: VelocityTracker,
    /// The innermost view under it when it went down.
    target: NshView,
    /// The views around it that listen to touches, target outwards.
    path: Vec<NodeId>,
    /// Its touches are reported to JS.
    reporting: bool,
    press: Option<Press>,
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
    /// The modifier keys held when it went down (for JS touches).
    modifiers: nsh_core::keymap::Modifiers,
}

/// A touchpad scroll gesture.
struct Wheel {
    view: NshView,
    /// Its other axis.
    cross: CrossScroll<NshView>,
    /// Accumulated deltas, for the velocity.
    total: (f32, f32),
    velocity: VelocityTracker,
    /// When the fingers last moved (ms).
    moved: f64,
    /// Began with a hold (fingers resting) and has not scrolled yet.
    held: bool,
}

// --- Installation and the views' hooks ----------------------------------------------

/// Installs the event controllers on the surface's root view.
pub(crate) fn install(surface: &Rc<Surface>) {
    install_on(surface, &surface.root.clone(), None);
}

/// Handles the pointer events of `root`: the surface's root, or (`window`)
/// the root view of a window of the app's own.
pub(crate) fn install_on(surface: &Rc<Surface>, root: &NshView, window: Option<&NshView>) {
    let legacy = gtk::EventControllerLegacy::new();
    legacy.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(surface);
    let window = window.map(|w| w.downgrade());
    legacy.connect_event(move |_, event| match weak.upgrade() {
        Some(surface) => {
            let window = window.as_ref().and_then(|w| w.upgrade());
            popup_event(&surface, window.as_ref(), event)
        }
        None => glib::Propagation::Proceed,
    });
    root.add_controller(legacy);

    // Crossing events do not reach legacy controllers.
    let motion = gtk::EventControllerMotion::new();
    let weak = Rc::downgrade(surface);
    motion.connect_leave(move |_| {
        if let Some(surface) = weak.upgrade() {
            pointer_left(&surface);
        }
    });
    root.add_controller(motion);
}

/// Handles `event` of the window whose root view is `window` (`None`: the
/// surface's root): one on that window, or on a popup of one of its
/// overlays ([`crate::popup`]), which is the window's at the same point.
pub(crate) fn popup_event(
    surface: &Rc<Surface>,
    window: Option<&NshView>,
    event: &gdk::Event,
) -> glib::Propagation {
    if surface.testing() && real_pointer(event.event_type()) {
        // Under `nsh test --target linux` the agent's pointer
        // (`simulate`) is the only one: the user's, moving over the
        // window or resting on it, never changes what a test hovers
        // or presses, and hosted widgets do not see it either.
        return glib::Propagation::Stop;
    }
    *surface.input.window_root.borrow_mut() = window.cloned();
    let propagation = handle(surface, event);
    if gives_input(event.event_type())
        && let Some(clock) = event.surface().map(|s| s.frame_clock())
    {
        surface.input_given(&clock);
    }
    use gdk::EventType as T;
    let ty = event.event_type();
    if !matches!(
        ty,
        T::ButtonPress | T::ButtonRelease | T::TouchBegin | T::TouchEnd
    ) {
        return propagation;
    }
    // A press anywhere but on one of nsh's popups (the window itself, a
    // hosted widget's own popover) goes on as `handle` decided: hosted
    // native widgets (a button, a text field, a drawing area, a drop-down's
    // list) get their clicks. Presses on nsh's popups stop here (below).
    // The popovers are children of the root view, so the window's capture
    // controller sees their events too.
    if !crate::popup::on_popup_of(&event_root(surface), event) {
        return propagation;
    }
    // The overlay's hosted widgets (a text field) are in the window, not
    // under the popup, so GTK cannot give them a press on the popup: a
    // release on one focuses it, as a click into it does. GTK's own
    // handling of the press on the popover would take the focus into the
    // popover, deactivating the window, which closes the overlay
    // (`popup::watch_focus`): nsh has handled it, so it stops here.
    if matches!(ty, T::ButtonRelease | T::TouchEnd)
        && let Some((x, y)) = root_point(&event_root(surface), event)
        && let Some(native) = pick(&event_root(surface), x, y).and_then(|hit| hit.native)
    {
        focus_native(&native);
    }
    glib::Propagation::Stop
}

/// Whether an event of `ty` is the user's input, whose answer the frame
/// after it waits for ([`Surface::input_given`]).
fn gives_input(ty: gdk::EventType) -> bool {
    use gdk::EventType as T;
    matches!(
        ty,
        T::MotionNotify
            | T::ButtonPress
            | T::ButtonRelease
            | T::KeyPress
            | T::KeyRelease
            | T::Scroll
            | T::TouchBegin
            | T::TouchUpdate
            | T::TouchEnd
    )
}

/// The pointer left a window (or a popup of one of its overlays): nothing
/// is hovered.
pub(crate) fn pointer_left(surface: &Surface) {
    // The real pointer leaving says nothing of the agent's.
    if surface.testing() {
        return;
    }
    // Where the mouse was last: GTK's leave carries no position.
    let (x, y) = surface.input.last.get().unwrap_or_default();
    set_hovered(surface, Vec::new(), x, y);
    hover_link(surface, None, x, y);
}

/// Whether events of type `ty` come from a real pointing device (mouse,
/// touchpad, touchscreen), which a test ignores ([`Surface::testing`]).
fn real_pointer(ty: gdk::EventType) -> bool {
    use gdk::EventType as T;
    matches!(
        ty,
        T::ButtonPress
            | T::ButtonRelease
            | T::MotionNotify
            | T::EnterNotify
            | T::LeaveNotify
            | T::TouchBegin
            | T::TouchUpdate
            | T::TouchEnd
            | T::TouchCancel
            | T::Scroll
            | T::TouchpadSwipe
            | T::TouchpadPinch
            | T::TouchpadHold
    )
}

/// The app stopped: forgets its pointers, hovered views and gestures.
pub(crate) fn reset(surface: &Surface) {
    crate::file_drop::reset(surface);
    let input = &surface.input;
    input.window_press.borrow_mut().take();
    input.control_press.borrow_mut().take();
    input.pointers.borrow_mut().clear();
    input.taps.take();
    input.aux_clicks.borrow_mut().cancel_all();
    input.two.borrow_mut().take();
    input.pinch.borrow_mut().take();
    input.zoom.borrow_mut().take();
    input.wheel.borrow_mut().take();
    input.latch.borrow_mut().take();
    input.wheel_listener.borrow_mut().clear();
    input.pinch_listener.borrow_mut().clear();
    input.hover_tracked.borrow_mut().clear();
    input.mouse_tracked.borrow_mut().clear();
    input.hovered.borrow_mut().clear();
    input.link_hovered.borrow_mut().take();
    input.last_state.set(None);
    input.button.set(None);
    input.gestures.borrow_mut().clear();
    input.js_block.set(false);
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

/// Sets or clears interaction state `bit` of `view` and reports the
/// states when they changed and the view tracks the bit.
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
        gestures.insert(id, (view.downgrade(), values));
    }
}

/// Presses a control without a pointer, after its input path admitted it.
/// Keyboard and accessibility activation share the same payload and order.
pub(crate) fn activate(surface: &Surface, view: &NshView) {
    let events = view.state().events;
    for kind in [EventKind::PressDown, EventKind::PressUp, EventKind::Press] {
        if events.contains(kind) {
            surface.event(view.id(), kind, EventPayload::None);
        }
    }
}

/// The view's events changed (mouse handlers have it hovered, from the
/// next mouse move).
pub(crate) fn events_changed(surface: &Rc<Surface>, view: &NshView) {
    update_hover_tracking(surface, view);
    update_cursor(view);
}

/// The view's props changed.
pub(crate) fn props_changed(_surface: &Rc<Surface>, _view: &NshView) {
    // `pointerEvents`, `hitSlop` and `delayLongPress` are read from the state when a pointer goes down.
}

/// The view's style changed (cursor).
pub(crate) fn style_changed(view: &NshView) {
    update_cursor(view);
}

/// `SetJsResponder` / `ClearJsResponder`. Runs while the mounter applies a
/// batch: it must not write animations (that borrows the mounter).
/// `responder` is the view of the responder that took the touches.
pub(crate) fn command(surface: &Rc<Surface>, responder: Option<&NshView>, command: &Command) {
    match command {
        Command::SetJsResponder { block } => {
            surface.input.js_block.set(*block);
            // A responder inside the view the mouse selects in (a scroll
            // bar's thumb or track over a `TextView`, a slider in a
            // selectable view) took the drag: it drags that control and
            // selects no text. The grant comes from the core thread, so a
            // selection the first moves started goes again here.
            if let Some(responder) = responder
                && surface
                    .input
                    .pointers
                    .borrow()
                    .iter()
                    .any(|p| p.key == Key::Mouse)
            {
                crate::selectable_view::responder_granted(surface, responder);
                crate::text::responder_granted(responder);
            }
            let mut pointers = std::mem::take(&mut *surface.input.pointers.borrow_mut());
            for p in &mut pointers {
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
        Command::ClearJsResponder => surface.input.js_block.set(false),
        _ => {}
    }
}

/// The CSS name of the pointer over a view, `None` to inherit its parent's.
fn cursor_name(cursor: Cursor) -> Option<&'static str> {
    Some(match cursor {
        Cursor::Auto => return None,
        Cursor::Default => "default",
        Cursor::Pointer => "pointer",
        Cursor::Text => "text",
        Cursor::Wait => "wait",
        Cursor::Progress => "progress",
        Cursor::Help => "help",
        Cursor::Crosshair => "crosshair",
        Cursor::Move => "move",
        Cursor::Grab => "grab",
        Cursor::Grabbing => "grabbing",
        Cursor::NotAllowed => "not-allowed",
        Cursor::ZoomIn => "zoom-in",
        Cursor::ZoomOut => "zoom-out",
        Cursor::ColResize => "col-resize",
        Cursor::RowResize => "row-resize",
        Cursor::NwseResize => "nwse-resize",
        Cursor::NeswResize => "nesw-resize",
        Cursor::EwResize => "ew-resize",
        Cursor::NsResize => "ns-resize",
        Cursor::NResize => "n-resize",
        Cursor::EResize => "e-resize",
        Cursor::SResize => "s-resize",
        Cursor::WResize => "w-resize",
        Cursor::NeResize => "ne-resize",
        Cursor::NwResize => "nw-resize",
        Cursor::SeResize => "se-resize",
        Cursor::SwResize => "sw-resize",
        Cursor::VerticalText => "vertical-text",
        Cursor::None => "none",
    })
}

fn update_cursor(view: &NshView) {
    set_cursor(view, false);
}

/// The cursor name of `view`, `over_link` when the mouse is on one of its
/// pressable link spans.
fn cursor_of(view: &NshView, over_link: bool) -> Option<&'static str> {
    let (own, ibeam, is_text) = {
        let s = view.state();
        (
            s.style.cursor,
            shows_ibeam_state(view, &s),
            s.text.is_some(),
        )
    };
    // Only asked for views that are not text and would inherit.
    let in_ibeam = || !is_text && view.parent_view().is_some_and(|p| shows_ibeam(&p));
    choose_cursor(own, over_link, ibeam, in_ibeam)
}

/// The cursor name of a view whose own cursor is `own`: then, the mouse
/// on a pressable link span of it (`over_link`), the pointer, which wins
/// over the I-beam of selectable text (`ibeam`); a view inside text that
/// shows the I-beam (`in_ibeam`: an attachment, such as a render's
/// placeholder around a chip) the arrow, as `auto` over what is not text
/// in CSS, rather than inheriting its text's I-beam. `None` inherits.
fn choose_cursor(
    own: Cursor,
    over_link: bool,
    ibeam: bool,
    in_ibeam: impl FnOnce() -> bool,
) -> Option<&'static str> {
    cursor_name(own).or_else(|| {
        if over_link {
            Some("pointer")
        } else if ibeam {
            Some("text")
        } else {
            in_ibeam().then_some("default")
        }
    })
}

/// Whether text view `view` shows the I-beam of selectable text.
fn shows_ibeam(view: &NshView) -> bool {
    let s = view.state();
    cursor_name(s.style.cursor).is_none() && shows_ibeam_state(view, &s)
}

fn shows_ibeam_state(view: &NshView, s: &crate::view::ViewState) -> bool {
    s.text.is_some()
        && (crate::text::selectable(s)
            || (crate::selectable_view::takes_part(view)
                && !crate::selectable_view::cursor_above(view)))
}

fn set_cursor(view: &NshView, over_link: bool) {
    let name = cursor_of(view, over_link);
    let current = view.cursor().and_then(|c| c.name());
    if current.as_deref() != name {
        view.set_cursor_from_name(name);
    }
}

/// The root view events are picked in: the window's the event being
/// handled happened in.
/// Simulated input goes to the window whose root view is `root` (`None`:
/// the surface's), as a real event in it would.
#[cfg(any(test, feature = "dev"))]
pub(crate) fn set_event_root(surface: &Surface, root: Option<NshView>) {
    *surface.input.window_root.borrow_mut() = root;
}

/// The window the event being handled happened in.
pub(crate) fn event_window(surface: &Surface) -> Option<gtk::Window> {
    event_root(surface).root().and_downcast::<gtk::Window>()
}

/// The root view of the window the event being handled (or the last one)
/// happened in.
pub(crate) fn event_root(surface: &Surface) -> NshView {
    surface
        .input
        .window_root
        .borrow()
        .clone()
        .unwrap_or_else(|| surface.root.clone())
}

// --- GDK events ---------------------------------------------------------------------

fn handle(surface: &Rc<Surface>, event: &gdk::Event) -> glib::Propagation {
    if surface.input_paused.get() {
        return glib::Propagation::Stop;
    }
    pen_sample(event);
    // Decided before nsh's own handling moves anything; a mouse move's
    // hover takes what it picked.
    let (shielded, hit) = shields_page(surface, event);
    let propagation = dispatch(surface, event, hit);
    if shielded {
        glib::Propagation::Stop
    } else {
        propagation
    }
}

/// Whether `event` would reach a web view's page where nsh does not show
/// it: GTK picks widgets by their allocations and knows nothing of
/// `overflow: hidden`, `hidden` or `pointerEvents`, so without this a
/// page clipped by a parent would take clicks, hovers and wheels outside
/// what is drawn of it. nsh's own handling of the event goes on (the view
/// actually under the pointer gets it); only the page is kept from it. What
/// nsh picked under the pointer to tell comes with the answer ([`dispatch`]).
fn shields_page(surface: &Surface, event: &gdk::Event) -> (bool, Option<Hit>) {
    use gdk::EventType as T;
    if !surface.native.has_pages() {
        return (false, None);
    }
    let buttons = gdk::ModifierType::BUTTON1_MASK
        | gdk::ModifierType::BUTTON2_MASK
        | gdk::ModifierType::BUTTON3_MASK;
    let point = match event.event_type() {
        T::ButtonPress | T::TouchBegin => root_point(&event_root(surface), event),
        // Drags that started in the page stay with it.
        T::MotionNotify if !event.modifier_state().intersects(buttons) => {
            root_point(&event_root(surface), event)
        }
        T::Scroll => root_point(&event_root(surface), event).or_else(|| surface.input.last.get()),
        _ => None,
    };
    let Some((x, y)) = point else {
        return (false, None);
    };
    let Some(page) = event_root(surface)
        .pick(x as f64, y as f64, gtk::PickFlags::DEFAULT)
        .and_then(|target| crate::native::page_of(&target))
    else {
        return (false, None);
    };
    let hit = pick(&event_root(surface), x, y);
    let shown = hit
        .as_ref()
        .and_then(|hit| hit.native.as_ref())
        .is_some_and(|native| *native == page || native.is_ancestor(&page));
    (!shown, hit)
}

/// nsh's own handling of `event`. `hit` is what is under the pointer when
/// [`shields_page`] picked it at the event's point, before anything moved: a
/// mouse move hovers it rather than picking again.
fn dispatch(surface: &Rc<Surface>, event: &gdk::Event, hit: Option<Hit>) -> glib::Propagation {
    use gdk::EventType as T;
    let ty = event.event_type();
    if matches!(ty, T::ButtonPress | T::TouchBegin) {
        pointer_input(surface);
    }
    match ty {
        T::ButtonPress
        | T::ButtonRelease
        | T::MotionNotify
        | T::TouchBegin
        | T::TouchUpdate
        | T::TouchEnd
        | T::TouchCancel
        | T::Scroll
        | T::TouchpadPinch
        | T::TouchpadHold => {}
        T::GrabBroken => {
            surface.input.window_press.borrow_mut().take();
            cancel_all(surface);
            release_buttons(surface);
            return glib::Propagation::Proceed;
        }
        T::KeyPress | T::KeyRelease => {
            modifiers_changed(surface, event, ty == T::KeyPress);
            return glib::Propagation::Proceed;
        }
        _ => return glib::Propagation::Proceed,
    }
    // Scroll and touchpad gesture events carry no position in GTK 4: they
    // happen where the pointer is.
    let pos = match root_point(&event_root(surface), event) {
        Some(p) => {
            surface.input.last.set(Some(p));
            Some(p)
        }
        None if matches!(ty, T::Scroll | T::TouchpadPinch | T::TouchpadHold) => {
            surface.input.last.get()
        }
        None => None,
    };
    if !event.is_pointer_emulated() {
        record_button(surface, event);
    }
    let Some((x, y)) = pos else {
        return glib::Propagation::Proceed;
    };
    let time = event_time(surface, Some(event));
    let button = || event.downcast_ref::<gdk::ButtonEvent>().map(|b| b.button());
    match ty {
        // Touchscreens report touches; pointer events emulated from them
        // would press twice.
        T::ButtonPress | T::ButtonRelease | T::MotionNotify if event.is_pointer_emulated() => {}
        // Window menus and double clicks keep their native handling.
        T::ButtonPress if crate::chrome::press(surface, event, x, y) => {
            // Native window actions may keep the release.
            surface
                .input
                .aux_clicks
                .borrow_mut()
                .cancel_surface(&event_root(surface).state().id);
            release_buttons(surface);
            return glib::Propagation::Stop;
        }
        // A frameless window's resize edge: the window manager resizes it.
        T::ButtonPress
            if button() == Some(gdk::BUTTON_PRIMARY) && window_resize(surface, x, y).is_some() =>
        {
            if let Some(hit) = pick(&event_root(surface), x, y) {
                surface.control(|c| c.press_on_native(hit.view.id(), point(Points(x), Points(y))));
            }
            if let (Some(edge), Some(window)) =
                (window_resize(surface, x, y), event_window(surface))
            {
                crate::window::begin_resize(surface, &window, event, edge);
            }
            release_buttons(surface);
            return glib::Propagation::Stop;
        }
        T::ButtonPress if button() == Some(gdk::BUTTON_PRIMARY) && window_drag(surface, x, y) => {
            let hit = pick(&event_root(surface), x, y);
            if let Some(hit) = &hit {
                surface.control(|c| c.press_on_native(hit.view.id(), point(Points(x), Points(y))));
            }
            up(surface, Key::Mouse, x, y, time, true);
            *surface.input.window_press.borrow_mut() = hit.map(|hit| WindowPress {
                event: event.clone(),
                x,
                y,
                view: hit.view,
            });
            return glib::Propagation::Stop;
        }
        T::ButtonPress if button() == Some(gdk::BUTTON_PRIMARY) => {
            *surface.input.control_press.borrow_mut() = window_control(surface, x, y);
            down(surface, Key::Mouse, x, y, time, event.modifier_state())
        }
        T::ButtonPress if button() == Some(gdk::BUTTON_SECONDARY) => {
            match context_menu(surface, x, y, event.modifier_state()) {
                SecondaryMenu::Taken => {
                    surface.input.aux_clicks.borrow_mut().cancel_button(
                        &event_root(surface).state().id,
                        &0,
                        AuxClickButton::Right,
                    );
                    return glib::Propagation::Stop;
                }
                SecondaryMenu::NativeField => {
                    surface.input.aux_clicks.borrow_mut().cancel_button(
                        &event_root(surface).state().id,
                        &0,
                        AuxClickButton::Right,
                    );
                }
                SecondaryMenu::Unused => {
                    aux_click_down(surface, x, y, AuxClickButton::Right);
                }
            }
        }
        T::ButtonPress => {
            if let Some(aux) = button().and_then(aux_button) {
                aux_click_down(surface, x, y, aux);
            }
        }
        T::ButtonRelease if button() == Some(gdk::BUTTON_PRIMARY) => {
            mouse_up(surface, x, y, event.modifier_state(), MouseButton::Left);
            let pending = surface.input.window_press.borrow_mut().take();
            if let Some(press) = pending {
                let same_view = pick(&event_root(surface), press.x, press.y)
                    .is_some_and(|hit| hit.view == press.view);
                if !same_view || !window_drag(surface, press.x, press.y) {
                    return glib::Propagation::Stop;
                }
                down(
                    surface,
                    Key::Mouse,
                    press.x,
                    press.y,
                    event_time(surface, Some(&press.event)),
                    press.event.modifier_state(),
                );
                up(surface, Key::Mouse, x, y, time, false);
                return glib::Propagation::Stop;
            }
            up(surface, Key::Mouse, x, y, time, false);
            // An app-drawn window button acts as the system's.
            let pressed = surface.input.control_press.borrow_mut().take();
            if let Some((view, control)) = pressed
                && window_control(surface, x, y).is_some_and(|(v, _)| v == view)
                && let Some(window) = event_window(surface)
            {
                // Not inside the event's handling: closing may destroy the
                // window.
                let weak = Rc::downgrade(surface);
                glib::idle_add_local_once(move || {
                    if let Some(surface) = weak.upgrade() {
                        crate::window::control(&surface, &window, control);
                    }
                });
            }
        }
        T::ButtonRelease => {
            if let Some(raw) = button() {
                let state = event.modifier_state();
                if let Some(button) = mouse_button(raw) {
                    mouse_up(surface, x, y, state, button);
                }
                if let Some(aux) = aux_button(raw) {
                    aux_click_up(surface, x, y, state, aux);
                }
            }
        }
        T::MotionNotify => {
            let pending = surface.input.window_press.borrow_mut().take();
            if let Some(press) = pending {
                if surface.root.drag_check_threshold(
                    press.x as i32,
                    press.y as i32,
                    x as i32,
                    y as i32,
                ) {
                    crate::chrome::begin_move(surface, &press.event);
                    release_buttons(surface);
                } else {
                    *surface.input.window_press.borrow_mut() = Some(press);
                }
                return glib::Propagation::Stop;
            }
            let state = event.modifier_state();
            surface.input.last_state.set(Some(state));
            surface.input.aux_clicks.borrow_mut().move_pointer(
                &event_root(surface).state().id,
                &0,
                nsh_core::geometry::point(Points(x), Points(y)),
            );
            // `onMouseEnter` / `onMouseLeave` first, the links' too, as in
            // browsers; `onMouseMove` then goes to the views hovered.
            hover(surface, x, y, hit);
            motion(surface, Key::Mouse, x, y, time);
            if event.device_tool().is_none()
                && !event.device().is_some_and(|device| {
                    matches!(
                        device.source(),
                        gdk::InputSource::Pen
                            | gdk::InputSource::Touchscreen
                            | gdk::InputSource::TabletPad
                    )
                })
            {
                mouse_moved(surface, x, y, state);
            }
        }
        T::TouchBegin => down(
            surface,
            touch_key(event),
            x,
            y,
            time,
            event.modifier_state(),
        ),
        T::TouchUpdate => motion(surface, touch_key(event), x, y, time),
        T::TouchEnd => up(surface, touch_key(event), x, y, time, false),
        T::TouchCancel => up(surface, touch_key(event), x, y, time, true),
        T::Scroll => {
            if let Some(scroll) = event.downcast_ref::<gdk::ScrollEvent>() {
                return scroll_event(surface, scroll, x, y, time);
            }
        }
        T::TouchpadPinch | T::TouchpadHold => {
            if let Some(pad) = event.downcast_ref::<gdk::TouchpadEvent>() {
                let handled = if ty == T::TouchpadPinch {
                    touchpad_pinch(surface, pad, x, y)
                } else {
                    touchpad_hold(surface, pad.gesture_phase(), x, y)
                };
                if handled {
                    return glib::Propagation::Stop;
                }
            }
        }
        _ => {}
    }
    glib::Propagation::Proceed
}

/// Outcome of routing a secondary mouse press through [`context_menu`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum SecondaryMenu {
    /// An NSH `onContextMenu` listener, selection edit menu or overlay dismiss
    /// handled the press (stop GTK propagation).
    Taken,
    /// A hosted text field owns the press so GTK can show its native edit menu
    /// (let GTK propagate, but do not emit `onAuxClick`).
    NativeField,
    /// Nothing took the context menu.
    Unused,
}

/// A secondary click at `(x, y)` (root coordinates): the nearest view
/// around the one under it that listens to `onContextMenu` hears it
/// ([`SecondaryMenu::Taken`]: the click is taken), unless selectable text is
/// nearer: that shows its edit menu, but where its selectable view, or a view
/// between them, listens ([`nsh_core::input::context_menu_target`], as on
/// macOS and Windows). Text fields are GTK's widgets, which show their own
/// menu ([`SecondaryMenu::NativeField`]).
fn context_menu(surface: &Rc<Surface>, x: f32, y: f32, state: gdk::ModifierType) -> SecondaryMenu {
    let Some(hit) = pick(&event_root(surface), x, y) else {
        return SecondaryMenu::Unused;
    };
    let views = chain(&hit.view);
    let hops: Vec<_> = views.iter().map(|v| context_menu_hop(&v.state())).collect();
    let target = input::context_menu_target(&hops);
    if hit.native.is_none() && !matches!(target, Some(ContextMenuTarget::Dismiss(_))) {
        let has_links = hit
            .view
            .state()
            .text
            .as_ref()
            .is_some_and(|text| !text.text.links.is_empty());
        if has_links {
            let (lx, ly) = local(surface, &hit.view, x, y);
            let span = {
                let state = hit.view.state();
                crate::text::char_at(&state, lx, ly).and_then(|at| {
                    state
                        .text
                        .as_ref()
                        .and_then(|text| input::context_menu_link(&text.text.links, at))
                })
            };
            if let Some(link) = span {
                let event = nsh_core::ContextMenuEvent::new(
                    point(Points(lx), Points(ly)),
                    point(Points(x), Points(y)),
                    modifiers(state),
                    Some(nsh_core::PointerType::Mouse),
                );
                surface.event(
                    link.node,
                    EventKind::ContextMenu,
                    EventPayload::ContextMenu(event),
                );
                return SecondaryMenu::Taken;
            }
        }
    }
    match target {
        Some(ContextMenuTarget::Listener(i)) => {
            let v = &views[i];
            let (location_x, location_y) = local(surface, v, x, y);
            let event = nsh_core::ContextMenuEvent::new(
                point(Points(location_x), Points(location_y)),
                point(Points(x), Points(y)),
                modifiers(state),
                Some(nsh_core::PointerType::Mouse),
            );
            surface.event(
                v.state().id,
                EventKind::ContextMenu,
                EventPayload::ContextMenu(event),
            );
            SecondaryMenu::Taken
        }
        Some(ContextMenuTarget::EditMenu(i)) => {
            // Text in a selectable view has the area's menu.
            let v = &views[i];
            let target = crate::selectable_view::area_of(v).unwrap_or_else(|| v.clone());
            if edit_menu(surface, &target, x, y) {
                SecondaryMenu::Taken
            } else {
                SecondaryMenu::Unused
            }
        }
        Some(ContextMenuTarget::Dismiss(i)) => {
            // Outside the open overlays: it only closes them.
            let at = point(Points(x), Points(y));
            let event = nsh_core::ContextMenuEvent::new(
                at,
                at,
                modifiers(state),
                Some(nsh_core::PointerType::Mouse),
            );
            surface.event(
                views[i].state().id,
                EventKind::ContextMenu,
                EventPayload::ContextMenu(event),
            );
            SecondaryMenu::Taken
        }
        Some(ContextMenuTarget::Field(_)) => SecondaryMenu::NativeField,
        None => SecondaryMenu::Unused,
    }
}

/// What `state`'s view is to a secondary click's menu.
fn context_menu_hop(state: &crate::view::ViewState) -> input::ContextMenuHop {
    input::ContextMenuHop {
        listens: state.events.contains(EventKind::ContextMenu),
        field: state.kind == ViewKind::Input,
        selectable_text: crate::text::selectable(state),
        selectable_view: state.props.selectable_view,
        press_outside: state.events.contains(EventKind::PressOutside),
    }
}

/// A wheel by `(dx, dy)` (`lines`: notches, else points) at `(x, y)` (root
/// coordinates), `step` of its scroll: the nearest view around the one
/// under it that listens to `onWheel` hears it ([`input::wheel_listener`]),
/// and one scroll stays where it went ([`WheelLatch`]: a view that took it
/// keeps it while it keeps coming, a touchpad scroll until it stops; a
/// scroll going on in a scroll view is only observed). Returns whether
/// that view takes the wheel, so nothing scrolls natively.
#[allow(clippy::too_many_arguments)]
fn wheel_event(
    surface: &Rc<Surface>,
    x: f32,
    y: f32,
    lines: bool,
    dx: f32,
    dy: f32,
    state: gdk::ModifierType,
    step: WheelStep,
) -> bool {
    let moved = dx != 0.0 || dy != 0.0;
    if !moved && step != WheelStep::End {
        return false;
    }
    let input = &surface.input;
    let scrolling = input.wheel.borrow().as_ref().is_some_and(|w| !w.held)
        || match step {
            WheelStep::Discrete {
                horizontal, time, ..
            } => input
                .latch
                .borrow()
                .as_ref()
                .is_some_and(|(view, h, last)| {
                    latch_holds(*h, *last, horizontal, time) && view.is_mapped()
                }),
            _ => false,
        };
    let routed = input.wheel_listener.borrow_mut().route(
        step,
        moved,
        scrolling,
        |view| view.is_mapped() && view.state().events.contains(EventKind::Wheel),
        || {
            let hit = pick(&event_root(surface), x, y)?;
            // A hosted widget scrolling itself (a web page, a text view, or an
            // embedded plugin surface) keeps it.
            let native_scrolls = hit.view.kind() == ViewKind::PluginSurface
                || hit.native.as_ref().is_some_and(scrolls_itself);
            let (view, takes) = input::wheel_listener(
                chain(&hit.view),
                |v| v.state().events.contains(EventKind::Wheel),
                |v| v.kind() == ViewKind::Scroll,
            )?;
            // As the scroll views take it: Shift turns notches horizontal.
            let horizontal = match step {
                WheelStep::Discrete { horizontal, .. } => horizontal,
                _ => dx.abs() > dy.abs(),
            };
            let along = input::wheel_along(
                view.state().props.pan_activation,
                horizontal,
                state.contains(gdk::ModifierType::CONTROL_MASK),
            );
            Some((view, takes && along && !native_scrolls))
        },
    );
    let Some((view, takes)) = routed else {
        return false;
    };
    // Resting fingers held a scroll view without scrolling it: it lets go.
    let held = input.wheel.borrow().as_ref().is_some_and(|w| w.held);
    if takes
        && held
        && let Some(w) = input.wheel.borrow_mut().take()
    {
        crate::scroll::wheel_end(surface, &w.view, 0.0, 0.0);
    }
    if !moved {
        return takes;
    }
    let (location_x, location_y) = local(surface, &view, x, y);
    let delta = if lines {
        nsh_core::WheelDelta::Lines(point(dx, dy))
    } else {
        nsh_core::WheelDelta::Points(point(Points(dx), Points(dy)))
    };
    let event = nsh_core::WheelEvent::new(
        point(Points(location_x), Points(location_y)),
        point(Points(x), Points(y)),
        delta,
        modifiers(state),
    );
    let id = view.state().id;
    surface.event(id, EventKind::Wheel, EventPayload::Wheel(event));
    takes
}

/// The edit menu of selectable text or a selectable view `target` (Copy,
/// Select All, GTK's own labels), at `(x, y)` (root coordinates). Its
/// items run the `clipboard.copy` / `selection.select-all` actions the
/// target installs. A selectable view's `contextMenu` replaces the edit
/// menu entirely with the app's items, and an empty list opens nothing.
fn edit_menu(surface: &Rc<Surface>, target: &NshView, x: f32, y: f32) -> bool {
    let context = target.state().props.context_menu.clone();
    if context.as_ref().is_some_and(|items| items.is_empty()) {
        return true;
    }
    let selected = if target.state().props.selectable_view {
        crate::selectable_view::has_selection(surface, target)
    } else {
        crate::text::has_selection(target)
    };
    let p = event_root(surface)
        .compute_point(target, &graphene::Point::new(x, y))
        .unwrap_or_else(|| graphene::Point::new(x, y));
    let (model, actions) = match context {
        Some(items) => {
            let Some((menu, actions)) = app_menu(surface, target, selected, &items) else {
                return true;
            };
            (menu, Some(actions))
        }
        None => (edit_menu_model(selected), None),
    };
    let popover = gtk::PopoverMenu::from_model(Some(&model));
    if let Some(actions) = &actions {
        popover.insert_action_group("selection-menu", Some(actions));
    }
    popover.set_parent(target);
    crate::key_focus::observe_popovers(surface, popover.upcast_ref());
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    popover.set_position(gtk::PositionType::Bottom);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(p.x() as i32, p.y() as i32, 1, 1)));
    popover.connect_closed(|menu| {
        let menu = menu.clone();
        glib::idle_add_local_once(move || menu.unparent());
    });
    crate::key_focus::popup_menu(surface, &popover);
    true
}

/// A selection role and its action, which forwards to the target's own
/// selection action so `disabled` stays local to this menu.
fn role_item(
    target: &NshView,
    selected: bool,
    index: usize,
    role: nsh_core::desktop::MenuRole,
    item: &nsh_core::desktop::MenuAction,
) -> Option<(String, gio::SimpleAction)> {
    use nsh_core::desktop::MenuRole;
    let (label, target_action) = match role {
        MenuRole::Copy => (
            glib::dgettext(Some("gtk40"), "_Copy").to_string(),
            "clipboard.copy",
        ),
        MenuRole::SelectAll => (
            glib::dgettext(Some("gtk40"), "Select _All").to_string(),
            "selection.select-all",
        ),
        _ => return None,
    };
    let action = gio::SimpleAction::new(&format!("role-{index}"), None);
    action.set_enabled(item.enabled && (role != MenuRole::Copy || selected));
    let target = target.downgrade();
    action.connect_activate(move |_, _| {
        if let Some(target) = target.upgrade() {
            let _ = target.activate_action(target_action, None);
        }
    });
    let label = if item.label.is_empty() {
        label
    } else {
        item.label.replace('_', "__")
    };
    Some((label, action))
}

/// The app's items of a selectable view's context menu (`contextMenu`): a
/// section of them and the `selection-menu` actions they run, each
/// reporting its item's id as the root's `Menu` event. `None` without
/// items (selectable text alone has none).
fn app_menu(
    surface: &Rc<Surface>,
    target: &NshView,
    selected: bool,
    items: &[nsh_core::desktop::MenuItem],
) -> Option<(gio::Menu, gio::SimpleActionGroup)> {
    use nsh_core::desktop::MenuItem;
    if items.is_empty() {
        return None;
    }
    let menu = gio::Menu::new();
    let mut section = gio::Menu::new();
    let actions = gio::SimpleActionGroup::new();
    for (index, item) in items.iter().enumerate() {
        match item {
            MenuItem::Action(item) => {
                if let Some(role) = item.role {
                    let Some((label, action)) = role_item(target, selected, index, role, item)
                    else {
                        continue;
                    };
                    actions.add_action(&action);
                    section.append(Some(&label), Some(&format!("selection-menu.role-{index}")));
                    continue;
                }
                let name = format!("item-{index}");
                let action = gio::SimpleAction::new(&name, None);
                action.set_enabled(item.enabled && item.id != 0);
                let (weak, id) = (Rc::downgrade(surface), item.id);
                action.connect_activate(move |_, _| {
                    if let Some(surface) = weak.upgrade() {
                        surface.event(
                            nsh_core::ROOT_ID,
                            EventKind::Menu,
                            EventPayload::Map(vec![(
                                "id",
                                nsh_core::PayloadValue::Number(id as f64),
                            )]),
                        );
                    }
                });
                actions.add_action(&action);
                // No mnemonics in the app's labels.
                let label = item.label.replace('_', "__");
                section.append(Some(&label), Some(&format!("selection-menu.{name}")));
            }
            MenuItem::Separator => {
                menu.append_section(None, &section);
                section = gio::Menu::new();
            }
            MenuItem::Submenu { .. } => {}
        }
    }
    menu.append_section(None, &section);
    Some((menu, actions))
}

thread_local! {
    /// The edit menu an input opened (`Command::OpenEditMenu`), until it
    /// closes.
    static INPUT_EDIT_MENU: RefCell<Option<gtk::PopoverMenu>> = const { RefCell::new(None) };
}

/// Opens the edit menu of input `view` (`Command::OpenEditMenu`: a
/// component drawing its own selection, `RichEditor`'s) at `bounds` (in
/// the root view), offering `actions` with GTK's own labels. Paste is the
/// input's own paste (`onPaste`, as Ctrl+V's); the others are reported as
/// [`EventKind::EditAction`]. The menu closes as an action is chosen.
pub(crate) fn open_edit_menu(
    surface: &Rc<Surface>,
    view: &NshView,
    bounds: nsh_core::Bounds<Points>,
    actions: &[nsh_core::EditAction],
) {
    close_edit_menu(surface);
    let items = input_edit_menu_items(actions);
    if items.is_empty() {
        return;
    }
    let model = gio::Menu::new();
    let group = gio::SimpleActionGroup::new();
    for (label, action) in items {
        let name = action.js_name();
        model.append(Some(&label), Some(&format!("edit-menu.{name}")));
        let item = gio::SimpleAction::new(name, None);
        let (weak, target) = (Rc::downgrade(surface), view.downgrade());
        item.connect_activate(move |_, _| {
            let (Some(surface), Some(view)) = (weak.upgrade(), target.upgrade()) else {
                return;
            };
            if action == nsh_core::EditAction::Paste {
                if let Some(editor) = crate::text_input::editor(&view) {
                    editor.emit_by_name::<()>("paste-clipboard", &[]);
                }
                return;
            }
            surface.event(
                view.state().id,
                EventKind::EditAction,
                EventPayload::Map(vec![("action", PayloadValue::Str(action.js_name().into()))]),
            );
        });
        group.add_action(&item);
    }
    let root = event_root(surface);
    let popover = gtk::PopoverMenu::from_model(Some(&model));
    popover.insert_action_group("edit-menu", Some(&group));
    // On the input itself, so the focus goes back to it as the menu closes.
    popover.set_parent(view);
    crate::key_focus::observe_popovers(surface, popover.upcast_ref());
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    popover.set_position(gtk::PositionType::Bottom);
    let p = root
        .compute_point(
            view,
            &graphene::Point::new(bounds.origin.x.0, bounds.origin.y.0),
        )
        .unwrap_or_else(|| graphene::Point::new(bounds.origin.x.0, bounds.origin.y.0));
    let (x, y) = (p.x(), p.y());
    let (w, h) = (bounds.size.width.0.max(1.0), bounds.size.height.0.max(1.0));
    popover.set_pointing_to(Some(&gdk::Rectangle::new(
        x as i32, y as i32, w as i32, h as i32,
    )));
    popover.connect_closed(|menu| {
        let menu = menu.clone();
        INPUT_EDIT_MENU.with(|m| {
            let mut m = m.borrow_mut();
            if m.as_ref() == Some(&menu) {
                *m = None;
            }
        });
        glib::idle_add_local_once(move || menu.unparent());
    });
    INPUT_EDIT_MENU.with(|m| *m.borrow_mut() = Some(popover.clone()));
    crate::key_focus::popup_menu(surface, &popover);
}

/// Whether `focus` (a window's focus widget) is in the edit menu an input
/// opened: GTK makes the menu's item the window's focus widget, which is
/// not the input losing the focus (a `GtkText` treats its own menu so too).
pub(crate) fn in_edit_menu(focus: &gtk::Widget) -> bool {
    INPUT_EDIT_MENU.with(|m| {
        m.borrow()
            .as_ref()
            .is_some_and(|menu| focus.is_ancestor(menu))
    })
}

/// Closes the edit menu an input opened (`Command::CloseEditMenu`).
pub(crate) fn close_edit_menu(surface: &Surface) {
    if let Some(menu) = INPUT_EDIT_MENU.with(|m| m.borrow_mut().take()) {
        crate::popup::close_menu(surface, menu.upcast_ref());
    }
}

/// The items of an input's edit menu (GTK's label with its mnemonic,
/// action), in GTK's order.
fn input_edit_menu_items(actions: &[nsh_core::EditAction]) -> Vec<(String, nsh_core::EditAction)> {
    use nsh_core::EditAction as A;
    let gtk = |s| glib::dgettext(Some("gtk40"), s).to_string();
    [
        (A::Cut, "Cu_t"),
        (A::Copy, "_Copy"),
        (A::Paste, "_Paste"),
        (A::SelectAll, "Select _All"),
    ]
    .into_iter()
    .filter(|(a, _)| actions.contains(a))
    .map(|(a, label)| (gtk(label), a))
    .collect()
}

/// The edit menu's items (GTK's label with its mnemonic, action); Copy
/// only with a selection.
fn edit_menu_items(selected: bool) -> Vec<(String, &'static str)> {
    let gtk = |s| glib::dgettext(Some("gtk40"), s).to_string();
    let mut items = Vec::new();
    if selected {
        items.push((gtk("_Copy"), "clipboard.copy"));
    }
    items.push((gtk("Select _All"), "selection.select-all"));
    items
}

fn edit_menu_model(selected: bool) -> gio::Menu {
    let menu = gio::Menu::new();
    for (label, action) in edit_menu_items(selected) {
        menu.append(Some(&label), Some(action));
    }
    menu
}

/// The event's position in the root's coordinates: on the root's window,
/// or on a popup of one of its overlays ([`crate::popup`]); `None` for
/// events of other surfaces, such as popovers of hosted widgets.
fn root_point(root: &NshView, event: &gdk::Event) -> Option<(f32, f32)> {
    let (x, y) = event.position()?;
    let native = root.native()?;
    if event.surface() != native.surface() {
        return crate::popup::root_point(root, event);
    }
    let (sx, sy) = native.surface_transform();
    let p = native.compute_point(
        root,
        &graphene::Point::new((x - sx) as f32, (y - sy) as f32),
    )?;
    Some((p.x(), p.y()))
}

fn touch_key(event: &gdk::Event) -> Key {
    let sequence = event.event_sequence();
    let ptr: *const gdk::ffi::GdkEventSequence = sequence.to_glib_none().0;
    Key::Touch(ptr as usize)
}

/// How a scroll event scrolls.
#[derive(Debug, Clone, Copy, PartialEq)]
enum WheelInput {
    /// A mouse wheel step: notches (`true`, scaled to the view) or
    /// points.
    Step { notches: bool },
    /// A touchpad gesture moved by points.
    Touchpad,
    /// The touchpad gesture ended.
    Stop,
}

/// A wheel event's notches along each axis (positive: down / right).
/// High-resolution wheels (on Wayland, `value120`) report a fraction of a
/// notch as an event in the direction with that fraction as its deltas:
/// an eighth of a notch per event for a free-spinning wheel, which would
/// scroll eight notches a notch if taken as whole ones. The deltas keep
/// the protocol's sign (GTK names a rightward `value120` Left), and
/// discrete events carry ±1, a whole notch; the direction is only the
/// fallback for an event without deltas.
fn notch_deltas(direction: gdk::ScrollDirection, deltas: (f64, f64)) -> (f32, f32) {
    let (dx, dy) = (deltas.0 as f32, deltas.1 as f32);
    if dx != 0.0 || dy != 0.0 {
        return (dx, dy);
    }
    match direction {
        gdk::ScrollDirection::Up => (0.0, -1.0),
        gdk::ScrollDirection::Down => (0.0, 1.0),
        gdk::ScrollDirection::Left => (-1.0, 0.0),
        gdk::ScrollDirection::Right => (1.0, 0.0),
        _ => (0.0, 0.0),
    }
}

fn scroll_event(
    surface: &Rc<Surface>,
    event: &gdk::ScrollEvent,
    x: f32,
    y: f32,
    time: f64,
) -> glib::Propagation {
    let notches = WheelInput::Step { notches: true };
    let (kind, mut dx, mut dy) = match event.direction() {
        direction @ (gdk::ScrollDirection::Up
        | gdk::ScrollDirection::Down
        | gdk::ScrollDirection::Left
        | gdk::ScrollDirection::Right) => {
            let (dx, dy) = notch_deltas(direction, event.deltas());
            (notches, dx, dy)
        }
        _ => {
            let (dx, dy) = event.deltas();
            let kind = if event.is_stop() {
                WheelInput::Stop
            } else if event.unit() == gdk::ScrollUnit::Wheel {
                notches
            } else {
                WheelInput::Touchpad
            };
            (kind, dx as f32, dy as f32)
        }
    };
    let modifiers = event.modifier_state();
    // The axis the scroll views take it on: Shift turns a mouse's vertical
    // notches horizontal (below), and the latch is kept on that axis.
    let shifted = kind == notches && dx == 0.0 && modifiers.contains(gdk::ModifierType::SHIFT_MASK);
    // A view listening to `onWheel` nearer than the scroll views under the
    // pointer takes the wheel, Ctrl + wheel included (a canvas zooming).
    let step = if kind == WheelInput::Stop {
        WheelStep::End
    } else {
        WheelStep::Discrete {
            horizontal: if shifted {
                dy != 0.0
            } else {
                dx.abs() > dy.abs()
            },
            precise: kind == WheelInput::Touchpad,
            time,
        }
    };
    if wheel_event(surface, x, y, kind == notches, dx, dy, modifiers, step) {
        return glib::Propagation::Stop;
    }
    // Mice have no pinch: Ctrl + wheel pinches, as it zooms on desktops.
    if let WheelInput::Step { .. } = kind
        && modifiers.contains(gdk::ModifierType::CONTROL_MASK)
        && dy != 0.0
        && !pick(&event_root(surface), x, y)
            .is_some_and(|hit| hit.view.kind() == ViewKind::PluginSurface)
        && wheel_zoom(surface, x, y, dy)
    {
        return glib::Propagation::Stop;
    }
    if shifted {
        (dx, dy) = (dy, dx);
    }
    if wheel_input(surface, x, y, dx, dy, time, kind) {
        glib::Propagation::Stop
    } else {
        glib::Propagation::Proceed
    }
}

// --- Simulation ---------------------------------------------------------------------

/// A simulated pointer action of the mouse ([`crate::synth`]), in root
/// coordinates.
#[cfg(feature = "dev")]
#[derive(Debug, Clone, Copy)]
pub(crate) enum Simulated {
    /// A press at `(x, y)`.
    Down(f32, f32),
    /// A release at `(x, y)`.
    Up(f32, f32),
    /// The pointer moved to `(x, y)` with its button down (a drag).
    Move(f32, f32),
    /// A wheel / touchpad scroll at `(x, y)` by `(dx, dy)` points.
    Wheel(f32, f32, f32, f32),
    /// The pointer moved to `(x, y)` without a button (hover).
    Hover(f32, f32),
    /// The secondary button pressed at `(x, y)` (a context menu).
    ContextMenu(f32, f32),
}

#[cfg(feature = "dev")]
thread_local! {
    /// The modifier keys a test holds down (`keyboard.down`), which its
    /// simulated presses and hovers carry.
    static HELD: std::cell::Cell<gdk::ModifierType> = const { std::cell::Cell::new(gdk::ModifierType::empty()) };
}

/// Holds (`down`) or lets go of `keys` for the simulated pointer.
#[cfg(feature = "dev")]
pub(crate) fn hold(keys: gdk::ModifierType, down: bool) {
    HELD.with(|held| {
        let mut now = held.get();
        now.set(keys, down);
        held.set(now);
    });
}

/// A button or a finger went down: told before the press acts, so the
/// focus it moves does not show (`focus-visible:`).
fn pointer_input(surface: &Surface) {
    surface.control(|c| c.set_input_modality(nsh_core::platform::InputModality::Pointer));
}

/// When `event` happened, in milliseconds: the clock of the touches' and
/// keys' timestamps. GDK's event time is the display's milliseconds in a
/// `u32`, which wraps after 49.7 days. The first is placed where those low
/// bits fall nearest GLib's monotonic clock (the clock the display uses
/// on Linux), and each later one counts on from the last by the difference
/// of their low bits, so the times keep counting past the wrap and never
/// jump by one. An event without a time (none, or `GDK_CURRENT_TIME`, a
/// synthetic one) is timed now on the monotonic clock.
pub(crate) fn event_time(surface: &Surface, event: Option<&gdk::Event>) -> f64 {
    let now = glib::monotonic_time() as f64 / 1000.0;
    let Some(time) = event.map(|event| event.time()).filter(|&time| time != 0) else {
        return now;
    };
    let at = count_on(surface.input.event_clock.get(), now, time);
    surface.input.event_clock.set(Some(GdkTime {
        raw: time,
        at,
        read: now,
    }));
    at
}

/// The last GDK event time read ([`event_time`]).
#[derive(Clone, Copy)]
struct GdkTime {
    /// GDK's `u32`.
    raw: u32,
    /// It unwrapped.
    at: f64,
    /// When it was read, on GLib's monotonic clock.
    read: f64,
}

/// The unwrapped time of GDK's `time`, read at `now` (GLib's monotonic
/// clock), after the `last` one: counted on from it by the difference of
/// their low bits, or placed near `now` when there is none or too long
/// has passed since for the low bits to tell (12 days and more, read on
/// the monotonic clock).
fn count_on(last: Option<GdkTime>, now: f64, time: u32) -> f64 {
    const TELLS: f64 = (1u32 << 30) as f64;
    match last {
        Some(last) if (now - last.read).abs() < TELLS => {
            let since = time.wrapping_sub(last.raw) as i32;
            last.at + f64::from(since)
        }
        _ => unwrap_event_time(now, time),
    }
}

/// `time`, GDK's milliseconds in a `u32`, on the clock `now` reads in
/// full: the moment with those low 32 bits nearest `now`.
fn unwrap_event_time(now: f64, time: u32) -> f64 {
    let whole = now.floor();
    // The difference in the low bits, as signed: an event is never weeks
    // away from when it is handled.
    let ago = (whole as u64 as u32).wrapping_sub(time) as i32;
    whole - f64::from(ago)
}

/// Feeds a simulated pointer action through the same path as real input.
#[cfg(feature = "dev")]
pub(crate) fn simulate(surface: &Rc<Surface>, action: Simulated) {
    let time = glib::monotonic_time() as f64 / 1000.0;
    let held = HELD.with(std::cell::Cell::get);
    // Where the agent's pointer is, as real events record theirs
    // (a key scroll under it, a leave).
    let (Simulated::Down(x, y)
    | Simulated::Up(x, y)
    | Simulated::Move(x, y)
    | Simulated::Wheel(x, y, ..)
    | Simulated::Hover(x, y)
    | Simulated::ContextMenu(x, y)) = action;
    surface.input.last.set(Some((x, y)));
    if matches!(action, Simulated::Down(..) | Simulated::ContextMenu(..)) {
        pointer_input(surface);
    }
    match action {
        Simulated::Down(x, y) => {
            // Simulated drags carry no state: the button held is recorded.
            surface.input.button.set(Some(MouseButton::Left));
            down(surface, Key::Mouse, x, y, time, held);
        }
        Simulated::Up(x, y) => {
            release_buttons(surface);
            mouse_up(surface, x, y, held, MouseButton::Left);
            up(surface, Key::Mouse, x, y, time, false);
            // GTK never sees simulated input: a release on a hosted widget
            // (a text field) focuses it, as a real click would.
            if let Some(native) = pick(&event_root(surface), x, y).and_then(|hit| hit.native) {
                focus_native(&native);
            }
        }
        Simulated::Move(x, y) => {
            // No state: the button held is the one `Down` recorded.
            surface
                .input
                .last_state
                .set(Some(gdk::ModifierType::empty()));
            surface.input.aux_clicks.borrow_mut().move_pointer(
                &event_root(surface).state().id,
                &0,
                nsh_core::geometry::point(Points(x), Points(y)),
            );
            hover(surface, x, y, None);
            motion(surface, Key::Mouse, x, y, time);
            mouse_moved(surface, x, y, gdk::ModifierType::empty());
        }
        Simulated::Wheel(x, y, dx, dy) => {
            let step = WheelStep::Discrete {
                horizontal: dx.abs() > dy.abs(),
                precise: false,
                time,
            };
            if !wheel_event(surface, x, y, false, dx, dy, held, step) {
                let step = WheelInput::Step { notches: false };
                wheel_input(surface, x, y, dx, dy, time, step);
            }
        }
        Simulated::Hover(x, y) => {
            surface.input.last_state.set(Some(held));
            hover(surface, x, y, None);
            mouse_moved(surface, x, y, held);
        }
        // A right click: the press opens the menu, the release follows,
        // as a real one's does.
        Simulated::ContextMenu(x, y) => {
            let unused = context_menu(surface, x, y, held) == SecondaryMenu::Unused;
            if unused {
                aux_click_down(surface, x, y, AuxClickButton::Right);
            } else {
                surface.input.aux_clicks.borrow_mut().cancel_button(
                    &event_root(surface).state().id,
                    &0,
                    AuxClickButton::Right,
                );
            }
            mouse_up(surface, x, y, held, MouseButton::Right);
            if unused {
                aux_click_up(surface, x, y, held, AuxClickButton::Right);
            }
        }
    }
}

/// Focuses `widget` or the first focusable widget inside it. A text
/// field keeps its selection and caret, as a click into it does: its
/// `grab_focus` selects all its text (`gtk-entry-select-on-focus`), which
/// the keys typed next would replace.
fn focus_native(widget: &gtk::Widget) {
    crate::text_input::choose_focus(widget);
    if let Some(text) = text_inside(widget)
        && focus_text(&text)
    {
        return;
    }
    if widget.grab_focus() {
        return;
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        if c.is_focusable() && c.grab_focus() {
            return;
        }
        focus_native(&c);
        child = c.next_sibling();
    }
}

/// Focuses a text field. A line takes the focus itself
/// (`grab_focus_without_selecting`); an area (`GtkTextView`) is the
/// window's focus widget (`GtkRoot::set_focus`): `grab_focus` refuses a
/// widget whose own or an ancestor's `can-focus` is off
/// (`get_effective_can_focus`), which NSH turns off on the views a modal
/// keeps the keyboard from (`ScreenNav::scope_focus`), and a press focuses
/// the field it lands in regardless.
fn focus_text(widget: &gtk::Widget) -> bool {
    if let Some(line) = widget.downcast_ref::<gtk::Text>() {
        return line.grab_focus_without_selecting();
    }
    if !widget.is_sensitive() {
        return false;
    }
    match widget.root() {
        Some(root) => {
            root.set_focus(Some(widget));
            true
        }
        None => false,
    }
}

/// The text field in `widget`: a line's `GtkText`, an area's
/// `GtkTextView`, or the first of either inside it.
fn text_inside(widget: &gtk::Widget) -> Option<gtk::Widget> {
    if widget.is::<gtk::Text>() || widget.is::<gtk::TextView>() {
        return Some(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        if let Some(text) = text_inside(&c) {
            return Some(text);
        }
        child = c.next_sibling();
    }
    None
}

// --- Hit testing --------------------------------------------------------------------

/// Where the pointer last was (root coordinates).
pub(crate) fn last_pointer(surface: &Surface) -> Option<(f32, f32)> {
    surface.input.last.get()
}

/// Pressing `(x, y)` (root coordinates) drags the window: the nearest view
/// that sets `windowDrag` says so, unless a text field, a hosted widget or
/// a view with press or touch handlers is nearer.
pub(crate) fn window_drag(surface: &Surface, x: f32, y: f32) -> bool {
    let Some(hit) = pick(&event_root(surface), x, y) else {
        return false;
    };
    if hit.native.is_some() {
        return false;
    }
    for view in chain(&hit.view) {
        let s = view.state();
        if let Some(drag) = s.props.window_drag {
            return drag;
        }
        if s.kind == ViewKind::Input || has_press(s.events) || s.events.contains(EventKind::Touch) {
            return false;
        }
    }
    false
}

/// The view marked `windowControl` pressing `(x, y)` (root coordinates)
/// presses, and its button: the nearest view that sets it, unless a text
/// field or a hosted widget is nearer.
fn window_control(surface: &Surface, x: f32, y: f32) -> Option<(NshView, WindowControl)> {
    let hit = pick(&event_root(surface), x, y)?;
    if hit.native.is_some() {
        return None;
    }
    for view in chain(&hit.view) {
        let s = view.state();
        if let Some(control) = s.props.window_control {
            drop(s);
            return Some((view, control));
        }
        if s.kind == ViewKind::Input {
            return None;
        }
    }
    None
}

/// The edge pressing `(x, y)` (root coordinates) resizes the window by:
/// the nearest view that sets `windowResize`, unless a text field, a
/// hosted widget or a view with press or touch handlers is nearer.
fn window_resize(surface: &Surface, x: f32, y: f32) -> Option<ResizeEdge> {
    let hit = pick(&event_root(surface), x, y)?;
    if hit.native.is_some() {
        return None;
    }
    for view in chain(&hit.view) {
        let s = view.state();
        if let Some(edge) = s.props.window_resize {
            return Some(edge);
        }
        if s.kind == ViewKind::Input || has_press(s.events) || s.events.contains(EventKind::Touch) {
            return None;
        }
    }
    None
}

/// What is under a point.
struct Hit {
    /// The innermost view.
    view: NshView,
    /// The hosted native widget the point is on.
    native: Option<gtk::Widget>,
}

#[cfg(test)]
thread_local! {
    /// Picks made ([`pick`]), counted for the tests.
    static PICKS: Cell<usize> = const { Cell::new(0) };
}

/// The innermost view at `(x, y)` (root coordinates).
fn pick(root: &NshView, x: f32, y: f32) -> Option<Hit> {
    #[cfg(test)]
    PICKS.set(PICKS.get() + 1);
    pick_in(root, graphene::Point::new(x, y))
}

fn pick_in(view: &NshView, p: graphene::Point) -> Option<Hit> {
    if !takes_pointer(view.upcast_ref()) {
        return None;
    }
    let (pe, in_slop, children) = {
        let s = view.state();
        if s.style.hidden || s.props.pointer_events == PointerEvents::None {
            return None;
        }
        let clip = s.style.overflow_hidden
            || matches!(
                s.kind,
                ViewKind::Scroll | ViewKind::Image | ViewKind::Stack | ViewKind::Input
            );
        let at = point(Points(p.x()), Points(p.y()));
        let HitArea {
            in_slop, children, ..
        } = input::hit_area(
            at,
            s.frame.size,
            s.props.hit_slop,
            s.overflow,
            clip,
            laid_out(s.kind, s.id),
        )
        .clipped(s.style.clip_path(), at, s.frame.size);
        (s.props.pointer_events, in_slop, children)
    };
    let own = || (pe != PointerEvents::BoxNone && in_slop).then(|| hit(view, None));
    if !children {
        return own();
    }
    if pe != PointerEvents::BoxOnly {
        let mut child = view.last_child();
        while let Some(widget) = child {
            child = widget.prev_sibling();
            // A popup of an overlay shown beyond the window (`crate::popup`)
            // is a child of its root view but a surface of its own: its
            // overlay's view, not the popover, takes the press.
            if !takes_pointer(&widget) || widget.is::<gtk::Native>() {
                continue;
            }
            let Some(cp) = view.compute_point(&widget, &p) else {
                continue;
            };
            match widget.downcast_ref::<NshView>() {
                Some(child) => {
                    if let Some(hit) = pick_in(child, cp) {
                        return Some(hit);
                    }
                }
                // A hosted native widget.
                None => {
                    if let Some(native) =
                        widget.pick(cp.x() as f64, cp.y() as f64, gtk::PickFlags::DEFAULT)
                    {
                        return Some(hit(view, Some(native)));
                    }
                }
            }
        }
    }
    own()
}

/// Whether `widget` can be under the pointer: shown and targetable. A
/// widget GTK keeps but does not draw (`child-visible` off: a stack's
/// screens under its top, a page's header items it does not show, a hosted
/// widget with no size) is not: GTK's own picking skips it, and taking a
/// press on it would hand the press to a page that is not on screen (its
/// `windowDrag` swallowing a click meant for the field shown there).
fn takes_pointer(widget: &gtk::Widget) -> bool {
    widget.is_visible() && widget.is_child_visible() && widget.can_target()
}

fn hit(view: &NshView, native: Option<gtk::Widget>) -> Hit {
    Hit {
        view: view.clone(),
        native,
    }
}

/// The rectangles (`root`'s coordinates) a window whose `pointerEvents` is
/// `"box-none"` takes the pointer in, as [`pick_in`] decides it at each
/// point with the root `box-none`: each view that takes the pointer by its
/// box with its hit slop, and each hosted widget by its bounds, within the
/// areas the views around them let the pointer into. A transformed view
/// counts by its bounds and a `clipPath` by its box.
pub(crate) fn pointer_rects(root: &NshView) -> Vec<graphene::Rect> {
    let mut out = Vec::new();
    rects_in(root, root, None, &mut out);
    out
}

fn rects_in(
    view: &NshView,
    root: &NshView,
    mut limit: Option<graphene::Rect>,
    out: &mut Vec<graphene::Rect>,
) {
    if !takes_pointer(view.upcast_ref()) {
        return;
    }
    let Some(to_root) = view.compute_transform(root) else {
        return;
    };
    let mapped =
        |x: f32, y: f32, w: f32, h: f32| to_root.transform_bounds(&graphene::Rect::new(x, y, w, h));
    let bound = {
        let s = view.state();
        if s.style.hidden || s.props.pointer_events == PointerEvents::None {
            return;
        }
        let pe = s.props.pointer_events;
        let (w, h) = (s.frame.size.width.0, s.frame.size.height.0);
        let slop = s.props.hit_slop;
        let slopped = graphene::Rect::new(
            -slop.left.0,
            -slop.top.0,
            w + slop.left.0 + slop.right.0,
            h + slop.top.0 + slop.bottom.0,
        );
        // A `clipPath` bounds the view, its hit slop and what is in it.
        if let Some(clip) = s.style.clip_path() {
            let b = clip.bounds(s.frame.size);
            let b = mapped(b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0);
            match within(b, limit) {
                Some(l) => limit = Some(l),
                None => return,
            }
        }
        // The root is `box-none`.
        if view != root
            && pe != PointerEvents::BoxNone
            && let Some(r) = within(
                mapped(slopped.x(), slopped.y(), slopped.width(), slopped.height()),
                limit,
            )
        {
            out.push(r);
        }
        if pe == PointerEvents::BoxOnly {
            return;
        }
        // Where its children are looked into ([`input::hit_area`]).
        let clip = s.style.overflow_hidden
            || matches!(
                s.kind,
                ViewKind::Scroll | ViewKind::Image | ViewKind::Stack | ViewKind::Input
            );
        if clip {
            Some(mapped(0.0, 0.0, w, h))
        } else if laid_out(s.kind, s.id) {
            let around = match s.overflow {
                Some(o) => slopped.union(&graphene::Rect::new(
                    o.origin.x.0,
                    o.origin.y.0,
                    o.size.width.0,
                    o.size.height.0,
                )),
                None => slopped,
            };
            Some(mapped(
                around.x(),
                around.y(),
                around.width(),
                around.height(),
            ))
        } else {
            None
        }
    };
    let limit = match bound {
        None => limit,
        Some(bound) => match within(bound, limit) {
            Some(l) => Some(l),
            None => return,
        },
    };
    let mut child = view.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        match widget.downcast_ref::<NshView>() {
            Some(child) => rects_in(child, root, limit, out),
            // A hosted native widget; an overlay's popup is a surface of
            // its own, outside this window's input region.
            None => {
                if takes_pointer(&widget)
                    && !widget.is::<gtk::Native>()
                    && let Some(b) = widget.compute_bounds(root)
                    && let Some(r) = within(b, limit)
                {
                    out.push(r);
                }
            }
        }
    }
}

/// `r` within `limit` (`None`: no bound), if it is left with an area.
fn within(r: graphene::Rect, limit: Option<graphene::Rect>) -> Option<graphene::Rect> {
    let r = match limit {
        Some(l) => r.intersection(&l)?,
        None => r,
    };
    (r.width() > 0.0 && r.height() > 0.0).then_some(r)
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

/// The cursor is per widget: a text with pressable link spans shows the
/// pointer while the mouse at `(x, y)` (root coordinates) is on one, its
/// own cursor elsewhere. The link under it hears the mouse come and go
/// ([`hover_link`]). `view` is the innermost view under the mouse, as
/// [`hover`] picked it.
fn link_cursor(surface: &Surface, view: Option<&NshView>, x: f32, y: f32) {
    let Some(view) = view else {
        hover_link(surface, None, x, y);
        return;
    };
    // `None`: no text with links (its own cursor stays).
    let link = {
        let s = view.state();
        match &s.text {
            Some(text) if !text.text.links.is_empty() => {
                let (lx, ly) = local(surface, view, x, y);
                Some(crate::text::char_at(&s, lx, ly).and_then(|i| text.text.link_at(i).copied()))
            }
            _ => None,
        }
    };
    let Some(link) = link else {
        hover_link(surface, None, x, y);
        return;
    };
    set_cursor(view, link.is_some_and(|l| has_press(l.events)));
    hover_link(surface, link.map(|l| (view.clone(), l)), x, y);
}

/// The mouse at `(x, y)` (root coordinates) is over `link` of a text view
/// (none: no link): a link listening hears `onMouseEnter` when the mouse
/// comes over its characters and `onMouseLeave` when it leaves them, as a
/// view does (the core shows a link's hint, its URL, by them).
fn hover_link(surface: &Surface, link: Option<(NshView, nsh_core::TextLink)>, x: f32, y: f32) {
    let input = &surface.input;
    let same = input.link_hovered.borrow().as_ref().map(|(_, l)| l.node)
        == link.as_ref().map(|(_, l)| l.node);
    let state = input.last_state.get().unwrap_or(gdk::ModifierType::empty());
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
            let (lx, ly) = local(surface, &view, x, y);
            let event = nsh_core::MouseEvent::new(
                point(Points(lx), Points(ly)),
                point(Points(x), Points(y)),
                modifiers(state),
                pressed_button(surface, state),
            );
            surface.event(l.node, kind, EventPayload::Mouse(with_pen(event)));
        }
    }
}

/// A point in root coordinates in `view`'s.
fn local(surface: &Surface, view: &NshView, x: f32, y: f32) -> (f32, f32) {
    event_root(surface)
        .compute_point(view, &graphene::Point::new(x, y))
        .map_or((x, y), |p| (p.x(), p.y()))
}

fn gesture_values(surface: &Surface, view: &NshView, id: NodeId) -> GestureValues {
    surface
        .input
        .gestures
        .borrow()
        .get(&id)
        .filter(|(weak, _)| weak.upgrade().as_ref() == Some(view))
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

fn down(surface: &Rc<Surface>, key: Key, x: f32, y: f32, time: f64, modifiers: gdk::ModifierType) {
    // A release we never saw (the window lost the grab).
    if let Some(stale) = take(surface, key) {
        finish(surface, stale, true);
    }
    let Some(hit) = pick(&event_root(surface), x, y) else {
        return;
    };
    let input = &surface.input;
    if input.pointers.borrow().is_empty() {
        input.js_block.set(false);
    }
    let touch = key != Key::Mouse;
    let native = hit.native.is_some();
    let views = chain(&hit.view);
    // The mouse drags an indicator as a scroll bar: its thumb follows the
    // pointer, where a drag on the content moves the content with it.
    let thumb = (!touch && !native)
        .then(|| {
            views.iter().find(|v| {
                let (lx, ly) = local(surface, v, x, y);
                crate::scroll::grabs_thumb(v, lx, ly)
            })
        })
        .flatten();
    if let Some(view) = thumb {
        surface.control(|c| c.press_on_native(hit.view.id(), point(Points(x), Points(y))));
        let id = input.next_id.get();
        input.next_id.set(id.wrapping_add(1));
        let mut p = Pointer {
            key,
            id,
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
            candidates: Vec::new(),
            gate: None,
            pinch: None,
            pressed: Vec::new(),
            mode: Mode::Thumb(view.clone(), (x, y)),
            moved: false,
            modifiers: self::modifiers(modifiers),
        };
        p.velocity.add(time, point(Points(x), Points(y)));
        crate::scroll::thumb_begin(surface, view);
        put(surface, p);
        return;
    }
    // A press clears a selection anywhere else, except on a control, which
    // may act on it; the mouse selects in the selectable view it presses in
    // (`selectable_view.rs`).
    let keeps = !native && keeps_selection(&hit.view, local(surface, &hit.view, x, y));
    let area = crate::selectable_view::pressed(surface, &hit.view, !touch, native, keeps);
    // Mouse drags over selectable text or in a selectable view select it
    // (`text.rs`) rather than pan.
    let selects =
        area.is_some() || (!touch && !native && crate::text::selectable(&hit.view.state()));
    // A press outside a field ends its editing, as on the other desktops:
    // a list's keys then reach the list, not the field. A press that starts
    // a text selection keeps the field (Ctrl+C copies around a composer).
    if !native
        && !selects
        && !views.iter().any(|v| {
            let state = v.state();
            state.kind == ViewKind::Input || state.props.focusable == Some(false)
        })
    {
        crate::text_input::blur_in(event_root(surface).upcast_ref());
    } else if !native {
        crate::text_input::flush_in(event_root(surface).upcast_ref());
        // A press in an input's padding or border misses its hosted GTK
        // editor (`native` is false); focus the editor so clicking anywhere
        // inside the field's box edits it, as on the other desktops.
        if hit.view.state().kind == ViewKind::Input {
            let focusable = {
                let state = hit.view.state();
                !state.props.accessibility.state.disabled && state.props.focusable != Some(false)
            };
            if focusable && hit.view.is_sensitive() {
                crate::text_input::focus(&hit.view);
            }
        }
    }
    // The gate follows the first pointer only, as on the other platforms.
    let first = input.pointers.borrow().is_empty();
    // Where the pointer is from the edges of the root it is measured in.
    let root_size = event_root(surface).state().frame.size;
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
        .find(|v| pinch.as_ref() == Some(*v) || crate::scroll::pinches(v))
        .cloned();
    // A text field takes its own clicks, and GTK still gets them; the
    // `Input` itself hears them as a press, after the focus GTK gives it
    // (a combobox opens its list), but no view around it does.
    let input_view = hit.view.state().kind == ViewKind::Input;
    let press = if native && !input_view {
        None
    } else {
        // A press that finds no view still counts for the mouse.
        let mouse_clicks = (!touch).then(|| click_count(input, x, y, time));
        let pressable = if input_view {
            std::slice::from_ref(&hit.view)
        } else {
            &views[..]
        };
        find_press(surface, &hit.view, pressable, x, y).map(|p| {
            let clicks = mouse_clicks.unwrap_or_else(|| {
                let start = point(Points(x), Points(y));
                let mut taps = input.taps.borrow_mut();
                taps.press(p.node, start, time, double_click_time())
            });
            p.clicked(self::modifiers(modifiers), clicks)
        })
    };
    if touch && press.is_none() {
        input.taps.take();
    }
    if let Some(area) = &area {
        // Over a press target in the area a drag selects only once the
        // press is over.
        let over_press = press
            .as_ref()
            .is_some_and(|p| p.view == *area || p.view.is_ancestor(area));
        crate::selectable_view::begin(surface, area, (x, y), time, modifiers, over_press);
    }
    let id = input.next_id.get();
    input.next_id.set(id.wrapping_add(1));
    let mut p = Pointer {
        key,
        id,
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
        candidates,
        gate,
        pinch,
        pressed,
        mode: Mode::Idle,
        moved: false,
        modifiers: self::modifiers(modifiers),
    };
    p.velocity.add(time, point(Points(x), Points(y)));
    if p.reporting {
        report(surface, TouchPhase::Start, &p, None);
    }
    for v in &p.pressed {
        set_state(surface, v, PRESSED, true);
    }
    if touch && start_two_finger(surface, &mut p) {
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
                press_in(surface, press, (p.x, p.y));
                press.long = true;
                press_event(surface, press, EventKind::LongPress, (p.x, p.y));
            });
        }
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
    let moved = std::mem::replace(&mut p.moved, true);
    if key == Key::Mouse && crate::selectable_view::dragged(surface, x, y) {
        cancel_press(surface, &mut p);
        release_pressed(surface, &mut p);
    }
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
                p.mode = Mode::Scroll(view, (x, y));
            }
            None => {}
        }
    }
    if matches!(p.mode, Mode::Pan(_) | Mode::Scroll(..)) || distance > PRESS_SLOP.0 {
        cancel_press(surface, &mut p);
        release_pressed(surface, &mut p);
    }
    match &p.mode {
        Mode::Pan(view) => {
            let view = view.clone();
            pan_move(surface, &view, tx, ty);
        }
        Mode::Scroll(view, origin) => {
            crate::scroll::drag_move(surface, view, x - origin.0, y - origin.1);
        }
        Mode::Thumb(view, origin) => {
            crate::scroll::thumb_move(surface, view, x - origin.0, y - origin.1);
        }
        _ => {}
    }
    put(surface, p);
}

fn up(surface: &Rc<Surface>, key: Key, x: f32, y: f32, time: f64, cancelled: bool) {
    let Some(mut p) = take(surface, key) else {
        return;
    };
    p.x = x;
    p.y = y;
    p.time = time;
    p.velocity.add(time, point(Points(x), Points(y)));
    finish(surface, p, cancelled);
}

/// The pointer lifted (or was cancelled): ends what it did.
fn finish(surface: &Rc<Surface>, mut p: Pointer, cancelled: bool) {
    if p.reporting {
        let phase = if cancelled {
            TouchPhase::Cancel
        } else {
            TouchPhase::End
        };
        report(surface, phase, &p, None);
    }
    release_pressed(surface, &mut p);
    if p.key == Key::Mouse {
        crate::selectable_view::released(surface);
    }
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
        Mode::Thumb(view, _) => {
            crate::scroll::thumb_end(surface, &view);
            // The next move shows the arrow again if still on the thumb.
            for v in surface.input.thumb_arrow.borrow_mut().drain(..) {
                update_cursor(&v);
            }
        }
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
                    let inside = can_release && released_inside(surface, &press.view, p.x, p.y);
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
}

/// Cancels every pointer (the grab broke).
fn cancel_all(surface: &Rc<Surface>) {
    surface.input.aux_clicks.borrow_mut().cancel_all();
    let pointers = std::mem::take(&mut *surface.input.pointers.borrow_mut());
    for p in pointers {
        // Each with the others gone: JS hears one cancel per finger.
        finish(surface, p, true);
    }
}

/// A pen's state at the latest pointer event: pressure (0 to 1), tilt
/// in degrees, whether its eraser end is used and its barrel button held;
/// `None` for a mouse.
#[derive(Clone, Copy)]
struct Pen {
    pressure: f32,
    tilt: (f32, f32),
    eraser: bool,
    barrel: bool,
}

thread_local! {
    static PEN: std::cell::Cell<Option<Pen>> = const { std::cell::Cell::new(None) };
}

/// Keeps the pen state of `event`, when it is a mouse event: a tablet's
/// pen drives the pointer, and its events carry the tool and its axes.
fn pen_sample(event: &gdk::Event) {
    use gdk::EventType as T;
    if !matches!(
        event.event_type(),
        T::ButtonPress | T::ButtonRelease | T::MotionNotify
    ) {
        return;
    }
    let pen = event
        .device_tool()
        .filter(|tool| {
            matches!(
                tool.tool_type(),
                gdk::DeviceToolType::Pen
                    | gdk::DeviceToolType::Eraser
                    | gdk::DeviceToolType::Pencil
                    | gdk::DeviceToolType::Brush
            )
        })
        .map(|tool| {
            let axis = |a| event.axis(a).unwrap_or(0.0) as f32;
            Pen {
                eraser: tool.tool_type() == gdk::DeviceToolType::Eraser,
                // A stylus reports its side buttons as buttons 2 and 3.
                barrel: event
                    .modifier_state()
                    .intersects(gdk::ModifierType::BUTTON2_MASK | gdk::ModifierType::BUTTON3_MASK),
                pressure: event
                    .axis(gdk::AxisUse::Pressure)
                    .map_or(0.5, |v| v.clamp(0.0, 1.0) as f32),
                // GDK's tilt runs -1 to 1.
                tilt: (
                    axis(gdk::AxisUse::Xtilt) * 90.0,
                    axis(gdk::AxisUse::Ytilt) * 90.0,
                ),
            }
        });
    PEN.set(pen);
}

/// `event` with the pen's state, when a pen sent the latest mouse event.
fn with_pen(event: nsh_core::MouseEvent) -> nsh_core::MouseEvent {
    match PEN.get() {
        Some(pen) => event.with_pointer(
            nsh_core::PointerType::Pen,
            pen.pressure,
            pen.tilt.0,
            pen.tilt.1,
        ),
        None => event,
    }
}

/// Sends the touches of the reporting pointers, `changed` being the one
/// that `phase` is about (it is not in the list while it is handled), and
/// the view whose pan activation fired with it.
fn report(surface: &Surface, phase: TouchPhase, changed: &Pointer, activated: Option<NodeId>) {
    let pen = PEN.get();
    let points = {
        let pointers = surface.input.pointers.borrow();
        pointers
            .iter()
            .chain(std::iter::once(changed))
            .filter(|p| p.reporting)
            .map(|p| {
                let is_changed = std::ptr::eq(p, changed);
                let (lx, ly) = local(surface, &p.target, p.x, p.y);
                TouchPoint {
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
                    pointer_type: match (p.key == Key::Mouse, pen) {
                        (true, Some(_)) => nsh_core::PointerType::Pen,
                        (true, None) => nsh_core::PointerType::Mouse,
                        (false, _) => nsh_core::PointerType::Touch,
                    },
                    pressure: match pen.filter(|_| p.key == Key::Mouse) {
                        Some(pen)
                            if !(is_changed
                                && matches!(phase, TouchPhase::End | TouchPhase::Cancel)) =>
                        {
                            pen.pressure
                        }
                        _ => TouchPoint::default_pressure(phase, is_changed),
                    },
                    tilt_x: pen
                        .filter(|_| p.key == Key::Mouse)
                        .map_or(0.0, |pen| pen.tilt.0),
                    tilt_y: pen
                        .filter(|_| p.key == Key::Mouse)
                        .map_or(0.0, |pen| pen.tilt.1),
                    coalesced: Vec::new(),
                    eraser: pen
                        .filter(|_| p.key == Key::Mouse)
                        .is_some_and(|pen| pen.eraser),
                    barrel: pen
                        .filter(|_| p.key == Key::Mouse)
                        .is_some_and(|pen| pen.barrel),
                }
            })
            .collect()
    };
    let event = TouchEvent {
        phase,
        timestamp: changed.time,
        points,
        modifiers: changed.modifiers,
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
    glib::timeout_add_local_once(Duration::from_millis(ms), move || {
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

/// [`keeps_selection`] of a press at `(x, y)` in `root`'s coordinates, on
/// the view under it.
pub(crate) fn press_keeps_selection(root: &NshView, x: f32, y: f32) -> bool {
    pick(root, x, y).is_some_and(|hit| {
        let at = root.compute_point(&hit.view, &graphene::Point::new(x, y));
        hit.native.is_none() && at.is_some_and(|p| keeps_selection(&hit.view, (p.x(), p.y())))
    })
}

/// Whether a press at `(x, y)` (its coordinates) on `target` leaves the text
/// selected elsewhere selected: it is on a link or a control
/// ([`nsh_core::input::keeps_selection`]) and selects no text itself.
fn keeps_selection(target: &NshView, (x, y): (f32, f32)) -> bool {
    {
        let s = target.state();
        if crate::text::selectable(&s) || crate::selectable_view::area_of(target).is_some() {
            return false;
        }
        let link = s
            .text
            .as_ref()
            .filter(|text| !text.text.links.is_empty())
            .and_then(|text| text.text.link_at(crate::text::char_at(&s, x, y)?));
        if link.is_some_and(|l| has_press(l.events)) {
            return true;
        }
    }
    nsh_core::input::keeps_selection(chain(target).iter().map(|v| {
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
            let (lx, ly) = local(surface, target, x, y);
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
    let (location_x, location_y) = local(surface, &press.view, x, y);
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

/// The modifier keys of GDK's `state`.
pub(crate) fn modifiers(state: gdk::ModifierType) -> nsh_core::keymap::Modifiers {
    nsh_core::keymap::Modifiers {
        ctrl: state.contains(gdk::ModifierType::CONTROL_MASK),
        alt: state.contains(gdk::ModifierType::ALT_MASK),
        shift: state.contains(gdk::ModifierType::SHIFT_MASK),
        cmd: state.contains(gdk::ModifierType::SUPER_MASK),
        alt_graph: false,
    }
}

/// The system's double-click time (ms).
fn double_click_time() -> f64 {
    gtk::Settings::default().map_or(400, |s| s.gtk_double_click_time()) as f64
}

/// A mouse press's click count: 2 or 3 when it follows the last one
/// quickly and close by, as GTK counts double clicks.
fn click_count(input: &Input, x: f32, y: f32, time: f64) -> u32 {
    let interval = double_click_time();
    let distance = gtk::Settings::default().map_or(5, |s| s.gtk_double_click_distance()) as f32;
    let count = match input.click.get() {
        Some((t, cx, cy, n))
            if time - t >= 0.0
                && time - t <= interval
                && (x - cx).abs() <= distance
                && (y - cy).abs() <= distance =>
        {
            (n % 3) + 1
        }
        _ => 1,
    };
    input.click.set(Some((time, x, y, count)));
    count
}

/// Whether `view` is still eligible to complete a press at pointer release:
/// enabled, attached under the active event root, and neither itself nor any
/// ancestor hidden or blocking pointer events.
fn can_release_press(surface: &Surface, view: &NshView) -> bool {
    if view.state().props.accessibility.state.disabled {
        return false;
    }
    let root = event_root(surface);
    let mut at = Some(view.clone());
    while let Some(v) = at {
        if !takes_pointer(v.upcast_ref()) {
            return false;
        }
        let s = v.state();
        if s.style.hidden || s.props.pointer_events == PointerEvents::None {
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
fn released_inside(surface: &Surface, view: &NshView, x: f32, y: f32) -> bool {
    let (lx, ly) = local(surface, view, x, y);
    let s = view.state();
    input::released_inside(
        point(Points(lx), Points(ly)),
        s.frame.size,
        s.props.hit_slop,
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
    let zoom = crate::scroll::pinches(view);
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
        let (x, y) = local(surface, &t.view, t.at.0, t.at.1);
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
        let (x, y) = local(surface, &t.view, t.at.0, t.at.1);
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
        let mut touches = pointers.iter().filter(|o| o.touch);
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

/// `onPinch` for a touchpad pinch event at `(x, y)` (root coordinates):
/// the nearest view around the one under it that listens hears the pinch
/// from its start to its end ([`WheelLatch`]). Returns whether that view
/// takes it ([`input::wheel_listener`]: no view that pinches natively is
/// nearer, nor is it one), so nothing pinches natively.
fn pinch_event(surface: &Rc<Surface>, event: &gdk::TouchpadEvent, x: f32, y: f32) -> bool {
    let input = &surface.input;
    let (step, phase) = match event.gesture_phase() {
        gdk::TouchpadGesturePhase::Begin => {
            input.pinch_scale.set(1.0);
            (WheelStep::Begin, nsh_core::PinchPhase::Start)
        }
        gdk::TouchpadGesturePhase::Update => (WheelStep::Continue, nsh_core::PinchPhase::Move),
        _ => (WheelStep::End, nsh_core::PinchPhase::End),
    };
    let routed = input.pinch_listener.borrow_mut().route(
        step,
        true,
        false,
        |view| view.is_mapped() && view.state().events.contains(EventKind::Pinch),
        || {
            let hit = pick(&event_root(surface), x, y)?;
            input::wheel_listener(
                chain(&hit.view),
                |v| v.state().events.contains(EventKind::Pinch),
                |v| {
                    let (id, events) = {
                        let s = v.state();
                        (s.id, s.events)
                    };
                    transforms(&gesture_values(surface, v, id), events).0
                        || crate::scroll::pinches(v)
                },
            )
        },
    );
    let Some((view, takes)) = routed else {
        return false;
    };
    let delta = if phase == nsh_core::PinchPhase::Move {
        let scale = event.pinch_scale() as f32;
        let before = input.pinch_scale.get().max(0.01);
        input.pinch_scale.set(scale);
        scale / before - 1.0
    } else {
        0.0
    };
    let (location_x, location_y) = local(surface, &view, x, y);
    let pinch = nsh_core::PinchEvent::new(
        point(Points(location_x), Points(location_y)),
        point(Points(x), Points(y)),
        nsh_core::geometry::Percentage(delta),
        phase,
        modifiers(event.modifier_state()),
    );
    let id = view.state().id;
    surface.event(id, EventKind::Pinch, EventPayload::Pinch(pinch));
    takes
}

fn touchpad_pinch(surface: &Rc<Surface>, event: &gdk::TouchpadEvent, x: f32, y: f32) -> bool {
    if pinch_event(surface, event, x, y) {
        return true;
    }
    match event.gesture_phase() {
        gdk::TouchpadGesturePhase::Begin => {
            let Some(hit) = pick(&event_root(surface), x, y) else {
                return false;
            };
            let view = chain(&hit.view).into_iter().find(|v| {
                crate::scroll::pinches(v) || {
                    let s = v.state();
                    transforms(&gesture_values(surface, v, s.id), s.events) != (false, false)
                }
            });
            let Some(view) = view else { return false };
            let mut t = transform_view(surface, &view);
            t.at = (x, y);
            transform_begin(surface, &t);
            *surface.input.pinch.borrow_mut() = Some(t);
            true
        }
        gdk::TouchpadGesturePhase::Update => {
            let t = {
                let mut pinch = surface.input.pinch.borrow_mut();
                let Some(t) = pinch.as_mut() else {
                    return false;
                };
                t.scale = event.pinch_scale() as f32;
                t.degrees += event.pinch_angle_delta().to_degrees() as f32;
                t.at = (x, y);
                t.clone()
            };
            transform_move(surface, &t);
            true
        }
        _ => {
            let Some(t) = surface.input.pinch.borrow_mut().take() else {
                return false;
            };
            transform_end(surface, &t);
            true
        }
    }
}

/// A Ctrl + wheel step of `dy` notches (negative: zooms in) at `(x, y)`:
/// pinches the view under it that pinches, ending once the steps stop.
/// Returns whether a view took it.
fn wheel_zoom(surface: &Rc<Surface>, x: f32, y: f32, dy: f32) -> bool {
    let input = &surface.input;
    let generation = input.next_gen.get();
    input.next_gen.set(generation + 1);
    let current = input.zoom.borrow_mut().take();
    let mut t = match current {
        Some((t, _)) => t,
        None => {
            let Some(hit) = pick(&event_root(surface), x, y) else {
                return false;
            };
            let view = chain(&hit.view).into_iter().find(|v| {
                if crate::scroll::pinches(v) {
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
    t.scale *= input::zoom_factor(dy);
    t.at = (x, y);
    transform_move(surface, &t);
    *input.zoom.borrow_mut() = Some((t, generation));
    let weak = Rc::downgrade(surface);
    glib::timeout_add_local_once(Duration::from_millis(ZOOM_IDLE), move || {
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

// --- Hover --------------------------------------------------------------------------

/// The mouse moved to `(x, y)`: updates `HOVERED` and raises
/// `onMouseEnter` / `onMouseLeave` along the views under it, then the link
/// of a text under it ([`link_cursor`]). One pick serves them all and the
/// scroll views' thumbs: `hit`, when the event's handling already picked at
/// `(x, y)` ([`shields_page`]).
fn hover(surface: &Rc<Surface>, x: f32, y: f32, hit: Option<Hit>) {
    let input = &surface.input;
    let hit = hit.or_else(|| pick(&event_root(surface), x, y));
    let views = hit.as_ref().map(|hit| chain(&hit.view)).unwrap_or_default();
    // Reveal only the scroll thumb under the pointer, including in nested scroll views.
    for v in views.iter().filter(|v| v.kind() == ViewKind::Scroll) {
        let (lx, ly) = local(surface, v, x, y);
        crate::scroll::hovered(surface, v, lx, ly);
    }
    let on_thumb = hit.as_ref().is_some_and(|hit| hit.native.is_none())
        && views.iter().any(|v| {
            let (lx, ly) = local(surface, v, x, y);
            crate::scroll::grabs_thumb(v, lx, ly)
        });
    if !input.hover_tracked.borrow().is_empty() || !input.hovered.borrow().is_empty() {
        let views = views.into_iter().filter(hoverable).collect();
        set_hovered(surface, views, x, y);
    }
    // The same pick says which link of a text the mouse is over.
    link_cursor(surface, hit.as_ref().map(|hit| &hit.view), x, y);
    thumb_cursor(surface, hit.as_ref().map(|hit| &hit.view), on_thumb);
}

/// A scroll bar is the window's chrome, not the content's: over a thumb
/// the mouse would grab (`on_thumb`, a press there drags it) and while it
/// drags one, the arrow shows, not the I-beam of text under it (#6001).
/// GTK takes the cursor of the widget under the pointer (or the one a
/// press grabbed), so `view`, the one under it, shows the arrow until the
/// mouse leaves the thumb and no thumb is dragged.
fn thumb_cursor(surface: &Surface, view: Option<&NshView>, on_thumb: bool) {
    let dragging = surface
        .input
        .pointers
        .borrow()
        .iter()
        .any(|p| !p.touch && matches!(p.mode, Mode::Thumb(..)));
    let mut arrow = surface.input.thumb_arrow.borrow_mut();
    if on_thumb || dragging {
        if let Some(view) = view {
            if view.cursor().and_then(|c| c.name()).as_deref() != Some("default") {
                view.set_cursor_from_name(Some("default"));
            }
            if !arrow.contains(view) {
                arrow.push(view.clone());
            }
        }
        if !dragging {
            // Off the thumb's old widget the arrow goes with the mouse.
            let keep = view.cloned();
            for v in arrow.extract_if(.., |v| Some(&*v) != keep.as_ref()) {
                update_cursor(&v);
            }
        }
    } else {
        for v in arrow.drain(..) {
            update_cursor(&v);
        }
    }
}

/// The views under the mouse at `(x, y)` (root coordinates) are `views`
/// (innermost first): those it left hear so from the inside out, then
/// those it came over from the outside in, as with the DOM's
/// `pointerleave` / `pointerenter`.
fn set_hovered(surface: &Surface, views: Vec<NshView>, x: f32, y: f32) {
    let old = std::mem::replace(&mut *surface.input.hovered.borrow_mut(), views.clone());
    let (left, entered) = input::hover_changes(&old, &views);
    let state = surface
        .input
        .last_state
        .get()
        .unwrap_or(gdk::ModifierType::empty());
    for v in left {
        set_state(surface, v, HOVERED, false);
        mouse_event(surface, v, EventKind::MouseLeave, x, y, state);
    }
    for v in entered {
        set_state(surface, v, HOVERED, true);
        mouse_event(surface, v, EventKind::MouseEnter, x, y, state);
    }
}

/// Cancels a removed view's transform gesture without starting a zoom
/// spring on a removed scroll view, clamping any rubber-banded zoom back
/// within limits.
fn abort_removed_transform(surface: &Rc<Surface>, t: &Transform) {
    if t.zoom {
        crate::scroll::cancel_input(surface, &t.view);
    } else {
        transform_end(surface, t);
    }
}

/// `view` is removed or deleted: it and the views inside it leave the hover
/// without an `onMouseLeave`, its gesture and pointer captures end, and the
/// keyboard focus leaves at once (a removal animation keeps them in the
/// tree), as a removed DOM element does. A removed view can outlive its
/// component (a JS cycle through its ref), whose handlers must not run.
pub(crate) fn removed(surface: &Rc<Surface>, view: &NshView) {
    crate::navigation::drop_focus(view);
    let input = &surface.input;
    let inside = |v: &NshView| v == view || v.is_ancestor(view);
    input.aux_clicks.borrow_mut().cancel_removed(inside);
    // A removed scroll view does not keep a drag, a pinch or a wheel: end
    // them without release actions and clamp rubber-banded zoom and offset
    // back within limits.
    let two = {
        let mut two = input.two.borrow_mut();
        if two.as_ref().is_some_and(|t| inside(&t.transform.view)) {
            two.take()
        } else {
            None
        }
    };
    if let Some(two) = two {
        for p in input.pointers.borrow_mut().iter_mut() {
            if two.keys.contains(&p.key) {
                p.mode = Mode::Free;
            }
        }
        abort_removed_transform(surface, &two.transform);
    }
    let pinch = {
        let mut pinch = input.pinch.borrow_mut();
        if pinch.as_ref().is_some_and(|t| inside(&t.view)) {
            pinch.take()
        } else {
            None
        }
    };
    if let Some(t) = pinch {
        abort_removed_transform(surface, &t);
    }
    let zoom = {
        let mut zoom = input.zoom.borrow_mut();
        if zoom.as_ref().is_some_and(|(t, _)| inside(&t.view)) {
            zoom.take()
        } else {
            None
        }
    };
    if let Some((t, _)) = zoom {
        abort_removed_transform(surface, &t);
    }
    let wheel = {
        let mut wheel = input.wheel.borrow_mut();
        if wheel.as_ref().is_some_and(|w| inside(&w.view)) {
            wheel.take()
        } else {
            None
        }
    };
    if let Some(w) = wheel {
        crate::scroll::cancel_input(surface, &w.view);
        // One that stays shown ends its scroll as when the fingers lift.
        match w.cross.joined() {
            Some(across) if inside(across) => crate::scroll::cancel_input(surface, across),
            Some(across) => crate::scroll::wheel_end(surface, across, 0.0, 0.0),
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
    if input.pinch_listener.borrow().taker().is_some_and(inside) {
        input.pinch_listener.borrow_mut().clear();
    }
    let keys: Vec<Key> = input
        .pointers
        .borrow()
        .iter()
        .filter(|p| match &p.mode {
            Mode::Scroll(v, _) | Mode::Thumb(v, _) => inside(v),
            _ => false,
        })
        .map(|p| p.key)
        .collect();
    for key in keys {
        let Some(mut p) = take(surface, key) else {
            continue;
        };
        if let Mode::Scroll(v, _) | Mode::Thumb(v, _) = &p.mode {
            crate::scroll::cancel_input(surface, v);
        }
        p.mode = Mode::Free;
        finish(surface, p, true);
    }
    for p in input.pointers.borrow_mut().iter_mut() {
        if p.pinch.as_ref().is_some_and(inside) {
            p.pinch = None;
        }
    }
    if input
        .link_hovered
        .borrow()
        .as_ref()
        .is_some_and(|(v, _)| inside(v))
    {
        input.link_hovered.borrow_mut().take();
    }
    if input.hovered.borrow().is_empty() {
        return;
    }
    let mut gone = Vec::new();
    input.hovered.borrow_mut().retain(|v| {
        if inside(v) {
            gone.push(v.clone());
            return false;
        }
        true
    });
    for v in &gone {
        set_state(surface, v, HOVERED, false);
    }
}

/// `onMouseMove` of the views under the mouse at `(x, y)` (root
/// coordinates) and the views they are inside, inside out, each with the
/// mouse in its own coordinates; `state` holds the modifiers and the
/// buttons down. Real mouse motion and modifier changes only: content
/// re-picking must not synthesize moves.
///
/// The hovered views are those views, as [`hover`] picked them at this
/// position just before (listening to `onMouseMove` makes a view
/// hoverable), so a move does not pick again.
fn mouse_moved(surface: &Surface, x: f32, y: f32, state: gdk::ModifierType) {
    if surface.input.mouse_tracked.borrow().is_empty() {
        return;
    }
    let hovered = surface.input.hovered.borrow().clone();
    for view in &hovered {
        mouse_event(surface, view, EventKind::MouseMove, x, y, state);
    }
}

/// `onMouseUp` of the views under the mouse at `(x, y)` (root coordinates)
/// and the views they are inside, inside out, each with the mouse in it and
/// the button that was released.
fn mouse_up(surface: &Surface, x: f32, y: f32, state: gdk::ModifierType, button: MouseButton) {
    let Some(hit) = pick(&event_root(surface), x, y) else {
        return;
    };
    for view in chain(&hit.view) {
        let id = {
            let s = view.state();
            if !s.events.contains(EventKind::MouseUp) {
                continue;
            }
            s.id
        };
        let (location_x, location_y) = local(surface, &view, x, y);
        let event = nsh_core::MouseEvent::released(
            point(Points(location_x), Points(location_y)),
            point(Points(x), Points(y)),
            modifiers(state),
            button,
        );
        surface.event(id, EventKind::MouseUp, EventPayload::Mouse(with_pen(event)));
    }
}

/// Cancels tracked non-primary mouse presses in `root` when its window loses
/// activation or hides.
pub(crate) fn window_deactivated(surface: &Surface, root: NodeId) {
    surface.input.aux_clicks.borrow_mut().cancel_surface(&root);
}

/// Cancels tracked presses of `button` in `root` when a bubble-phase gesture
/// claims navigation (such as button 8's `go_back`).
pub(crate) fn cancel_aux_surface_button(surface: &Surface, root: NodeId, button: AuxClickButton) {
    surface
        .input
        .aux_clicks
        .borrow_mut()
        .cancel_surface_button(&root, button);
}

fn aux_click_down(surface: &Surface, x: f32, y: f32, button: AuxClickButton) {
    let root = event_root(surface);
    let root_id = root.state().id;
    let Some(hit) = pick(&root, x, y).filter(|hit| hit.native.is_none()) else {
        surface
            .input
            .aux_clicks
            .borrow_mut()
            .cancel_button(&root_id, &0, button);
        return;
    };
    surface.input.aux_clicks.borrow_mut().press(
        root_id,
        0,
        button,
        point(Points(x), Points(y)),
        chain(&hit.view),
    );
}

fn aux_click_up(
    surface: &Surface,
    x: f32,
    y: f32,
    state: gdk::ModifierType,
    button: AuxClickButton,
) {
    let root = event_root(surface);
    let root_id = root.state().id;
    let release_chain = pick(&root, x, y)
        .filter(|hit| hit.native.is_none())
        .map(|hit| chain(&hit.view))
        .unwrap_or_default();
    let live = |view: &NshView| view == &root || view.is_ancestor(&root);
    let Some(release) = surface.input.aux_clicks.borrow_mut().release(
        &root_id,
        &0,
        button,
        point(Points(x), Points(y)),
        &release_chain,
        live,
        |view| view.state().events.contains(EventKind::AuxClick),
    ) else {
        return;
    };
    let target_id = release.target.state().id;
    let mods = modifiers(state);
    for view in release.listeners {
        if !live(&view) {
            continue;
        }
        let id = {
            let s = view.state();
            if !s.events.contains(EventKind::AuxClick) {
                continue;
            }
            s.id
        };
        let (location_x, location_y) = local(surface, &view, x, y);
        let event = AuxClickEvent::new(
            point(Points(location_x), Points(location_y)),
            point(Points(x), Points(y)),
            mods,
            button,
        )
        .with_press_target(release.sequence, target_id);
        surface.event(id, EventKind::AuxClick, EventPayload::AuxClick(event));
    }
}

/// A modifier key pressed or released while the mouse rests with no
/// button down: the views under it that listen hear `onMouseMove` again
/// where it is, with the modifiers as they are now (an editor underlines
/// a definition while Control is held), as they would on the next move.
fn modifiers_changed(surface: &Surface, event: &gdk::Event, pressed: bool) {
    let Some(key) = event.downcast_ref::<gdk::KeyEvent>() else {
        return;
    };
    let mask = match key.keyval() {
        gdk::Key::Control_L | gdk::Key::Control_R => gdk::ModifierType::CONTROL_MASK,
        gdk::Key::Shift_L | gdk::Key::Shift_R => gdk::ModifierType::SHIFT_MASK,
        gdk::Key::Alt_L | gdk::Key::Alt_R | gdk::Key::Meta_L | gdk::Key::Meta_R => {
            gdk::ModifierType::ALT_MASK
        }
        gdk::Key::Super_L | gdk::Key::Super_R => gdk::ModifierType::SUPER_MASK,
        _ => return,
    };
    // A key event's state is the one before it.
    let mut state = event.modifier_state();
    state.set(mask, pressed);
    surface.input.last_state.set(Some(state));
    let Some((x, y)) = surface.input.last.get() else {
        return;
    };
    if pressed_button(surface, state).is_none() {
        mouse_moved(surface, x, y, state);
    }
}

/// `kind` (`onMouseEnter`, `onMouseMove`, `onMouseLeave`) of `view`, if
/// it listens, with the mouse at `(x, y)` (root coordinates) and `state`
/// holding the modifiers and the buttons down.
fn mouse_event(
    surface: &Surface,
    view: &NshView,
    kind: EventKind,
    x: f32,
    y: f32,
    state: gdk::ModifierType,
) {
    let (id, listens) = {
        let s = view.state();
        (s.id, s.events.contains(kind))
    };
    if !listens {
        return;
    }
    let (location_x, location_y) = local(surface, view, x, y);
    let event = nsh_core::MouseEvent::new(
        point(Points(location_x), Points(location_y)),
        point(Points(x), Points(y)),
        modifiers(state),
        pressed_button(surface, state),
    );
    surface.event(id, kind, EventPayload::Mouse(with_pen(event)));
}

/// The mouse button held down: the one `state` holds (GDK's button masks),
/// else the one the backend recorded (a press GDK sent, whose button may
/// have no mask, as the side buttons; or a simulated press, whose drags
/// carry no state).
fn pressed_button(surface: &Surface, state: gdk::ModifierType) -> Option<MouseButton> {
    held_button(state).or(surface.input.button.get())
}

/// The mouse button GDK's button masks in `state` say is down.
fn held_button(state: gdk::ModifierType) -> Option<MouseButton> {
    [MouseButton::Left, MouseButton::Right, MouseButton::Middle]
        .into_iter()
        .find(|&button| state.contains(button_mask(button)))
}

/// GDK's mouse button `button`: 1 left, 2 middle, 3 right, 8 back and 9
/// forward (4 to 7 are wheel steps on X11).
fn mouse_button(button: u32) -> Option<MouseButton> {
    Some(match button {
        gdk::BUTTON_PRIMARY => MouseButton::Left,
        gdk::BUTTON_MIDDLE => MouseButton::Middle,
        gdk::BUTTON_SECONDARY => MouseButton::Right,
        8 => MouseButton::Back,
        9 => MouseButton::Forward,
        _ => return None,
    })
}

/// GDK's non-primary mouse button `button` for `onAuxClick`: 2 middle,
/// 3 right, 8 back, 9 forward and 10+ `Other(button)` (1 is left; 4 to 7 are
/// wheel steps on X11 and must be ignored).
fn aux_button(button: u32) -> Option<AuxClickButton> {
    Some(match button {
        gdk::BUTTON_MIDDLE => AuxClickButton::Middle,
        gdk::BUTTON_SECONDARY => AuxClickButton::Right,
        8 => AuxClickButton::Back,
        9 => AuxClickButton::Forward,
        n if n >= 10 => AuxClickButton::Other(n),
        _ => return None,
    })
}

/// The mask of `button` in GDK's modifier state (none for the side
/// buttons).
fn button_mask(button: MouseButton) -> gdk::ModifierType {
    match button {
        MouseButton::Left => gdk::ModifierType::BUTTON1_MASK,
        MouseButton::Middle => gdk::ModifierType::BUTTON2_MASK,
        MouseButton::Right => gdk::ModifierType::BUTTON3_MASK,
        MouseButton::Back | MouseButton::Forward => gdk::ModifierType::empty(),
    }
}

/// Records the mouse button a press leaves down, and forgets it at its
/// release; the state the mouse events of views the pointer comes over or
/// leaves before it moves again report holds it from now on (a button
/// event's state is the one before it).
fn record_button(surface: &Surface, event: &gdk::Event) {
    use gdk::EventType as T;
    let ty = event.event_type();
    if !matches!(ty, T::ButtonPress | T::ButtonRelease) {
        return;
    }
    let Some(button) = event
        .downcast_ref::<gdk::ButtonEvent>()
        .and_then(|b| mouse_button(b.button()))
    else {
        return;
    };
    let input = &surface.input;
    let pressed = ty == T::ButtonPress;
    let mut state = event.modifier_state();
    state.set(button_mask(button), pressed);
    input.last_state.set(Some(state));
    if pressed {
        input.button.set(Some(button));
    } else if input.button.get() == Some(button) {
        input.button.set(None);
    }
}

/// Forgets the mouse buttons held (the window lost the grab, or a
/// simulated press ended).
fn release_buttons(surface: &Surface) {
    let input = &surface.input;
    input.button.set(None);
    if let Some(mut state) = input.last_state.get() {
        let buttons = gdk::ModifierType::BUTTON1_MASK
            | gdk::ModifierType::BUTTON2_MASK
            | gdk::ModifierType::BUTTON3_MASK;
        state.set(buttons, false);
        input.last_state.set(Some(state));
    }
}

// --- Wheel and touchpad scrolling ---------------------------------------------------

/// Whether hosted widget `widget` (or one around it inside its view)
/// scrolls by itself.
fn scrolls_itself(widget: &gtk::Widget) -> bool {
    let mut current = Some(widget.clone());
    while let Some(w) = current {
        if w.is::<NshView>() {
            return false;
        }
        let ty = w.type_();
        if ty.name().contains("WebView") {
            // A page with `scrollable: false` leaves wheels to the
            // scroll views around it.
            return !w.has_css_class(crate::native::UNSCROLLABLE);
        }
        if ty.is_a(gtk::Scrollable::static_type()) || ty.is_a(gtk::ScrolledWindow::static_type()) {
            return true;
        }
        current = w.parent();
    }
    false
}

/// The innermost scroll view at `(x, y)` that can move by `(dx, dy)`
/// (nested views fall through to outer ones at their edges; `None` too
/// when a hosted widget there scrolls itself). Scroll views along the
/// wheel's axis take it: a vertical wheel over a carousel scrolls the page
/// around it, as in browsers; horizontal views take vertical wheels only
/// where nothing around scrolls vertically.
fn scroll_target(surface: &Surface, x: f32, y: f32, dx: f32, dy: f32) -> Option<NshView> {
    let hit = pick(&event_root(surface), x, y)?;
    if hit.view.kind() == ViewKind::PluginSurface || hit.native.as_ref().is_some_and(scrolls_itself)
    {
        return None;
    }
    input::scroll_target(
        chain(&hit.view),
        Points(dx),
        Points(dy),
        |v| v.state().scroll.as_ref().map(|s| s.horizontal),
        |v| v.kind() == ViewKind::Scroll && crate::scroll::can_scroll(v, dx, dy),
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
    let hit = pick(&event_root(surface), x, y)?;
    if hit.view.kind() == ViewKind::PluginSurface || hit.native.as_ref().is_some_and(scrolls_itself)
    {
        return None;
    }
    let (views, delta) = (chain(&hit.view), point(Points(dx), Points(dy)));
    let axis = |v: &NshView| v.state().scroll.as_ref().map(|s| s.horizontal);
    let takes = |v: &NshView| takes_delta(v, delta);
    let target = input::scroll_target(
        views.clone(),
        delta.x,
        delta.y,
        axis,
        takes,
        crate::scroll::listens_to_scroll_intent,
    );
    input::touchpad_target(views, target, delta, axis, takes_delta, pans_freely)
}

/// Whether scroll view `view` can move by `delta`.
fn takes_delta(view: &NshView, delta: Point<Points>) -> bool {
    view.kind() == ViewKind::Scroll && crate::scroll::can_scroll(view, delta.x.0, delta.y.0)
}

/// Points one wheel notch scrolls a view `extent` points long, as
/// GtkScrolledWindow does.
fn notch(extent: f32) -> f32 {
    extent.max(1.0).powf(2.0 / 3.0)
}

/// A scroll event at `(x, y)`; returns whether a scroll view took it.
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
            let horizontal = dx.abs() > dy.abs();
            let latched = match &*input.latch.borrow() {
                Some((view, h, last))
                    if latch_holds(*h, *last, horizontal, time) && view.is_mapped() =>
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
            let (dx, dy) = if notches {
                // A notch is a line, GtkScrolledWindow's length for the
                // view; a `smoothWheel` or `wheelMomentum` view glides it, and
                // `wheelLineHeight` sets its own.
                let line = {
                    let s = view.state();
                    point(
                        Points(notch(s.frame.size.width.0)),
                        Points(notch(s.frame.size.height.0)),
                    )
                };
                let turned = Notches::new(dx.abs().max(dy.abs()), time);
                let (dx, dy) = (dx * line.x.0, dy * line.y.0);
                match crate::scroll::wheel_notch(surface, &view, dx, dy, line, turned) {
                    Some(d) => d,
                    None => return true,
                }
            } else {
                (dx, dy)
            };
            // Without a begin, the scroll module takes it as a mouse wheel:
            // it settles (and snaps) by itself once the notches stop.
            crate::scroll::wheel(surface, &view, dx, dy);
            true
        }
        WheelInput::Touchpad => {
            if dx == 0.0 && dy == 0.0 {
                return input.wheel.borrow().is_some();
            }
            // After a hold the scroll goes where it points: the held view
            // keeps it only if it scrolls that way.
            let held = match &*input.wheel.borrow() {
                Some(w) if w.held => Some(w.view.clone()),
                _ => None,
            };
            if let Some(held) = held {
                match touchpad_target(surface, x, y, dx, dy) {
                    Some((view, cross)) if view == held => {
                        *input.wheel.borrow_mut() = Some(new_wheel(held, cross, time));
                    }
                    _ => {
                        input.wheel.borrow_mut().take();
                        crate::scroll::wheel_end(surface, &held, 0.0, 0.0);
                    }
                }
            }
            if input.wheel.borrow().is_none() {
                let Some((view, cross)) = touchpad_target(surface, x, y, dx, dy) else {
                    return false;
                };
                *input.wheel.borrow_mut() = Some(new_wheel(view.clone(), cross, time));
                crate::scroll::wheel_begin(surface, &view);
            }
            let (view, step) = {
                let mut wheel = input.wheel.borrow_mut();
                let Some(w) = wheel.as_mut() else {
                    return false;
                };
                let step = w.cross.step(point(Points(dx), Points(dy)), takes_delta);
                let across = step.across.as_ref().map_or(Point::default(), |(_, by)| *by);
                w.total.0 += step.own.x.0 + across.x.0;
                w.total.1 += step.own.y.0 + across.y.0;
                w.velocity
                    .add(time, point(Points(w.total.0), Points(w.total.1)));
                w.moved = time;
                (w.view.clone(), step)
            };
            if step.own != Point::default() {
                crate::scroll::wheel(surface, &view, step.own.x.0, step.own.y.0);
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
            let (vx, vy) = release_velocity(&w.velocity, w.moved, time);
            let (own, by) = w.cross.split(point(Points(vx), Points(vy)));
            crate::scroll::wheel_end(surface, &w.view, own.x.0, own.y.0);
            if let Some(across) = w.cross.joined() {
                crate::scroll::wheel_end(surface, across, by.x.0, by.y.0);
            }
            true
        }
    }
}

/// Fingers resting this long (ms) before they lift end the scroll without
/// a glide.
const FLING_PAUSE: f64 = 50.0;

/// The speed the fingers had when they lifted at `time`. The stop event
/// marks the end of the gesture, not a sample of its motion: counting the
/// few ms between the last move and the lift as part of the flick would
/// underestimate it (#2326).
fn release_velocity(velocity: &VelocityTracker, moved: f64, time: f64) -> (f32, f32) {
    if time - moved > FLING_PAUSE {
        return (0.0, 0.0);
    }
    velocity.velocity()
}

fn new_wheel(view: NshView, cross: CrossScroll<NshView>, time: f64) -> Wheel {
    let mut velocity = VelocityTracker::default();
    velocity.add(time, point(Points(0.0), Points(0.0)));
    Wheel {
        view,
        cross,
        total: (0.0, 0.0),
        velocity,
        moved: time,
        held: false,
    }
}

/// Whether a touchpad scroll can move `view` together with one across it.
fn pans_freely(view: &NshView) -> bool {
    view.kind() == ViewKind::Scroll
        && view
            .state()
            .scroll
            .as_ref()
            .is_some_and(|s| s.behavior.pans_freely())
}

/// Fingers resting on the touchpad stop the glides under them, both of a
/// diagonal scroll; lifting them without scrolling ends that.
fn touchpad_hold(surface: &Rc<Surface>, phase: gdk::TouchpadGesturePhase, x: f32, y: f32) -> bool {
    let input = &surface.input;
    if phase == gdk::TouchpadGesturePhase::Begin {
        if input.wheel.borrow().is_some() {
            return false;
        }
        let Some(hit) = pick(&event_root(surface), x, y) else {
            return false;
        };
        let mut scrolls = chain(&hit.view)
            .into_iter()
            .filter(|v| v.kind() == ViewKind::Scroll);
        let Some(view) = scrolls.next() else {
            return false;
        };
        // The innermost is held; those around it (a table's rows around its
        // columns) may glide too.
        for around in scrolls.filter(pans_freely) {
            crate::scroll::catch(surface, &around);
        }
        let mut wheel = new_wheel(view.clone(), CrossScroll::default(), 0.0);
        wheel.held = true;
        *input.wheel.borrow_mut() = Some(wheel);
        crate::scroll::wheel_begin(surface, &view);
        return true;
    }
    let held = input.wheel.borrow().as_ref().is_some_and(|w| w.held);
    if !held {
        return false;
    }
    if let Some(w) = input.wheel.borrow_mut().take() {
        crate::scroll::wheel_end(surface, &w.view, 0.0, 0.0);
    }
    true
}

/// The closest file-drop listener under `x`, `y` in `root`, within its modal root.
pub(crate) fn file_drop_target_in(root: &NshView, x: f32, y: f32) -> Option<NshView> {
    let mut view = pick(root, x, y)?.view;
    loop {
        if view.state().events.contains(EventKind::FileDrop) {
            return Some(view);
        }
        if view.kind() == ViewKind::Modal || view.id() == root.id() || view.id() == ROOT_ID {
            return None;
        }
        view = view.parent_view()?;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn notch_deltas_take_high_resolution_fractions() {
        use gdk::ScrollDirection as D;
        // An eighth of a notch (value120 15) scrolls an eighth, not a notch.
        assert_eq!(super::notch_deltas(D::Down, (0.0, 0.125)), (0.0, 0.125));
        assert_eq!(super::notch_deltas(D::Up, (0.0, -0.125)), (0.0, -0.125));
        // GTK names value120 x > 0 Left; its delta keeps Wayland's sign.
        assert_eq!(super::notch_deltas(D::Left, (0.25, 0.0)), (0.25, 0.0));
        // A tilt and a turn in one frame keep both axes.
        assert_eq!(super::notch_deltas(D::Right, (0.25, 0.5)), (0.25, 0.5));
        // Events without deltas are a whole notch.
        assert_eq!(super::notch_deltas(D::Down, (0.0, 0.0)), (0.0, 1.0));
        assert_eq!(super::notch_deltas(D::Up, (0.0, 0.0)), (0.0, -1.0));
        assert_eq!(super::notch_deltas(D::Right, (0.0, 0.0)), (1.0, 0.0));
        assert_eq!(super::notch_deltas(D::Left, (0.0, 0.0)), (-1.0, 0.0));
    }

    #[test]
    fn a_cancelled_pan_reports_cancellation_with_its_final_values() {
        use super::*;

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

    #[test]
    fn later_gdk_times_count_on_from_the_last_across_the_wrap() {
        use super::{GdkTime, count_on};
        const WRAP: f64 = 4_294_967_296.0;
        let last = |raw, at, read| Some(GdkTime { raw, at, read });
        // The first time is placed near now.
        assert_eq!(count_on(None, 1000.0, 990), 990.0);
        // Later ones count on from it, past the wrap.
        assert_eq!(
            count_on(last(u32::MAX - 4, WRAP - 5.0, WRAP), WRAP + 12.0, 10),
            WRAP + 10.0
        );
        // One a little older than the last (a key behind a touch).
        assert_eq!(count_on(last(1000, 5000.0, 5001.0), 5002.0, 990), 4990.0);
        // 44 days on, the low bits look 5.7 days back: placed near now.
        let gap = 44.0 * 86_400_000.0;
        let now = 5000.0 + gap;
        assert_eq!(
            count_on(last(5000, 5000.0, 5000.0), now, now as u64 as u32),
            now
        );
    }

    #[test]
    fn gdk_event_times_keep_counting_past_their_wrap() {
        use super::unwrap_event_time;
        const WRAP: f64 = 4_294_967_296.0;
        // Before the wrap, the event's own milliseconds, a moment ago.
        assert_eq!(unwrap_event_time(1000.7, 990), 990.0);
        // A clock tick ahead of now is not weeks back.
        assert_eq!(unwrap_event_time(1000.0, 1002), 1002.0);
        // After 49.7 days the `u32` starts over; the time goes on.
        assert_eq!(unwrap_event_time(WRAP + 100.0, 50), WRAP + 50.0);
        // An event from just before the wrap, handled just after it.
        assert_eq!(unwrap_event_time(WRAP + 5.0, u32::MAX - 4), WRAP - 5.0);
    }

    #[test]
    fn release_velocity_ignores_the_stop() {
        use super::*;
        // A flick from #2326: (time ms, dy points), lifted at 85 ms.
        let moves = [
            (0.0, 6.33),
            (7.0, 8.96),
            (15.0, 11.42),
            (22.0, 13.88),
            (29.0, 16.34),
            (36.0, 17.57),
            (50.0, 36.73),
            (57.0, 18.10),
            (64.0, 17.22),
        ];
        let mut v = VelocityTracker::default();
        v.add(-7.0, point(Points(0.0), Points(0.0)));
        let mut total = 0.0;
        for (t, dy) in moves {
            total += dy;
            v.add(t, point(Points(0.0), Points(total)));
        }
        let (_, vy) = release_velocity(&v, 64.0, 85.0);
        // Moves only: 146.55 points over 71 ms; the stop's sample made it 1.58.
        assert!((vy / 1000.0 - 146.55 / 71.0).abs() < 0.01, "{vy}");
        assert_eq!(
            release_velocity(&v, 64.0, 64.0 + FLING_PAUSE + 1.0),
            (0.0, 0.0)
        );
    }

    use super::*;

    #[test]
    fn tests_ignore_the_real_pointer_only() {
        use gdk::EventType as T;
        for ty in [
            T::MotionNotify,
            T::ButtonPress,
            T::ButtonRelease,
            T::Scroll,
            T::TouchBegin,
            T::LeaveNotify,
        ] {
            assert!(real_pointer(ty), "{ty:?}");
        }
        // Keys and grabs still reach the app.
        for ty in [T::KeyPress, T::KeyRelease, T::GrabBroken, T::FocusChange] {
            assert!(!real_pointer(ty), "{ty:?}");
        }
    }

    #[test]
    fn input_edit_menu_items_follow_the_actions() {
        use nsh_core::EditAction as A;
        let names = |a: &[A]| {
            input_edit_menu_items(a)
                .into_iter()
                .map(|(_, a)| a)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(&[A::SelectAll, A::Paste, A::Copy, A::Cut]),
            [A::Cut, A::Copy, A::Paste, A::SelectAll]
        );
        assert_eq!(names(&[A::Copy, A::SelectAll]), [A::Copy, A::SelectAll]);
        assert!(names(&[]).is_empty());
    }

    #[test]
    fn edit_menu_items() {
        let actions = |m: &gio::Menu| {
            (0..m.n_items())
                .map(|i| {
                    m.item_attribute_value(i, "action", None)
                        .and_then(|v| v.get::<String>())
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            actions(&edit_menu_model(true)),
            ["clipboard.copy", "selection.select-all"]
        );
        // Nothing to copy: only Select All.
        assert_eq!(actions(&edit_menu_model(false)), ["selection.select-all"]);
    }

    #[test]
    fn a_scroll_bar_thumb_shows_the_arrow_over_text_content() {
        // #6001: content with an I-beam must not lend it to the thumb,
        // neither under the mouse nor while dragging it off the bar.
        use nsh_core::{MountItem, ROOT_ID, geometry::size};

        use crate::gtk_test::{apply, frame, run, surface, view};

        run(|| {
            let surface = surface();
            apply(
                &surface,
                &[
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
                        frame: frame(0.0, 0.0, 200.0, 200.0),
                    },
                    MountItem::ScrollContent {
                        id: 2,
                        size: size(Points(200.0), Points(1000.0)),
                    },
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
                        frame: frame(0.0, 0.0, 200.0, 1000.0),
                    },
                ],
            );
            surface.root.state_mut().frame = frame(0.0, 0.0, 200.0, 200.0);
            let scroll = view(&surface, 2);
            scroll.state_mut().scroll.as_mut().unwrap().indicator = true;
            let text = view(&surface, 4);
            text.state_mut().style.cursor = Cursor::Text;
            update_cursor(&text);
            let name = || text.cursor().and_then(|c| c.name()).map(|n| n.to_string());
            assert!(crate::scroll::grabs_thumb(&scroll, 197.0, 10.0));

            let none = gdk::ModifierType::empty();
            hover(&surface, 50.0, 10.0, None);
            assert_eq!(name().as_deref(), Some("text"));
            hover(&surface, 197.0, 10.0, None);
            assert_eq!(name().as_deref(), Some("default"));
            hover(&surface, 50.0, 10.0, None);
            assert_eq!(name().as_deref(), Some("text"));

            // Dragging the thumb off the bar keeps the arrow.
            hover(&surface, 197.0, 10.0, None);
            down(&surface, Key::Mouse, 197.0, 10.0, 0.0, none);
            assert!(matches!(
                surface.input.pointers.borrow()[0].mode,
                Mode::Thumb(..)
            ));
            hover(&surface, 50.0, 100.0, None);
            motion(&surface, Key::Mouse, 50.0, 100.0, 0.05);
            assert_eq!(name().as_deref(), Some("default"));
            up(&surface, Key::Mouse, 50.0, 100.0, 0.1, false);
            assert_eq!(name().as_deref(), Some("text"));
        });
    }

    #[test]
    fn cursors() {
        assert_eq!(cursor_name(Cursor::Auto), None);
        assert_eq!(cursor_name(Cursor::Default), Some("default"));
        assert_eq!(cursor_name(Cursor::Pointer), Some("pointer"));
        assert_eq!(cursor_name(Cursor::NotAllowed), Some("not-allowed"));
        assert_eq!(cursor_name(Cursor::NwseResize), Some("nwse-resize"));
        assert_eq!(cursor_name(Cursor::NeswResize), Some("nesw-resize"));
        assert_eq!(cursor_name(Cursor::VerticalText), Some("vertical-text"));
    }

    #[test]
    fn links_and_attachments_win_over_the_ibeam() {
        // Selectable text: the I-beam, the pointer over a pressable link.
        assert_eq!(
            choose_cursor(Cursor::Auto, false, true, || false),
            Some("text")
        );
        assert_eq!(
            choose_cursor(Cursor::Auto, true, true, || false),
            Some("pointer")
        );
        // The text's own cursor wins everywhere.
        assert_eq!(
            choose_cursor(Cursor::Help, true, true, || false),
            Some("help")
        );
        // A view inline in selectable text (a chip's placeholder, its
        // margins): the arrow, not its text's I-beam; its own cursor first.
        assert_eq!(
            choose_cursor(Cursor::Auto, false, false, || true),
            Some("default")
        );
        assert_eq!(
            choose_cursor(Cursor::Pointer, false, false, || true),
            Some("pointer")
        );
        // Elsewhere views inherit.
        assert_eq!(choose_cursor(Cursor::Auto, false, false, || false), None);
    }

    #[test]
    fn mouse_buttons() {
        assert_eq!(mouse_button(1), Some(MouseButton::Left));
        assert_eq!(mouse_button(2), Some(MouseButton::Middle));
        assert_eq!(mouse_button(3), Some(MouseButton::Right));
        // X11's wheel steps.
        assert_eq!(mouse_button(4), None);
        assert_eq!(mouse_button(7), None);
        assert_eq!(mouse_button(8), Some(MouseButton::Back));
        assert_eq!(mouse_button(9), Some(MouseButton::Forward));

        assert_eq!(aux_button(1), None);
        assert_eq!(aux_button(2), Some(AuxClickButton::Middle));
        assert_eq!(aux_button(3), Some(AuxClickButton::Right));
        for wheel in 4..=7 {
            assert_eq!(aux_button(wheel), None);
        }
        assert_eq!(aux_button(8), Some(AuxClickButton::Back));
        assert_eq!(aux_button(9), Some(AuxClickButton::Forward));
        assert_eq!(aux_button(10), Some(AuxClickButton::Other(10)));
        assert_eq!(aux_button(12), Some(AuxClickButton::Other(12)));
    }

    #[test]
    fn buttons_held_in_the_state() {
        type M = gdk::ModifierType;
        assert_eq!(held_button(M::empty()), None);
        assert_eq!(held_button(M::CONTROL_MASK), None);
        assert_eq!(
            held_button(M::BUTTON1_MASK | M::SHIFT_MASK),
            Some(MouseButton::Left)
        );
        assert_eq!(held_button(M::BUTTON2_MASK), Some(MouseButton::Middle));
        assert_eq!(held_button(M::BUTTON3_MASK), Some(MouseButton::Right));
        // The side buttons have no mask: the backend records them.
        assert_eq!(button_mask(MouseButton::Back), M::empty());
        assert_eq!(button_mask(MouseButton::Forward), M::empty());
        for button in [MouseButton::Left, MouseButton::Middle, MouseButton::Right] {
            assert_eq!(held_button(button_mask(button)), Some(button));
        }
    }

    #[test]
    fn a_removed_subtree_leaves_the_hover_without_a_word() {
        use nsh_core::MountItem;

        use crate::gtk_test::{apply, run, surface, view};

        run(|| {
            let surface = surface();
            let create = |id| MountItem::Create {
                id,
                kind: ViewKind::View,
            };
            let insert = |parent, child| MountItem::Insert {
                parent,
                child,
                before: None,
            };
            let track = |id| MountItem::TrackStates {
                id,
                states: HOVERED,
            };
            apply(
                &surface,
                &[
                    create(2),
                    create(4),
                    create(6),
                    track(2),
                    track(4),
                    track(6),
                    insert(ROOT_ID, 2),
                    insert(2, 4),
                    insert(4, 6),
                ],
            );
            let [outer, removed, inner] = [2, 4, 6].map(|id| view(&surface, id));
            set_hovered(
                &surface,
                vec![inner.clone(), removed.clone(), outer.clone()],
                0.0,
                0.0,
            );
            assert_ne!(inner.state().states & HOVERED, 0);
            // Kept alive (a JS cycle holds it): it and what it holds leave
            // the hover, their states cleared.
            apply(&surface, &[MountItem::Remove { id: 4 }]);
            assert_eq!(
                *surface.input.hovered.borrow(),
                std::slice::from_ref(&outer)
            );
            for v in [&removed, &inner] {
                assert_eq!(v.state().states & HOVERED, 0);
            }
            assert_ne!(outer.state().states & HOVERED, 0);
        });
    }

    #[test]
    fn resting_fingers_stop_both_glides_of_a_diagonal_scroll() {
        use nsh_core::{MountItem, geometry::size};

        use crate::gtk_test::{apply, frame, run, surface, view};

        run(|| {
            for rests in [false, true] {
                // Columns that scroll across rows that do.
                let surface = surface();
                for (id, parent, height) in [(2, ROOT_ID, 400.0), (4, 2, 9000.0)] {
                    apply(
                        &surface,
                        &[
                            MountItem::Create {
                                id,
                                kind: ViewKind::Scroll,
                            },
                            MountItem::Insert {
                                parent,
                                child: id,
                                before: None,
                            },
                            MountItem::Frame {
                                id,
                                frame: frame(0.0, 0.0, 300.0, height),
                            },
                            MountItem::ScrollContent {
                                id,
                                size: size(Points(9000.0), Points(9000.0)),
                            },
                        ],
                    );
                }
                let (rows, columns) = (view(&surface, 2), view(&surface, 4));
                columns.state_mut().scroll.as_mut().unwrap().horizontal = true;
                let input = |dx: f32, dy: f32, time: f64, step: WheelInput| {
                    wheel_input(&surface, 100.0, 100.0, dx, dy, time, step)
                };
                for i in 0..10 {
                    let time = 1000.0 + 10.0 * f64::from(i);
                    assert!(input(10.0, 12.0, time, WheelInput::Touchpad));
                }
                assert!(input(0.0, 0.0, 1092.0, WheelInput::Stop));
                if rests {
                    let begin = gdk::TouchpadGesturePhase::Begin;
                    assert!(touchpad_hold(&surface, begin, 100.0, 100.0));
                }
                let glides = [&rows, &columns].map(|v| crate::scroll::catch(&surface, v));
                assert_eq!(glides, [!rests; 2]);
            }
        });
    }

    /// A mouse move picks what is under it once: its hover, the scroll
    /// views' thumbs and the link of a text under it share the pick, and
    /// one the event's handling made already ([`shields_page`]) is not
    /// made again.
    #[test]
    fn a_mouse_move_picks_once() {
        use nsh_core::MountItem;

        use crate::gtk_test::{apply, frame, run, show, surface, view, wait_until};

        run(|| {
            let surface = surface();
            let mut items = Vec::new();
            // A view whose hover is tracked, and one beside it whose is not.
            for (id, at) in [(2, 0.0), (4, 100.0)] {
                items.push(MountItem::Create {
                    id,
                    kind: ViewKind::View,
                });
                items.push(MountItem::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                });
                items.push(MountItem::Frame {
                    id,
                    frame: frame(at, at, 100.0, 100.0),
                });
            }
            items.push(MountItem::TrackStates {
                id: 2,
                states: HOVERED,
            });
            apply(&surface, &items);
            let [tracked, other] = [2, 4].map(|id| view(&surface, id));
            let window = show(&surface);
            assert!(wait_until(|| [&tracked, &other]
                .iter()
                .all(|v| v.is_mapped() && v.width() > 0)));
            let before = PICKS.get();
            hover(&surface, 50.0, 50.0, None);
            let picked = PICKS.get() - before;
            let hovered = surface.input.hovered.borrow().clone();
            // Onto the other one, with what is there picked already.
            let hit = pick(&surface.root, 150.0, 150.0);
            let under = hit.as_ref().map(|hit| hit.view.clone());
            let before = PICKS.get();
            hover(&surface, 150.0, 150.0, hit);
            let picked_again = PICKS.get() - before;
            let left = surface.input.hovered.borrow().is_empty();
            window.destroy();
            assert_eq!(picked, 1, "one pick for the hover and the link");
            assert_eq!(hovered, vec![tracked]);
            assert_eq!(under, Some(other));
            assert_eq!(picked_again, 0, "a pick made already is not made again");
            assert!(left, "the mouse left the tracked view");
        });
    }

    #[test]
    fn wheel_notches_scale_with_the_view() {
        assert!((notch(1000.0) - 100.0).abs() < 0.01);
        assert_eq!(notch(0.0), 1.0);
    }

    #[test]
    fn a_zoomed_scroll_view_places_and_picks_its_children_scaled() {
        use nsh_core::{Command, MountItem, ScrollBehavior, Size};

        use super::*;
        use crate::gtk_test::{apply, frame, run, show, surface, view, wait_until};

        run(|| {
            let surface = surface();
            apply(
                &surface,
                &[
                    MountItem::Create {
                        id: 2,
                        kind: ViewKind::Scroll,
                    },
                    MountItem::Create {
                        id: 4,
                        kind: ViewKind::View,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                    MountItem::Insert {
                        parent: 2,
                        child: 4,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 2,
                        frame: frame(0.0, 0.0, 200.0, 200.0),
                    },
                    MountItem::Frame {
                        id: 4,
                        frame: frame(20.0, 20.0, 40.0, 40.0),
                    },
                    MountItem::ScrollContent {
                        id: 2,
                        size: Size::new(Points(200.0), Points(200.0)),
                    },
                    MountItem::ScrollBehavior {
                        id: 2,
                        behavior: Box::new(ScrollBehavior {
                            min_zoom: 0.5,
                            max_zoom: 4.0,
                            ..Default::default()
                        }),
                    },
                ],
            );
            let window = show(&surface);
            let scroll = view(&surface, 2);
            let tile = view(&surface, 4);
            assert!(wait_until(|| scroll.is_mapped() && tile.width() == 40));
            crate::scroll::command(
                &surface,
                &scroll,
                &Command::ZoomTo {
                    scale: 2.0,
                    center: Some(point(Points(0.0), Points(0.0))),
                    animated: false,
                },
            );
            // Zoomed 2× around the content's corner, the 40 pt tile at
            // (20, 20) is drawn at (40, 40) and 80 pt wide.
            assert!(wait_until(|| {
                tile.compute_bounds(&surface.root).is_some_and(|r| {
                    (r.x() - 40.0).abs() < 0.5
                        && (r.y() - 40.0).abs() < 0.5
                        && (r.width() - 80.0).abs() < 0.5
                        && (r.height() - 80.0).abs() < 0.5
                })
            }));
            assert_eq!(
                pick(&surface.root, 80.0, 80.0).map(|hit| hit.view),
                Some(tile.clone()),
                "the press lands on the scaled tile"
            );
            assert_ne!(
                pick(&surface.root, 10.0, 10.0).map(|hit| hit.view),
                Some(tile),
                "the unzoomed tile position is outside it"
            );
            window.destroy();
        });
    }

    #[test]
    fn two_finger_pinch_zooms_a_zoomable_scroll_view() {
        use nsh_core::{MountItem, ScrollBehavior, Size};

        use super::*;
        use crate::gtk_test::{apply, frame, run, show, surface, view, wait_until};

        run(|| {
            let surface = surface();
            apply(
                &surface,
                &[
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
                        frame: frame(0.0, 0.0, 200.0, 200.0),
                    },
                    MountItem::ScrollContent {
                        id: 2,
                        size: Size::new(Points(200.0), Points(200.0)),
                    },
                    MountItem::ScrollBehavior {
                        id: 2,
                        behavior: Box::new(ScrollBehavior {
                            min_zoom: 0.5,
                            max_zoom: 4.0,
                            bounces_zoom: true,
                            pinch: true,
                            ..Default::default()
                        }),
                    },
                ],
            );
            let scroll = view(&surface, 2);
            let window = show(&surface);
            assert!(wait_until(|| scroll.is_mapped() && scroll.width() == 200));
            let none = gdk::ModifierType::empty();
            down(&surface, Key::Touch(1), 50.0, 100.0, 0.0, none);
            down(&surface, Key::Touch(2), 150.0, 100.0, 0.0, none);
            assert!(surface.input.two.borrow().is_some());
            motion(&surface, Key::Touch(2), 250.0, 100.0, 16.0);
            assert_eq!(
                scroll.state().scroll.as_ref().unwrap().zoom,
                2.0,
                "the fingers doubled their distance apart"
            );
            up(&surface, Key::Touch(2), 250.0, 100.0, 32.0, false);
            assert!(surface.input.two.borrow().is_none());
            up(&surface, Key::Touch(1), 50.0, 100.0, 32.0, false);
            assert_eq!(scroll.state().scroll.as_ref().unwrap().zoom, 2.0);
            window.destroy();
        });
    }

    /// A finger's quick taps on a view count up in its presses' `clicks`, as
    /// on iOS and Android.
    #[test]
    fn a_fingers_consecutive_taps_count_up() {
        use nsh_core::MountItem;

        use super::*;
        use crate::gtk_test::{apply, frame, run, show, surface, view, wait_until};

        run(|| {
            let surface = surface();
            let mut items = Vec::new();
            for (id, y) in [(2, 0.0), (4, 100.0)] {
                items.push(MountItem::Create {
                    id,
                    kind: ViewKind::View,
                });
                items.push(MountItem::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                });
                items.push(MountItem::Frame {
                    id,
                    frame: frame(0.0, y, 200.0, 100.0),
                });
            }
            apply(&surface, &items);
            for id in [2, 4] {
                let v = view(&surface, id);
                v.state_mut().events.set(EventKind::Press, true);
                v.state_mut().events.set(EventKind::LongPress, true);
            }
            let window = show(&surface);
            let last = view(&surface, 4);
            assert!(wait_until(|| last.is_mapped() && last.width() == 200));
            let settings = gtk::Settings::default().unwrap();
            settings.set_gtk_double_click_time(400);

            let press = |finger, x, y, time| {
                let none = gdk::ModifierType::empty();
                down(&surface, Key::Touch(finger), x, y, time, none);
                let pointers = surface.input.pointers.borrow();
                pointers.last().unwrap().press.as_ref().unwrap().clicks
            };
            let lift = |finger, x, y, time| up(&surface, Key::Touch(finger), x, y, time, false);
            let tap = |x, y, time| {
                let clicks = press(1, x, y, time);
                lift(1, x, y, time + 50.0);
                clicks
            };
            // Quick taps at one place (as near as a finger lands), a pause.
            assert_eq!(tap(50.0, 50.0, 0.0), 1);
            assert_eq!(tap(62.0, 56.0, 200.0), 2);
            assert_eq!(tap(50.0, 50.0, 1000.0), 1);
            // Elsewhere on the view, then on another one close by.
            assert_eq!(tap(150.0, 95.0, 1200.0), 1);
            assert_eq!(tap(150.0, 105.0, 1400.0), 1);
            // A tap on nothing pressable between two breaks the run.
            assert_eq!(tap(50.0, 50.0, 2000.0), 1);
            last.state_mut().events.set(EventKind::Press, false);
            last.state_mut().events.set(EventKind::LongPress, false);
            let none = gdk::ModifierType::empty();
            down(&surface, Key::Touch(1), 50.0, 150.0, 2100.0, none);
            lift(1, 50.0, 150.0, 2120.0);
            assert_eq!(tap(50.0, 50.0, 2200.0), 1);
            // Two fingers down together are no double tap.
            assert_eq!(press(1, 50.0, 50.0, 3000.0), 1);
            assert_eq!(press(2, 55.0, 50.0, 3010.0), 1);
            lift(1, 50.0, 50.0, 3050.0);
            lift(2, 55.0, 50.0, 3060.0);
            // A drag is no tap to count on from, nor is a long press.
            assert_eq!(press(1, 50.0, 50.0, 5000.0), 1);
            motion(&surface, Key::Touch(1), 50.0, 80.0, 5050.0);
            lift(1, 50.0, 50.0, 5100.0);
            assert_eq!(tap(50.0, 50.0, 5200.0), 1);
            assert_eq!(press(1, 50.0, 50.0, 7000.0), 1);
            let long = || {
                let pointers = surface.input.pointers.borrow();
                pointers[0].press.as_ref().is_some_and(|p| p.long)
            };
            assert!(wait_until(long), "the finger's long press comes");
            lift(1, 50.0, 50.0, 7100.0);
            assert_eq!(tap(50.0, 50.0, 7200.0), 1);
            window.destroy();
        });
    }

    #[test]
    fn ctrl_wheel_pinches_a_zoomable_scroll_view_around_the_pointer() {
        use nsh_core::{MountItem, ScrollBehavior, Size};

        use super::*;
        use crate::gtk_test::{apply, frame, run, show, surface, view, wait_until};

        run(|| {
            let surface = surface();
            apply(
                &surface,
                &[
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
                        frame: frame(0.0, 0.0, 200.0, 200.0),
                    },
                    MountItem::ScrollContent {
                        id: 2,
                        size: Size::new(Points(200.0), Points(200.0)),
                    },
                    MountItem::ScrollBehavior {
                        id: 2,
                        behavior: Box::new(ScrollBehavior {
                            min_zoom: 0.5,
                            max_zoom: 4.0,
                            pinch: true,
                            ..Default::default()
                        }),
                    },
                ],
            );
            let scroll = view(&surface, 2);
            let window = show(&surface);
            assert!(wait_until(|| scroll.is_mapped() && scroll.width() == 200));
            assert!(wheel_zoom(&surface, 150.0, 100.0, -1.0));
            assert!(scroll.state().scroll.as_ref().unwrap().zoom > 1.0);
            let ended = surface.input.zoom.borrow_mut().take();
            if let Some((t, _)) = ended {
                transform_end(&surface, &t);
            }
            window.destroy();
        });
    }

    #[test]
    fn removing_an_overzoomed_scroll_view_clamps_its_zoom() {
        use nsh_core::{MountItem, ScrollBehavior, Size};

        use super::*;
        use crate::gtk_test::{apply, frame, run, surface, view};

        run(|| {
            let surface = surface();
            apply(
                &surface,
                &[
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
                        frame: frame(0.0, 0.0, 200.0, 200.0),
                    },
                ],
            );
            let scroll = view(&surface, 2);
            crate::scroll::content(&surface, &scroll, Size::new(Points(400.0), Points(400.0)));
            crate::scroll::behavior(
                &surface,
                &scroll,
                &ScrollBehavior {
                    min_zoom: 1.0,
                    max_zoom: 2.0,
                    bounces_zoom: true,
                    pinch: true,
                    ..Default::default()
                },
            );
            crate::scroll::pinch_begin(&surface, &scroll);
            crate::scroll::pinch(&surface, &scroll, 3.0, 100.0, 100.0);
            assert!(
                scroll.state().scroll.as_ref().unwrap().zoom > 2.0,
                "bounces_zoom rubber-bands past max_zoom"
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
            apply(
                &surface,
                &[
                    MountItem::Remove { id: 2 },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                ],
            );
            assert!(surface.input.zoom.borrow().is_none());
            assert_eq!(
                scroll.state().scroll.as_ref().unwrap().zoom,
                2.0,
                "Remove -> Insert clamps over-zoomed content back to max_zoom"
            );
        });
    }

    /// A press focuses a multiline field: `grab_focus` refuses a widget
    /// whose `can-focus` is off through an ancestor (as the views a modal
    /// scopes out have), so the text view is made the window's focus
    /// widget instead (and the keys go to it).
    #[cfg(feature = "dev")]
    #[test]
    fn a_press_focuses_a_text_view_under_a_can_focus_off_view() {
        crate::gtk_test::run(|| {
            let host = gtk::Box::new(gtk::Orientation::Vertical, 0);
            // What `ScreenNav::scope_focus` does to the views outside the
            // newest modal: `can-focus` off holds for their descendants.
            host.set_can_focus(false);
            let text = gtk::TextView::new();
            host.append(&text);
            let window = gtk::Window::new();
            window.set_child(Some(&host));
            window.present();
            assert!(!text.grab_focus(), "GTK refuses it under the view");
            focus_native(text.upcast_ref::<gtk::Widget>());
            let focused = RootExt::focus(&window);
            window.destroy();
            assert_eq!(focused, Some(text.upcast::<gtk::Widget>()));
        });
    }

    /// A `"box-none"` window's input region ([`pointer_rects`]) is where
    /// its views take a press ([`pick`] landing on one, not the root).
    #[test]
    fn a_box_none_windows_rects_are_where_its_views_take_the_pointer() {
        use nsh_core::{EdgeInsets, MountItem};

        use crate::gtk_test::{apply, frame, run, show, surface, view, wait_until};

        run(|| {
            let surface = surface();
            let mut items = Vec::new();
            // A `box-none` container filling the window, holding a panel with
            // a hit slop and a button in it; a menu its parent's `overflow:
            // hidden` cuts; a dropdown reached through its field's overflow
            // area; a `box-only` view; a hidden and a `none` view.
            for (id, parent, (x, y, w, h)) in [
                (2, ROOT_ID, (0.0, 0.0, 200.0, 200.0)),
                (4, 2, (20.0, 10.0, 100.0, 40.0)),
                (6, 4, (10.0, 10.0, 20.0, 20.0)),
                (8, 2, (10.0, 100.0, 60.0, 30.0)),
                (10, 8, (0.0, 20.0, 60.0, 60.0)),
                (12, 2, (100.0, 100.0, 60.0, 20.0)),
                (14, 12, (0.0, 20.0, 60.0, 40.0)),
                (16, 2, (10.0, 150.0, 30.0, 30.0)),
                (18, 16, (40.0, 0.0, 30.0, 30.0)),
                (20, 2, (150.0, 150.0, 30.0, 30.0)),
                (22, 2, (100.0, 170.0, 30.0, 30.0)),
            ] {
                items.push(MountItem::Create {
                    id,
                    kind: ViewKind::View,
                });
                items.push(MountItem::Insert {
                    parent,
                    child: id,
                    before: None,
                });
                items.push(MountItem::Frame {
                    id,
                    frame: frame(x, y, w, h),
                });
            }
            apply(&surface, &items);
            let v = |id| view(&surface, id);
            v(2).state_mut().props.pointer_events = PointerEvents::BoxNone;
            v(4).state_mut().props.hit_slop = EdgeInsets {
                bottom: Points(10.0),
                ..Default::default()
            };
            v(8).state_mut().style.overflow_hidden = true;
            v(12).state_mut().overflow = Some(frame(0.0, 0.0, 60.0, 60.0));
            v(16).state_mut().props.pointer_events = PointerEvents::BoxOnly;
            v(20).state_mut().style.hidden = true;
            v(22).state_mut().props.pointer_events = PointerEvents::None;
            let window = show(&surface);
            assert!(wait_until(|| [6, 10, 14, 18, 22].into_iter().all(|id| v(
                id
            )
            .is_mapped()
                && v(id).width() > 0)));
            let root = surface.root.clone();
            let rects = pointer_rects(&root);
            let in_rects = |x: f32, y: f32| {
                rects
                    .iter()
                    .any(|r| r.contains_point(&graphene::Point::new(x, y)))
            };
            let takes = |x: f32, y: f32| {
                pick(&root, x, y).is_some_and(|hit| hit.native.is_some() || hit.view != root)
            };
            let mut mismatches = Vec::new();
            for y in (0..200).step_by(5) {
                for x in (0..200).step_by(5) {
                    let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
                    if in_rects(x, y) != takes(x, y) {
                        mismatches.push((x, y));
                    }
                }
            }
            let checks = [
                in_rects(30.0, 20.0),
                in_rects(50.0, 55.0),
                !in_rects(30.0, 140.0),
                in_rects(110.0, 150.0),
                !in_rects(60.0, 160.0),
                !in_rects(165.0, 165.0),
                !in_rects(110.0, 180.0),
                !in_rects(190.0, 10.0),
            ];
            window.destroy();
            assert!(
                mismatches.is_empty(),
                "the rectangles and the picking differ at {mismatches:?}"
            );
            assert_eq!(
                checks, [true; 8],
                "in the panel, its hit slop; not past a clip; in an overflow \
                 area; not outside a box-only view, on a hidden or a none view \
                 or the container"
            );
        });
    }

    /// A view GTK keeps but does not draw (`child-visible` off, as the
    /// navigation leaves a stack's screens under its top and the header
    /// items a page does not show) takes no press: the view shown under it
    /// does. Picking it made a hidden page's `windowDrag` area swallow
    /// clicks meant for a field on the page shown (a click lost after page switches on GNOME).
    #[test]
    fn a_view_gtk_does_not_draw_takes_no_press() {
        use nsh_core::MountItem;

        use crate::gtk_test::{apply, frame, run, show, surface, view, wait_until};

        run(|| {
            let surface = surface();
            let mut items = Vec::new();
            // The page shown (2), and a page over it that the navigation
            // hid (4) with a drag area (6) where the shown page has its
            // content.
            for (id, parent, (x, y, w, h)) in [
                (2, ROOT_ID, (0.0, 0.0, 200.0, 200.0)),
                (4, ROOT_ID, (0.0, 0.0, 200.0, 200.0)),
                (6, 4, (0.0, 0.0, 200.0, 100.0)),
            ] {
                items.push(MountItem::Create {
                    id,
                    kind: ViewKind::View,
                });
                items.push(MountItem::Insert {
                    parent,
                    child: id,
                    before: None,
                });
                items.push(MountItem::Frame {
                    id,
                    frame: frame(x, y, w, h),
                });
            }
            apply(&surface, &items);
            let v = |id| view(&surface, id);
            v(6).state_mut().props.window_drag = Some(true);
            let window = show(&surface);
            assert!(wait_until(|| v(6).is_mapped() && v(6).width() > 0));
            let root = surface.root.clone();
            let shown = pick(&root, 50.0, 50.0).map(|hit| hit.view);
            let dragged = window_drag(&surface, 50.0, 50.0);
            // Hidden as `navigation::hide` does.
            v(4).set_child_visible(false);
            let hidden = pick(&root, 50.0, 50.0).map(|hit| hit.view);
            let dragged_hidden = window_drag(&surface, 50.0, 50.0);
            let rects_hidden = pointer_rects(&root).len();
            window.destroy();
            assert_eq!(shown, Some(v(6)), "while shown, the drag area takes it");
            assert!(dragged);
            assert_eq!(hidden, Some(v(2)), "hidden, the page under it does");
            assert!(!dragged_hidden, "and the press is not a window drag");
            assert_eq!(rects_hidden, 1, "only the shown page takes the pointer");
        });
    }

    /// Clicking inside an `Input`'s padding or border misses its hosted GTK
    /// editor (`hit.native` is `None`); the press still focuses the field so
    /// typing goes into it, unless the field is disabled.
    #[test]
    fn a_press_in_an_inputs_padding_focuses_it() {
        use nsh_core::{InputConfig, MountItem};

        use crate::gtk_test::{apply, frame, run, show, surface, view, wait_until};

        run(|| {
            let surface = surface();
            let mut items = Vec::new();
            for (id, y, disabled) in [(2, 10.0, false), (4, 60.0, true)] {
                items.push(MountItem::Create {
                    id,
                    kind: ViewKind::Input,
                });
                items.push(MountItem::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                });
                items.push(MountItem::Frame {
                    id,
                    frame: frame(10.0, y, 200.0, 34.0),
                });
                items.push(MountItem::Input {
                    id,
                    config: Box::new(InputConfig {
                        editable: !disabled,
                        ..Default::default()
                    }),
                });
                // 14 pt horizontal padding around the hosted editor.
                items.push(MountItem::InputContent {
                    id,
                    content: frame(14.0, 2.0, 172.0, 30.0),
                });
            }
            apply(&surface, &items);
            let enabled = view(&surface, 2);
            let disabled = view(&surface, 4);
            disabled.state_mut().props.accessibility.state.disabled = true;
            disabled.state_mut().props.focusable = Some(false);
            let window = show(&surface);
            let editor = crate::text_input::editor(&enabled).expect("enabled editor");
            assert!(wait_until(|| {
                enabled.is_mapped() && enabled.width() > 0 && editor.width() > 0
            }));
            // Point (14, 27) is 4 pt into the enabled input's 14 pt left
            // padding: inside the Input view, outside the hosted GTK editor.
            let hit = pick(&surface.root, 14.0, 27.0).expect("hit padding");
            assert_eq!(hit.view, enabled);
            assert!(hit.native.is_none(), "click is in the padding, not editor");

            down(
                &surface,
                Key::Mouse,
                14.0,
                27.0,
                1.0,
                gdk::ModifierType::empty(),
            );
            up(&surface, Key::Mouse, 14.0, 27.0, 2.0, false);
            let focused_after_enabled = RootExt::focus(&window);

            // Clicking the disabled input's padding must not focus it.
            crate::text_input::blur(&enabled);
            down(
                &surface,
                Key::Mouse,
                14.0,
                77.0,
                3.0,
                gdk::ModifierType::empty(),
            );
            up(&surface, Key::Mouse, 14.0, 77.0, 4.0, false);
            let focused_after_disabled = RootExt::focus(&window);

            window.destroy();
            assert_eq!(
                focused_after_enabled,
                Some(editor),
                "a press in an enabled Input's padding focuses its editor"
            );
            assert!(
                focused_after_disabled.is_none(),
                "a press in a disabled Input's padding does not focus it"
            );
        });
    }

    #[test]
    fn release_suppresses_press_when_target_becomes_disabled_hidden_non_interactive_or_detached() {
        use nsh_core::MountItem;

        use crate::gtk_test::{apply, frame, run, surface, view};

        run(|| {
            let surface = surface();
            apply(
                &surface,
                &[
                    MountItem::Create {
                        id: 40,
                        kind: ViewKind::View,
                    },
                    MountItem::Create {
                        id: 50,
                        kind: ViewKind::View,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 40,
                        before: None,
                    },
                    MountItem::Insert {
                        parent: 40,
                        child: 50,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 40,
                        frame: frame(0.0, 0.0, 200.0, 200.0),
                    },
                    MountItem::Frame {
                        id: 50,
                        frame: frame(10.0, 10.0, 80.0, 40.0),
                    },
                ],
            );
            let container = view(&surface, 40);
            let button = view(&surface, 50);

            assert!(can_release_press(&surface, &button));

            // pointerEvents="box-none" on the pressed container itself remains eligible.
            button.state_mut().props.pointer_events = PointerEvents::BoxNone;
            assert!(can_release_press(&surface, &button));
            button.state_mut().props.pointer_events = PointerEvents::Auto;

            // Disabled blocks release.
            button.state_mut().props.accessibility.state.disabled = true;
            assert!(!can_release_press(&surface, &button));
            button.state_mut().props.accessibility.state.disabled = false;

            // Hidden style or GTK child-visible off on an ancestor blocks release.
            container.state_mut().style.hidden = true;
            assert!(!can_release_press(&surface, &button));
            container.state_mut().style.hidden = false;
            container.set_child_visible(false);
            assert!(!can_release_press(&surface, &button));
            container.set_child_visible(true);

            // pointerEvents="none" on self or "box-only" on ancestor blocks release.
            button.state_mut().props.pointer_events = PointerEvents::None;
            assert!(!can_release_press(&surface, &button));
            button.state_mut().props.pointer_events = PointerEvents::Auto;
            container.state_mut().props.pointer_events = PointerEvents::BoxOnly;
            assert!(!can_release_press(&surface, &button));
            container.state_mut().props.pointer_events = PointerEvents::Auto;
            assert!(can_release_press(&surface, &button));

            // Detaching before release blocks release.
            apply(&surface, &[MountItem::Remove { id: 50 }]);
            assert!(!can_release_press(&surface, &button));
        });
    }
}
