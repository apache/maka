//! Text inputs: a `gtk::Text` (single line) or a `gtk::TextView` in a
//! `gtk::ScrolledWindow` (`multiline`), hosted in the input's view at the
//! content box the core laid out (inside padding and border).
//!
//! The view draws the decoration (background, border, corners) from the
//! core's style like any other view, so the editors draw only text: a
//! style provider of their own (one per input, on the editors' style
//! contexts) clears GTK's background, padding and frame and sets the
//! font, colors and caret. The placeholder is a `gtk::Label` under the
//! editor for both kinds, shown while the text is empty, so it follows
//! the same provider (GTK's own placeholder of `gtk::Text` is a widget
//! the provider of its parent does not reach).
//!
//! Every user edit increments the input's edit count and reports
//! `onChangeText` with it (always, as the engine keeps the text); a value
//! from JS based on an older count is stale and dropped, with a selection
//! JS set in its batch, so fast typing is never overwritten. The report
//! waits until the main loop is idle (or the input submits, loses the focus,
//! or a shortcut, menu item or focus-keeping press acts on it), so an edit
//! GTK makes in steps
//! reports its result once: a text view replaces a selection (a paste,
//! undo, redo) by a deletion and an insertion, each a `changed` signal. Programmatic changes (JS values, swapping
//! editors) report nothing. Lengths and offsets JS sees are UTF-16 units;
//! GTK counts characters.
//!
//! Return follows the config's `submit()`: a single line `gtk::Text`
//! reports it from its `activate` signal; in a multiline one whose return
//! submits, a plain return (or Ctrl+Return) submits before the text view
//! sees it, while Shift+Return and Alt+Return still insert a line break.
//! The input method sees that return first
//! (`gtk_text_view_im_context_filter_keypress`), so one that commits a
//! composition (CJK input methods) submits nothing.
//!
//! `onKeyPress` reports what typing inserts and deletes, as UIKit does
//! (nothing for pasted or undone text, no Backspace for a selection typed
//! over), and Escape, as on macOS.
//!
//! Input accessory views (`inputAccessoryViewID`) belong over a software
//! keyboard and have no meaning on the desktop: they are never shown.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::{Rc, Weak},
};

use gtk4::{self as gtk, glib, glib::translate::*, prelude::*};
use nsh_core::{
    AutoCapitalize, Bounds, EventKind, EventPayload, InputConfig, KeyboardType, PayloadValue,
    Points, ResolvedTextStyle, SubmitBehavior, TextAlign,
    geometry::{Point, Size, point, px, size},
    tailwind::state,
    text_edit::clip_chars,
};
use rustc_hash::FxHashMap;

use crate::{surface::Surface, view::NshView};

/// The widget that edits.
#[derive(Clone)]
enum Editor {
    /// Single line.
    Line(gtk::Text),
    /// Several lines; GTK's text view does not scroll by itself.
    Area {
        scroller: gtk::ScrolledWindow,
        view: gtk::TextView,
    },
}

impl Editor {
    /// The widget that takes focus.
    fn widget(&self) -> gtk::Widget {
        match self {
            Editor::Line(t) => t.clone().upcast(),
            Editor::Area { view, .. } => view.clone().upcast(),
        }
    }

    /// The widget hosted in the view.
    fn host(&self) -> gtk::Widget {
        match self {
            Editor::Line(t) => t.clone().upcast(),
            Editor::Area { scroller, .. } => scroller.clone().upcast(),
        }
    }

    fn text(&self) -> String {
        match self {
            Editor::Line(t) => t.text().into(),
            Editor::Area { view, .. } => {
                let b = view.buffer();
                b.text(&b.start_iter(), &b.end_iter(), false).into()
            }
        }
    }

    /// The selection in characters (`start <= end`).
    fn selection(&self) -> (i32, i32) {
        match self {
            Editor::Line(t) => t.selection_bounds().unwrap_or_else(|| {
                let p = t.position();
                (p, p)
            }),
            Editor::Area { view, .. } => {
                let b = view.buffer();
                let insert = b.iter_at_mark(&b.get_insert()).offset();
                let bound = b.iter_at_mark(&b.selection_bound()).offset();
                (insert.min(bound), insert.max(bound))
            }
        }
    }

    /// The caret's bounds in `target`'s coordinates (`onCaretMove`'s
    /// `bounds`): where the editor draws it, its scrolling applied.
    fn caret_bounds(&self, target: &gtk::Widget) -> Option<Bounds<Points>> {
        let (widget, x, y, width, height): (gtk::Widget, f32, f32, f32, f32) = match self {
            Editor::Line(t) => {
                let (strong, _) = t.compute_cursor_extents(t.position().max(0) as usize);
                let w = t.clone().upcast();
                (w, strong.x(), strong.y(), strong.width(), strong.height())
            }
            Editor::Area { view, .. } => {
                let b = view.buffer();
                let (strong, _) = view.cursor_locations(Some(&b.iter_at_mark(&b.get_insert())));
                let (x, y) = view.buffer_to_window_coords(
                    gtk::TextWindowType::Widget,
                    strong.x(),
                    strong.y(),
                );
                let w = view.clone().upcast();
                (
                    w,
                    x as f32,
                    y as f32,
                    strong.width() as f32,
                    strong.height() as f32,
                )
            }
        };
        let origin = widget.compute_point(target, &gtk::graphene::Point::new(x, y))?;
        Some(Bounds {
            origin: Point::new(Points(origin.x()), Points(origin.y())),
            // GTK reports an empty width; its caret is a line one pixel wide.
            size: Size::new(Points(width.max(1.0)), Points(height)),
        })
    }

    /// The caret in characters.
    fn caret(&self) -> i32 {
        match self {
            Editor::Line(t) => t.position(),
            Editor::Area { view, .. } => {
                let b = view.buffer();
                b.iter_at_mark(&b.get_insert()).offset()
            }
        }
    }

    fn select(&self, start: i32, end: i32) {
        match self {
            Editor::Line(t) => t.select_region(start, end),
            Editor::Area { view, .. } => {
                let b = view.buffer();
                b.select_range(&b.iter_at_offset(end), &b.iter_at_offset(start));
            }
        }
    }

    /// The caret, in characters, of a click at (`x`, `y`) in
    /// [`Self::widget`]'s coordinates.
    fn index_at(&self, x: f32, y: f32) -> i32 {
        match self {
            // GTK keeps its own answer to itself, but not where it draws
            // each caret.
            Editor::Line(t) => nearest_caret(&t.text(), x, |at| {
                t.compute_cursor_extents(at as usize).0.x()
            }),
            Editor::Area { view, .. } => {
                let (x, y) =
                    view.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
                let mut iter = view.buffer().start_iter();
                let mut trailing = 0;
                // Not the binding, which answers nothing beside the text,
                // where GTK gives the nearest place in it.
                // SAFETY: a plain call on a live text view, which fills in
                // the two it is given.
                unsafe {
                    gtk::ffi::gtk_text_view_get_iter_at_position(
                        view.to_glib_none().0,
                        iter.to_glib_none_mut().0,
                        &mut trailing,
                        x,
                        y,
                    );
                }
                iter.forward_chars(trailing);
                iter.offset()
            }
        }
    }

    fn set_text(&self, text: &str) {
        match self {
            Editor::Line(t) => t.set_text(text),
            Editor::Area { view, .. } => view.buffer().set_text(text),
        }
    }

    /// Takes the input method off an editor that is given up. Since GTK 4.24
    /// an editor is its input method's client until it is disposed, and the
    /// Fcitx and IBus modules hold their client: the two would keep each
    /// other, and the editor's text, alive for good.
    fn release_input_method(&self) {
        let none = Some("gtk-im-context-none");
        match self {
            Editor::Line(t) => t.set_im_module(none),
            Editor::Area { view, .. } => view.set_im_module(none),
        }
    }

    fn is_empty(&self) -> bool {
        match self {
            Editor::Line(t) => t.text_length() == 0,
            Editor::Area { view, .. } => view.buffer().char_count() == 0,
        }
    }

    fn focus(&self) {
        choose_focus(&self.widget());
        match self {
            // Selecting everything on focus is GtkEntry's habit, not an
            // app's.
            Editor::Line(t) => {
                t.grab_focus_without_selecting();
            }
            Editor::Area { view, .. } => {
                view.grab_focus();
            }
        }
    }
}

/// The native side of an input view ([`crate::view::ViewState::input`]).
pub(crate) struct InputState {
    editor: RefCell<Editor>,
    /// Shown while the text is empty, under the editor.
    placeholder: gtk::Label,
    /// The input's own styles, on its editor and placeholder.
    provider: gtk::CssProvider,
    /// The CSS `provider` holds, to skip reloading an unchanged one.
    css: RefCell<String>,
    /// The animated text color over `provider`'s: a sheet of its own, so
    /// frames of a color animation reload one rule, not the whole sheet.
    color_provider: gtk::CssProvider,
    /// The animated color `color_provider` holds.
    anim_color: Cell<Option<nsh_core::Color>>,
    config: RefCell<InputConfig>,
    /// A configuration was applied (auto focus happens on the first).
    configured: Cell<bool>,
    /// Content box; the whole view until the core sends one.
    content: Cell<Option<Bounds<Points>>>,
    /// User edits reported to the engine.
    count: Cell<u32>,
    /// A change made here, not by the user, is being applied.
    applying: Cell<bool>,
    /// A clipped insertion (`maxLength`) is being applied.
    clipping: Cell<bool>,
    /// The key press being handled, until the main loop is idle again.
    key: Cell<Option<(gtk::gdk::Key, gtk::gdk::ModifierType)>>,
    /// A user edit's `onChangeText` (and the selection after it) waits for
    /// the main loop to be idle.
    pending: Cell<bool>,
    /// The pending composition-end report, after its committed edit.
    composition_idle: RefCell<Option<glib::SourceId>>,
    /// A paste was asked for: its insertion (and the deletion of the
    /// selection it replaces) types no key.
    pasting: Cell<bool>,
    /// Focus as last reported.
    focused: Cell<bool>,
    /// The caret's blink while focused ([`blink`]), in place of GTK's.
    blink: RefCell<Option<glib::SourceId>>,
    /// A button or finger is down on the editor: `Some(true)` when what
    /// it does keeps the selection (Shift held, not the primary button).
    press: Cell<Option<bool>>,
    /// The press that focused the editor ends by selecting all its text
    /// (`selectTextOnFocus`), unless it made a selection itself.
    select_on_release: Cell<bool>,
    /// Selection as last reported (UTF-16).
    selection: Cell<(u32, u32)>,
    /// The caret as last reported, in the view.
    caret: Cell<Bounds<Points>>,
    /// The input method's composition (its preedit text) while one is in
    /// progress: GTK shows it in the editor, outside the text.
    composition: RefCell<Option<String>>,
    /// Plain Escape was pressed during a composition: cancel it before the
    /// window blurs or navigates if the input method did not consume the key.
    cancelling_composition: Cell<bool>,
    /// A multiline editor's lines of the configured height.
    lines: RefCell<LineBoxes>,
    /// JS's value set during a composition, with its count: setting the
    /// text then would reset the input method, so it is applied when the
    /// composition ends.
    held: RefCell<Option<(String, u32)>>,
    /// The handlers' context, for reports after programmatic changes.
    cx: std::cell::OnceCell<Ctx>,
    /// The window whose focus widget is watched, and the handler.
    window: RefCell<Option<(glib::WeakRef<gtk::Window>, glib::SignalHandlerId)>>,
    /// The handler that focuses the editor once it is shown (`autoFocus`).
    auto_focus: RefCell<Option<(gtk::Widget, glib::SignalHandlerId)>>,
}

/// What a signal handler needs, without keeping anything alive.
#[derive(Clone)]
struct Ctx {
    surface: Weak<Surface>,
    view: glib::WeakRef<NshView>,
    input: Weak<InputState>,
}

impl Ctx {
    fn get(&self) -> Option<(Rc<Surface>, NshView, Rc<InputState>)> {
        Some((
            self.surface.upgrade()?,
            self.view.upgrade()?,
            self.input.upgrade()?,
        ))
    }

    /// The input, if the user (not this module) changes its text.
    fn user_edit(&self) -> Option<Rc<InputState>> {
        self.input
            .upgrade()
            .filter(|input| !input.applying.get() && !input.clipping.get())
    }

    /// Sends `kind` if JS listens to it.
    fn send(&self, kind: EventKind, payload: impl FnOnce() -> EventPayload) {
        let Some((surface, view, _)) = self.get() else {
            return;
        };
        let (id, listens) = {
            let s = view.state();
            (s.id, s.events.contains(kind))
        };
        if listens {
            surface.event(id, kind, payload());
        }
    }

    /// An insertion: reports the key that typed it, unless it was pasted
    /// (or undone).
    fn inserted(&self, input: &InputState, text: &str) {
        let undo = input
            .key
            .get()
            .is_some_and(|(key, modifiers)| undoes(key, modifiers));
        if !input.pasting.replace(false) && !undo {
            self.key_press(key_of(text));
        }
    }

    /// A deletion: reports Backspace, unless typing (or pasting) replaces
    /// the selection, or it is undone.
    fn deleted(&self, input: &InputState) {
        let quiet = input
            .key
            .get()
            .is_some_and(|(key, modifiers)| types(key, modifiers) || undoes(key, modifiers));
        if !quiet && !input.pasting.get() {
            self.key_press("Backspace");
        }
    }

    fn key_press(&self, key: &str) {
        self.send(EventKind::KeyPress, || {
            EventPayload::Map(vec![("key", PayloadValue::Str(key.to_owned()))])
        });
    }

    /// The text scrolled, or its size or the viewport's changed.
    fn scrolled(&self) {
        if let Some((surface, view, input)) = self.get() {
            report_scroll(&surface, &view, &input);
        }
    }

    /// The text changed.
    fn changed(&self) {
        let Some((_, view, input)) = self.get() else {
            return;
        };
        input.update_placeholder();
        // The field's text paints outside its bounds: see `NshView::changed`.
        view.changed();
        if input.applying.get() {
            return;
        }
        // The user's edits show the caret, as GTK's do; the app's do not.
        blink::restart(&input);
        // Counted now, so JS values based on the text before it are stale.
        input.count.set(input.count.get() + 1);
        if !input.pending.replace(true) {
            // Reported ahead of GDK's redraw (`GDK_PRIORITY_REDRAW`, 120) and
            // before the frame the key starts paints ([`flush_pending`]): the
            // edits of one key are reported together without waiting for
            // default-idle (200) behind redraws.
            PENDING.with(|p| p.borrow_mut().push(self.clone()));
            glib::idle_add_local_full(glib::Priority::HIGH_IDLE, || {
                flush_pending();
                glib::ControlFlow::Break
            });
        }
    }

    /// Reports the user's edits not reported yet, and the selection after
    /// them.
    fn flush_change(&self) {
        let Some((surface, view, input)) = self.get() else {
            return;
        };
        if !input.pending.replace(false) {
            return;
        }
        let text = input.editor.borrow().text();
        // Always reported: the engine keeps the text for layout and for
        // dropping stale values, whether JS listens or not.
        surface.event(
            view.id(),
            EventKind::ChangeText,
            EventPayload::Text {
                text,
                count: input.count.get(),
            },
        );
        self.selection_changed();
    }

    /// Owns the asynchronous paste so reload waits for its event and edit,
    /// including a clipboard owned by another process.
    fn pasting(&self, widget: &gtk::Widget) -> bool {
        let Some((surface, view, input)) = self.get() else {
            return false;
        };
        if (surface.input_paused.get() && !is_replaying(&surface))
            || !input.config.borrow().editable
        {
            return false;
        }
        let reports = view.state().events.contains(EventKind::Paste);
        let inserts = input.config.borrow().paste_behavior == nsh_core::PasteBehavior::Insert;
        if !reports && !inserts {
            return false;
        }
        let generation = surface.admit_paste();
        let weak = Rc::downgrade(&surface);
        let target_view = view.downgrade();
        crate::system::read_pasted(widget.clipboard(), move |paste| {
            let Some(surface) = weak.upgrade() else {
                return;
            };
            if !surface.paste_is_current(generation) {
                return;
            }
            if !queue_if_unsettled(&surface, || Held::PasteEvent {
                target: Some(target_view.clone()),
                paste: paste.clone(),
            }) && let Some(target) = target_view.upgrade()
                && focused_input_view(&surface).as_ref() == Some(&target)
            {
                apply_paste_to_view(&surface, &target, paste);
            }
            surface.finish_paste(generation);
        });
        // The callback above inserts it once; GTK must not read it again.
        false
    }

    /// The caret or selection may have moved.
    fn selection_changed(&self) {
        let Some((_, view, input)) = self.get() else {
            return;
        };
        // A programmatic change moves the caret in steps; it is reported
        // once, where it ends. After a user edit, with its change.
        if input.applying.get() || input.pending.get() {
            return;
        }
        let editor = input.editor.borrow().clone();
        if view.state().events.contains(EventKind::SelectionChange) {
            let (start, end) = editor.selection();
            let text = editor.text();
            let range = (
                char_to_utf16(&text, start as usize),
                char_to_utf16(&text, end as usize),
            );
            if input.selection.replace(range) != range {
                self.send(EventKind::SelectionChange, || {
                    EventPayload::Map(vec![
                        ("start", PayloadValue::Number(range.0 as f64)),
                        ("end", PayloadValue::Number(range.1 as f64)),
                    ])
                });
            }
        }
        self.caret_moved();
    }

    /// `onCaretMove` while the input edits, if its caret moved: with the
    /// selection, or as the text view scrolled or the input was laid out
    /// again.
    fn caret_moved(&self) {
        let Some((_, view, input)) = self.get() else {
            return;
        };
        if !input.focused.get()
            || input.applying.get()
            || input.pending.get()
            || !view.state().events.contains(EventKind::CaretMove)
        {
            return;
        }
        let editor = input.editor.borrow().clone();
        let caret = editor.caret_bounds(view.upcast_ref()).unwrap_or_default();
        if input.caret.replace(caret) != caret {
            self.send(EventKind::CaretMove, || EventPayload::caret(caret));
        }
    }

    /// Follows the focus of the window the editor `widget` is shown in.
    fn watch_window(&self, widget: &gtk::Widget) {
        let Some(input) = self.input.upgrade() else {
            return;
        };
        let Some(window) = widget.root().and_then(|r| r.downcast::<gtk::Window>().ok()) else {
            return;
        };
        let mut watched = input.window.borrow_mut();
        if watched
            .as_ref()
            .is_some_and(|(w, _)| w.upgrade().as_ref() == Some(&window))
        {
            return;
        }
        if let Some((old, handler)) = watched.take()
            && let Some(old) = old.upgrade()
        {
            old.disconnect(handler);
        }
        settle_initial_focus(&window);
        let c = self.clone();
        let handler = window.connect_focus_widget_notify(move |_| c.focus_changed());
        *watched = Some((window.downgrade(), handler));
        drop(watched);
        self.focus_changed();
    }

    /// The input method's preedit text changed: empty when its
    /// composition ends (committed or cancelled).
    fn preedit_changed(&self, text: &str) {
        let Some(input) = self.input.upgrade() else {
            return;
        };
        input.composed_line(text);
        if text.is_empty() {
            let cancelled = input.cancelling_composition.replace(false);
            self.composition_ended();
            if cancelled {
                self.flush_composition();
            }
            return;
        }
        input.cancelling_composition.set(false);
        if input.composition.borrow().as_deref() == Some(text) {
            return;
        }
        *input.composition.borrow_mut() = Some(text.to_owned());
        input.set_composing(true);
        self.send_composition(true, text);
    }

    /// Cancels an active input-method composition, returning whether one was
    /// in progress.
    fn cancel_composition(&self) -> bool {
        let Some(input) = self.input.upgrade() else {
            return false;
        };
        input.cancelling_composition.set(false);
        if input.composition.borrow().is_none() {
            return false;
        }
        let editor = input.editor.borrow().clone();
        reset_im_context(&editor);
        self.composition_ended();
        true
    }

    /// The composition ended. The text it committed is inserted around the
    /// same time, so its end is reported once idle, after that text's
    /// `onChangeText`; then the value JS set meanwhile applies.
    fn composition_ended(&self) {
        let Some(input) = self.input.upgrade() else {
            return;
        };
        if input.composition.borrow_mut().take().is_none() {
            return;
        }
        input.set_composing(false);
        if input.composition_idle.borrow().is_some() {
            return;
        }
        let c = self.clone();
        let source = glib::idle_add_local_once(move || {
            if let Some(input) = c.input.upgrade() {
                input.composition_idle.borrow_mut().take();
            }
            c.flush_composition();
        });
        *input.composition_idle.borrow_mut() = Some(source);
    }

    /// Reports the composition's end after its admitted text edits.
    fn flush_composition(&self) {
        let Some((_, view, input)) = self.get() else {
            return;
        };
        if let Some(source) = input.composition_idle.borrow_mut().take() {
            source.remove();
        }
        if input.composition.borrow().is_some() {
            // Another composition started: this one's value waits for it.
            return;
        }
        self.flush_change();
        self.send_composition(false, "");
        let held = input.held.borrow_mut().take();
        if let Some((text, count)) = held {
            value(&view, &text, count);
        }
    }

    fn send_composition(&self, composing: bool, text: &str) {
        self.send(EventKind::CompositionChange, || {
            EventPayload::Map(vec![
                ("composing", PayloadValue::Bool(composing)),
                ("text", PayloadValue::Str(text.to_owned())),
            ])
        });
    }

