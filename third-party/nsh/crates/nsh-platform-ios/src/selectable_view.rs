//! Selectable views (`ViewProps::selectable_view`, `View`'s
//! `selectable`): one selection across the texts of a view's subtree, from
//! text to text, as `nsh_core::selection` models it.
//!
//! `UITextInteraction` selects within one `UITextInput` view, so an area
//! has an interaction of its own, drawn as UIKit draws a text view's: an
//! [`AreaResponder`] (a zero-sized subview of the area at its origin, so
//! its coordinates are the area's) owns the [`SelectionModel`] and the
//! gestures on the area: a long press selects the word under the finger
//! (a drag after it extends by words), two handles (a stem and a round
//! knob in the tint, subviews of the area kept in front) move the ends, a
//! tap clears (a finger that scrolls a scroll view is no tap), and the edit menu (`UIEditMenuInteraction` from iOS 16,
//! `UIMenuController` before) offers Copy and Select All, which the
//! responder answers as the first responder (so do ⌘C and ⌘A on hardware
//! keyboards); the other hardware keys go through the area's raw key path
//! (`KeyDown` / `KeyUp`, capture rules, bubbling to listening ancestors)
//! while it holds the selection, as on the other backends. As in UIKit's text views, the long press plays an impact
//! (the weight of a long press opening a menu) when it selects, and each
//! time a drag moves an end a selection tick.
//! Pointers (Mac Catalyst's mouse, iPad trackpads) select as on the
//! desktops: a press and drag, double and triple clicks, Shift extends; no
//! handles or haptics then.
//!
//! The texts are the area's `TextView`s in document order (subviews depth
//! first; texts with `selectable={false}` stay out), listed again whenever
//! a gesture starts and, while something is selected, after every mount
//! batch and scroll. Each draws its part of the highlight itself
//! (`TextView::set_area_highlight`). Texts in an area have no selection
//! of their own (`TextView::in_selectable_view`). An area inside another
//! is part of the outer one: its own gestures never begin. Becoming first
//! responder resigns any other selection, so a surface shows one.

use std::{
    cell::{Cell, RefCell},
    ptr::NonNull,
};

use block2::RcBlock;
use nsh_core::{
    AttributedText, Bounds, Color, EventKind, EventPayload, NodeId, PayloadValue, Point, Points,
    geometry::{Percentage, bounds, point, px, size},
    selection::{
        Handle, KeptRows, SelectionDocument, SelectionModel, SelectionTexts, TextPosition,
        autoscroll_step, handle_color, highlight_color, marker_of, reading_order, reorder,
    },
};
use nsh_engine::EngineControl;
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject, NSObjectProtocol, Sel},
    sel,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSNumber, NSObject, NSRunLoop, NSRunLoopCommonModes, NSSet, NSString,
};
use objc2_quartz_core::CADisplayLink;
use objc2_ui_kit::{
    UIGestureRecognizer, UIGestureRecognizerDelegate, UIGestureRecognizerState,
    UIImpactFeedbackGenerator, UIImpactFeedbackStyle, UILongPressGestureRecognizer, UIMenu,
    UIMenuElement, UIPanGestureRecognizer, UIPress, UIPressesEvent, UIResponder, UIScrollView,
    UISelectionFeedbackGenerator, UITapGestureRecognizer, UITextField, UITextView, UITouch,
    UITraitEnvironment, UIView,
};

use crate::{native_view::NshView, text_selection::OutsideTap, text_view::TextView};

/// The opacity UIKit highlights a selection with, of the tint (an opaque
/// `selectionColor`; a translucent one is drawn as written).
const HIGHLIGHT_ALPHA: Percentage = Percentage(0.2);
/// A handle's knob (diameter) and stem (width).
const KNOB: CGFloat = 11.0;
const STEM: CGFloat = 2.0;
/// How far a handle takes touches around its stem.
const HANDLE_SLOP: CGFloat = 22.0;
/// Clicks closer than this (seconds, points) count as one double click.
const CLICK_INTERVAL: f64 = 0.5;
const CLICK_DISTANCE: CGFloat = 5.0;
/// `UITouchType`s: a finger, the Pencil, an indirect pointer.
const TOUCH_DIRECT: isize = 0;
const TOUCH_PENCIL: isize = 2;
const TOUCH_POINTER: isize = 3;
/// `UIKeyModifierShift`.
const SHIFT: isize = 1 << 17;

/// One text of an area.
struct Entry {
    view: Retained<TextView>,
    text: std::sync::Arc<AttributedText>,
    /// The content box, in the area's coordinates.
    frame: Bounds<Points>,
    /// The selection hit box, in the area's coordinates.
    hit_frame: Bounds<Points>,
    /// It continues the text before it (`ViewProps::continues_text`).
    continues: bool,
    /// The list marker beside it (`selection::marker_of`).
    marker: Option<String>,
    /// The line of the area's document it shows (`ViewProps::document_line`).
    line: Option<u32>,
}

/// The texts of an area as the model sees them.
#[derive(Default)]
struct AreaTexts {
    area: Option<Retained<UIView>>,
    entries: Vec<Entry>,
    /// Every line the area shows, when it mounts only those in view.
    document: Option<SelectionDocument>,
}

fn cg(p: Point<Points>) -> CGPoint {
    CGPoint::new(p.x.0 as CGFloat, p.y.0 as CGFloat)
}

fn pt(p: CGPoint) -> Point<Points> {
    point(px(p.x as f32), px(p.y as f32))
}

impl SelectionTexts for AreaTexts {
    fn len(&self) -> usize {
        self.entries.len()
    }

    fn content(&self, i: usize) -> &str {
        &self.entries[i].text.text
    }

    fn detected_data(&self, pos: TextPosition) -> Option<std::ops::Range<u32>> {
        let area = self.area.as_ref()?.downcast_ref::<NshView>()?;
        if !area.detect_selection_data() {
            return None;
        }
        crate::data_detector::detect(&self.entries[pos.text].text, pos.offset)
    }

    fn copied(&self, i: usize, range: std::ops::Range<u32>) -> String {
        self.entries[i].text.copied_text(range)
    }

    fn attributed(&self, i: usize) -> Option<&AttributedText> {
        Some(&self.entries[i].text)
    }

    fn frame(&self, i: usize) -> Bounds<Points> {
        self.entries[i].frame
    }

    fn hit_frame(&self, i: usize) -> Bounds<Points> {
        self.entries[i].hit_frame
    }

    fn offset_at(&self, i: usize, at: Point<Points>) -> u32 {
        let e = &self.entries[i];
        let local = match &self.area {
            Some(area) => area.convertPoint_toView(cg(at), Some(&e.view)),
            None => cg(at),
        };
        e.view.closest_offset(local) as u32
    }

    fn range_bounds(&self, i: usize, range: std::ops::Range<u32>) -> Option<Bounds<Points>> {
        let e = self.entries.get(i)?;
        let area = self.area.as_ref()?;
        e.view
            .range_rects(range.start as usize, range.end as usize)
            .into_iter()
            .map(|(rect, ..)| {
                let r = e.view.convertRect_toView(rect, Some(area));
                bounds(
                    pt(r.origin),
                    size(px(r.size.width as f32), px(r.size.height as f32)),
                )
            })
            .reduce(|a, b| a.union(&b))
    }

    fn key(&self, i: usize) -> u64 {
        // The text's node id.
        self.entries[i].view.tag() as u64
    }

    fn continues(&self, i: usize) -> bool {
        self.entries[i].continues
    }

    fn document(&self) -> Option<SelectionDocument> {
        self.document.clone()
    }

    fn document_line(&self, i: usize) -> Option<u32> {
        self.entries[i].line
    }

    fn marker(&self, i: usize) -> Option<&str> {
        self.entries[i].marker.as_deref()
    }
}

impl AreaTexts {
    /// The texts of `area`'s subtree, in document order.
    fn list(area: &UIView) -> Self {
        type Chrome = Option<(String, Bounds<Points>)>;
        fn walk(view: &UIView, area: &UIView, out: &mut Vec<Entry>, chrome: &mut Chrome) {
            // In reading order: a virtual list's recycled cells are mounted
            // in no particular order.
            let start = out.len();
            let mut runs = Vec::new();
            for child in view.subviews().iter() {
                if child.isHidden() {
                    continue;
                }
                let from = out.len();
                let f = child.frame();
                let frame = bounds(
                    pt(f.origin),
                    size(px(f.size.width as f32), px(f.size.height as f32)),
                );
                if let Some(text) = child.downcast_ref::<TextView>() {
                    // Explicitly selectable texts drop their own selection.
                    text.update_own_selection();
                    let Some(content) = text.attributed() else {
                        continue;
                    };
                    let Some(rect) = text.content_box() else {
                        continue;
                    };
                    let r = text.convertRect_toView(rect, Some(area));
                    let frame = bounds(
                        pt(r.origin),
                        size(px(r.size.width as f32), px(r.size.height as f32)),
                    );
                    if content.selectable == Some(false) {
                        // A list marker, maybe: the next text's copy starts
                        // with it.
                        *chrome = Some((content.text.to_string(), frame));
                        continue;
                    }
                    let (ml, mr) = text.selection_margins();
                    let hit_frame = if ml == Points::ZERO && mr == Points::ZERO {
                        frame
                    } else {
                        let left = f64::from(ml.0.max(0.0));
                        let right = f64::from(mr.0.max(0.0));
                        let hit_rect = CGRect::new(
                            CGPoint::new(rect.origin.x - left, rect.origin.y),
                            CGSize::new(rect.size.width + left + right, rect.size.height),
                        );
                        let hr = text.convertRect_toView(hit_rect, Some(area));
                        bounds(
                            pt(hr.origin),
                            size(px(hr.size.width as f32), px(hr.size.height as f32)),
                        )
                    };
                    out.push(Entry {
                        continues: text.continues_text(),
                        line: text.document_line(),
                        view: text.retain(),
                        marker: marker_of(chrome.take().as_ref(), frame),
                        text: content,
                        frame,
                        hit_frame,
                    });
                } else {
                    walk(&child, area, out, chrome);
                }
                runs.push((frame, from..out.len()));
            }
            if let Some(order) = reading_order(&runs) {
                reorder(out, start, &order);
            }
        }
        let mut entries = Vec::new();
        walk(area, area, &mut entries, &mut None);
        Self {
            area: Some(area.retain()),
            entries,
            document: area
                .downcast_ref::<NshView>()
                .and_then(NshView::selection_document),
        }
    }

