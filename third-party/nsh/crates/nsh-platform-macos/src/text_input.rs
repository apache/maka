//! Text inputs: an `NSTextField` (single line; `NSSecureTextField` for
//! `secureTextEntry`) or an `NSTextView` in an `NSScrollView`
//! (`multiline`) at the content box the core laid out (inside padding and
//! border), in a view that fills the input's ([`InputPad`]): a click
//! anywhere in the input, its padding too, edits at the nearest point.
//!
//! The view draws the decoration (background, border, corners) from the
//! core's style like any other view, so the editors draw only text: they
//! are borderless, without a background or focus ring, with the config's
//! font, colors, letter spacing, alignment and font smoothing
//! ([`draw_glyphs`]). A single-line field shows its own
//! placeholder (an attributed one); a text view has none, so a label under
//! it shows the placeholder while the text is empty, an input method's
//! composition counting as text. Single-line text and placeholders share
//! the field editor's natural font metrics; multiline paragraphs use the
//! configured line height, its extra space split above and below the text
//! ([`LineBox`]), as the caret is as tall as a line fragment.
//!
//! A scaled or translated ancestor requires hosting the pad above its
//! layer transform so AppKit's geometry matches the drawn editor. Rounded
//! clips from intervening ancestors are copied into the pad's coordinates
//! for drawing and picking. Placement and clips follow scrolling and zoom
//! without ending the edit ([`sync`]).
//!
//! The fields are subclasses ([`define_field!`]) only to hear what AppKit
//! tells a field's delegate's delegate: AppKit edits a field with the
//! window's shared field editor, whose delegate is the field, so the
//! field sees each change before it happens (`maxLength`, `onKeyPress`),
//! selection changes and the end of editing; it also learns when it takes
//! the focus. Text views are subclassed for their focus; the rest comes to
//! an [`InputDelegate`] (`NSTextFieldDelegate` / `NSTextViewDelegate`):
//! changes, return, Escape, Tab and Up/Down (reported without taking
//! AppKit's caret movement away).
//!
//! Every user edit increments the input's edit count and reports
//! `onChangeText` with it (always, as the engine keeps the text); a value
//! from JS based on an older count is stale and dropped, with a selection
//! JS set in its batch, so fast typing is never overwritten. Programmatic changes (JS values, swapping editors)
//! report nothing. Offsets and lengths are UTF-16 units, as `NSString`'s.
//!
//! An input method's composition (the editor's marked text) is followed
//! natively and reported as `onCompositionChange`: as it starts and
//! changes (AppKit tells only of the selection then: marking text sends no
//! `textDidChange:`), and as it ends, after the `onChangeText` of the
//! committed text. Meanwhile the core measures the input with what it
//! shows, the composition included (`EngineControl::input_composing`). A value from JS that comes during a composition waits for its
//! end: setting the text then would end the input method's session and
//! commit what it composes. Leaving the input commits the composition, as
//! a browser's blur does ([`commit_marked`]): what was composed stays and
//! is reported before the composition ends.
//!
//! Focus follows desktop habits: Tab moves between fields (the window
//! recalculates its key view loop), Escape leaves the field, and clicking
//! a field places the caret there; `focus()` puts the caret at the end
//! rather than selecting everything as AppKit does.
//!
//! Input accessory views (`inputAccessoryViewID`) belong over a software
//! keyboard and have no meaning on the desktop: they are never shown.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::VecDeque,
    ptr::NonNull,
    rc::{Rc, Weak},
};

use block2::RcBlock;
use nsh_core::{
    Bounds, Color, EventKind, EventPayload, FontSmoothing, InputConfig, Matrix, PayloadValue,
    Points, SubmitBehavior, TextAlign, ViewKind,
    geometry::{Point, Size, px},
    platform::Os,
    tailwind::state,
    text_edit::{char_len, clip_chars},
};
use objc2::{
    AnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject, Bool, ProtocolObject, Sel},
    sel,
};
use objc2_app_kit::{
    NSAccessibilityConfirmAction, NSApplication, NSBorderType, NSCell, NSColor, NSControl,
    NSControlTextEditingDelegate, NSDragOperation, NSDraggingInfo, NSEvent, NSEventModifierFlags,
    NSEventPhase, NSEventType, NSFocusRingType, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSGestureRecognizer, NSGestureRecognizerState,
    NSGraphicsContext, NSKernAttributeName, NSLineBreakMode, NSMutableParagraphStyle,
    NSParagraphStyle, NSParagraphStyleAttributeName, NSPasteboard, NSResponder, NSScrollElasticity,
    NSScrollView, NSSecureTextField, NSSecureTextFieldCell, NSSpellChecker, NSText,
    NSTextAlignment, NSTextDelegate, NSTextElement, NSTextElementProvider, NSTextField,
    NSTextFieldCell, NSTextFieldDelegate, NSTextInputClient, NSTextLayoutFragment,
    NSTextLayoutManager, NSTextLayoutManagerDelegate, NSTextLocation, NSTextStorage,
    NSTextStorageDelegate, NSTextStorageEditActions, NSTextView, NSTextViewDelegate,
    NSValidatedUserInterfaceItem, NSView, NSWritingDirection,
};
use objc2_core_foundation::{CGAffineTransform, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGContext, CGPath};
use objc2_foundation::{
    NSAlignmentOptions, NSArray, NSAttributedString, NSAttributedStringKey, NSDictionary,
    NSMutableDictionary, NSNotification, NSNotificationCenter, NSNumber, NSObject,
    NSObjectProtocol, NSPoint, NSRange, NSRect, NSString, NSUndoManager,
    NSUndoManagerDidRedoChangeNotification, NSUndoManagerDidUndoChangeNotification, NSValue,
};
use objc2_quartz_core::{CALayer, CAShapeLayer};
use rustc_hash::FxHashMap;

use crate::{
    surface::Surface,
    view::{NshView, ns_rect},
};

/// The view that edits.
#[derive(Clone)]
enum Editor {
    /// Single line (`secure`: an `NSSecureTextField`).
    Line {
        field: Retained<NSTextField>,
        secure: bool,
    },
    /// Several lines: a text view scrolled by its scroll view.
    Area {
        scroller: Retained<NSScrollView>,
        view: Retained<NSTextView>,
        /// Retained because `NSTextView.textStorage` is an assign property.
        storage: Retained<NSTextStorage>,
    },
}

impl Editor {
    /// Clears this editor's undo records without changing another input's history.
    fn clear_undo(
        &self,
        fallback: Option<&Retained<NSUndoManager>>,
        fallback_storage: Option<&Retained<NSTextStorage>>,
    ) -> Option<Retained<NSUndoManager>> {
        match self {
            Editor::Area { view, storage, .. } => {
                let manager = view.undoManager().or_else(|| fallback.cloned())?;
                // SAFETY: AppKit registers text undo operations with the text storage as target.
                unsafe { manager.removeAllActionsWithTarget(storage) };
                Some(manager)
            }
            // AppKit leaves a single-line field's undo records on the window's
            // undo manager targeting the shared field editor's text storage
            // even after focus leaves the field.
            Editor::Line { field, .. } => {
                if let Some(view) = field
                    .currentEditor()
                    .and_then(|e| e.downcast::<NSTextView>().ok())
                {
                    view.breakUndoCoalescing();
                    let manager = view.undoManager().or_else(|| fallback.cloned())?;
                    // SAFETY: the field editor's own text storage (an assign
                    // property, retained here while used), which AppKit
                    // registers its text undo operations with as target.
                    unsafe {
                        let storage = view.textStorage().or_else(|| fallback_storage.cloned())?;
                        manager.removeAllActionsWithTarget(&storage);
                    }
                    return Some(manager);
                }
                let manager = fallback?.clone();
                let storage = fallback_storage?;
                // SAFETY: AppKit registers text undo operations with the field editor's text storage as target.
                unsafe { manager.removeAllActionsWithTarget(storage) };
                Some(manager)
            }
        }
    }

    /// The view hosted in the input's view.
    fn host(&self) -> Retained<NSView> {
        match self {
            Editor::Line { field, .. } => Retained::from(&***field as &NSView),
            Editor::Area { scroller, .. } => Retained::from(&**scroller as &NSView),
        }
    }

    /// The view that takes the focus.
    fn responder(&self) -> Retained<NSView> {
        match self {
            Editor::Line { field, .. } => Retained::from(&***field as &NSView),
            Editor::Area { view, .. } => Retained::from(&***view as &NSView),
        }
    }

    /// The text view that edits now: the field editor while a field is
    /// edited, the text view of an area.
    fn editing(&self) -> Option<Retained<NSText>> {
        match self {
            Editor::Line { field, .. } => field.currentEditor(),
            Editor::Area { view, .. } => Some(Retained::from(&***view as &NSText)),
        }
    }

    fn ns_text(&self) -> Retained<NSString> {
        match self {
            // While a field is edited, its text is the field editor's.
            Editor::Line { field, .. } => match field.currentEditor() {
                Some(editor) => editor.string(),
                None => field.stringValue(),
            },
            Editor::Area { view, .. } => view.string(),
        }
    }

    fn text(&self) -> String {
        let string = self.ns_text();
        input_text(&string, NSRange::new(0, string.length()))
    }

    /// The UTF-16 start offset and text an input method is composing in
    /// the editor (its marked text), while a composition is in progress.
    fn marked_text(&self) -> Option<(usize, String)> {
        let editing = self.editing()?;
        let view = editing.downcast_ref::<NSTextView>()?;
        if !view.hasMarkedText() {
            return None;
        }
        let range = view.markedRange();
        let string = view.string();
        // An empty marked range composes nothing (marking an empty string
        // unmarks).
        if range.length == 0
            || range
                .location
                .checked_add(range.length)
                .is_none_or(|end| end > string.length())
        {
            return None;
        }
        Some((range.location, input_text(&string, range)))
    }

    fn is_empty(&self) -> bool {
        self.ns_text().length() == 0
    }

    /// The selection (UTF-16), if the editor has one: a field only has one
    /// while it is edited.
    fn selection(&self) -> Option<(u32, u32)> {
        let r = self.editing()?.selectedRange();
        Some((r.location as u32, (r.location + r.length) as u32))
    }

    /// The caret at the selection's end in `target`'s coordinates, while
    /// the editor edits: where the text system draws its insertion point.
    fn caret(editing: &NSText, target: &NSView, precise: bool) -> Option<Bounds<Points>> {
        let text_view = editing.downcast_ref::<NSTextView>()?;
        let window = text_view.window()?;
        let range = text_view.selectedRange();
        let at = NSRange::new(range.location + range.length, 0);
        // A multiline input's text view answers the strict query, without
        // the input-method fallback its `firstRectForCharacterRange` adds
        // for marked text: the visible part that falls back to is not where
        // the caret is. The deferred report asks for the laid-out insertion
        // point instead: TextKit 2 can answer zero, or a non-zero estimate,
        // while its lazy layout is still settling.
        let screen: NSRect = if text_view.downcast_ref::<TextArea>().is_some() {
            // SAFETY: TextArea implements both queries; no actual range is
            // asked for (null).
            unsafe {
                if precise {
                    msg_send![text_view, nshPreciseRectForCharacterRange: at, actualRange: std::ptr::null_mut::<NSRange>()]
                } else {
                    msg_send![text_view, nshStrictRectForCharacterRange: at, actualRange: std::ptr::null_mut::<NSRange>()]
                }
            }
        } else {
            // SAFETY: no actual range is asked for (null).
            unsafe { text_view.firstRectForCharacterRange_actualRange(at, std::ptr::null_mut()) }
        };
        if screen == NSRect::ZERO {
            // TextKit 2 lays text out lazily, from estimates: until it has
            // laid the caret's lines out the platform cannot place the
            // caret, which the event reports as empty bounds. The deferred
            // report after the edit's layout places it for real.
            return Some(Bounds::default());
        }
        let rect = target.convertRect_fromView(window.convertRectFromScreen(screen), None);
        Some(Bounds {
            origin: Point::new(px(rect.origin.x as f32), px(rect.origin.y as f32)),
            // An empty range's rect has no width; the insertion point is
            // one point wide.
            size: Size::new(
                px((rect.size.width as f32).max(1.0)),
                px(rect.size.height as f32),
            ),
        })
    }

    /// Selects `start..end` (UTF-16, clamped to the text).
    fn select(&self, start: u32, end: u32) -> bool {
        let Some(editor) = self.editing() else {
            return false;
        };
        let len = editor.string().length();
        let start = (start as usize).min(len);
        let end = (end as usize).clamp(start, len);
        editor.setSelectedRange(NSRange::new(start, end - start));
        true
    }

    fn set_text(&self, text: &str) {
        let text = NSString::from_str(text);
        match self {
            Editor::Line { field, .. } => match field.currentEditor() {
                // The field takes the editor's text when editing ends. A
                // new string loses the editor's font and color.
                Some(editor) => {
                    editor.setString(&text);
                    editor.setFont(field.font().as_deref());
                    editor.setTextColor(field.textColor().as_deref());
                }
                None => field.setStringValue(&text),
            },
            Editor::Area { view, .. } => view.setString(&text),
        }
    }

    /// Applies `spacing` to the text that is drawn now: the field editor or
    /// text view while editing, the field's own value otherwise.
    fn apply_spacing(
        &self,
        spacing: Option<Points>,
        color: &NSColor,
        locale: Option<nsh_core::platform::Locale>,
    ) {
        match self {
            Editor::Line { field, .. } => match field.currentEditor() {
                Some(editor) => {
                    if let Some(view) = editor.downcast_ref::<NSTextView>() {
                        // SAFETY: the field editor's own text storage (an
                        // assign property), used only during this call.
                        let storage = unsafe { view.textStorage() };
                        apply_kern(view, storage.as_deref(), spacing);
                        apply_text_locale(view, storage.as_deref(), locale);
                    }
                }
                None => apply_field_text(field, color, spacing, locale),
            },
            Editor::Area { view, storage, .. } => {
                apply_kern(view, Some(storage), spacing);
                apply_text_locale(view, Some(storage), locale);
            }
        }
    }

    /// Whether it has the window's focus.
    fn focused(&self) -> bool {
        match self {
            Editor::Line { field, .. } => field.currentEditor().is_some(),
            Editor::Area { view, .. } => view.window().is_some_and(|w| {
                crate::popup::focus_window(&w)
                    .firstResponder()
                    .is_some_and(|r| std::ptr::eq(&*r, &***view as &NSResponder))
            }),
        }
    }

    /// Focuses it, with the caret at the end unless `keep_selection` (a
    /// pending selection or `selectTextOnFocus` decides it; AppKit selects a
    /// field's whole text when it takes the focus, an app's input does not).
    fn focus(&self, keep_selection: bool) {
        let responder = self.responder();
        let Some(window) = responder.window() else {
            return;
        };
        if self.focused() {
            // AppKit can start editing in a new panel before autoFocus runs.
            // Give the panel the keyboard through its current editor: asking
            // the field to edit again would report a spurious blur.
            let owner = crate::popup::key_window(window.clone());
            if crate::popup::focus_window(&owner) == window {
                return;
            }
            if let Some(editor) = self.editing() {
                crate::popup::make_first_responder(&owner, Some(&editor));
            }
        } else {
            crate::popup::make_first_responder(&window, Some(&responder));
        }
        if !keep_selection
            && let Editor::Line { field, .. } = self
            && let Some(editor) = field.currentEditor()
        {
            editor.setSelectedRange(NSRange::new(editor.string().length(), 0));
        }
    }
}

/// A pad hosted above the transforms around its input ([`lifted`]): the
/// view it is hosted on, the frame it takes there and the opacity the
/// views it left give it.
struct Lift {
    host: objc2::rc::Weak<NSView>,
    /// The child the pad is raised above (its transformed ancestor).
    anchor: objc2::rc::Weak<NSView>,
    rect: Bounds<Points>,
    alpha: f32,
}

/// A controlled value update deferred during an IME composition, together with
/// any `SetSelection` command sent in the same batch.
struct PendingValue {
    text: String,
    count: u32,
    selection: Option<(u32, u32)>,
}

/// Outcome of applying a controlled `InputValue` to a native input.
pub(crate) enum ValueResult {
    Applied,
    Stale,
    Deferred,
}

/// AppKit can reveal the next line before the input has its new height.
#[derive(Clone, Copy)]
enum InsertionScroll {
    Native,
    Fitting(CGFloat),
    Deferred,
}

/// The native side of an input view ([`crate::view::ViewState::input`]).
pub(crate) struct InputState {
    editor: RefCell<Editor>,
    /// Retains a manager when available for cleanup after editor detachment.
    undo_manager: RefCell<Option<Retained<NSUndoManager>>>,
    /// Retains the shared field editor's text storage while a single-line field
    /// was edited so undo records can still be cleared after editing ends.
    field_undo_storage: RefCell<Option<Retained<NSTextStorage>>>,
    /// Hears the editors (their `delegate` is weak).
    delegate: Retained<InputDelegate>,
    /// Fills the view and holds the editor ([`InputPad`]).
    pad: Retained<NSView>,
    /// A text view's placeholder, under it while its text is empty.
    placeholder: Retained<NSTextField>,
    config: RefCell<InputConfig>,
    /// A configuration was applied (auto focus happens on the first).
    configured: Cell<bool>,
    /// The first configuration's native autofocus callback is still live.
    focus_pending: Cell<bool>,
    /// Content box; the whole view until the core sends one.
    content: Cell<Option<Bounds<Points>>>,
    /// Where the pad is hosted while the transforms above the input cannot
    /// show an AppKit view where it is ([`lifted`]); `None` while it is
    /// hosted on the input's own view.
    lift: RefCell<Option<Lift>>,
    /// Clips copied from the ancestors the lifted pad left behind.
    clips: RefCell<Vec<PadClip>>,
    /// User edits reported to the engine.
    count: Cell<u32>,
    /// A change made here, not by the user, is being applied.
    applying: Cell<bool>,
    /// A programmatic editor mutation (clipped `maxLength` insertion or
    /// clearing marked text on cancel) is running; skip `should_change`.
    clipping: Cell<bool>,
    /// An input method is setting what it composes (the editor's marked
    /// text), which `maxLength` leaves whole: it limits what is committed.
    marking: Cell<bool>,
    /// Focus as last reported.
    focused: Cell<bool>,
    /// Selection as last reported (UTF-16).
    selection: Cell<(u32, u32)>,
    /// The caret as last reported, in the input view.
    caret: Cell<Bounds<Points>>,
    /// A deferred authoritative caret report is already queued.
    caret_queued: Cell<bool>,
    /// A selection set while the field was not edited, applied when it is.
    pending_selection: Cell<Option<(u32, u32)>>,
    /// A field's selection when its editing last ended: its editor, which
    /// held it, is gone while it is not edited ([`insert_text`]).
    left_selection: Cell<Option<(u32, u32)>>,
    /// A pointer press (`mouseDown:`) is tracking on this input.
    pressing: Cell<bool>,
    /// A left mouse down gave this input the focus, and its `mouseDown:`
    /// has not run yet: AppKit's `-[NSWindow sendEvent:]` makes a text field
    /// first responder right before dispatching the press to it.
    focus_click: Cell<bool>,
    /// The text the engine knows the input has: the last one reported
    /// (`onChangeText`) or set from JS. A callback that sees another text
    /// comes before the change that reports it.
    known: RefCell<String>,
    /// The UTF-16 start offset and text an input method is composing,
    /// while a composition is in progress.
    composition: RefCell<Option<(usize, String)>>,
    #[cfg(feature = "terminal")]
    terminal_original: RefCell<Option<NSRange>>,
    /// A value from JS (text, count, optional same-batch selection) that came
    /// during a composition, applied when it ends unless superseded by user edits.
    pending_value: RefCell<Option<PendingValue>>,
    /// A locale or kern update arrived during an IME composition and is deferred until
    /// the composition ends so storage/typing attributes are not rewritten over
    /// marked text.
    pending_locale: Cell<bool>,
    /// Text-view styling (font, color, paragraph, inset, or animated color)
    /// changed during an IME composition and is deferred until composition ends.
    pending_style: Cell<bool>,
    /// A field placeholder update arrived during an IME composition; deferred
    /// so `setPlaceholderAttributedString` does not restart editing and commit
    /// marked text.
    pending_placeholder: Cell<bool>,
    /// A user edit was allowed and is not reported yet.
    editing: Cell<bool>,
    insertion_scroll: Cell<InsertionScroll>,
    /// A field is taking the focus.
    focusing: Cell<bool>,
    /// `config` is restyling a field. A new placeholder makes AppKit end
    /// editing and start it again in the same field (#3028): that end is
    /// not a blur.
    restyling: Cell<bool>,
    /// `place_pad` is moving the pad to another host. AppKit takes the
    /// focus off a removed view and `place_pad` gives it back: that round
    /// trip is not a blur and a focus for JS (T-H0195).
    rehosting: Cell<bool>,
    /// The modifiers of the key a text view is handling (its commands do
    /// not say which were held).
    key_mods: Cell<NSEventModifierFlags>,
    /// The animated text color applied.
    anim_color: Cell<Option<Color>>,
    cx: Ctx,
}

/// What the editors' callbacks need, without keeping anything alive.
#[derive(Clone)]
struct Ctx {
    surface: Weak<Surface>,
    view: objc2::rc::Weak<NSView>,
    input: Weak<InputState>,
}

impl Ctx {
    fn get(&self) -> Option<(Rc<Surface>, NshView, Rc<InputState>)> {
        let view: Retained<NSView> = self.view.load()?;
        let view = NshView::from_ns(&view)?;
        Some((self.surface.upgrade()?, view, self.input.upgrade()?))
    }

    /// The input's text draws without font smoothing
    /// (`fontSmoothing: "antialiased"`, [`draw_glyphs`]).
    fn antialiased(&self) -> bool {
        self.input.upgrade().is_some_and(|input| {
            input.config.borrow().style.font_smoothing == Some(FontSmoothing::Antialiased)
        })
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

    /// A text view's text scrolled, or its size or the viewport's changed.
    fn scrolled(&self) {
        if let Some((surface, view, input)) = self.get() {
            report_scroll(&surface, &view, &input);
        }
    }

    /// A text view or its viewport changed size: it bounces only while its
    /// text overflows, then reports where it is.
    fn resized(&self) {
        if let Some((surface, view, input)) = self.get() {
            if let Editor::Area {
                scroller,
                view: text,
                ..
            } = &*input.editor.borrow()
            {
                fit_elasticity(scroller, text);
            }
            report_scroll(&surface, &view, &input);
        }
    }

    fn key_press(&self, key: &str) {
        self.send(EventKind::KeyPress, || {
            EventPayload::Map(vec![("key", PayloadValue::Str(key.to_owned()))])
        });
    }

    /// The text changed.
    fn changed(&self) {
        let Some((surface, view, input)) = self.get() else {
            return;
        };
        input.update_placeholder();
        input.editing.set(false);
        if input.applying.get() {
            return;
        }
        #[cfg(feature = "terminal")]
        if input.terminal_original.borrow().is_some() {
            self.composition_changed();
            return;
        }
        let count = input.count.get() + 1;
        input.count.set(count);
        input.remember_undo_manager();
        let text = input.editor.borrow().text();
        input.known.borrow_mut().clone_from(&text);
        // A composition that starts or changes is reported before the text
        // holding it, one that ends after the text it committed, as
        // browsers order them.
        let marked = input.editor.borrow().marked_text();
        let composing = marked.is_some();
        if composing {
            self.compose(&input, marked);
        } else if input.composition.borrow().is_some() {
            // A commit (or a cancel that changed the text): the composition
            // ends after the text, as above, but the core measures the
            // text it leaves from now on, not the marked text it showed
            // (`compose` then ends the composition there).
            let id = view.id();
            let shown = text.clone();
            surface.control(|c| c.input_composing(id, Some(shown)));
        }
        // Always reported: the engine keeps the text for layout and for
        // dropping stale values, whether JS listens or not.
        surface.event(
            view.id(),
            EventKind::ChangeText,
            EventPayload::Text { text, count },
        );
        if !composing {
            self.composition_changed();
            input.flush_pending_placeholder_if_empty();
        }
        self.selection_changed();
        self.caret_later();
    }

    /// The editor's composition may have started, changed or ended
    /// (unmarking leaves the text as it is: the selection or the commands
    /// that unmark come here too).
    fn composition_changed(&self) {
        let Some(input) = self.input.upgrade() else {
            return;
        };
        // Marked text is in the editor's text, though no change is told.
        input.update_placeholder();
        if input.applying.get() {
            return;
        }
        let editor = input.editor.borrow().clone();
        let marked = editor.marked_text();
        let reported = *input.known.borrow() == editor.text();
        // Marking text, or dropping it, is an edit `changed` never hears of.
        if marked.is_some() || (reported && input.composition.borrow().is_some()) {
            input.editing.set(false);
        }
        // An edit not reported yet: `changed` reports it, then comes here.
        if input.editing.get() || (marked.is_none() && !reported) {
            return;
        }
        self.compose(&input, marked);
    }

    /// Records the composition `marked` (`None`: none) and reports it if
    /// it changed; its end applies a value JS wrote meanwhile.
    fn compose(&self, input: &InputState, marked: Option<(usize, String)>) {
        if *input.composition.borrow() == marked {
            return;
        }
        let composing = marked.is_some();
        *input.composition.borrow_mut() = marked.clone();
        if !composing {
            let mut paired_selection = None;
            if let Some(pending) = input.pending_value.take() {
                // Only if JS saw every edit (a commit that changed the text was
                // reported before). If the value is stale, drop its paired
                // selection with it so the caret stays where the commit left it.
                let seen = input.editor.borrow().text() == *input.known.borrow();
                if seen && pending.count >= input.count.get() {
                    input.apply_value(&pending.text, pending.count);
                    paired_selection = pending.selection;
                }
            }
            if input.pending_style.replace(false) {
                input.pending_locale.set(false);
                input.flush_pending_style();
            } else if input.pending_locale.replace(false) {
                let config = input.config.borrow();
                let locale = config.locale;
                let spacing = input_kern(&config.style);
                drop(config);
                let color = input.text_color();
                input.editor.borrow().apply_spacing(spacing, &color, locale);
            }
            input.flush_pending_placeholder_if_empty();
            if let Some((start, end)) = input.pending_selection.take().or(paired_selection) {
                if !input.editor.borrow().select(start, end) {
                    input.pending_selection.set(Some((start, end)));
                }
                input.cx.caret_later();
            }
        }
        // The core measures what the input shows meanwhile (the marked text
        // is in the editor's text), so a composition that wraps a line
        // grows the input before it commits.
        if let Some((surface, view, _)) = self.get() {
            let shown = composing.then(|| input.editor.borrow().text());
            let id = view.id();
            surface.control(|c| c.input_composing(id, shown));
            // A composition kept its pad on its host ([`place_pad`]), lifted
            // or home; the sync that moves it may have no frame to run in
            // once the transform above it rests, so one runs on the next
            // main-queue turn, past the input method's call (moving the pad
            // ends the editor's session). One walk per commit.
            if !composing {
                let key = surface.key();
                crate::input::later(0, move || {
                    if let Some(surface) = Surface::with_key(key) {
                        sync(&surface);
                    }
                });
            }
        }
        // AppKit can report marked text without textDidChange: until commit.
        self.send(EventKind::CompositionChange, || {
            EventPayload::Map(match marked {
                Some((start, text)) => vec![
                    ("composing", PayloadValue::Bool(true)),
                    ("text", PayloadValue::Str(text)),
                    ("start", PayloadValue::Number(start as f64)),
                ],
                None => vec![
                    ("composing", PayloadValue::Bool(false)),
                    ("text", PayloadValue::Str(String::new())),
                ],
            })
        });
    }

    /// The caret or selection may have moved.
    fn selection_changed(&self) {
        let Some((surface, view, input)) = self.get() else {
            return;
        };
        // A programmatic change is reported once, where it ends.
        if input.applying.get() || input.focusing.get() {
            return;
        }
        let (id, selection, caret) = {
            let state = view.state();
            (
                state.id,
                state.events.contains(EventKind::SelectionChange),
                state.events.contains(EventKind::CaretMove),
            )
        };
        // Native selection notifications also arrive while focus is moving.
        // Without either listener, there is no geometry or selection to report.
        if !selection && !caret {
            return;
        }
        let editor = input.editor.borrow().clone();
        let Some(editing) = editor.editing() else {
            return;
        };
        // A field's editor selects its text as editing ends: no change of
        // the user's. Keep this editor for all queries in the notification.
        if matches!(editor, Editor::Line { .. })
            && !editing
                .window()
                .and_then(|w| crate::popup::focus_window(&w).firstResponder())
                .is_some_and(|r| std::ptr::eq(&*r, &*editing as &NSResponder))
        {
            return;
        }
        if selection {
            let range = editing.selectedRange();
            let range = (
                range.location as u32,
                (range.location + range.length) as u32,
            );
            if input.selection.replace(range) != range {
                surface.event(
                    id,
                    EventKind::SelectionChange,
                    EventPayload::Map(vec![
                        ("start", PayloadValue::Number(range.0 as f64)),
                        ("end", PayloadValue::Number(range.1 as f64)),
                    ]),
                );
            }
        }
        if caret {
            Self::report_caret(&surface, &view, &input, &editing, false);
        }
    }

    /// Reports the caret on the run loop's next turn, when the edit that
    /// moved it ends: a text view whose frame changed (its lines moved)
    /// while neither the input nor the scroll offset did otherwise says
    /// nothing of it. One report is queued per run-loop turn however many
    /// edits and layout notifications coalesce there; it always asks for
    /// the laid-out insertion point, as TextKit 2's synchronous answer can
    /// be an estimate even when it is not zero.
    fn caret_later(&self) {
        let Some((_, view, input)) = self.get() else {
            return;
        };
        if !view.state().events.contains(EventKind::CaretMove) || input.caret_queued.replace(true) {
            return;
        }
        let editor = input.editor.borrow();
        let Editor::Area { view, .. } = &*editor else {
            input.caret_queued.set(false);
            return;
        };
        // SAFETY: the text view answers the selector (`TextArea`'s
        // `nshReportCaret`), which takes no argument.
        unsafe {
            let _: () = msg_send![
                view,
                performSelector: sel!(nshReportCaret),
                withObject: std::ptr::null::<AnyObject>(),
                afterDelay: 0.0f64
            ];
        }
    }

    /// `onCaretMove` if the caret moved: with the selection, or as the text
    /// view scrolled or the input was laid out again. Only an editor that
    /// edits has a caret.
    fn caret_moved(&self) {
        self.caret_moved_with(false);
    }

    /// `onCaretMove` from TextKit's laid-out insertion point rather than
    /// the synchronous rect, which can be TextKit 2's estimate.
    fn caret_moved_precise(&self) {
        self.caret_moved_with(true);
    }

    fn caret_moved_with(&self, precise: bool) {
        let Some((surface, view, input)) = self.get() else {
            return;
        };
        if !view.state().events.contains(EventKind::CaretMove) {
            return;
        }
        let editing = input.editor.borrow().editing();
        if let Some(editing) = editing {
            Self::report_caret(&surface, &view, &input, &editing, precise);
        }
    }

    /// Reports geometry from the editor already resolved for this callback.
    fn report_caret(
        surface: &Surface,
        view: &NshView,
        input: &InputState,
        editing: &NSText,
        precise: bool,
    ) {
        // The pad's space is the input view's, while the pad may be hosted
        // above the transforms around it.
        let Some(caret) = Editor::caret(editing, &input.pad, precise) else {
            return;
        };
        if input.caret.replace(caret) != caret {
            let id = view.state().id;
            surface.event(id, EventKind::CaretMove, EventPayload::caret(caret));
        }
    }

    /// A paste into the editor: reports what `pasteboard` holds
    /// (`onPaste`) if the app listens; whether the editor then pastes its
    /// text itself (`pasteBehavior`). The pasteboard is read only here, on
    /// the user's paste.
    fn pasting(&self, pasteboard: &NSPasteboard) -> bool {
        let Some((surface, view, input)) = self.get() else {
            return true;
        };
        let (id, listens) = {
            let s = view.state();
            (s.id, s.events.contains(EventKind::Paste))
        };
        if listens {
            let paste = crate::system::pasted(pasteboard);
            surface.event(id, EventKind::Paste, EventPayload::Paste(Box::new(paste)));
        }
        input.config.borrow().paste_behavior == nsh_core::PasteBehavior::Insert
    }

    /// Whether the editor offers Paste while the app listens to pastes
    /// (`onPaste`), whenever the pasteboard holds any type (including
    /// images, files and app-custom types).
    fn pastes_more(&self) -> bool {
        self.get().is_some_and(|(_, view, _)| {
            pastes_for_events(view.state().events, &NSPasteboard::generalPasteboard())
        })
    }

    /// Focus entered or left the editor.
    fn focus_changed(&self, focused: bool) {
        let Some((surface, view, input)) = self.get() else {
            return;
        };
        let mut pending = None;
        if focused {
            let editor = input.style_editor();
            let secure = matches!(&*input.editor.borrow(), Editor::Line { secure: true, .. });
            if secure
                && crate::view::left_pressing(view.ns().mtm())
                && let Some(editor) = &editor
                && editor.string().length() > 0
                && editor.window().is_some_and(|w| w.isVisible())
            {
                // `NSSecureTextView` keeps plaintext glyphs until `drawRect:`
                // enables bullet substitution and invalidates glyphs. Running
                // that draw before `mouseDown:` aligns the click's down and up
                // hit-tests on bullets; `setWantsLayer(true)` ensures the
                // window's initial secure focus enters `drawRect:`.
                editor.setWantsLayer(true);
                editor.display();
            }
            pending = input.pending_selection.take();
            if let Some((start, end)) = pending {
                input.editor.borrow().select(start, end);
            }
            if let Some(editor) = editor {
                input.align_editor(&editor);
            }
        }
        if !focused {
            #[cfg(feature = "terminal")]
            terminal_cancel_input(&input);
            // Leaving the input ends its composition.
            input.editing.set(false);
            self.compose(&input, None);
            // AppKit copies the field editor's text back as a plain string;
            // its letter spacing has to be put back for the idle field.
            if let Editor::Line { field, .. } = &*input.editor.borrow() {
                let config = input.config.borrow();
                let spacing = input_kern(&config.style);
                let locale = config.locale;
                let hint = input.pending_placeholder.replace(false).then(|| {
                    placeholder(
                        &config,
                        &crate::text::ns_font(&config.style),
                        alignment(config.align),
                    )
                });
                drop(config);
                if let Some(hint) = hint {
                    field.setPlaceholderAttributedString(Some(&hint));
                }
                let color = input.text_color();
                apply_field_text(field, &color, spacing, locale);
            }
        }
        // The pad changing hosts keeps the focus as far as JS can tell.
        if input.rehosting.get() {
            return;
        }
        if input.focused.replace(focused) == focused {
            return;
        }
        surface
            .focus_generation
            .set(surface.focus_generation.get().wrapping_add(1));
        enter_changing(&surface);
        set_focused(&surface, &view, focused);
        if focused {
            // AppKit receives input clicks outside the drawn-text pointer path.
            // Programmatic focus (Find, dialogs) preserves the selection.
            if crate::view::pressing(view.ns().mtm()) {
                crate::text::clear(&surface);
            }
            // The scroll views around show the field, as on phones (an
            // offset still showing as a layer transform goes to the bounds
            // first: the caret and the input method's window follow
            // AppKit's geometry from here on).
            crate::scroll::reveal(&surface, &view);
        }
        if focused {
            // `selectTextOnFocus`: a click selects once its `mouseDown:`
            // tracking ends (`InputState::track_press`), which leaves a
            // drag's or a double click's selection; any other focus selects
            // here. A selection the app set before the focus stays.
            let click = !input.pressing.get() && crate::view::left_pressing(view.ns().mtm());
            input.focus_click.set(click);
            if pending.is_none()
                && !click
                && !input.pressing.get()
                && input.config.borrow().select_text_on_focus
            {
                input.editor.borrow().select(0, u32::MAX);
            }
        } else {
            input.focus_click.set(false);
        }
        if focused {
            // Even without onFocus, an ancestor's onFocusIn can install key
            // bindings. Give the focus fence a receipt for that state change.
            surface.event(view.id(), EventKind::Focus, EventPayload::None);
            self.selection_changed();
        } else {
            self.send(EventKind::Blur, || EventPayload::None);
        }
        leave_changing(&surface);
        if focused {
            if wants_text(&surface) && surface.events_handled() < surface.events_sent() {
                arm(&surface);
            } else {
                maybe_disarm(&surface);
            }
            if !is_changing(&surface) {
                flush_pending(&surface);
            }
        }
    }

    /// Submits the input's live draft value (`blur`: and unfocuses it).
    fn submit_editing(&self, input: &InputState, blur: bool) {
        let Some((surface, _, _)) = self.get() else {
            return;
        };
        let text = input.editor.borrow().text();
        let count = input.count.get();
        self.send(EventKind::SubmitEditing, || EventPayload::Text {
            text,
            count,
        });
        arm(&surface);
        if blur {
            self.unfocus();
        }
    }

    /// Return submitted the input (`blur`: and unfocuses it).
    fn submitted(&self, blur: bool) {
        let Some(input) = self.input.upgrade() else {
            return;
        };
        self.key_press("Enter");
        self.submit_editing(&input, blur);
    }

    /// Whether a semantic accessibility `AXConfirm` action can submit this
    /// input right now: focused, enabled, editable, targetable inside the
    /// active focus scope, and configured with a submit behavior.
    fn can_confirm(&self) -> bool {
        let Some((surface, view, input)) = self.get() else {
            return false;
        };
        let listens_submit = {
            let Some(state) = view.try_state() else {
                return false;
            };
            if state.props().accessibility.state.disabled {
                return false;
            }
            state.events.contains(EventKind::SubmitEditing)
        };
        if !view.can_target()
            || input.pad.isHidden()
            || !view.is_within(&crate::navigation::focus_scope(&surface))
        {
            return false;
        }
        let Ok(config) = input.config.try_borrow() else {
            return false;
        };
        if !config.editable {
            return false;
        }
        let accepts_submit = match config.submit() {
            SubmitBehavior::Submit => listens_submit,
            SubmitBehavior::BlurAndSubmit => true,
            SubmitBehavior::Newline => false,
        };
        drop(config);
        if !accepts_submit {
            return false;
        }
        let Ok(editor) = input.editor.try_borrow() else {
            return false;
        };
        if !editor.focused() {
            return false;
        }
        match &*editor {
            Editor::Line { field, .. } => field.isEnabled() && field.isEditable(),
            Editor::Area { view, .. } => view.isEditable(),
        }
    }

    /// Handles semantic accessibility `AXConfirm` on this input, routing to
    /// the same submit path as physical Return while keeping IME composition,
    /// non-submit behaviors, and disabled/unfocused guards intact.
    fn confirm(&self) -> bool {
        if !self.can_confirm() {
            return false;
        }
        let Some(input) = self.input.upgrade() else {
            return false;
        };
        let behavior = input.config.borrow().submit();
        let editing = input.editor.borrow().editing();
        if let Some(text_view) = editing
            .as_deref()
            .and_then(|editor| editor.downcast_ref::<NSTextView>())
            && text_view.hasMarkedText()
        {
            text_view.unmarkText();
            self.composition_changed();
            return true;
        }
        match behavior {
            SubmitBehavior::Newline => false,
            SubmitBehavior::Submit => {
                self.submit_editing(&input, false);
                true
            }
            SubmitBehavior::BlurAndSubmit => {
                self.submit_editing(&input, true);
                true
            }
        }
    }

    /// What return (`insertNewline:`) does in the editor: true if it was
    /// handled here, false to let the editor insert its line break.
    fn return_key(&self, input: &InputState, text_view: &NSTextView, multiline: bool) -> bool {
        let behavior = input.config.borrow().submit();
        if text_view.hasMarkedText() {
            // A return that commits a composition (CJK input methods) is
            // the input method's and never gets here; one that comes
            // anyway only commits it, as theirs does.
            text_view.unmarkText();
            self.composition_changed();
            return true;
        }
        // Shift+Return still breaks the line of a multiline input that
        // submits on return (Option+Return and Control+Return are
        // commands of their own: see `command`).
        let shift = input.key_mods.get().contains(NSEventModifierFlags::Shift);
        match behavior {
            SubmitBehavior::Newline => false,
            _ if multiline && shift => false,
            SubmitBehavior::Submit => {
                self.submitted(false);
                true
            }
            SubmitBehavior::BlurAndSubmit => {
                self.submitted(true);
                true
            }
        }
    }

    /// Takes the focus from the editor, to the surface's root (which
    /// handles keys while no field has the focus).
    fn unfocus(&self) {
        let Some(input) = self.input.upgrade() else {
            return;
        };
        let editor = input.editor.borrow().clone();
        if !editor.focused() {
            return;
        }
        let Some(window) = editor.responder().window() else {
            return;
        };
        match self.surface.upgrade() {
            Some(surface) => to_root(&window, &surface),
            None => {
                crate::popup::make_first_responder(&window, None);
            }
        }
    }

    /// The editor `text_view` is about to replace `range` with
    /// `replacement`: reports the key, keeps line breaks out of a single
    /// line and clips the insertion to `maxLength`; false if it must not
    /// happen as it is.
    fn should_change(
        &self,
        text_view: &NSTextView,
        range: NSRange,
        replacement: Option<&NSString>,
    ) -> bool {
        if self.surface.upgrade().is_some_and(|surface| {
            surface.input_paused.get()
                && !is_replaying(&surface)
                && !surface.blurring_for_pause.get()
        }) {
            return false;
        }
        let Some(input) = self.user_edit() else {
            return true;
        };
        let Some(replacement) = replacement else {
            // Attribute changes only.
            return true;
        };
        // Until `changed` reports the edit, the composition it changes is
        // not looked at (the editor may unmark before it replaces).
        input.editing.set(true);
        let mut text = input_text(replacement, NSRange::new(0, replacement.length()));
        if text.is_empty() {
            if range.length > 0 {
                self.key_press("Backspace");
            }
            return true;
        }
        // A single line never holds a line break: pasted ones become
        // spaces here, at once (the field editor would replace them in a
        // second edit, reported twice).
        let flattened = !input.config.borrow().multiline && text.contains(['\n', '\r']);
        if flattened {
            text = text.replace("\r\n", " ").replace(['\n', '\r'], " ");
        }
        // A composition is not clipped, as in a browser: clipping it would
        // insert its first letters as text and end it (pinyin typed past
        // the room left became the text, and what it was to turn into was
        // lost). What it commits is clipped.
        let max = if input.marking.get() {
            None
        } else {
            input.config.borrow().max_length
        };
        let fit = fitting_text(&text, text_view, range, max);
        if !fit.is_empty() {
            self.key_press(key_of(fit));
        }
        if fit.len() == text.len() && !flattened {
            return true;
        }
        // The edit as asked never happens (a clipped one, made here, is
        // reported as it is made).
        input.editing.set(false);
        if !fit.is_empty() {
            // The clipped (or flattened) insertion, as a user edit (undo,
            // change notifications), but not checked again.
            let fit = NSString::from_str(fit);
            input.clipping.set(true);
            if text_view.shouldChangeTextInRange_replacementString(range, Some(&fit)) {
                text_view.replaceCharactersInRange_withString(range, &fit);
                text_view.didChangeText();
            }
            input.clipping.set(false);
        }
        false
    }

    /// A command of the editor's key bindings: return, Escape, Tab,
    /// backspace and Up/Down. True if it was handled here.
    fn command(&self, text_view: &NSTextView, command: Sel, multiline: bool) -> bool {
        let Some(input) = self.input.upgrade() else {
            return false;
        };
        if command == sel!(insertNewline:) {
            return self.return_key(&input, text_view, multiline);
        }
        // The key bindings have no use for this key: an app's fallback may.
        // Option+Return (`insertNewlineIgnoringFieldEditor:`) and
        // Control+Return (`insertLineBreak:`): a line break in a multiline
        // input whatever return does, a plain `\n` (a text view's
        // `insertLineBreak:` inserts U+2028); nothing in a single line,
        // which never holds one (a field editor would insert it).
        if command == sel!(insertNewlineIgnoringFieldEditor:) || command == sel!(insertLineBreak:) {
            if text_view.hasMarkedText() {
                text_view.unmarkText();
                self.composition_changed();
            } else if multiline {
                // SAFETY: NSTextView's action; in a text view that is not a
                // field editor it inserts a newline character.
                let _: () = unsafe {
                    msg_send![text_view, insertNewlineIgnoringFieldEditor: None::<&AnyObject>]
                };
            }
            return true;
        }
        if command == sel!(cancelOperation:) {
            #[cfg(feature = "terminal")]
            if input.terminal_original.borrow().is_some() {
                terminal_cancel_input(&input);
                self.composition_changed();
                return true;
            }
            if text_view.hasMarkedText() || input.composition.borrow().is_some() {
                if text_view.hasMarkedText() {
                    let empty = NSString::new();
                    let replacement = NSRange::new(isize::MAX as usize, 0);
                    // Suppress `should_change` while clearing preedit so AppKit's
                    // empty replacement does not emit a synthetic Backspace key.
                    let was = input.clipping.replace(true);
                    // SAFETY: NSTextInputClient::setMarkedText with an empty NSString clears the marked range.
                    let _: () = unsafe {
                        msg_send![text_view, setMarkedText: &*empty, selectedRange: NSRange::new(0, 0), replacementRange: replacement]
                    };
                    text_view.unmarkText();
                    input.clipping.set(was);
                }
                if input.editor.borrow().text() != *input.known.borrow() {
                    self.changed();
                } else {
                    self.composition_changed();
                }
                return true;
            }
            // AppKit also maps Command+. to `cancelOperation:`; only a bare
            // Escape reports "Escape" and escalates to window-level dismissal.
            let surface = self.surface.upgrade();
            if let Some(surface) = &surface {
                disarm(surface);
            }
            let bare_escape = surface
                .as_ref()
                .is_some_and(|surface| crate::navigation::current_bare_escape(surface.mtm));
            if bare_escape {
                self.key_press("Escape");
                // AppKit consumes cancelOperation here instead of bubbling through
                // NshView's navigation path. Resolve the editor's own window
                // explicitly rather than mutating input's event_root.
                if let Some(surface) = surface
                    && let Some(window) = text_view.window()
                    && let Some(root) = crate::window::root_in(&surface, &window)
                    && crate::navigation::escape_focused(&surface, &root)
                {
                    return true;
                }
            }
            self.unfocus();
            return true;
        }
        // A tab character only goes into a multiline input, with
        // Option+Tab (AppKit's binding).
        if command == sel!(insertTabIgnoringFieldEditor:) {
            return !multiline;
        }
        let backward = command == sel!(insertBacktab:) || command == sel!(selectPreviousKeyView:);
        if backward || command == sel!(insertTab:) || command == sel!(selectNextKeyView:) {
            // Tab and Control+Tab move the focus (in a text view too, as
            // in a single-line field), within the newest modal.
            let from: Retained<NSView> = match &*input.editor.borrow() {
                Editor::Line { field, .. } => Retained::from(&***field as &NSView),
                Editor::Area { view, .. } => Retained::from(&***view as &NSView),
            };
            if let Some(surface) = self.surface.upgrade() {
                tab(&surface, &from, backward);
            }
            return true;
        }
        // Report navigation for a list under the field without taking
        // AppKit's caret movement away.
        if command == sel!(moveUp:) {
            self.key_press("ArrowUp");
        } else if command == sel!(moveDown:) {
            self.key_press("ArrowDown");
        }
        // Backspace in an empty input deletes nothing, so no change
        // reports it.
        if command == sel!(deleteBackward:)
            && input.config.borrow().editable
            && text_view.string().length() == 0
        {
            self.key_press("Backspace");
        }
        false
    }
}

/// AppKit has a separate key view loop for each window. Join a popover's
/// panel to its owner's loop for this Tab only, leaving AppKit's links
/// alone. Each pair replaces one forward link and its reverse.
#[derive(Default)]
struct KeyLoop {
    links: Vec<(Retained<NSView>, Retained<NSView>)>,
}

impl KeyLoop {
    fn new(surface: &Surface, window: &objc2_app_kit::NSWindow) -> Self {
        // A window that recalculates its loop does so only in its own
        // `selectNextKeyView:`: the views' links are empty until then.
        window.recalculateKeyViewLoop();
        let mut order = Self::default();
        if !crate::popup::any_open() {
            return order;
        }
        let root = crate::input::event_root(surface);
        let panels = crate::popup::overlays_of(&root);
        // A nested panel can follow a view in another panel. All their
        // loops need to be current before we read the first link.
        for view in std::iter::once(&root).chain(&panels) {
            if let Some(other) = view.ns().window()
                && &*other != window
            {
                other.recalculateKeyViewLoop();
            }
        }
        // Insert from the last back so panels with the same predecessor
        // keep their order.
        for overlay in panels.into_iter().rev() {
            let first = overlay.ns();
            if let Some(after) = tab_predecessor(surface, &overlay)
                && let Some(next) = order.next(&after, false)
                && let Some(last) = order.next(first, true)
            {
                order.links.push((after, Retained::from(first)));
                order.links.push((last, next));
            }
        }
        order
    }