    /// Focus entered or left the editor.
    fn focus_changed(&self) {
        let Some((surface, view, input)) = self.get() else {
            return;
        };
        // The window's focus widget, not `has-focus`: an inactive window
        // keeps its focused field, as an app in the background does.
        let widget = input.editor.borrow().widget();
        let focused = widget.root().and_then(|r| r.focus()).is_some_and(|f| {
            f == widget || f.is_ancestor(&widget) || crate::input::in_edit_menu(&f)
        });
        // GTK hands the focus to the first field as a window shows: an
        // input without `autoFocus` gives it back, or its caret would blink
        // (and repaint) until the user does something.
        if focused
            && !input.config.borrow().auto_focus
            && !focus_chosen(&widget)
            && !crate::key_focus::tabbing()
            && !initial_focus_settled(&widget)
        {
            unfocus(&widget);
            return;
        }
        if input.focused.replace(focused) == focused {
            return;
        }
        enter_changing(&surface);
        self.flush_change();
        if !focused {
            input.cancelling_composition.set(false);
            // GTK resets the input method when the focus leaves.
            self.composition_ended();
        }
        crate::input::set_state(&surface, &view, state::FOCUSED, focused);
        blink::restart(&input);
        let kind = if focused {
            EventKind::Focus
        } else {
            EventKind::Blur
        };
        self.send(kind, || EventPayload::None);
        input.select_on_release.set(false);
        if !focused {
            // A release the editor never saw (a menu took the grab).
            input.press.set(None);
        } else if input.config.borrow().select_text_on_focus {
            match input.press.get() {
                // A click focuses before GTK places the caret or selects
                // where it pressed; its release decides.
                Some(keeps) => input.select_on_release.set(!keeps),
                // Keyboard, `focus()` and `autoFocus`: whatever GTK's
                // `gtk-entry-select-on-focus` did, the whole text.
                None => {
                    let editor = input.editor.borrow().clone();
                    editor.select(0, -1);
                }
            }
        }
        if focused {
            self.selection_changed();
        }
        leave_changing(&surface);
        if focused {
            if wants_text(&surface) && surface.events_handled() < surface.events_sent() {
                arm(&surface);
            } else {
                maybe_disarm(&surface);
            }
            if !is_changing(&surface) {
                flush_held(&surface);
            }
        }
    }

    /// A press or release on the editor (`selectTextOnFocus`).
    fn pointer(&self, event: &gtk::gdk::Event) {
        use gtk::gdk::EventType as T;
        let Some(input) = self.input.upgrade() else {
            return;
        };
        match event.event_type() {
            // Touches are seen as touches: their emulated buttons would
            // press twice.
            T::ButtonPress | T::ButtonRelease if event.is_pointer_emulated() => {}
            T::ButtonPress | T::TouchBegin => {
                let primary = event
                    .downcast_ref::<gtk::gdk::ButtonEvent>()
                    .is_none_or(|b| b.button() == gtk::gdk::BUTTON_PRIMARY);
                let shift = event
                    .modifier_state()
                    .contains(gtk::gdk::ModifierType::SHIFT_MASK);
                input.press.set(Some(shift || !primary));
            }
            T::ButtonRelease | T::TouchEnd | T::TouchCancel => {
                input.press.set(None);
                if !input.select_on_release.take() {
                    return;
                }
                // After GTK's own release and drag end, which may still
                // move the caret (a press inside an old selection). A drag
                // that selected keeps its range; a double click's second
                // press selects for itself afterwards.
                let weak = self.input.clone();
                glib::idle_add_local_once(move || {
                    let Some(input) = weak.upgrade() else { return };
                    let editor = input.editor.borrow().clone();
                    let (start, end) = editor.selection();
                    if input.focused.get()
                        && start == end
                        && input.config.borrow().select_text_on_focus
                    {
                        editor.select(0, -1);
                    }
                });
            }
            _ => {}
        }
    }

    /// Return submitted the input (`submitBehavior` `submit` or
    /// `blurAndSubmit`).
    fn submitted(&self) {
        let Some(input) = self.input.upgrade() else {
            return;
        };
        self.key_press("Enter");
        self.flush_change();
        let text = input.editor.borrow().text();
        let count = input.count.get();
        self.send(EventKind::SubmitEditing, || EventPayload::Text {
            text,
            count,
        });
        if let Some(surface) = self.surface.upgrade() {
            arm(&surface);
        }
        if input.config.borrow().submit() == SubmitBehavior::BlurAndSubmit {
            unfocus(&input.editor.borrow().widget());
        }
    }

    /// The part of `text` an insertion into a text of `current` characters
    /// may add (`maxLength`, [`clip_chars`]).
    fn allowed<'a>(&self, current: impl FnOnce() -> usize, text: &'a str) -> &'a str {
        let max = self
            .input
            .upgrade()
            .and_then(|input| input.config.borrow().max_length);
        match max {
            Some(max) => clip_chars(text, (max as usize).saturating_sub(current())),
            None => text,
        }
    }
}

impl Drop for InputState {
    fn drop(&mut self) {
        if let Some((window, handler)) = self.window.take()
            && let Some(window) = window.upgrade()
        {
            window.disconnect(handler);
        }
        self.editor.get_mut().release_input_method();
    }
}

impl InputState {
    /// Gives the paragraphs an edit touched their line boxes.
    fn edited_lines(&self) {
        let Editor::Area { view, .. } = &*self.editor.borrow() else {
            return;
        };
        let buffer = view.buffer();
        let composition = self.composition.borrow();
        let preedit = composition.as_deref().unwrap_or_default();
        let mut lines = self.lines.borrow_mut();
        if let Some((start, end)) = lines.edited.take() {
            let first = buffer.iter_at_offset(start).line();
            let last = buffer.iter_at_offset(end).line();
            lines.apply(view, first, last, preedit);
        }
    }

    /// Gives the caret's paragraph its line box with the input method's
    /// composition in it, which is no part of the buffer's text.
    fn composed_line(&self, preedit: &str) {
        if let Editor::Area { view, .. } = &*self.editor.borrow() {
            let buffer = view.buffer();
            let line = buffer.iter_at_mark(&buffer.get_insert()).line();
            self.lines.borrow_mut().apply(view, line, line, preedit);
        }
    }

    /// The placeholder shows while there is no text, nor an input
    /// method's composition (GTK draws its preedit text outside the text).
    fn update_placeholder(&self) {
        let shown = !self.config.borrow().placeholder.is_empty()
            && self.editor.borrow().is_empty()
            && self.composition.borrow().is_none();
        self.placeholder.set_visible(shown);
    }

    /// Marks the editor composing: GTK places its caret at the start of the
    /// preedit text rather than at the input method's cursor in it, so the
    /// caret is hidden until the composition ends (`nsh-composing`, the
    /// input's style sheet), as the candidates show where typing goes.
    fn set_composing(&self, composing: bool) {
        let widget = self.editor.borrow().widget();
        if composing {
            widget.add_css_class("nsh-composing");
        } else {
            widget.remove_css_class("nsh-composing");
        }
        self.update_placeholder();
    }

    /// Sets the text without reporting it, keeping the caret where it
    /// was (at the end if it was there).
    fn replace_text(&self, text: &str) {
        let editor = self.editor.borrow().clone();
        let old = editor.text();
        let caret = editor.caret() as usize;
        let at_end = caret >= old.chars().count();
        self.applying.set(true);
        editor.set_text(text);
        let len = text.chars().count();
        let caret = if at_end { len } else { caret.min(len) } as i32;
        editor.select(caret, caret);
        self.applying.set(false);
        self.update_placeholder();
        if let Some(cx) = self.cx.get() {
            cx.selection_changed();
        }
    }
}

/// The window data key set once the focus in a window was chosen: by the
/// app (`focus()`, `autoFocus`).
const FOCUS_CHOSEN: &str = "nsh-focus-chosen";
/// The window data key set once [`settle_initial_focus`] is scheduled.
const INPUT_TRACKED: &str = "nsh-initial-focus-watched";

/// Records that the focus in `widget`'s window is chosen from now on, so
/// it no longer counts as GTK's own hand-out as the window shows.
pub(crate) fn choose_focus(widget: &gtk::Widget) {
    if let Some(window) = widget.root().and_downcast::<gtk::Window>() {
        // SAFETY: the key is only ever set to a `bool`.
        unsafe { window.set_data(FOCUS_CHOSEN, true) };
    }
}

/// Whether the focus in `widget`'s window was chosen ([`choose_focus`]).
fn focus_chosen(widget: &gtk::Widget) -> bool {
    widget
        .root()
        .and_downcast::<gtk::Window>()
        // SAFETY: the key is only ever set to a `bool`.
        .is_none_or(|window| unsafe { window.data::<bool>(FOCUS_CHOSEN).is_some() })
}

/// The window data key set once a shown window's initial focus settled.
const INITIAL_FOCUS_SETTLED: &str = "nsh-initial-focus-settled";

/// Ends `window`'s initial-focus period once idle after its editors map:
/// GTK hands the focus out as the window shows, before that idle. Later
/// focus moves (Tab, clicks) are left alone.
fn settle_initial_focus(window: &gtk::Window) {
    // SAFETY: the keys are only ever set to a `bool`.
    unsafe {
        if window.data::<bool>(INPUT_TRACKED).is_some() {
            return;
        }
        window.set_data(INPUT_TRACKED, true);
    }
    let weak = window.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(window) = weak.upgrade() {
            // SAFETY: the key is only ever set to a `bool`.
            unsafe { window.set_data(INITIAL_FOCUS_SETTLED, true) };
        }
    });
}

/// Whether `widget`'s window is past its initial focus hand-out.
fn initial_focus_settled(widget: &gtk::Widget) -> bool {
    widget
        .root()
        .and_downcast::<gtk::Window>()
        // SAFETY: the key is only ever set to a `bool`.
        .is_none_or(|window| unsafe { window.data::<bool>(INITIAL_FOCUS_SETTLED).is_some() })
}

/// Takes the focus from `widget` if it has it.
fn unfocus(widget: &gtk::Widget) {
    if let Some(root) = widget.root()
        && root
            .focus()
            .is_some_and(|f| &f == widget || f.is_ancestor(widget))
    {
        root.set_focus(None::<&gtk::Widget>);
    }
}

thread_local! {
    /// The inputs with edits not reported yet ([`Ctx::changed`]).
    static PENDING: RefCell<Vec<Ctx>> = const { RefCell::new(Vec::new()) };
}

/// Reports the edits not reported yet, before a frame after input paints
/// ([`Surface::answer_before_paint`]): GDK starts that frame as it delivers
/// the key, ahead of any idle, so the frame waits for the engine's answer to
/// the new text instead of showing it a frame later.
pub(crate) fn flush_pending() {
    for c in PENDING.with(|p| std::mem::take(&mut *p.borrow_mut())) {
        c.flush_change();
    }
}