    /// Whether `other` lists the same texts with the same contents, of the
    /// same document.
    fn same_texts(&self, other: &Self) -> bool {
        self.document == other.document
            && self.entries.len() == other.entries.len()
            && self.entries.iter().zip(&other.entries).all(|(a, b)| {
                Retained::as_ptr(&a.view) == Retained::as_ptr(&b.view)
                    && std::sync::Arc::ptr_eq(&a.text, &b.text)
            })
    }

    /// The UTF-16 length of text `i`.
    fn len16(&self, i: usize) -> u32 {
        self.entries[i].text.text.encode_utf16().count() as u32
    }

    /// The caret at `at` in the area's coordinates; `trailing` for an end.
    fn caret(&self, at: TextPosition, trailing: bool) -> Option<CGRect> {
        let e = self.entries.get(at.text)?;
        let area = self.area.as_ref()?;
        let rect = e.view.caret_rect_at(at.offset as usize, trailing);
        Some(e.view.convertRect_toView(rect, Some(area)))
    }

    /// Whether `rect` of text `i` shows: no view between the text and
    /// the area that clips (a scroll view) cuts it off.
    fn shows(&self, i: usize, rect: CGRect) -> bool {
        let (Some(e), Some(area)) = (self.entries.get(i), self.area.as_ref()) else {
            return false;
        };
        let mid = CGPoint::new(
            rect.origin.x + rect.size.width / 2.0,
            rect.origin.y + rect.size.height / 2.0,
        );
        let mut view = e.view.superview();
        while let Some(v) = view {
            if std::ptr::eq::<UIView>(&*v, &**area) {
                return true;
            }
            if v.clipsToBounds() {
                let p = area.convertPoint_toView(mid, Some(&v));
                let b = v.bounds();
                if p.x < b.origin.x
                    || p.y < b.origin.y
                    || p.x > b.origin.x + b.size.width
                    || p.y > b.origin.y + b.size.height
                {
                    return false;
                }
            }
            view = v.superview();
        }
        true
    }
}

/// The least and the greatest content offset of `scroll`.
fn offset_limits(scroll: &UIScrollView) -> (CGPoint, CGPoint) {
    let (b, content) = (scroll.bounds(), scroll.contentSize());
    let inset = scroll.adjustedContentInset();
    let min = CGPoint::new(-inset.left, -inset.top);
    let max = CGPoint::new(
        (content.width + inset.right - b.size.width).max(min.x),
        (content.height + inset.bottom - b.size.height).max(min.y),
    );
    (min, max)
}

/// `scroll`'s content offset moved by `d`, within its limits.
fn scrolled_to(scroll: &UIScrollView, d: CGPoint) -> CGPoint {
    let (b, (min, max)) = (scroll.bounds(), offset_limits(scroll));
    CGPoint::new(
        (b.origin.x + d.x).clamp(min.x, max.x),
        (b.origin.y + d.y).clamp(min.y, max.y),
    )
}

/// Whether `location` (in `area`'s coordinates) lands on a pressable target
/// (a view or ancestor with an enabled `PressRecognizer` handling taps, or a
/// pressable link span). When none exists, pointer drags select immediately
/// without waiting for `PRESS_SLOP`.
pub(crate) fn has_press_target(area: &UIView, location: CGPoint) -> bool {
    let hit = area.hitTest_withEvent(location, None);
    if let Some(view) = hit.as_ref()
        && let Some(text) = view.downcast_ref::<TextView>()
    {
        let local = area.convertPoint_toView(location, Some(view));
        if text
            .link_at(local)
            .is_some_and(|link| nsh_core::input::has_tap(link.events))
        {
            return true;
        }
    }
    let mut current = hit.or_else(|| Some(area.retain()));
    while let Some(v) = current {
        if let Some(recognizers) = v.gestureRecognizers()
            && recognizers.iter().any(|r| {
                r.downcast_ref::<crate::press::PressRecognizer>()
                    .is_some_and(crate::press::PressRecognizer::handles_tap)
            })
        {
            return true;
        }
        current = v.superview();
    }
    false
}

/// The last callback's selection and its position, including ancestor scrolling.
#[derive(Clone, Default, PartialEq)]
struct Selected {
    text: String,
    start: u32,
    bounds: Option<Bounds<Points>>,
    /// Only for change detection; the core computes the callback's page bounds.
    origin: Point<Points>,
    /// The anchor's and the focus's text nodes and offsets
    /// (`SelectionModel::ends`), which the core places in list items.
    ends: Option<[(u64, u32); 2]>,
    dragging: bool,
}

#[derive(Default)]
pub(crate) struct AreaIvars {
    model: RefCell<SelectionModel>,
    texts: RefCell<AreaTexts>,
    /// Texts drawing a part of the highlight.
    highlighted: RefCell<Vec<Retained<TextView>>>,
    /// The area's recognizers: long press, tap, pointer press.
    recognizers: RefCell<Vec<Retained<UIGestureRecognizer>>>,
    /// The two handles and which end each is now (they swap when one
    /// is dragged past the other).
    handles: RefCell<Vec<(Retained<UIView>, Cell<Handle>)>>,
    /// The selection was made by touch: it has handles and a menu.
    touch: Cell<bool>,
    /// The end a handle drag moves, and from the finger to the caret.
    dragging: Cell<Option<(Handle, CGPoint)>>,
    /// True while a long-press selection drag is still extending before lift.
    long_press_dragging: Cell<bool>,
    /// The engine, told which virtual list rows the ends are in.
    control: RefCell<Option<EngineControl>>,
    /// Those rows, kept rendered.
    kept: RefCell<KeptRows>,
    /// The last pointer press: when, where, its click count.
    last_click: Cell<(f64, CGPoint, u32)>,
    /// `UIEditMenuInteraction` (iOS 16), made on first use.
    edit_menu: RefCell<Option<Retained<AnyObject>>>,
    /// The interaction's menu shows (its delegate hears).
    menu_shown: Cell<bool>,
    /// The haptic of touch selection, made on first use.
    feedback: RefCell<Option<Retained<UISelectionFeedbackGenerator>>>,
    /// The haptic of a long press selecting, made on first use.
    press_feedback: RefCell<Option<Retained<UIImpactFeedbackGenerator>>>,
    /// Ends the selection from around the area, while the responder is first.
    outside_tap: RefCell<Option<Retained<OutsideTap>>>,
    /// The area's node id.
    id: Cell<NodeId>,
    /// JS listens to the area's `onSelectionChange`.
    listens: Cell<bool>,
    /// The selection last reported to `onSelectionChange`.
    reported: RefCell<Selected>,
    /// Where a selecting pointer drag is (window coordinates), while its
    /// button is down.
    pointer: Cell<Option<CGPoint>>,
    /// Where the active pointer gesture began (window coordinates), to share
    /// the `PRESS_SLOP` drag threshold with `PressRecognizer`.
    pointer_start: Cell<Option<CGPoint>>,
    /// Whether pointer moves should extend a text selection immediately
    /// (true when no press target competes at the start point, on multi-click
    /// or Shift-click, or once window displacement crosses `PRESS_SLOP`).
    pointer_dragging: Cell<bool>,
    /// The autoscroll's display link while it runs ([`AreaResponder::autoscroll`]),
    /// and when its last frame was.
    autoscroll: RefCell<Option<Retained<CADisplayLink>>>,
    last_frame: Cell<Option<f64>>,
}

define_class!(
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    pub(crate) struct SelectionHandle;
);