    fn next(&self, at: &NSView, backward: bool) -> Option<Retained<NSView>> {
        for (prev, next) in self.links.iter().rev() {
            let (from, to) = if backward { (next, prev) } else { (prev, next) };
            if &**from == at {
                return Some(to.clone());
            }
        }
        // SAFETY: plain getters of the key view loop, on the main thread.
        unsafe {
            if backward {
                at.previousKeyView()
            } else {
                at.nextKeyView()
            }
        }
    }
}

/// The last view before the overlay in the app's tree can be just a
/// layer (often the trigger's text). Its parent is in the key view loop.
fn tab_predecessor(surface: &Surface, overlay: &NshView) -> Option<Retained<NSView>> {
    let id = overlay.state().props().tab_after?;
    let mut view = surface.mounter.try_borrow().ok()?.views.get(&id)?.clone();
    while view.is_leaf_layer() {
        view = view.parent_view()?;
    }
    // A field's editor follows its input in the loop unless raised.
    if view.kind() == ViewKind::Input && raised_editor(view.ns()).is_none() {
        return Some(accessibility_element(&view));
    }
    Some(Retained::from(view.ns()))
}

/// Moves the keyboard focus from `from` to the next (or previous) view of
/// the window's key view loop inside the focus scope
/// ([`crate::navigation::focus_scope`]): the window's loop holds every
/// field, those under a modal too. Wraps around; stays when there is no
/// other. A native component reached hears the direction
/// ([`crate::native::NativeComponent::focus`]).
pub(crate) fn tab(surface: &Surface, from: &NSView, backward: bool) -> bool {
    tab_walk(surface, from, backward, false)
}

/// [`tab`] from a native component's view past the views in it: where
/// the component's own controls hand the focus on
/// ([`crate::ComponentContext::focus_next`]).
pub(crate) fn tab_out(surface: &Surface, from: &NSView, backward: bool) -> bool {
    tab_walk(surface, from, backward, true)
}

/// [`tab`]; with `leave`, no view inside `from` is a stop.
fn tab_walk(surface: &Surface, from: &NSView, backward: bool, leave: bool) -> bool {
    let Some(window) = from.window() else {
        return false;
    };
    let scope = crate::navigation::focus_scope_of(surface, &window);
    let order = KeyLoop::new(surface, &window);
    // An editor whose pad is raised above transformed views (`place_pad`)
    // sits in the loop beside the highest of them, away from its input:
    // the loop is walked from the input's place, and a raised editor is
    // taken at its input's place, so Tab keeps the order of the views. An
    // input is no key view itself, so the walk follows every view's link,
    // not only the valid ones, and asks each view whether it can take the
    // focus.
    let start: Retained<NSView> = match raised_input(from) {
        Some(input) => Retained::from(input.ns()),
        None => Retained::from(from),
    };
    let mut at = start.clone();
    // Bounded: a loop always comes back, but a broken one must not hang.
    for _ in 0..1 << 16 {
        let Some(next) = order.next(&at, backward) else {
            return false;
        };
        // A raised field can come between its input and the end of the
        // panel. Pass over it until we return to the input's own place.
        if next == start {
            return false;
        }
        if raised_input(&next).is_some() {
            at = next;
            continue;
        }
        let (target, stop) = match raised_editor(&next) {
            Some((input, editor)) => {
                let stop = input.seen_by_keys() && held_stop(&editor);
                (editor, stop)
            }
            None if crate::view::is_ours(&next) => {
                let stop =
                    NshView::from_ns(&next).is_some_and(|view| crate::input::is_key_stop(&view));
                (next.clone(), stop)
            }
            None => {
                let stop = held_seen(&next) && held_stop(&next);
                (next.clone(), stop)
            }
        };
        let stop = stop && target.canBecomeKeyView();
        // A text view's clip view comes right before it in the loop and
        // gives the focus back to it: skip the views around `from`.
        if stop
            && crate::view::is_descendant(&next, &scope)
            && !from.isDescendantOf(&next)
            && !start.isDescendantOf(&next)
            && !(leave && next.isDescendantOf(from))
        {
            let direction = if backward {
                nsh_core::FocusDirection::Backward
            } else {
                nsh_core::FocusDirection::Forward
            };
            return crate::native::moving_focus(direction, || {
                crate::popup::make_first_responder(&window, Some(&target))
            });
        }
        at = next;
    }
    false
}

/// An unraised pad stays in the input's own content, including glass content.
fn pad_is_home(input: &NshView, pad: &NSView) -> bool {
    input.with_body(|body| crate::view::superview(pad).as_deref() == Some(body))
}

/// The input whose pad `view` is in (or is), when that pad is raised away
/// from the input ([`place_pad`]).
fn raised_input(view: &NSView) -> Option<NshView> {
    let mut at = Some(Retained::from(view));
    while let Some(ns) = at {
        if let Some(input) = pad_owner(&ns) {
            return (!pad_is_home(&input, &ns)).then_some(input);
        }
        if crate::view::is_ours(&ns) {
            return None;
        }
        at = crate::view::superview(&ns);
    }
    None
}

/// For an input of ours whose pad is raised away from it ([`place_pad`]):
/// the input and the editor that takes the focus for it.
fn raised_editor(view: &NSView) -> Option<(NshView, Retained<NSView>)> {
    let input = NshView::from_ns(view)?;
    let pad = input.state().input.as_ref()?.pad.clone();
    if pad_is_home(&input, &pad) {
        return None;
    }
    let editor = accessibility_element(&input);
    Some((input, editor))
}

/// Whether a view of the key view loop that is not ours (an input's field,
/// a hosted view) shows to the keyboard: the view of ours holding it does
/// ([`NshView::seen_by_keys`]).
fn held_seen(view: &NSView) -> bool {
    let mut at = crate::view::superview(view);
    while let Some(ns) = at {
        if let Some(view) = NshView::from_ns(&ns) {
            return view.seen_by_keys();
        }
        at = crate::view::superview(&ns);
    }
    true
}

/// Whether a view of the key view loop that is not ours is a stop of Tab
/// by the props of the input holding it: a disabled input, or one with
/// `focusable: false`, is not (as [`nsh_core::ViewProps::focus_stop`]
/// decides for views). A hosted view is a stop as AppKit says, but in a
/// native component's `focusable` view that is a stop: that view stands
/// for them, and its component moves the focus among them
/// ([`crate::native::NativeComponent::focus`]).
fn held_stop(view: &NSView) -> bool {
    let mut at = crate::view::superview(view);
    while let Some(ns) = at {
        // An input's pad, lifted to a host above transformed views
        // (`place_pad`), is held by its input, not by that host.
        if let Some(view) = pad_owner(&ns).or_else(|| NshView::from_ns(&ns)) {
            let kind = view.kind();
            if kind == ViewKind::Native {
                let focusable = view.state().props().focusable == Some(true);
                return !(focusable && crate::input::is_key_stop(&view));
            }
            let state = view.state();
            return kind != ViewKind::Input
                || (state.props().focusable != Some(false)
                    && !state.props().accessibility.state.disabled);
        }
        at = crate::view::superview(&ns);
    }
    true
}

/// Defines a field class: `NSTextField` or `NSSecureTextField` that tells
/// [`Ctx`] what its field editor does.
macro_rules! define_field {
    ($name:ident, $objc:literal, $($super:ident),+) => {
        define_field!(@ $name, $objc, {}, $($super),+);
    };
    ($name:ident, $objc:literal, cell = $cell:ident, $($super:ident),+) => {
        define_field!(@ $name, $objc, {
            /// Its cells' field editor reports pastes.
            #[unsafe(method(cellClass))]
            fn cell_class() -> &'static objc2::runtime::AnyClass {
                $cell::class()
            }
        }, $($super),+);
    };
    (@ $name:ident, $objc:literal, { $($extra:tt)* }, $($super:ident),+) => {
        define_class!(
            /// A field of an input (see the module docs).
            #[unsafe(super($($super),+))]
            #[thread_kind = MainThreadOnly]
            #[ivars = OnceCell<Ctx>]
            #[name = $objc]
            struct $name;

            unsafe impl NSObjectProtocol for $name {}

            impl $name {
                $($extra)*

                #[unsafe(method(acceptsFirstResponder))]
                fn accepts_first_responder(&self) -> bool {
                    // SAFETY: NSResponder's method, on the field.
                    let ok: bool = unsafe { msg_send![super(self), acceptsFirstResponder] };
                    ok && self
                        .ivars()
                        .get()
                        .and_then(|cx| cx.get())
                        .is_none_or(|(_, view, _)| view.can_reach())
                }

                /// AppKit draws a field's text (its content layer) only
                /// while the field has a visible part. A scroll view moves
                /// its content by its layer's transform and puts its bounds
                /// right once it rests (`scroll::apply_offset`), so a field
                /// outside the viewport at the last bounds commit would show
                /// blank as a scroll brings it in, until that commit
                /// (nsh#7123). A field wholly clipped away and not edited
                /// counts as shown whole, so its text is drawn ahead, as
                /// the rest of the content made near the viewport is.
                /// Visibility is NSH's (hidden views and culling), not this.
                #[unsafe(method(visibleRect))]
                fn visible_rect(&self) -> NSRect {
                    // SAFETY: NSView's own method.
                    let visible: NSRect = unsafe { msg_send![super(self), visibleRect] };
                    if visible.size.width > 0.0 && visible.size.height > 0.0 {
                        return visible;
                    }
                    let bounds = self.bounds();
                    if self.currentEditor().is_some()
                        || bounds.size.width <= 0.0
                        || bounds.size.height <= 0.0
                    {
                        return visible;
                    }
                    bounds
                }

                /// A field clipped away whole keeps no cursor rectangle,
                /// whatever [`Self::visible_rect`] says to have it drawn.
                #[unsafe(method(resetCursorRects))]
                fn reset_cursor_rects(&self) {
                    // SAFETY: NSView's own method.
                    let visible: NSRect = unsafe { msg_send![super(self), visibleRect] };
                    if visible.size.width > 0.0 && visible.size.height > 0.0 {
                        // SAFETY: NSView's own method.
                        let _: () = unsafe { msg_send![super(self), resetCursorRects] };
                    }
                }

                // A combo box's field is the combo box, as WebKit's is: the
                // element VoiceOver is on while the list is open, named and
                // expanded as the input, its selected child the input's
                // active descendant, its linked element the list
                // ([`crate::access::combobox_field`]). Its cell, the
                // element clients read, answers the same.
                #[unsafe(method_id(accessibilityRole))]
                fn accessibility_role(&self) -> Option<Retained<NSString>> {
                    crate::access::on_main(|| {
                        match self.combobox() {
                            Some(_) => Some(NSString::from_str("AXComboBox")),
                            // Forwarding this override to AppKit exposes AXUnknown,
                            // for secure fields too. Both have the text-field role.
                            None => Some(NSString::from_str("AXTextField")),
                        }
                    })
                }

                // The input's name ([`crate::access::editor_field`]); its
                // cell, the element clients read, answers it too.
                #[unsafe(method_id(accessibilityLabel))]
                fn accessibility_label(&self) -> Option<Retained<NSString>> {
                    crate::access::on_main(|| {
                        match self.editor_field() {
                            Some(field) => field.label.map(|l| NSString::from_str(&l)),
                            // SAFETY: NSTextField's own label.
                            None => unsafe { msg_send![super(self), accessibilityLabel] },
                        }
                    })
                }

                #[unsafe(method(isAccessibilityExpanded))]
                fn is_accessibility_expanded(&self) -> bool {
                    crate::access::on_main(|| {
                        match self.combobox() {
                            Some(field) => field.expanded,
                            // SAFETY: NSTextField's own state.
                            None => unsafe { msg_send![super(self), isAccessibilityExpanded] },
                        }
                    })
                }

                #[unsafe(method_id(accessibilitySelectedChildren))]
                fn accessibility_selected_children(&self) -> Option<Retained<NSArray>> {
                    crate::access::on_main(|| {
                        match self.combobox().and_then(|f| f.active) {
                            Some(active) => Some(NSArray::from_retained_slice(&[active])),
                            // SAFETY: NSTextField's own answer.
                            None => unsafe { msg_send![super(self), accessibilitySelectedChildren] },
                        }
                    })
                }

                #[unsafe(method_id(accessibilityLinkedUIElements))]
                fn accessibility_linked_ui_elements(&self) -> Option<Retained<NSArray>> {
                    crate::access::on_main(|| {
                        match self.combobox().and_then(|f| f.controls) {
                            Some(linked) => Some(linked),
                            // SAFETY: NSTextField's own answer.
                            None => unsafe { msg_send![super(self), accessibilityLinkedUIElements] },
                        }
                    })
                }

                #[unsafe(method(acceptsFirstMouse:))]
                fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
                    true
                }

                #[unsafe(method(mouseDown:))]
                fn mouse_down(&self, event: &NSEvent) {
                    let input = self.ivars().get().and_then(|cx| cx.input.upgrade());
                    if let Some(input) = &input {
                        input.track_press(event, || {
                            // SAFETY: NSTextField's own mouseDown handler on the main thread.
                            let _: () = unsafe { msg_send![super(self), mouseDown: event] };
                        });
                    } else {
                        // SAFETY: NSTextField's own mouseDown handler on the main thread.
                        let _: () = unsafe { msg_send![super(self), mouseDown: event] };
                    }
                }

                #[unsafe(method(isAccessibilitySelectorAllowed:))]
                fn is_accessibility_selector_allowed(&self, selector: Sel) -> bool {
                    crate::access::on_main(|| {
                        if selector == sel!(accessibilityPerformConfirm) {
                            self.ivars().get().is_some_and(Ctx::can_confirm)
                        } else {
                            // SAFETY: NSTextField's own answer.
                            unsafe { msg_send![super(self), isAccessibilitySelectorAllowed: selector] }
                        }
                    })
                }

                #[unsafe(method(accessibilityPerformConfirm))]
                fn accessibility_perform_confirm(&self) -> bool {
                    crate::access::on_main(|| {
                        self.ivars().get().is_some_and(Ctx::confirm)
                    })
                }

                #[unsafe(method(accessibilityPerformAction:))]
                fn accessibility_perform_action(&self, action: &NSString) {
                    crate::access::on_main(|| {
                        if is_confirm_action(action) {
                            if let Some(cx) = self.ivars().get() {
                                let _ = cx.confirm();
                            }
                        } else {
                            // SAFETY: NSTextField's own handling of other actions.
                            let _: () = unsafe {
                                msg_send![super(self), accessibilityPerformAction: action]
                            };
                        }
                    })
                }

                #[unsafe(method(becomeFirstResponder))]
                fn become_first_responder(&self) -> bool {
                    // AppKit selects the whole text as the field takes the
                    // focus: a step, reported (if it stays) with the focus.
                    let input = self.ivars().get().and_then(|cx| cx.input.upgrade());
                    if let Some(input) = &input {
                        input.focusing.set(true);
                    }
                    // SAFETY: NSResponder's method, on the field.
                    let ok: bool = unsafe { msg_send![super(self), becomeFirstResponder] };
                    if let Some(input) = &input {
                        input.focusing.set(false);
                    }
                    if ok && let Some(cx) = self.ivars().get() {
                        cx.focus_changed(true);
                    }
                    ok
                }

                /// A single line has nothing to scroll by the wheel: the
                /// surface around the input does. Focus does not matter —
                /// the field editor is only installed while focused, so
                /// this catches the unfocused hit too.
                #[unsafe(method(scrollWheel:))]
                fn scroll_wheel(&self, event: &NSEvent) {
                    match self.ivars().get().and_then(|cx| cx.surface.upgrade()) {
                        Some(surface) => crate::input::forward_scroll(&surface, event),
                        // SAFETY: NSResponder's own handling (passes it up).
                        None => unsafe { msg_send![super(self), scrollWheel: event] },
                    }
                }

                /// Its field editor is about to end editing: what an input
                /// method composes there is committed first.
                #[unsafe(method(textShouldEndEditing:))]
                fn text_should_end_editing(&self, text: &NSText) -> bool {
                    if let Some(editor) = text.downcast_ref::<NSTextView>() {
                        commit_marked(editor);
                    }
                    // SAFETY: NSTextField's own handling (it implements
                    // NSTextDelegate).
                    unsafe { msg_send![super(self), textShouldEndEditing: text] }
                }

                #[unsafe(method(textDidEndEditing:))]
                fn text_did_end_editing(&self, notification: &NSNotification) {
                    #[cfg(feature = "terminal")]
                    if let Some(cx) = self.ivars().get()
                        && let Some(input) = cx.input.upgrade()
                    {
                        terminal_cancel_input(&input);
                    }
                    // Its field editor drops the selection as it goes.
                    if let Some(input) = self.ivars().get().and_then(|cx| cx.input.upgrade())
                        && let Some(range) = notification
                            .object()
                            .and_then(|editor| editor.downcast::<NSTextView>().ok())
                            .map(|editor| editor.selectedRange())
                    {
                        let end = range.location + range.length;
                        input
                            .left_selection
                            .set(Some((range.location as u32, end as u32)));
                    }
                    // SAFETY: NSTextField's own handling of its field
                    // editor's end (it implements NSTextDelegate).
                    let _: () = unsafe { msg_send![super(self), textDidEndEditing: notification] };
                    let Some(cx) = self.ivars().get() else {
                        return;
                    };
                    // A restyle restarts editing without a new
                    // `becomeFirstResponder`: the field keeps the focus.
                    if cx.input.upgrade().is_some_and(|input| input.restyling.get()) {
                        return;
                    }
                    cx.focus_changed(false);
                }

                #[unsafe(method(textView:shouldChangeTextInRange:replacementString:))]
                fn should_change(
                    &self,
                    text_view: &NSTextView,
                    range: NSRange,
                    replacement: Option<&NSString>,
                ) -> bool {
                    let sel = sel!(textView:shouldChangeTextInRange:replacementString:);
                    // SAFETY: the superclass implements the delegate method
                    // with this signature when it responds to it.
                    let ok: bool = !<$name as ClassType>::Super::class().responds_to(sel)
                        || unsafe {
                            msg_send![
                                super(self),
                                textView: text_view,
                                shouldChangeTextInRange: range,
                                replacementString: replacement
                            ]
                        };
                    ok && self
                        .ivars()
                        .get()
                        .is_none_or(|cx| cx.should_change(text_view, range, replacement))
                }

                #[unsafe(method(textViewDidChangeSelection:))]
                fn did_change_selection(&self, notification: &NSNotification) {
                    let sel = sel!(textViewDidChangeSelection:);
                    if <$name as ClassType>::Super::class().responds_to(sel) {
                        // SAFETY: the superclass implements the delegate
                        // method with this signature.
                        let _: () = unsafe {
                            msg_send![super(self), textViewDidChangeSelection: notification]
                        };
                    }
                    if let Some(cx) = self.ivars().get() {
                        cx.composition_changed();
                        cx.selection_changed();
                    }
                }
            }
        );

        impl $name {
            fn create(mtm: MainThreadMarker, cx: Ctx) -> Retained<NSTextField> {
                let cell = OnceCell::new();
                let _ = cell.set(cx);
                let this = Self::alloc(mtm).set_ivars(cell);
                // SAFETY: NSTextField's designated initializer.
                let this: Retained<Self> =
                    unsafe { msg_send![super(this), initWithFrame: ns_rect(0.0, 0.0, 0.0, 0.0)] };
                // SAFETY: the class is a subclass of NSTextField.
                unsafe { Retained::cast_unchecked(this) }
            }
        }
    };
}

/// What an editor of an input answers for its view.
trait FieldOf {
    /// The input's name and state, when the editor is the input's element.
    fn editor_field(&self) -> Option<crate::access::EditorField>;
    /// The input view's combo box, when the field is one.
    fn combobox(&self) -> Option<crate::access::ComboboxField>;
    /// The editor's text, when the input is its keyboard sink.
    fn sink_text(&self) -> Option<crate::access::SinkText> {
        self.editor_field()?.text
    }
}

impl<T: objc2::DefinedClass<Ivars = OnceCell<Ctx>>> FieldOf for T {
    fn editor_field(&self) -> Option<crate::access::EditorField> {
        let (_, view, _) = self.ivars().get()?.get()?;
        crate::access::editor_field(&view)
    }

    fn combobox(&self) -> Option<crate::access::ComboboxField> {
        let (_, view, _) = self.ivars().get()?.get()?;
        crate::access::combobox_field(&view)
    }
}

/// An `NSValue` as an object.
fn value_object(value: Retained<NSValue>) -> Option<Retained<AnyObject>> {
    Some(Retained::into_super(Retained::into_super(value)))
}

/// An `NSString` as an object.
fn string_object(text: &str) -> Option<Retained<AnyObject>> {
    Some(Retained::into_super(Retained::into_super(
        NSString::from_str(text),
    )))
}

/// What a keyboard sink's text view answers for the parameterized
/// `attribute` (`AXBoundsForRange`, `AXStringForRange`) from its editor's
/// text; `None` for one it leaves to NSTextView.
fn sink_parameterized(
    text: &crate::access::SinkText,
    attribute: &NSString,
    parameter: Option<&AnyObject>,
) -> Option<Retained<AnyObject>> {
    // The editor gives no layout of the value's lines (its blocks are
    // lines of it, its wrapped lines are not): one line, one style run,
    // a character per index.
    let len = text.len();
    match &*attribute.to_string() {
        "AXLineForIndex" => {
            return Some(Retained::into_super(Retained::into_super(
                Retained::into_super(NSNumber::new_isize(0)),
            )));
        }
        // SAFETY (the values below): plain values.
        "AXRangeForLine" | "AXStyleRangeForIndex" => {
            return value_object(unsafe { NSValue::valueWithRange(NSRange::new(0, len)) });
        }
        "AXRangeForIndex" => {
            let index = parameter?.downcast_ref::<NSNumber>()?.as_isize().max(0) as usize;
            let range = NSRange::new(index.min(len), usize::from(index < len));
            return value_object(unsafe { NSValue::valueWithRange(range) });
        }
        "AXRangeForPosition" => {
            let at = text.selection.0 as usize;
            return value_object(unsafe { NSValue::valueWithRange(NSRange::new(at, 0)) });
        }
        _ => {}
    }
    let range = parameter?.downcast_ref::<NSValue>()?;
    // SAFETY: both attributes take a range.
    let range = unsafe { range.rangeValue() };
    match &*attribute.to_string() {
        "AXBoundsForRange" => {
            let rect = text
                .frame_for(range.location, range.length)
                .unwrap_or(NSRect::ZERO);
            // SAFETY: a plain value.
            value_object(unsafe { NSValue::valueWithRect(rect) })
        }
        "AXStringForRange" => string_object(&text.string_for(range.location, range.length)),
        "AXAttributedStringForRange" => {
            let string = NSString::from_str(&text.string_for(range.location, range.length));
            let attributed = NSAttributedString::from_nsstring(&string);
            Some(Retained::into_super(Retained::into_super(attributed)))
        }
        _ => None,
    }
}

/// What a keyboard sink's text view answers for `attribute` from its
/// editor's text ([`crate::access::SinkText`]), through the same methods
/// as the attribute's getter; `None` for an attribute it leaves to
/// NSTextView.
fn sink_attribute(
    text: &crate::access::SinkText,
    attribute: &NSString,
) -> Option<Retained<AnyObject>> {
    let (from, to) = text.selection;
    match &*attribute.to_string() {
        "AXValue" => string_object(&text.value),
        "AXNumberOfCharacters" => Some(Retained::into_super(Retained::into_super(
            Retained::into_super(NSNumber::new_isize(text.len() as isize)),
        ))),
        // SAFETY (the values below): plain values.
        "AXSelectedTextRange" => value_object(unsafe {
            NSValue::valueWithRange(NSRange::new(
                from as usize,
                to.saturating_sub(from) as usize,
            ))
        }),
        "AXSelectedTextRanges" => {
            // SAFETY: a plain value.
            let range = unsafe {
                NSValue::valueWithRange(NSRange::new(
                    from as usize,
                    to.saturating_sub(from) as usize,
                ))
            };
            let ranges = NSArray::from_retained_slice(&[range]);
            Some(Retained::into_super(Retained::into_super(ranges)))
        }
        "AXVisibleCharacterRange" => {
            value_object(unsafe { NSValue::valueWithRange(NSRange::new(0, text.len())) })
        }
        "AXSelectedText" => {
            string_object(&text.string_for(from as usize, to.saturating_sub(from) as usize))
        }
        "AXSize" => value_object(unsafe { NSValue::valueWithSize(text.frame()?.size) }),
        // AX's position is the top left, from the main screen's top left.
        "AXPosition" => {
            let frame = text.frame()?;
            let mtm = objc2::MainThreadMarker::new()?;
            let top = objc2_app_kit::NSScreen::screens(mtm).firstObject()?.frame();
            let y = top.origin.y + top.size.height - (frame.origin.y + frame.size.height);
            value_object(unsafe { NSValue::valueWithPoint(NSPoint::new(frame.origin.x, y)) })
        }
        _ => None,
    }
}