/// Sets up an input view.
pub(crate) fn create(surface: &Rc<Surface>, view: &NshView) {
    blink::take_over();
    let placeholder = gtk::Label::new(None);
    placeholder.set_can_target(false);
    placeholder.set_visible(false);
    placeholder.add_css_class("nsh-placeholder");
    let input = Rc::new(InputState {
        editor: RefCell::new(new_editor(false)),
        placeholder,
        provider: gtk::CssProvider::new(),
        color_provider: gtk::CssProvider::new(),
        anim_color: Cell::new(None),
        css: RefCell::new(String::new()),
        config: RefCell::new(InputConfig::default()),
        configured: Cell::new(false),
        content: Cell::new(None),
        count: Cell::new(0),
        applying: Cell::new(false),
        clipping: Cell::new(false),
        key: Cell::new(None),
        pasting: Cell::new(false),
        pending: Cell::new(false),
        composition_idle: RefCell::new(None),
        focused: Cell::new(false),
        blink: RefCell::new(None),
        press: Cell::new(None),
        select_on_release: Cell::new(false),
        selection: Cell::new((0, 0)),
        caret: Cell::new(Bounds::default()),
        composition: RefCell::new(None),
        cancelling_composition: Cell::new(false),
        lines: RefCell::default(),
        held: RefCell::new(None),
        cx: std::cell::OnceCell::new(),
        window: RefCell::new(None),
        auto_focus: RefCell::new(None),
    });
    add_provider(&input.placeholder, &input.provider);
    let cx = Ctx {
        surface: Rc::downgrade(surface),
        view: view.downgrade(),
        input: Rc::downgrade(&input),
    };
    attach(&cx, &input.editor.borrow(), &input);
    // Bubble-phase guard on the wrapper NshView runs strictly after the editor
    // widget's own target/bubble controllers (including GTK's IM controller)
    // and before the window's key controller, so an Escape that started during
    // a composition cannot also blur or dismiss a `closeOnEscape` window even
    // if the editor reset its IM context and returned `Proceed`.
    let bubble_keys = gtk::EventControllerKey::new();
    let c = cx.clone();
    bubble_keys.connect_key_pressed(move |_, key, _, _| {
        if key == gtk::gdk::Key::Escape
            && let Some(input) = c.input.upgrade()
            && input.cancelling_composition.replace(false)
        {
            c.cancel_composition();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    view.add_controller(bubble_keys);
    let _ = input.cx.set(cx);
    view.state_mut().input = Some(input);
}

/// Adds the input's provider to `widget` (and so to its CSS subnodes,
/// though not to child widgets).
#[allow(deprecated)] // Widget-scoped providers have no replacement.
fn add_provider(widget: &impl IsA<gtk::Widget>, provider: &gtk::CssProvider) {
    widget
        .style_context()
        .add_provider(provider, crate::system::STYLE_PRIORITY + 1);
}

/// Adds the input's style sheets to an editor widget: its own, then the
/// animated color over it.
#[allow(deprecated)] // Widget-scoped providers have no replacement.
fn add_providers(widget: &impl IsA<gtk::Widget>, input: &InputState) {
    add_provider(widget, &input.provider);
    widget
        .style_context()
        .add_provider(&input.color_provider, crate::system::STYLE_PRIORITY + 2);
}

/// Connects an editor's signals.
fn attach(cx: &Ctx, editor: &Editor, input: &InputState) {
    let widget = editor.widget();
    match editor {
        Editor::Line(t) => {
            add_providers(t, input);
            let c = cx.clone();
            t.connect_insert_text(move |t, text, pos| {
                let Some(input) = c.user_edit() else { return };
                let fit = c.allowed(|| usize::from(t.text_length()), text);
                if !fit.is_empty() {
                    c.inserted(&input, fit);
                }
                if fit.len() < text.len() {
                    t.stop_signal_emission_by_name("insert-text");
                    if !fit.is_empty() {
                        input.clipping.set(true);
                        t.insert_text(fit, pos);
                        input.clipping.set(false);
                    }
                }
            });
            let c = cx.clone();
            t.connect_delete_text(move |_, start, end| {
                if start != end
                    && let Some(input) = c.user_edit()
                {
                    c.deleted(&input);
                }
            });
            let c = cx.clone();
            t.connect_paste_clipboard(move |t| {
                if !c.pasting(t.upcast_ref()) {
                    t.stop_signal_emission_by_name("paste-clipboard");
                }
            });
            let c = cx.clone();
            t.connect_changed(move |_| c.changed());
            let c = cx.clone();
            t.connect_preedit_changed(move |_, text| c.preedit_changed(text));
            let c = cx.clone();
            t.connect_local("activate", false, move |_| {
                c.submitted();
                None
            });
            for property in ["cursor-position", "selection-bound"] {
                let c = cx.clone();
                t.connect_notify_local(Some(property), move |_, _| c.selection_changed());
            }
        }
        Editor::Area { scroller, view } => {
            add_providers(scroller, input);
            add_providers(view, input);
            let buffer = view.buffer();
            let c = cx.clone();
            buffer.connect_insert_text(move |b, iter, text| {
                if let Some(input) = c.input.upgrade() {
                    let start = iter.offset();
                    let end = start + text.chars().count() as i32;
                    input.lines.borrow_mut().edit(start, end);
                }
                let Some(input) = c.user_edit() else { return };
                let fit = c.allowed(|| b.char_count().max(0) as usize, text);
                if !fit.is_empty() {
                    c.inserted(&input, fit);
                }
                if fit.len() < text.len() {
                    b.stop_signal_emission_by_name("insert-text");
                    if !fit.is_empty() {
                        input.clipping.set(true);
                        // Inserting revalidates `iter` for the caller.
                        b.insert(iter, fit);
                        input.clipping.set(false);
                    }
                }
            });
            let c = cx.clone();
            buffer.connect_delete_range(move |_, start, end| {
                if let Some(input) = c.input.upgrade() {
                    let at = start.offset().min(end.offset());
                    input.lines.borrow_mut().edit(at, at);
                }
                if start != end
                    && let Some(input) = c.user_edit()
                {
                    c.deleted(&input);
                }
            });
            // Text copied from this editor brings its tags when it is pasted,
            // after its paragraphs have their own (which hold `lines` as they
            // are set).
            let c = cx.clone();
            buffer.connect_apply_tag(move |b, _, _, _| {
                if c.input
                    .upgrade()
                    .is_some_and(|i| i.lines.try_borrow().is_ok())
                {
                    b.stop_signal_emission_by_name("apply-tag");
                }
            });
            let c = cx.clone();
            view.connect_paste_clipboard(move |view| {
                if !c.pasting(view.upcast_ref()) {
                    view.stop_signal_emission_by_name("paste-clipboard");
                }
            });
            let c = cx.clone();
            buffer.connect_changed(move |_| {
                if let Some(input) = c.input.upgrade() {
                    input.edited_lines();
                }
                c.changed();
            });
            let c = cx.clone();
            view.connect_preedit_changed(move |_, text| c.preedit_changed(text));
            let c = cx.clone();
            buffer.connect_mark_set(move |b, _, mark| {
                if *mark == b.get_insert() || *mark == b.selection_bound() {
                    c.selection_changed();
                }
            });
            let c = cx.clone();
            buffer.connect_cursor_position_notify(move |_| c.selection_changed());
            // Scrolling the text moves the caret.
            let c = cx.clone();
            let adjustment = scroller.vadjustment();
            adjustment.connect_value_changed(move |_| c.caret_moved());
            // And moves a built-in bar's thumb, as the text's size does.
            let c = cx.clone();
            adjustment.connect_value_changed(move |_| c.scrolled());
            let c = cx.clone();
            adjustment.connect_changed(move |_| c.scrolled());
        }
    }

    // Focus is followed on the window: focus controllers only hear of it
    // while the window is active.
    let c = cx.clone();
    widget.connect_map(move |w| c.watch_window(w));

    // Whether a focus arrives with a press (`selectTextOnFocus`): seen
    // before the editor's own gestures, which focus it.
    let presses = gtk::EventControllerLegacy::new();
    presses.set_propagation_phase(gtk::PropagationPhase::Capture);
    let c = cx.clone();
    presses.connect_event(move |_, event| {
        c.pointer(event);
        glib::Propagation::Proceed
    });
    widget.add_controller(presses);

    // Backspace in an empty input deletes nothing, so no deletion reports
    // it. A return that submits a multiline input is taken here, before the
    // text view inserts a line break.
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let c = cx.clone();
    let area = match editor {
        Editor::Area { view, .. } => Some(view.downgrade()),
        Editor::Line(_) => None,
    };
    keys.connect_key_pressed(move |keys, key, _, modifiers| {
        let Some(input) = c.input.upgrade() else {
            return glib::Propagation::Proceed;
        };
        // A paste that inserted nothing (an empty clipboard) ends here.
        input.pasting.set(false);
        // A key that moves the caret shows it, as typing does.
        blink::restart(&input);
        if input.key.replace(Some((key, modifiers))).is_none() {
            let weak = c.input.clone();
            glib::idle_add_local_once(move || {
                if let Some(input) = weak.upgrade() {
                    input.key.set(None);
                }
            });
        }
        let (editable, submit) = {
            let config = input.config.borrow();
            (config.editable, config.submit())
        };
        if key == gtk::gdk::Key::BackSpace && editable && input.editor.borrow().is_empty() {
            c.key_press("Backspace");
        }
        // Reported as on macOS; the window's keys then leave the field (or
        // dismiss a `closeOnEscape` window), unless plain Escape is cancelling
        // an active input-method composition.
        let plain = !modifiers.intersects(
            gtk::gdk::ModifierType::CONTROL_MASK
                | gtk::gdk::ModifierType::ALT_MASK
                | gtk::gdk::ModifierType::SHIFT_MASK
                | gtk::gdk::ModifierType::SUPER_MASK,
        );
        if key == gtk::gdk::Key::Escape && plain && input.composition.borrow().is_some() {
            if !input.cancelling_composition.replace(true) {
                let weak = c.input.clone();
                glib::idle_add_local_once(move || {
                    if let Some(input) = weak.upgrade() {
                        input.cancelling_composition.set(false);
                    }
                });
            }
            return glib::Propagation::Proceed;
        }
        input.cancelling_composition.set(false);
        if key == gtk::gdk::Key::Escape {
            if input.composition.borrow().is_some() {
                input.cancelling_composition.set(true);
                return glib::Propagation::Proceed;
            }
            if let Some(surface) = c.surface.upgrade() {
                disarm(&surface);
            }
            c.key_press("Escape");
        }
        if editable
            && is_return(key)
            && submits(submit, modifiers)
            && let Some(view) = area.as_ref().and_then(|v| v.upgrade())
            && let Some(event) = keys.current_event()
        {
            // A return that commits a composition belongs to the input
            // method, which has now seen it (the view must not again).
            if !view.im_context_filter_keypress(&event) {
                c.submitted();
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    widget.add_controller(keys);

    let bubble_keys = gtk::EventControllerKey::new();
    let c = cx.clone();
    bubble_keys.connect_key_pressed(move |_, key, _, _| {
        if key == gtk::gdk::Key::Escape
            && let Some(input) = c.input.upgrade()
            && input.cancelling_composition.replace(false)
        {
            c.cancel_composition();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    widget.add_controller(bubble_keys);
}

fn new_editor(multiline: bool) -> Editor {
    if multiline {
        let view = gtk::TextView::new();
        view.set_wrap_mode(gtk::WrapMode::WordChar);
        view.set_accepts_tab(false);
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_has_frame(false);
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroller.set_child(Some(&view));
        Editor::Area { scroller, view }
    } else {
        // GTK gives a bare `GtkText` no role (its entries speak for it),
        // so assistive technologies would skip it.
        Editor::Line(
            gtk::glib::Object::builder::<gtk::Text>()
                .property("accessible-role", gtk::AccessibleRole::TextBox)
                .build(),
        )
    }
}

/// The widget assistive technologies know as the input's text box.
pub(crate) fn editor(view: &NshView) -> Option<gtk::Widget> {
    let input = view.state().input.clone()?;
    Some(input.editor.borrow().widget())
}

/// `Input`.
pub(crate) fn config(surface: &Rc<Surface>, view: &NshView, config: &InputConfig) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    let became_readonly = input.config.borrow().editable && !config.editable;
    let multiline = matches!(&*input.editor.borrow(), Editor::Area { .. });
    if config.multiline != multiline {
        let had_auto_focus = input
            .auto_focus
            .borrow_mut()
            .take()
            .map(|(widget, handler)| widget.disconnect(handler))
            .is_some();
        let old = input.editor.borrow().clone();
        let text = old.text();
        let focused = input.focused.get();
        view.remove_native(&old.host());
        let editor = new_editor(config.multiline);
        if let Some(cx) = input.cx.get() {
            attach(cx, &editor, &input);
        }
        *input.editor.borrow_mut() = editor.clone();
        // A line reports this as a change of its text, which is no edit.
        input.applying.set(true);
        old.release_input_method();
        input.applying.set(false);
        // The tags are the old editor's.
        input.lines.take();
        crate::access::editor_replaced(surface, view, &editor.widget());
        input.replace_text(&text);
        place(view, &input);
        if focused {
            editor.focus();
        } else if had_auto_focus {
            auto_focus(surface, &input, &editor);
        }
    }

    let editor = input.editor.borrow().clone();
    let direction = if config.rtl {
        gtk::TextDirection::Rtl
    } else {
        gtk::TextDirection::Ltr
    };
    let xalign = xalign(config.align, config.rtl);
    let pango_lang = config
        .locale
        .map(|locale| gtk::pango::Language::from_string(locale.as_str()));
    let (purpose, hints) = purpose(config);
    match &editor {
        Editor::Line(t) => {
            t.set_visibility(!config.secure);
            // UIKit's and Android's bullet: GTK's default (●) is twice as large.
            t.set_invisible_char('•');
            t.set_editable(config.editable);
            t.set_alignment(xalign);
            t.set_input_purpose(purpose);
            t.set_input_hints(hints);
            t.set_direction(direction);
            t.pango_context().set_language(pango_lang.as_ref());
        }
        Editor::Area { scroller, view } => {
            // A built-in bar of the app's takes the indicator's place.
            let bar = if config.scrollbar_visible {
                gtk::PolicyType::Automatic
            } else {
                gtk::PolicyType::External
            };
            scroller.set_policy(gtk::PolicyType::Never, bar);
            view.set_editable(config.editable);
            view.set_cursor_visible(config.editable && !config.caret_hidden);
            view.set_justification(match config.align {
                TextAlign::Center => gtk::Justification::Center,
                TextAlign::Justify => gtk::Justification::Fill,
                _ if xalign > 0.5 => gtk::Justification::Right,
                _ => gtk::Justification::Left,
            });
            view.set_input_purpose(purpose);
            view.set_input_hints(hints);
            view.set_direction(direction);
            // GTK 4's GtkTextView builds private LTR/RTL Pango contexts and
            // GtkTextLayout's add_text_attrs() does not forward GtkTextTag's
            // language property to Pango for committed body runs, so only
            // single-line GtkText and the placeholder GtkLabel shape by locale.
        }
    }
    if let Editor::Area { view, .. } = &editor {
        input.lines.borrow_mut().configure(view, &config.style);
    }
    let label = &input.placeholder;
    label.set_label(&config.placeholder);
    label.set_xalign(xalign);
    label.set_direction(direction);
    label.pango_context().set_language(pango_lang.as_ref());
    if config.multiline {
        label.set_yalign(0.0);
        label.set_wrap(true);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        label.set_ellipsize(gtk::pango::EllipsizeMode::None);
    } else {
        label.set_yalign(0.5);
        label.set_wrap(false);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    }

    let mut css = css(config);
    if let Editor::Area { .. } = &editor {
        // The label's lines as high as the typed ones.
        css.push_str(&placeholder_line_height(
            input.lines.borrow().placeholder_height(&config.style),
        ));
    } else if config.style.line_height.0 > 0.0 {
        css.push_str(&placeholder_line_height(config.style.line_height.0));
    }
    if *input.css.borrow() != css {
        input.provider.load_from_string(&css);
        *input.css.borrow_mut() = css;
    }
    *input.config.borrow_mut() = config.clone();
    if became_readonly && input.focused.get() && input.composition.borrow().is_some() {
        reset_im_context(&editor);
        if let Some(cx) = input.cx.get() {
            cx.composition_ended();
            cx.flush_composition();
        }
    }
    report_scroll(surface, view, &input);
    input.update_placeholder();
    place(view, &input);
    let first = !input.configured.replace(true);
    if first && config.auto_focus {
        auto_focus(surface, &input, &editor);
    }
}

/// Reports how far a multiline input's text scrolled while a bar of the
/// app's follows it (`InputConfig::report_scroll`).
fn report_scroll(surface: &Surface, view: &NshView, input: &InputState) {
    if !input.config.borrow().report_scroll {
        return;
    }
    let Editor::Area { scroller, .. } = &*input.editor.borrow() else {
        return;
    };
    let v = scroller.vadjustment();
    let width = px(scroller.width() as f32);
    let (offset, upper, page) = (v.value() as f32, v.upper() as f32, v.page_size() as f32);
    surface.control(|c| {
        c.input_scroll(
            view.id(),
            point(Points::ZERO, px(offset)),
            size(width, px(upper.max(page))),
            size(width, px(page)),
        );
    });
}

/// `Command::ScrollTo` for a multiline input: scrolls its text (a built-in
/// bar's drags).
pub(crate) fn scroll_to(view: &NshView, y: Points) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    if let Editor::Area { scroller, .. } = &*input.editor.borrow() {
        let v = scroller.vadjustment();
        let max = (v.upper() - v.page_size()).max(v.lower());
        v.set_value((y.0 as f64).clamp(v.lower(), max));
    }
}

/// Focuses the editor once it is on screen.
fn auto_focus(surface: &Rc<Surface>, input: &Rc<InputState>, editor: &Editor) {
    let widget = editor.widget();
    if widget.is_mapped() {
        editor.focus();
        return;
    }
    register_auto_focus(surface, input);
    let weak = Rc::downgrade(input);
    let weak_surface = Rc::downgrade(surface);
    let handler = widget.connect_map(move |_| {
        let Some(input) = weak.upgrade() else { return };
        if let Some((widget, handler)) = input.auto_focus.borrow_mut().take() {
            widget.disconnect(handler);
        }
        input.editor.borrow().focus();
        if let Some(surface) = weak_surface.upgrade()
            && !is_changing(&surface)
        {
            flush_held(&surface);
            maybe_disarm(&surface);
        }
    });
    *input.auto_focus.borrow_mut() = Some((widget, handler));
}

/// Places the editor and the placeholder at the content box.
fn place(view: &NshView, input: &InputState) {
    let content = input.content.get().unwrap_or_else(|| {
        let f = view.state().frame;
        Bounds {
            origin: Point {
                x: Points(0.0),
                y: Points(0.0),
            },
            size: Size {
                width: f.size.width,
                height: f.size.height,
            },
        }
    });
    if content.size.width.0 <= 0.0 || content.size.height.0 <= 0.0 {
        return;
    }
    let label = &input.placeholder;
    // The placeholder goes first: hosted widgets are drawn in order.
    match &*input.editor.borrow() {
        Editor::Line(t) => {
            // GTK centers one line in the field's height, as UIKit does;
            // a box shorter than the line grows around its center.
            let min = |w: &gtk::Widget| w.measure(gtk::Orientation::Vertical, -1).0 as f32;
            let height = content
                .size
                .height
                .0
                .max(min(t.upcast_ref()))
                .max(min(label.upcast_ref()));
            let rect = Bounds {
                origin: Point::new(
                    content.origin.x,
                    content.origin.y + (content.size.height - Points(height)) / 2.0,
                ),
                size: Size::new(content.size.width, Points(height)),
            };
            view.set_native(label, rect);
            view.set_native(t, rect);
        }
        Editor::Area {
            scroller,
            view: text,
        } => {
            // GTK's text view leaves its adjustment as it is while it
            // animates a scroll to the caret, and a new line starts one
            // just before the core grows the box for it: the scroll would
            // end a line down, at the old height, with a scroll bar.
            // Ending it lets the allocation coming for the new height set
            // the adjustment up again (and back to the top if everything
            // fits).
            if scroller.height() as f32 != content.size.height.0
                && let Some(adjustment) = text.vadjustment()
            {
                adjustment.set_value(adjustment.value());
            }
            let width = content.size.width.0.max(0.0) as i32;
            let height = label.measure(gtk::Orientation::Vertical, width).0 as f32;
            let config = input.config.borrow();
            let line_height = input.lines.borrow().placeholder_height(&config.style);
            let lift = placeholder_lift(text, label, &config, line_height, width);
            drop(config);
            view.set_native(
                label,
                Bounds {
                    origin: Point::new(content.origin.x, content.origin.y + Points(lift as f32)),
                    size: Size::new(content.size.width, content.size.height.max(Points(height))),
                },
            );
            // A field that shows nothing (an editor's own text sink) may be
            // laid out smaller than a character and its line: scrolling to
            // its caret then never settles, and every input method update
            // moves the caret, and the candidates the input method places
            // at it, by a pixel. It gets room for a line of a character or
            // two (more would move its caret off the editor's), and leaves
            // the pointer to what is under it.
            let invisible = {
                let config = input.config.borrow();
                config.caret_hidden && config.style.color.0 & 0xff == 0
            };
            scroller.set_can_target(!invisible);
            let content = if invisible {
                let line = text.create_pango_layout(Some("Ag")).pixel_size().1
                    + text.pixels_above_lines()
                    + text.pixels_below_lines();
                let line = line as f32;
                Bounds {
                    size: Size::new(
                        content.size.width.max(Points(line * 2.0)),
                        content.size.height.max(Points(line + 2.0)),
                    ),
                    ..content
                }
            } else {
                content
            };
            view.set_native(scroller, content);
        }
    }
}

/// Gives a text view's lines the configured height, on one baseline.
///
/// A text view ignores CSS's `line-height`, so the extra space goes around
/// the text rather than in the line (the caret is as tall as the text
/// between these pixels): above and below a paragraph, all of it between
/// its wrapped parts. A fallback font (CJK in a Latin font) makes a line
/// taller and puts its baseline lower than the main font's, so with the same
/// pixels the first such character typed would move the text down, and past
/// a box of one line's height, which then scrolls to the caret. Such a
/// paragraph has a tag of its own (a paragraph takes the pixels of its first
/// character): a line height factor shrinks its runs around their centers
/// until the baseline is the main font's, and pixels make up the height. A
/// wrapped part of it without the fallback font shrinks too, and stands a
/// little closer to its neighbours.
///
/// Without a `lineHeight` every line takes the main font's height with its
/// line gap, as [`crate::text`] measures the input's box: a text view, like
/// Pango, leaves the gap out. The line height factor then stretches the runs
/// too, as pixels are whole and the gap is not ([`natural_line`]). Here each
/// font in a paragraph has a factor of its own ([`natural_factor`]): one for
/// all would squeeze the lines that hold only the main font. The fonts shrink
/// into the box of one of them ([`leading_font`]), wherever the text wraps, so
/// a new width changes nothing; a wrapped line without that font is then lower
/// than the others.
///
/// GTK gives an input method's composition no line height: one in a taller
/// fallback font makes its own line taller until it is committed, with
/// either kind of line.
#[derive(Default)]
struct LineBoxes {
    /// The text view and what the boxes were measured for.
    measured: Option<(gtk::TextView, gtk::pango::FontDescription, i32)>,
    /// The height of a line without a `lineHeight`.
    natural: f32,
    /// The main font's ascent and height.
    main: (f32, f32),
    /// The fonts seen in text without a `lineHeight`.
    fonts: Vec<(gtk::pango::Font, FontMetrics)>,
    /// The tags of the text that does not have the main font's box.
    tags: Vec<(ParagraphBox, gtk::TextTag)>,
    /// The character range edited, until the buffer says it has changed.
    edited: Option<(i32, i32)>,
}

impl LineBoxes {
    /// Measures the boxes for `style`, unless they are measured already.
    fn configure(&mut self, view: &gtk::TextView, style: &ResolvedTextStyle) {
        let font = crate::text::main_font_description(style);
        let height = style.line_height.0.round() as i32;
        let measured = (view.clone(), font, height);
        if self.measured.as_ref() == Some(&measured) {
            return;
        }
        let table = view.buffer().tag_table();
        for (_, tag) in self.tags.drain(..) {
            table.remove(&tag);
        }
        self.fonts.clear();
        self.main = font_line(view, &measured.1, "Ag");
        let map = view.pango_context().font_map();
        let (line, gap) = map.map_or((self.main.1, 0.0), |map| {
            crate::text::line_height_and_gap(&map, &measured.1)
        });
        self.natural = natural_line(line, gap);
        let main = self.plain_box(height);
        view.set_pixels_above_lines(main.above);
        view.set_pixels_below_lines(main.below);
        view.set_pixels_inside_wrap(main.inside);
        self.measured = Some(measured);
        self.apply(view, 0, view.buffer().line_count() - 1, "");
    }

    /// The box of the lines without a tag, `height` high (0: naturally). The
    /// empty line at the end of a text is always one: it has no character to
    /// tag.
    fn plain_box(&self, height: i32) -> ParagraphBox {
        let height = if height > 0 {
            height
        } else {
            self.natural.round() as i32
        };
        paragraph_box(height, self.main, self.main)
    }

    /// The height of the placeholder's lines in `style`, the one measured.
    fn placeholder_height(&self, style: &ResolvedTextStyle) -> f32 {
        if style.line_height.0 > 0.0 {
            style.line_height.0
        } else {
            self.natural
        }
    }

    /// Notes an edit of the characters from `start` to `end`.
    fn edit(&mut self, start: i32, end: i32) {
        let (start, end) = match self.edited {
            Some((s, e)) => (s.min(start), e.max(end)),
            None => (start, end),
        };
        self.edited = Some((start, end));
    }

    /// Gives the paragraphs `first` to `last` their boxes. `preedit` is the
    /// input method's composition, shown in the caret's paragraph.
    fn apply(&mut self, view: &gtk::TextView, first: i32, last: i32, preedit: &str) {
        let Some((_, font, height)) = self.measured.clone() else {
            return;
        };
        let buffer = view.buffer();
        let caret = buffer.iter_at_mark(&buffer.get_insert()).line();
        let plain = self.plain_box(height);
        for line in first..=last {
            let Some(start) = buffer.iter_at_line(line) else {
                break;
            };
            let mut end = start;
            if !end.ends_line() {
                end.forward_to_line_end();
            }
            let mut text = buffer.text(&start, &end, true).to_string();
            let composing = line == caret && !preedit.is_empty();
            // The boxes, and the character of the paragraph each starts at.
            let boxes = if height > 0 {
                if composing {
                    text.push_str(preedit);
                }
                let metrics = if text.is_ascii() {
                    self.main
                } else {
                    font_line(view, &font, &text)
                };
                vec![(0, paragraph_box(height, self.main, metrics))]
            } else if text.is_ascii() {
                vec![(0, natural_main_box(self.natural, self.main))]
            } else {
                self.natural_boxes(view, &font, &text, composing)
            };
            let mut next = start;
            next.forward_line();
            let tags: Vec<_> = boxes
                .iter()
                .map(|(_, b)| (*b != plain).then(|| self.tag(&buffer, *b)))
                .collect();
            for (i, tag) in tags.iter().enumerate() {
                let mut from = start;
                from.forward_chars(boxes[i].0);
                let mut to = next;
                if let Some((end, _)) = boxes.get(i + 1) {
                    to = start;
                    to.forward_chars(*end);
                }
                // Setting what is set would lay the paragraph out again.
                for (_, other) in &self.tags {
                    if Some(other) != tag.as_ref() {
                        buffer.remove_tag(other, &from, &to);
                    }
                }
                if let Some(tag) = tag {
                    let mut tagged = from;
                    let whole = from.has_tag(tag)
                        && (!tagged.forward_to_tag_toggle(Some(tag)) || tagged >= to);
                    if !whole {
                        buffer.apply_tag(tag, &from, &to);
                    }
                }
            }
        }
    }

    /// The boxes of a paragraph of `text` without a `lineHeight`, each with
    /// the character it starts at. An input method is `composing` in it.
    fn natural_boxes(
        &mut self,
        view: &gtk::TextView,
        font: &gtk::pango::FontDescription,
        text: &str,
        composing: bool,
    ) -> Vec<(i32, ParagraphBox)> {
        let attrs = gtk::pango::AttrList::new();
        attrs.insert(gtk::pango::AttrFontDesc::new(font));
        // Finds the fonts without shaping the text, as a layout would.
        let context = view.pango_context();
        let items = gtk::pango::itemize(&context, text, 0, text.len() as i32, &attrs, None);
        let runs: Vec<_> = items
            .iter()
            .map(|item| (self.font_metrics(item.analysis().font()), item.num_chars()))
            .collect();
        let Some(lead) = leading_font(self.main, &runs) else {
            return vec![(0, natural_main_box(self.natural, self.main))];
        };
        let (mut above, mut below) = natural_pixels(self.natural, self.main, lead);
        let inside = above + below;
        let height = self.natural - inside as f32;
        let font_size = font.size() as f32 / gtk::pango::SCALE as f32;
        let center = shared_center(self.natural, lead, &runs, font_size);
        if composing {
            // GTK does not shrink the composition: its line takes them.
            (above, below) = (0, 0);
        }
        let mut boxes: Vec<(i32, ParagraphBox)> = Vec::new();
        let mut start = 0;
        for (font, chars) in runs {
            let b = ParagraphBox {
                above,
                below,
                inside,
                shrink: natural_factor(height, center, font),
            };
            if boxes.last().is_none_or(|(_, last)| *last != b) {
                boxes.push((start, b));
            }
            start += chars;
        }
        boxes
    }

    /// The metrics of `font`, measured once.
    fn font_metrics(&mut self, font: gtk::pango::Font) -> FontMetrics {
        if let Some((_, metrics)) = self.fonts.iter().find(|(f, _)| *f == font) {
            return *metrics;
        }
        // Every glyph's logical box is as high as the font.
        let (_, logical) = font.glyph_extents(gtk::pango::GLYPH_EMPTY);
        let pixels = |units: i32| units as f32 / gtk::pango::SCALE as f32;
        let metrics = FontMetrics {
            ascent: pixels(-logical.y()),
            height: pixels(logical.height()),
        };
        self.fonts.push((font, metrics));
        metrics
    }

    /// The tag of `paragraph`.
    fn tag(&mut self, buffer: &gtk::TextBuffer, paragraph: ParagraphBox) -> gtk::TextTag {
        if let Some((_, tag)) = self.tags.iter().find(|(p, _)| *p == paragraph) {
            return tag.clone();
        }
        let tag = gtk::TextTag::builder()
            .pixels_above_lines(paragraph.above)
            .pixels_below_lines(paragraph.below)
            .pixels_inside_wrap(paragraph.inside)
            .build();
        if paragraph.shrink != 1.0 {
            tag.set_property("line-height", paragraph.shrink);
        }
        buffer.tag_table().add(&tag);
        self.tags.push((paragraph, tag.clone()));
        tag
    }
}

/// The ascent and height of a line of `text` in `font`, with its fallback
/// fonts.
fn font_line(view: &gtk::TextView, font: &gtk::pango::FontDescription, text: &str) -> (f32, f32) {
    let layout = view.create_pango_layout(Some(text));
    layout.set_font_description(Some(font));
    let pixels = |units: i32| units as f32 / gtk::pango::SCALE as f32;
    (pixels(layout.baseline()), pixels(layout.size().1))
}

/// How high a font's text is.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FontMetrics {
    ascent: f32,
    height: f32,
}

impl FontMetrics {
    /// How far its center, which a line height factor leaves in place, is
    /// above the baseline.
    fn center(&self) -> f32 {
        self.ascent - self.height / 2.0
    }
}

/// What puts a paragraph's lines on the main font's baseline.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ParagraphBox {
    /// Pixels above and below it.
    above: i32,
    below: i32,
    /// Pixels between its wrapped lines.
    inside: i32,
    /// The factor of its runs' heights.
    shrink: f32,
}

/// The height of a line without a `lineHeight` in a font `height` high that
/// asks for `gap` between lines.
///
/// A text view rounds a paragraph's height. Where the gap would only make it
/// round up past the line's own height, the line stays just below that:
/// the lines of a text would else not fit the box measured for them. A
/// hundredth of a pixel does not count: layout rounds that box too.
fn natural_line(height: f32, gap: f32) -> f32 {
    let line = height + gap;
    let whole = height.round().max((line + 0.01).floor());
    // Half a pixel rounds up; Pango rounds to 1/1024 of one.
    line.min(whole + 0.49).max(height)
}

/// The box of text in the `main` font (ascent, height) alone, in lines
/// `height` high without a `lineHeight`.
fn natural_main_box(height: f32, main: (f32, f32)) -> ParagraphBox {
    ParagraphBox {
        above: 0,
        below: 0,
        inside: 0,
        shrink: height / main.1.max(1.0),
    }
}

/// The font that sets the box of a paragraph's lines, the others shrinking
/// into it, from its `runs` and their characters: the highest one, as the
/// Chinese of a text with a few Latin words. The `main` one (ascent, height)
/// where so much stands without the highest that it may fill a line, which
/// would lose its spacing.
fn leading_font(main: (f32, f32), runs: &[(FontMetrics, i32)]) -> Option<FontMetrics> {
    // About 8 em of Latin text: a wrapped line has room for more.
    const SHORT: i32 = 16;
    let fonts = runs.iter().map(|(font, _)| *font);
    let highest = fonts.clone().max_by(|a, b| a.height.total_cmp(&b.height))?;
    let longest = longest_without(highest, runs);
    let main = fonts.clone().find(|font| font.height == main.1);
    Some(main.filter(|_| longest > SHORT).unwrap_or(highest))
}

/// The pixels above and below the lines of a paragraph, part of their
/// `height`, that put its `lead` font on the `main` font's baseline, to a
/// quarter of a pixel. The main font itself needs none.
fn natural_pixels(height: f32, main: (f32, f32), lead: FontMetrics) -> (i32, i32) {
    if lead.height == main.1 {
        return (0, 0);
    }
    // Each pixel on one side moves the center of the rest by half of one.
    let off = 2.0 * (lead.center() - (main.0 - main.1 / 2.0));
    // The rest reaches from the baseline at least: pixels stay on their side.
    let baseline = main.0 + (height - main.1) / 2.0;
    let most = if off > 0.0 {
        height - baseline
    } else {
        baseline
    };
    let pixels = off.abs().min(most).round() as i32;
    if off > 0.0 { (0, pixels) } else { (pixels, 0) }
}

/// The center above the baseline of a paragraph's lines, `line` high: that of
/// the `lead` font. A higher font whose center is far from it, as Chinese
/// beside Liberation Mono, has little left of its height, and lines of it
/// alone would overlap. Where so much of it stands together that it may fill a
/// line, the center moves towards the higher font's, up to halfway: it gets
/// what the lead loses.
fn shared_center(line: f32, lead: FontMetrics, runs: &[(FontMetrics, i32)], font_size: f32) -> f32 {
    // Chinese characters are an em wide, and a little lower than one.
    const SHORT: i32 = 8;
    let least = 0.95 * font_size;
    let fonts = runs.iter().map(|(font, _)| *font);
    let highest = fonts.max_by(|a, b| a.height.total_cmp(&b.height));
    let Some(highest) = highest.filter(|font| *font != lead) else {
        return lead.center();
    };
    if longest_without(lead, runs) <= SHORT {
        return lead.center();
    }
    let away = highest.center() - lead.center();
    // A line loses the distance to its center on both sides.
    let short = least - (line - 2.0 * away.abs());
    lead.center() + (short / 2.0).clamp(0.0, away.abs() / 2.0).copysign(away)
}

/// The most characters that stand together in `runs` without `font`.
fn longest_without(font: FontMetrics, runs: &[(FontMetrics, i32)]) -> i32 {
    let (mut longest, mut stretch) = (0, 0);
    for (other, chars) in runs {
        stretch = if *other == font { 0 } else { stretch + chars };
        longest = longest.max(stretch);
    }
    longest
}

/// The line height factor of `font` in a paragraph whose lines are `height`
/// high around `center` above the baseline ([`shared_center`]). The factor
/// scales a run around its own center.
fn natural_factor(height: f32, center: f32, font: FontMetrics) -> f32 {
    // A line reaches to its baseline, also from a run scaled off it.
    let scaled = height.min(2.0 * (height - center.abs())).max(1.0);
    // As much as fits on either side of its center; 0 is no factor.
    let half = (scaled / 2.0 - (center - font.center()).abs()).max(0.0);
    let factor = (2.0 * half / font.height.max(1.0)).max(0.01);
    if font.center() == center {
        return factor;
    }
    factor.min(1.0)
}

/// The box of a paragraph whose line has `metrics` (ascent, height) among
/// lines `height` high of the `main` font: that font stands centered, with
/// no pixels if it is taller. Pixels are whole,
/// rounded as the text view rounds its lines (`pixel_size` rounds up); the
/// shrinking is not, for the baselines to meet exactly.
fn paragraph_box(height: i32, main: (f32, f32), metrics: (f32, f32)) -> ParagraphBox {
    let baseline = ((height - main.1.round() as i32).max(0) / 2) as f32 + main.0;
    // A run shrinks around its center, half of it off its ascent.
    let excess = (metrics.0 - baseline).max(0.0);
    let shrunk = (metrics.1 - 2.0 * excess).max(1.0);
    let above = (baseline - metrics.0).max(0.0).round() as i32;
    let below = (height - above - shrunk.round() as i32).max(0);
    ParagraphBox {
        above,
        below,
        inside: above + below,
        shrink: shrunk / metrics.1.max(1.0),
    }
}

/// How far to move a multiline placeholder for its first line to stand on
/// the first typed line's baseline. A label's line with a fallback font
/// (CJK in a Latin font) sits lower than the font's own: each run is
/// centered in the line height around its own font, and the line starts at
/// the highest of them. Measured from the config, as the label only takes
/// the style sheet's font and line height on its next frame.
fn placeholder_lift(
    text: &gtk::TextView,
    label: &gtk::Label,
    config: &InputConfig,
    line_height: f32,
    width: i32,
) -> i32 {
    let font = crate::text::main_font_description(&config.style);
    let baseline = |layout: gtk::pango::Layout| {
        layout.set_font_description(Some(&font));
        layout.baseline() as f32 / gtk::pango::SCALE as f32
    };
    let typed = baseline(text.create_pango_layout(Some("Ag")));
    let layout = label.create_pango_layout(Some(&config.placeholder));
    layout.set_width(width.saturating_mul(gtk::pango::SCALE));
    layout.set_wrap(gtk::pango::WrapMode::WordChar);
    let attrs = gtk::pango::AttrList::new();
    attrs.insert(gtk::pango::AttrInt::new_line_height_absolute(
        (line_height * gtk::pango::SCALE as f32) as i32,
    ));
    layout.set_attributes(Some(&attrs));
    (typed + text.pixels_above_lines() as f32 - baseline(layout)).round() as i32
}

/// The horizontal alignment of the text (0: left, 1: right).
fn xalign(align: TextAlign, rtl: bool) -> f32 {
    match align {
        TextAlign::Center => 0.5,
        TextAlign::Right => 1.0,
        TextAlign::Left | TextAlign::Justify => 0.0,
        TextAlign::Auto if rtl => 1.0,
        TextAlign::Auto => 0.0,
    }
}

/// What the input method is told about the field.
fn purpose(config: &InputConfig) -> (gtk::InputPurpose, gtk::InputHints) {
    let purpose = match (config.secure, config.keyboard) {
        (true, KeyboardType::Number) => gtk::InputPurpose::Pin,
        (true, _) => gtk::InputPurpose::Password,
        (false, KeyboardType::Default) => gtk::InputPurpose::FreeForm,
        (false, KeyboardType::Number) => gtk::InputPurpose::Digits,
        (false, KeyboardType::Decimal | KeyboardType::Numeric) => gtk::InputPurpose::Number,
        (false, KeyboardType::NumbersAndPunctuation) => gtk::InputPurpose::FreeForm,
        (false, KeyboardType::Email) => gtk::InputPurpose::Email,
        (false, KeyboardType::Phone) => gtk::InputPurpose::Phone,
        (false, KeyboardType::Url) => gtk::InputPurpose::Url,
    };
    // A visible password is typed as it is: never capitalized, checked,
    // completed or learned.
    let password = config.visible_password();
    let mut hints = match config.auto_capitalize {
        _ if password => gtk::InputHints::NONE,
        AutoCapitalize::None => gtk::InputHints::NONE,
        AutoCapitalize::Sentences => gtk::InputHints::UPPERCASE_SENTENCES,
        AutoCapitalize::Words => gtk::InputHints::UPPERCASE_WORDS,
        AutoCapitalize::Characters => gtk::InputHints::UPPERCASE_CHARS,
    };
    hints |= if config.auto_correct && !password {
        gtk::InputHints::SPELLCHECK | gtk::InputHints::WORD_COMPLETION
    } else {
        gtk::InputHints::NO_SPELLCHECK
    };
    if config.secure || password {
        hints |= gtk::InputHints::PRIVATE;
    }
    (purpose, hints)
}

/// The input's style sheet: GTK's decoration off (the view draws the
/// node's), the font and colors of the config on.
fn css(config: &InputConfig) -> String {
    use std::fmt::Write;
    let s = &config.style;
    let css_color = |c| crate::decor::rgba(c).to_str().to_string();
    let color = css_color(s.color);
    let mut font = String::new();
    if let Some(families) = s.font_family.and_then(|f| css_families(&f.name())) {
        let _ = write!(font, "font-family: {families}; ");
    }
    let _ = write!(
        font,
        "font-size: {}px; font-weight: {}; font-style: {}; letter-spacing: {}px;",
        s.font_size.0,
        s.font_weight,
        if s.italic { "italic" } else { "normal" },
        s.letter_spacing.0,
    );
    let mut features = s.font_feature_settings.effective(s.font_variant).peekable();
    if features.peek().is_some() {
        font.push_str(" font-feature-settings: ");
        for (i, (tag, value)) in features.enumerate() {
            if i != 0 {
                font.push_str(", ");
            }
            let tag = std::str::from_utf8(&tag).expect("validated ASCII tag");
            let _ = write!(font, "\"{tag}\" {value}");
        }
        font.push(';');
    }
    if s.font_variation_settings != Default::default() {
        let _ = write!(
            font,
            " font-variation-settings: {};",
            s.font_variation_settings.css()
        );
    }
    let caret = if config.caret_hidden {
        "transparent".to_owned()
    } else {
        config.caret_color.map_or_else(|| color.clone(), css_color)
    };
    let placeholder = config
        .placeholder_color
        .map_or_else(|| format!("alpha({color}, 0.5)"), css_color);
    let mut css = format!(
        "text, textview, textview > text, scrolledwindow, label.nsh-placeholder {{ \
         background: none; border: none; box-shadow: none; outline: none; padding: 0; \
         margin: 0; min-height: 0; min-width: 0; color: {color}; caret-color: {caret}; \
         -gtk-secondary-caret-color: {caret}; {font} }}\n\
         label.nsh-placeholder {{ color: {placeholder}; opacity: 1; }}\n\
         text.nsh-composing, textview.nsh-composing, textview.nsh-composing > text, \
         text.nsh-caret-off, textview.nsh-caret-off, textview.nsh-caret-off > text {{ \
         caret-color: transparent; \
         -gtk-secondary-caret-color: transparent; }}\n"
    );
    // Always set: GTK themes draw the selection with the background this
    // sheet clears, and hide it while the window is in the backdrop. iOS
    // tints it with the system blue when there is no `selectionColor`; a
    // translucent one is drawn as written.
    let selection = css_color(nsh_core::selection::highlight_color(
        config
            .selection_color
            .unwrap_or(nsh_core::Color(0x007a_ffff)),
        nsh_core::geometry::percentage(0.3),
    ));
    let _ = writeln!(
        css,
        "text > selection, textview > text > selection, \
         text > selection:backdrop, textview > text > selection:backdrop {{ \
         background-color: {selection}; color: {color}; }}"
    );
    css
}

/// The rule that makes the placeholder's lines `height` pixels high.
fn placeholder_line_height(height: f32) -> String {
    format!("label.nsh-placeholder {{ line-height: {height}px; }}\n")
}

/// A `fontFamily` as a CSS family list, with the names [`crate::text`]
/// maps; `None` for the desktop's UI font, which GTK widgets use without
/// one (`gtk-font-name`).
fn css_families(name: &str) -> Option<String> {
    let families: Vec<String> = name
        .split(',')
        .map(|f| f.trim().trim_matches(['"', '\'']))
        .filter(|f| !f.is_empty())
        .filter_map(|f| match f {
            "system-ui" | "sans-serif" | "ui-sans-serif" => None,
            "ui-monospace" | "monospace" => Some("monospace".to_owned()),
            "ui-serif" | "serif" => Some("serif".to_owned()),
            f => Some(format!("\"{}\"", f.replace(['"', '\\'], ""))),
        })
        .collect();
    (!families.is_empty()).then(|| families.join(", "))
}

/// The text input `view` holds now (`None`: it is no input).
#[cfg(feature = "dev")]
pub(crate) fn current_text(view: &NshView) -> Option<String> {
    let input = view.state().input.clone()?;
    let text = input.editor.borrow().text();
    Some(text)
}

/// Whether the input `view` inserts what is pasted (`pasteBehavior`).
#[cfg(feature = "dev")]
pub(crate) fn pastes_text(view: &NshView) -> bool {
    view.state().input.clone().is_some_and(|input| {
        input.config.borrow().paste_behavior == nsh_core::PasteBehavior::Insert
    })
}

/// `InputValue`: JS's text, unless the user typed since JS saw `count`.
/// True when it is dropped as stale: a selection JS set with it is stale
/// too.
pub(crate) fn value(view: &NshView, text: &str, count: u32) -> bool {
    let Some(input) = view.state().input.clone() else {
        return false;
    };
    if count < input.count.get() {
        return true;
    }
    if input.editor.borrow().text() == text {
        return false;
    }
    if input.composition.borrow().is_some() {
        *input.held.borrow_mut() = Some((text.to_owned(), count));
        return false;
    }
    input.replace_text(text);
    false
}

/// The view's animated values changed (a frame of a native animation):
/// applies an animated text color to the editor.
pub(crate) fn animated(view: &NshView) {
    let (input, color) = {
        let s = view.state();
        let Some(input) = s.input.clone() else { return };
        (input, s.anim.color)
    };
    if input.anim_color.replace(color) == color {
        return;
    }
    let css = color.map_or_else(String::new, |c| {
        let c = crate::decor::rgba(c).to_str();
        format!("text, textview, textview > text {{ color: {c}; }}")
    });
    input.color_provider.load_from_string(&css);
}

/// `InputContent`.
pub(crate) fn content(view: &NshView, content: Bounds<Points>) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    input.content.set(Some(content));
    place(view, &input);
    // The text wraps again once GTK lays the editor out at its new size
    // (before idle callbacks run).
    if let Some(cx) = input.cx.get() {
        let c = cx.clone();
        glib::idle_add_local_once(move || c.caret_moved());
    }
}

/// An input accessory inserted into `parent`. There is no software
/// keyboard to show it over on the desktop, so it stays unmounted.
pub(crate) fn accessory(_surface: &Rc<Surface>, _parent: &NshView, child: &NshView) {
    log::debug!("input accessory {} is not shown on Linux", child.id());
}

/// Cancels an active input-method composition in the focused input under
/// `host`, returning `true` when one was active.
pub(crate) fn cancel_composition_in(host: &NshView) -> bool {
    let Some(focus) = host.root().and_then(|r| r.focus()) else {
        return false;
    };
    let Some(view) = focus
        .ancestor(NshView::static_type())
        .and_then(|v| v.downcast::<NshView>().ok())
    else {
        return false;
    };
    let Some(input) = view.state().input.clone() else {
        return false;
    };
    input.cx.get().is_some_and(Ctx::cancel_composition)
}

/// Resets the GTK input-method context attached to `editor` (both multiline
/// `gtk::TextView` and single-line `gtk::Text`).
fn reset_im_context(editor: &Editor) {
    match editor {
        Editor::Area { view, .. } => view.reset_im_context(),
        Editor::Line(text) => {
            for item in text.observe_controllers().into_iter().flatten() {
                if let Ok(controller) = item.downcast::<gtk::EventControllerKey>()
                    && let Some(im) = controller.im_context()
                {
                    im.reset();
                }
            }
        }
    }
}

#[cfg(all(test, feature = "dev"))]
pub(crate) fn use_simple_im_for_test(view: &NshView) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    let widget = input.editor.borrow().widget();
    for item in widget.observe_controllers().into_iter().flatten() {
        if let Ok(controller) = item.downcast::<gtk::EventControllerKey>()
            && let Some(im) = controller.im_context()
            && let Ok(multi) = im.downcast::<gtk::IMMulticontext>()
        {
            multi.set_context_id(Some("gtk-im-context-simple"));
        }
    }
}

#[cfg(all(test, feature = "dev"))]
pub(crate) fn native_preedit_for_test(view: &NshView) -> String {
    let Some(input) = view.state().input.clone() else {
        return String::new();
    };
    let widget = input.editor.borrow().widget();
    for item in widget.observe_controllers().into_iter().flatten() {
        if let Ok(controller) = item.downcast::<gtk::EventControllerKey>()
            && let Some(im) = controller.im_context()
        {
            let (preedit, _, _) = im.preedit_string();
            return preedit.to_string();
        }
    }
    String::new()
}

/// Whether `view`'s input is multiline (false for a view with none).
pub(crate) fn multiline(view: &NshView) -> bool {
    view.state()
        .input
        .as_ref()
        .is_some_and(|input| input.config.borrow().multiline)
}

/// Whether an input method is composing in `view`.
pub(crate) fn is_composing(view: &NshView) -> bool {
    view.state()
        .input
        .as_ref()
        .is_some_and(|i| i.composition.borrow().is_some())
}

#[cfg(all(test, feature = "dev"))]
pub(crate) fn is_composing_for_test(view: &NshView) -> bool {
    is_composing(view)
}

/// `focus()`.
pub(crate) fn focus(view: &NshView) {
    let input = view.state().input.clone();
    if let Some(input) = input {
        input.editor.borrow().focus();
    }
}

/// `blur()`.
pub(crate) fn blur(view: &NshView) {
    let input = view.state().input.clone();
    if let Some(input) = input {
        unfocus(&input.editor.borrow().widget());
    }
}

/// Unfocuses whatever input or focus stop of the surface has focus, in any
/// of its windows (the main one and the app's own).
pub(crate) fn blur_all(surface: &Rc<Surface>) {
    let mut roots = vec![surface.root.clone()];
    roots.extend(crate::window::roots(surface).into_iter().map(|(_, r)| r));
    for root in roots {
        blur_in(root.upcast_ref());
    }
    if !has_pending(surface) {
        disarm(surface);
    }
}

/// Unfocuses the input under `root` that has its window's focus, if any.
pub(crate) fn blur_in(root: &gtk::Widget) {
    if let Some(window) = root.root()
        && let Some(focus) = window.focus()
        && (focus.is::<gtk::Text>() || focus.is::<gtk::TextView>())
        && focus.is_ancestor(root)
    {
        window.set_focus(None::<&gtk::Widget>);
    }
}

/// Reports any pending edit of the focused input under `root` before the
/// main loop reaches idle, so a shortcut, menu item or press that keeps the
/// field focused sees the text already typed.
pub(crate) fn flush_in(root: &gtk::Widget) {
    if let Some(cx) = root
        .root()
        .and_then(|window| window.focus())
        .filter(|focus| focus.is_ancestor(root))
        .and_then(|focus| focus.ancestor(NshView::static_type()))
        .and_downcast::<NshView>()
        .and_then(|view| view.state().input.as_ref()?.cx.get().cloned())
    {
        cx.flush_change();
    }
}

/// Reports edits GTK queued for idle before a reload's engine barrier.
pub(crate) fn flush_changes(surface: &Rc<Surface>) {
    let views: Vec<_> = surface.mounter.borrow().views.values().cloned().collect();
    for view in views {
        let input = view.state().input.clone();
        if let Some(input) = input {
            let context = Ctx {
                surface: Rc::downgrade(surface),
                view: view.downgrade(),
                input: Rc::downgrade(&input),
            };
            context.flush_change();
            let ending_composition = input.composition_idle.borrow().is_some();
            if ending_composition {
                context.flush_composition();
            }
        }
    }
}

/// `setSelection` (UTF-16 offsets).
pub(crate) fn set_selection(view: &NshView, start: u32, end: u32) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    let editor = input.editor.borrow().clone();
    let text = editor.text();
    editor.select(
        utf16_to_char(&text, start) as i32,
        utf16_to_char(&text, end) as i32,
    );
}

/// `Command::SetSelectionAt`: the caret where a click at `at` (the view's
/// coordinates) would put it. Nothing while the input is not edited, nor
/// over the text its focus just selected (`selectTextOnFocus`), as a
/// click's.
pub(crate) fn place_caret(view: &NshView, at: Point<Points>) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    if !input.focused.get() {
        return;
    }
    let editor = input.editor.borrow().clone();
    let (start, end) = editor.selection();
    if input.config.borrow().select_text_on_focus
        && start == 0
        && end > 0
        && end as usize == editor.text().chars().count()
    {
        return;
    }
    // What is composed stays where it was typed, as under a click.
    commit_composition(view);
    let at = gtk::graphene::Point::new(at.x.0, at.y.0);
    if let Some(at) = view.compute_point(&editor.widget(), &at) {
        let caret = editor.index_at(at.x(), at.y());
        editor.select(caret, caret);
    }
}

/// `Command::CommitComposition`: GTK resets the input method, as it does
/// when the focus leaves or the text changes under it, and the input method
/// ends its preedit there (`preedit_changed`), committing it or dropping it
/// as on a blur. A value JS wrote during the composition replaces what was
/// composed now rather than at that end: a commit coming then would be a
/// newer edit, and the value would be dropped as stale.
pub(crate) fn commit_composition(view: &NshView) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    if input.composition.borrow().is_none() {
        return;
    }
    let held = input.held.borrow_mut().take();
    // Not borrowed while GTK resets: the input method's signals come back here.
    let editor = input.editor.borrow().clone();
    let widget: &gtk::Widget = match &editor {
        Editor::Line(t) => t.upcast_ref(),
        Editor::Area { view, .. } => view.upcast_ref(),
    };
    if let Some(im) = im_context(widget) {
        im.reset();
    }
    if let Some((text, count)) = held
        && count >= input.count.get()
    {
        input.replace_text(&text);
    }
}

/// Whether the input method of the field `focus` (an input's editor or a
/// widget in it) takes the key `event`, offered before the app's bindings,
/// which run in the capture phase and would otherwise take it from the
/// field ([`crate::key_focus::press`]). A key it only types as the
/// character the key names is not taken ([`takes_typing_key`]), save in a
/// masked field: a password's characters are typed, whichever binding claims
/// them, as on macOS and Windows. False for a widget of no input, or a
/// read-only one (whose editor has no input method).
pub(crate) fn input_method_takes(focus: &gtk::Widget, event: &gtk::gdk::Event) -> bool {
    let Some(view) = focus
        .ancestor(NshView::static_type())
        .and_downcast::<NshView>()
    else {
        return false;
    };
    let Some(input) = view.state().input.clone() else {
        return false;
    };
    // Not borrowed while the input method runs: its signals come back here.
    let editor = input.editor.borrow().widget();
    if editor != *focus && !focus.is_ancestor(&editor) {
        return false;
    }
    let Some(im) = im_context(&editor) else {
        return false;
    };
    let secure = input.config.borrow().secure;
    let composing = || input.composition.borrow().is_some();
    let typed = event
        .downcast_ref::<gtk::gdk::KeyEvent>()
        .and_then(|key| key.keyval().to_unicode())
        .filter(|c| !c.is_control());
    match typed {
        Some(typed) if !secure && !composing() => takes_typing_key(&im, event, typed, composing),
        // A key that types nothing, a password's, or one of a composition the
        // field shows.
        _ => im.filter_keypress(event),
    }
}

/// Whether `im` does more with the key `event` than type `typed`, the
/// character the key names. An input method's contexts report such a key as
/// taken too: they commit its character themselves (GTK's own does, and the
/// Fcitx and IBus modules hand it what their input method leaves), so what
/// they return says nothing about a composition. What they commit does: the
/// commits are kept from the field until one is not `typed`, and that one
/// and what follows reach the field as they come. `composing` is whether
/// the field shows a composition, which the key may start.
fn takes_typing_key(
    im: &gtk::IMContext,
    event: &gtk::gdk::Event,
    typed: char,
    composing: impl Fn() -> bool,
) -> bool {
    /// The field's own `commit` handlers, blocked, and the one watching.
    struct Watch {
        watching: Option<glib::SignalHandlerId>,
        /// `typed`, committed and kept from the field.
        kept: Option<glib::GString>,
    }
    /// Gives the field its commits back.
    fn end(im: &gtk::IMContext, watch: &RefCell<Watch>) {
        let watching = watch.borrow_mut().watching.take();
        if let Some(watching) = watching {
            // First: only blocked handlers may be unblocked.
            im.disconnect(watching);
            block_commits(im, false);
        }
    }
    let commit = |im: &gtk::IMContext, text: &str| im.emit_by_name::<()>("commit", &[&text]);

    let watch = Rc::new(RefCell::new(Watch {
        watching: None,
        kept: None,
    }));
    block_commits(im, true);
    let watching = im.connect_commit({
        let watch = watch.clone();
        move |im, text| {
            let plain = text.chars().eq([typed]);
            if plain && watch.borrow().kept.is_none() {
                watch.borrow_mut().kept = Some(text.into());
                return;
            }
            // The input method's own text: the key is its.
            end(im, &watch);
            let kept = watch.borrow_mut().kept.take();
            if let Some(kept) = kept {
                commit(im, &kept);
            }
            commit(im, text);
        }
    });
    watch.borrow_mut().watching = Some(watching);
    let taken = im.filter_keypress(event);
    end(im, &watch);
    let kept = watch.borrow_mut().kept.take();
    match kept {
        // Typed, and a composition started after it.
        Some(kept) if composing() => {
            commit(im, &kept);
            true
        }
        Some(_) => false,
        None => taken,
    }
}

/// Blocks or unblocks every handler of `im`'s `commit`: the editor's, whose
/// id GTK keeps to itself.
fn block_commits(im: &gtk::IMContext, block: bool) {
    let commit = glib::subclass::SignalId::lookup("commit", gtk::IMContext::static_type())
        .expect("GtkIMContext has a commit signal");
    let matched = if block {
        glib::gobject_ffi::g_signal_handlers_block_matched
    } else {
        glib::gobject_ffi::g_signal_handlers_unblock_matched
    };
    // SAFETY: a live object and a signal of its class; with the id alone in
    // the mask, the other arguments are not read.
    unsafe {
        matched(
            im.as_ptr().cast(),
            glib::gobject_ffi::G_SIGNAL_MATCH_ID,
            commit.into_glib(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
    }
}

/// The input method context of an editor (`gtk::Text`, `gtk::TextView`).
/// GTK keeps it private and hands it to the editor's own key controller
/// (`gtk_event_controller_key_set_im_context`) while it is editable. It is
/// reset here rather than through `gtk_text_view_reset_im_context`, which
/// `gtk::Text` has no public counterpart of, and which resets only after
/// a key the input method took (`im-update`), not a composition that
/// reached the editor without one.
pub(crate) fn im_context(editor: &gtk::Widget) -> Option<gtk::IMContext> {
    let controllers = editor.observe_controllers();
    (0..controllers.n_items()).find_map(|i| {
        controllers
            .item(i)
            .and_downcast::<gtk::EventControllerKey>()?
            .im_context()
    })
}

/// `Command::InsertText`: `text` in place of the selection, as the user's
/// edit, through the editors' own keybinding signals, so GTK records it in
/// the undo history (`gtk_editable_insert_text` from outside an edit would
/// clear it, as a new `value` does). The input's handlers see it as a
/// paste: `maxLength` clips it, `onChangeText` reports it, no key does. A
/// text view inserts in one user action, one undo step; a line records a
/// replaced selection as its own step, as its own paste does.
pub(crate) fn insert_text(view: &NshView, text: &str) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    let (editable, multiline) = {
        let config = input.config.borrow();
        (config.editable, config.multiline)
    };
    if !editable {
        log::warn!("insertText: the input is read-only");
        return;
    }
    if input.composition.borrow().is_some() {
        // The input method's text would be committed around it.
        log::warn!("insertText: an input method is composing; nothing inserted");
        return;
    }
    let text = nsh_core::text_edit::pasted(text, multiline);
    let editor = input.editor.borrow().clone();
    // Neither the deletion nor the insertion types a key.
    input.pasting.set(true);
    match &editor {
        Editor::Line(t) => {
            if t.selection_bounds().is_some() {
                t.emit_by_name::<()>("delete-from-cursor", &[&gtk::DeleteType::Chars, &1i32]);
            }
            if !text.is_empty() {
                t.emit_by_name::<()>("insert-at-cursor", &[&text]);
            }
        }
        Editor::Area { view, .. } => {
            let buffer = view.buffer();
            buffer.begin_user_action();
            buffer.delete_selection(true, view.is_editable());
            if !text.is_empty() {
                buffer.insert_interactive_at_cursor(&text, view.is_editable());
            }
            buffer.end_user_action();
            view.scroll_mark_onscreen(&buffer.get_insert());
        }
    }
    input.pasting.set(false);
}

/// Return or Enter.
fn is_return(key: gtk::gdk::Key) -> bool {
    use gtk::gdk::Key;
    matches!(key, Key::Return | Key::KP_Enter | Key::ISO_Enter)
}

/// Whether a return with `modifiers` submits a multiline input whose
/// return does `behavior`: Shift+Return and Alt+Return insert a line break
/// all the same, as in desktop chat apps.
fn submits(behavior: SubmitBehavior, modifiers: gtk::gdk::ModifierType) -> bool {
    use gtk::gdk::ModifierType as M;
    behavior != SubmitBehavior::Newline && !modifiers.intersects(M::SHIFT_MASK | M::ALT_MASK)
}

/// Whether `key` types (a character, or a line break), replacing the
/// selection rather than deleting it.
fn types(key: gtk::gdk::Key, modifiers: gtk::gdk::ModifierType) -> bool {
    use gtk::gdk::ModifierType as M;
    let shortcut = modifiers.intersects(M::CONTROL_MASK | M::ALT_MASK | M::SUPER_MASK);
    !shortcut && (is_return(key) || key.to_unicode().is_some_and(|c| !c.is_control()))
}

/// Whether `key` is Undo or Redo (Ctrl+Z, Ctrl+Shift+Z, Ctrl+Y), whose
/// edits type no key.
fn undoes(key: gtk::gdk::Key, modifiers: gtk::gdk::ModifierType) -> bool {
    use gtk::gdk::{Key, ModifierType as M};
    modifiers.contains(M::CONTROL_MASK) && matches!(key.to_lower(), Key::z | Key::y)
}

/// The caret, in characters, of `text` on one line that is nearest to `x`:
/// `caret_x` is where the caret at a character is, which costs as much as
/// the text is long. Of carets at one place, the first: Pango puts the ones
/// inside a cluster (an emoji's parts) at its start.
fn nearest_caret(text: &str, x: f32, caret_x: impl Fn(i32) -> f32) -> i32 {
    let length = text.chars().count() as i32;
    // The blocks of the right-to-left scripts, whose digits Pango calls
    // neutral though groups of them go right to left, and the characters
    // that set a direction.
    let right_to_left = |c: char| match c {
        '\u{590}'..='\u{8ff}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {
            true
        }
        _ if c.is_ascii() => false,
        _ => gtk::pango::find_base_dir(c.encode_utf8(&mut [0; 4])) == gtk::pango::Direction::Rtl,
    };
    // Carets left to right in the order of the text are bisected. The ends
    // tell a right-to-left paragraph of digits and punctuation.
    if caret_x(0) <= caret_x(length) && !text.chars().any(right_to_left) {
        // The first caret at `x` or after it, `length` when there is none.
        let first_from = |x: f32| {
            let (mut low, mut high) = (0, length);
            while low < high {
                let middle = (low + high) / 2;
                if caret_x(middle) < x {
                    low = middle + 1;
                } else {
                    high = middle;
                }
            }
            low
        };
        let after = first_from(x);
        if after == 0 {
            return 0;
        }
        let before = caret_x(after - 1);
        return if x - before < caret_x(after) - x {
            first_from(before)
        } else {
            after
        };
    }
    // The end first: past the text is its end, wherever else a caret is there.
    let mut nearest = (length, (caret_x(length) - x).abs());
    for at in 0..length {
        let distance = (caret_x(at) - x).abs();
        if distance < nearest.1 {
            nearest = (at, distance);
        }
    }
    nearest.0
}

/// The key an insertion reports (`onKeyPress`).
fn key_of(text: &str) -> &str {
    if text == "\n" { "Enter" } else { text }
}

/// The UTF-16 offset of character `chars` of `s` (clamped to its end).
fn char_to_utf16(s: &str, chars: usize) -> u32 {
    s.chars().take(chars).map(char::len_utf16).sum::<usize>() as u32
}

/// The character offset of UTF-16 offset `units` of `s`: an offset inside
/// a surrogate pair moves past the pair; one past the end clamps.
fn utf16_to_char(s: &str, units: u32) -> usize {
    let mut at = 0;
    for (i, c) in s.chars().enumerate() {
        if at >= units as usize {
            return i;
        }
        at += c.len_utf16();
    }
    s.chars().count()
}

// --- Focus fence & held input -----------------------------------------------

#[derive(Default)]
struct Focus {
    changing: usize,
    replaying: bool,
    armed: bool,
    after: u64,
    pending: VecDeque<Held>,
    auto_focus: Vec<Weak<InputState>>,
}

enum Held {
    GdkKey {
        key: gtk::gdk::Key,
        modifiers: gtk::gdk::ModifierType,
        event: Option<gtk::gdk::Event>,
    },
    PasteEvent {
        target: Option<glib::WeakRef<NshView>>,
        paste: nsh_core::PasteEvent,
    },
}

thread_local! {
    static FOCUS: RefCell<FxHashMap<u64, Focus>> = RefCell::default();
}

/// Intercepts window-level GDK key presses while an engine event that can move
/// focus is still in flight.
pub(crate) fn install_keyboard(surface: &Rc<Surface>) {
    let weak = Rc::downgrade(surface);
    let installed = RefCell::new(glib::WeakRef::<gtk::Window>::new());
    surface.root.connect_realize(move |root| {
        let Some(window) = root.root().and_downcast::<gtk::Window>() else {
            return;
        };
        if installed.borrow().upgrade().as_ref() == Some(&window) {
            return;
        }
        installed.borrow().set(Some(&window));
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let pressed = weak.clone();
        keys.connect_key_pressed(move |keys, key, _, modifiers| match pressed.upgrade() {
            Some(surface) if surface.input_paused.get() => glib::Propagation::Stop,
            Some(surface) if hold_gdk_key(&surface, key, modifiers, keys.current_event()) => {
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        window.add_controller(keys);
    });
}

pub(crate) fn hold_shortcut_event(surface: &Rc<Surface>, event: &gtk::gdk::Event) -> bool {
    let Some(key_event) = event.downcast_ref::<gtk::gdk::KeyEvent>() else {
        return false;
    };
    hold_gdk_key(
        surface,
        key_event.keyval(),
        event.modifier_state(),
        Some(event.clone()),
    )
}

fn hold_gdk_key(
    surface: &Rc<Surface>,
    key: gtk::gdk::Key,
    modifiers: gtk::gdk::ModifierType,
    event: Option<gtk::gdk::Event>,
) -> bool {
    if is_modifier_key(key) {
        return false;
    }
    let mods = modifiers
        & (gtk::gdk::ModifierType::CONTROL_MASK
            | gtk::gdk::ModifierType::ALT_MASK
            | gtk::gdk::ModifierType::SHIFT_MASK
            | gtk::gdk::ModifierType::SUPER_MASK);
    if key == gtk::gdk::Key::Escape && mods.is_empty() {
        if !composing_focused(surface) {
            disarm(surface);
        }
        return false;
    }
    queue_if_unsettled(surface, || Held::GdkKey {
        key,
        modifiers,
        event,
    })
}

fn is_modifier_key(key: gtk::gdk::Key) -> bool {
    use gtk::gdk::Key as K;
    matches!(
        key,
        K::Shift_L
            | K::Shift_R
            | K::Control_L
            | K::Control_R
            | K::Alt_L
            | K::Alt_R
            | K::Meta_L
            | K::Meta_R
            | K::Super_L
            | K::Super_R
            | K::Hyper_L
            | K::Hyper_R
            | K::ISO_Level3_Shift
            | K::ISO_Level5_Shift
            | K::Caps_Lock
            | K::Shift_Lock
            | K::Num_Lock
            | K::Scroll_Lock
    )
}

fn enter_changing(surface: &Surface) {
    FOCUS.with(|f| {
        f.borrow_mut().entry(surface.key()).or_default().changing += 1;
    });
}

fn leave_changing(surface: &Surface) {
    FOCUS.with(|f| {
        if let Some(focus) = f.borrow_mut().get_mut(&surface.key()) {
            focus.changing = focus.changing.saturating_sub(1);
        }
    });
}

fn is_changing(surface: &Surface) -> bool {
    FOCUS.with(|f| {
        f.borrow()
            .get(&surface.key())
            .is_some_and(|focus| focus.changing > 0)
    })
}

pub(crate) fn is_replaying(surface: &Surface) -> bool {
    FOCUS.with(|f| {
        f.borrow()
            .get(&surface.key())
            .is_some_and(|focus| focus.replaying)
    })
}

pub(crate) fn begin_batch(surface: &Surface) {
    enter_changing(surface);
}

pub(crate) fn end_batch(surface: &Rc<Surface>) {
    leave_changing(surface);
    if is_armed(surface) && !is_changing(surface) && !behind(surface) {
        flush_held(surface);
        maybe_disarm(surface);
    }
}

pub(crate) fn arm(surface: &Surface) {
    let after = surface.events_sent();
    FOCUS.with(|f| {
        let mut map = f.borrow_mut();
        let focus = map.entry(surface.key()).or_default();
        focus.armed = true;
        focus.after = after;
    });
}

pub(crate) fn disarm(surface: &Surface) {
    FOCUS.with(|f| {
        if let Some(focus) = f.borrow_mut().get_mut(&surface.key()) {
            focus.pending.clear();
            focus.armed = false;
        }
    });
}

fn maybe_disarm(surface: &Surface) {
    if !behind(surface)
        && !has_pending(surface)
        && !has_pending_auto_focus(surface)
        && !is_changing(surface)
    {
        disarm(surface);
    }
}

fn is_armed(surface: &Surface) -> bool {
    FOCUS.with(|f| {
        f.borrow()
            .get(&surface.key())
            .is_some_and(|focus| focus.changing > 0 || focus.armed)
    })
}

pub(crate) fn has_pending(surface: &Surface) -> bool {
    FOCUS.with(|f| {
        f.borrow()
            .get(&surface.key())
            .is_some_and(|focus| !focus.pending.is_empty())
    })
}

fn register_auto_focus(surface: &Surface, input: &Rc<InputState>) {
    FOCUS.with(|f| {
        let mut map = f.borrow_mut();
        let focus = map.entry(surface.key()).or_default();
        focus.auto_focus.retain(|w| w.upgrade().is_some());
        focus.auto_focus.push(Rc::downgrade(input));
    });
}

pub(crate) fn has_pending_auto_focus(surface: &Surface) -> bool {
    FOCUS.with(|f| {
        f.borrow().get(&surface.key()).is_some_and(|focus| {
            focus.auto_focus.iter().any(|weak| {
                weak.upgrade()
                    .is_some_and(|input| input.auto_focus.borrow().is_some())
            })
        })
    })
}

fn behind(surface: &Surface) -> bool {
    let after = FOCUS.with(|f| f.borrow().get(&surface.key()).map_or(0, |f| f.after));
    surface.events_handled() < after
}

pub(crate) fn engine_caught_up(surface: &Rc<Surface>) {
    if is_armed(surface) && !is_changing(surface) && !behind(surface) {
        flush_held(surface);
        maybe_disarm(surface);
    }
}

pub(crate) fn stopped(surface: &Surface) {
    FOCUS.with(|f| {
        f.borrow_mut().remove(&surface.key());
    });
}

pub(crate) fn disposed(key: u64) {
    let _ = FOCUS.try_with(|f| {
        f.borrow_mut().remove(&key);
    });
}

fn cancel_auto_focus(view: &NshView) {
    let input = view.state().input.clone();
    if let Some(input) = input
        && let Some((widget, handler)) = input.auto_focus.borrow_mut().take()
    {
        widget.disconnect(handler);
    }
    for child in view.child_views() {
        cancel_auto_focus(&child);
    }
}

pub(crate) fn removing(surface: &Surface, view: &NshView) {
    cancel_auto_focus(view);
    if let Some(focused) = focused_input_view(surface)
        && (focused == *view || focused.is_ancestor(view))
    {
        enter_changing(surface);
        blur(&focused);
        arm(surface);
        leave_changing(surface);
    }
}

fn focused_input_view(surface: &Surface) -> Option<NshView> {
    let key_root = crate::window::key_root(surface);
    let root = key_root.upcast_ref::<gtk::Widget>();
    let mut focus = root.root()?.focus()?;
    if !(focus == *root || focus.is_ancestor(root)) {
        return None;
    }
    loop {
        if let Some(view) = focus.downcast_ref::<NshView>()
            && view.state().input.is_some()
        {
            return Some(view.clone());
        }
        if focus == *root {
            return None;
        }
        focus = focus.parent()?;
    }
}

fn wants_text(surface: &Surface) -> bool {
    focused_input_view(surface)
        .and_then(|view| view.state().input.clone())
        .is_some_and(|input| input.config.borrow().editable)
}

pub(crate) fn composing_focused(surface: &Surface) -> bool {
    focused_input_view(surface)
        .and_then(|view| view.state().input.clone())
        .is_some_and(|input| input.composition.borrow().is_some())
}

fn queue_if_unsettled(surface: &Surface, operation: impl FnOnce() -> Held) -> bool {
    if is_replaying(surface) || !is_armed(surface) {
        return false;
    }
    if !is_changing(surface)
        && !has_pending(surface)
        && !has_pending_auto_focus(surface)
        && !behind(surface)
    {
        disarm(surface);
        return false;
    }
    FOCUS.with(|f| {
        f.borrow_mut()
            .entry(surface.key())
            .or_default()
            .pending
            .push_back(operation());
    });
    true
}

fn flush_held(surface: &Rc<Surface>) {
    if is_replaying(surface) {
        return;
    }
    FOCUS.with(|f| {
        f.borrow_mut().entry(surface.key()).or_default().replaying = true;
    });
    loop {
        if behind(surface) || has_pending_auto_focus(surface) || is_changing(surface) {
            break;
        }
        let next = FOCUS.with(|f| {
            f.borrow_mut()
                .get_mut(&surface.key())
                .and_then(|focus| focus.pending.pop_front())
        });
        let Some(next) = next else {
            break;
        };
        let needs_editable = match &next {
            Held::PasteEvent { .. } => true,
            Held::GdkKey { .. } => false,
        };
        if needs_editable && !wants_text(surface) {
            if is_armed(surface) {
                FOCUS.with(|f| {
                    f.borrow_mut()
                        .entry(surface.key())
                        .or_default()
                        .pending
                        .push_front(next);
                });
            }
            break;
        }
        match next {
            Held::GdkKey {
                key,
                modifiers,
                event,
            } => replay_gdk_key(surface, key, modifiers, event),
            Held::PasteEvent { target, paste } => {
                if let Some(view) = focused_input_view(surface)
                    && target
                        .as_ref()
                        .is_none_or(|origin| origin.upgrade().as_ref() == Some(&view))
                {
                    apply_paste_to_view(surface, &view, paste);
                }
            }
        }
    }
    FOCUS.with(|f| {
        if let Some(focus) = f.borrow_mut().get_mut(&surface.key()) {
            focus.replaying = false;
        }
    });
}

fn apply_paste_to_view(surface: &Rc<Surface>, view: &NshView, paste: nsh_core::PasteEvent) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    if !input.config.borrow().editable {
        return;
    }
    let reports = view.state().events.contains(EventKind::Paste);
    let inserts = input.config.borrow().paste_behavior == nsh_core::PasteBehavior::Insert;
    let text = inserts.then(|| paste.text.clone());
    if reports {
        surface.event(
            view.id(),
            EventKind::Paste,
            EventPayload::Paste(Box::new(paste)),
        );
    }
    if let Some(text) = text.filter(|text| !text.is_empty()) {
        input.pasting.set(true);
        let editor = input.editor.borrow().clone();
        match editor {
            Editor::Line(field) => {
                let (start, end) = field.selection_bounds().unwrap_or_else(|| {
                    let position = field.position();
                    (position, position)
                });
                field.delete_text(start, end);
                let mut position = start;
                field.insert_text(&text, &mut position);
                field.set_position(position);
            }
            Editor::Area { view, .. } => {
                let buffer = view.buffer();
                buffer.begin_user_action();
                buffer.delete_selection(true, true);
                buffer.insert_at_cursor(&text);
                buffer.end_user_action();
            }
        }
        input.pasting.set(false);
        if let Some(cx) = input.cx.get() {
            cx.flush_change();
        }
    }
}

fn replay_gdk_key(
    surface: &Rc<Surface>,
    key: gtk::gdk::Key,
    modifiers: gtk::gdk::ModifierType,
    event: Option<gtk::gdk::Event>,
) {
    if let Some(ref event) = event
        && crate::keymap::press_gdk(surface, event)
    {
        return;
    }
    if dispatch_editor_key(surface, key, modifiers) {
        return;
    }
    let root = event
        .as_ref()
        .and_then(|e| e.surface())
        .and_then(|s| crate::window::root_at(surface, &s))
        .unwrap_or_else(|| crate::window::key_root(surface));
    let _ = crate::scroll::key_pressed(surface, &root, key, modifiers)
        || crate::navigation::key_pressed_in(surface, root.id(), key, modifiers);
}

fn dispatch_editor_key(
    surface: &Rc<Surface>,
    key: gtk::gdk::Key,
    modifiers: gtk::gdk::ModifierType,
) -> bool {
    let Some(view) = focused_input_view(surface) else {
        return false;
    };
    let Some(input) = view.state().input.clone() else {
        return false;
    };
    let Some(cx) = input.cx.get().cloned() else {
        return false;
    };
    let (editable, submit) = {
        let config = input.config.borrow();
        (config.editable, config.submit())
    };
    let m = modifiers
        & (gtk::gdk::ModifierType::CONTROL_MASK
            | gtk::gdk::ModifierType::ALT_MASK
            | gtk::gdk::ModifierType::SUPER_MASK);
    if key == gtk::gdk::Key::Escape {
        if input.composition.borrow().is_some() {
            cx.cancel_composition();
            return true;
        }
        disarm(surface);
        cx.key_press("Escape");
        return false;
    }
    if m == gtk::gdk::ModifierType::CONTROL_MASK && key.to_lower() == gtk::gdk::Key::a {
        select_all_in(&input);
        return true;
    }
    if (m == gtk::gdk::ModifierType::CONTROL_MASK && key.to_lower() == gtk::gdk::Key::v)
        || (modifiers
            & (gtk::gdk::ModifierType::CONTROL_MASK
                | gtk::gdk::ModifierType::ALT_MASK
                | gtk::gdk::ModifierType::SHIFT_MASK
                | gtk::gdk::ModifierType::SUPER_MASK)
            == gtk::gdk::ModifierType::SHIFT_MASK
            && key == gtk::gdk::Key::Insert)
    {
        let widget = input.editor.borrow().widget();
        let _ = cx.pasting(&widget);
        return true;
    }
    if !editable {
        return false;
    }
    if is_return(key) && m.is_empty() {
        enter_in(&input, &cx, submit, modifiers);
        return true;
    }
    if key == gtk::gdk::Key::BackSpace && m.is_empty() {
        backspace_in(&input, &cx);
        return true;
    }
    if matches!(key, gtk::gdk::Key::Delete | gtk::gdk::Key::KP_Delete) && m.is_empty() {
        delete_forward_in(&input);
        return true;
    }
    if types(key, modifiers)
        && let Some(ch) = key.to_unicode().filter(|c| !c.is_control())
    {
        input.key.set(Some((key, modifiers)));
        insert_typed_in(&input, &ch.to_string());
        input.key.set(None);
        return true;
    }
    false
}

fn insert_typed_in(input: &InputState, text: &str) {
    let editor = input.editor.borrow().clone();
    match editor {
        Editor::Line(t) => {
            let (start, end) = t.selection_bounds().unwrap_or_else(|| {
                let p = t.position();
                (p, p)
            });
            if start != end {
                t.delete_text(start, end);
            }
            let mut pos = start;
            t.insert_text(text, &mut pos);
            t.set_position(pos);
        }
        Editor::Area { view, .. } => {
            let b = view.buffer();
            b.delete_selection(true, true);
            b.insert_interactive_at_cursor(text, true);
        }
    }
}

fn select_all_in(input: &InputState) {
    let editor = input.editor.borrow().clone();
    match editor {
        Editor::Line(t) => t.select_region(0, -1),
        Editor::Area { view, .. } => {
            let b = view.buffer();
            b.select_range(&b.start_iter(), &b.end_iter());
        }
    }
}

fn enter_in(
    input: &InputState,
    cx: &Ctx,
    submit: SubmitBehavior,
    modifiers: gtk::gdk::ModifierType,
) {
    let editor = input.editor.borrow().clone();
    match editor {
        Editor::Line(t) => {
            t.emit_by_name::<()>("activate", &[]);
        }
        Editor::Area { view, .. } => {
            if submits(submit, modifiers) {
                cx.submitted();
            } else {
                let b = view.buffer();
                input.key.set(Some((gtk::gdk::Key::Return, modifiers)));
                b.delete_selection(true, true);
                b.insert_interactive_at_cursor("\n", true);
                input.key.set(None);
            }
        }
    }
}

fn backspace_in(input: &InputState, cx: &Ctx) {
    let editor = input.editor.borrow().clone();
    if editor.is_empty() {
        cx.key_press("Backspace");
        return;
    }
    match editor {
        Editor::Line(t) => t.emit_by_name::<()>("backspace", &[]),
        Editor::Area { view, .. } => view.emit_by_name::<()>("backspace", &[]),
    }
}

fn delete_forward_in(input: &InputState) {
    let editor = input.editor.borrow().clone();
    match editor {
        Editor::Line(t) => {
            t.emit_by_name::<()>("delete-from-cursor", &[&gtk::DeleteType::Chars, &1i32]);
        }
        Editor::Area { view, .. } => {
            view.emit_by_name::<()>("delete-from-cursor", &[&gtk::DeleteType::Chars, &1i32]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_boxes() {
        let plain = |above, below| ParagraphBox {
            above,
            below,
            inside: above + below,
            shrink: 1.0,
        };
        let main = (14.0, 18.0);
        assert_eq!(paragraph_box(24, main, main), plain(3, 3));
        assert_eq!(paragraph_box(25, main, main), plain(3, 4));
        assert_eq!(paragraph_box(12, main, main), plain(0, 0));
        // A fallback font's taller line, shrunk onto the main font's baseline
        // (17) and height: 25 high, its ascent 20, loses 3 on either side.
        let tall = paragraph_box(24, (16.0, 21.0), (20.0, 25.0));
        assert_eq!((tall.above, tall.below), (0, 5));
        assert_eq!(tall.shrink, 19.0 / 25.0);
        // One that leaves the baseline alone keeps its height.
        assert_eq!(paragraph_box(30, (16.0, 21.0), (20.0, 25.0)), plain(0, 5));
        // Fractions of a pixel count: the baselines meet exactly.
        let tall = paragraph_box(24, (16.25, 21.0), (20.5, 25.0));
        assert_eq!(tall.shrink, 18.5 / 25.0);
    }

    /// The caret is the font's height, centered in a line of the configured
    /// height.
    #[test]
    fn a_line_height_keeps_the_caret_at_the_fonts_height() {
        crate::gtk_test::run(|| {
            let view = gtk::TextView::new();
            view.buffer().set_text("one\ntwo");
            let style = ResolvedTextStyle {
                font_size: Points(15.0),
                line_height: Points(24.0),
                ..Default::default()
            };
            // The text view's own font, as `css` gives it: the line box is
            // measured for it, and the theme's may be another height.
            let provider = gtk::CssProvider::new();
            provider.load_from_string("textview { font-size: 15px; }");
            add_provider(&view, &provider);
            let mut lines = LineBoxes::default();
            lines.configure(&view, &style);
            let window = gtk::Window::new();
            window.set_child(Some(&view));
            window.present();
            crate::gtk_test::wait_until(|| view.height() > 0);
            let buffer = view.buffer();
            let (first, _) = view.cursor_locations(Some(&buffer.start_iter()));
            let (second, _) = view.cursor_locations(Some(&buffer.end_iter()));
            window.destroy();
            assert_eq!(second.y() - first.y(), 24);
            assert!(first.height() < 24, "caret {}", first.height());
            assert_eq!(first.y(), (24 - first.height()) / 2);
        });
    }

    /// A fallback font in a line (CJK here) leaves the line's height and
    /// baseline as they are, typed or composed.
    #[test]
    fn a_fallback_font_keeps_the_lines_baseline() {
        crate::gtk_test::run(|| {
            for font_size in [15.5, 16.0, 17.0] {
                let view = gtk::TextView::new();
                let style = ResolvedTextStyle {
                    font_size: Points(font_size),
                    line_height: Points(24.0),
                    ..Default::default()
                };
                let provider = gtk::CssProvider::new();
                provider.load_from_string(&format!("textview {{ font-size: {font_size}px; }}"));
                add_provider(&view, &provider);
                let window = gtk::Window::new();
                window.set_child(Some(&view));
                window.present();
                crate::gtk_test::wait_until(|| view.height() > 0);
                let mut lines = LineBoxes::default();
                lines.configure(&view, &style);
                let font = crate::text::main_font_description(&style);
                let buffer = view.buffer();
                let mut set = |text: &str| {
                    buffer.set_text(text);
                    lines.apply(&view, 0, buffer.line_count() - 1, "");
                };
                // Where a line of `text` has its baseline with `shrink`.
                let baseline = |text: &str, shrink: f32| {
                    let layout = view.create_pango_layout(Some(text));
                    layout.set_font_description(Some(&font));
                    let attrs = gtk::pango::AttrList::new();
                    attrs.insert(gtk::pango::AttrFloat::new_line_height(f64::from(shrink)));
                    layout.set_attributes(Some(&attrs));
                    layout.baseline() as f32 / gtk::pango::SCALE as f32
                };
                let height = || view.line_yrange(&buffer.start_iter()).1;
                set("NSH");
                assert!(crate::gtk_test::wait_until(|| height() == 24));
                let main = font_line(&view, &font, "Ag");
                let centered = ((24 - main.1.round() as i32) / 2) as f32 + main.0;
                // Without a CJK font on the machine no fallback font lowers the
                // baseline, so there is nothing to keep still.
                let fallback = font_line(&view, &font, "\u{7684}");
                if paragraph_box(24, main, fallback).shrink == 1.0 {
                    window.destroy();
                    continue;
                }
                for text in ["NSH\u{7684}", "\u{7684}\u{7684}"] {
                    set(text);
                    assert!(
                        crate::gtk_test::wait_until(|| height() == 24),
                        "{text} at {font_size}: {}",
                        height()
                    );
                    let metrics = font_line(&view, &font, text);
                    let shrink = paragraph_box(24, main, metrics).shrink;
                    assert!(
                        (baseline(text, shrink) - centered).abs() < 0.1,
                        "{text} at {font_size}"
                    );
                }
                // Only a paragraph with the fallback font takes its box.
                set("NSH\n\u{7684}");
                assert!(buffer.start_iter().tags().is_empty());
                let second = buffer.iter_at_line(1).expect("a second line");
                assert!(!second.tags().is_empty());
                assert_eq!(view.line_yrange(&second).0, 24);
                // Taking the character out takes its box back.
                set("NSH");
                assert!(buffer.start_iter().tags().is_empty());
                // A composition in the fallback font counts, and ends.
                lines.apply(&view, 0, 0, "\u{7684}");
                assert!(!buffer.start_iter().tags().is_empty());
                lines.apply(&view, 0, 0, "");
                assert!(buffer.start_iter().tags().is_empty());
                window.destroy();
            }
        });
    }

    /// Lines without a `lineHeight` keep to the font's natural height with
    /// its line gap, whole pixels of it for a paragraph.
    #[test]
    fn natural_boxes() {
        // A gap that reaches the next whole pixel, or not; none.
        assert_eq!(natural_line(22.5, 0.5), 23.0);
        assert_eq!(natural_line(22.5, 0.495), 22.995);
        assert_eq!(natural_line(18.0, 0.25), 18.25);
        assert_eq!(natural_line(19.0, 0.75), 19.49);
        assert_eq!(natural_line(15.75, 0.0), 15.75);
        let main = (14.5, 18.0);
        assert_eq!(natural_main_box(18.0, main).shrink, 1.0);
        assert_eq!(natural_main_box(18.5, main).shrink, 18.5 / 18.0);
        let font = |(ascent, height)| FontMetrics { ascent, height };
        // How far a line of `fonts` reaches above and below its baseline.
        let reach = |height: f32, lead: FontMetrics, fonts: &[FontMetrics]| {
            fonts.iter().fold((0f32, 0f32), |(above, below), font| {
                let half = font.height * natural_factor(height, lead.center(), *font) / 2.0;
                (
                    above.max(half + font.center()),
                    below.max(half - font.center()),
                )
            })
        };
        let (latin, cjk, emoji) = (font(main), font((18.5, 23.0)), font((15.0, 19.0)));
        // The highest font leads, unless a line may do without it; with no
        // text in the main one it does.
        let lead = |runs: &[(FontMetrics, i32)]| leading_font(main, runs).expect("a font");
        assert_eq!(lead(&[(cjk, 9), (latin, 6), (cjk, 1), (latin, 16)]), cjk);
        assert_eq!(lead(&[(cjk, 90), (latin, 17), (cjk, 90)]), latin);
        assert_eq!(lead(&[(latin, 9), (emoji, 1), (latin, 9), (cjk, 1)]), latin);
        assert_eq!(lead(&[(emoji, 90), (cjk, 1)]), cjk);
        // Beside the main font the others shrink into its box, which is as
        // on a line of its own.
        assert_eq!(natural_pixels(18.5, main, latin), (0, 0));
        assert_eq!(natural_factor(18.5, latin.center(), latin), 18.5 / 18.0);
        let (above, below) = reach(18.5, latin, &[latin, cjk, emoji]);
        assert!((above - 14.75).abs() < 0.01, "{above}");
        assert!((below - 3.75).abs() < 0.01, "{below}");
        // A higher one fills the height, and pixels put it on its baseline.
        for (main, fonts) in [
            (main, &[cjk][..]),
            (main, &[cjk, emoji, latin]),
            // One whose scaled run ends above the baseline.
            ((13.25, 18.0), &[cjk]),
        ] {
            let (over, under) = natural_pixels(18.5, main, cjk);
            let height = 18.5 - (over + under) as f32;
            let (above, below) = reach(height, cjk, fonts);
            assert!((above + below - height).abs() < 0.01, "{fonts:?}");
            assert!((over as f32 + above - main.0 - 0.25).abs() <= 0.5);
        }
        // Centers that are close stay the lead's; far ones are shared where
        // the higher font may fill a line, and the two fonts still fit the
        // height together.
        let center = shared_center(18.5, latin, &[(cjk, 40), (latin, 20)], 16.0);
        assert_eq!(center, latin.center());
        // Liberation Mono and Noto Sans CJK at 13 px.
        let (mono, cjk) = (font((10.8, 14.7)), font((15.1, 18.8)));
        let center = shared_center(14.7, mono, &[(cjk, 8), (mono, 20)], 13.0);
        assert_eq!(center, mono.center());
        let center = shared_center(14.7, mono, &[(cjk, 9), (mono, 20)], 13.0);
        let reach = [mono, cjk].map(|font| {
            let half = font.height * natural_factor(14.7, center, font) / 2.0;
            assert!(2.0 * half > 12.3, "{half} of {font:?}");
            (half + font.center(), half - font.center())
        });
        let above = reach[0].0.max(reach[1].0);
        let below = reach[0].1.max(reach[1].1);
        assert!(above + below < 14.71, "{above} and {below}");
    }

    /// Whether Chinese is drawn in a fallback font here. CI's runners have no
    /// font for it, so no line there mixes two fonts.
    fn has_chinese_font() -> bool {
        let layout = gtk::TextView::new().create_pango_layout(Some("\u{4e2d}"));
        let found = layout.unknown_glyphs_count() == 0;
        if !found {
            eprintln!("skipped: no font for Chinese is installed");
        }
        found
    }

    /// An area without a `lineHeight` lays its lines out as high as a text of
    /// the same style, which its box is measured as: with the font's line gap,
    /// and in fallback fonts too.
    #[test]
    fn natural_lines_are_as_high_as_a_texts() {
        use nsh_core::TextEngine;
        crate::gtk_test::run(|| {
            let engine = crate::text::PangoTextEngine::new("sans-serif".into());
            let window = gtk::Window::new();
            let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
            window.set_child(Some(&column));
            window.present();
            let wrapped = "wrapped text ".repeat(12);
            // The fallback font on one of the wrapped lines, or on some.
            let with_cjk = format!("{wrapped}\u{4e2d}");
            let cjk_inside = format!("{wrapped}\u{4e2d} {wrapped}");
            let with_emoji = format!("{wrapped}\u{1f600}");
            let cjk = "\u{4e2d}\u{6587}".repeat(30);
            let cjk_with_latin = format!("{cjk} wrapped {cjk}");
            let cjk_with_phrase = format!("{cjk} wrapped wrapped {cjk}");
            let cjk_with_emoji = format!("{cjk}\u{1f600}{cjk}");
            let ten = ["Line"; 10].join("\n");
            let mut areas = Vec::new();
            let chinese = has_chinese_font();
            // At 20 px a line of Liberation Sans is 22.3 px high, 23 with its gap.
            for family in ["Liberation Sans", "Liberation Mono"] {
                for font_size in [16.0, 20.0] {
                    let style = ResolvedTextStyle {
                        font_size: Points(font_size),
                        font_family: Some(nsh_core::FontFamily::new(family)),
                        ..Default::default()
                    };
                    let provider = gtk::CssProvider::new();
                    provider.load_from_string(&css(&InputConfig {
                        style,
                        ..Default::default()
                    }));
                    for (text, lines) in [
                        ("Grace", 1),
                        ("", 1),
                        ("a\n", 2),
                        ("a\n\nb", 3),
                        (&ten, 10),
                        ("\u{4f60}\n\u{597d}", 2),
                        ("a\u{4f60}\nb", 2),
                        ("\u{1f600}\na\u{1f600}", 2),
                        (&wrapped, 0),
                        (&with_cjk, 0),
                        (&cjk_inside, 0),
                        (&with_emoji, 0),
                        (&cjk, 0),
                        (&cjk_with_latin, 0),
                        (&cjk_with_phrase, 0),
                        (&cjk_with_emoji, 0),
                    ] {
                        if !chinese && text.contains(['\u{4e2d}', '\u{4f60}']) {
                            continue;
                        }
                        let view = gtk::TextView::new();
                        view.set_wrap_mode(gtk::WrapMode::WordChar);
                        view.set_size_request(220, -1);
                        view.set_halign(gtk::Align::Start);
                        add_provider(&view, &provider);
                        column.append(&view);
                        let mut boxes = LineBoxes::default();
                        boxes.configure(&view, &style);
                        let buffer = view.buffer();
                        buffer.set_text(text);
                        boxes.apply(&view, 0, buffer.line_count() - 1, "");
                        let mut measured = nsh_core::AttributedText::default();
                        measured.push(text, style);
                        if text.is_empty() || text.ends_with('\n') {
                            measured.push("\u{200b}", style);
                        }
                        // A text view keeps a pixel of its width for the caret.
                        let width = Some(Points(219.0));
                        let height = engine.measure(&engine.prepare(&measured), width).height.0;
                        areas.push((family, font_size, text.to_owned(), lines, view, height));
                    }
                }
            }
            // The sum of the paragraphs' heights, once all are laid out.
            let end = |view: &gtk::TextView| {
                let buffer = view.buffer();
                (0..buffer.line_count()).try_fold(0, |sum, line| {
                    let (_, height) = view.line_yrange(&buffer.iter_at_line(line)?);
                    (height > 0).then_some(sum + height)
                })
            };
            assert!(crate::gtk_test::wait_until(|| {
                areas
                    .iter()
                    .all(|(.., view, _)| view.width() == 220 && end(view).is_some())
            }));
            // A click at the caret of a character finds that character (past
            // a line's end, where a space may hang, GTK finds none).
            for (family, size, text, _, view, _) in &areas {
                let mut at = view.buffer().start_iter();
                while !at.is_end() {
                    if !at.ends_line() && at.char() != ' ' {
                        let caret = view.cursor_locations(Some(&at)).0;
                        let middle = caret.y() + caret.height() / 2;
                        let found = view.iter_at_location(caret.x(), middle);
                        let found = found.map(|i| i.offset());
                        assert_eq!(found, Some(at.offset()), "{family} at {size}: {text:?}");
                    }
                    at.forward_cursor_position();
                }
            }
            // Where each wrapped line of a view starts, and its caret there.
            let carets = |view: &gtk::TextView| {
                let mut at = view.buffer().start_iter();
                let mut out = vec![view.cursor_locations(Some(&at)).0.y()];
                while view.forward_display_line(&mut at) {
                    out.push(view.cursor_locations(Some(&at)).0.y());
                }
                out
            };
            // The character at the end moves none of the lines above its own.
            for (family, size, text, _, view, _) in &areas {
                if ![&with_cjk, &with_emoji].contains(&text) {
                    continue;
                }
                let latin = areas
                    .iter()
                    .find(|(f, s, t, ..)| (f, s, t) == (family, size, &wrapped))
                    .map(|(.., view, _)| carets(view))
                    .expect("an area");
                let above = latin.len() - 1;
                assert_eq!(carets(view)[..above], latin[..above], "{family} at {size}");
            }
            let heights: Vec<_> = areas
                .iter()
                .map(|(family, size, text, lines, view, height)| {
                    let name = format!("{family} at {size}: {text:?}");
                    (name, *lines, end(view).expect("laid out"), *height)
                })
                .collect();
            let hinted = window.pango_context().is_round_glyph_positions();
            window.destroy();
            for (name, lines, got, height) in heights {
                // A text view's paragraphs are whole pixels high, and Pango
                // rounds each of their lines a little.
                let slack = 0.55 * lines.max(1) as f32;
                let off = got as f32 - height;
                // There fallback fonts are rounded too, over all the lines.
                let under = if hinted { 0.01 * height } else { 0.0 };
                // Beside more Latin text the lines of Chinese alone shrink too.
                let least = if name.contains("\u{6587} wrapped wrapped \u{4e2d}") {
                    -0.2 * height
                } else {
                    -slack - under
                };
                // The empty line at the end has no character to tag: there GTK
                // 4.14 rounds the font's ascent and descent up.
                let empty = name.ends_with(r#""""#) || name.ends_with(r#"\n""#);
                let slack = if hinted && empty { slack + 1.4 } else { slack };
                assert!(
                    (least..=slack).contains(&off),
                    "{name}: {got}, and {height} as a text"
                );
            }
        });
    }

    /// No line of a paragraph in two fonts runs into the next, also where the
    /// fonts' centers are far apart, as Liberation Mono's and a Chinese one's.
    #[test]
    fn natural_lines_do_not_overlap() {
        crate::gtk_test::run(|| {
            if !has_chinese_font() {
                return;
            }
            let window = gtk::Window::new();
            let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
            window.set_child(Some(&column));
            window.present();
            let cjk = "\u{4e2d}\u{6587}".repeat(30);
            let mut views = Vec::new();
            for family in ["Liberation Sans", "Liberation Mono"] {
                for font_size in [13.0, 16.0, 20.0] {
                    let style = ResolvedTextStyle {
                        font_size: Points(font_size),
                        font_family: Some(nsh_core::FontFamily::new(family)),
                        ..Default::default()
                    };
                    let provider = gtk::CssProvider::new();
                    provider.load_from_string(&css(&InputConfig {
                        style,
                        ..Default::default()
                    }));
                    for text in [
                        // Either font leads.
                        format!("{cjk} https://example.com/a/long/address {cjk}"),
                        format!("{cjk} word {cjk}"),
                        format!("{} {cjk}", "wrapped text ".repeat(12)),
                    ] {
                        let view = gtk::TextView::new();
                        view.set_wrap_mode(gtk::WrapMode::WordChar);
                        view.set_size_request(220, -1);
                        view.set_halign(gtk::Align::Start);
                        add_provider(&view, &provider);
                        column.append(&view);
                        let mut boxes = LineBoxes::default();
                        boxes.configure(&view, &style);
                        view.buffer().set_text(&text);
                        boxes.apply(&view, 0, 0, "");
                        views.push((family, font_size, text, view));
                    }
                }
            }
            assert!(crate::gtk_test::wait_until(|| {
                views.iter().all(|(.., view)| {
                    let start = view.buffer().start_iter();
                    view.width() == 220 && view.line_yrange(&start).1 > 0
                })
            }));
            let mut close = Vec::new();
            for (family, size, text, view) in &views {
                // A caret is as high as its font's run: only those of lines
                // that start in the same font tell how far apart they are.
                let mut at = view.buffer().start_iter();
                let caret = |at: &gtk::TextIter| (at.char().is_ascii(), view.iter_location(at).y());
                let mut last = caret(&at);
                while view.forward_display_line(&mut at) && !at.is_end() {
                    let next = caret(&at);
                    let step = (next.1 - last.1) as f32;
                    // Characters are a little lower than the font size, and
                    // carets whole pixels.
                    if next.0 == last.0 && step < 0.94 * size - 1.0 {
                        close.push(format!("{family} at {size}: {step} in {text:?}"));
                    }
                    last = next;
                }
            }
            window.destroy();
            assert!(close.is_empty(), "{close:#?}");
        });
    }

    /// An input method that composes what the test tells it to.
    mod composer {
        use std::cell::RefCell;

        use gtk4::{gio, glib, prelude::*, subclass::prelude::*};

        thread_local! {
            static PREEDIT: RefCell<String> = const { RefCell::new(String::new()) };
        }

        #[derive(Default)]
        pub(super) struct Imp;

        #[glib::object_subclass]
        impl ObjectSubclass for Imp {
            const NAME: &'static str = "NshTestComposerIm";
            type Type = Im;
            type ParentType = gtk4::IMContext;
        }

        impl ObjectImpl for Imp {}

        impl IMContextImpl for Imp {
            fn preedit_string(&self) -> (glib::GString, gtk4::pango::AttrList, i32) {
                let text = PREEDIT.with_borrow(|text| glib::GString::from(text.as_str()));
                (text, gtk4::pango::AttrList::new(), 0)
            }
        }

        glib::wrapper! {
            pub(super) struct Im(ObjectSubclass<Imp>) @extends gtk4::IMContext;
        }

        /// Makes it the input method of `view`.
        pub(super) fn attach(view: &gtk4::TextView) -> gtk4::IMContext {
            gio::IOExtensionPoint::implement(
                "gtk-im-module",
                Im::static_type(),
                "nsh-test-composer",
                0,
            )
            .expect("GTK's extension point");
            let im = super::im_context(view.upcast_ref()).expect("an input method");
            im.downcast_ref::<gtk4::IMMulticontext>()
                .expect("GTK's own context")
                .set_context_id(Some("nsh-test-composer"));
            im
        }

        /// Composes `text`, as an input method does.
        pub(super) fn compose(im: &gtk4::IMContext, text: &str) {
            PREEDIT.set(text.to_owned());
            im.emit_by_name::<()>("preedit-changed", &[]);
        }
    }

    /// A composition without a `lineHeight` leaves the wrapped lines it is not
    /// on as they are, and in the main font its own too. GTK shrinks no
    /// composition: a taller font makes that line taller, by no more than
    /// the font is.
    #[test]
    fn a_composition_keeps_the_other_lines() {
        crate::gtk_test::run(|| {
            // GTK 4.14 asks for a composition without its caret, which the
            // bindings write all the same.
            if gtk::minor_version() <= 14 {
                eprintln!("skipped: this GTK cannot test an input method");
                return;
            }
            if !has_chinese_font() {
                return;
            }
            let style = ResolvedTextStyle {
                font_size: Points(16.0),
                font_family: Some(nsh_core::FontFamily::new("Liberation Sans")),
                ..Default::default()
            };
            let wrapped = "wrapped text ".repeat(12);
            let cjk = "\u{4e2d}\u{6587}".repeat(30);
            let view = gtk::TextView::new();
            view.set_wrap_mode(gtk::WrapMode::WordChar);
            view.set_size_request(220, -1);
            view.set_halign(gtk::Align::Start);
            view.set_valign(gtk::Align::Start);
            let provider = gtk::CssProvider::new();
            provider.load_from_string(&css(&InputConfig {
                style,
                ..Default::default()
            }));
            add_provider(&view, &provider);
            let boxes = Rc::new(RefCell::new(LineBoxes::default()));
            boxes.borrow_mut().configure(&view, &style);
            // As `preedit_changed` does, before the view shows the text.
            let b = boxes.clone();
            view.connect_preedit_changed(move |view, text| {
                let buffer = view.buffer();
                let line = buffer.iter_at_mark(&buffer.get_insert()).line();
                b.borrow_mut().apply(view, line, line, text);
            });
            let window = gtk::Window::new();
            window.set_child(Some(&view));
            window.present();
            crate::gtk_test::wait_until(|| view.width() == 220);
            let im = composer::attach(&view);
            let buffer = view.buffer();
            let font = crate::text::main_font_description(&style);
            let taller = font_line(&view, &font, "\u{4e2d}").1 - boxes.borrow().natural;
            let height = || {
                // The view lays the paragraph out again on its next frames.
                let settled = std::time::Instant::now() + std::time::Duration::from_millis(150);
                crate::gtk_test::wait_until(|| std::time::Instant::now() >= settled);
                view.line_yrange(&buffer.end_iter()).1
            };
            let first_lines = || {
                let mut at = buffer.start_iter();
                (0..4)
                    .map(|_| {
                        let y = view.cursor_locations(Some(&at)).0.y();
                        view.forward_display_line(&mut at);
                        y
                    })
                    .collect::<Vec<_>>()
            };
            let mut seen = Vec::new();
            for (text, preedit) in [
                (&wrapped, "ni"),
                (&wrapped, "\u{4f60}"),
                (&cjk, "ni"),
                (&cjk, "\u{4f60}"),
            ] {
                buffer.set_text(text);
                buffer.place_cursor(&buffer.end_iter());
                boxes.borrow_mut().apply(&view, 0, 0, "");
                let (before, above) = (height(), first_lines());
                composer::compose(&im, preedit);
                let (during, above_during) = (height(), first_lines());
                composer::compose(&im, "");
                seen.push((text, preedit, before, during, height()));
                if *text == wrapped {
                    assert_eq!(above, above_during, "{preedit}");
                }
            }
            window.destroy();
            for (text, preedit, before, during, after) in seen {
                let name = format!("{preedit} in {text}: {before}, {during}, {after}");
                assert_eq!(before, after, "{name}");
                let grown = if preedit.is_ascii() { 0.0 } else { taller };
                assert!(((during - before) as f32 - grown).abs() <= 1.0, "{name}");
            }
        });
    }

    /// A multiline input in a surface, with 30 paragraphs in two fonts.
    struct Area {
        surface: Rc<Surface>,
        input: Rc<InputState>,
        config: InputConfig,
    }

    impl Area {
        const ID: nsh_core::NodeId = 2;

        fn new() -> Area {
            use nsh_core::{MountItem, ROOT_ID, ViewKind};
            let config = InputConfig {
                multiline: true,
                style: ResolvedTextStyle {
                    font_size: Points(16.0),
                    font_family: Some(nsh_core::FontFamily::new("Liberation Sans")),
                    ..Default::default()
                },
                ..Default::default()
            };
            let surface = crate::gtk_test::surface();
            let id = Area::ID;
            crate::gtk_test::apply(
                &surface,
                &[
                    MountItem::Create {
                        id,
                        kind: ViewKind::Input,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: id,
                        before: None,
                    },
                    MountItem::Input {
                        id,
                        config: Box::new(config.clone()),
                    },
                ],
            );
            let input = crate::gtk_test::view(&surface, id).state().input.clone();
            let area = Area {
                surface,
                input: input.expect("input state"),
                config,
            };
            // Chinese with a Latin word somewhere in it.
            let cjk = |n| "\u{4e2d}\u{6587}".repeat(n);
            let text: Vec<_> = (0..30)
                .map(|i| format!("{} wrapped {}", cjk(5 + i), cjk(56 - i)))
                .collect();
            area.view().buffer().set_text(&text.join("\n"));
            area
        }

        fn view(&self) -> gtk::TextView {
            let Editor::Area { view, .. } = &*self.input.editor.borrow() else {
                panic!("a multiline editor");
            };
            view.clone()
        }

        fn configure(&self, config: &InputConfig) {
            let view = crate::gtk_test::view(&self.surface, Area::ID);
            super::config(&self.surface, &view, config);
        }

        /// Checks that the text has the boxes a new editor gives it.
        fn check(&self, name: &str) {
            let view = gtk::TextView::new();
            add_providers(&view, &self.input);
            view.buffer().set_text(&self.input.editor.borrow().text());
            let mut lines = LineBoxes::default();
            lines.configure(&view, &self.input.config.borrow().style);
            let got = boxes(&self.view(), &self.input.lines.borrow());
            assert_eq!(got, boxes(&view, &lines), "{name}");
        }
    }

    /// The boxes of a text: the characters they start at, and what they are.
    fn boxes(view: &gtk::TextView, lines: &LineBoxes) -> Vec<(i32, Option<ParagraphBox>)> {
        let mut out = Vec::new();
        let mut at = view.buffer().start_iter();
        loop {
            let mut on = lines.tags.iter().filter(|(_, tag)| at.has_tag(tag));
            out.push((at.offset(), on.next().map(|(b, _)| *b)));
            assert!(on.next().is_none(), "two boxes at {}", at.offset());
            if !at.forward_to_tag_toggle(None::<&gtk::TextTag>) {
                break;
            }
        }
        out.dedup_by_key(|(_, b)| *b);
        out
    }

    /// Edits, pastes, new styles and a new editor leave the boxes that the
    /// text gets when it is set at once.
    #[test]
    fn boxes_follow_edits_and_styles() {
        crate::gtk_test::run(|| {
            if !has_chinese_font() {
                return;
            }
            let area = Area::new();
            area.check("set");
            let buffer = area.view().buffer();
            let at = |line, chars| {
                let mut at = buffer.iter_at_line(line).expect("a line");
                at.forward_chars(chars);
                at
            };
            type Edit<'a> = &'a dyn Fn();
            let edits: [(&str, Edit); 7] = [
                ("typing", &|| {
                    buffer.insert(&mut at(20, 0), "\u{4e2d} word \u{6587}");
                }),
                ("a Latin and an empty paragraph", &|| {
                    buffer.insert(&mut at(0, 0), "word\n\n");
                }),
                ("joining two", &|| {
                    buffer.delete(&mut at(4, 3), &mut at(5, 2));
                }),
                ("taking the Latin word out", &|| {
                    buffer.delete(&mut at(2, 10), &mut at(2, 19));
                }),
                ("pasting paragraphs", &|| {
                    buffer.insert_range(&mut at(1, 0), &at(10, 0), &at(13, 0));
                }),
                // From beside a Latin word to a line without one: the text
                // leaves its boxes behind.
                ("pasting a part", &|| {
                    buffer.insert_range(&mut at(5, 60), &at(10, 1), &at(10, 3));
                }),
                ("deleting the end", &|| {
                    buffer.delete(&mut at(15, 0), &mut buffer.end_iter());
                }),
            ];
            for (name, edit) in edits {
                edit();
                area.check(name);
            }
            let mut config = area.config.clone();
            for (size, height) in [(20.0, 0.0), (20.0, 30.0), (16.0, 0.0)] {
                config.style.font_size = Points(size);
                config.style.line_height = Points(height);
                area.configure(&config);
                area.check(&format!("{size} px, {height} high"));
            }
            // A single line in the meantime, and back.
            config.multiline = false;
            area.configure(&config);
            area.configure(&area.config);
            area.view()
                .buffer()
                .set_text("\u{4e2d} word\nword \u{4e2d}");
            area.check("another editor");
        });
    }

    /// Whether `view` draws something red: the caret of the test below.
    fn draws_red(view: &gtk::TextView) -> bool {
        crate::gtk_test::pixels(view)
            .iter()
            .any(|p| p[0] > 160 && p[1] < 80 && p[2] < 80 && p[3] > 160)
    }

    /// A theme in the user's `gtk.css` styles GTK's own text widgets, not an
    /// app's inputs (nor the editors' keyboard sinks, which are inputs that
    /// draw nothing).
    ///
    /// The theme's `font-size` also covers where a line stands: GTK centers
    /// it by the font of the last measure, and an input is measured before
    /// its own style sheet applies (`NshView`'s `size_allocate`).
    #[test]
    fn a_user_theme_leaves_inputs_as_the_app_styles_them() {
        use nsh_core::{MountItem, ROOT_ID, ViewKind};

        use crate::gtk_test::{UserTheme, apply, frame, pixels, run, show, surface, view};

        run(|| {
            for multiline in [false, true] {
                let drawn = |color| {
                    let surface = surface();
                    let mut style = ResolvedTextStyle {
                        font_size: Points(15.0),
                        ..Default::default()
                    };
                    style.color = color;
                    apply(
                        &surface,
                        &[
                            MountItem::Create {
                                id: 2,
                                kind: ViewKind::Input,
                            },
                            MountItem::Insert {
                                parent: ROOT_ID,
                                child: 2,
                                before: None,
                            },
                            MountItem::Frame {
                                id: 2,
                                frame: frame(0.0, 0.0, 160.0, 60.0),
                            },
                            MountItem::Input {
                                id: 2,
                                config: Box::new(InputConfig {
                                    multiline,
                                    style,
                                    ..Default::default()
                                }),
                            },
                            MountItem::InputContent {
                                id: 2,
                                content: frame(0.0, 0.0, 160.0, 60.0),
                            },
                        ],
                    );
                    let field = view(&surface, 2);
                    let window = show(&surface);
                    let input = field.state().input.clone().expect("input state");
                    let editor = input.editor.borrow().clone();
                    editor.set_text("words");
                    let widget = editor.widget();
                    assert!(crate::gtk_test::wait_until(|| {
                        widget.is_mapped() && widget.width() > 0
                    }));
                    let pixels = pixels(&widget);
                    window.destroy();
                    pixels
                };
                let ink = nsh_core::Color(0x2060_a0ff);
                let plain = drawn(ink);
                assert!(plain.iter().any(|p| p[3] != 0), "the text is drawn");
                assert_eq!(plain, drawn(ink), "drawn the same each time");
                let _theme = UserTheme::new(
                    "text, .view, textview > text { background-color: #ff0000; color: #00ff00; \
                     padding: 7px; font-size: 30px; }",
                );
                let themed = drawn(ink);
                assert!(plain == themed, "themed (multiline={multiline})");
            }
        });
    }

    /// An input method module that holds its client widget, as Fcitx's and
    /// IBus's for GTK 4 do.
    mod holding_im {
        use std::cell::RefCell;

        use gtk4::{self as gtk, gio, glib, prelude::*, subclass::prelude::*};

        pub(super) const NAME: &str = "nsh-test-holding";

        #[derive(Default)]
        pub(super) struct Imp {
            client: RefCell<Option<gtk::Widget>>,
        }

        #[glib::object_subclass]
        impl ObjectSubclass for Imp {
            const NAME: &'static str = "NshTestHoldingIm";
            type Type = Im;
            type ParentType = gtk::IMContext;

            /// GTK's own `get_preedit_string`: the binding's writes the
            /// cursor where GTK, which wants only the text, passes null.
            fn class_init(class: &mut Self::Class) {
                let class = std::ptr::from_mut(class).cast::<gtk::ffi::GtkIMContextClass>();
                // SAFETY: the class of a type derived from `GtkIMContext`
                // starts with that type's, as its parent's class is one,
                // and both live as long as their types, which are static.
                unsafe {
                    let parent = glib::gobject_ffi::g_type_class_peek_parent(class.cast())
                        .cast::<gtk::ffi::GtkIMContextClass>();
                    (*class).get_preedit_string = (*parent).get_preedit_string;
                }
            }
        }

        impl ObjectImpl for Imp {}

        impl IMContextImpl for Imp {
            fn set_client_widget<P: IsA<gtk::Widget>>(&self, widget: Option<&P>) {
                let old = self.client.replace(widget.map(|w| w.clone().upcast()));
                drop(old);
            }
        }

        glib::wrapper! {
            pub(super) struct Im(ObjectSubclass<Imp>) @extends gtk::IMContext;
        }

        pub(super) fn register() {
            gio::IOExtensionPoint::implement("gtk-im-module", Im::static_type(), NAME, -1);
        }
    }

    /// #7797: an input method that holds its client keeps no editor alive
    /// once its input is unmounted or changes `multiline`.
    #[test]
    fn a_discarded_editor_is_freed_from_an_input_method_that_holds_it() {
        use nsh_core::{MountItem, ROOT_ID, ViewKind};

        use crate::gtk_test::{apply, frame, run, show, surface, view, wait_until};

        run(|| {
            holding_im::register();
            for multiline in [false, true] {
                let input = |multiline| MountItem::Input {
                    id: 2,
                    config: Box::new(InputConfig {
                        multiline,
                        ..Default::default()
                    }),
                };
                let surface = surface();
                apply(
                    &surface,
                    &[
                        MountItem::Create {
                            id: 2,
                            kind: ViewKind::Input,
                        },
                        MountItem::Insert {
                            parent: ROOT_ID,
                            child: 2,
                            before: None,
                        },
                        MountItem::Frame {
                            id: 2,
                            frame: frame(0.0, 0.0, 160.0, 60.0),
                        },
                        input(multiline),
                    ],
                );
                // The editor as a desktop with such a module makes it, its
                // module loaded.
                let held = || {
                    let editor = editor(&view(&surface, 2)).expect("an editor");
                    editor.set_property("im-module", holding_im::NAME);
                    let im = im_context(&editor).expect("an input method");
                    im.reset();
                    editor.downgrade()
                };
                let window = show(&surface);

                let replaced = held();
                let state = view(&surface, 2)
                    .state()
                    .input
                    .clone()
                    .expect("input state");
                // A value set with the switch is newer than the user's edits.
                let count = state.count.get();
                let value = MountItem::InputValue {
                    id: 2,
                    text: "value".into(),
                    count,
                };
                apply(&surface, &[input(!multiline), value]);
                assert_eq!(state.count.get(), count, "the switch is no edit");
                assert_eq!(state.editor.borrow().text(), "value");
                drop(state);
                assert!(
                    wait_until(|| replaced.upgrade().is_none()),
                    "the replaced editor is freed (multiline={multiline})"
                );

                let removed = held();
                apply(
                    &surface,
                    &[MountItem::Remove { id: 2 }, MountItem::Delete { id: 2 }],
                );
                assert!(
                    wait_until(|| removed.upgrade().is_none()),
                    "the unmounted editor is freed (multiline={})",
                    !multiline
                );
                window.destroy();
            }
        });
    }

    /// GTK draws an area's caret at the start of the preedit text.
    #[test]
    fn a_composing_area_hides_its_caret() {
        crate::gtk_test::run(|| {
            let view = gtk::TextView::new();
            view.buffer().set_text("one");
            let config = InputConfig {
                caret_color: Some(nsh_core::Color(0xff0000ff)),
                ..Default::default()
            };
            let provider = gtk::CssProvider::new();
            provider.load_from_string(&css(&config));
            add_provider(&view, &provider);
            let window = gtk::Window::new();
            window.set_child(Some(&view));
            window.present();
            crate::gtk_test::wait_until(|| view.height() > 0);
            view.grab_focus();
            view.set_cursor_visible(true);
            let shown = crate::gtk_test::wait_until(|| draws_red(&view));
            view.add_css_class("nsh-composing");
            // The caret blinks: it has to stay away for longer than a blink.
            let settled = std::time::Instant::now() + std::time::Duration::from_millis(200);
            crate::gtk_test::wait_until(|| std::time::Instant::now() >= settled);
            let until = std::time::Instant::now() + std::time::Duration::from_millis(2500);
            let mut hidden = true;
            crate::gtk_test::wait_until(|| {
                hidden &= !draws_red(&view);
                std::time::Instant::now() >= until
            });
            window.destroy();
            assert!(shown, "the caret shows before composing");
            assert!(hidden, "the caret hides while composing");
        });
    }

    /// `commit_composition` resets the input method each editor composes
    /// through: its preedit reaches the editor's `preedit-changed`.
    #[test]
    fn editors_give_their_input_method() {
        crate::gtk_test::run(|| {
            let line = gtk::Text::new();
            let area = gtk::TextView::new();
            let heard = Rc::new(Cell::new(0));
            let h = heard.clone();
            line.connect_preedit_changed(move |_, _| h.set(h.get() + 1));
            let h = heard.clone();
            area.connect_preedit_changed(move |_, _| h.set(h.get() + 10));
            for editor in [line.upcast_ref::<gtk::Widget>(), area.upcast_ref()] {
                im_context(editor)
                    .expect("an input method")
                    .emit_by_name::<()>("preedit-changed", &[]);
            }
            assert_eq!(heard.get(), 11);
            // A read-only line has none to compose through.
            line.set_editable(false);
            assert!(im_context(line.upcast_ref()).is_none());
        });
    }

    /// Carets in the order of the text are bisected, the others looked
    /// through; an `x` left of the first caret is at it.
    #[test]
    fn the_nearest_caret() {
        let asked = Cell::new(0);
        let at = |text: &str, x: f32, carets: &[f32]| {
            asked.set(0);
            nearest_caret(text, x, |at| {
                asked.set(asked.get() + 1);
                carets[at as usize]
            })
        };
        let even = [0.0, 10.0, 20.0, 30.0];
        for (x, caret) in [
            (-5.0, 0),
            (4.0, 0),
            (6.0, 1),
            (20.0, 2),
            (24.0, 2),
            (90.0, 3),
        ] {
            assert_eq!(at("123", x, &even), caret, "at {x}");
        }
        assert_eq!(at("", 7.0, &[0.0]), 0);
        // The middle one is a cluster of three characters.
        let cluster = [0.0, 10.0, 10.0, 10.0, 30.0, 40.0];
        assert_eq!(at("a👨\u{200d}👩b", 12.0, &cluster), 1);
        assert_eq!(at("a👨\u{200d}👩b", 28.0, &cluster), 4);
        // Right-to-left letters, and digits in a right-to-left paragraph.
        assert_eq!(at("אבג", 21.0, &[30.0, 20.0, 10.0, 0.0]), 1);
        assert_eq!(at("1 2", 8.5, &[20.0, 10.0, 8.0, 0.0]), 2);

        let long: Vec<f32> = (0..=20_000).map(|i| i as f32).collect();
        assert_eq!(at(&"x".repeat(20_000), 7_000.2, &long), 7_000);
        assert!(asked.get() < 40, "asked for {} carets", asked.get());
    }

    #[test]
    fn utf16_offsets() {
        let s = "a😀b";
        assert_eq!(char_to_utf16(s, 0), 0);
        assert_eq!(char_to_utf16(s, 1), 1);
        assert_eq!(char_to_utf16(s, 2), 3);
        assert_eq!(char_to_utf16(s, 3), 4);
        assert_eq!(char_to_utf16(s, 9), 4);
        assert_eq!(utf16_to_char(s, 0), 0);
        assert_eq!(utf16_to_char(s, 1), 1);
        assert_eq!(utf16_to_char(s, 2), 2);
        assert_eq!(utf16_to_char(s, 3), 2);
        assert_eq!(utf16_to_char(s, 4), 3);
        assert_eq!(utf16_to_char(s, 99), 3);
    }

    #[test]
    fn keys() {
        assert_eq!(key_of("\n"), "Enter");
        assert_eq!(key_of("x"), "x");
    }

    #[test]
    fn typing_keys() {
        use gtk::gdk::{Key, ModifierType as M};
        assert!(types(Key::a, M::empty()));
        assert!(types(Key::A, M::SHIFT_MASK));
        assert!(types(Key::Return, M::empty()));
        assert!(!types(Key::BackSpace, M::empty()));
        assert!(!types(Key::Delete, M::empty()));
        assert!(!types(Key::x, M::CONTROL_MASK));
        assert!(undoes(Key::z, M::CONTROL_MASK));
        assert!(undoes(Key::Z, M::CONTROL_MASK | M::SHIFT_MASK));
        assert!(!undoes(Key::z, M::empty()));
    }

    #[test]
    fn returns_that_submit() {
        use gtk::gdk::ModifierType as M;
        assert!(submits(SubmitBehavior::Submit, M::empty()));
        assert!(submits(SubmitBehavior::BlurAndSubmit, M::CONTROL_MASK));
        assert!(!submits(SubmitBehavior::Submit, M::SHIFT_MASK));
        assert!(!submits(SubmitBehavior::BlurAndSubmit, M::ALT_MASK));
        assert!(!submits(SubmitBehavior::Newline, M::empty()));
    }

    #[test]
    fn families() {
        assert_eq!(css_families("system-ui"), None);
        assert_eq!(css_families("ui-monospace").as_deref(), Some("monospace"));
        assert_eq!(
            css_families("Inter, 'Noto Sans', serif").as_deref(),
            Some("\"Inter\", \"Noto Sans\", serif")
        );
    }

    #[test]
    fn input_font_features_override_variants_and_reset() {
        let mut config = InputConfig::default();
        config.style.font_variant = nsh_core::FontVariant(nsh_core::FontVariant::TABULAR_NUMS);
        assert!(css(&config).contains("font-feature-settings: \"tnum\" 1;"));
        config.style.font_feature_settings =
            nsh_core::FontFeatureSettings::parse("'tnum' 0, 'ss01' 3").unwrap();
        assert!(css(&config).contains("font-feature-settings: \"ss01\" 3, \"tnum\" 0;"));
        config.style.font_feature_settings = Default::default();
        config.style.font_variant = Default::default();
        assert!(!css(&config).contains("font-feature-settings"));
    }

    #[test]
    fn alignment() {
        assert_eq!(xalign(TextAlign::Auto, false), 0.0);
        assert_eq!(xalign(TextAlign::Auto, true), 1.0);
        assert_eq!(xalign(TextAlign::Center, true), 0.5);
    }

    /// A press passed on to an input puts the caret where it lands: on the
    /// line pressed, at the nearest edge of a character, past a line's end
    /// too. Not while the input is not focused, nor over the text its focus
    /// selected.
    #[test]
    fn a_press_passed_on_places_the_caret() {
        use nsh_core::{MountItem, ROOT_ID, ViewKind};

        use crate::gtk_test::{apply, frame, run, show, surface, view, wait_until};

        run(|| {
            for (multiline, text) in [
                (false, "12345"),
                (false, "ab אבג cd"),
                (false, "tel ٠١٢ ٣٤٥ ٦٧٨"),
                (false, "a👨\u{200d}👩\u{200d}👧é世b"),
                (true, "12345\n12345\n12345"),
            ] {
                let configure = |select_text_on_focus| MountItem::Input {
                    id: 2,
                    config: Box::new(InputConfig {
                        multiline,
                        select_text_on_focus,
                        ..Default::default()
                    }),
                };
                let surface = surface();
                apply(
                    &surface,
                    &[
                        MountItem::Create {
                            id: 2,
                            kind: ViewKind::Input,
                        },
                        MountItem::Insert {
                            parent: ROOT_ID,
                            child: 2,
                            before: None,
                        },
                        MountItem::Frame {
                            id: 2,
                            frame: frame(10.0, 10.0, 160.0, 100.0),
                        },
                        configure(false),
                    ],
                );
                let field = view(&surface, 2);
                value(&field, text, 0);
                let window = show(&surface);
                assert!(wait_until(|| field.is_mapped() && field.width() > 0));
                let input = field.state().input.clone().expect("input state");
                let editor = input.editor.borrow().clone();

                let before = editor.selection();
                place_caret(&field, point(px(150.0), px(50.0)));
                assert_eq!(editor.selection(), before, "placed without the focus");

                focus(&field);
                assert!(wait_until(|| input.focused.get()));
                // Each place, pressed a little to either side of its caret.
                let length = text.chars().count() as i32;
                let carets: Vec<_> = (0..=length)
                    .map(|at| {
                        editor.select(at, at);
                        let caret = editor.caret_bounds(field.upcast_ref()).expect("a caret");
                        assert!(caret.size.height.0 > 0.0);
                        caret
                    })
                    .collect();
                for (at, caret) in carets.iter().enumerate() {
                    for beside in [-1.0, 1.0] {
                        editor.select(0, 0);
                        let y = caret.origin.y + caret.size.height / 2.0;
                        place_caret(&field, point(caret.origin.x + px(beside), y));
                        let (start, end) = editor.selection();
                        assert_eq!(start, end);
                        assert_eq!(
                            carets[start as usize].origin, caret.origin,
                            "{text:?}: pressed at {at}, the caret is at {start}"
                        );
                        // Not inside a cluster, whose carets are at its start.
                        assert!(
                            start == 0
                                || start == length
                                || carets[start as usize - 1].origin != caret.origin,
                            "{text:?}: the caret is inside a character, at {start}"
                        );
                    }
                }
                // Past the end of the first line.
                let first = text.lines().next().expect("a line").chars().count() as i32;
                place_caret(
                    &field,
                    point(px(155.0), carets[0].origin.y + carets[0].size.height / 2.0),
                );
                assert_eq!(editor.selection(), (first, first), "{text:?}");

                blur(&field);
                assert!(wait_until(|| !input.focused.get()));
                apply(&surface, &[configure(true)]);
                focus(&field);
                assert!(wait_until(|| input.focused.get()));
                let middle = point(carets[2].origin.x, carets[2].origin.y + px(4.0));
                place_caret(&field, middle);
                assert_eq!(editor.selection(), (0, length), "the text stays selected");
                editor.select(0, 0);
                place_caret(&field, middle);
                let (start, end) = editor.selection();
                assert_eq!(start, end);
                assert_eq!(carets[start as usize].origin, carets[2].origin);
                window.destroy();
            }
        });
    }

    /// A pending user edit waits for the main loop to be idle, and `flush_in`
    /// reports it immediately for the focused input under `root` without
    /// touching an input in a sibling subtree of the same window.
    #[test]
    fn flush_in_reports_pending_edits_under_root_only() {
        use nsh_core::{MountItem, ROOT_ID, ViewKind};

        use crate::gtk_test::{apply, frame, run, surface, view, wait_until};

        run(|| {
            for multiline in [false, true] {
                let surface = surface();
                apply(
                    &surface,
                    &[
                        MountItem::Create {
                            id: 2,
                            kind: ViewKind::Input,
                        },
                        MountItem::Insert {
                            parent: ROOT_ID,
                            child: 2,
                            before: None,
                        },
                        MountItem::Frame {
                            id: 2,
                            frame: frame(0.0, 0.0, 160.0, 40.0),
                        },
                        MountItem::Input {
                            id: 2,
                            config: Box::new(InputConfig {
                                multiline,
                                ..Default::default()
                            }),
                        },
                    ],
                );
                let field = view(&surface, 2);
                surface.root.set_hexpand(true);
                surface.root.set_vexpand(true);
                let host = gtk::Box::new(gtk::Orientation::Vertical, 0);
                let other = gtk::Box::new(gtk::Orientation::Vertical, 0);
                host.append(&surface.root);
                host.append(&other);
                let window = gtk::Window::new();
                window.set_default_size(200, 200);
                window.set_child(Some(&host));
                window.present();
                assert!(wait_until(|| field.is_mapped() && field.width() > 0));
                focus(&field);
                assert!(wait_until(|| {
                    RootExt::focus(&window).is_some_and(|f| f.is_ancestor(&field))
                }));
                let input = field.state().input.clone().expect("input state");
                let editor = input.editor.borrow().clone();
                // User edit (outside `applying`): queues `flush_change` for idle.
                editor.set_text("hello");
                assert!(
                    input.pending.get(),
                    "edit waits for idle (multiline={multiline})"
                );

                // A sibling root in the same window does not flush this input.
                flush_in(other.upcast_ref());
                assert!(
                    input.pending.get(),
                    "sibling root leaves edit pending (multiline={multiline})"
                );

                // Flushing the input's own root reports the edit synchronously.
                flush_in(surface.root.upcast_ref());
                assert!(
                    !input.pending.get(),
                    "flush_in clears pending before idle (multiline={multiline})"
                );
                window.destroy();
            }
        });
    }

    #[test]
    fn single_line_input_and_placeholder_follow_pango_language() {
        use nsh_core::{MountItem, ROOT_ID, ViewKind};

        use crate::gtk_test::{apply, frame, run, surface, view};

        run(|| {
            let surface = surface();
            let zh = nsh_core::platform::Locale::parse("zh-CN").unwrap();
            let ja = nsh_core::platform::Locale::parse("ja").unwrap();
            let mut cfg = InputConfig {
                multiline: false,
                placeholder: "直骨海".into(),
                locale: Some(zh),
                ..Default::default()
            };
            apply(
                &surface,
                &[
                    MountItem::Create {
                        id: 2,
                        kind: ViewKind::Input,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 2,
                        frame: frame(0.0, 0.0, 160.0, 32.0),
                    },
                    MountItem::Input {
                        id: 2,
                        config: Box::new(cfg.clone()),
                    },
                ],
            );
            let field = view(&surface, 2);
            let input = field.state().input.clone().expect("input state");
            let Editor::Line(text) = input.editor.borrow().clone() else {
                panic!("expected single-line GtkText");
            };
            assert_eq!(
                text.pango_context()
                    .language()
                    .map(|l| l.to_string())
                    .as_deref(),
                Some("zh-cn")
            );
            assert_eq!(
                input
                    .placeholder
                    .pango_context()
                    .language()
                    .map(|l| l.to_string())
                    .as_deref(),
                Some("zh-cn")
            );

            cfg.locale = Some(ja);
            config(&surface, &field, &cfg);
            assert_eq!(
                text.pango_context()
                    .language()
                    .map(|l| l.to_string())
                    .as_deref(),
                Some("ja")
            );
            assert_eq!(
                input
                    .placeholder
                    .pango_context()
                    .language()
                    .map(|l| l.to_string())
                    .as_deref(),
                Some("ja")
            );

            cfg.locale = None;
            config(&surface, &field, &cfg);
            assert_ne!(
                text.pango_context()
                    .language()
                    .map(|l| l.to_string())
                    .as_deref(),
                Some("ja")
            );
        });
    }

    #[test]
    fn shortcut_arms_focus_fence_and_composing_yields_escape() {
        use std::sync::Arc;

        use nsh_core::{
            MountItem, ROOT_ID, ViewKind,
            keymap::{KeyBinding, Keymap, Keystroke, When},
            platform::Os,
        };

        use crate::gtk_test::{apply, frame, run, surface, view, wait_until};

        run(|| {
            let surface = surface();
            let mod_p = Keystroke::parse("mod+p", Os::Linux).unwrap();
            let esc = Keystroke::parse("escape", Os::Linux).unwrap();
            let keymap = Arc::new(Keymap::new(vec![
                KeyBinding::new(1, mod_p, When::Always, false),
                KeyBinding::new(2, esc, When::Always, false),
            ]));
            apply(
                &surface,
                &[
                    MountItem::Keymap(keymap),
                    MountItem::Create {
                        id: 2,
                        kind: ViewKind::Input,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 2,
                        frame: frame(0.0, 0.0, 160.0, 40.0),
                    },
                    MountItem::Input {
                        id: 2,
                        config: Box::new(InputConfig::default()),
                    },
                ],
            );
            let field = view(&surface, 2);
            surface.root.set_hexpand(true);
            surface.root.set_vexpand(true);
            let window = gtk::Window::new();
            window.set_default_size(200, 200);
            window.set_child(Some(&surface.root));
            window.present();
            assert!(wait_until(|| field.is_mapped() && field.width() > 0));
            focus(&field);
            assert!(wait_until(|| {
                RootExt::focus(&window).is_some_and(|f| f.is_ancestor(&field))
            }));

            // Consumed non-Escape shortcuts arm the focus fence immediately.
            disarm(&surface);
            assert!(crate::keymap::press(&surface, mod_p));
            assert!(is_armed(&surface));

            // Escape does not arm the focus fence.
            disarm(&surface);
            assert!(crate::keymap::press(&surface, esc));
            assert!(!is_armed(&surface));

            // While composing preedit, Escape yields to the IME instead of firing app shortcuts.
            let input = field.state().input.clone().expect("input state");
            input.composition.borrow_mut().replace("ni".into());
            assert!(composing_focused(&surface));
            assert!(!crate::keymap::press(&surface, esc));

            // Once composition ends, Escape fires the app shortcut again.
            input.composition.borrow_mut().take();
            assert!(!composing_focused(&surface));
            assert!(crate::keymap::press(&surface, esc));

            window.destroy();
        });
    }
}

/// The caret's blink. GTK fades the caret of a focused field in and out on
/// the frame clock, which repaints the window every refresh for as long as
/// it blinks (10 s after the last keystroke): a key then waits for the next
/// of those frames, which the compositor paces to the refresh, and its
/// answer reaches the screen a refresh late. Inputs blink their caret here
/// instead, with GTK's settings, by switching it on and off
/// (`nsh-caret-off`, the input's style sheet): two repaints a blink, and a
/// key paints at once.
mod blink {
    use std::{
        cell::Cell,
        time::{Duration, Instant},
    };

    use gtk4::{self as gtk, glib, prelude::*};

    use super::InputState;

    /// The blink GTK's settings ask for: the period, and how long after the
    /// last edit the caret blinks before it stays on.
    #[derive(Clone, Copy)]
    struct Blink {
        time: Duration,
        timeout: Duration,
    }

    thread_local! {
        /// `None` until taken over, then `Some(None)` when the user turned
        /// blinking off.
        static BLINK: Cell<Option<Option<Blink>>> = const { Cell::new(None) };
    }

    /// Turns GTK's blink off once, keeping what its settings asked for.
    pub(super) fn take_over() {
        if BLINK.get().is_some() {
            return;
        }
        let Some(settings) = gtk::Settings::default() else {
            return;
        };
        let blink = settings.is_gtk_cursor_blink().then(|| Blink {
            time: Duration::from_millis(settings.gtk_cursor_blink_time().max(100) as u64),
            timeout: Duration::from_secs(settings.gtk_cursor_blink_timeout().max(1) as u64),
        });
        BLINK.set(Some(blink));
        if blink.is_some() {
            settings.set_gtk_cursor_blink(false);
        }
    }

    /// Shows the caret of `input` and, while it is focused, blinks it anew:
    /// on focus, on edits and on keys, as GTK does.
    pub(super) fn restart(input: &std::rc::Rc<InputState>) {
        if let Some(source) = input.blink.take() {
            source.remove();
        }
        let widget = input.editor.borrow().widget();
        widget.remove_css_class("nsh-caret-off");
        let Some(Some(blink)) = BLINK.get() else {
            return;
        };
        if !input.focused.get() {
            return;
        }
        let started = Instant::now();
        let weak = std::rc::Rc::downgrade(input);
        // On for two thirds of the period, off for one, as GTK does.
        let on = blink.time * 2 / 3;
        let off = blink.time / 3;
        schedule(weak, on, off, started, blink.timeout, true);
    }

    fn schedule(
        weak: std::rc::Weak<InputState>,
        on: Duration,
        off: Duration,
        started: Instant,
        timeout: Duration,
        visible: bool,
    ) {
        let Some(input) = weak.upgrade() else {
            return;
        };
        let delay = if visible { on } else { off };
        let next = weak.clone();
        let source = glib::timeout_add_local_once(delay, move || {
            let Some(input) = next.upgrade() else {
                return;
            };
            input.blink.take();
            let widget = input.editor.borrow().widget();
            if !input.focused.get() {
                widget.remove_css_class("nsh-caret-off");
                return;
            }
            // Past the timeout the caret stays on.
            if visible && started.elapsed() < timeout {
                widget.add_css_class("nsh-caret-off");
                schedule(next, on, off, started, timeout, false);
            } else if !visible {
                widget.remove_css_class("nsh-caret-off");
                schedule(next, on, off, started, timeout, true);
            }
        });
        *input.blink.borrow_mut() = Some(source);
    }
}