define_class!(
    /// The selection of one area: its model, gestures, handles and menu,
    /// and the responder its Copy and Select All go to.
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AreaIvars]
    pub(crate) struct AreaResponder;

    impl AreaResponder {
        #[unsafe(method(canBecomeFirstResponder))]
        fn can_become_first_responder(&self) -> bool {
            true
        }

        /// It edits no text: no software keyboard comes up for it
        /// ([`crate::keyboard::no_software_keyboard`]).
        #[unsafe(method_id(inputView))]
        fn input_view(&self) -> Option<Retained<UIView>> {
            crate::keyboard::no_software_keyboard(self)
        }

        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> bool {
            // SAFETY: calling the superclass implementation.
            let became: bool = unsafe { msg_send![super(self), becomeFirstResponder] };
            if became {
                self.watch_outside();
            }
            became
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            // SAFETY: calling the superclass implementation.
            let resigned: bool = unsafe { msg_send![super(self), resignFirstResponder] };
            if resigned {
                if let Some(tap) = self.ivars().outside_tap.take() {
                    tap.detach();
                }
                self.clear_selection();
            }
            resigned
        }

        /// Hardware keys: Copy and Select All come as key commands
        /// (`canPerformAction:withSender:`); the presses left go through
        /// the area's raw key path ([`crate::keyboard::area_began`]), so
        /// the area and its ancestors hear them while it holds the
        /// selection, as a focused view's would.
        #[unsafe(method(pressesBegan:withEvent:))]
        fn presses_began(&self, presses: &NSSet<UIPress>, event: Option<&UIPressesEvent>) {
            if !self.area_presses(presses, crate::keyboard::area_began) {
                // SAFETY: calling the superclass implementation.
                let _: () = unsafe { msg_send![super(self), pressesBegan: presses, withEvent: event] };
            }
        }

        #[unsafe(method(pressesEnded:withEvent:))]
        fn presses_ended(&self, presses: &NSSet<UIPress>, event: Option<&UIPressesEvent>) {
            if !self.area_presses(presses, crate::keyboard::area_ended) {
                // SAFETY: calling the superclass implementation.
                let _: () = unsafe { msg_send![super(self), pressesEnded: presses, withEvent: event] };
            }
        }

        #[unsafe(method(pressesCancelled:withEvent:))]
        fn presses_cancelled(&self, presses: &NSSet<UIPress>, event: Option<&UIPressesEvent>) {
            if !self.area_presses(presses, crate::keyboard::area_cancelled) {
                // SAFETY: calling the superclass implementation.
                let _: () =
                    unsafe { msg_send![super(self), pressesCancelled: presses, withEvent: event] };
            }
        }

        #[unsafe(method(canPerformAction:withSender:))]
        fn can_perform_action(&self, action: Sel, _sender: Option<&AnyObject>) -> bool {
            if action == sel!(copy:) {
                !self.ivars().model.borrow().is_empty()
            } else if action == sel!(selectAll:) {
                !self.all_selected()
            } else {
                // Nothing edits; the system's text services need UITextInput.
                false
            }
        }

        #[unsafe(method(copy:))]
        fn copy(&self, _sender: Option<&AnyObject>) {
            let (text, html) = {
                let texts = self.ivars().texts.borrow();
                let model = self.ivars().model.borrow();
                (model.text(&*texts), model.html(&*texts))
            };
            // Bold, italic and links go as HTML too, for rich text editors.
            match html {
                _ if text.is_empty() => {}
                Some(html) => crate::system::set_clipboard_html(&text, &html),
                None => crate::system::set_clipboard(&text),
            }
        }

        #[unsafe(method(selectAll:))]
        fn select_all(&self, _sender: Option<&AnyObject>) {
            self.refresh_texts();
            let changed = {
                let texts = self.ivars().texts.borrow();
                self.ivars().model.borrow_mut().select_all(&*texts)
            };
            if changed {
                self.redraw();
            }
            if self.ivars().touch.get() {
                self.show_menu();
            }
        }

        #[unsafe(method(handleLongPress:))]
        fn handle_long_press(&self, recognizer: &UIGestureRecognizer) {
            let Some(area) = self.superview() else { return };
            let at = pt(recognizer.locationInView(Some(&area)));
            let state = recognizer.state();
            if state == UIGestureRecognizerState::Began {
                self.hide_menu();
                self.refresh_texts();
                self.ivars().touch.set(true);
                let (changed, selected) = {
                    let texts = self.ivars().texts.borrow();
                    let mut model = self.ivars().model.borrow_mut();
                    (model.select_word_at(&*texts, at), !model.is_empty())
                };
                self.ivars().long_press_dragging.set(selected);
                self.becomeFirstResponder();
                if changed {
                    self.redraw();
                } else if selected {
                    self.report();
                }
                if selected {
                    self.press_haptic();
                }
            } else if state == UIGestureRecognizerState::Changed {
                let changed = {
                    let texts = self.ivars().texts.borrow();
                    self.ivars().model.borrow_mut().drag(&*texts, at)
                };
                if changed {
                    self.redraw();
                    self.selection_haptic();
                }
            } else {
                if self.ivars().long_press_dragging.replace(false) {
                    self.report();
                }
                if state == UIGestureRecognizerState::Ended {
                    self.show_menu();
                }
            }
        }

        #[unsafe(method(handleTap:))]
        fn handle_tap(&self, recognizer: &UIGestureRecognizer) {
            if recognizer.state() != UIGestureRecognizerState::Ended {
                return;
            }
            let Some(area) = self.superview() else { return };
            let at = recognizer.locationInView(Some(&area));
            if self.selection_contains(at) {
                // As in a text view: a tap on the selection toggles the menu.
                if self.menu_visible() {
                    self.hide_menu();
                } else {
                    self.show_menu();
                }
            } else {
                self.clear_selection();
                self.resignFirstResponder();
            }
        }

        #[unsafe(method(handlePointer:))]
        fn handle_pointer(&self, recognizer: &UIGestureRecognizer) {
            let Some(area) = self.superview() else { return };
            let location = recognizer.locationInView(Some(&area));
            let at = pt(location);
            let state = recognizer.state();
            if state == UIGestureRecognizerState::Began {
                self.hide_menu();
                self.refresh_texts();
                self.ivars().touch.set(false);
                // SAFETY: UIGestureRecognizer's `modifierFlags` (iOS 13.4), a
                // UIKeyModifierFlags (NSInteger).
                let modifiers: isize = unsafe { msg_send![recognizer, modifierFlags] };
                let clicks = self.click_count(location);
                let shift = modifiers & SHIFT != 0;
                let window_start = recognizer.locationInView(None);
                let has_press = has_press_target(&area, location);
                self.ivars().pointer_start.set(Some(window_start));
                self.ivars()
                    .pointer_dragging
                    .set(!has_press || clicks > 1 || shift);
                let changed = {
                    let texts = self.ivars().texts.borrow();
                    self.ivars()
                        .model
                        .borrow_mut()
                        .press(&*texts, at, clicks, shift)
                };
                self.becomeFirstResponder();
                if changed {
                    self.redraw();
                } else if self.ivars().pointer_dragging.get()
                    && !self.ivars().model.borrow().is_empty()
                {
                    self.report();
                }
            } else if state == UIGestureRecognizerState::Changed {
                if !self.ivars().pointer_dragging.get() {
                    let window_at = recognizer.locationInView(None);
                    let past_slop = self.ivars().pointer_start.get().is_some_and(|start| {
                        (window_at.x - start.x).hypot(window_at.y - start.y)
                            > CGFloat::from(nsh_core::input::PRESS_SLOP.0)
                    });
                    if !past_slop {
                        return;
                    }
                    self.ivars().pointer_dragging.set(true);
                }
                let changed = {
                    let texts = self.ivars().texts.borrow();
                    self.ivars().model.borrow_mut().drag(&*texts, at)
                };
                if changed {
                    self.redraw();
                }
                // A drag held near or past the edge of a scroll view around
                // its focus scrolls it (#2996).
                let window_at = recognizer.locationInView(None);
                self.ivars().pointer.set(Some(window_at));
                if self.past_edge(window_at).is_some() {
                    self.autoscroll();
                }
            } else {
                self.ivars().pointer.set(None);
                self.ivars().pointer_start.set(None);
                let ended = self.ivars().pointer_dragging.replace(false);
                self.stop_autoscroll();
                if ended {
                    self.report();
                }
            }
        }

        #[unsafe(method(autoscrollFrame:))]
        fn autoscroll_frame(&self, link: &CADisplayLink) {
            // Frames as long as at 60 Hz move as far whatever the display's
            // rate.
            let now = link.timestamp();
            let scale = self
                .ivars()
                .last_frame
                .replace(Some(now))
                .map_or(1.0, |l| ((now - l) * 60.0).clamp(0.25, 4.0));
            if !self.autoscroll_step(scale) {
                self.stop_autoscroll();
            }
        }

        #[unsafe(method(handleKnob:))]
        fn handle_knob(&self, recognizer: &UIGestureRecognizer) {
            let (Some(area), Some(knob)) = (self.superview(), recognizer.view()) else { return };
            let finger = recognizer.locationInView(Some(&area));
            let state = recognizer.state();
            if state == UIGestureRecognizerState::Began {
                self.hide_menu();
                self.refresh_texts();
                let Some(handle) = self.role_of(&knob) else { return };
                // The caret's middle stays where it was under the finger.
                let caret = {
                    let texts = self.ivars().texts.borrow();
                    let bounds = self.ivars().model.borrow().bounds();
                    bounds.and_then(|(start, end)| match handle {
                        Handle::Start => texts.caret(start, false),
                        Handle::End => texts.caret(end, true),
                    })
                };
                let Some(caret) = caret else { return };
                self.prepare_haptic();
                let mid = CGPoint::new(
                    caret.origin.x + caret.size.width / 2.0,
                    caret.origin.y + caret.size.height / 2.0,
                );
                self.ivars()
                    .dragging
                    .set(Some((handle, CGPoint::new(mid.x - finger.x, mid.y - finger.y))));
                self.report();
            } else if state == UIGestureRecognizerState::Changed {
                let Some((handle, delta)) = self.ivars().dragging.get() else { return };
                let at = pt(CGPoint::new(finger.x + delta.x, finger.y + delta.y));
                let (changed, before, after) = {
                    let texts = self.ivars().texts.borrow();
                    let mut model = self.ivars().model.borrow_mut();
                    let before = model.bounds();
                    let changed = model.move_handle(&*texts, handle, at);
                    (changed, before, model.bounds())
                };
                if let (Some((s0, e0)), Some((s1, e1))) = (before, after) {
                    // Dragged past the other end: the ends swapped, and so
                    // do the handles.
                    let swapped = match handle {
                        Handle::Start => s1 == e0 && e1 != e0,
                        Handle::End => e1 == s0 && s1 != s0,
                    };
                    if swapped {
                        let other = match handle {
                            Handle::Start => Handle::End,
                            Handle::End => Handle::Start,
                        };
                        for (_, role) in self.ivars().handles.borrow().iter() {
                            role.set(if role.get() == handle { other } else { handle });
                        }
                        self.ivars().dragging.set(Some((other, delta)));
                    }
                }
                if changed {
                    self.redraw();
                    self.selection_haptic();
                }
            } else {
                if self.ivars().dragging.take().is_some() {
                    self.report();
                }
                if state == UIGestureRecognizerState::Ended
                    || state == UIGestureRecognizerState::Cancelled
                {
                    self.show_menu();
                }
            }
        }

        /// `UIEditMenuInteractionDelegate`: the menu keeps clear of the
        /// selection.
        #[unsafe(method(editMenuInteraction:targetRectForConfiguration:))]
        fn edit_menu_target_rect(&self, _interaction: &AnyObject, _configuration: &AnyObject) -> CGRect {
            self.selection_rect()
                .unwrap_or(CGRect::new(CGPoint::ZERO, CGSize::ZERO))
        }

        /// `UIEditMenuInteractionDelegate`: the system's actions when
        /// `contextMenu` is unset, else only the area's menu.
        #[unsafe(method_id(editMenuInteraction:menuForConfiguration:suggestedActions:))]
        fn edit_menu_for_configuration(
            &self,
            _interaction: &AnyObject,
            _configuration: &AnyObject,
            suggested: &NSArray<UIMenuElement>,
        ) -> Option<Retained<UIMenu>> {
            self.menu_with(suggested)
        }

        #[unsafe(method(editMenuInteraction:willPresentMenuForConfiguration:animator:))]
        fn edit_menu_will_present(&self, _interaction: &AnyObject, _configuration: &AnyObject, _animator: &AnyObject) {
            self.ivars().menu_shown.set(true);
        }

        #[unsafe(method(editMenuInteraction:willDismissMenuForConfiguration:animator:))]
        fn edit_menu_will_dismiss(&self, _interaction: &AnyObject, _configuration: &AnyObject, _animator: &AnyObject) {
            self.ivars().menu_shown.set(false);
        }
    }

    unsafe impl NSObjectProtocol for AreaResponder {}

    unsafe impl UIGestureRecognizerDelegate for AreaResponder {
        #[unsafe(method(gestureRecognizerShouldBegin:))]
        fn should_begin(&self, recognizer: &UIGestureRecognizer) -> bool {
            self.gesture_should_begin(recognizer)
        }

        /// Taps and pointer presses leave the presses of the views in the
        /// area alone (long presses and handle drags take the touches). A
        /// finger that scrolls a scroll view is no tap, as in a text view:
        /// once the scroll begins, the tap fails and the selection stays.
        #[unsafe(method(gestureRecognizer:shouldRecognizeSimultaneouslyWithGestureRecognizer:))]
        fn should_recognize_simultaneously(
            &self,
            recognizer: &UIGestureRecognizer,
            other: &UIGestureRecognizer,
        ) -> bool {
            if recognizer.isKindOfClass(UITapGestureRecognizer::class()) {
                !is_scroll_pan(other)
            } else {
                self.is_pointer(recognizer)
            }
        }

        /// Scroll views around wait for a handle's drag to fail.
        #[unsafe(method(gestureRecognizer:shouldBeRequiredToFailByGestureRecognizer:))]
        fn should_be_required_to_fail(
            &self,
            recognizer: &UIGestureRecognizer,
            other: &UIGestureRecognizer,
        ) -> bool {
            recognizer.isKindOfClass(UIPanGestureRecognizer::class())
                && other.view().is_some_and(|v| v.isKindOfClass(UIScrollView::class()))
        }

        /// The area's own recognizers leave touches on the handles to them.
        #[unsafe(method(gestureRecognizer:shouldReceiveTouch:))]
        fn should_receive_touch(&self, recognizer: &UIGestureRecognizer, touch: &UITouch) -> bool {
            let on_handle = touch.view().is_some_and(|v| {
                self.ivars()
                    .handles
                    .borrow()
                    .iter()
                    .any(|(h, _)| v.isDescendantOfView(h))
            });
            let (ours, long_press) = {
                let recognizers = self.ivars().recognizers.borrow();
                let is = |r: &Retained<UIGestureRecognizer>| {
                    std::ptr::eq::<UIGestureRecognizer>(&**r, recognizer)
                };
                (recognizers.iter().any(is), recognizers.first().is_some_and(is))
            };
            if long_press && !on_handle {
                // A finger down that may become a selection: ready the
                // haptic before the long press selects.
                self.prepare_press_haptic();
            }
            !(ours && on_handle)
        }
    }
);