/// Whether `attribute` is `AXInvalid` ([`crate::access::INVALID_ATTRIBUTE`]).
fn is_invalid_attribute(attribute: &NSString) -> bool {
    attribute.to_string() == crate::access::INVALID_ATTRIBUTE
}

/// `names` with `AXInvalid` beside them while the content is `invalid`:
/// NSAccessibility has no property for it, so the editor answers it, as
/// the view does for other elements.
fn with_invalid(names: Retained<NSArray>, invalid: bool) -> Retained<NSArray> {
    if invalid {
        let name = NSString::from_str(crate::access::INVALID_ATTRIBUTE);
        // SAFETY: an array of attribute names, which are strings.
        unsafe { msg_send![&*names, arrayByAddingObject: &*name] }
    } else {
        names
    }
}

/// The value of `AXInvalid`, as WebKit gives it.
fn invalid_value(invalid: bool) -> Retained<AnyObject> {
    let value = NSString::from_str(if invalid { "true" } else { "false" });
    Retained::into_super(Retained::into_super(value))
}

define_field!(
    TextField,
    "NshTextField",
    cell = FieldCell,
    NSTextField,
    NSControl,
    NSView,
    NSResponder,
    NSObject
);
define_field!(
    SecureField,
    "NshSecureTextField",
    cell = SecureFieldCell,
    NSSecureTextField,
    NSTextField,
    NSControl,
    NSView,
    NSResponder,
    NSObject
);

/// Defines a direct subclass of `NSTextView` that an input edits with, as
/// `define_class!` does, with its drag destination methods appended:
/// files and links dragged over the text go to the file drop target around the input
/// ([`crate::file_drop::text_entered`]); `surface` names the function that
/// gives the surface of a view of the class.
macro_rules! define_text_view {
    (
        $(#[$($attr:tt)*])*
        struct $name:ident;
        surface = $surface:path;

        unsafe impl NSObjectProtocol for $protocol_for:ident {}

        impl $impl_for:ident {
            $($methods:tt)*
        }
    ) => {
        define_class!(
            $(#[$($attr)*])*
            struct $name;

            unsafe impl NSObjectProtocol for $name {}

            impl $name {
                /// A click in an inactive window edits at once, as everywhere
                /// in the surface (the root accepts first clicks too).
                #[unsafe(method(acceptsFirstMouse:))]
                fn accepts_first_mouse(&self, _event: Option<&objc2_app_kit::NSEvent>) -> bool {
                    true
                }

                $($methods)*

                /// The Edit menu's Copy (Cmd+C): the editor's own selection,
                /// else the text selected around the input while it keeps
                /// the focus (a chat's messages above its composer).
                #[unsafe(method(copy:))]
                fn copy(&self, sender: Option<&AnyObject>) {
                    if !copies_selection_around(self, $surface(self)) {
                        // SAFETY: NSTextView's own method.
                        let _: () = unsafe { msg_send![super(self), copy: sender] };
                    }
                }

                /// The Edit menu's Select All: in an editor's keyboard sink
                /// (an Editor's, a RichEditor's), which holds none of the
                /// user's text, the text selected around it, as Cmd+A
                /// (nsh#6663); else the input's own text.
                #[unsafe(method(selectAll:))]
                fn select_all(&self, sender: Option<&AnyObject>) {
                    if !selects_all_around(self, $surface(self)) {
                        // SAFETY: NSTextView's own method.
                        let _: () = unsafe { msg_send![super(self), selectAll: sender] };
                    }
                }

                #[unsafe(method(draggingEntered:))]
                fn dragging_entered(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
                    $surface(self)
                        .and_then(|surface| crate::file_drop::text_entered(&surface, sender))
                        // SAFETY: NSTextView's own method.
                        .unwrap_or_else(|| unsafe { msg_send![super(self), draggingEntered: sender] })
                }

                #[unsafe(method(draggingUpdated:))]
                fn dragging_updated(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
                    $surface(self)
                        .and_then(|surface| crate::file_drop::text_updated(&surface, sender))
                        // SAFETY: NSTextView's own method.
                        .unwrap_or_else(|| unsafe { msg_send![super(self), draggingUpdated: sender] })
                }

                #[unsafe(method(draggingExited:))]
                fn dragging_exited(&self, sender: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
                    if let Some(surface) = $surface(self) {
                        crate::file_drop::clear(&surface);
                    }
                    // SAFETY: NSTextView's own method.
                    let _: () = unsafe { msg_send![super(self), draggingExited: sender] };
                }

                #[unsafe(method(prepareForDragOperation:))]
                fn prepare_drag(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
                    $surface(self)
                        .and_then(|surface| crate::file_drop::text_updated(&surface, sender))
                        .is_some()
                        // SAFETY: NSTextView's own method.
                        || unsafe { msg_send![super(self), prepareForDragOperation: sender] }
                }

                #[unsafe(method(performDragOperation:))]
                fn perform_drag(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
                    $surface(self)
                        .and_then(|surface| crate::file_drop::text_performed(&surface, sender))
                        // SAFETY: NSTextView's own method.
                        .unwrap_or_else(|| unsafe { msg_send![super(self), performDragOperation: sender] })
                }

                #[unsafe(method(draggingEnded:))]
                fn dragging_ended(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) {
                    if let Some(surface) = $surface(self) {
                        crate::file_drop::clear(&surface);
                    }
                    if NSTextView::class().responds_to(sel!(draggingEnded:)) {
                        // SAFETY: NSTextView's own method, when it has one.
                        let _: () = unsafe { msg_send![super(self), draggingEnded: sender] };
                    }
                }
            }
        );
    };
}

define_text_view!(
    /// The text view of a multiline input: tells [`Ctx`] when it takes and
    /// loses the focus, and which modifiers its keys hold.
    #[unsafe(super(NSTextView, NSText, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = OnceCell<Ctx>]
    #[name = "NshTextView"]
    struct TextArea;
    surface = area_surface;

    unsafe impl NSObjectProtocol for TextArea {}

    impl TextArea {
        /// Scope the deferral to AppKit's insertion. A scroll requested by
        /// navigation or selection outside this call still takes effect at once.
        #[unsafe(method(insertText:replacementRange:))]
        fn insert_text(&self, string: &AnyObject, replacement: NSRange) {
            let fitting = if let Some(input) = self.ivars().get().and_then(Ctx::user_edit)
                && matches!(input.insertion_scroll.get(), InsertionScroll::Native)
                && !self.hasMarkedText()
                && let Some(height) = self.enclosingScrollView().map(|s| s.contentSize().height)
                && self.frame().size.height <= height
            {
                input.insertion_scroll.set(InsertionScroll::Fitting(height));
                Some(input)
            } else {
                None
            };
            // SAFETY: NSTextInputClient's method, with the arguments AppKit supplied.
            let _: () = unsafe {
                msg_send![super(self), insertText: string, replacementRange: replacement]
            };
            if let Some(input) = fitting
                && let InsertionScroll::Deferred =
                    input.insertion_scroll.replace(InsertionScroll::Native)
                && let Some((surface, view, _)) = input.cx.get()
            {
                surface.reveal_after_edit(view.id(), input.count.get());
            }
        }

        #[unsafe(method(scrollRectToVisible:))]
        fn scroll_rect_to_visible(&self, rect: NSRect) -> objc2::runtime::Bool {
            if let Some(input) = self.ivars().get().and_then(|cx| cx.input.upgrade()) {
                match input.insertion_scroll.get() {
                    InsertionScroll::Fitting(height) if rect.origin.y + rect.size.height > height => {
                        input.insertion_scroll.set(InsertionScroll::Deferred);
                        return objc2::runtime::Bool::NO;
                    }
                    InsertionScroll::Deferred => return objc2::runtime::Bool::NO,
                    _ => {}
                }
            }
            // SAFETY: NSView's own method, with the rectangle it was given.
            unsafe { msg_send![super(self), scrollRectToVisible: rect] }
        }

        /// TextKit 2 lays out and draws only the lines in its viewport,
        /// which follows the visible rectangle; a scroll view moving its
        /// layer rather than its bounds (`crate::scroll`) leaves that
        /// rectangle where the bounds last were, so a text area scrolled
        /// into view mid-gesture would show only the lines seen then (none
        /// from below the fold). The viewport also takes in what the area's
        /// own scroll view shows: the input's few lines, laid out whether
        /// or not the window shows them.
        #[unsafe(method(viewportBoundsForTextViewportLayoutController:))]
        fn viewport_bounds(&self, controller: &AnyObject) -> NSRect {
            let shown = self.enclosingScrollView().map(|s| s.documentVisibleRect());
            let own: Option<NSRect> = NSTextView::class()
                .responds_to(sel!(viewportBoundsForTextViewportLayoutController:))
                .then(|| {
                    // SAFETY: NSTextView's own delegate method, when it has one.
                    unsafe {
                        msg_send![super(self), viewportBoundsForTextViewportLayoutController: controller]
                    }
                });
            let empty = |r: &NSRect| r.size.width <= 0.0 || r.size.height <= 0.0;
            match (own, shown) {
                (Some(own), Some(shown)) if !empty(&shown) => {
                    if empty(&own) {
                        return shown;
                    }
                    let x0 = own.origin.x.min(shown.origin.x);
                    let y0 = own.origin.y.min(shown.origin.y);
                    let x1 = (own.origin.x + own.size.width).max(shown.origin.x + shown.size.width);
                    let y1 =
                        (own.origin.y + own.size.height).max(shown.origin.y + shown.size.height);
                    NSRect::new(NSPoint::new(x0, y0), objc2_foundation::NSSize::new(x1 - x0, y1 - y0))
                }
                (Some(own), _) => own,
                (None, shown) => shown.unwrap_or_else(|| self.visibleRect()),
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let input = self.ivars().get().and_then(|cx| cx.input.upgrade());
            if let Some(input) = &input {
                input.key_mods.set(event.modifierFlags());
            }
            crate::navigation::with_key_event(event, || {
                // SAFETY: NSTextView's own method.
                let _: () = unsafe { msg_send![super(self), keyDown: event] };
            });
            if let Some(input) = &input {
                input.key_mods.set(NSEventModifierFlags::empty());
            }
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            // SAFETY: NSTextView's own method.
            let ok: bool = unsafe { msg_send![super(self), acceptsFirstResponder] };
            ok && self
                .ivars()
                .get()
                .and_then(|cx| cx.get())
                .is_none_or(|(_, view, _)| view.can_reach())
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if self
                .ivars()
                .get()
                .and_then(|cx| cx.surface.upgrade())
                .is_some_and(|surface| surface.input_paused.get())
            {
                return;
            }
            focus_pressed(self);
            let input = self.ivars().get().and_then(|cx| cx.input.upgrade());
            if let Some(input) = &input {
                input.track_press(event, || {
                    // SAFETY: NSTextView's own mouseDown handler on the main thread.
                    let _: () = unsafe { msg_send![super(self), mouseDown: event] };
                });
            } else {
                // SAFETY: NSTextView's own mouseDown handler on the main thread.
                let _: () = unsafe { msg_send![super(self), mouseDown: event] };
            }
        }

        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> bool {
            // SAFETY: NSTextView's own method.
            let ok: bool = unsafe { msg_send![super(self), becomeFirstResponder] };
            if ok && let Some(cx) = self.ivars().get() {
                cx.focus_changed(true);
            }
            ok
        }

        /// Scrolls the selection into view once AppKit laid the text out
        /// ([`reveal_caret_later`]), then says where the caret ended up:
        /// the reports the edit already sent used its estimates.
        #[unsafe(method(nshRevealSelection))]
        fn reveal_selection(&self) {
            let range = self.selectedRange();
            ensure_text_layout(self);
            self.scrollRangeToVisible(range);
            if let Some(cx) = self.ivars().get() {
                cx.caret_moved_precise();
            }
        }

        /// Reports the caret once the turn's editing ends
        /// ([`Ctx::caret_later`]). This deliberately does not trust the
        /// strict synchronous rect: TextKit 2 can answer with an estimate
        /// even when it is non-zero, so the laid-out insertion point is
        /// reported unconditionally.
        #[unsafe(method(nshReportCaret))]
        fn report_caret(&self) {
            if let Some(cx) = self.ivars().get() {
                if let Some(input) = cx.input.upgrade() {
                    input.caret_queued.set(false);
                }
                cx.caret_moved_precise();
            }
        }

        /// The rect the text system really has for `range`, without the
        /// input-method fallback below: where the caret is, which the
        /// visible part is not. Zero while TextKit 2 has not laid it out.
        #[unsafe(method(nshStrictRectForCharacterRange:actualRange:))]
        fn strict_rect(&self, range: NSRange, actual: *mut NSRange) -> NSRect {
            // SAFETY: NSTextView's own method (NSTextInputClient); `actual`
            // is the caller's.
            unsafe {
                msg_send![super(self), firstRectForCharacterRange: range, actualRange: actual]
            }
        }

        /// The insertion point's laid-out rect in screen coordinates, with
        /// the strict query as the TextKit 1 (or failed conversion) fallback.
        /// TextKit 2's first-rect query can remain zero for an insertion
        /// point outside the old viewport after layout is ensured; its
        /// segment enumeration has the exact line frame.
        #[unsafe(method(nshPreciseRectForCharacterRange:actualRange:))]
        fn precise_rect(&self, range: NSRange, actual: *mut NSRange) -> NSRect {
            if range.length == 0
                && let Some(rect) = textkit2_insertion_rect(self, range.location)
                && let Some(window) = self.window()
            {
                // SAFETY: `actual` is the caller's out range when non-null.
                unsafe {
                    if !actual.is_null() {
                        *actual = range;
                    }
                }
                let in_window = self.convertRect_toView(rect, None);
                return window.convertRectToScreen(in_window);
            }
            // SAFETY: the class's strict query; `actual` is the caller's.
            unsafe { msg_send![self, nshStrictRectForCharacterRange: range, actualRange: actual] }
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            commit_marked(self);
            // SAFETY: NSTextView's own method.
            let ok: bool = unsafe { msg_send![super(self), resignFirstResponder] };
            if ok && let Some(cx) = self.ivars().get() {
                cx.focus_changed(false);
            }
            ok
        }

        /// An input method that accepts its marked text as it is changes
        /// neither the text nor always the selection.
        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {
            // SAFETY: NSTextView's own method (NSTextInputClient).
            let _: () = unsafe { msg_send![super(self), unmarkText] };
            if let Some(cx) = self.ivars().get() {
                cx.composition_changed();
            }
        }

        /// What an input method composes, which `maxLength` does not clip
        /// ([`set_marked`]).
        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        fn set_marked_text(&self, string: &AnyObject, selected: NSRange, replacement: NSRange) {
            if !self.hasMarkedText() {
                commit_for_input_method(self);
            }
            let input = self.ivars().get().and_then(|cx| cx.input.upgrade());
            set_marked(input.as_deref(), || {
                // SAFETY: NSTextView's own method (NSTextInputClient), with
                // the arguments it was given.
                let _: () = unsafe {
                    msg_send![super(self), setMarkedText: string, selectedRange: selected, replacementRange: replacement]
                };
            });
        }

        /// Where an input method opens its candidates. TextKit 2 lays out
        /// only the text near the visible part and has no rect for the
        /// rest (a point-wide view, a line per character, soon holds
        /// such text): the visible part, not the screen's corner.
        #[unsafe(method(firstRectForCharacterRange:actualRange:))]
        fn first_rect(&self, range: NSRange, actual: *mut NSRange) -> NSRect {
            commit_for_input_method(self);
            // SAFETY: NSTextView's own method (NSTextInputClient); `actual`
            // is the caller's.
            let rect: NSRect = unsafe {
                msg_send![super(self), firstRectForCharacterRange: range, actualRange: actual]
            };
            let length = self.string().length();
            if rect.size.height != 0.0
                || range.location > length
                || range.length > length - range.location
            {
                return rect;
            }
            let visible = self.visibleRect();
            let Some(window) = self.window() else {
                return rect;
            };
            if visible.size.width <= 0.0 || visible.size.height <= 0.0 {
                return rect;
            }
            if !actual.is_null() {
                // SAFETY: the caller supplies a writable range pointer or null.
                unsafe { actual.write(range) };
            }
            window.convertRectToScreen(self.convertRect_toView(visible, None))
        }

        /// A paste (Edit > Paste, Command+V, the context menu): reported,
        /// and its text pasted as `pasteBehavior` says.
        #[unsafe(method(paste:))]
        fn paste(&self, sender: Option<&AnyObject>) {
            if self
                .ivars()
                .get()
                .and_then(|cx| cx.surface.upgrade())
                .is_some_and(|surface| surface.input_paused.get() && !is_replaying(&surface))
            {
                return;
            }
            if self.ivars().get().is_some_and(|cx| hold_menu_paste(cx, false)) {
                return;
            }
            if text_area_pasting(self, &NSPasteboard::generalPasteboard()) {
                // SAFETY: NSTextView's own method.
                let _: () = unsafe { msg_send![super(self), paste: sender] };
            }
        }

        #[unsafe(method(pasteAsPlainText:))]
        fn paste_as_plain_text(&self, sender: Option<&AnyObject>) {
            if self
                .ivars()
                .get()
                .and_then(|cx| cx.surface.upgrade())
                .is_some_and(|surface| surface.input_paused.get() && !is_replaying(&surface))
            {
                return;
            }
            if self.ivars().get().is_some_and(|cx| hold_menu_paste(cx, true)) {
                return;
            }
            if text_area_pasting(self, &NSPasteboard::generalPasteboard()) {
                // SAFETY: NSTextView's own method.
                let _: () = unsafe { msg_send![super(self), pasteAsPlainText: sender] };
            }
        }

        /// Paste is offered for any pasteboard type while the app listens;
        /// Copy for text selected around the input.
        #[unsafe(method(validateUserInterfaceItem:))]
        fn validate(&self, item: &ProtocolObject<dyn NSValidatedUserInterfaceItem>,
        ) -> objc2::runtime::Bool {
            if item.action() == Some(sel!(paste:)) && self.ivars().get().is_some_and(Ctx::pastes_more) {
                return objc2::runtime::Bool::YES;
            }
            if item.action() == Some(sel!(copy:))
                && copy_falls_through(self, area_surface(self).as_deref())
            {
                return objc2::runtime::Bool::YES;
            }
            // SAFETY: NSTextView's own method.
            unsafe { msg_send![super(self), validateUserInterfaceItem: item] }
        }

        // A sink's text, selection and frame are its editor's
        // ([`crate::access::SinkText`], nsh#5292): its own are the
        // keyboard's context, a point wide at the caret.
        #[unsafe(method_id(accessibilityValue))]
        fn accessibility_value(&self) -> Option<Retained<AnyObject>> {
            crate::access::on_main(|| {
                match self.sink_text() {
                    Some(text) => Some(Retained::into_super(Retained::into_super(NSString::from_str(&text.value)))),
                    // SAFETY: NSTextView's own value.
                    None => unsafe { msg_send![super(self), accessibilityValue] },
                }
            })
        }

        #[unsafe(method(accessibilityNumberOfCharacters))]
        fn accessibility_number_of_characters(&self) -> objc2_foundation::NSInteger {
            crate::access::on_main(|| {
                match self.sink_text() {
                    Some(text) => text.len() as objc2_foundation::NSInteger,
                    // SAFETY: NSTextView's own count.
                    None => unsafe { msg_send![super(self), accessibilityNumberOfCharacters] },
                }
            })
        }

        #[unsafe(method(accessibilitySelectedTextRange))]
        fn accessibility_selected_text_range(&self) -> NSRange {
            crate::access::on_main(|| {
                match self.sink_text() {
                    Some(text) => {
                        let (from, to) = text.selection;
                        NSRange::new(from as usize, to.saturating_sub(from) as usize)
                    }
                    // SAFETY: NSTextView's own range.
                    None => unsafe { msg_send![super(self), accessibilitySelectedTextRange] },
                }
            })
        }

        #[unsafe(method_id(accessibilitySelectedText))]
        fn accessibility_selected_text(&self) -> Option<Retained<NSString>> {
            crate::access::on_main(|| {
                match self.sink_text() {
                    Some(text) => {
                        let (from, to) = text.selection;
                        let len = to.saturating_sub(from) as usize;
                        Some(NSString::from_str(&text.string_for(from as usize, len)))
                    }
                    // SAFETY: NSTextView's own text.
                    None => unsafe { msg_send![super(self), accessibilitySelectedText] },
                }
            })
        }

        #[unsafe(method(accessibilityVisibleCharacterRange))]
        fn accessibility_visible_character_range(&self) -> NSRange {
            crate::access::on_main(|| {
                match self.sink_text() {
                    Some(text) => NSRange::new(0, text.len()),
                    // SAFETY: NSTextView's own range.
                    None => unsafe { msg_send![super(self), accessibilityVisibleCharacterRange] },
                }
            })
        }

        #[unsafe(method_id(accessibilityStringForRange:))]
        fn accessibility_string_for_range(&self, range: NSRange) -> Option<Retained<NSString>> {
            crate::access::on_main(|| {
                match self.sink_text() {
                    Some(text) => Some(NSString::from_str(&text.string_for(range.location, range.length))),
                    // SAFETY: NSTextView's own text.
                    None => unsafe { msg_send![super(self), accessibilityStringForRange: range] },
                }
            })
        }

        #[unsafe(method(accessibilityFrame))]
        fn accessibility_frame(&self) -> NSRect {
            crate::access::on_main(|| {
                match self.sink_text().and_then(|text| text.frame()) {
                    Some(frame) => frame,
                    // SAFETY: NSTextView's own frame.
                    None => unsafe { msg_send![super(self), accessibilityFrame] },
                }
            })
        }

        #[unsafe(method(accessibilityFrameForRange:))]
        fn accessibility_frame_for_range(&self, range: NSRange) -> NSRect {
            crate::access::on_main(|| {
                match self.sink_text() {
                    Some(text) => text
                        .frame_for(range.location, range.length)
                        .unwrap_or(NSRect::ZERO),
                    // SAFETY: NSTextView's own frame.
                    None => unsafe { msg_send![super(self), accessibilityFrameForRange: range] },
                }
            })
        }

        // The input's name and state are its text view's
        // ([`crate::access::editor_field`]).
        #[unsafe(method_id(accessibilityLabel))]
        fn accessibility_label(&self) -> Option<Retained<NSString>> {
            crate::access::on_main(|| {
                match self.editor_field() {
                    Some(field) => field.label.map(|l| NSString::from_str(&l)),
                    // SAFETY: NSTextView's own label.
                    None => unsafe { msg_send![super(self), accessibilityLabel] },
                }
            })
        }

        #[unsafe(method_id(accessibilityHelp))]
        fn accessibility_help(&self) -> Option<Retained<NSString>> {
            crate::access::on_main(|| {
                match self.editor_field() {
                    Some(field) => field.help.map(|h| NSString::from_str(&h)),
                    // SAFETY: NSTextView's own help.
                    None => unsafe { msg_send![super(self), accessibilityHelp] },
                }
            })
        }

        #[unsafe(method(isAccessibilityEnabled))]
        fn is_accessibility_enabled(&self) -> bool {
            crate::access::on_main(|| {
                match self.editor_field() {
                    Some(field) => !field.disabled,
                    // SAFETY: NSTextView's own state.
                    None => unsafe { msg_send![super(self), isAccessibilityEnabled] },
                }
            })
        }

        #[unsafe(method_id(accessibilityAttributeNames))]
        fn accessibility_attribute_names(&self) -> Retained<NSArray> {
            crate::access::on_main(|| {
                // SAFETY: NSTextView's own attributes.
                let names: Retained<NSArray> =
                    unsafe { msg_send![super(self), accessibilityAttributeNames] };
                with_invalid(names, self.editor_field().is_some_and(|f| f.invalid))
            })
        }

        #[unsafe(method_id(accessibilityAttributeValue:))]
        fn accessibility_attribute_value(&self, attribute: &NSString) -> Option<Retained<AnyObject>> {
            crate::access::on_main(|| {
                match self.editor_field() {
                    Some(field) if is_invalid_attribute(attribute) => Some(invalid_value(field.invalid)),
                    // An accessibility client's attribute reads come here, not
                    // to the methods above, which NSTextView's answer skips.
                    Some(field) if let Some(text) = &field.text
                        && let Some(value) = sink_attribute(text, attribute) => Some(value),
                    // SAFETY: NSTextView's own answer.
                    _ => unsafe { msg_send![super(self), accessibilityAttributeValue: attribute] },
                }
            })
        }

        #[unsafe(method_id(accessibilityAttributeValue:forParameter:))]
        fn accessibility_parameterized_value(
            &self,
            attribute: &NSString,
            parameter: Option<&AnyObject>,
        ) -> Option<Retained<AnyObject>> {
            crate::access::on_main(|| {
                match self
                    .sink_text()
                    .and_then(|text| sink_parameterized(&text, attribute, parameter))
                {
                    Some(value) => Some(value),
                    // SAFETY: NSTextView's own answer.
                    None => unsafe {
                        msg_send![super(self), accessibilityAttributeValue: attribute, forParameter: parameter]
                    },
                }
            })
        }

        // The editor's selection is not the sink's: a client setting a
        // range or the value of a sink would set the keyboard's context,
        // in offsets of another text. Ignored until the editor takes them.
        #[unsafe(method(setAccessibilitySelectedTextRange:))]
        fn set_accessibility_selected_text_range(&self, range: NSRange) {
            crate::access::on_main(|| {
                if self.sink_text().is_none() {
                    // SAFETY: NSTextView's own setter.
                    let _: () = unsafe { msg_send![super(self), setAccessibilitySelectedTextRange: range] };
                }
            })
        }

        #[unsafe(method(accessibilitySetValue:forAttribute:))]
        fn accessibility_set_value(&self, value: Option<&AnyObject>, attribute: &NSString) {
            crate::access::on_main(|| {
                if self.sink_text().is_none() {
                    // SAFETY: NSTextView's own setter.
                    let _: () = unsafe {
                        msg_send![super(self), accessibilitySetValue: value, forAttribute: attribute]
                    };
                }
            })
        }

        #[unsafe(method(isAccessibilitySelectorAllowed:))]
        fn is_accessibility_selector_allowed(&self, selector: Sel) -> bool {
            crate::access::on_main(|| {
                if selector == sel!(accessibilityPerformConfirm) {
                    self.ivars().get().is_some_and(Ctx::can_confirm)
                } else {
                    // SAFETY: NSTextView's own answer.
                    unsafe { msg_send![super(self), isAccessibilitySelectorAllowed: selector] }
                }
            })
        }

        #[unsafe(method(accessibilityPerformConfirm))]
        fn accessibility_perform_confirm(&self) -> bool {
            crate::access::on_main(|| {
                self.ivars().get().is_some_and(Ctx::confirm)
            })
        }

        #[unsafe(method(accessibilityPerformAction:))]
        fn accessibility_perform_action(&self, action: &NSString) {
            crate::access::on_main(|| {
                if is_confirm_action(action) {
                    if let Some(cx) = self.ivars().get() {
                        let _ = cx.confirm();
                    }
                } else {
                    // SAFETY: NSTextView's own handling of other actions.
                    let _: () = unsafe { msg_send![super(self), accessibilityPerformAction: action] };
                }
            })
        }
    }
);

/// Whether Paste is enabled on behalf of a view's event listeners: true
/// when `events` includes `EventKind::Paste` and `pasteboard` holds at
/// least one type (so custom types, images and files enable Paste even
/// when `NSTextView` cannot read them itself).
fn pastes_for_events(events: nsh_core::EventMask, pasteboard: &NSPasteboard) -> bool {
    events.contains(EventKind::Paste) && crate::system::has_pasted_types(pasteboard)
}

/// The surface of text area `area`, for its drags.
fn area_surface(area: &TextArea) -> Option<Rc<Surface>> {
    area.ivars().get()?.surface.upgrade()
}

/// Whether a copy in `text_view` takes the text selected in `surface`
/// instead: the editor has nothing of its own selected, and the surface
/// has a selection (an input keeps the focus while text around it is
/// selected).
fn copy_falls_through(text_view: &NSTextView, surface: Option<&Surface>) -> bool {
    text_view.selectedRange().length == 0 && surface.is_some_and(crate::text::can_copy)
}

/// Whether Copy and Select All take the text selected around the input
/// with the keyboard focus under `root` (a window's root) rather than the
/// bindings of their keys: its editor has none of its own selected
/// ([`copy_falls_through`]), as an Editor's keyboard sink never has
/// (nsh#6663).
pub(crate) fn selects_around(surface: &Surface, root: &NshView) -> bool {
    edited_in(root).is_some_and(|text_view| copy_falls_through(&text_view, Some(surface)))
}

/// A copy in `text_view` (an input's editor): copies the text selected
/// around it, if [`copy_falls_through`]. False if the editor copies its
/// own.
fn copies_selection_around(text_view: &NSTextView, surface: Option<Rc<Surface>>) -> bool {
    let surface = surface.as_deref();
    copy_falls_through(text_view, surface) && surface.is_some_and(crate::text::copy)
}

/// An in-process paste that waits for any unsettled focus-triggering engine
/// event on `surface` before targeting the focused input.
#[cfg(any(feature = "dev", feature = "terminal"))]
pub(crate) fn paste_or_hold(
    surface: &Rc<Surface>,
    window: &objc2_app_kit::NSWindow,
    content: &nsh_core::PasteEvent,
) -> Result<(), String> {
    if queue_if_unsettled(surface, || Held::Paste {
        window: Retained::from(window),
        content: content.clone(),
    }) {
        return Ok(());
    }
    paste_content(window, content)
}

/// A Select All in `text_view`, an editor's keyboard sink ([`is_idle_sink`]):
/// selects all of the text selected around it, if [`copy_falls_through`].
/// False if the sink selects its own.
fn selects_all_around(text_view: &NSTextView, surface: Option<Rc<Surface>>) -> bool {
    let surface = surface.as_deref();
    is_idle_sink(text_view)
        && copy_falls_through(text_view, surface)
        && surface.is_some_and(crate::text::select_all)
}

/// An in-process paste: `content` on a pasteboard of
/// its own (the machine's clipboard stays as it was), pasted into the
/// focused input as the user's paste is: reported, then its text read
/// from that pasteboard as `pasteBehavior` says.
#[cfg(any(feature = "dev", feature = "terminal"))]
pub(crate) fn paste_content(
    window: &objc2_app_kit::NSWindow,
    content: &nsh_core::PasteEvent,
) -> Result<(), String> {
    with_focused(window, |text_view, cx| paste_from(text_view, &cx, content))?
}

/// Runs `f` with the text view that edits the focused input and its
/// context: an error when no input of the app has the focus.
fn with_focused<R>(
    window: &objc2_app_kit::NSWindow,
    f: impl FnOnce(&NSTextView, Ctx) -> R,
) -> Result<R, String> {
    let responder = crate::popup::focus_window(window)
        .firstResponder()
        .ok_or("no input has the focus")?;
    let object: &AnyObject = &responder;
    let (text_view, cx): (&NSTextView, Option<Ctx>) =
        if let Some(area) = object.downcast_ref::<TextArea>() {
            (area, area.ivars().get().cloned())
        } else if let Some(editor) = object.downcast_ref::<FieldEditor>() {
            (editor, field_ctx(editor))
        } else if let Some(editor) = object.downcast_ref::<NSTextView>() {
            let cx = editor.delegate().and_then(|delegate| {
                let object: &AnyObject = ProtocolObject::as_ref(&*delegate);
                object
                    .downcast_ref::<SecureField>()
                    .and_then(|field| field.ivars().get().cloned())
            });
            (editor, cx)
        } else {
            return Err("no input of the app has the focus".into());
        };
    Ok(f(text_view, cx.ok_or("the focused input is gone")?))
}

/// The input focused in `window` leaves the tree
/// ([`crate::input::end_focus`]): its focus is reported gone now, so the end
/// of its editing says nothing to it. Returns the input's view.
pub(crate) fn taken_out(window: &objc2_app_kit::NSWindow) -> Option<NshView> {
    with_focused(window, |_, cx| {
        let (surface, view, input) = cx.get()?;
        input.focused.replace(false).then(|| {
            set_focused(&surface, &view, false);
            view
        })
    })
    .ok()
    .flatten()
}

/// The input that has the keyboard focus, if one of the app's has it.
#[cfg(feature = "dev")]
pub(crate) fn test_focused(window: &objc2_app_kit::NSWindow) -> Option<nsh_core::NodeId> {
    with_focused(window, |_, cx| cx.get().map(|(_, view, _)| view.id()))
        .ok()
        .flatten()
}

/// A test's input method (`nsh test --target macos`): composes `text` in
/// the focused input as one does, marked text at the caret in place of
/// what it composed; an empty `text` ends the composition with nothing
/// committed.
#[cfg(feature = "dev")]
pub(crate) fn test_compose(window: &objc2_app_kit::NSWindow, text: &str) -> Result<(), String> {
    with_focused(window, |text_view, _| {
        let marked = NSString::from_str(text);
        let caret = NSRange::new(marked.length(), 0);
        let replace = NSRange::new(objc2_foundation::NSNotFound as usize, 0);
        // SAFETY: NSTextInputClient's methods, which NSTextView implements,
        // with a string and ranges inside it.
        unsafe {
            let _: () = msg_send![
                text_view,
                setMarkedText: &*marked,
                selectedRange: caret,
                replacementRange: replace
            ];
            if text.is_empty() {
                let _: () = msg_send![text_view, unmarkText];
            }
        }
    })
}

/// [`test_paste`]'s paste into `text_view`, the editor of `cx`.
#[cfg(any(feature = "dev", feature = "terminal"))]
fn paste_from(
    text_view: &NSTextView,
    cx: &Ctx,
    content: &nsh_core::PasteEvent,
) -> Result<(), String> {
    use objc2_app_kit::{NSPasteboardItem, NSPasteboardTypeString, NSPasteboardWriting};
    let board = NSPasteboard::pasteboardWithUniqueName();
    board.clearContents();
    let mut items: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = Vec::new();
    let item = || NSPasteboardItem::new();
    // Text and its HTML are one item, as a browser copies them.
    if !content.text.is_empty() || !content.html.is_empty() {
        let text = item();
        if !content.text.is_empty() {
            // SAFETY: an immutable AppKit constant.
            text.setString_forType(&NSString::from_str(&content.text), unsafe {
                NSPasteboardTypeString
            });
        }
        if !content.html.is_empty() {
            text.setString_forType(
                &NSString::from_str(&content.html),
                &NSString::from_str("public.html"),
            );
        }
        items.push(ProtocolObject::from_retained(text));
    }
    for file in &content.files {
        let kind = match file.mime.as_str() {
            "image/png" => "public.png",
            "image/jpeg" => "public.jpeg",
            "image/gif" => "com.compuserve.gif",
            "image/webp" => "org.webmproject.webp",
            "image/tiff" => "public.tiff",
            _ => "public.data",
        };
        let data = item();
        data.setData_forType(
            &objc2_foundation::NSData::with_bytes(&file.data),
            &NSString::from_str(kind),
        );
        items.push(ProtocolObject::from_retained(data));
    }
    for uri in &content.uris {
        let url = item();
        url.setString_forType(
            &NSString::from_str(uri),
            &NSString::from_str("public.file-url"),
        );
        items.push(ProtocolObject::from_retained(url));
    }
    board.writeObjects(&objc2_foundation::NSArray::from_retained_slice(&items));
    if cx.pasting(&board) {
        text_view.readSelectionFromPasteboard(&board);
    }
    // SAFETY: NSPasteboard's method; the test's pasteboard is not used again.
    let _: () = unsafe { msg_send![&board, releaseGlobally] };
    Ok(())
}

/// A paste into text area `area`: [`Ctx::pasting`].
fn text_area_pasting(area: &TextArea, pasteboard: &NSPasteboard) -> bool {
    area.ivars().get().is_none_or(|cx| cx.pasting(pasteboard))
}

define_text_view!(
    /// The field editor of a single-line input ([`FieldCell`]): AppKit's
    /// shared one, but for pastes, which an input reports (`onPaste`).
    #[unsafe(super(NSTextView, NSText, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NshFieldEditor"]
    struct FieldEditor;
    surface = editor_surface;

    unsafe impl NSObjectProtocol for FieldEditor {}

    impl FieldEditor {
        /// The text being edited ([`draw_glyphs`]). A text view that
        /// overrides `drawRect:` uses TextKit 1, which a field editor uses
        /// anyway: the field's cell asks it for its `layoutManager`
        /// (`setUpFieldEditorAttributes:`) before it shows.
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, rect: NSRect) {
            let antialiased = field_ctx(self).is_some_and(|cx| cx.antialiased());
            draw_glyphs(antialiased, current_context().as_deref(), || {
                // SAFETY: NSTextView's own drawing, in the current context.
                unsafe { msg_send![super(self), drawRect: rect] }
            });
        }

        /// A single line has nothing to scroll by the wheel: the surface
        /// around the input does.
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            match editor_surface(self) {
                Some(surface) => crate::input::forward_scroll(&surface, event),
                // SAFETY: NSTextView's own method.
                None => unsafe { msg_send![super(self), scrollWheel: event] },
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            crate::navigation::with_key_event(event, || {
                // SAFETY: NSTextView's own method.
                let _: () = unsafe { msg_send![super(self), keyDown: event] };
            });
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if field_ctx(self)
                .and_then(|cx| cx.surface.upgrade())
                .is_some_and(|surface| surface.input_paused.get())
            {
                return;
            }
            let input = field_ctx(self).and_then(|cx| cx.input.upgrade());
            if let Some(input) = &input {
                input.track_press(event, || {
                    // SAFETY: NSTextView's own mouseDown handler on the main thread.
                    let _: () = unsafe { msg_send![super(self), mouseDown: event] };
                });
            } else {
                // SAFETY: NSTextView's own mouseDown handler on the main thread.
                let _: () = unsafe { msg_send![super(self), mouseDown: event] };
            }
        }

        /// What an input method composes, which `maxLength` does not clip
        /// ([`set_marked`]).
        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        fn set_marked_text(&self, string: &AnyObject, selected: NSRange, replacement: NSRange) {
            let input = field_ctx(self).and_then(|cx| cx.input.upgrade());
            set_marked(input.as_deref(), || {
                // SAFETY: NSTextView's own method (NSTextInputClient), with
                // the arguments it was given.
                let _: () = unsafe {
                    msg_send![super(self), setMarkedText: string, selectedRange: selected, replacementRange: replacement]
                };
            });
        }

        /// A paste (Edit > Paste, Command+V, the context menu): reported,
        /// and its text pasted as `pasteBehavior` says.
        #[unsafe(method(paste:))]
        fn paste(&self, sender: Option<&AnyObject>) {
            if field_ctx(self)
                .and_then(|cx| cx.surface.upgrade())
                .is_some_and(|surface| surface.input_paused.get() && !is_replaying(&surface))
            {
                return;
            }
            if field_ctx(self).is_some_and(|cx| hold_menu_paste(&cx, false)) {
                return;
            }
            if field_editor_pasting(self, &NSPasteboard::generalPasteboard()) {
                // SAFETY: NSTextView's own method.
                let _: () = unsafe { msg_send![super(self), paste: sender] };
            }
        }

        #[unsafe(method(pasteAsPlainText:))]
        fn paste_as_plain_text(&self, sender: Option<&AnyObject>) {
            if field_ctx(self)
                .and_then(|cx| cx.surface.upgrade())
                .is_some_and(|surface| surface.input_paused.get() && !is_replaying(&surface))
            {
                return;
            }
            if field_ctx(self).is_some_and(|cx| hold_menu_paste(&cx, true)) {
                return;
            }
            if field_editor_pasting(self, &NSPasteboard::generalPasteboard()) {
                // SAFETY: NSTextView's own method.
                let _: () = unsafe { msg_send![super(self), pasteAsPlainText: sender] };
            }
        }

        /// Paste is offered for any pasteboard type while the app listens;
        /// Copy for text selected around the input.
        #[unsafe(method(validateUserInterfaceItem:))]
        fn validate(&self, item: &ProtocolObject<dyn NSValidatedUserInterfaceItem>,
        ) -> objc2::runtime::Bool {
            if item.action() == Some(sel!(paste:)) && field_ctx(self).is_some_and(|cx| cx.pastes_more()) {
                return objc2::runtime::Bool::YES;
            }
            if item.action() == Some(sel!(copy:))
                && copy_falls_through(self, editor_surface(self).as_deref())
            {
                return objc2::runtime::Bool::YES;
            }
            // SAFETY: NSTextView's own method.
            unsafe { msg_send![super(self), validateUserInterfaceItem: item] }
        }

        #[unsafe(method(isAccessibilitySelectorAllowed:))]
        fn is_accessibility_selector_allowed(&self, selector: Sel) -> bool {
            crate::access::on_main(|| {
                if selector == sel!(accessibilityPerformConfirm) {
                    field_ctx(self).is_some_and(|cx| cx.can_confirm())
                } else {
                    // SAFETY: NSTextView's own answer.
                    unsafe { msg_send![super(self), isAccessibilitySelectorAllowed: selector] }
                }
            })
        }

        #[unsafe(method(accessibilityPerformConfirm))]
        fn accessibility_perform_confirm(&self) -> bool {
            crate::access::on_main(|| {
                field_ctx(self).is_some_and(|cx| cx.confirm())
            })
        }

        #[unsafe(method(accessibilityPerformAction:))]
        fn accessibility_perform_action(&self, action: &NSString) {
            crate::access::on_main(|| {
                if is_confirm_action(action) {
                    if let Some(cx) = field_ctx(self) {
                        let _ = cx.confirm();
                    }
                } else {
                    // SAFETY: NSTextView's own handling of other actions.
                    let _: () = unsafe { msg_send![super(self), accessibilityPerformAction: action] };
                }
            })
        }
    }
);

/// The surface of the input field `editor` edits, for its drags.
fn editor_surface(editor: &FieldEditor) -> Option<Rc<Surface>> {
    field_ctx(editor)?.surface.upgrade()
}

/// The input context of an `NshTextField` or `NshSecureTextField`.
fn field_ctx_of(object: &AnyObject) -> Option<Ctx> {
    if let Some(field) = object.downcast_ref::<TextField>() {
        field.ivars().get().cloned()
    } else if let Some(field) = object.downcast_ref::<SecureField>() {
        field.ivars().get().cloned()
    } else {
        None
    }
}

/// The input of the field `editor` edits (its delegate, while it edits).
fn field_ctx(editor: &FieldEditor) -> Option<Ctx> {
    let delegate = editor.delegate()?;
    let object: &AnyObject = ProtocolObject::as_ref(&*delegate);
    field_ctx_of(object)
}

/// The input of the field that owns `cell`.
fn cell_ctx(cell: &NSCell) -> Option<Ctx> {
    // SAFETY: `controlView` is an AppKit getter on the main thread.
    let view = unsafe { cell.controlView() }?;
    field_ctx_of(&view)
}

/// The input's name and state, for its field's `cell`.
fn cell_editor_field(cell: &NSCell) -> Option<crate::access::EditorField> {
    let (_, view, _) = cell_ctx(cell)?.get()?;
    crate::access::editor_field(&view)
}

/// The input view's combo box, for its field's `cell`.
fn cell_combobox(cell: &NSCell) -> Option<crate::access::ComboboxField> {
    let (_, view, _) = cell_ctx(cell)?.get()?;
    crate::access::combobox_field(&view)
}

/// Whether `action` is AppKit's semantic `AXConfirm` action.
fn is_confirm_action(action: &NSString) -> bool {
    // SAFETY: immutable AppKit accessibility action constant.
    action == unsafe { NSAccessibilityConfirmAction }
}

/// Filters `AXConfirm` from `actions` when `allowed` is false, or ensures it
/// is advertised when `allowed` is true.
fn confirm_actions(
    actions: Option<Retained<NSArray<NSString>>>,
    allowed: bool,
) -> Retained<NSArray<NSString>> {
    // SAFETY: immutable AppKit accessibility action constant.
    let confirm = unsafe { NSAccessibilityConfirmAction };
    let mut out: Vec<Retained<NSString>> = actions
        .map(|list| {
            list.iter()
                .filter(|action| allowed || &**action != confirm)
                .collect()
        })
        .unwrap_or_default();
    if allowed && !out.iter().any(|action| &**action == confirm) {
        out.push(Retained::from(confirm));
    }
    NSArray::from_retained_slice(&out)
}

/// A paste into the field `editor` edits: [`Ctx::pasting`].
fn field_editor_pasting(editor: &FieldEditor, pasteboard: &NSPasteboard) -> bool {
    field_ctx(editor).is_none_or(|cx| cx.pasting(pasteboard))
}

/// Defines a single-line field cell (`NSTextFieldCell` or
/// `NSSecureTextFieldCell`) that routes `AXConfirm` to [`Ctx::confirm`].
macro_rules! define_field_cell {
    ($name:ident, $objc:literal, { $($extra:tt)* }, $($super:path),+) => {
        define_class!(
            #[unsafe(super($($super),+))]
            #[thread_kind = MainThreadOnly]
            #[name = $objc]
            struct $name;

            unsafe impl NSObjectProtocol for $name {}

            impl $name {
                $($extra)*

                /// The field's text while it is not edited, and its
                /// placeholder ([`draw_glyphs`]). A cell that draws its
                /// interior itself is drawn in the field rather than in
                /// AppKit's label subview, which draws the same.
                #[unsafe(method(drawInteriorWithFrame:inView:))]
                fn draw_interior(&self, frame: NSRect, view: &NSView) {
                    let antialiased = cell_ctx(self).is_some_and(|cx| cx.antialiased());
                    draw_glyphs(antialiased, current_context().as_deref(), || {
                        // SAFETY: NSCell's own drawing, in the view it is given.
                        unsafe { msg_send![super(self), drawInteriorWithFrame: frame, inView: view] }
                    });
                }

                /// The idle cell's line is as tall as the font's ascent and
                /// descent: the field is that tall. AppKit sets up the field
                /// editor to add the font's leading to its line, so for a
                /// font with leading (Arial) the editor is taller than the
                /// field, and its clip view scrolls it up to the line's
                /// bottom: the text would move up on focus. Laid out without
                /// the leading, the editor's line is the cell's, its text at
                /// the same baseline. Here, before AppKit sizes and places
                /// the editor, which it sets up again for every edit.
                #[unsafe(method_id(setUpFieldEditorAttributes:))]
                fn set_up_field_editor_attributes(&self, text: &NSText) -> Retained<NSText> {
                    // SAFETY: NSCell's own setup of the editor it returns.
                    let text: Retained<NSText> =
                        unsafe { msg_send![super(self), setUpFieldEditorAttributes: text] };
                    if let Some(view) = text.downcast_ref::<NSTextView>()
                        // SAFETY: AppKit's getter on the main thread.
                        && let Some(layout) = unsafe { view.layoutManager() }
                    {
                        layout.setUsesFontLeading(false);
                    }
                    text
                }

                // The field's cell is the element accessibility clients
                // read: it has the input's name and state
                // ([`crate::access::editor_field`]).
                #[unsafe(method_id(accessibilityLabel))]
                fn accessibility_label(&self) -> Option<Retained<NSString>> {
                    crate::access::on_main(|| {
                        match cell_editor_field(self) {
                            Some(field) => field.label.map(|l| NSString::from_str(&l)),
                            // SAFETY: NSTextFieldCell's own label.
                            None => unsafe { msg_send![super(self), accessibilityLabel] },
                        }
                    })
                }

                // A combo box's cell is the combo box clients read, as the
                // field says ([`crate::access::combobox_field`]).
                #[unsafe(method_id(accessibilityRole))]
                fn accessibility_role(&self) -> Option<Retained<NSString>> {
                    crate::access::on_main(|| {
                        match cell_combobox(self) {
                            Some(_) => Some(NSString::from_str("AXComboBox")),
                            // SAFETY: NSTextFieldCell's own role.
                            None => unsafe { msg_send![super(self), accessibilityRole] },
                        }
                    })
                }

                #[unsafe(method(isAccessibilityExpanded))]
                fn is_accessibility_expanded(&self) -> bool {
                    crate::access::on_main(|| {
                        match cell_combobox(self) {
                            Some(field) => field.expanded,
                            // SAFETY: NSTextFieldCell's own state.
                            None => unsafe { msg_send![super(self), isAccessibilityExpanded] },
                        }
                    })
                }

                #[unsafe(method_id(accessibilitySelectedChildren))]
                fn accessibility_selected_children(&self) -> Option<Retained<NSArray>> {
                    crate::access::on_main(|| {
                        match cell_combobox(self).and_then(|f| f.active) {
                            Some(active) => Some(NSArray::from_retained_slice(&[active])),
                            // SAFETY: NSTextFieldCell's own answer.
                            None => unsafe { msg_send![super(self), accessibilitySelectedChildren] },
                        }
                    })
                }

                #[unsafe(method_id(accessibilityLinkedUIElements))]
                fn accessibility_linked_ui_elements(&self) -> Option<Retained<NSArray>> {
                    crate::access::on_main(|| {
                        match cell_combobox(self).and_then(|f| f.controls) {
                            Some(linked) => Some(linked),
                            // SAFETY: NSTextFieldCell's own answer.
                            None => unsafe { msg_send![super(self), accessibilityLinkedUIElements] },
                        }
                    })
                }

                #[unsafe(method_id(accessibilityHelp))]
                fn accessibility_help(&self) -> Option<Retained<NSString>> {
                    crate::access::on_main(|| {
                        match cell_editor_field(self) {
                            Some(field) => field.help.map(|h| NSString::from_str(&h)),
                            // SAFETY: NSTextFieldCell's own help.
                            None => unsafe { msg_send![super(self), accessibilityHelp] },
                        }
                    })
                }

                #[unsafe(method(isAccessibilityEnabled))]
                fn is_accessibility_enabled(&self) -> bool {
                    crate::access::on_main(|| {
                        match cell_editor_field(self) {
                            Some(field) => !field.disabled,
                            // SAFETY: NSTextFieldCell's own state.
                            None => unsafe { msg_send![super(self), isAccessibilityEnabled] },
                        }
                    })
                }

                #[unsafe(method_id(accessibilityAttributeNames))]
                fn accessibility_attribute_names(&self) -> Retained<NSArray> {
                    crate::access::on_main(|| {
                        // SAFETY: NSTextFieldCell's own attributes.
                        let names: Retained<NSArray> =
                            unsafe { msg_send![super(self), accessibilityAttributeNames] };
                        with_invalid(names, cell_editor_field(self).is_some_and(|f| f.invalid))
                    })
                }

                #[unsafe(method_id(accessibilityAttributeValue:))]
                fn accessibility_attribute_value(
                    &self,
                    attribute: &NSString,
                ) -> Option<Retained<AnyObject>> {
                    crate::access::on_main(|| {
                        match cell_editor_field(self) {
                            Some(field) if is_invalid_attribute(attribute) => {
                                Some(invalid_value(field.invalid))
                            }
                            // SAFETY: NSTextFieldCell's own answer.
                            _ => unsafe { msg_send![super(self), accessibilityAttributeValue: attribute] },
                        }
                    })
                }

                #[unsafe(method_id(accessibilityActionNames))]
                fn accessibility_action_names(&self) -> Retained<NSArray<NSString>> {
                    crate::access::on_main(|| {
                        // SAFETY: NSTextFieldCell's own accessibility action names.
                        let actions: Option<Retained<NSArray<NSString>>> =
                            unsafe { msg_send![super(self), accessibilityActionNames] };
                        let allowed = cell_ctx(self).is_some_and(|cx| cx.can_confirm());
                        confirm_actions(actions, allowed)
                    })
                }

                #[unsafe(method(isAccessibilitySelectorAllowed:))]
                fn is_accessibility_selector_allowed(&self, selector: Sel) -> bool {
                    crate::access::on_main(|| {
                        if selector == sel!(accessibilityPerformConfirm) {
                            cell_ctx(self).is_some_and(|cx| cx.can_confirm())
                        } else {
                            // SAFETY: NSCell's own answer.
                            unsafe { msg_send![super(self), isAccessibilitySelectorAllowed: selector] }
                        }
                    })
                }

                #[unsafe(method(accessibilityPerformConfirm))]
                fn accessibility_perform_confirm(&self) -> bool {
                    crate::access::on_main(|| {
                        cell_ctx(self).is_some_and(|cx| cx.confirm())
                    })
                }

                #[unsafe(method(accessibilityPerformAction:))]
                fn accessibility_perform_action(&self, action: &NSString) {
                    crate::access::on_main(|| {
                        if is_confirm_action(action) {
                            if let Some(cx) = cell_ctx(self) {
                                let _ = cx.confirm();
                            }
                        } else {
                            // SAFETY: NSTextFieldCell's own handling of other actions.
                            let _: () = unsafe {
                                msg_send![super(self), accessibilityPerformAction: action]
                            };
                        }
                    })
                }
            }
        );
    };
}

define_field_cell!(
    FieldCell,
    "NshFieldCell",
    {
        #[unsafe(method_id(fieldEditorForView:))]
        fn field_editor_for_view(&self, view: &NSView) -> Option<Retained<NSTextView>> {
            let mtm = MainThreadMarker::from(self);
            view.window().map(|window| field_editor(mtm, &window))
        }
    },
    NSTextFieldCell,
    objc2_app_kit::NSActionCell,
    NSCell,
    NSObject
);

define_field_cell!(
    SecureFieldCell,
    "NshSecureFieldCell",
    {},
    NSSecureTextFieldCell,
    NSTextFieldCell,
    objc2_app_kit::NSActionCell,
    NSCell,
    NSObject
);

thread_local! {
    /// The field editors of the windows, by window.
    static FIELD_EDITORS: RefCell<Vec<(objc2::rc::Weak<objc2_app_kit::NSWindow>, Retained<NSTextView>)>> =
        const { RefCell::new(Vec::new()) };
}

/// Reports the text an undo or redo changed in an input. AppKit's text
/// views change their text without `textDidChange:` (nor a field's
/// `controlTextDidChange:`) when the undo manager replays an edit, so JS
/// would keep the text from before Command+Z. Observed once per process.
fn observe_undo() {
    thread_local! {
        static OBSERVING: Cell<bool> = const { Cell::new(false) };
    }
    if OBSERVING.replace(true) {
        return;
    }
    let block = RcBlock::new(|_: NonNull<NSNotification>| undo_replayed());
    // SAFETY: immutable constants; undo managers post on the thread that
    // undoes (here, the main one) and the observers are kept for the
    // process (as the field editors and text views they report for).
    unsafe {
        let center = NSNotificationCenter::defaultCenter();
        for name in [
            NSUndoManagerDidUndoChangeNotification,
            NSUndoManagerDidRedoChangeNotification,
        ] {
            let observer =
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block);
            std::mem::forget(observer);
        }
    }
}

/// After an undo or redo: the inputs being edited (the first responders of
/// the windows) report their text if it is not what they reported last.
fn undo_replayed() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    for window in NSApplication::sharedApplication(mtm).windows() {
        let Some(responder) = crate::popup::focus_window(&window).firstResponder() else {
            continue;
        };
        let cx = if let Some(editor) = responder.downcast_ref::<FieldEditor>() {
            field_ctx(editor)
        } else if let Some(area) = responder.downcast_ref::<TextArea>() {
            area.ivars().get().cloned()
        } else {
            None
        };
        let Some(cx) = cx else { continue };
        let Some(input) = cx.user_edit() else {
            continue;
        };
        let text = input.editor.borrow().text();
        if text != *input.known.borrow() {
            cx.changed();
        }
    }
}

/// `window`'s field editor for inputs (made the first time).
fn field_editor(mtm: MainThreadMarker, window: &objc2_app_kit::NSWindow) -> Retained<NSTextView> {
    FIELD_EDITORS.with_borrow_mut(|editors| {
        // The editors of closed windows go.
        editors.retain(|(w, _)| w.load().is_some());
        if let Some((_, editor)) = editors
            .iter()
            .find(|(w, _)| w.load().is_some_and(|w| std::ptr::eq(&*w, window)))
        {
            return editor.clone();
        }
        let this = FieldEditor::alloc(mtm).set_ivars(());
        // SAFETY: NSTextView's initializer (it makes its own text system).
        let editor: Retained<FieldEditor> =
            unsafe { msg_send![super(this), initWithFrame: ns_rect(0.0, 0.0, 0.0, 0.0)] };
        // SAFETY: the class is a subclass of NSTextView.
        let editor: Retained<NSTextView> = unsafe { Retained::cast_unchecked(editor) };
        editor.setFieldEditor(true);
        editor.setRichText(false);
        editor.setImportsGraphics(false);
        editor.setAllowsUndo(true);
        observe_undo();
        editors.push((objc2::rc::Weak::from(window), editor.clone()));
        editor
    })
}

define_class!(
    /// Observes primary presses on the native editor and its padding. AppKit
    /// still delivers the original event to the field for caret placement.
    #[unsafe(super(NSGestureRecognizer, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NshInputPointer"]
    struct InputPointer;

    unsafe impl NSObjectProtocol for InputPointer {}

    impl InputPointer {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if event.modifierFlags().contains(NSEventModifierFlags::Control) {
                self.setState(NSGestureRecognizerState::Failed);
            } else {
                self.observe(event);
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.observe(event);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            self.observe(event);
            self.setState(NSGestureRecognizerState::Failed);
        }
    }
);

impl InputPointer {
    fn observe(&self, event: &NSEvent) {
        let Some(owner) = self.view().as_deref().and_then(pad_owner) else {
            return;
        };
        let Some(surface) = owner.surface() else {
            return;
        };
        let Some(window) = owner.ns().window() else {
            return;
        };
        let root = crate::input::root_in(&surface, &window);
        crate::input::report_hosted(
            &surface,
            (root.id() != nsh_core::ROOT_ID).then_some(root),
            event,
        );
    }
}

struct PadState {
    cx: Ctx,
    owner: objc2::rc::Weak<NSView>,
    forwarding: Cell<bool>,
}

pub(crate) fn pad_owner(view: &NSView) -> Option<NshView> {
    let owner = view.downcast_ref::<InputPad>()?.ivars().owner.load()?;
    NshView::from_ns(&owner)
}

define_class!(
    /// Fills an input's view and holds its editor (and placeholder), so a
    /// click anywhere in the input edits, its padding and the space around
    /// a field's line too, as on iOS: the click goes to the editor at the
    /// nearest point inside it.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PadState]
    #[name = "NshInputPad"]
    struct InputPad;

    unsafe impl NSObjectProtocol for InputPad {}

    impl InputPad {
        // The system's secure field editor, unlike FieldEditor, cannot
        // wrap mouseDown: in track_press. Route a primary click on it
        // through the pad so NSH sees the release its tracking loop takes.
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            // SAFETY: NSView's own hit test.
            let hit: Option<Retained<NSView>> = unsafe { msg_send![super(self), hitTest: point] };
            if let Some(mtm) = MainThreadMarker::new()
                && !self.ivars().forwarding.get()
                && hit.as_deref().is_some_and(secure_editor)
                && crate::view::left_pressing(mtm)
            {
                Some(Retained::from(self as &NSView))
            } else {
                hit
            }
        }

        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if self
                .ivars()
                .cx
                .surface
                .upgrade()
                .is_some_and(|surface| surface.input_paused.get())
            {
                return;
            }
            // An editor that passes the press on (up the responder chain)
            // brings it back here: it ends here then.
            if !self.ivars().forwarding.replace(true) {
                if let Some(input) = self.ivars().cx.input.upgrade() {
                    input.track_press(event, || self.forward(event));
                } else {
                    self.forward(event);
                }
                self.ivars().forwarding.set(false);
            }
        }

        /// A scroll over the padding goes to the editor, as one over its
        /// text does: a multiline input scrolls its text, and what it does
        /// not take goes up the editor's responder chain (through this
        /// pad) to the input's views, never to a view under the input (a
        /// web view the input floats over).
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            // The editor is the topmost subview (the placeholder is below it).
            match self.subviews().lastObject() {
                Some(editor) if !self.ivars().forwarding.replace(true) => {
                    editor.scrollWheel(event);
                    self.ivars().forwarding.set(false);
                }
                // SAFETY: NSResponder's own handling (passes it up).
                _ => unsafe { msg_send![super(self), scrollWheel: event] },
            }
        }
    }
);

struct AreaScrollState {
    surface: Weak<Surface>,
    owner: Cell<Option<crate::input::WheelTarget>>,
}

define_class!(
    #[unsafe(super(NSScrollView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AreaScrollState]
    #[name = "NshTextScrollView"]
    struct AreaScrollView;

    unsafe impl NSObjectProtocol for AreaScrollView {}

    impl AreaScrollView {
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            use crate::input::{self, WheelTarget};
            if let Some(surface) = self.ivars().surface.upgrade()
                && let Some(window) = self.window()
                && let Some(root) = crate::window::root_in(&surface, &window)
                && let Some(text) = self.documentView().and_then(|v| v.downcast::<NSTextView>().ok())
            {
                input::enter(&surface, (root != surface.root).then_some(root));
                let (target, start) = route_wheel(&self.ivars().owner, &text, &surface, event);
                match target {
                    WheelTarget::Surface => {
                        if start && event.phase().contains(NSEventPhase::Changed) {
                            input::begin_gesture(&surface, event);
                        }
                        return input::forward_scroll(&surface, event);
                    }
                    WheelTarget::Host => return input::forward_to_host(&surface, event, start),
                    WheelTarget::Text => {}
                }
            }
            // SAFETY: NSScrollView's own method.
            unsafe { msg_send![super(self), scrollWheel: event] }
        }
    }
);

/// Gives a pressed text view the keyboard focus before it handles the press.
/// `NSWindow` does so only for a press with a click count of 1: when the focus
/// moved elsewhere within the double-click interval, the next press at the
/// same place counts 2 and reaches the text view without the focus.
fn focus_pressed(text: &NSTextView) {
    let Some(window) = text.window() else {
        return;
    };
    let focused = crate::popup::focus_window(&window)
        .firstResponder()
        .is_some_and(|r| r.downcast_ref::<NSTextView>() == Some(text));
    if !focused && text.acceptsFirstResponder() {
        crate::popup::make_first_responder(&window, Some(text));
    }
}

fn secure_editor(view: &NSView) -> bool {
    view.downcast_ref::<NSTextView>()
        .and_then(|text| text.delegate())
        .is_some_and(|delegate| {
            let object: &AnyObject = ProtocolObject::as_ref(&*delegate);
            object.downcast_ref::<SecureField>().is_some()
        })
}

impl InputPad {
    fn create(mtm: MainThreadMarker, owner: &NshView, cx: Ctx) -> Retained<NSView> {
        let this = Self::alloc(mtm).set_ivars(PadState {
            cx,
            owner: objc2::rc::Weak::new(owner.ns()),
            forwarding: Cell::new(false),
        });
        // SAFETY: NSView's designated initializer.
        let this: Retained<Self> =
            unsafe { msg_send![super(this), initWithFrame: ns_rect(0.0, 0.0, 0.0, 0.0)] };
        // SAFETY: the recognizer has no target or action.
        let pointer: Retained<InputPointer> = unsafe {
            msg_send![InputPointer::alloc(mtm), initWithTarget: Option::<&AnyObject>::None, action: Option::<Sel>::None]
        };
        pointer.setDelaysPrimaryMouseButtonEvents(false);
        this.addGestureRecognizer(&pointer);
        Retained::into_super(this)
    }

    /// Sends a press beside the editor to the editor, moved to the nearest
    /// point inside it (the caret goes there, a drag selects from there).
    fn forward(&self, event: &NSEvent) {
        // The editor is the topmost subview (the placeholder is below it).
        let (Some(editor), Some(window), Some(outer)) = (
            self.subviews().lastObject(),
            self.window(),
            crate::view::superview(self),
        ) else {
            return;
        };
        // A press the editor can't take where it fell still focuses it: a
        // click in the input must never leave it without the focus.
        let focus = || {
            if !crate::popup::focus_window(&window)
                .firstResponder()
                .is_some_and(|r| {
                    r.downcast_ref::<NSView>()
                        .is_some_and(|r| r.isDescendantOf(&editor))
                })
            {
                crate::popup::make_first_responder(&window, Some(&editor));
            }
        };
        let p = self.convertPoint_fromView(event.locationInWindow(), None);
        // A click on the editor itself needs no clamping or refocusing.
        if editor.downcast_ref::<SecureField>().is_some()
            && let Some(hit) = editor.hitTest(p)
            && hit.downcast_ref::<NSTextView>().is_some()
        {
            return hit.mouseDown(event);
        }
        let f = editor.frame();
        if f.size.width < 2.0 || f.size.height < 2.0 {
            return focus();
        }
        let inside = NSPoint::new(
            p.x.clamp(f.origin.x + 1.0, f.origin.x + f.size.width - 1.0),
            p.y.clamp(f.origin.y + 1.0, f.origin.y + f.size.height - 1.0),
        );
        // `hitTest:` takes a point in the superview's coordinates.
        let at = self.convertPoint_toView(inside, Some(&outer));
        let me: &NSView = self;
        let Some(target) = self.hitTest(at).filter(|t| &**t != me) else {
            return focus();
        };
        // The window gives the focus to what a press hits before it sends
        // the press, and a field only edits a press once it has the focus
        // (its field editor then takes the press, so hit again).
        if target.acceptsFirstResponder()
            && !crate::popup::make_first_responder(&window, Some(&target))
        {
            return;
        }
        let Some(target) = self.hitTest(at).filter(|t| &**t != me) else {
            return;
        };
        let moved = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            event.r#type(),
            self.convertPoint_toView(inside, None),
            event.modifierFlags(),
            event.timestamp(),
            event.windowNumber(),
            None,
            event.eventNumber(),
            event.clickCount(),
            event.pressure(),
        );
        let Some(moved) = moved else { return focus() };
        target.mouseDown(&moved);
        // The editor tracked the press to the release at its real point,
        // beside the text, so a click selected from the caret to the
        // text's start or end: a click without a drag puts the caret at
        // the moved point.
        let Some(text) = target.downcast_ref::<NSTextView>() else {
            return;
        };
        let released = NSApplication::sharedApplication(self.mtm())
            .currentEvent()
            .filter(|e| e.r#type() == NSEventType::LeftMouseUp)
            .map(|e| e.locationInWindow());
        let start = event.locationInWindow();
        if event.clickCount() == 1
            && released.is_some_and(|r| (r.x - start.x).abs() < 3.0 && (r.y - start.y).abs() < 3.0)
        {
            let at = text.convertPoint_fromView(inside, Some(self));
            let index = text.characterIndexForInsertionAtPoint(at);
            text.setSelectedRange(NSRange::new(index, 0));
        }
    }
}

define_class!(
    /// The delegate of an input's editors: text changes and key binding
    /// commands.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ctx]
    #[name = "NshInputDelegate"]
    struct InputDelegate;

    unsafe impl NSObjectProtocol for InputDelegate {}

    impl InputDelegate {
        /// A text view's clip view scrolled.
        #[unsafe(method(clipBoundsChanged:))]
        fn clip_bounds_changed(&self, _notification: &NSNotification) {
            self.ivars().caret_moved();
            self.ivars().scrolled();
        }

        /// A text view or its clip view changed size: the content or the
        /// viewport a built-in bar shows. The caret can have moved with the
        /// text's lines and nothing else to say so.
        #[unsafe(method(textFrameChanged:))]
        fn text_frame_changed(&self, _notification: &NSNotification) {
            self.ivars().resized();
            self.ivars().caret_later();
        }
    }

    unsafe impl NSControlTextEditingDelegate for InputDelegate {
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, _notification: &NSNotification) {
            self.ivars().changed();
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn control_command(
            &self,
            _control: &NSControl,
            text_view: &NSTextView,
            command: Sel,
        ) -> bool {
            self.ivars().command(text_view, command, false)
        }
    }

    unsafe impl NSTextFieldDelegate for InputDelegate {}

    unsafe impl NSTextStorageDelegate for InputDelegate {
        #[unsafe(method(textStorage:willProcessEditing:range:changeInLength:))]
        fn storage_will_process_editing(
            &self,
            storage: &NSTextStorage,
            actions: NSTextStorageEditActions,
            range: NSRange,
            _delta: isize,
        ) {
            if !actions.contains(NSTextStorageEditActions::EditedCharacters) || range.length == 0 {
                return;
            }
            // AppKit replays attributed substrings. Fix only the restored text,
            // before layout, even if another input now has the focus.
            if let Some(input) = self.ivars().input.upgrade()
                && input.undo_manager.borrow().as_ref().is_some_and(|m| m.isUndoing() || m.isRedoing())
                && let Editor::Area { view, .. } = &*input.editor.borrow()
                && let Some(style) = view.defaultParagraphStyle()
            {
                apply_storage_paragraph(storage, range, &style);
            }
        }
    }

    unsafe impl NSTextDelegate for InputDelegate {
        #[unsafe(method(textDidChange:))]
        fn text_did_change(&self, _notification: &NSNotification) {
            self.ivars().changed();
        }
    }

    unsafe impl NSTextLayoutManagerDelegate for InputDelegate {
        /// A multiline input's paragraphs are [`TextFragment`]s.
        #[unsafe(method_id(textLayoutManager:textLayoutFragmentForLocation:inTextElement:))]
        fn text_layout_fragment(
            &self,
            _manager: &NSTextLayoutManager,
            _location: &ProtocolObject<dyn NSTextLocation>,
            element: &NSTextElement,
        ) -> Retained<NSTextLayoutFragment> {
            TextFragment::of(element)
        }
    }

    unsafe impl NSTextViewDelegate for InputDelegate {
        #[unsafe(method(textView:shouldChangeTextInRange:replacementString:))]
        fn should_change(
            &self,
            text_view: &NSTextView,
            range: NSRange,
            replacement: Option<&NSString>,
        ) -> bool {
            self.ivars().should_change(text_view, range, replacement)
        }

        #[unsafe(method(textViewDidChangeSelection:))]
        fn did_change_selection(&self, _notification: &NSNotification) {
            self.ivars().composition_changed();
            self.ivars().selection_changed();
        }

        #[unsafe(method(textView:doCommandBySelector:))]
        fn command(&self, text_view: &NSTextView, command: Sel) -> bool {
            self.ivars().command(text_view, command, true)
        }
    }
);

define_class!(
    /// A paragraph of a multiline input's text, as TextKit 2 lays it out
    /// ([`InputDelegate`] makes them). The text view draws each in a view
    /// of its own rather than in its `drawRect:`, which a text view cannot
    /// override without falling back to TextKit 1.
    #[unsafe(super(NSTextLayoutFragment, NSObject))]
    #[name = "NshInputTextFragment"]
    struct TextFragment;

    unsafe impl NSObjectProtocol for TextFragment {}

    impl TextFragment {
        /// The paragraph's text ([`draw_glyphs`]).
        #[unsafe(method(drawAtPoint:inContext:))]
        fn draw_at(&self, point: CGPoint, context: &CGContext) {
            let antialiased = self.input().is_some_and(|cx| cx.antialiased());
            draw_glyphs(antialiased, Some(context), || {
                // SAFETY: the fragment's own drawing, in the context it is given.
                unsafe { msg_send![super(self), drawAtPoint: point, inContext: context] }
            });
        }
    }
);

impl TextFragment {
    /// The fragment of all of `element`, as TextKit makes by default.
    fn of(element: &NSTextElement) -> Retained<NSTextLayoutFragment> {
        let this = Self::alloc().set_ivars(());
        let range = element.elementRange();
        // SAFETY: NSTextLayoutFragment's designated initializer.
        let this: Retained<Self> = unsafe {
            msg_send![super(this), initWithTextElement: element, range: range.as_deref()]
        };
        Retained::into_super(this)
    }

    /// The input whose text view lays the fragment out. Views draw on the
    /// main thread; anywhere else the fragment draws as TextKit's own.
    fn input(&self) -> Option<Ctx> {
        let mtm = MainThreadMarker::new()?;
        let view = self.textLayoutManager()?.textContainer()?.textView(mtm)?;
        view.downcast_ref::<TextArea>()?.ivars().get().cloned()
    }
}

define_class!(
    /// The cell of a multiline input's placeholder ([`PlaceholderLabel`]).
    #[unsafe(super(NSTextFieldCell, objc2_app_kit::NSActionCell, NSCell, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NshInputPlaceholderCell"]
    struct PlaceholderCell;

    unsafe impl NSObjectProtocol for PlaceholderCell {}

    impl PlaceholderCell {
        /// The placeholder's text ([`draw_glyphs`]), as its input's: the
        /// label is in the input's pad.
        #[unsafe(method(drawInteriorWithFrame:inView:))]
        fn draw_interior(&self, frame: NSRect, view: &NSView) {
            let antialiased = crate::view::superview(view).is_some_and(|pad| {
                pad.downcast_ref::<InputPad>()
                    .is_some_and(|pad| pad.ivars().cx.antialiased())
            });
            draw_glyphs(antialiased, current_context().as_deref(), || {
                // SAFETY: NSCell's own drawing, in the view it is given.
                unsafe { msg_send![super(self), drawInteriorWithFrame: frame, inView: view] }
            });
        }
    }
);