/// Whether the view under `at` (in `area`'s coordinates) is a text input,
/// or inside one, below `area`: it selects its own text.
fn over_input(area: &UIView, at: CGPoint) -> bool {
    let mut view = area.hitTest_withEvent(at, None);
    while let Some(v) = view {
        if std::ptr::eq::<UIView>(&*v, area) {
            return false;
        }
        if v.isKindOfClass(UITextField::class()) || v.isKindOfClass(UITextView::class()) {
            return true;
        }
        view = v.superview();
    }
    false
}

/// Whether `recognizer` is a scroll view's drag.
pub(crate) fn is_scroll_pan(recognizer: &UIGestureRecognizer) -> bool {
    recognizer.isKindOfClass(UIPanGestureRecognizer::class())
        && recognizer
            .view()
            .is_some_and(|v| v.isKindOfClass(UIScrollView::class()))
}

impl AreaResponder {
    /// Makes `area` a selectable view.
    pub(crate) fn attach(
        area: &UIView,
        mtm: MainThreadMarker,
        control: EngineControl,
        id: NodeId,
        listens: bool,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(AreaIvars {
            control: RefCell::new(Some(control)),
            id: Cell::new(id),
            listens: Cell::new(listens),
            ..AreaIvars::default()
        });
        // SAFETY: UIView's designated initializer.
        let this: Retained<Self> = unsafe {
            msg_send![super(this), initWithFrame: CGRect::new(CGPoint::ZERO, CGSize::ZERO)]
        };
        area.addSubview(&this);
        let types = |types: &[isize]| {
            let numbers: Vec<_> = types.iter().map(|&t| NSNumber::new_isize(t)).collect();
            NSArray::from_retained_slice(&numbers)
        };
        let target: &AnyObject = &this;
        // SAFETY: the actions are implemented by the responder, which the
        // recognizers' view (the area) holds as long as they are attached;
        // so is the delegate.
        let recognizers: Vec<Retained<UIGestureRecognizer>> = unsafe {
            let long_press = UILongPressGestureRecognizer::initWithTarget_action(
                UILongPressGestureRecognizer::alloc(mtm),
                Some(target),
                Some(sel!(handleLongPress:)),
            );
            long_press.setAllowedTouchTypes(&types(&[TOUCH_DIRECT, TOUCH_PENCIL]));
            let tap = UITapGestureRecognizer::initWithTarget_action(
                UITapGestureRecognizer::alloc(mtm),
                Some(target),
                Some(sel!(handleTap:)),
            );
            // Pointers clear with their press (which Shift extends).
            tap.setAllowedTouchTypes(&types(&[TOUCH_DIRECT, TOUCH_PENCIL]));
            // Releasing a long press must keep its selection and menu. A tap
            // recognizing the same touch would toggle the menu or clear it.
            tap.requireGestureRecognizerToFail(&long_press);
            // A press with no delay, kept through drags.
            let pointer = UILongPressGestureRecognizer::initWithTarget_action(
                UILongPressGestureRecognizer::alloc(mtm),
                Some(target),
                Some(sel!(handlePointer:)),
            );
            pointer.setMinimumPressDuration(0.0);
            pointer.setAllowableMovement(CGFloat::MAX);
            pointer.setAllowedTouchTypes(&types(&[TOUCH_POINTER]));
            vec![
                Retained::into_super(long_press),
                Retained::into_super(tap),
                Retained::into_super(pointer),
            ]
        };
        for r in &recognizers {
            r.setCancelsTouchesInView(false);
            r.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*this)));
            area.addGestureRecognizer(r);
        }
        // The long press takes over the views' touches once it selects.
        recognizers[0].setCancelsTouchesInView(true);
        *this.ivars().recognizers.borrow_mut() = recognizers;
        area.setUserInteractionEnabled(true);
        update_texts(area);
        this
    }

    /// Runs `path` (one of [`crate::keyboard`]'s area entries) for presses
    /// delivered to the responder as the first responder: whether they
    /// were consumed.
    fn area_presses(
        &self,
        presses: &NSSet<UIPress>,
        path: fn(&UIView, &NSSet<UIPress>) -> bool,
    ) -> bool {
        self.isFirstResponder() && self.superview().is_some_and(|area| path(&area, presses))
    }

    /// Whether JS listens to the area's `onSelectionChange`.
    pub(crate) fn set_listens(&self, listens: bool) {
        self.ivars().listens.set(listens);
    }

    /// The area's view is deleted: [`Self::detach`] without reporting the
    /// cleared selection to a view that is gone.
    pub(crate) fn delete(&self) {
        self.ivars().listens.set(false);
        self.detach();
    }

    /// The area is no longer one: its gestures, handles and highlight go.
    pub(crate) fn detach(&self) {
        self.ivars().pointer.set(None);
        self.ivars().pointer_start.set(None);
        self.ivars().pointer_dragging.set(false);
        self.ivars().long_press_dragging.set(false);
        self.ivars().dragging.set(None);
        self.stop_autoscroll();
        self.clear_selection();
        if self.isFirstResponder() {
            self.resignFirstResponder();
        }
        let area = self.superview();
        for r in self.ivars().recognizers.take() {
            if let Some(area) = &area {
                area.removeGestureRecognizer(&r);
            }
        }
        for (h, _) in self.ivars().handles.take() {
            h.removeFromSuperview();
        }
        if let Some(menu) = self.ivars().edit_menu.take() {
            // SAFETY: UIView's `removeInteraction:` with the interaction
            // added in `edit_menu`.
            let _: () = unsafe { msg_send![self, removeInteraction: &*menu] };
        }
        *self.ivars().texts.borrow_mut() = AreaTexts::default();
        self.removeFromSuperview();
        if let Some(area) = area {
            // Selectable texts select alone again.
            update_texts(&area);
        }
    }

    /// Has a tap on the page around the area end the selection.
    fn watch_outside(&self) {
        let tap = self
            .superview()
            .and_then(|area| OutsideTap::attach(self, &area));
        if let Some(old) = self.ivars().outside_tap.replace(tap) {
            old.detach();
        }
    }

    /// Clears the selection (`ref.clearSelection()`).
    pub(crate) fn clear(&self) {
        self.clear_selection();
    }

    /// Selects every text (`ref.selectAll()`), as the edit menu's Select
    /// All does after a long press: with the handles and the edit menu.
    pub(crate) fn select_everything(&self) {
        self.hide_menu();
        self.ivars().touch.set(true);
        // Taking the first responder ends any other area's selection.
        self.becomeFirstResponder();
        // SAFETY: this class's own `selectAll:`, which takes any sender.
        let _: () = unsafe { msg_send![self, selectAll: std::ptr::null::<AnyObject>()] };
    }

    /// A mount batch was applied: while something is selected, the
    /// texts, highlight and handles follow what changed.
    pub(crate) fn batch_applied(&self) {
        if !self.ivars().model.borrow().is_empty() {
            self.refresh_texts();
            self.redraw();
        }
    }

    /// A scroll view scrolled: handles follow texts that moved in the
    /// area.
    pub(crate) fn scrolled(&self) {
        if !self.ivars().model.borrow().is_empty() {
            self.refresh_texts();
            self.place_handles();
            self.report();
        }
    }

    /// The innermost scroll view around the selection's focus (inside the
    /// area or around it) that can still move toward where the pointer at
    /// `at` (window coordinates) is near or past its edge, and its new
    /// content offset after one 60 Hz frame ([`autoscroll_step`]).
    fn past_edge(&self, at: CGPoint) -> Option<(Retained<UIScrollView>, CGPoint)> {
        let start: Retained<UIView> = {
            let focus = self.ivars().model.borrow().focus();
            let texts = self.ivars().texts.borrow();
            match focus.and_then(|f| texts.entries.get(f.text)) {
                Some(e) => Retained::into_super(Retained::into_super(e.view.clone())),
                None => self.superview()?,
            }
        };
        let mut view = Some(start);
        while let Some(v) = view {
            if let Some(scroll) = v.downcast_ref::<UIScrollView>()
                && scroll.isScrollEnabled()
            {
                let b = scroll.bounds();
                let (min, max) = offset_limits(scroll);
                let p = scroll.convertPoint_fromView(at, None);
                let step = |at: CGFloat, origin: CGFloat, extent: CGFloat| {
                    autoscroll_step(Points((at - origin) as f32), Points(extent as f32)).0
                        as CGFloat
                };
                // Along the axes it scrolls only.
                let dx = if max.x > min.x {
                    step(p.x, b.origin.x, b.size.width)
                } else {
                    0.0
                };
                let dy = if max.y > min.y {
                    step(p.y, b.origin.y, b.size.height)
                } else {
                    0.0
                };
                let to = scrolled_to(scroll, CGPoint::new(dx, dy));
                if (to.x - b.origin.x).abs() > 0.5 || (to.y - b.origin.y).abs() > 0.5 {
                    return Some((scroll.retain(), CGPoint::new(dx, dy)));
                }
            }
            view = v.superview();
        }
        None
    }

    /// Scrolls on every frame while the selecting pointer stays near or
    /// past the edge of a scroll view around the focus, held still too:
    /// faster the further past, the selection extended each frame. It
    /// stops when the button goes up, the pointer comes back inside or the
    /// content ends.
    fn autoscroll(&self) {
        if self.ivars().autoscroll.borrow().is_some() {
            return;
        }
        // SAFETY: `autoscrollFrame:` is implemented by the responder; the
        // link retains it until `stop_autoscroll` invalidates the link (the
        // drag ends or the area is detached).
        let link =
            unsafe { CADisplayLink::displayLinkWithTarget_selector(self, sel!(autoscrollFrame:)) };
        crate::animation::full_rate(&link);
        // SAFETY: the main run loop; common modes keep it running while a
        // scroll view tracks.
        unsafe { link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes) };
        self.ivars().last_frame.set(None);
        *self.ivars().autoscroll.borrow_mut() = Some(link);
    }

    fn stop_autoscroll(&self) {
        if let Some(link) = self.ivars().autoscroll.take() {
            link.invalidate();
        }
    }

    /// One frame of the autoscroll, `scale` frames at 60 Hz long; false
    /// when it is over.
    fn autoscroll_step(&self, scale: f64) -> bool {
        let (Some(at), Some(area)) = (self.ivars().pointer.get(), self.superview()) else {
            return false;
        };
        let Some((scroll, d)) = self.past_edge(at) else {
            return false;
        };
        let to = scrolled_to(&scroll, CGPoint::new(d.x * scale, d.y * scale));
        scroll.setContentOffset_animated(to, false);
        // The texts moved: the focus follows the pointer over them.
        self.refresh_texts();
        let local = area.convertPoint_fromView(at, None);
        let changed = {
            let texts = self.ivars().texts.borrow();
            self.ivars().model.borrow_mut().drag(&*texts, pt(local))
        };
        if changed {
            self.redraw();
        }
        true
    }

    /// Lists the texts again; the model hears of new ones.
    fn refresh_texts(&self) {
        let Some(area) = self.superview() else { return };
        let texts = AreaTexts::list(&area);
        let same = self.ivars().texts.borrow().same_texts(&texts);
        if !same {
            self.ivars().model.borrow_mut().texts_changed(&texts);
        }
        *self.ivars().texts.borrow_mut() = texts;
    }

    /// Whether `area` is inside another area (which selects for it).
    fn nested(&self) -> bool {
        let mut view = self.superview().and_then(|a| a.superview());
        while let Some(v) = view {
            if v.downcast_ref::<NshView>()
                .is_some_and(NshView::is_selectable_view)
            {
                return true;
            }
            view = v.superview();
        }
        false
    }

    fn is_pointer(&self, recognizer: &UIGestureRecognizer) -> bool {
        self.ivars()
            .recognizers
            .borrow()
            .get(2)
            .is_some_and(|r| std::ptr::eq::<UIGestureRecognizer>(&**r, recognizer))
    }

    fn gesture_should_begin(&self, recognizer: &UIGestureRecognizer) -> bool {
        let Some(area) = self.superview() else {
            return false;
        };
        let on_area = recognizer
            .view()
            .is_some_and(|v| std::ptr::eq::<UIView>(&*v, &*area));
        if !on_area {
            // A handle's pan.
            return !self.ivars().model.borrow().is_empty();
        }
        if self.nested() {
            return false;
        }
        let empty = self.ivars().model.borrow().is_empty();
        let is_tap = recognizer.isKindOfClass(UITapGestureRecognizer::class());
        if is_tap {
            return !empty;
        }
        let at = recognizer.locationInView(Some(&area));
        if !self.is_pointer(recognizer) && crate::system_context_menu::handles_link(&area, at) {
            return false;
        }
        if over_input(&area, at) {
            // A press on an input is the input's, to place its caret and
            // take the focus: a pointer press there only clears the area's
            // selection, as a click in a field of a native window does
            // (#3776, #3777).
            if self.is_pointer(recognizer) && !empty {
                self.clear_selection();
            }
            return false;
        }
        // A long press or a pointer press begins on a text (a pointer press
        // anywhere while something is selected, which it clears). Only the
        // part of a text that shows counts: a scroll view may clip it out
        // of sight, under another view of the area (#3776).
        self.refresh_texts();
        let over_text = {
            let texts = self.ivars().texts.borrow();
            let point = CGRect::new(at, CGSize::ZERO);
            texts.entries.iter().enumerate().any(|(i, e)| {
                let f = e.frame;
                let slop = 4.0;
                at.x >= f.origin.x.0 as CGFloat - slop
                    && at.y >= f.origin.y.0 as CGFloat - slop
                    && at.x <= (f.origin.x.0 + f.size.width.0) as CGFloat + slop
                    && at.y <= (f.origin.y.0 + f.size.height.0) as CGFloat + slop
                    && texts.shows(i, point)
            })
        };
        over_text || (self.is_pointer(recognizer) && !empty)
    }

    /// The click count of a pointer press at `at`.
    fn click_count(&self, at: CGPoint) -> u32 {
        let now = objc2_quartz_core::CACurrentMediaTime();
        let (time, last, count) = self.ivars().last_click.get();
        let near =
            (at.x - last.x).abs() <= CLICK_DISTANCE && (at.y - last.y).abs() <= CLICK_DISTANCE;
        let clicks = if now - time <= CLICK_INTERVAL && near {
            count % 3 + 1
        } else {
            1
        };
        self.ivars().last_click.set((now, at, clicks));
        clicks
    }

    /// Clears the selection, its highlight, handles and menu.
    fn clear_selection(&self) {
        self.hide_menu();
        self.ivars().dragging.set(None);
        let changed = self.ivars().model.borrow_mut().clear();
        if changed || !self.ivars().highlighted.borrow().is_empty() {
            self.redraw();
        }
    }

    /// The haptic of touch selection, made on first use.
    // `init` is deprecated from iOS 17.5 for `feedbackGeneratorForView:`,
    // which iOS 15 lacks.
    #[allow(deprecated)]
    fn feedback(&self) -> Retained<UISelectionFeedbackGenerator> {
        self.ivars()
            .feedback
            .borrow_mut()
            .get_or_insert_with(|| UISelectionFeedbackGenerator::new(self.mtm()))
            .clone()
    }

    /// The haptic of a long press selecting, made on first use: a medium
    /// impact, the weight of a long press opening a menu.
    // `initWithStyle:` is deprecated from iOS 17.5 for
    // `feedbackGeneratorForView:`, which iOS 15 lacks.
    #[allow(deprecated)]
    fn press_feedback(&self) -> Retained<UIImpactFeedbackGenerator> {
        self.ivars()
            .press_feedback
            .borrow_mut()
            .get_or_insert_with(|| {
                UIImpactFeedbackGenerator::initWithStyle(
                    self.mtm().alloc(),
                    UIImpactFeedbackStyle::Medium,
                )
            })
            .clone()
    }

    /// Readies the Taptic Engine for [`Self::selection_haptic`]; UIKit
    /// keeps it ready for a few seconds.
    fn prepare_haptic(&self) {
        self.feedback().prepare();
    }

    /// Readies the Taptic Engine for [`Self::press_haptic`].
    fn prepare_press_haptic(&self) {
        self.press_feedback().prepare();
    }

    /// A long press selected: heavier than the ticks that follow, as in
    /// UIKit's text views.
    fn press_haptic(&self) {
        self.press_feedback().impactOccurred();
        // Ready for the ticks of the drag after it.
        self.prepare_haptic();
    }

    /// Touch selection changed: the tick UIKit's text views play.
    fn selection_haptic(&self) {
        let feedback = self.feedback();
        feedback.selectionChanged();
        // Ready for the next tick of the same drag.
        feedback.prepare();
    }

    /// Whether every text is selected whole.
    fn all_selected(&self) -> bool {
        self.refresh_texts();
        let texts = self.ivars().texts.borrow();
        if texts.document.is_some() {
            // It has lines no text shows.
            return false;
        }
        let Some(last) = texts.entries.len().checked_sub(1) else {
            return true;
        };
        self.ivars().model.borrow().bounds()
            == Some((
                TextPosition::new(0, 0),
                TextPosition::new(last, texts.len16(last)),
            ))
    }

    /// The tint of the area, packed.
    fn tint(&self) -> Color {
        let color = self.superview().and_then(|a| {
            a.tintColor()
                .map(|c| c.resolvedColorWithTraitCollection(&a.traitCollection()))
        });
        let (mut r, mut g, mut b, mut a) = (0.0, 0.48, 1.0, 1.0);
        if let Some(color) = color {
            // SAFETY: four valid out pointers.
            unsafe { color.getRed_green_blue_alpha(&mut r, &mut g, &mut b, &mut a) };
        }
        let byte = |v: CGFloat| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        Color::rgba(byte(r), byte(g), byte(b), byte(a))
    }

    /// Draws what is selected: each text's part of the highlight, the
    /// handles.
    fn redraw(&self) {
        let kept = self
            .ivars()
            .kept
            .borrow_mut()
            .changed(&self.ivars().model.borrow());
        if let Some(nodes) = kept
            && let Some(control) = &*self.ivars().control.borrow()
        {
            control.keep_rendered(
                nodes
                    .into_iter()
                    .filter_map(|k| k.try_into().ok())
                    .collect(),
            );
        }
        let tint = self.tint();
        let mut now = Vec::new();
        {
            let texts = self.ivars().texts.borrow();
            let ranges = self.ivars().model.borrow().ranges(&*texts);
            for (i, range) in ranges {
                let Some(e) = texts.entries.get(i) else {
                    continue;
                };
                let color = e.text.selection_color.unwrap_or(tint);
                e.view.set_area_highlight(Some((
                    (range.start as usize, range.end as usize),
                    highlight_color(color, HIGHLIGHT_ALPHA),
                )));
                now.push(e.view.clone());
            }
        }
        let before = self.ivars().highlighted.replace(Vec::new());
        for view in before {
            if !now
                .iter()
                .any(|v| Retained::as_ptr(v) == Retained::as_ptr(&view))
            {
                view.set_area_highlight(None);
            }
        }
        *self.ivars().highlighted.borrow_mut() = now;
        self.place_handles();
        self.report();
    }

    /// Reports the selected text (`""` once nothing is) to the area's
    /// `onSelectionChange` when it or its position changed and JS listens.
    fn report(&self) {
        if !self.ivars().listens.get() {
            return;
        }
        let selected = {
            let model = self.ivars().model.borrow();
            if model.is_empty() {
                Selected::default()
            } else {
                let texts = self.ivars().texts.borrow();
                let text = model.text(&*texts);
                let dragging = !text.is_empty()
                    && (self.ivars().pointer_dragging.get()
                        || self.ivars().long_press_dragging.get()
                        || self.ivars().dragging.get().is_some());
                Selected {
                    text,
                    start: model.start_offset(&*texts),
                    bounds: model.selected_bounds(&*texts),
                    ends: model.ends(&*texts),
                    origin: texts.area.as_ref().map_or(Point::default(), |area| {
                        pt(area.convertPoint_toView(CGPoint::ZERO, None))
                    }),
                    dragging,
                }
            }
        };
        if *self.ivars().reported.borrow() == selected {
            return;
        }
        self.ivars().reported.borrow_mut().clone_from(&selected);
        let mut fields = vec![
            ("text", PayloadValue::Str(selected.text)),
            ("start", PayloadValue::Number(f64::from(selected.start))),
            ("dragging", PayloadValue::Bool(selected.dragging)),
        ];
        if let Some(bounds) = selected.bounds {
            fields.push(("bounds", PayloadValue::Bounds(bounds)));
        }
        if let Some(ends) = selected.ends {
            fields.extend(nsh_core::selection::end_fields(ends));
        }
        // Not borrowed while the handler runs: it may detach the area.
        let control = self.ivars().control.borrow().clone();
        if let Some(control) = control {
            control.dispatch_event(
                self.ivars().id.get(),
                EventKind::SelectionChange,
                EventPayload::Map(fields),
            );
        }
    }

    /// Puts the handles on the ends of a touch selection (hides them
    /// otherwise).
    fn place_handles(&self) {
        let Some(area) = self.superview() else { return };
        let ends = if self.ivars().touch.get() {
            let model = self.ivars().model.borrow();
            (!model.is_empty()).then(|| model.bounds()).flatten()
        } else {
            None
        };
        let Some((start, end)) = ends else {
            for (h, _) in self.ivars().handles.borrow().iter() {
                h.setHidden(true);
            }
            return;
        };
        self.make_handles(&area);
        let texts = self.ivars().texts.borrow();
        // Both in the start's text's color made opaque, as Android's; else
        // the area's tint as UIKit gives it, which follows the appearance.
        let tint = match texts
            .entries
            .get(start.text)
            .and_then(|e| e.text.selection_color)
        {
            Some(color) => {
                let (r, g, b, a) = handle_color(color).to_f64();
                Some(objc2_ui_kit::UIColor::colorWithRed_green_blue_alpha(
                    r, g, b, a,
                ))
            }
            None => self.superview().and_then(|a| a.tintColor()),
        };
        for (view, role) in self.ivars().handles.borrow().iter() {
            let (at, trailing) = match role.get() {
                Handle::Start => (start, false),
                Handle::End => (end, true),
            };
            let Some(caret) = texts
                .caret(at, trailing)
                .filter(|c| texts.shows(at.text, *c))
            else {
                view.setHidden(true);
                continue;
            };
            let h = caret.size.height;
            let width = HANDLE_SLOP * 2.0;
            view.setFrame(CGRect::new(
                CGPoint::new(
                    caret.origin.x + caret.size.width / 2.0 - HANDLE_SLOP,
                    caret.origin.y - HANDLE_SLOP,
                ),
                CGSize::new(width, h + HANDLE_SLOP * 2.0),
            ));
            let parts = view.subviews();
            if let (Some(stem), Some(knob)) = (parts.firstObject(), parts.lastObject()) {
                stem.setFrame(CGRect::new(
                    CGPoint::new(HANDLE_SLOP - STEM / 2.0, HANDLE_SLOP),
                    CGSize::new(STEM, h),
                ));
                // The start's knob above its stem, the end's below.
                let y = match role.get() {
                    Handle::Start => HANDLE_SLOP - KNOB + 1.0,
                    Handle::End => HANDLE_SLOP + h - 1.0,
                };
                knob.setFrame(CGRect::new(
                    CGPoint::new(HANDLE_SLOP - KNOB / 2.0, y),
                    CGSize::new(KNOB, KNOB),
                ));
                stem.setBackgroundColor(tint.as_deref());
                knob.setBackgroundColor(tint.as_deref());
            }
            view.setHidden(false);
            area.bringSubviewToFront(view);
        }
    }

    /// The handles, made on first use: a stem and a knob each, with a pan.
    fn make_handles(&self, area: &UIView) {
        if !self.ivars().handles.borrow().is_empty() {
            return;
        }
        let mtm = self.mtm();
        let target: &AnyObject = self;
        let mut handles = Vec::new();
        for role in [Handle::Start, Handle::End] {
            let new = || {
                UIView::initWithFrame(UIView::alloc(mtm), CGRect::new(CGPoint::ZERO, CGSize::ZERO))
            };
            let handle = SelectionHandle::alloc(mtm).set_ivars(());
            // SAFETY: UIView's designated initializer.
            let handle: Retained<SelectionHandle> = unsafe {
                msg_send![super(handle), initWithFrame: CGRect::new(CGPoint::ZERO, CGSize::ZERO)]
            };
            let (view, stem, knob) = (Retained::into_super(handle), new(), new());
            stem.setUserInteractionEnabled(false);
            knob.setUserInteractionEnabled(false);
            knob.layer().setCornerRadius(KNOB / 2.0);
            view.addSubview(&stem);
            view.addSubview(&knob);
            // SAFETY: `handleKnob:` is implemented by the responder, which
            // outlives the handles (`detach` removes them).
            let pan = unsafe {
                UIPanGestureRecognizer::initWithTarget_action(
                    UIPanGestureRecognizer::alloc(mtm),
                    Some(target),
                    Some(sel!(handleKnob:)),
                )
            };
            pan.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(self)));
            view.addGestureRecognizer(&pan);
            view.setHidden(true);
            area.addSubview(&view);
            handles.push((view, Cell::new(role)));
        }
        *self.ivars().handles.borrow_mut() = handles;
    }

    /// Which end `view` (a handle) is.
    fn role_of(&self, view: &UIView) -> Option<Handle> {
        self.ivars()
            .handles
            .borrow()
            .iter()
            .find(|(h, _)| std::ptr::eq::<UIView>(&**h, view))
            .map(|(_, role)| role.get())
    }

    /// The selection's extent in the area: from the start's caret to the
    /// end's.
    fn selection_rect(&self) -> Option<CGRect> {
        let texts = self.ivars().texts.borrow();
        let model = self.ivars().model.borrow();
        if model.is_empty() {
            return None;
        }
        let (start, end) = model.bounds()?;
        let a = texts.caret(start, false)?;
        let b = texts.caret(end, true)?;
        let (x1, y1) = (a.origin.x.min(b.origin.x), a.origin.y.min(b.origin.y));
        let x2 = (a.origin.x + a.size.width).max(b.origin.x + b.size.width);
        let y2 = (a.origin.y + a.size.height).max(b.origin.y + b.size.height);
        Some(CGRect::new(
            CGPoint::new(x1, y1),
            CGSize::new(x2 - x1, y2 - y1),
        ))
    }

    /// Whether `at` (area coordinates) is on the highlight.
    fn selection_contains(&self, at: CGPoint) -> bool {
        let Some(area) = self.superview() else {
            return false;
        };
        let texts = self.ivars().texts.borrow();
        let ranges = self.ivars().model.borrow().ranges(&*texts);
        ranges.into_iter().any(|(i, range)| {
            let Some(e) = texts.entries.get(i) else {
                return false;
            };
            let local = area.convertPoint_toView(at, Some(&e.view));
            e.view
                .range_rects(range.start as usize, range.end as usize)
                .iter()
                .any(|(r, ..)| {
                    local.x >= r.origin.x
                        && local.y >= r.origin.y
                        && local.x <= r.origin.x + r.size.width
                        && local.y <= r.origin.y + r.size.height
                })
        })
    }

    /// The edit menu: the system's `suggested` actions when `contextMenu` is
    /// unset; when set, only the area's items, each group between separators
    /// an inline section. Copy and Select All run on this responder. An empty
    /// `UIMenu`, not `None`, prevents UIKit presenting its default menu.
    fn menu_with(&self, suggested: &NSArray<UIMenuElement>) -> Option<Retained<UIMenu>> {
        use nsh_core::desktop::MenuItem;
        use objc2_ui_kit::UIMenuOptions;

        let mtm = self.mtm();
        let context = self.superview().and_then(|area| {
            area.downcast_ref::<NshView>()
                .and_then(NshView::context_menu)
        });
        let mut children: Vec<Retained<UIMenuElement>> = match &context {
            Some(_) => Vec::new(),
            None => suggested.to_vec(),
        };
        let mut group: Vec<Retained<UIMenuElement>> = Vec::new();
        let flush = |group: &mut Vec<Retained<UIMenuElement>>,
                     children: &mut Vec<Retained<UIMenuElement>>| {
            if group.is_empty() {
                return;
            }
            let section = UIMenu::menuWithTitle_image_identifier_options_children(
                &NSString::from_str(""),
                None,
                None,
                UIMenuOptions::DisplayInline,
                &NSArray::from_retained_slice(group),
                mtm,
            );
            children.push(Retained::into_super(section));
            group.clear();
        };
        if let Some(items) = context {
            for item in items.iter() {
                match item {
                    MenuItem::Action(action) => group.push(self.app_action(action)),
                    MenuItem::Separator => flush(&mut group, &mut children),
                    MenuItem::Submenu { .. } => {}
                }
            }
        }
        flush(&mut group, &mut children);
        Some(UIMenu::menuWithChildren(
            &NSArray::from_retained_slice(&children),
            mtm,
        ))
    }

    /// An app item, or Copy / Select All of this area with its standard label.
    fn app_action(&self, action: &nsh_core::desktop::MenuAction) -> Retained<UIMenuElement> {
        use nsh_core::desktop::{MenuLabels, MenuRole};
        use objc2_ui_kit::{UIAction, UIMenuElementAttributes};

        let mtm = self.mtm();
        let role = action.role;
        let label = match (action.label.is_empty(), role) {
            (false, _) => action.label.clone(),
            (true, Some(role)) => objc2_foundation::NSLocale::preferredLanguages()
                .firstObject()
                .and_then(|language| MenuLabels::__for_language(&language.to_string(), false))
                .unwrap_or_default()
                .label(role)
                .to_owned(),
            (true, None) => String::new(),
        };
        let role_enabled = match role {
            Some(MenuRole::Copy) => !self.ivars().model.borrow().is_empty(),
            Some(MenuRole::SelectAll) => !self.all_selected(),
            _ => true,
        };
        let (id, control) = (action.id, self.ivars().control.borrow().clone());
        let this = objc2::rc::Weak::from_retained(&self.retain());
        let handler = RcBlock::new(move |_: NonNull<UIAction>| {
            if let Some(role) = role {
                let Some(this) = this.load() else {
                    return;
                };
                // SAFETY: this responder implements both selection actions;
                // UIKit calls the handler with the action on the main thread.
                unsafe {
                    match role {
                        MenuRole::Copy => {
                            let _: () = msg_send![&*this, copy: std::ptr::null::<AnyObject>()];
                        }
                        MenuRole::SelectAll => {
                            let _: () = msg_send![&*this, selectAll: std::ptr::null::<AnyObject>()];
                        }
                        _ => {}
                    }
                }
                return;
            }
            if let Some(control) = control.as_ref().filter(|_| id != 0) {
                control.dispatch_event(
                    nsh_core::ROOT_ID,
                    EventKind::Menu,
                    EventPayload::Map(vec![("id", PayloadValue::Number(f64::from(id)))]),
                );
            }
        });
        // `symbol` is for header menus, not this selection menu.
        // SAFETY: UIKit copies the handler; the block stays while the action does.
        let element = unsafe {
            UIAction::actionWithTitle_image_identifier_handler(
                &NSString::from_str(&label),
                None,
                None,
                (&*handler as *const block2::DynBlock<_>).cast_mut(),
                mtm,
            )
        };
        let mut attributes = UIMenuElementAttributes::empty();
        if action.destructive {
            attributes |= UIMenuElementAttributes::Destructive;
        }
        if !action.enabled || !role_enabled {
            attributes |= UIMenuElementAttributes::Disabled;
        }
        element.setAttributes(attributes);
        Retained::into_super(element)
    }

    /// `UIEditMenuInteraction` on the responder, if the system has it
    /// (iOS 16).
    fn edit_menu(&self) -> Option<Retained<AnyObject>> {
        let class = AnyClass::get(c"UIEditMenuInteraction")?;
        let mut menu = self.ivars().edit_menu.borrow_mut();
        if menu.is_none() {
            // SAFETY: `initWithDelegate:` is the interaction's initializer;
            // the responder implements the delegate method it answers and
            // outlives the interaction (it is the interaction's view).
            let interaction: Retained<AnyObject> = unsafe {
                let alloc: Allocated<AnyObject> = msg_send![class, alloc];
                msg_send![alloc, initWithDelegate: self]
            };
            // SAFETY: UIView's `addInteraction:` with a UIInteraction.
            let _: () = unsafe { msg_send![self, addInteraction: &*interaction] };
            *menu = Some(interaction);
        }
        menu.clone()
    }

    /// Shows the edit menu over the selection (touch selections only).
    // `UIMenuController` before iOS 16.
    #[allow(deprecated)]
    fn show_menu(&self) {
        if !self.ivars().touch.get() {
            return;
        }
        let context = self.superview().and_then(|area| {
            area.downcast_ref::<NshView>()
                .and_then(NshView::context_menu)
        });
        if context.as_ref().is_some_and(|items| items.is_empty()) {
            self.hide_menu();
            return;
        }
        let Some(rect) = self.selection_rect() else {
            return;
        };
        if !self.isFirstResponder() && !self.becomeFirstResponder() {
            return;
        }
        match (self.edit_menu(), AnyClass::get(c"UIEditMenuConfiguration")) {
            (Some(menu), Some(configuration)) => {
                let source = CGPoint::new(rect.origin.x + rect.size.width / 2.0, rect.origin.y);
                // SAFETY: UIEditMenuConfiguration's factory (a nil
                // identifier) and the interaction's `presentEditMenuWithConfiguration:`.
                unsafe {
                    let config: Retained<AnyObject> = msg_send![
                        configuration,
                        configurationWithIdentifier: Option::<&AnyObject>::None,
                        sourcePoint: source
                    ];
                    let _: () = msg_send![&*menu, presentEditMenuWithConfiguration: &*config];
                }
            }
            _ => {
                // iOS 15's `UIMenuController` cannot show the app's items.
                if context.is_some() {
                    self.hide_menu();
                    return;
                }
                objc2_ui_kit::UIMenuController::sharedMenuController(self.mtm())
                    .showMenuFromView_rect(self, rect);
            }
        }
    }

    #[allow(deprecated)]
    fn hide_menu(&self) {
        if let Some(menu) = self.ivars().edit_menu.borrow().as_ref() {
            // SAFETY: UIEditMenuInteraction's `dismissMenu`.
            let _: () = unsafe { msg_send![&**menu, dismissMenu] };
        } else if AnyClass::get(c"UIEditMenuInteraction").is_none() {
            objc2_ui_kit::UIMenuController::sharedMenuController(self.mtm()).hideMenuFromView(self);
        }
    }

    /// Whether the edit menu shows.
    #[allow(deprecated)]
    fn menu_visible(&self) -> bool {
        if self.ivars().edit_menu.borrow().is_some() {
            return self.ivars().menu_shown.get();
        }
        objc2_ui_kit::UIMenuController::sharedMenuController(self.mtm()).isMenuVisible()
    }
}