define_class!(
    /// A multiline input's placeholder: a label drawn by a
    /// [`PlaceholderCell`] (a plain label draws in a subview of AppKit's,
    /// out of reach of a cell).
    #[unsafe(super(NSTextField, NSControl, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NshInputPlaceholder"]
    struct PlaceholderLabel;

    unsafe impl NSObjectProtocol for PlaceholderLabel {}

    impl PlaceholderLabel {
        #[unsafe(method(cellClass))]
        fn cell_class() -> &'static AnyClass {
            PlaceholderCell::class()
        }
    }
);

/// Runs `draw`, which draws an input's glyphs into `context`, with the
/// context's font smoothing off when `antialiased` (`fontSmoothing:
/// "antialiased"`), as `Text` draws them (`crate::text`'s `draw_glyphs`).
/// AppKit otherwise draws text with the smoothing that darkens its stems.
fn draw_glyphs(antialiased: bool, context: Option<&CGContext>, draw: impl FnOnce()) {
    let context = context.filter(|_| antialiased);
    if context.is_some() {
        CGContext::save_g_state(context);
        CGContext::set_should_smooth_fonts(context, false);
    }
    draw();
    if context.is_some() {
        CGContext::restore_g_state(context);
    }
}

/// The context AppKit draws a view or cell in.
fn current_context() -> Option<Retained<CGContext>> {
    NSGraphicsContext::currentContext().map(|context| context.CGContext())
}

impl InputState {
    fn clear_undo(&self, editor: &Editor) {
        let fallback = self.undo_manager.borrow().clone();
        let fallback_storage = self.field_undo_storage.borrow().clone();
        if let Some(manager) = editor.clear_undo(fallback.as_ref(), fallback_storage.as_ref()) {
            *self.undo_manager.borrow_mut() = Some(manager);
        }
    }

    fn remember_undo_manager(&self) {
        let editor = self.editor.borrow();
        match &*editor {
            Editor::Area { view, .. } => {
                if let Some(manager) = view.undoManager() {
                    *self.undo_manager.borrow_mut() = Some(manager);
                }
            }
            Editor::Line { field, .. } => {
                if let Some(view) = field
                    .currentEditor()
                    .and_then(|e| e.downcast::<NSTextView>().ok())
                {
                    if let Some(manager) = view.undoManager() {
                        *self.undo_manager.borrow_mut() = Some(manager);
                    }
                    // SAFETY: `textStorage` is an assign property retained immediately here.
                    if let Some(storage) = unsafe { view.textStorage() } {
                        *self.field_undo_storage.borrow_mut() = Some(storage);
                    }
                }
            }
        }
    }

    /// Draws the text and placeholder again, in the font smoothing just
    /// configured ([`Ctx::antialiased`]): AppKit redraws text when what it
    /// lays out changes, which the smoothing is not part of.
    fn redraw_glyphs(&self) {
        match &*self.editor.borrow() {
            Editor::Line { field, .. } => {
                NSView::setNeedsDisplay(field, true);
                if let Some(editor) = field.currentEditor() {
                    editor.setNeedsDisplay(true);
                }
            }
            Editor::Area { view, .. } => {
                // The fragments' views, which the text view's display
                // leaves as they are.
                if let Some(manager) = view.textLayoutManager()
                    && let Some(content) = manager.textContentManager()
                {
                    manager.invalidateRenderingAttributesForTextRange(&content.documentRange());
                }
                NSView::setNeedsDisplay(&self.placeholder, true);
            }
        }
    }

    fn update_placeholder(&self) {
        let editor = self.editor.borrow();
        let shown = matches!(&*editor, Editor::Area { .. })
            && !self.config.borrow().placeholder.is_empty()
            && editor.is_empty();
        self.placeholder.setHidden(!shown);
    }

    /// Reapplies text styling deferred while an IME composition was active.
    fn flush_pending_style(&self) {
        let config = self.config.borrow().clone();
        let editor = self.editor.borrow().clone();
        let font = crate::text::ns_font(&config.style);
        let color = self.text_color();
        let align = alignment(config.align);
        let direction = if config.rtl {
            NSWritingDirection::RightToLeft
        } else {
            NSWritingDirection::Natural
        };
        match &editor {
            Editor::Line { field, .. } => {
                field.setTextColor(Some(&color));
                match field.currentEditor() {
                    Some(ed) => ed.setTextColor(Some(&color)),
                    None => {
                        apply_field_text(field, &color, input_kern(&config.style), config.locale)
                    }
                }
                editor.apply_spacing(input_kern(&config.style), &color, config.locale);
            }
            Editor::Area {
                view: text,
                storage,
                ..
            } => {
                let line =
                    LineBox::new(config.style.line_height.0 as CGFloat, natural_height(&font));
                let style = paragraph(line, align, direction);
                if self.undo_manager.borrow().is_some()
                    && text.defaultParagraphStyle().as_deref() != Some(&*style)
                {
                    storage.setDelegate(Some(ProtocolObject::from_ref(&*self.delegate)));
                }
                if text.font().as_deref() != Some(&*font) {
                    text.setFont(Some(&font));
                }
                if text.textColor().as_deref() != Some(&*color) {
                    text.setTextColor(Some(&color));
                }
                if text.alignment() != align {
                    text.setAlignment(align);
                }
                if text.baseWritingDirection() != direction {
                    text.setBaseWritingDirection(direction);
                }
                let paragraph_applied = apply_paragraph(text, storage, &style);
                apply_kern(text, Some(storage), input_kern(&config.style));
                let locale_applied = apply_text_locale(text, Some(storage), config.locale);
                self.pending_locale.set(!locale_applied);
                if !paragraph_applied {
                    self.pending_style.set(true);
                }
                if (text.textContainerInset().height - line.inset).abs() > 1e-6 {
                    text.setTextContainerInset(CGSize::new(0.0, line.inset));
                }
                if editor.focused() {
                    let _ = self.style_editor();
                    reveal_caret_later(text);
                }
            }
        }
    }

    /// Applies a deferred field placeholder update once the editor is no
    /// longer composing and has no visible text (so `setPlaceholderAttributedString`
    /// never interrupts an active edit or commits IME marked text).
    fn flush_pending_placeholder_if_empty(&self) {
        if !self.pending_placeholder.get() {
            return;
        }
        let Editor::Line { field, .. } = &*self.editor.borrow() else {
            self.pending_placeholder.set(false);
            return;
        };
        let empty = field
            .currentEditor()
            .is_none_or(|e| e.string().length() == 0);
        if !empty {
            return;
        }
        self.pending_placeholder.set(false);
        let config = self.config.borrow();
        let font = crate::text::ns_font(&config.style);
        let align = alignment(config.align);
        let hint = placeholder(&config, &font, align);
        drop(config);
        self.restyling.set(true);
        field.setPlaceholderAttributedString(Some(&hint));
        self.restyling.set(false);
    }

    /// Sets the text without reporting it, keeping the caret where it was
    /// (at the end if it was there).
    fn replace_text(&self, text: &str) {
        *self.known.borrow_mut() = text.to_owned();
        let editor = self.editor.borrow().clone();
        let old_len = editor.ns_text().length() as u32;
        let caret = editor.selection().map(|(_, end)| end);
        self.applying.set(true);
        self.clear_undo(&editor);
        editor.set_text(text);
        // A new string loses the attributes its editor drew with.
        let config = self.config.borrow();
        let spacing = input_kern(&config.style);
        let locale = config.locale;
        drop(config);
        let color = self.text_color();
        editor.apply_spacing(spacing, &color, locale);
        let len = utf16_len(text) as u32;
        let moved = |caret: u32| {
            if caret >= old_len {
                len
            } else {
                caret.min(len)
            }
        };
        if let Some(caret) = caret {
            editor.select(moved(caret), moved(caret));
        } else {
            // The selections kept for a field that is not edited. The one it
            // had becomes a caret, as above: its range is another text now.
            // The app's own stays, except a caret at the end.
            if let Some((_, end)) = self.left_selection.get() {
                self.left_selection.set(Some((moved(end), moved(end))));
            }
            if self.pending_selection.get() == Some((old_len, old_len)) {
                self.pending_selection.set(Some((len, len)));
            }
        }
        self.applying.set(false);
        self.flush_pending_placeholder_if_empty();
        self.update_placeholder();
        self.cx.selection_changed();
        self.cx.caret_later();
    }

    /// JS's text, unless the user typed since JS saw `count`.
    fn apply_value(&self, text: &str, count: u32) {
        if count < self.count.get() || self.editor.borrow().text() == text {
            return;
        }
        self.replace_text(text);
    }

    /// The text color: an animated one over the config's.
    fn text_color(&self) -> Retained<NSColor> {
        ns_color(
            self.anim_color
                .get()
                .unwrap_or(self.config.borrow().style.color),
        )
    }

    /// The window shares its field editor, including its clip view's scroll
    /// origin. Restore the idle cell's text origin on focus, after any
    /// pending selection, unless that would hide a visible caret. Do not
    /// reset scrolling while the user edits.
    fn align_editor(&self, view: &NSTextView) {
        let editor = self.editor.borrow();
        let Editor::Line { field, .. } = &*editor else {
            return;
        };
        if !matches!(
            view.alignment(),
            NSTextAlignment::Left | NSTextAlignment::Natural | NSTextAlignment::Justified
        ) {
            return;
        }
        // SAFETY: AppKit's getter on the main thread.
        let Some(clip) = (unsafe { view.superview() }) else {
            return;
        };
        let rest = clip.frame().origin.x + view.frame().origin.x + view.textContainerOrigin().x;
        let bounds = clip.bounds();
        let from = bounds.origin.x;
        if (rest - from).abs() <= 0.25 {
            return;
        }
        // AppKit selects all on focus: show the start of that selection.
        // Only a pending caret or partial selection needs a layout query.
        let selection = view.selectedRange();
        let selects_all = selection.location == 0 && selection.length == view.string().length();
        if !selects_all && let Some(caret) = Editor::caret(view, field, false) {
            // AppKit's clip extends slightly past the borderless field.
            // Use its viewport rather than the field's narrower bounds.
            let viewport = field.convertRect_fromView(bounds, Some(&clip));
            let shown = |x: f64| {
                (viewport.origin.x..=viewport.origin.x + viewport.size.width - 1.0).contains(&x)
            };
            let x = f64::from(caret.origin.x.0);
            if shown(x) && !shown(x + from - rest) {
                return;
            }
        }
        // SAFETY: the field editor is hosted in AppKit's clip view.
        let _: () = unsafe { msg_send![&clip, scrollToPoint: NSPoint::new(rest, bounds.origin.y)] };
    }

    /// Caret and selection colors of the view that edits now (the window's
    /// field editor is shared, so a field sets them when it takes the
    /// focus).
    fn style_editor(&self) -> Option<Retained<NSTextView>> {
        let editor = self.editor.borrow().editing()?;
        let view = editor.downcast::<NSTextView>().ok()?;
        let config = self.config.borrow();
        let caret = if config.caret_hidden {
            NSColor::clearColor()
        } else {
            config
                .caret_color
                .map_or_else(|| self.text_color(), ns_color)
        };
        view.setInsertionPointColor(Some(&caret));
        let selection =
            config
                .selection_color
                .map_or_else(NSColor::selectedTextBackgroundColor, |c| {
                    ns_color(nsh_core::selection::highlight_color(
                        c,
                        nsh_core::geometry::percentage(0.3),
                    ))
                });
        // SAFETY: an immutable AppKit attribute key with a color value.
        let key = unsafe { objc2_app_kit::NSBackgroundColorAttributeName };
        let attributes =
            NSDictionary::from_slices(&[key], &[AsRef::<AnyObject>::as_ref(&*selection)]);
        // SAFETY: valid text attributes.
        unsafe { view.setSelectedTextAttributes(&attributes) };
        // SAFETY: the field editor's own text storage (an assign property),
        // used only during this call.
        let storage = unsafe { view.textStorage() };
        apply_kern(&view, storage.as_deref(), input_kern(&config.style));
        apply_text_locale(&view, storage.as_deref(), config.locale);
        // Restyling the storage drops its layout. Without laying it out here,
        // the focusing click on a centered or right-aligned line lands at its
        // start and selects from there on release. A multiline input's
        // TextKit 2 view must not be asked for its `layoutManager`.
        if let Editor::Line { .. } = &*self.editor.borrow() {
            // SAFETY: the field editor's layout objects, on the main thread.
            unsafe {
                if let (Some(layout), Some(container)) =
                    (view.layoutManager(), view.textContainer())
                {
                    layout.ensureLayoutForTextContainer(&container);
                }
            }
        }
        Some(view)
    }

    /// Focuses the input's editor with the caret at the end (unless a
    /// selection is pending, passed in (`keep`) or made by `selectTextOnFocus`),
    /// holding `changing` across AppKit's responder swap so queued edits wait
    /// until the caret is placed.
    fn focus_editor(&self, surface: Option<&Rc<Surface>>, keep: bool) {
        let editor = self.editor.borrow().clone();
        let responder = editor.responder();
        if responder.window().is_none()
            || self.cx.get().is_none_or(|(_, view, _)| !view.can_reach())
            || surface
                .is_some_and(|surface| !crate::navigation::in_focus_scope(surface, &responder))
        {
            return;
        }
        let keep = keep
            || self.pending_selection.get().is_some()
            || self.config.borrow().select_text_on_focus;
        if let Some(surface) = surface {
            enter_changing(surface);
        }
        if !self.focused.get()
            && self.config.borrow().caret_hidden
            && let Some((surface, _, _)) = self.cx.get()
        {
            // The user goes on in an Editor or a RichEditor: Copy and Select
            // All are about its text, not one selected before around it
            // ([`selects_around`]).
            crate::text::clear(&surface);
        }
        let editor = self.editor.borrow().clone();
        editor.focus(keep);
        if let Some(surface) = surface {
            leave_changing(surface);
            if !is_changing(surface) {
                flush_pending(surface);
                maybe_disarm(surface);
            }
        }
    }

    /// Runs the editor's `mouseDown:` (`f`, AppKit's modal tracking of the
    /// press) for `event`. Reports the press to the surface for `:active`
    /// feedback around hosted editors, and applies `selectTextOnFocus` once
    /// tracking ends: a plain click that focused the input selects its text;
    /// a drag, a double click or a Shift-click keeps what the user selected.
    fn track_press<R>(&self, event: &NSEvent, f: impl FnOnce() -> R) -> R {
        if self.pressing.replace(true) {
            // An editor passing the press on brings it back here.
            return f();
        }
        let context = self.cx.get();
        let focusing = !self.focused.get() || self.focus_click.replace(false);
        let select_all = focusing
            && self.config.borrow().select_text_on_focus
            && event.clickCount() == 1
            && !event
                .modifierFlags()
                .intersects(NSEventModifierFlags::Shift | NSEventModifierFlags::Control);
        if let Some((surface, view, _)) = &context {
            crate::input::hosted_press_began(surface, view, event);
        }
        let out = f();
        self.pressing.set(false);
        self.focus_click.set(false);
        if let Some((surface, view, _)) = &context {
            let up = NSApplication::sharedApplication(surface.mtm).currentEvent();
            crate::input::hosted_press_ended(surface, view, up.as_deref());
        }
        if select_all {
            let editor = self.editor.borrow().clone();
            if editor.selection().is_some_and(|(start, end)| start == end) {
                editor.select(0, u32::MAX);
            }
        }
        out
    }
}

/// Sets up an input view.
pub(crate) fn create(surface: &Rc<Surface>, view: &NshView) {
    warm_later(surface);
    let mtm = surface.mtm;
    let input = Rc::new_cyclic(|weak| {
        let cx = Ctx {
            surface: Rc::downgrade(surface),
            view: objc2::rc::Weak::new(view.ns()),
            input: weak.clone(),
        };
        let delegate = InputDelegate::alloc(mtm).set_ivars(cx.clone());
        // SAFETY: NSObject's initializer.
        let delegate: Retained<InputDelegate> = unsafe { msg_send![super(delegate), init] };
        // SAFETY: NSTextField's label constructor, on a subclass of it.
        let placeholder: Retained<NSTextField> =
            unsafe { msg_send![PlaceholderLabel::class(), labelWithString: &*NSString::new()] };
        placeholder.setHidden(true);
        placeholder.setSelectable(false);
        if let Some(cell) = placeholder.cell() {
            cell.setWraps(true);
            cell.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        }
        InputState {
            editor: RefCell::new(new_editor(mtm, &cx, &delegate, false, false)),
            undo_manager: RefCell::new(None),
            field_undo_storage: RefCell::new(None),
            delegate,
            pad: InputPad::create(mtm, view, cx.clone()),
            placeholder,
            config: RefCell::new(InputConfig::default()),
            configured: Cell::new(false),
            focus_pending: Cell::new(false),
            content: Cell::new(None),
            lift: RefCell::new(None),
            clips: RefCell::new(Vec::new()),
            count: Cell::new(0),
            applying: Cell::new(false),
            clipping: Cell::new(false),
            marking: Cell::new(false),
            focused: Cell::new(false),
            selection: Cell::new((0, 0)),
            caret: Cell::new(Bounds::default()),
            caret_queued: Cell::new(false),
            pending_selection: Cell::new(None),
            left_selection: Cell::new(None),
            pressing: Cell::new(false),
            focus_click: Cell::new(false),
            known: RefCell::new(String::new()),
            composition: RefCell::new(None),
            #[cfg(feature = "terminal")]
            terminal_original: RefCell::new(None),
            pending_value: RefCell::new(None),
            pending_locale: Cell::new(false),
            pending_style: Cell::new(false),
            pending_placeholder: Cell::new(false),
            editing: Cell::new(false),
            insertion_scroll: Cell::new(InsertionScroll::Native),
            focusing: Cell::new(false),
            restyling: Cell::new(false),
            rehosting: Cell::new(false),
            key_mods: Cell::new(NSEventModifierFlags::empty()),
            anim_color: Cell::new(None),
            cx,
        }
    });
    view.state_mut().input = Some(input);
}

// A zero-delta begin has no direction. The first move owns the gesture
// through pauses and the momentum following Ended.
fn route_wheel(
    owner: &Cell<Option<crate::input::WheelTarget>>,
    text: &NSTextView,
    surface: &Surface,
    event: &NSEvent,
) -> (crate::input::WheelTarget, bool) {
    use crate::input::{self, WheelTarget};
    let phase = event.phase();
    let momentum = event.momentumPhase();
    let discrete = phase.is_empty() && momentum.is_empty();
    if discrete || phase.intersects(NSEventPhase::MayBegin | NSEventPhase::Began) {
        owner.set(None);
    }
    if momentum.intersects(NSEventPhase::Ended | NSEventPhase::Cancelled)
        || phase.contains(NSEventPhase::Cancelled)
    {
        return (owner.take().unwrap_or(WheelTarget::Text), false);
    }
    if let Some(target) = owner.get() {
        return (target, false);
    }
    let dx = event.scrollingDeltaX();
    let dy = event.scrollingDeltaY();
    if dx.abs() < 0.01 && dy.abs() < 0.01 {
        return (WheelTarget::Text, false);
    }
    let target = if input::scrolling(surface, &input::event_root(surface), event) {
        WheelTarget::Surface
    } else {
        let can_scroll = text_scrolls(text, dy);
        if can_scroll && dy.abs() >= dx.abs() {
            WheelTarget::Text
        } else {
            input::text_wheel_target(surface, event, can_scroll)
        }
    };
    if !discrete {
        owner.set(Some(target));
    }
    (target, true)
}

/// AppKit can hit-test repeatedly without delivering the event.
pub(crate) fn passes_wheel(surface: &Rc<Surface>, native: &NSView, event: &NSEvent) -> bool {
    if native.downcast_ref::<InputPad>().is_none() {
        return false;
    }
    let multiline = native
        .subviews()
        .lastObject()
        .is_some_and(|v| v.downcast_ref::<AreaScrollView>().is_some());
    !multiline
        || native
            .window()
            .and_then(|w| crate::window::root_in(surface, &w))
            .is_some_and(|root| crate::input::scrolling(surface, &root, event))
}

/// How far `text` can still move inside its scroll view: `(above, below)`
/// in points (positive towards the start / end). Uses the clip view's
/// bounds origin as the offset from the top (same as `scroll_to` /
/// `report_scroll`). Document height is the laid-out text height, not
/// the minSize-stretched frame, so an empty tall field does not look like
/// it overflows.
fn text_scroll_room(text: &NSTextView) -> Option<(CGFloat, CGFloat)> {
    let scroller = text.enclosingScrollView()?;
    // SAFETY: a scroll view's clip view (an `NSView`), always present.
    let clip: Retained<NSView> = unsafe { msg_send![&scroller, contentView] };
    let bounds = clip.bounds();
    let max_y = (text_layout_height(text) - bounds.size.height).max(0.0);
    let above = bounds.origin.y.max(0.0);
    let below = (max_y - above).max(0.0);
    Some((above, below))
}

/// Laid-out height of `text`'s content. TextKit 2 reports its usage
/// bounds, estimates included; they are already kept for the viewport and
/// are not worth forcing a whole document's layout for a wheel decision.
/// Never ask a TextKit 2 view for `layoutManager`: AppKit answers by
/// silently switching it to TextKit 1. Only a view already without a
/// TextKit 2 manager takes the TextKit 1 query.
fn text_layout_height(text: &NSTextView) -> CGFloat {
    // SAFETY: TextKit 2's manager and usage bounds, when the view uses it
    // (nil otherwise), on the main thread.
    let manager2: Option<Retained<AnyObject>> = unsafe { msg_send![text, textLayoutManager] };
    if let Some(manager) = manager2 {
        // SAFETY: the manager's own usage bounds.
        let used: NSRect = unsafe { msg_send![&manager, usageBoundsForTextContainer] };
        let inset = text.textContainerInset().height;
        return used.size.height + inset * 2.0;
    }
    // SAFETY: TextKit 1 objects when the view has them; reaching them here
    // cannot downgrade the view, which already has no TextKit 2 manager.
    unsafe {
        let manager: Option<Retained<AnyObject>> = msg_send![text, layoutManager];
        let container: Option<Retained<AnyObject>> = msg_send![text, textContainer];
        if let (Some(manager), Some(container)) = (manager, container) {
            let _: () = msg_send![&manager, ensureLayoutForTextContainer: &*container];
            let used: NSRect = msg_send![&manager, usedRectForTextContainer: &*container];
            let inset = text.textContainerInset().height;
            return used.size.height + inset * 2.0;
        }
    }
    text.frame().size.height
}

fn text_scrolls(text: &NSTextView, dy: CGFloat) -> bool {
    if dy.abs() < 0.01 {
        return false;
    }
    text_scroll_room(text)
        .is_some_and(|(above, below)| if dy > 0.0 { above > 0.5 } else { below > 0.5 })
}

/// A new editor, hooked to `delegate`.
fn new_editor(
    mtm: MainThreadMarker,
    cx: &Ctx,
    delegate: &InputDelegate,
    multiline: bool,
    secure: bool,
) -> Editor {
    if multiline {
        let this = AreaScrollView::alloc(mtm).set_ivars(AreaScrollState {
            surface: cx.surface.clone(),
            owner: Cell::new(None),
        });
        // SAFETY: NSScrollView's designated initializer on the main thread.
        let scroller: Retained<AreaScrollView> =
            unsafe { msg_send![super(this), initWithFrame: ns_rect(0.0, 0.0, 100.0, 40.0)] };
        let scroller = scroller.into_super();
        scroller.setBorderType(NSBorderType::NoBorder);
        scroller.setDrawsBackground(false);
        scroller.setHasVerticalScroller(true);
        scroller.setHasHorizontalScroller(false);
        scroller.setAutohidesScrollers(true);
        let size = scroller.contentSize();
        let cell = OnceCell::new();
        let _ = cell.set(cx.clone());
        let this = TextArea::alloc(mtm).set_ivars(cell);
        // SAFETY: NSTextView's initializer (it makes its own text system).
        let area: Retained<TextArea> = unsafe {
            msg_send![super(this), initWithFrame: ns_rect(0.0, 0.0, size.width as f32, size.height as f32)]
        };
        // SAFETY: the class is a subclass of NSTextView.
        let view: Retained<NSTextView> = unsafe { Retained::cast_unchecked(area) };
        // SAFETY: initWithFrame creates a text system; retaining its storage
        // here keeps the target alive through undo cleanup.
        let storage = unsafe { view.textStorage() }
            .expect("NSTextView's frame initializer creates a text storage");
        view.setMinSize(CGSize::new(0.0, size.height));
        view.setMaxSize(CGSize::new(CGFloat::MAX, CGFloat::MAX));
        view.setVerticallyResizable(true);
        view.setHorizontallyResizable(false);
        view.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);
        view.setDrawsBackground(false);
        view.setRichText(false);
        view.setImportsGraphics(false);
        view.setAllowsUndo(true);
        observe_undo();
        view.setTextContainerInset(CGSize::new(0.0, 0.0));
        // SAFETY: the text view's own container.
        if let Some(container) = unsafe { view.textContainer() } {
            container.setLineFragmentPadding(0.0);
            container.setWidthTracksTextView(true);
            container.setContainerSize(CGSize::new(size.width, CGFloat::MAX));
        }
        view.setDelegate(Some(ProtocolObject::from_ref(delegate)));
        // Its paragraphs are drawn by [`TextFragment`]s.
        if let Some(manager) = view.textLayoutManager() {
            manager.setDelegate(Some(ProtocolObject::from_ref(delegate)));
        }
        scroller.setDocumentView(Some(&view));
        // Scrolling the text moves the caret (`onSelectionChange`).
        // SAFETY: a scroll view's clip view (an `NSView`), always present.
        let clip: Retained<NSView> = unsafe { msg_send![&scroller, contentView] };
        clip.setPostsBoundsChangedNotifications(true);
        // SAFETY: the delegate answers the selector (`clipBoundsChanged:`);
        // a selector-based observer goes away with it.
        unsafe {
            objc2_foundation::NSNotificationCenter::defaultCenter()
                .addObserver_selector_name_object(
                    delegate,
                    sel!(clipBoundsChanged:),
                    Some(objc2_app_kit::NSViewBoundsDidChangeNotification),
                    Some(&clip),
                );
        }
        // A bar of the app's also follows the text's height and the
        // viewport's (`InputConfig::report_scroll`).
        view.setPostsFrameChangedNotifications(true);
        clip.setPostsFrameChangedNotifications(true);
        for object in [&***view as &NSView, &*clip] {
            // SAFETY: the delegate answers the selector (`textFrameChanged:`);
            // a selector-based observer goes away with it.
            unsafe {
                objc2_foundation::NSNotificationCenter::defaultCenter()
                    .addObserver_selector_name_object(
                        delegate,
                        sel!(textFrameChanged:),
                        Some(objc2_app_kit::NSViewFrameDidChangeNotification),
                        Some(object),
                    );
            }
        }
        Editor::Area {
            scroller,
            view,
            storage,
        }
    } else {
        let field = if secure {
            SecureField::create(mtm, cx.clone())
        } else {
            TextField::create(mtm, cx.clone())
        };
        field.setBezeled(false);
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        field.setSelectable(true);
        field.setAllowsEditingTextAttributes(false);
        if let Some(cell) = field.cell() {
            cell.setScrollable(true);
            cell.setWraps(false);
            cell.setAllowsUndo(true);
            // Not single-line mode: it replaces pasted line breaks in a
            // second edit, which `Ctx::should_change` does at once.
            cell.setLineBreakMode(NSLineBreakMode::ByClipping);
        }
        // SAFETY: the delegate lives as long as the input that holds it.
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(delegate))) };
        Editor::Line { field, secure }
    }
}

impl Drop for InputState {
    fn drop(&mut self) {
        let fallback = self.undo_manager.get_mut().clone();
        let fallback_storage = self.field_undo_storage.get_mut().clone();
        self.editor
            .get_mut()
            .clear_undo(fallback.as_ref(), fallback_storage.as_ref());
        // A pad hosted above the transforms around its input would outlive
        // it there.
        if let Some(lift) = self.lift.get_mut().take()
            && let Some(host) = lift.host.load()
            && let Some(host) = NshView::from_ns(&host)
            && !host.forget_native(&self.pad)
        {
            // This drop runs inside a state update; the host's own state is
            // in use, so its tracked entry is removed at the next sync.
            FORGOTTEN.with(|q| {
                q.borrow_mut().push((host, Retained::from(&*self.pad)));
            });
        }
        self.pad.removeFromSuperview();
    }
}

thread_local! {
    /// Pads dropped while their host's state was in use ([`InputState`]'s
    /// drop): their tracked entries are removed at the next [`sync`].
    static FORGOTTEN: RefCell<Vec<(NshView, Retained<NSView>)>> = const { RefCell::new(Vec::new()) };
}

/// Warms AppKit's text system once per process, a while after `surface`
/// mounted its first input and when it does not animate
/// ([`crate::surface::when_idle`]): the first `NSTextView` (and
/// `NSScrollView`) of a process sets up TextKit (its classes, the system
/// font's cascade, the layout machinery), about 10 ms of the main thread
/// that would otherwise hold the frame that mounts the first multi-line
/// input, or the one that focuses the first field (its field editor).
/// TextKit stays loaded once set up (about 1.2 MB of footprint and 8 MB of
/// RSS at rest, with the system's text input UI it brings), so an app that
/// never shows an input does not pay for it. Process-wide, as what it
/// warms is.
pub(crate) fn warm_later(surface: &Surface) {
    thread_local! {
        static SCHEDULED: Cell<bool> = const { Cell::new(false) };
    }
    if !SCHEDULED.replace(true) {
        crate::surface::when_idle(surface, warm_text);
    }
}

fn warm_text() {
    let mtm = MainThreadMarker::new().expect("main queue");
    let scroller =
        NSScrollView::initWithFrame(NSScrollView::alloc(mtm), ns_rect(0.0, 0.0, 100.0, 40.0));
    scroller.setHasVerticalScroller(true);
    let text = NSTextView::initWithFrame(NSTextView::alloc(mtm), ns_rect(0.0, 0.0, 100.0, 40.0));
    text.setRichText(false);
    text.setAllowsUndo(true);
    text.setFont(Some(&objc2_app_kit::NSFont::systemFontOfSize(13.0)));
    text.setString(&NSString::from_str("Aa"));
    scroller.setDocumentView(Some(&text));
    // SAFETY: NSTextView's TextKit 2 objects and their methods, when it has
    // them (nil otherwise).
    unsafe {
        let manager: Option<Retained<AnyObject>> = msg_send![&text, textLayoutManager];
        if let Some(manager) = manager {
            let content: Option<Retained<AnyObject>> = msg_send![&manager, textContentManager];
            if let Some(content) = content {
                let all: Option<Retained<AnyObject>> = msg_send![&content, documentRange];
                if let Some(all) = all {
                    let _: () = msg_send![&manager, ensureLayoutForRange: &*all];
                }
            }
        }
    }
}

/// `Input`.
pub(crate) fn config(surface: &Rc<Surface>, view: &NshView, config: &InputConfig) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    let old = input.config.borrow().clone();
    let became_readonly = old.editable && !config.editable;
    let became_editable = !old.editable && config.editable;
    let smoothing = old.style.font_smoothing != config.style.font_smoothing;
    let swap = match &*input.editor.borrow() {
        Editor::Line { secure, .. } => config.multiline || *secure != config.secure,
        Editor::Area { .. } => !config.multiline,
    };
    if swap {
        let old = input.editor.borrow().clone();
        let text = old.text();
        input.clear_undo(&old);
        let focused = input.focused.get();
        if focused {
            input.cx.unfocus();
        }
        old.host().removeFromSuperview();
        if let Editor::Area { .. } = old {
            input.placeholder.removeFromSuperview();
        }
        let editor = new_editor(
            surface.mtm,
            &input.cx,
            &input.delegate,
            config.multiline,
            config.secure,
        );
        *input.editor.borrow_mut() = editor.clone();
        input.replace_text(&text);
        *input.config.borrow_mut() = config.clone();
        place(view, &input);
        if focused {
            input.focus_editor(Some(surface), false);
        }
    }

    let editor = input.editor.borrow().clone();
    let font = crate::text::ns_font(&config.style);
    let color = ns_color(input.anim_color.get().unwrap_or(config.style.color));
    let align = alignment(config.align);
    let direction = if config.rtl {
        NSWritingDirection::RightToLeft
    } else {
        NSWritingDirection::Natural
    };
    match &editor {
        Editor::Line { field, .. } => {
            let editing = field.currentEditor().is_some();
            let composing = editor.marked_text().is_some();
            input.restyling.set(true);
            field.setFont(Some(&font));
            field.setTextColor(Some(&color));
            field.setAlignment(align);
            field.setBaseWritingDirection(direction);
            field.setEditable(config.editable);
            field.setSelectable(true);
            // Setting a placeholder on a field being edited ends editing and
            // starts it again (#3028), which commits active IME marked text in
            // `textShouldEndEditing:`. Defer while composing; the placeholder is
            // hidden while text is being composed anyway.
            let hint = placeholder(config, &font, align);
            if field
                .placeholderAttributedString()
                .is_none_or(|old| !old.isEqualToAttributedString(&hint))
            {
                if composing {
                    input.pending_placeholder.set(true);
                } else {
                    input.pending_placeholder.set(false);
                    field.setPlaceholderAttributedString(Some(&hint));
                }
            } else {
                input.pending_placeholder.set(false);
            }
            input.restyling.set(false);
            if editing && field.currentEditor().is_none() {
                // Editing did not start again: the focus left after all.
                input.cx.focus_changed(false);
            }
            if let Some(editor) = field.currentEditor() {
                editor.setFont(Some(&font));
                editor.setTextColor(Some(&color));
                editor.setAlignment(align);
                editor.setEditable(config.editable);
                editor.setSelectable(true);
                if let Some(view) = editor.downcast_ref::<NSTextView>() {
                    // SAFETY: the field editor's own text storage (an assign
                    // property), used only during this call.
                    let storage = unsafe { view.textStorage() };
                    apply_kern(view, storage.as_deref(), input_kern(&config.style));
                    let applied = apply_text_locale(view, storage.as_deref(), config.locale);
                    input.pending_locale.set(!applied);
                }
            } else {
                input.pending_locale.set(false);
            }
            apply_field_text(field, &color, input_kern(&config.style), config.locale);
        }
        Editor::Area {
            scroller,
            view: text,
            storage,
        } => {
            let initial = swap || !input.configured.get();
            let composing = text.hasMarkedText() && !became_readonly;
            let line = LineBox::new(config.style.line_height.0 as CGFloat, natural_height(&font));
            let style = paragraph(line, align, direction);
            if initial || old.scrollbar_visible != config.scrollbar_visible {
                // A built-in bar of the app's takes the indicator's place; the
                // text still scrolls with the wheel, the keys and the caret.
                scroller.setHasVerticalScroller(config.scrollbar_visible);
            }
            if initial || old.editable != config.editable {
                text.setEditable(config.editable);
            }
            if initial {
                text.setSelectable(true);
            }
            // Never in a password shown as plain text.
            let old_correct = old.auto_correct && !old.visible_password();
            let correct = config.auto_correct && !config.visible_password();
            if initial || old_correct != correct {
                text.setContinuousSpellCheckingEnabled(correct);
                text.setAutomaticSpellingCorrectionEnabled(correct);
                // Smart quotes, dashes and text replacement are the system's
                // corrections too: off with `autoCorrect`, else the user's
                // settings (Keyboard › Text Input), so typed code stays as typed.
                text.setAutomaticQuoteSubstitutionEnabled(
                    correct && NSSpellChecker::isAutomaticQuoteSubstitutionEnabled(),
                );
                text.setAutomaticDashSubstitutionEnabled(
                    correct && NSSpellChecker::isAutomaticDashSubstitutionEnabled(),
                );
                text.setAutomaticTextReplacementEnabled(
                    correct && NSSpellChecker::isAutomaticTextReplacementEnabled(),
                );
            }
            let font_changed = initial || text.font().as_deref() != Some(&*font);
            let color_changed = initial || text.textColor().as_deref() != Some(&*color);
            let align_changed = initial || old.align != config.align;
            let direction_changed = initial || old.rtl != config.rtl;
            let paragraph_changed = initial
                || font_changed
                || align_changed
                || direction_changed
                || old.style.line_height != config.style.line_height
                || text.defaultParagraphStyle().as_deref() != Some(&*style);
            let kern_changed = initial || input_kern(&old.style) != input_kern(&config.style);
            let locale_changed = initial || old.locale != config.locale;
            let inset_changed =
                initial || (text.textContainerInset().height - line.inset).abs() > 1e-6;
            let text_style_changed = font_changed
                || color_changed
                || align_changed
                || direction_changed
                || paragraph_changed
                || kern_changed
                || locale_changed
                || inset_changed;
            if composing {
                if text_style_changed {
                    input.pending_style.set(true);
                }
            } else {
                // Ordinary typing needs no storage delegate until an undo record
                // can contain a paragraph style older than the current one.
                if paragraph_changed
                    && input.undo_manager.borrow().is_some()
                    && text.defaultParagraphStyle().as_deref() != Some(&*style)
                {
                    storage.setDelegate(Some(ProtocolObject::from_ref(&*input.delegate)));
                }
                if font_changed {
                    text.setFont(Some(&font));
                }
                if color_changed {
                    text.setTextColor(Some(&color));
                }
                if align_changed {
                    text.setAlignment(align);
                }
                if direction_changed {
                    text.setBaseWritingDirection(direction);
                }
                if paragraph_changed {
                    let applied = apply_paragraph(text, storage, &style);
                    if !applied {
                        input.pending_style.set(true);
                    }
                }
                if kern_changed {
                    apply_kern(text, Some(storage), input_kern(&config.style));
                }
                if locale_changed {
                    let applied = apply_text_locale(text, Some(storage), config.locale);
                    input.pending_locale.set(!applied);
                }
                if inset_changed {
                    // The space above the first line and below the last.
                    text.setTextContainerInset(CGSize::new(0.0, line.inset));
                }
            }
            let placeholder_changed = initial
                || old.placeholder != config.placeholder
                || old.placeholder_color != config.placeholder_color
                || (config.placeholder_color.is_none() && old.style.color != config.style.color)
                || font_changed
                || align_changed
                || direction_changed
                || kern_changed
                || locale_changed;
            if placeholder_changed {
                let label = &input.placeholder;
                let placeholder_color = placeholder_color(config);
                label.setFont(Some(&font));
                label.setTextColor(Some(&placeholder_color));
                label.setAlignment(align);
                label.setBaseWritingDirection(direction);
                let hint = attributed_text(
                    &NSString::from_str(&config.placeholder),
                    &font,
                    &placeholder_color,
                    input_kern(&config.style),
                    config.locale,
                );
                if initial
                    || !label
                        .attributedStringValue()
                        .isEqualToAttributedString(&hint)
                {
                    label.setAttributedStringValue(&hint);
                }
            }
        }
    }
    *input.config.borrow_mut() = config.clone();
    if became_readonly && input.focused.get() {
        surface
            .focus_generation
            .set(surface.focus_generation.get().wrapping_add(1));
        #[cfg(feature = "terminal")]
        terminal_cancel_input(&input);
        if let Some(text) = editor
            .editing()
            .and_then(|text| text.downcast::<NSTextView>().ok())
            && text.hasMarkedText()
        {
            text.unmarkText();
        }
        input.editing.set(false);
        input.cx.compose(&input, None);
    }
    if became_editable && input.focused.get() {
        surface
            .focus_generation
            .set(surface.focus_generation.get().wrapping_add(1));
    }
    if smoothing {
        input.redraw_glyphs();
    }
    if editor.focused() {
        match &editor {
            Editor::Area { view, .. } => {
                let initial = swap || !input.configured.get();
                let chrome_changed = initial
                    || old.caret_hidden != config.caret_hidden
                    || old.caret_color != config.caret_color
                    || old.selection_color != config.selection_color
                    || old.style.color != config.style.color
                    || input_kern(&old.style) != input_kern(&config.style)
                    || old.locale != config.locale;
                let metrics_changed = initial
                    || old.style != config.style
                    || old.align != config.align
                    || old.rtl != config.rtl;
                if view.hasMarkedText() && !became_readonly {
                    if chrome_changed || metrics_changed {
                        input.pending_style.set(true);
                    }
                } else {
                    if chrome_changed {
                        let _ = input.style_editor();
                    }
                    // A new font or paragraph style lays the text out again from
                    // estimates: keep the line being edited in view.
                    if metrics_changed {
                        reveal_caret_later(view);
                    }
                }
            }
            Editor::Line { .. } => {
                let _ = input.style_editor();
            }
        }
    }
    input.update_placeholder();
    let first = !input.configured.replace(true);
    if first && config.auto_focus {
        auto_focus(surface, &input);
    }
    place(view, &input);
    report_scroll(surface, view, &input);
    if became_editable && input.focused.get() {
        flush_pending(surface);
    }
}

/// Whether `view`'s input is multiline (false for a view with none).
pub(crate) fn multiline(view: &NshView) -> bool {
    view.state()
        .input
        .as_ref()
        .is_some_and(|input| input.config.borrow().multiline)
}

/// Clears text undo records before a deleted input's editor can be released.
pub(crate) fn deleted(view: &NshView) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    let editor = input.editor.borrow().clone();
    input.clear_undo(&editor);
}

/// A multiline input's text bounces at its ends only while it is taller than
/// its viewport. AppKit's vertical scroll views bounce whatever their content,
/// so a text that fits, as a field growing with its text always does, would
/// still move with every swipe over it, while a browser's text area that fits
/// does not move.
fn fit_elasticity(scroller: &NSScrollView, text: &NSTextView) {
    let elasticity = if text.frame().size.height > scroller.contentSize().height {
        NSScrollElasticity::Automatic
    } else {
        NSScrollElasticity::None
    };
    if scroller.verticalScrollElasticity() != elasticity {
        scroller.setVerticalScrollElasticity(elasticity);
    }
}

/// Reports how far a multiline input's text scrolled while a bar of the
/// app's follows it (`InputConfig::report_scroll`).
fn report_scroll(surface: &Surface, view: &NshView, input: &InputState) {
    if !input.config.borrow().report_scroll {
        return;
    }
    let Editor::Area {
        scroller,
        view: text,
        ..
    } = &*input.editor.borrow()
    else {
        return;
    };
    // SAFETY: a scroll view's clip view (an `NSView`), always present.
    let clip: Retained<NSView> = unsafe { msg_send![&**scroller, contentView] };
    // The clip view is flipped as the text view is: its bounds origin is
    // the offset from the top.
    let bounds = clip.bounds();
    let width = bounds.size.width as f32;
    let page = bounds.size.height as f32;
    let height = (text.frame().size.height as f32).max(page);
    let id = view.state().id;
    surface.control(|c| {
        c.input_scroll(
            id,
            Point {
                x: Points(0.0),
                y: px(bounds.origin.y as f32),
            },
            Size {
                width: px(width),
                height: px(height),
            },
            Size {
                width: px(width),
                height: px(page),
            },
        );
    });
}

/// `Command::ScrollTo` for a multiline input: scrolls its text (a built-in
/// bar's drags).
pub(crate) fn scroll_to(view: &NshView, y: Points, animated: bool) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    let Editor::Area {
        scroller,
        view: text,
        ..
    } = &*input.editor.borrow()
    else {
        return;
    };
    // SAFETY: a scroll view's clip view (an `NSView`), always present.
    let clip: Retained<NSView> = unsafe { msg_send![&**scroller, contentView] };
    let bounds = clip.bounds();
    let max = (text.frame().size.height - bounds.size.height).max(0.0);
    let origin = NSPoint::new(bounds.origin.x, (y.0 as CGFloat).clamp(0.0, max));
    if animated {
        // SAFETY: every view has an animator proxy, which answers the
        // view's setters with an animation.
        unsafe {
            let animator: Retained<AnyObject> = msg_send![&clip, animator];
            let _: () = msg_send![&animator, setBoundsOrigin: origin];
        }
    } else {
        clip.setBoundsOrigin(origin);
    }
    // SAFETY: the scroll view's own clip view.
    let _: () = unsafe { msg_send![&**scroller, reflectScrolledClipView: &*clip] };
}

/// The horizontal alignment of the text; natural follows the writing
/// direction.
fn alignment(align: TextAlign) -> NSTextAlignment {
    match align {
        TextAlign::Auto => NSTextAlignment::Natural,
        TextAlign::Left => NSTextAlignment::Left,
        TextAlign::Center => NSTextAlignment::Center,
        TextAlign::Right => NSTextAlignment::Right,
        TextAlign::Justify => NSTextAlignment::Justified,
    }
}

/// The height the text system gives a line of `font`.
fn natural_height(font: &objc2_app_kit::NSFont) -> CGFloat {
    objc2_app_kit::NSLayoutManager::new().defaultLineHeightForFont(font)
}

/// How a text view's lines take a configured line height. AppKit's caret
/// is as tall as a line fragment, and a fragment with a minimum line height
/// holds its extra space above the text: a caret that reaches well above
/// the text, and text low in its line. So a fragment holds only the text
/// (`fragment`), the next line starts `spacing` below it, and the text
/// container's `inset` puts half of that above the first line and below the
/// last, which AppKit leaves out: lines of the configured height with their
/// text in the middle, as CSS's half-leading and the core's measure have it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LineBox {
    /// A line fragment's height (0: the font's).
    fragment: CGFloat,
    /// The space between line fragments.
    spacing: CGFloat,
    /// The space above the first line and below the last.
    inset: CGFloat,
}

impl LineBox {
    /// Lines of `line_height` (0: the font's) in a font whose lines are
    /// `natural` tall. A line height below the font's clips the fragment.
    fn new(line_height: CGFloat, natural: CGFloat) -> LineBox {
        if line_height <= 0.0 {
            return LineBox {
                fragment: 0.0,
                spacing: 0.0,
                inset: 0.0,
            };
        }
        let fragment = line_height.min(natural);
        let spacing = line_height - fragment;
        LineBox {
            fragment,
            spacing,
            inset: spacing / 2.0,
        }
    }
}

/// A text view's paragraph style: alignment, writing direction and lines.
fn paragraph(
    line: LineBox,
    align: NSTextAlignment,
    direction: NSWritingDirection,
) -> Retained<NSMutableParagraphStyle> {
    let style = NSMutableParagraphStyle::new();
    style.setAlignment(align);
    style.setBaseWritingDirection(direction);
    if line.fragment > 0.0 {
        style.setMinimumLineHeight(line.fragment);
        style.setMaximumLineHeight(line.fragment);
        style.setLineSpacing(line.spacing);
    }
    style
}

/// Like the CoreText paragraph engine, keep explicit letter spacing, and
/// distinguish disabling automatic kerning from removing the attribute.
fn input_kern(style: &nsh_core::ResolvedTextStyle) -> Option<Points> {
    (style.letter_spacing != Points::ZERO || style.font_feature_settings.get(*b"kern") == Some(0))
        .then_some(style.letter_spacing)
}

fn kern(spacing: Option<Points>) -> Option<Retained<NSNumber>> {
    spacing.map(|spacing| NSNumber::new_f64(spacing.0 as f64))
}

/// Applies the input's letter spacing to a text view's typing attributes and,
/// when given, its existing text (`apply_storage_kern`). Like the paragraph
/// style, `setFont:` alone does not kern what is typed into a field editor or
/// text view.
fn apply_kern(text: &NSTextView, storage: Option<&NSTextStorage>, spacing: Option<Points>) {
    // The locale update shares this deferral and reapplies both attributes
    // when composition ends. Never rewrite marked text.
    if text.hasMarkedText() && text.markedRange().length > 0 {
        return;
    }
    let value = kern(spacing);
    // SAFETY: `NSKernAttributeName` is an immutable AppKit attribute key.
    let current = text
        .typingAttributes()
        .objectForKey(unsafe { NSKernAttributeName })
        .and_then(|value| {
            // SAFETY: the attribute is an NSNumber when it is ours.
            value.downcast_ref::<NSNumber>().map(NSNumber::doubleValue)
        });
    if current != value.as_ref().map(|value| value.doubleValue()) {
        let typing = NSMutableDictionary::dictionaryWithDictionary(&text.typingAttributes());
        // SAFETY: `NSKernAttributeName` is an immutable AppKit attribute key
        // taking an `NSNumber`; the dictionary stays valid typing attributes
        // for the text view.
        unsafe {
            match &value {
                Some(value) => typing.insert(NSKernAttributeName, value),
                None => typing.removeObjectForKey(NSKernAttributeName),
            }
            text.setTypingAttributes(&typing);
        }
    }
    if let Some(storage) = storage {
        apply_storage_kern(storage, NSRange::new(0, storage.length()), spacing);
    }
}

fn apply_storage_kern(storage: &NSTextStorage, range: NSRange, spacing: Option<Points>) {
    if range.length == 0 {
        return;
    }
    let value = kern(spacing);
    let mut effective = NSRange::new(0, 0);
    // SAFETY: `range` is the whole storage or the edited range supplied by AppKit.
    unsafe {
        let current = storage.attribute_atIndex_longestEffectiveRange_inRange(
            NSKernAttributeName,
            range.location,
            &mut effective,
            range,
        );
        let current = current
            .as_deref()
            .and_then(|value| value.downcast_ref::<NSNumber>())
            .map(NSNumber::doubleValue);
        match value {
            Some(value) => {
                if effective != range || current != Some(value.doubleValue()) {
                    storage.addAttribute_value_range(NSKernAttributeName, &value, range);
                }
            }
            None => {
                if effective != range || current.is_some() {
                    storage.removeAttribute_range(NSKernAttributeName, range);
                }
            }
        }
    }
}

/// Applies `style` to a multiline text view's defaults, typing attributes and
/// existing storage. `setDefaultParagraphStyle:` updates neither
/// `typingAttributes` nor characters already in the storage, so typing into an
/// empty view or at index 0 (with no preceding character to inherit from)
/// otherwise falls back to `typingAttributes` and resets the paragraph's line
/// height to AppKit's default.
fn apply_paragraph(text: &NSTextView, storage: &NSTextStorage, style: &NSParagraphStyle) -> bool {
    // Rewriting typing attributes or text storage while marked text is active
    // breaks AppKit IME composition.
    if text.hasMarkedText() && text.markedRange().length > 0 {
        return false;
    }
    if text.defaultParagraphStyle().as_deref() != Some(style) {
        text.setDefaultParagraphStyle(Some(style));
    }
    let current = text
        .typingAttributes()
        .objectForKey(unsafe { NSParagraphStyleAttributeName });
    if !style.isEqual(current.as_deref()) {
        let typing = NSMutableDictionary::dictionaryWithDictionary(&text.typingAttributes());
        // SAFETY: `NSParagraphStyleAttributeName` is an immutable AppKit attribute
        // key taking an `NSParagraphStyle`, and the resulting dictionary stays
        // valid typing attributes for the text view.
        unsafe {
            typing.insert(NSParagraphStyleAttributeName, style);
            text.setTypingAttributes(&typing);
        }
    }
    apply_storage_paragraph(storage, NSRange::new(0, storage.length()), style);
    true
}

fn apply_storage_paragraph(storage: &NSTextStorage, range: NSRange, style: &NSParagraphStyle) {
    if range.length == 0 {
        return;
    }
    // Other attributes (e.g. a fallback font) may split a single paragraph
    // style into several runs. Compare the range of this attribute alone.
    let mut effective = NSRange::new(0, 0);
    // SAFETY: `range` is the whole storage or the edited range supplied by AppKit.
    unsafe {
        let current = storage.attribute_atIndex_longestEffectiveRange_inRange(
            NSParagraphStyleAttributeName,
            range.location,
            &mut effective,
            range,
        );
        if effective != range || !style.isEqual(current.as_deref()) {
            storage.addAttribute_value_range(NSParagraphStyleAttributeName, style, range);
        }
    }
}

fn language_attr_key() -> Retained<NSAttributedStringKey> {
    // Toll-free bridged with CoreText's kCTLanguageAttributeName.
    NSString::from_str("NSLanguage")
}

/// Applies the input's active BCP 47 `locale` to a text view's typing
/// attributes and existing storage so CoreText shapes locale-dependent glyphs
/// (such as CJK Han unification variants) consistently while typing and idle.
/// Returns `false` and makes no edits while an IME composition (non-empty
/// marked range) is active.
fn apply_text_locale(
    text: &NSTextView,
    storage: Option<&NSTextStorage>,
    locale: Option<nsh_core::platform::Locale>,
) -> bool {
    if text.hasMarkedText() && text.markedRange().length > 0 {
        return false;
    }
    let key = language_attr_key();
    let wanted = locale.map(|l| NSString::from_str(l.as_str()));
    let current = text
        .typingAttributes()
        .objectForKey(&key)
        .and_then(|v| v.downcast::<NSString>().ok());
    if current.as_deref() != wanted.as_deref() {
        let typing = NSMutableDictionary::dictionaryWithDictionary(&text.typingAttributes());
        // SAFETY: `NSLanguage` is a valid CoreText/AppKit attribute key taking
        // an `NSString` BCP 47 tag.
        unsafe {
            match &wanted {
                Some(value) => typing.insert(&*key, value),
                None => typing.removeObjectForKey(&*key),
            }
            text.setTypingAttributes(&typing);
        }
    }
    if let Some(storage) = storage {
        apply_storage_locale(
            storage,
            NSRange::new(0, storage.length()),
            &key,
            wanted.as_deref(),
        );
    }
    true
}

fn apply_storage_locale(
    storage: &NSTextStorage,
    range: NSRange,
    key: &NSAttributedStringKey,
    wanted: Option<&NSString>,
) {
    if range.length == 0 {
        return;
    }
    let mut effective = NSRange::new(0, 0);
    // SAFETY: `range` is within storage bounds; `key` is `NSLanguage`.
    unsafe {
        let current = storage.attribute_atIndex_longestEffectiveRange_inRange(
            key,
            range.location,
            &mut effective,
            range,
        );
        let current = current
            .as_deref()
            .and_then(|v| v.downcast_ref::<NSString>());
        match wanted {
            Some(value) => {
                if effective != range || current != Some(value) {
                    storage.addAttribute_value_range(key, value, range);
                }
            }
            None => {
                if effective != range || current.is_some() {
                    storage.removeAttribute_range(key, range);
                }
            }
        }
    }
}

/// AppKit text attributes of `font` and `color`, with the tracking of
/// `spacing` when it is set and `NSLanguage` when `locale` is set.
fn text_attributes(
    font: &NSFont,
    color: &NSColor,
    spacing: Option<Points>,
    locale: Option<nsh_core::platform::Locale>,
) -> Retained<NSMutableDictionary<NSAttributedStringKey, AnyObject>> {
    let attributes = NSMutableDictionary::<NSAttributedStringKey, AnyObject>::new();
    // SAFETY: immutable AppKit/CoreText attribute keys with values of their
    // documented types (NSFont, NSColor, NSNumber, NSString).
    unsafe {
        attributes.insert(NSFontAttributeName, font);
        attributes.insert(NSForegroundColorAttributeName, color);
        if let Some(kern) = kern(spacing) {
            attributes.insert(NSKernAttributeName, &kern);
        }
        if let Some(locale) = locale {
            let key = language_attr_key();
            let value = NSString::from_str(locale.as_str());
            attributes.insert(&*key, &*value);
        }
    }
    attributes
}

/// `string` drawn with `font`, `color`, `spacing` and `locale`.
fn attributed_text(
    string: &NSString,
    font: &NSFont,
    color: &NSColor,
    spacing: Option<Points>,
    locale: Option<nsh_core::platform::Locale>,
) -> Retained<NSAttributedString> {
    let attributes = text_attributes(font, color, spacing, locale);
    // SAFETY: a string and a dictionary of valid AppKit text attributes.
    unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            string,
            Some(&attributes),
        )
    }
}

/// A single-line field's text with its letter spacing, `color` and `locale`:
/// AppKit draws an attributed value with the attributes given, so they carry
/// the font, color and the field's alignment and writing direction too (without
/// a paragraph style the idle text is drawn left-aligned, #4165). While the
/// field is edited, its field editor is styled instead ([`apply_kern`],
/// [`apply_text_locale`]).
fn apply_field_text(
    field: &NSTextField,
    color: &NSColor,
    spacing: Option<Points>,
    locale: Option<nsh_core::platform::Locale>,
) {
    if field.currentEditor().is_some() {
        return;
    }
    let Some(font) = field.font() else {
        return;
    };
    let paragraph = NSMutableParagraphStyle::new();
    paragraph.setAlignment(field.alignment());
    paragraph.setBaseWritingDirection(field.baseWritingDirection());
    // As the cell's: a paragraph style's default word wrapping would move
    // an overflowing word onto a hidden second line.
    paragraph.setLineBreakMode(NSLineBreakMode::ByClipping);
    let attributes = text_attributes(&font, color, spacing, locale);
    // SAFETY: `NSParagraphStyleAttributeName` is an immutable AppKit
    // attribute key taking an `NSParagraphStyle`.
    unsafe { attributes.insert(NSParagraphStyleAttributeName, &paragraph) };
    // SAFETY: a string and a dictionary of valid AppKit text attributes.
    let text = unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &field.stringValue(),
            Some(&attributes),
        )
    };
    if !field
        .attributedStringValue()
        .isEqualToAttributedString(&text)
    {
        field.setAttributedStringValue(&text);
    }
}

/// The placeholder's color: the config's, else the text color at half its
/// opacity.
fn placeholder_color(config: &InputConfig) -> Retained<NSColor> {
    let c = config.style.color;
    ns_color(config.placeholder_color.unwrap_or(c.with_alpha(0.5)))
}

/// A field's placeholder, in the field's font.
fn placeholder(
    config: &InputConfig,
    font: &objc2_app_kit::NSFont,
    align: NSTextAlignment,
) -> Retained<NSAttributedString> {
    let color = placeholder_color(config);
    // AppKit's single-line field editor uses the font's natural line
    // height. A fixed paragraph height here would move only the
    // placeholder's baseline, away from the text and caret.
    let paragraph = NSMutableParagraphStyle::new();
    paragraph.setAlignment(align);
    // The field's cell clips its placeholder (`new_editor`); the focused
    // field editor lays it out with this style, whose default word
    // wrapping would push an overflowing word onto a hidden second line,
    // so the placeholder would change on every focus change.
    paragraph.setLineBreakMode(NSLineBreakMode::ByClipping);
    let attributes = text_attributes(font, &color, input_kern(&config.style), config.locale);
    // SAFETY: `NSParagraphStyleAttributeName` is an immutable AppKit
    // attribute key taking an `NSParagraphStyle`.
    unsafe { attributes.insert(NSParagraphStyleAttributeName, &paragraph) };
    // SAFETY: a string and a dictionary of valid attributes.
    unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &NSString::from_str(&config.placeholder),
            Some(&attributes),
        )
    }
}

/// A new window can contain the input before its first frame is ready
/// and the window is ordered front (`autoFocus`).
fn auto_focus(surface: &Rc<Surface>, input: &Rc<InputState>) {
    input.focus_pending.set(true);
    let weak = Rc::downgrade(input);
    FOCUS.with(|f| {
        f.borrow_mut()
            .entry(surface.key())
            .or_default()
            .auto_focus
            .push(weak.clone());
    });
    let mut frames = 0;
    surface.add_draw_callback(move |surface, _| {
        frames += 1;
        if let Some(input) = weak.upgrade()
            && input.focus_pending.get()
        {
            let blocked = input
                .cx
                .get()
                .is_some_and(|(_, view, _)| view.ns().window().is_some() && !view.can_reach());
            let window = input.editor.borrow().responder().window();
            if !blocked
                && (window
                    .as_ref()
                    .is_some_and(|window| crate::window::awaiting_first_frame(surface, window))
                    || (window.is_none() && frames < 120))
            {
                return true;
            }
            input.focus_pending.set(false);
            if !blocked && window.is_some() {
                input.focus_editor(Some(surface), false);
            }
        }
        // Finishing or abandoning autofocus must also release keys held by its fence.
        if !has_pending_auto_focus(surface) {
            engine_caught_up(surface);
        }
        false
    });
}

/// Focuses any `autoFocus` inputs inserted during the batch as soon as the
/// batch finishes, before queued engine events catch up.
pub(crate) fn end_batch(surface: &Rc<Surface>) {
    let candidates = FOCUS.with(|f| {
        f.borrow_mut()
            .get_mut(&surface.key())
            .map(|focus| std::mem::take(&mut focus.auto_focus))
            .unwrap_or_default()
    });
    if candidates.is_empty() {
        return;
    }
    let mut keep = Vec::new();
    for weak in candidates {
        let Some(input) = weak.upgrade() else {
            continue;
        };
        if !input.focus_pending.get() {
            continue;
        }
        let blocked = input
            .cx
            .get()
            .is_some_and(|(_, view, _)| view.ns().window().is_some() && !view.can_reach());
        let window = input.editor.borrow().responder().window();
        if blocked {
            input.focus_pending.set(false);
        } else if window
            .is_some_and(|window| !crate::window::awaiting_first_frame(surface, &window))
        {
            input.focus_pending.set(false);
            input.focus_editor(Some(surface), false);
        } else {
            keep.push(weak);
        }
    }
    if !keep.is_empty() {
        FOCUS.with(|f| {
            f.borrow_mut()
                .entry(surface.key())
                .or_default()
                .auto_focus
                .extend(keep);
        });
    }
}

/// A pending autofocus must not steal focus after a virtual row's native
/// subtree has detached but its input owner has not been deleted yet.
pub(crate) fn cancel_auto_focus(view: &NshView) {
    if let Some(input) = view.state().input.as_ref() {
        input.focus_pending.set(false);
    }
    for child in view.child_views() {
        cancel_auto_focus(&child);
    }
}

/// The input view's frame changed (`crate::view::NshView::place`): places
/// the editor again, or hides it while the view has no area.
pub(crate) fn resized(view: &NshView) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    place(view, &input);
}

/// One display frame: the views above an input can move, scale or fade (a
/// camera, an animation, a layout) without the input's own frame changing,
/// and the pad is hosted above them ([`lifted`]). Walks only the branches
/// that hold inputs.
pub(crate) fn sync(surface: &Rc<Surface>) {
    #[cfg(test)]
    surface.input_syncs.set(surface.input_syncs.get() + 1);
    let forgotten = FORGOTTEN.with(|q| std::mem::take(&mut *q.borrow_mut()));
    if !forgotten.is_empty() {
        let mut again = Vec::new();
        for (host, view) in forgotten {
            if !host.forget_native(&view) {
                again.push((host, view));
            }
        }
        if !again.is_empty() {
            FORGOTTEN.with(|q| q.borrow_mut().extend(again));
        }
    }
    let roots = std::iter::once(surface.root.clone()).chain(crate::window::roots(surface));
    let mut lifted = false;
    for root in roots {
        sync_view(&root, &mut lifted);
        // Overlays shown in panels of their own are not among the root
        // view's subviews any more, but their inputs are still its.
        for overlay in crate::popup::overlays_of(&root) {
            sync_view(&overlay, &mut lifted);
        }
    }
    surface.inputs_lifted.set(lifted);
}

/// Places the inputs in `view`'s subtree; `lifted` is set when one of their
/// pads is hosted above its transforms.
fn sync_view(view: &NshView, lifted: &mut bool) {
    // Clone before placing: hosting the pad reaches AppKit, which may end
    // an edit (and change this view's state) before it returns.
    let input = view.state().input.clone();
    if let Some(input) = input {
        let bounds = bounds_of(view.state().frame);
        let content = input.content.get().unwrap_or(bounds);
        let around = surroundings(view, bounds, content);
        set_hidden(&input, around.hidden);
        if !around.hidden {
            place_pad(view, &input, bounds, around.lifted);
        }
        *lifted |= input.lift.borrow().is_some();
    }
    if view.state().input_count == 0 {
        return;
    }
    for child in view.child_views() {
        sync_view(&child, lifted);
    }
}

/// The view's own box (its content space starts at its top left).
fn bounds_of(frame: Bounds<Points>) -> Bounds<Points> {
    Bounds {
        origin: Point::new(Points(0.0), Points(0.0)),
        size: frame.size,
    }
}

/// What the views around an input say about its pad, from one walk of its
/// ancestors: whether it should not show (no area, its window or `hidden`
/// anywhere above it, since the pad is hosted above those layers and AppKit
/// hides nothing for it), and the lift its transforms ask for, if any.
struct Surroundings {
    hidden: bool,
    lifted: Option<Lifted>,
}

fn surroundings(view: &NshView, bounds: Bounds<Points>, content: Bounds<Points>) -> Surroundings {
    let empty = |r: Bounds<Points>| r.size.width.0 <= 0.0 || r.size.height.0 <= 0.0;
    if empty(bounds) || empty(content) {
        return Surroundings {
            hidden: true,
            lifted: None,
        };
    }
    if view.ns().window().is_none() || view.ns().isHiddenOrHasHiddenAncestor() {
        return Surroundings {
            hidden: true,
            lifted: None,
        };
    }
    let mut hidden = false;
    let mut host = None;
    let mut anchor = None;
    let mut at = Some(view.clone());
    while let Some(v) = at {
        if v.state().style().hidden {
            hidden = true;
        }
        // A transform that is the identity now (an animated one at rest,
        // such as a field's shake) moves nothing: AppKit's geometry is
        // right and the pad stays home, without the per-frame lift.
        if v.state().transform().is_some_and(|m| m != Matrix::IDENTITY) {
            host = v.parent_view();
            anchor = Some(v.clone());
        }
        at = v.parent_view();
    }
    let lifted = match (host, anchor) {
        (Some(host), Some(anchor)) => lifted(view, host, anchor),
        _ => None,
    };
    Surroundings { hidden, lifted }
}

fn set_hidden(input: &InputState, hidden: bool) {
    if input.pad.isHidden() != hidden {
        input.pad.setHidden(hidden);
    }
}

/// `view` is leaving its window (`crate::view::NshView::unparent`): a pad
/// hosted above it is not in its subtree and would stay where it was, so
/// hide it. A pad still in the subtree stays unhidden (ready for autofocus
/// if attached to another window before the next sync) while resigning focus
/// so AppKit commits any marked text before `removeFromSuperview` detaches it.
pub(crate) fn left(view: &NshView) {
    // Hiding reaches AppKit, which may end the edit before it returns.
    let input = view.state().input.clone();
    if let Some(input) = input {
        let lifted = input.lift.borrow().is_some();
        if lifted {
            set_hidden(&input, true);
        } else {
            // AppKit can detach a multiline editor without calling its
            // resign handler, which commits any marked text and clears focus.
            input.cx.unfocus();
        }
    }
    if view.state().input_count == 0 {
        return;
    }
    for child in view.child_views() {
        left(&child);
    }
}

/// Places the pad over the whole view and the editor (and a text view's
/// placeholder) in it at the content box (`crate::native::resized` keeps
/// the pad at the view's size). While the view or its content box has no
/// area (a `display: none` subtree lays its views out at a zero frame) the
/// pad is hidden: it does not clip, so the editor would keep drawing at its
/// last frame.
fn place(view: &NshView, input: &InputState) {
    let bounds = bounds_of(view.state().frame);
    let content = input.content.get().unwrap_or(bounds);
    let around = surroundings(view, bounds, content);
    set_hidden(input, around.hidden);
    // Only zero area skips hosting (a `display: none` subtree lays its
    // views out at a zero frame). A view that only hides keeps its editor
    // hosted, so showing it again needs no new frame or content.
    let empty = |r: Bounds<Points>| r.size.width.0 <= 0.0 || r.size.height.0 <= 0.0;
    if empty(bounds) || empty(content) {
        return;
    }
    place_pad(view, input, bounds, around.lifted);
    let pad = &input.pad;
    let host = |sub: &NSView, r: Bounds<Points>| {
        if crate::view::superview(sub).as_deref() != Some(&**pad) {
            pad.addSubview(sub);
        }
        sub.setFrame(ns_rect(
            r.origin.x.0,
            r.origin.y.0,
            r.size.width.0,
            r.size.height.0,
        ));
    };
    if let Some(window) = view.ns().window()
        && !window.autorecalculatesKeyViewLoop()
    {
        // Tab goes through the fields in their order on screen, however
        // they were added.
        window.setAutorecalculatesKeyViewLoop(true);
    }
    let editor = input.editor.borrow();
    match &*editor {
        Editor::Line { field, .. } => {
            // One line, centered in the box as UIKit centers it; a box
            // shorter than the line grows around its center. The cell
            // insets its text by the field editor's line padding: the
            // field reaches past the box by as much, so the text starts at
            // the content box.
            let inset = FIELD_PADDING;
            let height = field.intrinsicContentSize().height as f32;
            let rect = ns_rect(
                content.origin.x.0 - inset,
                content.origin.y.0 + (content.size.height.0 - height) / 2.0,
                content.size.width.0 + 2.0 * inset,
                height,
            );
            // On the backing store's pixels, as the core lays the box out:
            // AppKit edits in a clip view it aligns to them, so for a field
            // between pixels (centering leaves half a point) it sizes the
            // field editor past the line and scrolls it up, and the text
            // moved on focus.
            let rect = pad.backingAlignedRect_options(
                rect,
                NSAlignmentOptions::AlignMinXNearest
                    | NSAlignmentOptions::AlignWidthNearest
                    | NSAlignmentOptions::AlignMinYNearest
                    | NSAlignmentOptions::AlignHeightNearest
                    | NSAlignmentOptions::AlignRectFlipped,
            );
            host(
                field,
                Bounds {
                    origin: Point::new(px(rect.origin.x as f32), px(rect.origin.y as f32)),
                    size: Size::new(px(rect.size.width as f32), px(rect.size.height as f32)),
                },
            );
        }
        Editor::Area { scroller, view, .. } => {
            // The placeholder goes first: hosted views stack in order. A
            // label insets its text as a field does; it starts where the
            // editor's first line of text does.
            let top = px(view.textContainerInset().height as f32);
            let label = Bounds {
                origin: Point::new(content.origin.x - px(FIELD_PADDING), content.origin.y + top),
                size: Size::new(
                    content.size.width + px(2.0 * FIELD_PADDING),
                    content.size.height - top,
                ),
            };
            host(&input.placeholder, label);
            let before = scroller.frame().size;
            host(scroller, content);
            if scroller.frame().size != before && editor.focused() {
                reveal_caret_later(view);
            }
        }
    }
}

/// The insertion point at UTF-16 offset `at` in `text_view`'s coordinates,
/// from TextKit 2's own segments. `firstRectForCharacterRange` can keep
/// answering zero for a point outside the old viewport even after
/// `ensureLayoutForRange`; enumerating the empty range lays the insertion
/// point's line out and returns its exact frame. The frame is in the text
/// container's coordinates, so the container origin joins it here.
fn textkit2_insertion_rect(text_view: &NSTextView, at: usize) -> Option<NSRect> {
    // SAFETY: TextKit 2's documented objects and methods, dynamically
    // because this crate's AppKit bindings do not enable their types. All
    // are used on the main thread on the objects of this text view.
    unsafe {
        let manager: Option<Retained<AnyObject>> = msg_send![text_view, textLayoutManager];
        let manager = manager?;
        let content: Option<Retained<AnyObject>> = msg_send![&manager, textContentManager];
        let content = content?;
        let document: Retained<AnyObject> = msg_send![&content, documentRange];
        let start: Retained<AnyObject> = msg_send![&document, location];
        let at = isize::try_from(at).ok()?;
        let location: Option<Retained<AnyObject>> =
            msg_send![&content, locationFromLocation: &*start, withOffset: at];
        let location = location?;
        let class = AnyClass::get(c"NSTextRange")?;
        let alloc: Allocated<AnyObject> = msg_send![class, alloc];
        let insertion: Option<Retained<AnyObject>> = msg_send![alloc, initWithLocation: &*location];
        let insertion = insertion?;
        // Laying out even this empty range is enough for the segment query
        // below, and avoids a full-document layout on every key.
        let _: () = msg_send![&manager, ensureLayoutForRange: &*insertion];
        let frame = Rc::new(Cell::new(None));
        let in_block = Rc::clone(&frame);
        let block = RcBlock::new(
            move |_range: *mut AnyObject,
                  rect: CGRect,
                  _baseline: CGFloat,
                  _container: NonNull<AnyObject>|
                  -> Bool {
                in_block.set(Some(rect));
                // NO stops the enumeration after its first segment.
                Bool::NO
            },
        );
        const RANGE_NOT_REQUIRED: usize = 1;
        const UPSTREAM_AFFINITY: usize = 1 << 4;
        const STANDARD: isize = 0;
        let _: () = msg_send![
            &manager,
            enumerateTextSegmentsInRange: &*insertion,
            type: STANDARD,
            options: RANGE_NOT_REQUIRED | UPSTREAM_AFFINITY,
            usingBlock: &*block
        ];
        let mut rect = frame.get()?;
        let origin = text_view.textContainerOrigin();
        rect.origin.x += origin.x;
        rect.origin.y += origin.y;
        Some(rect)
    }
}