/// Turns the own selection of the texts in `area` on or off, as they are
/// in an area or not.
fn update_texts(area: &UIView) {
    for child in area.subviews().iter() {
        match child.downcast_ref::<TextView>() {
            Some(text) => text.update_own_selection(),
            None => update_texts(&child),
        }
    }
}

#[cfg(test)]
mod tests {
    use objc2::ProtocolType;

    use super::*;

    /// The class registers (objc2 checks the methods' types against the
    /// superclasses' in debug builds) and adopts the delegate protocol.
    #[test]
    fn class_registers() {
        let class = AreaResponder::class();
        assert!(class.conforms_to(
            <dyn UIGestureRecognizerDelegate>::protocol().expect("UIGestureRecognizerDelegate")
        ));
    }

    #[test]
    fn the_highlight_tints_an_opaque_color_and_keeps_a_translucent_one() {
        assert_eq!(
            highlight_color(Color(0x0a84ffff), HIGHLIGHT_ALPHA),
            Color(0x0a84ff33)
        );
        assert_eq!(
            highlight_color(Color(0x0a84ff80), HIGHLIGHT_ALPHA),
            Color(0x0a84ff80)
        );
        assert_eq!(
            highlight_color(Color(0x0a84ff00), HIGHLIGHT_ALPHA),
            Color(0x0a84ff00)
        );
    }