/// Lays all of the text view's text out with TextKit 2, when it is there
/// (TextKit 1 lays out as it goes). TextKit 2 otherwise lays out lazily,
/// from estimates: a paste's caret rect or scroll target is approximate
/// until this runs.
fn ensure_text_layout(text_view: &NSTextView) {
    // SAFETY: NSTextView's TextKit 2 objects and their methods, when it
    // has them (nil otherwise).
    unsafe {
        let manager: Option<Retained<AnyObject>> = msg_send![text_view, textLayoutManager];
        if let Some(manager) = manager {
            let content: Option<Retained<AnyObject>> = msg_send![&manager, textContentManager];
            if let Some(content) = content {
                let all: Option<Retained<AnyObject>> = msg_send![&content, documentRange];
                if let Some(all) = all {
                    let _: () = msg_send![&manager, ensureLayoutForRange: &*all];
                }
            }
        }
    }
}

/// Keeps the caret of a multiline input being edited in view as the input
/// is resized or its text styled again, as typing keeps it: an input that grows with its text (a
/// paste past its maximum height) kept its old offset, the line being
/// edited out of view until the next key. Its text may not be laid out yet
/// (TextKit 2 lays it out lazily, from estimates: a paste scrolls to an
/// estimate of the caret), so on the next turn of the run loop the text is
/// laid out and the selection revealed.
fn reveal_caret_later(view: &NSTextView) {
    // SAFETY: the text view answers the selector (`TextArea`'s
    // `nshRevealSelection`), which takes no argument.
    unsafe {
        let _: () = msg_send![
            view,
            performSelector: sel!(nshRevealSelection),
            withObject: std::ptr::null::<AnyObject>(),
            afterDelay: 0.0f64
        ];
    }
}

/// A pad's place above the transforms around its input ([`lifted`]).
struct Lifted {
    host: NshView,
    /// The transformed ancestor the pad is raised directly above.
    anchor: NshView,
    rect: Bounds<Points>,
    /// The opacity the views it left give it.
    alpha: f32,
    clips: Vec<PadClip>,
}

/// One ancestor's rounded clip, mapped into the pad's natural space.
#[derive(PartialEq)]
struct PadClip {
    size: Size<Points>,
    radii: nsh_core::CornerRadii,
    transform: CGAffineTransform,
}

/// The pad's host and frame while the transforms around the input make
/// AppKit's own geometry wrong, or `None` while they do not. `host` and
/// `anchor` are the parent and the highest transformed view around the
/// input, found by [`surroundings`].
///
/// AppKit places a hosted view from its superview's geometry and ignores
/// the layer transforms above it: under a scaled or translated ancestor
/// the field editor draws at the untransformed place (the box stays blank
/// when that is off the window) and a press there misses. Hosting the pad
/// directly above the highest transformed view, in its parent's container,
/// at the box those transforms show and with its natural bounds, gives
/// AppKit geometry that already carries the scale: text rasterizes at the
/// scale it shows at, the field editor and the caret follow, and presses
/// land where they show. Siblings stacked over that view stay over the pad.
fn lifted(view: &NshView, host: NshView, anchor: NshView) -> Option<Lifted> {
    let mut alpha = 1.0;
    let mut at = Some(view.clone());
    loop {
        let v = at?;
        if v == host {
            break;
        }
        // Picking a pad above the input would skip what gates it where it
        // was: `pointerEvents: none`, `visibility: hidden`, an animating-out
        // view or a screen under the top one.
        if !v.can_target() {
            return None;
        }
        alpha *= v.state().opacity();
        at = v.parent_view();
    }
    // Where it draws, from the frames, transforms and scroll offsets
    // between it and the host, animated ones included.
    let size = view.state().frame.size;
    let (w, h) = (size.width.0 as f64, size.height.0 as f64);
    if !(w > 0.0 && h > 0.0) {
        return None;
    }
    let m = map_of(view, &host)?;
    let w_scale = m[2][2];
    if !w_scale.is_finite() || w_scale.abs() < 1e-9 {
        return None;
    }
    // Only a scale and a translation: a rotated or skewed box is not what a
    // bounds/frame pair shows, and a perspective one is not a rectangle at
    // all.
    let tolerance = 1e-4 * (m[0][0].abs().max(m[1][1].abs()) * w_scale.abs()).max(1e-4);
    if m[0][1].abs() > tolerance
        || m[1][0].abs() > tolerance
        || m[0][2].abs() > 1e-6
        || m[1][2].abs() > 1e-6
    {
        return None;
    }
    let (sx, sy) = (m[0][0] / w_scale, m[1][1] / w_scale);
    let (x, y) = (m[2][0] / w_scale, m[2][1] / w_scale);
    if !(sx > 0.0 && sy > 0.0) || !sx.is_finite() || !sy.is_finite() {
        return None;
    }
    // The relocated pad no longer inherits these masks. Carry each rounded
    // viewport into its natural coordinates; nested masks intersect without
    // flattening rounded corners to a bounding rectangle. The host's own
    // clip still applies because the pad lives in its container.
    let mut clips = Vec::new();
    let mut at = view.parent_view();
    while let Some(v) = at {
        if v == host {
            break;
        }
        let s = v.state();
        if s.clips() || v.has_glass_content() {
            let c = map_of(&v, &host)?;
            if c[0][2].abs() > 1e-6 || c[1][2].abs() > 1e-6 || c[2][2].abs() < 1e-9 {
                return None;
            }
            let cw = c[2][2];
            clips.push(PadClip {
                size: s.frame.size,
                radii: s.style().radii().fit(s.frame.size),
                transform: CGAffineTransform {
                    a: c[0][0] / cw / sx,
                    b: c[0][1] / cw / sy,
                    c: c[1][0] / cw / sx,
                    d: c[1][1] / cw / sy,
                    tx: (c[2][0] / cw - x) / sx,
                    ty: (c[2][1] / cw - y) / sy,
                },
            });
        }
        drop(s);
        at = v.parent_view();
    }
    Some(Lifted {
        host,
        anchor,
        rect: Bounds {
            origin: Point::new(px(x as f32), px(y as f32)),
            size: Size::new(px((sx * w) as f32), px((sy * h) as f32)),
        },
        alpha,
        clips,
    })
}

/// Rebuilds masks only when clipping geometry changes, not on idle frames.
fn clip_pad(input: &InputState, clips: Vec<PadClip>) {
    if *input.clips.borrow() == clips {
        return;
    }
    input.pad.setWantsLayer(true);
    let layer = input.pad.layer().expect("a layer-backed input pad");
    let mut mask: Option<Retained<CALayer>> = None;
    for clip in &clips {
        let path = crate::decor::rounded(
            CGRect::new(
                CGPoint::ZERO,
                CGSize::new(clip.size.width.0 as f64, clip.size.height.0 as f64),
            ),
            clip.radii,
        );
        // SAFETY: the path and affine transform live through the copy.
        let path = unsafe { CGPath::new_copy_by_transforming_path(Some(&path), &clip.transform) };
        let shape = CAShapeLayer::new();
        shape.setPath(path.as_deref());
        // SAFETY: fresh layers, retained by their mask owner, without a superlayer.
        unsafe { shape.setMask(mask.as_deref()) };
        mask = Some(Retained::into_super(shape));
    }
    // SAFETY: mask layers belong only to this pad.
    unsafe { layer.setMask(mask.as_deref()) };
    *input.clips.borrow_mut() = clips;
}

/// A lifted pad's copied clips also gate picking; Core Animation masks do
/// not participate in AppKit hit testing.
pub(crate) fn pad_contains(view: &NSView, point: NSPoint) -> bool {
    if view.downcast_ref::<InputPad>().is_none() {
        return true;
    }
    let mut mask = view.layer().and_then(|l| l.mask());
    while let Some(layer) = mask {
        if let Some(shape) = layer.downcast_ref::<CAShapeLayer>() {
            let path = shape.path();
            // SAFETY: a retained path and no additional transform.
            if !unsafe { CGPath::contains_point(path.as_deref(), std::ptr::null(), point, false) } {
                return false;
            }
        }
        mask = layer.mask();
    }
    true
}

/// The 2D transform from `view`'s content space to `host`'s: frames,
/// transforms and the scroll offsets and zooms of the containers between
/// them, composed as a row-vector projective matrix (`[x y 1] · m`).
fn map_of(view: &NshView, host: &NshView) -> Option<[[f64; 3]; 3]> {
    type Map = [[f64; 3]; 3];
    fn mul(a: &Map, b: &Map) -> Map {
        let mut m = [[0.0; 3]; 3];
        for (i, row) in m.iter_mut().enumerate() {
            for (j, slot) in row.iter_mut().enumerate() {
                *slot = (0..3).map(|k| a[i][k] * b[k][j]).sum();
            }
        }
        m
    }
    let mut total: Map = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let mut at = view.clone();
    while at != *host {
        if let Some(transform) = at.state().transform() {
            let m = &transform.0;
            total = mul(
                &total,
                &[
                    [m[0], m[1], m[3]],
                    [m[4], m[5], m[7]],
                    [m[12], m[13], m[15]],
                ],
            );
        }
        let frame = at.ns().frame();
        total = mul(
            &total,
            &[
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [frame.origin.x, frame.origin.y, 1.0],
            ],
        );
        let parent = at.parent_view()?;
        // A child's frame is in its parent's container; a scroll view's
        // offset and zoom put the container in the parent's space.
        let (offset, zoom) = crate::input::container_offset(&parent);
        let (z, ox, oy) = (zoom as f64, offset.0 as f64, offset.1 as f64);
        total = mul(
            &total,
            &[[z, 0.0, 0.0], [0.0, z, 0.0], [-ox * z, -oy * z, 1.0]],
        );
        at = parent;
    }
    Some(total)
}

/// Places the pad itself: over the input's view, or above the transforms
/// around it ([`lifted`]). Moving it between superviews keeps the focus
/// and the selection: a camera that starts or stops transforming must not
/// end the edit.
fn place_pad(
    view: &NshView,
    input: &InputState,
    bounds: Bounds<Points>,
    mut target: Option<Lifted>,
) {
    let clips = target
        .as_mut()
        .map(|l| std::mem::take(&mut l.clips))
        .unwrap_or_default();
    let (host, rect, alpha) = match &target {
        Some(l) => (l.host.clone(), l.rect, l.alpha),
        None => (view.clone(), bounds, 1.0),
    };
    let same = {
        let current = input.lift.borrow();
        match (&*current, &target) {
            (None, None) => true,
            (Some(l), Some(lifted)) => {
                l.host
                    .load()
                    .is_some_and(|v| std::ptr::eq(&*v, lifted.host.ns()))
                    && l.anchor
                        .load()
                        .is_some_and(|v| std::ptr::eq(&*v, lifted.anchor.ns()))
                    // Its overlay went into a panel of its own after the
                    // batch that raised the pad above it (`crate::popup`),
                    // or out of it again: following it there ends the
                    // editing, as any other move does.
                    && input.pad.window() == lifted.anchor.ns().window()
            }
            _ => false,
        }
    };
    // Removing the pad ends the field editor's session, which commits an
    // input method's marked text: a composition keeps its host until it
    // ends, and a later sync moves the pad (a shake that starts while
    // composing shows the field moving without its text for its run). The
    // pad keeps its clips and bounds too: the new ones are the other
    // host's space, and the sync that moves it applies them.
    if !same {
        let editor = input.editor.borrow();
        if editor.focused() && editor.marked_text().is_some() {
            return;
        }
    }
    clip_pad(input, clips);
    // The pad's bounds are the input view's space, so its editor and
    // placeholder stay at the core's content box whatever the transforms
    // above show. A new frame scales the bounds with it (a pad coming home
    // from a scaled lift kept the lift's scale), so this runs after every
    // placement too.
    let fit_bounds = || {
        let size = input.pad.bounds().size;
        if size.width != bounds.size.width.0 as CGFloat
            || size.height != bounds.size.height.0 as CGFloat
        {
            input
                .pad
                .setBounds(ns_rect(0.0, 0.0, bounds.size.width.0, bounds.size.height.0));
        }
    };
    fit_bounds();
    if same {
        if let Some(lifted) = &target {
            let mut current = input.lift.borrow_mut();
            if let Some(current) = current.as_mut() {
                // Its anchor can move without the pad, within the window.
                let beside = crate::view::superview(&input.pad).is_some_and(|s| {
                    crate::view::superview(lifted.anchor.ns())
                        .is_some_and(|a| std::ptr::eq::<NSView>(&*a, &*s))
                });
                if current.rect != rect || !beside {
                    host.set_raised(&input.pad, rect, lifted.anchor.ns());
                    current.rect = rect;
                }
                if (current.alpha - alpha).abs() > 1e-4 {
                    input.pad.setAlphaValue(alpha as CGFloat);
                    current.alpha = alpha;
                }
            }
        } else {
            let frame = input.pad.frame();
            let placed = pad_is_home(view, &input.pad)
                && frame.origin.x == bounds.origin.x.0 as CGFloat
                && frame.origin.y == bounds.origin.y.0 as CGFloat
                && frame.size.width == bounds.size.width.0 as CGFloat
                && frame.size.height == bounds.size.height.0 as CGFloat;
            if !placed {
                view.set_native(&input.pad, bounds);
            }
            if input.pad.alphaValue() != 1.0 {
                input.pad.setAlphaValue(1.0);
            }
        }
        fit_bounds();
        return;
    }
    // Another host, or the same one's overlay in another window: move it,
    // and put the field editor back if the move took the focus off the
    // window.
    let (focused, selection) = {
        let editor = input.editor.borrow();
        (editor.focused(), editor.selection())
    };
    input.rehosting.set(true);
    if let Some(old) = input.lift.borrow_mut().take()
        && let Some(old) = old.host.load().and_then(|v| NshView::from_ns(&v))
    {
        old.remove_native(&input.pad);
    }
    match &target {
        Some(l) => host.set_raised(&input.pad, rect, l.anchor.ns()),
        None => host.set_native(&input.pad, rect),
    }
    fit_bounds();
    input.pad.setAlphaValue(alpha as CGFloat);
    *input.lift.borrow_mut() = target.map(|l| Lift {
        host: objc2::rc::Weak::new(l.host.ns()),
        anchor: objc2::rc::Weak::new(l.anchor.ns()),
        rect: l.rect,
        alpha: l.alpha,
    });
    let editor = input.editor.borrow().clone();
    if focused && !editor.focused() {
        input.focus_editor(view.surface().as_ref(), selection.is_some());
        if let Some((start, end)) = selection {
            editor.select(start, end);
        }
    }
    input.rehosting.set(false);
    // The focus did not come back after all: that is a blur.
    if focused && !editor.focused() {
        input.cx.focus_changed(false);
    }
}

/// How far a borderless field's cell insets its text horizontally.
const FIELD_PADDING: f32 = 2.0;

/// The text input `view` holds now (`None`: it is no input).
#[cfg(feature = "dev")]
pub(crate) fn current_text(view: &NshView) -> Option<String> {
    let input = view.state().input.clone()?;
    let text = input.editor.borrow().text();
    Some(text)
}

/// `InputValue`: JS's text, unless the user typed since JS saw `count`;
/// during a composition it waits for the composition to end. Reports whether it
/// was applied, dropped as stale, or deferred for active IME composition.
pub(crate) fn value(view: &NshView, text: &str, count: u32) -> ValueResult {
    let Some(input) = view.state().input.clone() else {
        return ValueResult::Applied;
    };
    let editor = input.editor.borrow().clone();
    if input.composition.borrow().is_some() || editor.marked_text().is_some() {
        *input.pending_value.borrow_mut() = Some(PendingValue {
            text: text.to_owned(),
            count,
            selection: None,
        });
        return ValueResult::Deferred;
    }
    *input.pending_value.borrow_mut() = None;
    let stale = count < input.count.get();
    input.apply_value(text, count);
    if stale {
        ValueResult::Stale
    } else {
        ValueResult::Applied
    }
}

/// The view's animated values changed (a frame of a native animation):
/// applies an animated text color to the editor.
pub(crate) fn animated(view: &NshView) {
    let (input, color) = {
        let s = view.state();
        let Some(input) = s.input.clone() else { return };
        (input, s.anim().color)
    };
    if input.anim_color.replace(color) == color {
        return;
    }
    let color = input.text_color();
    match &*input.editor.borrow() {
        Editor::Line { field, .. } => {
            field.setTextColor(Some(&color));
            match field.currentEditor() {
                Some(editor) => {
                    if editor
                        .downcast_ref::<NSTextView>()
                        .is_some_and(|text| text.hasMarkedText())
                    {
                        input.pending_style.set(true);
                    } else {
                        editor.setTextColor(Some(&color));
                    }
                }
                None => {
                    let config = input.config.borrow();
                    let spacing = input_kern(&config.style);
                    let locale = config.locale;
                    drop(config);
                    apply_field_text(field, &color, spacing, locale);
                }
            }
        }
        Editor::Area { view, .. } => {
            if view.hasMarkedText() {
                input.pending_style.set(true);
            } else {
                view.setTextColor(Some(&color));
            }
        }
    }
}

/// A growing input already reveals its selection in `place`. A constrained
/// one may have received no new frame at all.
pub(crate) fn reveal_after_edit(view: &NshView, count: u32) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    let editor = input.editor.borrow();
    if input.count.get() == count
        && let Editor::Area { scroller, view, .. } = &*editor
        && view.frame().size.height > scroller.contentSize().height
        && editor.focused()
    {
        reveal_caret_later(view);
    }
}

/// `InputContent`.
pub(crate) fn content(view: &NshView, content: Bounds<Points>) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    input.content.set(Some(content));
    place(view, &input);
    input.cx.caret_moved();
}

/// An input accessory inserted into `parent`. There is no software
/// keyboard to show it over on the desktop, so it stays unmounted.
pub(crate) fn accessory(_surface: &Rc<Surface>, _parent: &NshView, child: &NshView) {
    log::debug!("input accessory {} is not shown on macOS", child.id());
}

/// The element VoiceOver is on while `view` has the keyboard focus: an
/// input's editor (its field, or its text view), else the view.
pub(crate) fn accessibility_element(view: &NshView) -> Retained<NSView> {
    let editor = view
        .state()
        .input
        .as_ref()
        .map(|i| i.editor.borrow().clone());
    match editor {
        Some(Editor::Line { field, .. }) => Retained::into_super(Retained::into_super(field)),
        Some(Editor::Area { view, .. }) => Retained::into_super(Retained::into_super(view)),
        None => objc2::Message::retain(view.ns()),
    }
}

/// `focus()`.
pub(crate) fn focus(view: &NshView) {
    let input = view.state().input.clone();
    if let Some(input) = input {
        let surface = input.cx.surface.upgrade();
        input.focus_editor(surface.as_ref(), false);
    }
}

/// `blur()`.
pub(crate) fn blur(view: &NshView) {
    let input = view.state().input.clone();
    if let Some(input) = input {
        input.cx.unfocus();
    }
}

/// Unfocuses whatever input of the surface has focus, in any of its
/// windows (the main one and the app's own).
pub(crate) fn blur_all(surface: &Rc<Surface>) {
    let roots = std::iter::once(surface.root.clone()).chain(crate::window::roots(surface));
    for root in roots {
        if let Some(window) = root.ns().window()
            && editing_in(&root)
        {
            to_root(&window, surface);
        }
    }
    if !has_pending(surface) {
        disarm(surface);
    }
}

/// Runs `set`, an input method's `setMarkedText:selectedRange:
/// replacementRange:` on the editor of `input`, with `input` marking: the
/// edits it asks for ([`Ctx::should_change`]) are a composition, which
/// `maxLength` does not clip.
fn set_marked(input: Option<&InputState>, set: impl FnOnce()) {
    let Some(input) = input else {
        return set();
    };
    let was = input.marking.replace(true);
    set();
    input.marking.set(was);
}

/// Commits what an input method composes in `view` (its marked text) as
/// the editor loses the focus, as a browser's blur does: the input method
/// drops its session and the composed text is inserted as its commit
/// inserts it, so the input reports the text before the composition's end.
/// AppKit would unmark it in place, which the input hears of as a
/// selection change while the text is being replaced, and so ended the
/// composition first.
fn commit_marked(view: &NSTextView) {
    if !view.hasMarkedText() {
        return;
    }
    let range = view.markedRange();
    let composed = view.string().substringWithRange(range);
    if let Some(context) = view.inputContext() {
        context.discardMarkedText();
    }
    // SAFETY: an NSString over the marked range, which is in the text.
    unsafe { view.insertText_replacementRange(&composed, range) };
}

/// Active composition state for a focused custom view listening with
/// `onTextInput`, stored per-surface in [`crate::keyboard::KeyboardState`].
pub(crate) struct CustomIme {
    view: NshView,
    text: String,
}

/// Whether `view` listens with `onTextInput` and is not an `Input`.
pub(crate) fn custom_listening(view: &NshView) -> bool {
    let state = view.state();
    state.kind != nsh_core::ViewKind::Input && state.events.contains(nsh_core::EventKind::TextInput)
}

/// Whether a listening custom view of `surface` is composing.
pub(crate) fn custom_composing(surface: &Surface, view: &NshView) -> bool {
    surface
        .keyboard
        .custom_ime
        .borrow()
        .as_ref()
        .is_some_and(|ime| ime.view == *view)
}

/// The marked text a listening custom view of `surface` composes.
pub(crate) fn custom_marked(surface: &Surface, view: &NshView) -> Option<String> {
    surface
        .keyboard
        .custom_ime
        .borrow()
        .as_ref()
        .and_then(|ime| (ime.view == *view).then(|| ime.text.clone()))
}

fn take_if_owner(surface: &Surface, view: &NshView) -> bool {
    let mut slot = surface.keyboard.custom_ime.borrow_mut();
    let mine = slot.as_ref().is_some_and(|ime| ime.view == *view);
    if mine {
        *slot = None;
    }
    mine
}

fn send_custom_composition(surface: &Surface, view: &NshView, composing: bool, text: &str) {
    if view
        .state()
        .events
        .contains(nsh_core::EventKind::CompositionChange)
    {
        surface.event(
            view.id(),
            nsh_core::EventKind::CompositionChange,
            nsh_core::EventPayload::Map(vec![
                ("composing", nsh_core::PayloadValue::Bool(composing)),
                ("text", nsh_core::PayloadValue::Str(text.to_owned())),
            ]),
        );
    }
}

/// The input method marked `text` in `view`: reports its composition
/// starting or changing, or ending when `text` is empty.
pub(crate) fn custom_set_marked(surface: &Surface, view: &NshView, text: &str) {
    if text.is_empty() {
        custom_end(surface, view);
        return;
    }
    let (previous, changed) = {
        let mut slot = surface.keyboard.custom_ime.borrow_mut();
        match slot.as_mut() {
            Some(ime) if ime.view == *view && ime.text == text => (None, false),
            Some(ime) if ime.view == *view => {
                ime.text = text.to_owned();
                (None, true)
            }
            Some(ime) => {
                let prev_view = ime.view.clone();
                *ime = CustomIme {
                    view: view.clone(),
                    text: text.to_owned(),
                };
                (Some(prev_view), true)
            }
            None => {
                *slot = Some(CustomIme {
                    view: view.clone(),
                    text: text.to_owned(),
                });
                (None, true)
            }
        }
    };
    if let Some(prev_view) = previous {
        send_custom_composition(surface, &prev_view, false, "");
    }
    if changed {
        send_custom_composition(surface, view, true, text);
    }
}

/// The input method committed `text` in `view`: reports it as
/// `onTextInput`, then the composition's end if one was active.
pub(crate) fn custom_insert(surface: &Surface, view: &NshView, text: &str) {
    let was_composing = take_if_owner(surface, view);
    if !text.is_empty() {
        surface.event(
            view.id(),
            nsh_core::EventKind::TextInput,
            nsh_core::EventPayload::Map(vec![(
                "text",
                nsh_core::PayloadValue::Str(text.to_owned()),
            )]),
        );
    }
    if was_composing {
        send_custom_composition(surface, view, false, "");
    }
}

/// The input method finished `view`'s composition with its text as it is
/// (`unmarkText`): the marked text is committed as if it were inserted.
pub(crate) fn custom_finish(surface: &Surface, view: &NshView) {
    if let Some(text) = custom_marked(surface, view) {
        custom_insert(surface, view, &text);
    }
}

/// Ends `view`'s custom composition if one is active (when AppKit already
/// cleared its marked text), reporting its end exactly once.
pub(crate) fn custom_end(surface: &Surface, view: &NshView) {
    if take_if_owner(surface, view) {
        send_custom_composition(surface, view, false, "");
    }
}

/// Cancels `view`'s active custom composition (blur, handler removal, view
/// removal, or Escape), discarding AppKit's marked-text session and reporting
/// its end exactly once.
pub(crate) fn custom_cancel_view(surface: &Surface, view: &NshView) {
    if take_if_owner(surface, view) {
        view.discard_marked_text();
        send_custom_composition(surface, view, false, "");
    }
}

/// Cancels whatever custom composition `surface` has in progress (its
/// window left the focus or the surface stopped), discarding AppKit's
/// marked-text session and reporting its end exactly once.
pub(crate) fn custom_cancel(surface: &Surface) {
    let ended = surface.keyboard.custom_ime.borrow_mut().take();
    if let Some(CustomIme { view, .. }) = ended {
        view.discard_marked_text();
        send_custom_composition(surface, &view, false, "");
    }
}

/// The window of `root` stopped being the key window: a composition in it
/// is cancelled, as when its view loses the focus.
pub(crate) fn custom_window_resigned(surface: &Surface, root: &NshView) {
    let composing = surface
        .keyboard
        .custom_ime
        .borrow()
        .as_ref()
        .map(|ime| ime.view.clone());
    if let Some(view) = composing
        && view.ns().window() == root.ns().window()
    {
        custom_cancel_view(surface, &view);
    }
}

/// `view`'s mounted events changed: a listening view that loses the
/// listener cancels its composition.
pub(crate) fn custom_events_changed(surface: &Surface, view: &NshView) {
    if !custom_listening(view) {
        custom_cancel_view(surface, view);
    }
}

/// `commitComposition`: the marked text stays in place as text (it is in
/// the text JS was told of already) and the input method's session ends,
/// so the end applies a value JS wrote during the composition. Unlike
/// [`commit_marked`] it inserts nothing: an edit would leave that value
/// stale.
pub(crate) fn commit_composition(view: &NshView) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    let Some(editor) = input
        .editor
        .borrow()
        .editing()
        .and_then(|e| e.downcast::<NSTextView>().ok())
    else {
        return;
    };
    if !editor.hasMarkedText() {
        return;
    }
    if let Some(context) = editor.inputContext() {
        context.discardMarkedText();
    }
    editor.unmarkText();
    input.cx.composition_changed();
}

/// Ends editing and gives the keyboard focus to the root `window` shows,
/// or leaves it in the overlay panel the field edits in
/// ([`crate::input::release_focus`]). The window takes it first: the root
/// refuses it while a field edits during a click (`input::down` decides
/// where a click leaves it).
pub(crate) fn to_root(window: &objc2_app_kit::NSWindow, surface: &Surface) {
    crate::popup::make_first_responder(window, None);
    crate::input::release_focus(surface, window);
}

/// Whether one of the surface's inputs has the keyboard focus in the window
/// of the event being handled (a click elsewhere leaves it there, as
/// desktops do).
pub(crate) fn editing(surface: &Surface) -> bool {
    editing_in(&crate::input::event_root(surface))
}

/// Whether scrolling `view` (with inputs in its subtree) has to move its
/// bounds on every step rather than its layer (`crate::scroll`): an input
/// under it is being edited (or composing), whose caret and input method
/// window follow AppKit's geometry, or a pad is hosted above transforms
/// ([`lifted`]), possibly outside `view`, where the layer does not carry
/// it.
///
/// A keyboard sink ([`is_idle_sink`]: the hidden text view a RichEditor or
/// an Editor types through) is the exception while it composes nothing:
/// it draws no caret and nothing reads its geometry until an input method
/// does, so it rides the transform like an input at rest (nsh#5621, where
/// a focused editor in an outer scroll view walked the whole document's
/// views per step). An input method's first query commits the offset
/// ([`commit_for_input_method`]) and its composition scrolls live.
pub(crate) fn needs_live_bounds(surface: &Surface, view: &NshView) -> bool {
    surface.inputs_lifted.get() || edited_in(view).is_some_and(|text| !is_idle_sink(&text))
}

/// Whether an input under `root` has its window's keyboard focus.
pub(crate) fn editing_in(root: &NshView) -> bool {
    edited_in(root).is_some()
}

/// The text view under `root` that has its window's keyboard focus.
fn edited_in(root: &NshView) -> Option<Retained<NSTextView>> {
    let root = root.ns();
    let responder = root
        .window()
        .and_then(|w| crate::popup::focus_window(&w).firstResponder())?;
    let text = responder.downcast::<NSTextView>().ok()?;
    crate::view::is_descendant(&text, root).then_some(text)
}

/// Whether `text` is a multiline input with no caret (`caret={false}`, the
/// keyboard sink of a RichEditor or an Editor, which draw their own) that
/// composes nothing: what it shows does not depend on AppKit's geometry
/// being current.
fn is_idle_sink(text: &NSTextView) -> bool {
    let Some(area) = text.downcast_ref::<TextArea>() else {
        return false;
    };
    !text.hasMarkedText()
        && area
            .ivars()
            .get()
            .and_then(|cx| cx.input.upgrade())
            .is_some_and(|input| input.config.borrow().caret_hidden)
}

/// Puts the scroll offsets around `area` into AppKit's geometry before an
/// input method reads it (the rect it opens its candidates at, a
/// composition starting): a keyboard sink scrolled by layer transforms
/// alone ([`needs_live_bounds`]) is not where AppKit has it meanwhile.
/// Nothing to do for the views that scroll live. The other geometry
/// queries (`characterIndexForPoint:`, the visible-rect ones of the input
/// source indicator) still read the uncommitted bounds until the trailing
/// commit: the sink is invisible and has no caret to point at.
fn commit_for_input_method(area: &TextArea) {
    if let Some(view) = area
        .ivars()
        .get()
        .and_then(|cx| cx.view.load())
        .and_then(|v| NshView::from_ns(&v))
    {
        crate::scroll::commit_ancestors(&view);
    }
}

/// Clips a replacement to the characters left by the selected range.
fn fitting_text<'a>(
    text: &'a str,
    editor: &NSTextView,
    range: NSRange,
    max: Option<u32>,
) -> &'a str {
    let Some(max) = max else { return text };
    let string = editor.string();
    let all = string.length();
    let start = range.location.min(all);
    let end = range.location.saturating_add(range.length).min(all);
    let kept = char_len(&input_text(&string, NSRange::new(0, start)))
        + char_len(&input_text(&string, NSRange::new(end, all - end)));
    clip_chars(text, (max as usize).saturating_sub(kept))
}

/// The range `start..end` of `string` without cutting a character it starts or
/// ends in (an emoji is two UTF-16 units or more): a range takes the whole
/// character, a caret goes before it.
fn whole_characters(string: &NSString, start: usize, end: usize) -> (usize, usize) {
    let around = |at: usize| {
        if at < string.length() {
            string.rangeOfComposedCharacterSequenceAtIndex(at)
        } else {
            NSRange::new(at, 0)
        }
    };
    let first = around(start).location;
    if start == end {
        return (first, first);
    }
    let last = around(end);
    let end = if last.location < end { last.end() } else { end };
    (first, end)
}

/// Inserts text into a field that is not edited, which has neither an editor
/// nor an undo history: over the selection the app set since, else the one it
/// had when its editing ended, else at the end. The caret goes after the text,
/// for the next insertion and the next focus.
fn insert_unedited(input: &InputState, field: &NSTextField, text: &str) {
    let (editable, max) = {
        let config = input.config.borrow();
        (config.editable, config.max_length)
    };
    if !editable {
        return;
    }
    let string = field.stringValue();
    let len = string.length();
    let (start, end) = input
        .pending_selection
        .get()
        .or(input.left_selection.get())
        .map_or((len, len), |(start, end)| {
            let start = (start as usize).min(len);
            whole_characters(&string, start, (end as usize).clamp(start, len))
        });
    let text = nsh_core::text_edit::pasted(text, false);
    let before = input_text(&string, NSRange::new(0, start));
    let after = input_text(&string, NSRange::new(end, len - end));
    let text = match max {
        Some(max) => {
            let kept = char_len(&before) + char_len(&after);
            clip_chars(&text, (max as usize).saturating_sub(kept))
        }
        None => &text,
    };
    if text.is_empty() && start == end {
        return;
    }
    let caret = (start + utf16_len(text)) as u32;
    input.replace_text(&format!("{before}{text}{after}"));
    input.pending_selection.set(Some((caret, caret)));
    input.cx.changed();
}

/// Inserts the paste an app allowed into the field editor or text area as one undoable edit.
pub(crate) fn insert_text(view: &NshView, text: &str) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    let native = input.editor.borrow().clone();
    let Some(editor) = native.editing() else {
        if let Editor::Line { field, .. } = &native {
            insert_unedited(&input, field, text);
        }
        return;
    };
    let Ok(editor) = editor.downcast::<NSTextView>() else {
        return;
    };
    if !editor.isEditable() || editor.hasMarkedText() {
        return;
    }
    let range = editor.selectedRange();
    let (multiline, max) = {
        let config = input.config.borrow();
        (config.multiline, config.max_length)
    };
    let text = nsh_core::text_edit::pasted(text, multiline);
    let replacement = NSString::from_str(fitting_text(&text, &editor, range, max));
    if replacement.length() == 0 && range.length == 0 {
        return;
    }
    // The edit is already clipped. Keep it out of keyboard handling and
    // separate from typing on either side in the undo manager.
    editor.breakUndoCoalescing();
    input.clipping.set(true);
    if editor.shouldChangeTextInRange_replacementString(range, Some(&replacement)) {
        editor.replaceCharactersInRange_withString(range, &replacement);
        editor.didChangeText();
    }
    input.clipping.set(false);
    editor.breakUndoCoalescing();
}

/// Pastes into input `view` as the user's paste does (`paste:`, reported
/// as `onPaste`): an edit menu's Paste. Nothing while it is not edited.
pub(crate) fn paste(view: &NshView) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    let Some(editor) = input.editor.borrow().editing() else {
        return;
    };
    // SAFETY: NSText's action method, with no sender.
    let _: () = unsafe { msg_send![&*editor, paste: None::<&AnyObject>] };
}

/// `setSelection` paired with a deferred `InputValue` from the same batch.
pub(crate) fn set_selection_for_pending_value(view: &NshView, start: u32, end: u32) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    if let Some(pending) = input.pending_value.borrow_mut().as_mut() {
        pending.selection = Some((start, end));
        input.pending_selection.set(None);
        return;
    }
    set_selection(view, start, end);
}

/// `setSelection` (UTF-16 offsets).
pub(crate) fn set_selection(view: &NshView, start: u32, end: u32) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    let editor = input.editor.borrow();
    let composing = editor
        .editing()
        .and_then(|ed| ed.downcast::<NSTextView>().ok())
        .is_some_and(|text| text.hasMarkedText())
        || input.composition.borrow().is_some();
    if composing {
        if let Some(pending) = input.pending_value.borrow_mut().as_mut() {
            pending.selection = None;
        }
        input.pending_selection.set(Some((start, end)));
        return;
    }
    let selected = editor.select(start, end);
    if !selected {
        // A field only has a selection while it is edited.
        input.pending_selection.set(Some((start, end)));
    }
    input.cx.caret_later();
}

/// Puts `view`'s caret where a click at `at` (its coordinates) puts it
/// (`Command::SetSelectionAt`, after the focus a press passed on to the
/// input gave it): nothing while it is not edited.
pub(crate) fn set_selection_at(view: &NshView, at: Point<Points>) {
    let Some(input) = view.state().input.clone() else {
        return;
    };
    let Some(editor) = input.editor.borrow().editing() else {
        return;
    };
    let Some(text) = editor.downcast_ref::<NSTextView>() else {
        return;
    };
    // `selectTextOnFocus`: the focus just selected all of it, as a click's
    // does.
    let all = text.selectedRange();
    if input.config.borrow().select_text_on_focus
        && all.length > 0
        && all.location == 0
        && all.length == text.string().length()
    {
        return;
    }
    let p = text.convertPoint_fromView(NSPoint::new(at.x.0.into(), at.y.0.into()), Some(view.ns()));
    let index = text.characterIndexForInsertionAtPoint(p);
    text.setSelectedRange(NSRange::new(index, 0));
    input.cx.caret_later();
}

/// Sets the `focused` interaction state of `view`, which the core hears
/// whatever the view tracks (`nsh_core::input::reported_states`).
fn set_focused(surface: &Surface, view: &NshView, on: bool) {
    let (id, next) = {
        let mut s = view.state_mut();
        let Some(next) = nsh_core::input::next_states(s.tracked, s.states, state::FOCUSED, on)
        else {
            return;
        };
        s.states = next;
        (s.id, next)
    };
    surface.control(|c| c.set_states(id, next));
}

/// `color` in sRGB.
fn ns_color(color: Color) -> Retained<NSColor> {
    let (r, g, b, a) = color.to_f64();
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a)
}

/// The key an insertion reports (`onKeyPress`).
fn key_of(text: &str) -> &str {
    if text == "\n" || text == "\r" {
        "Enter"
    } else {
        text
    }
}

/// Length of `s` in UTF-16 units.
fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// The editor's UTF-16 range as the text an app receives.
fn input_text(string: &NSString, range: NSRange) -> String {
    // Input methods can leave an unpaired surrogate in their text or marked
    // range. NSString's UTF8String is null then, so its Display conversion
    // cannot be used. Read UTF-16 without changing the native composition.
    let mut units = vec![0; range.length];
    // SAFETY: The caller supplies a range within the string. The buffer has
    // room for every UTF-16 unit, and its pointer is non-null when empty too.
    unsafe {
        string.getCharacters_range(std::ptr::NonNull::new(units.as_mut_ptr()).unwrap(), range);
    }
    String::from_utf16_lossy(&units)
}

/// The focused input of `surface` and the `NSTextView` currently editing it.
fn focused_editor(surface: &Surface) -> Option<(NshView, Rc<InputState>, Retained<NSTextView>)> {
    let window = crate::window::key_root(surface).ns().window()?;
    focused_editor_in(surface, &window)
}

fn focused_editor_in(
    surface: &Surface,
    window: &objc2_app_kit::NSWindow,
) -> Option<(NshView, Rc<InputState>, Retained<NSTextView>)> {
    let responder = crate::popup::focus_window(window).firstResponder()?;
    let object: &AnyObject = &responder;
    let cx = if let Some(area) = object.downcast_ref::<TextArea>() {
        area.ivars().get().cloned()
    } else if let Some(editor) = object.downcast_ref::<FieldEditor>() {
        field_ctx(editor)
    } else if let Some(editor) = object.downcast_ref::<NSTextView>() {
        let delegate = editor.delegate()?;
        let object: &AnyObject = ProtocolObject::as_ref(&*delegate);
        object
            .downcast_ref::<SecureField>()
            .and_then(|field| field.ivars().get().cloned())
    } else {
        None
    }?;
    let (owner_surface, view, input) = cx.get()?;
    if owner_surface.key() != surface.key()
        || !input.focused.get()
        || !view.can_reach()
        || !view.is_within(&crate::navigation::focus_scope_of(surface, window))
    {
        return None;
    }
    let editor = input
        .editor
        .borrow()
        .editing()?
        .downcast::<NSTextView>()
        .ok()?;
    Some((view, input, editor))
}

/// Whether `surface`'s focused input is currently composing marked text.
pub(crate) fn composing_focused(surface: &Surface) -> bool {
    focused_editor(surface).is_some_and(|(view, input, editor)| {
        #[cfg(not(feature = "terminal"))]
        let _ = view;
        #[cfg(feature = "terminal")]
        if !is_replaying(surface) {
            let expected = (view.state().id, surface.focus_generation.get());
            if let Some(active) = FOCUS.with(|f| {
                f.borrow().get(&surface.key()).and_then(|focus| {
                    focus.pending.iter().rev().find_map(|held| match held {
                        Held::TerminalComposition {
                            expected: item_expected,
                            active,
                            ..
                        } if *item_expected == expected => Some(*active),
                        _ => None,
                    })
                })
            }) {
                return active;
            }
        }
        #[cfg(feature = "terminal")]
        if input.terminal_original.borrow().is_some() {
            return true;
        }
        editor.hasMarkedText() || input.composition.borrow().is_some()
    })
}

pub(crate) fn focused_id(surface: &Surface) -> Option<nsh_core::NodeId> {
    focused_editor(surface).map(|(view, _, _)| view.id())
}

/// Whether `surface` has an editable focused input ready to accept text.
pub(crate) fn wants_text(surface: &Surface) -> bool {
    focused_editor(surface)
        .is_some_and(|(_, input, editor)| input.config.borrow().editable && editor.isEditable())
}

// --- Focus fence -------------------------------------------------------------

enum Held {
    NsKey(Retained<NSEvent>),
    MenuPaste {
        window: Retained<objc2_app_kit::NSWindow>,
        plain: bool,
    },
    #[cfg(any(feature = "dev", feature = "terminal"))]
    Paste {
        window: Retained<objc2_app_kit::NSWindow>,
        content: nsh_core::PasteEvent,
    },
    #[cfg(feature = "terminal")]
    TerminalKey {
        window: Retained<objc2_app_kit::NSWindow>,
        key: nsh_terminal::Keystroke,
        down: bool,
        repeat: bool,
        needs_editable: bool,
    },
    #[cfg(feature = "terminal")]
    TerminalComposition {
        expected: (u32, u64),
        commit: String,
        preedit: String,
        selection: NSRange,
        active: bool,
    },
}

#[derive(Default)]
struct Focus {
    auto_focus: Vec<Weak<InputState>>,
    pending: VecDeque<Held>,
    armed: bool,
    after: u64,
    changing: u32,
    replaying: bool,
}

thread_local! {
    static FOCUS: RefCell<FxHashMap<u64, Focus>> = RefCell::default();
}

pub(crate) fn stopped(surface: &Surface) {
    FOCUS.with(|f| {
        if let Some(focus) = f.borrow_mut().get_mut(&surface.key()) {
            focus.auto_focus.clear();
            focus.pending.clear();
            focus.armed = false;
            focus.after = 0;
            focus.changing = 0;
            focus.replaying = false;
        }
    });
}

pub(crate) fn disposed(key: u64) {
    let _ = FOCUS.try_with(|f| f.borrow_mut().remove(&key));
}

fn enter_changing(surface: &Surface) {
    FOCUS.with(|f| {
        let mut map = f.borrow_mut();
        let focus = map.entry(surface.key()).or_default();
        focus.changing = focus.changing.saturating_add(1);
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

fn with_replaying(surface: &Surface, run: impl FnOnce()) {
    let prev = FOCUS.with(|f| {
        let mut map = f.borrow_mut();
        let focus = map.entry(surface.key()).or_default();
        std::mem::replace(&mut focus.replaying, true)
    });
    run();
    FOCUS.with(|f| {
        if let Some(focus) = f.borrow_mut().get_mut(&surface.key()) {
            focus.replaying = prev;
        }
    });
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

pub(crate) fn maybe_disarm(surface: &Surface) {
    if !behind(surface)
        && !has_pending(surface)
        && !has_pending_auto_focus(surface)
        && !is_changing(surface)
    {
        disarm(surface);
    }
}

pub(crate) fn is_armed(surface: &Surface) -> bool {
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

pub(crate) fn has_pending_auto_focus(surface: &Surface) -> bool {
    FOCUS.with(|f| {
        f.borrow().get(&surface.key()).is_some_and(|focus| {
            focus.auto_focus.iter().any(|weak| {
                weak.upgrade()
                    .is_some_and(|input| input.focus_pending.get())
            })
        })
    })
}

fn behind(surface: &Surface) -> bool {
    let after = FOCUS.with(|f| f.borrow().get(&surface.key()).map_or(0, |f| f.after));
    surface.events_handled() < after
}

pub(crate) fn engine_caught_up(surface: &Rc<Surface>) {
    if is_armed(surface) && !behind(surface) {
        flush_pending(surface);
        maybe_disarm(surface);
    }
}

pub(crate) fn removing(surface: &Surface, view: &NshView) {
    cancel_auto_focus(view);
    if let Some((focused, _, _)) = focused_editor(surface)
        && (focused.id() == view.id() || focused.ns().isDescendantOf(view.ns()))
    {
        arm(surface);
    }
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

fn hold_menu_paste(cx: &Ctx, plain: bool) -> bool {
    let Some((surface, view, _)) = cx.get() else {
        return false;
    };
    let Some(window) = view.ns().window() else {
        return false;
    };
    queue_if_unsettled(&surface, || Held::MenuPaste { window, plain })
}

fn replay_menu_paste(surface: &Surface, window: &objc2_app_kit::NSWindow, plain: bool) {
    if crate::window::root_in(surface, window).is_none() {
        return;
    }
    let Some((_, _, editor)) = focused_editor_in(surface, window) else {
        return;
    };
    with_replaying(surface, || {
        // SAFETY: standard NSText paste actions accept a nil sender.
        unsafe {
            if plain {
                let _: () = msg_send![&*editor, pasteAsPlainText: None::<&AnyObject>];
            } else {
                editor.paste(None);
            }
        }
    });
}

pub(crate) fn hold_nsevent(surface: &Rc<Surface>, event: &NSEvent) -> bool {
    if is_replaying(surface) || event.r#type() != NSEventType::KeyDown {
        return false;
    }
    if cfg!(feature = "dev")
        && crate::keymap::keystroke(event).is_some_and(|keystroke| keystroke.reloads(Os::MacOs))
    {
        return false;
    }
    let flags = event.modifierFlags();
    let mods = NSEventModifierFlags::Command
        | NSEventModifierFlags::Control
        | NSEventModifierFlags::Option;
    let code = event.keyCode();
    if code == 53 && !flags.intersects(mods | NSEventModifierFlags::Shift) {
        if !composing_focused(surface) {
            disarm(surface);
        }
        return false;
    }
    let edits = matches!(
        code,
        36 | 76 | 51 | 117 | 48 | 123 | 124 | 125 | 126 | 115 | 119 | 116 | 121
    );
    let function = crate::keymap::function_key(code).is_some();
    let chord = flags.intersects(mods) && !matches!(code, 54..=63);
    let printable = !edits
        && !function
        && !chord
        && code != 53
        && event.characters().is_some_and(|chars| {
            let text = chars.to_string();
            !text.is_empty() && !text.chars().all(char::is_control)
        });
    if !(edits || function || chord || printable) {
        return false;
    }
    queue_if_unsettled(surface, || Held::NsKey(Retained::from(event)))
}

fn replay_nsevent(surface: &Rc<Surface>, event: &NSEvent) {
    let Some(window) = event
        .window(surface.mtm)
        .filter(|window| crate::window::root_in(surface, window).is_some())
    else {
        return;
    };
    with_replaying(surface, || {
        if crate::keymap::fires_now(surface, event) {
            return;
        }
        let flags = event.modifierFlags();
        if flags.contains(NSEventModifierFlags::Command) {
            if window.performKeyEquivalent(event) {
                return;
            }
            let app = NSApplication::sharedApplication(surface.mtm);
            if window.isKeyWindow()
                && app
                    .mainMenu()
                    .is_some_and(|menu| menu.performKeyEquivalent(event))
            {
                return;
            }
            if !flags.intersects(NSEventModifierFlags::Control | NSEventModifierFlags::Option)
                && let Some((_, input, editor)) = focused_editor_in(surface, &window)
                && let Some(chars) = event.charactersIgnoringModifiers()
            {
                let key = chars.to_string();
                let secure = input.config.borrow().secure;
                // SAFETY: standard NSText / NSUndoManager actions accept a nil sender.
                unsafe {
                    match key.as_str() {
                        "a" => {
                            editor.selectAll(None);
                            return;
                        }
                        "c" if !secure => {
                            editor.copy(None);
                            return;
                        }
                        "x" if !secure => {
                            editor.cut(None);
                            return;
                        }
                        "v" => {
                            editor.paste(None);
                            return;
                        }
                        "z" => {
                            if let Some(undo) = editor.undoManager() {
                                if flags.contains(NSEventModifierFlags::Shift) {
                                    undo.redo();
                                } else {
                                    undo.undo();
                                }
                            }
                            return;
                        }
                        _ => {}
                    }
                }
            }
        }
        window.sendEvent(event);
    });
}

#[cfg(feature = "terminal")]
pub(crate) fn hold_terminal_key(
    surface: &Rc<Surface>,
    window: &objc2_app_kit::NSWindow,
    key: &nsh_terminal::Keystroke,
    down: bool,
    repeat: bool,
) -> bool {
    if is_replaying(surface) || !is_armed(surface) {
        return false;
    }
    let m = key.modifiers;
    if down && key.key == "escape" && !m.control && !m.alt && !m.shift && !m.platform {
        if !composing_focused(surface) {
            disarm(surface);
        }
        return false;
    }
    let edits = matches!(
        key.key.as_str(),
        "enter"
            | "return"
            | "backspace"
            | "delete"
            | "tab"
            | "left"
            | "right"
            | "up"
            | "down"
            | "home"
            | "end"
            | "pageup"
            | "pagedown"
    );
    let function = key
        .key
        .strip_prefix('f')
        .and_then(|n| n.parse::<usize>().ok())
        .is_some_and(|n| (1..=20).contains(&n));
    let chord = m.control || m.alt || m.platform;
    let printable = !edits
        && !function
        && !chord
        && key.key != "escape"
        && (key
            .key_char
            .as_deref()
            .is_some_and(|s| !s.is_empty() && !s.chars().all(char::is_control))
            || key.key == "space"
            || (key.key.chars().count() == 1 && !key.key.chars().all(char::is_control)));
    if down && !(edits || function || chord || printable) {
        return false;
    }
    let waiting_for_engine =
        behind(surface) || has_pending_auto_focus(surface) || is_changing(surface);
    FOCUS.with(|f| {
        let mut map = f.borrow_mut();
        let Some(focus) = map.get_mut(&surface.key()) else {
            return false;
        };
        if focus.pending.is_empty() && !waiting_for_engine {
            return false;
        }
        if !down
            && !focus
                .pending
                .iter()
                .rev()
                .find_map(|held| match held {
                    Held::TerminalKey {
                        key: prev,
                        down: prev_down,
                        ..
                    } if prev.key == key.key => Some(*prev_down),
                    _ => None,
                })
                .unwrap_or(false)
        {
            return false;
        }
        focus.pending.push_back(Held::TerminalKey {
            window: Retained::from(window),
            key: key.clone(),
            down,
            repeat,
            needs_editable: down && printable,
        });
        true
    })
}

fn flush_pending(surface: &Rc<Surface>) {
    if !is_armed(surface) && !wants_text(surface) {
        disarm(surface);
    }
    let mut taken = false;
    loop {
        if behind(surface) || is_changing(surface) || has_pending_auto_focus(surface) {
            return;
        }
        let next = FOCUS.with(|f| {
            f.borrow_mut()
                .get_mut(&surface.key())
                .and_then(|focus| focus.pending.pop_front())
        });
        let Some(next) = next else {
            break;
        };
        // Once autofocus has settled, desktop AppKit keys and menu pastes must
        // drain rather than stranding subsequent input behind an unreachable
        // target; terminal/dev inputs keep their stranded-target contract.
        let wait_for_editable = match &next {
            Held::NsKey(_) | Held::MenuPaste { .. } => false,
            #[cfg(any(feature = "dev", feature = "terminal"))]
            Held::Paste { .. } => true,
            #[cfg(feature = "terminal")]
            Held::TerminalKey { needs_editable, .. } => *needs_editable,
            #[cfg(feature = "terminal")]
            Held::TerminalComposition { .. } => true,
        };
        if wait_for_editable && !wants_text(surface) {
            if is_armed(surface) {
                FOCUS.with(|f| {
                    f.borrow_mut()
                        .entry(surface.key())
                        .or_default()
                        .pending
                        .push_front(next);
                });
            }
            return;
        }
        match next {
            Held::NsKey(event) => replay_nsevent(surface, &event),
            Held::MenuPaste { window, plain } => replay_menu_paste(surface, &window, plain),
            #[cfg(any(feature = "dev", feature = "terminal"))]
            Held::Paste { window, content } => {
                with_replaying(surface, || {
                    let _ = paste_content(&window, &content);
                });
            }
            #[cfg(feature = "terminal")]
            Held::TerminalKey {
                window,
                key,
                down,
                repeat,
                ..
            } => {
                with_replaying(surface, || {
                    let _ = crate::terminal::dispatch_terminal_key(
                        surface, &window, &key, down, repeat,
                    );
                });
            }
            #[cfg(feature = "terminal")]
            Held::TerminalComposition {
                expected,
                commit,
                preedit,
                selection,
                active,
            } => {
                if terminal_editor(surface).map(|(id, _)| id) == Some(expected.0)
                    && surface.focus_generation.get() == expected.1
                {
                    with_replaying(surface, || {
                        let _ = terminal_compose(surface, &commit, &preedit, selection, active);
                    });
                }
            }
        }
        taken = true;
    }
    if taken && !behind(surface) && !has_pending_auto_focus(surface) && !is_changing(surface) {
        disarm(surface);
    }
}

/// The focused native editor and its owning node, including window field editors.
#[cfg(feature = "terminal")]
pub(crate) fn terminal_editor(surface: &Surface) -> Option<(u32, Retained<NSTextView>)> {
    let (view, input, editor) = focused_editor(surface)?;
    if !input.config.borrow().editable || !editor.isEditable() {
        return None;
    }
    Some((view.state().id, editor))
}

#[cfg(feature = "terminal")]
pub(crate) fn terminal_caret(surface: &Surface) -> Option<Bounds<Points>> {
    let (_, editor) = terminal_editor(surface)?;
    let range = editor.selectedRange();
    terminal_input_rect(surface, &editor, range.location + range.length)
}

/// Reads a focused editor without exposing secure input content.
#[cfg(feature = "terminal")]
pub(crate) fn terminal_text(surface: &Surface) -> Option<String> {
    let (id, editor) = terminal_editor(surface)?;
    let mounter = surface.mounter.borrow();
    let view = mounter.views.get(&id)?;
    let input = view.state().input.clone()?;
    if input.config.borrow().secure {
        return None;
    }
    Some(editor.string().to_string())
}

#[cfg(feature = "terminal")]
pub(crate) fn terminal_focused_editor(
    surface: &Surface,
) -> Option<(Retained<NSTextView>, bool, bool)> {
    let (_, input, editor) = focused_editor(surface)?;
    let config = input.config.borrow();
    let editable = config.editable && editor.isEditable();
    Some((editor, editable, config.secure))
}

#[cfg(feature = "terminal")]
fn terminal_cancel_input(input: &InputState) {
    let original = input.terminal_original.borrow_mut().take();
    let Some(range) = original else {
        return;
    };
    input.applying.set(true);
    let editor = input.editor.borrow().clone();
    if let Some(text) = editor
        .editing()
        .and_then(|text| text.downcast::<NSTextView>().ok())
    {
        text.unmarkText();
    }
    input.clear_undo(&editor);
    editor.set_text(&input.known.borrow());
    if !editor.select(
        range.location as u32,
        (range.location + range.length) as u32,
    ) {
        input.pending_selection.set(Some((
            range.location as u32,
            (range.location + range.length) as u32,
        )));
    }
    input.applying.set(false);
    input.update_placeholder();
}

#[cfg(feature = "terminal")]
pub(crate) fn terminal_compose_admitted(
    surface: &Rc<Surface>,
    commit: &str,
    preedit: &str,
    selection: NSRange,
    active: bool,
) -> bool {
    let Some((id, _)) = terminal_editor(surface) else {
        return false;
    };
    if commit.is_empty() && preedit.is_empty() && !active && !has_pending(surface) {
        return terminal_compose(surface, commit, preedit, selection, active);
    }
    let expected = (id, surface.focus_generation.get());
    if queue_if_unsettled(surface, || Held::TerminalComposition {
        expected,
        commit: commit.to_owned(),
        preedit: preedit.to_owned(),
        selection,
        active,
    }) {
        return true;
    }
    terminal_compose(surface, commit, preedit, selection, active)
}

#[cfg(feature = "terminal")]
pub(crate) fn terminal_compose(
    surface: &Surface,
    commit: &str,
    preedit: &str,
    selection: NSRange,
    active: bool,
) -> bool {
    let Some((id, editor)) = terminal_editor(surface) else {
        return false;
    };
    let input = {
        let mounter = surface.mounter.borrow();
        let Some(view) = mounter.views.get(&id) else {
            return false;
        };
        let Some(input) = view.state().input.clone() else {
            return false;
        };
        input
    };
    let events_before = surface.events_sent();
    let replacement = NSRange::new(isize::MAX as usize, 0);
    if !commit.is_empty() {
        terminal_cancel_input(&input);
        // SAFETY: NSString is a valid NSTextInputClient insertion; NSNotFound replaces the mark/selection.
        let _: () = unsafe {
            msg_send![&*editor, insertText: &*NSString::from_str(commit), replacementRange: replacement]
        };
    }
    if active {
        if input.terminal_original.borrow().is_none() {
            *input.terminal_original.borrow_mut() = Some(editor.selectedRange());
        }
        // Preedit is native visual/editing state, not committed application text.
        input.applying.set(true);
        // SAFETY: the caller validated the UTF-16 range in preedit; NSString conforms to the text input contract.
        let _: () = unsafe {
            msg_send![&*editor, setMarkedText: &*NSString::from_str(preedit), selectedRange: selection, replacementRange: replacement]
        };
        input.applying.set(false);
        input.cx.composition_changed();
    } else {
        if commit.is_empty() {
            terminal_cancel_input(&input);
        }
        editor.unmarkText();
        input.cx.composition_changed();
        if surface.events_sent() > events_before {
            arm(surface);
        }
    }
    true
}

#[cfg(feature = "terminal")]
pub(crate) fn terminal_candidate(surface: &Surface) -> Option<Bounds<Points>> {
    let (_, editor) = terminal_editor(surface)?;
    if !editor.hasMarkedText() {
        return terminal_caret(surface);
    }
    terminal_input_rect(surface, &editor, editor.markedRange().location)
}

// Ask the input client, not the strict TextKit query: a rich editor's
// narrow sink can wrap out of view while its IME anchor stays at the caret.
#[cfg(feature = "terminal")]
fn terminal_input_rect(
    surface: &Surface,
    editor: &NSTextView,
    location: usize,
) -> Option<Bounds<Points>> {
    let window = editor.window()?;
    let at = NSRange::new(location, 0);
    // SAFETY: no actual range is requested from AppKit.
    let screen = unsafe { editor.firstRectForCharacterRange_actualRange(at, std::ptr::null_mut()) };
    let rect = surface
        .root
        .ns()
        .convertRect_fromView(window.convertRectFromScreen(screen), None);
    Some(Bounds::new(
        Point::new(px(rect.origin.x as f32), px(rect.origin.y as f32)),
        Size::new(
            px((rect.size.width as f32).max(1.0)),
            px(rect.size.height as f32),
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_text_preserves_unicode_and_replaces_incomplete_surrogates() {
        let string = NSString::from_str("a😀かな");
        for (range, expected) in [
            (NSRange::new(0, 5), "a😀かな"),
            (NSRange::new(1, 2), "😀"),
            (NSRange::new(1, 1), "�"),
            (NSRange::new(2, 1), "�"),
            (NSRange::new(3, 2), "かな"),
            (NSRange::new(5, 0), ""),
        ] {
            assert_eq!(input_text(&string, range), expected);
        }
    }

    #[test]
    fn input_text_accepts_an_edit_with_unpaired_surrogates() {
        let mut units = [0x306b, 0xd800, 0x307b, 0xdc00];
        // SAFETY: The initialized buffer contains units.len() UTF-16 units.
        // NSString accepts unpaired surrogates, as AppKit's editor does.
        let string = unsafe {
            NSString::initWithCharacters_length(
                NSString::alloc(),
                std::ptr::NonNull::new(units.as_mut_ptr()).unwrap(),
                units.len(),
            )
        };
        assert_eq!(input_text(&string, NSRange::new(0, 4)), "に�ほ�");
    }

    #[test]
    fn single_line_placeholder_matches_native_editor_metrics() {
        let font = objc2_app_kit::NSFont::systemFontOfSize(16.0);
        for line_height in [0.0, 16.0, 24.0, 32.0] {
            let mut config = InputConfig::default();
            config.placeholder.push_str("Placeholder");
            config.style.line_height = px(line_height);
            for align in [
                NSTextAlignment::Left,
                NSTextAlignment::Center,
                NSTextAlignment::Right,
            ] {
                let text = placeholder(&config, &font, align);
                // SAFETY: index zero is in the nonempty attributed string;
                // no effective range is requested.
                let style = unsafe {
                    text.attribute_atIndex_effectiveRange(
                        NSParagraphStyleAttributeName,
                        0,
                        std::ptr::null_mut(),
                    )
                }
                .unwrap()
                .downcast::<objc2_app_kit::NSParagraphStyle>()
                .unwrap();
                assert_eq!(style.alignment(), align);
                assert_eq!(style.lineBreakMode(), NSLineBreakMode::ByClipping);
                assert_eq!(style.minimumLineHeight(), 0.0);
                assert_eq!(style.maximumLineHeight(), 0.0);
            }
        }
    }

    #[test]
    fn single_line_placeholder_carries_letter_spacing() {
        let font = objc2_app_kit::NSFont::systemFontOfSize(16.0);
        let kern_at = |text: &NSAttributedString, index: usize| {
            // SAFETY: the index is in the nonempty attributed string; no
            // effective range is requested.
            unsafe {
                text.attribute_atIndex_effectiveRange(
                    NSKernAttributeName,
                    index,
                    std::ptr::null_mut(),
                )
            }
            .and_then(|value| {
                // SAFETY: the attribute is an NSNumber when it is ours.
                value.downcast_ref::<NSNumber>().map(NSNumber::doubleValue)
            })
        };
        let off = nsh_core::FontFeatureSettings::new(&[(*b"kern", 0)]).unwrap();
        for (features, spacing, expected) in [
            (Default::default(), Points(2.5), Some(2.5)),
            (off, Points::ZERO, Some(0.0)),
            (off, Points(2.5), Some(2.5)),
            (Default::default(), Points::ZERO, None),
        ] {
            let mut config = InputConfig::default();
            config.placeholder.push_str("Placeholder");
            config.style.letter_spacing = spacing;
            config.style.font_feature_settings = features;
            let text = placeholder(&config, &font, NSTextAlignment::Left);
            assert_eq!(kern_at(&text, 0), expected, "{spacing:?}");
            assert_eq!(kern_at(&text, 10), expected, "{spacing:?}");
        }
    }

    #[test]
    fn letter_spacing_reaches_existing_text_and_zero_removes_it() {
        let storage = NSTextStorage::new();
        storage.replaceCharactersInRange_withString(NSRange::new(0, 0), &NSString::from_str("abc"));
        let all = NSRange::new(0, storage.length());
        let kern_at = |index: usize| {
            // SAFETY: the index is in the storage; no effective range is
            // requested.
            unsafe {
                storage.attribute_atIndex_longestEffectiveRange_inRange(
                    NSKernAttributeName,
                    index,
                    std::ptr::null_mut(),
                    all,
                )
            }
            .and_then(|value| {
                // SAFETY: the attribute is an NSNumber when it is ours.
                value.downcast_ref::<NSNumber>().map(NSNumber::doubleValue)
            })
        };
        assert_eq!(kern_at(0), None);
        apply_storage_kern(&storage, all, Some(Points(2.5)));
        assert_eq!(kern_at(0), Some(2.5));
        assert_eq!(kern_at(2), Some(2.5));
        // Explicit zero disables kerning; a reset removes the attribute.
        apply_storage_kern(&storage, all, Some(Points::ZERO));
        assert_eq!(kern_at(0), Some(0.0));
        assert_eq!(kern_at(2), Some(0.0));
        apply_storage_kern(&storage, all, None);
        assert_eq!(kern_at(0), None);
        assert_eq!(kern_at(2), None);
    }

    #[test]
    fn matching_letter_spacing_across_other_attributes_does_not_edit_storage() {
        let storage = NSTextStorage::new();
        storage.replaceCharactersInRange_withString(NSRange::new(0, 0), &NSString::from_str("abc"));
        let all = NSRange::new(0, storage.length());
        apply_storage_kern(&storage, all, Some(Points(2.5)));
        // SAFETY: a foreground color on the middle character of "abc".
        unsafe {
            storage.addAttribute_value_range(
                NSForegroundColorAttributeName,
                &NSColor::redColor(),
                NSRange::new(1, 1),
            );
        }
        storage.beginEditing();
        apply_storage_kern(&storage, all, Some(Points(2.5)));
        let edits = storage.editedMask();
        storage.endEditing();
        assert!(
            edits.is_empty(),
            "unchanged letter spacing was rewritten: {edits:?}"
        );
    }

    #[test]
    fn a_line_height_above_the_fonts_goes_around_the_text() {
        let line = LineBox::new(24.0, 18.0);
        assert_eq!(
            line,
            LineBox {
                fragment: 18.0,
                spacing: 6.0,
                inset: 3.0,
            }
        );
        let style = paragraph(line, NSTextAlignment::Left, NSWritingDirection::Natural);
        assert_eq!(style.alignment(), NSTextAlignment::Left);
        assert_eq!(style.baseWritingDirection(), NSWritingDirection::Natural);
        assert_eq!(style.minimumLineHeight(), 18.0);
        assert_eq!(style.maximumLineHeight(), 18.0);
        assert_eq!(style.lineSpacing(), 6.0);
    }

    #[test]
    fn a_line_height_below_the_fonts_clips_the_lines() {
        let line = LineBox::new(16.0, 18.0);
        assert_eq!(line.fragment, 16.0);
        assert_eq!(line.spacing, 0.0);
        assert_eq!(line.inset, 0.0);
    }

    #[test]
    fn matching_paragraph_style_across_other_attributes_does_not_edit_storage() {
        let storage = NSTextStorage::new();
        storage.replaceCharactersInRange_withString(NSRange::new(0, 0), &NSString::from_str("abc"));
        let all = NSRange::new(0, storage.length());
        let style = paragraph(
            LineBox::new(22.0, 17.0),
            NSTextAlignment::Left,
            NSWritingDirection::Natural,
        );
        apply_storage_paragraph(&storage, all, &style);
        // SAFETY: a foreground color on the middle character of "abc".
        unsafe {
            storage.addAttribute_value_range(
                NSForegroundColorAttributeName,
                &NSColor::redColor(),
                NSRange::new(1, 1),
            );
        }
        storage.beginEditing();
        apply_storage_paragraph(&storage, all, &style);
        let edits = storage.editedMask();
        storage.endEditing();
        assert!(
            edits.is_empty(),
            "unchanged paragraph was rewritten: {edits:?}"
        );
    }

    #[test]
    fn matching_locale_across_other_attributes_does_not_edit_storage() {
        let storage = NSTextStorage::new();
        storage
            .replaceCharactersInRange_withString(NSRange::new(0, 0), &NSString::from_str("直骨海"));
        let all = NSRange::new(0, storage.length());
        let key = language_attr_key();
        let ja = NSString::from_str("ja");
        let zh = NSString::from_str("zh-CN");
        apply_storage_locale(&storage, all, &key, Some(&ja));
        // SAFETY: a foreground color on the middle character splits attribute runs.
        unsafe {
            storage.addAttribute_value_range(
                NSForegroundColorAttributeName,
                &NSColor::redColor(),
                NSRange::new(1, 1),
            );
        }
        storage.beginEditing();
        apply_storage_locale(&storage, all, &key, Some(&ja));
        let edits = storage.editedMask();
        storage.endEditing();
        assert!(
            edits.is_empty(),
            "unchanged locale was rewritten: {edits:?}"
        );

        apply_storage_locale(&storage, all, &key, Some(&zh));
        let mut effective = NSRange::new(0, 0);
        // SAFETY: `all` covers `storage`.
        let got = unsafe {
            storage.attribute_atIndex_longestEffectiveRange_inRange(&key, 0, &mut effective, all)
        };
        assert_eq!(effective, all);
        assert_eq!(
            got.as_deref().and_then(|v| v.downcast_ref::<NSString>()),
            Some(&*zh)
        );

        // Removing a partial language run on a leading slice still clears the rest.
        storage.removeAttribute_range(&key, NSRange::new(0, 1));
        apply_storage_locale(&storage, all, &key, None);
        // SAFETY: `all` covers `storage`.
        let cleared = unsafe {
            storage.attribute_atIndex_longestEffectiveRange_inRange(&key, 0, &mut effective, all)
        };
        assert_eq!(effective, all);
        assert!(cleared.is_none());
    }

    #[test]
    fn no_line_height_leaves_the_fonts_lines() {
        let style = paragraph(
            LineBox::new(0.0, 18.0),
            NSTextAlignment::Left,
            NSWritingDirection::RightToLeft,
        );
        assert_eq!(
            style.baseWritingDirection(),
            NSWritingDirection::RightToLeft
        );
        assert_eq!(style.minimumLineHeight(), 0.0);
        assert_eq!(style.maximumLineHeight(), 0.0);
        assert_eq!(style.lineSpacing(), 0.0);
    }

    #[test]
    fn utf16_length() {
        assert_eq!(utf16_len("a😀"), 3);
    }

    #[test]
    fn keys() {
        assert_eq!(key_of("\n"), "Enter");
        assert_eq!(key_of("x"), "x");
    }

    #[test]
    fn paste_validation_for_listener_accepts_any_type_only_when_listening() {
        let mut paste_events = nsh_core::EventMask::default();
        paste_events.set(EventKind::Paste, true);

        let mut other_events = nsh_core::EventMask::default();
        other_events.set(EventKind::ChangeText, true);

        let custom = NSPasteboard::pasteboardWithUniqueName();
        custom.clearContents();
        custom.setData_forType(
            Some(&objc2_foundation::NSData::with_bytes(br#"{"text":"hi"}"#)),
            &NSString::from_str("com.example.custom-content"),
        );

        let empty = NSPasteboard::pasteboardWithUniqueName();
        empty.clearContents();

        assert!(pastes_for_events(paste_events, &custom));
        assert!(!pastes_for_events(paste_events, &empty));
        assert!(!pastes_for_events(other_events, &custom));
        assert!(!pastes_for_events(nsh_core::EventMask::default(), &custom));

        for pb in [&custom, &empty] {
            // SAFETY: NSPasteboard's method; these private test pasteboards are not used again.
            let _: () = unsafe { msg_send![pb, releaseGlobally] };
        }
    }

    #[test]
    fn reparenting_input_keeps_in_tree_pad_visible_and_hides_lifted_pad() {
        use nsh_core::MountItem;
        use nsh_engine::Environment;
        // SAFETY: detached hierarchy with no windows or event monitors, on this thread.
        let mtm = unsafe { objc2::MainThreadMarker::new_unchecked() };
        let surface = crate::surface::Surface::detached_for_tests(mtm, Environment::default());
        let apply = |items: &[MountItem]| {
            let mut mounter = surface.mounter.borrow_mut();
            for item in items {
                mounter.apply(&surface, item);
            }
        };
        let frame = Bounds::new(
            Point::new(Points(0.0), Points(0.0)),
            Size::new(Points(120.0), Points(40.0)),
        );
        apply(&[
            MountItem::Create {
                id: 10,
                kind: ViewKind::View,
            },
            MountItem::Create {
                id: 11,
                kind: ViewKind::View,
            },
            MountItem::Create {
                id: 12,
                kind: ViewKind::Input,
            },
            MountItem::Insert {
                parent: nsh_core::ROOT_ID,
                child: 10,
                before: None,
            },
            MountItem::Insert {
                parent: nsh_core::ROOT_ID,
                child: 11,
                before: None,
            },
            MountItem::Insert {
                parent: 10,
                child: 12,
                before: None,
            },
            MountItem::Input {
                id: 12,
                config: Box::new(InputConfig::default()),
            },
            MountItem::Frame { id: 10, frame },
            MountItem::Frame { id: 11, frame },
            MountItem::Frame { id: 12, frame },
        ]);
        let input_view = surface
            .mounter
            .borrow()
            .views
            .get(&12)
            .cloned()
            .expect("input");
        let parent_view = surface
            .mounter
            .borrow()
            .views
            .get(&11)
            .cloned()
            .expect("parent");
        let input = input_view.state().input.clone().expect("input state");

        // Simulate a visible in-tree pad (as when hosted in a window) being reparented.
        set_hidden(&input, false);
        apply(&[MountItem::Insert {
            parent: 11,
            child: 12,
            before: None,
        }]);
        assert!(
            !input.pad.isHidden(),
            "in-tree pad must stay visible after reparenting"
        );

        // Simulate a lifted pad leaving its parent: it must still be hidden.
        *input.lift.borrow_mut() = Some(Lift {
            host: objc2::rc::Weak::from(parent_view.ns()),
            anchor: objc2::rc::Weak::from(input_view.ns()),
            rect: frame,
            alpha: 1.0,
        });
        set_hidden(&input, false);
        apply(&[MountItem::Insert {
            parent: 10,
            child: 12,
            before: None,
        }]);
        assert!(
            input.pad.isHidden(),
            "lifted pad must hide when leaving its parent"
        );
    }
}