    #[test]
    #[ignore = "requires a UIKit main-thread harness"]
    fn has_press_target_matches_only_enabled_tap_recognizers() {
        use std::{cell::RefCell, sync::Arc};

        use dispatch2::MainThreadBound;
        use nsh_core::{MountBatch, prelude::*};

        struct NoopSink;
        impl nsh_engine::MountSink for NoopSink {
            fn submit(&self, _batch: MountBatch) {}
        }

        #[component]
        fn EmptyApp() -> impl IntoElement {
            view()
        }

        let mtm = MainThreadMarker::new().expect("UIKit needs the main thread");
        let engine = nsh_engine::Engine::start(
            nsh_engine::EngineConfig::new(
                nsh_engine::App::Rust(nsh_engine::Root::of::<EmptyApp>()),
            ),
            crate::text::CoreTextEngine::default,
            NoopSink,
        )
        .expect("engine starts");
        let shared =
            crate::mount::SharedMounter::new(MainThreadBound::new(RefCell::new(None), mtm));
        let target = crate::target::EventTarget::new(
            mtm,
            engine.control(),
            shared,
            crate::scroll_watch::SurfaceScrolls::default(),
        );

        let area = UIView::initWithFrame(
            UIView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(200.0, 100.0)),
        );
        let row = UIView::initWithFrame(
            UIView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(200.0, 40.0)),
        );
        let leaf = UIView::initWithFrame(
            UIView::alloc(mtm),
            CGRect::new(CGPoint::new(10.0, 5.0), CGSize::new(100.0, 30.0)),
        );
        row.addSubview(&leaf);
        area.addSubview(&row);

        let on_leaf = CGPoint::new(20.0, 20.0);
        let below_row = CGPoint::new(20.0, 70.0);

        // Plain selectable area with no press recognizer: pointer drag starts immediately.
        assert!(!has_press_target(&area, on_leaf));

        // Recognizer that only observes style or long presses does not compete with pointer drag.
        let press = crate::press::PressRecognizer::new(mtm, &target);
        row.addGestureRecognizer(&press);
        assert!(!press.handles_tap());
        assert!(!has_press_target(&area, on_leaf));

        press.set_own(true, true, false);
        assert!(!press.handles_tap());
        assert!(!has_press_target(&area, on_leaf));

        // Enabled tap recognizer competes on the row and its descendants, not outside it.
        press.set_own(true, true, true);
        assert!(press.handles_tap());
        assert!(has_press_target(&area, on_leaf));
        assert!(!has_press_target(&area, below_row));

        // Disabling the recognizer drops competition immediately.
        press.setEnabled(false);
        assert!(!press.handles_tap());
        assert!(!has_press_target(&area, on_leaf));

        // Inline TextLink spans compete only when they carry a tap listener:
        // hover/hint-only spans allow immediate selection unless an ancestor handles taps.
        use nsh_core::{
            AttributedText, EventKind, EventMask, ResolvedTextStyle, TextEngine, TextLink,
            TextSpan,
            geometry::{Bounds, Size, point, px},
        };
        let mut press_events = EventMask::default();
        press_events.set(EventKind::Press, true);
        let text = AttributedText {
            text: "hover\nclick".into(),
            spans: vec![TextSpan {
                start: 0,
                end: 11,
                style: ResolvedTextStyle::default(),
            }],
            links: vec![
                TextLink {
                    start: 0,
                    end: 5,
                    node: 10,
                    events: EventMask::default(),
                    focus_stop: false,
                },
                TextLink {
                    start: 6,
                    end: 11,
                    node: 11,
                    events: press_events,
                    focus_stop: true,
                },
            ],
            ..Default::default()
        };
        let ct = crate::text::CoreTextEngine::default();
        let prepared = ct.prepare(&text);
        let layout = ct.layout(&prepared, Size::new(px(180.0), px(50.0)));
        let text_view = TextView::new(mtm);
        let frame = CGRect::new(CGPoint::new(0.0, 45.0), CGSize::new(180.0, 50.0));
        text_view.setFrame(frame);
        text_view.set_layout(
            Arc::new(text),
            layout,
            Bounds::new(point(px(0.0), px(0.0)), Size::new(px(180.0), px(50.0))),
        );
        area.addSubview(&text_view);

        // First line ("hover"): hover-only span is not a tap target.
        let on_hover_span = CGPoint::new(10.0, 52.0);
        // Second line ("click"): pressable link span is a tap target.
        let on_tap_span = CGPoint::new(10.0, 72.0);
        let hover_local = area.convertPoint_toView(on_hover_span, Some(&text_view));
        let tap_local = area.convertPoint_toView(on_tap_span, Some(&text_view));
        assert_eq!(text_view.link_at(hover_local).map(|l| l.node), Some(10));
        assert_eq!(text_view.link_at(tap_local).map(|l| l.node), Some(11));
        assert!(!has_press_target(&area, on_hover_span));
        assert!(has_press_target(&area, on_tap_span));

        // Putting the hover-only text view inside a pressable row still protects the row's tap.
        text_view.removeFromSuperview();
        text_view.setFrame(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(180.0, 40.0),
        ));
        row.addSubview(&text_view);
        press.setEnabled(true);
        assert!(has_press_target(&area, CGPoint::new(10.0, 8.0)));

        // Keep engine alive until after UIKit assertions complete.
        let _ = Arc::new(engine);
    }
}
