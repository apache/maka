//! Range selection of selectable text. [`TextView`] draws CoreText lines
//! itself, so it adopts `UITextInput` (non-editable) and lets a
//! `UITextInteraction` do the rest, as UIKit's own text views do: the long
//! press that selects a word, the loupe, the handles, the highlight (in the
//! view's tint: `selectionColor`) and the edit menu (Copy, Select All, Look
//! Up, Translate, Share). Positions are UTF-16 offsets into the block's text,
//! the indices CoreText's lines use.
//!
//! Only selectable text has the interaction; other text never becomes first
//! responder, so it never sees any of this.

use std::cell::{Cell, RefCell};

use nsh_core::{Affinity, TextPosition};
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::{Retained, Weak},
    runtime::ProtocolObject,
    sel,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSRange, NSSet, NSString};
use objc2_ui_kit::{
    NSWritingDirection, UIControl, UIEvent, UIGestureRecognizer, UIGestureRecognizerState,
    UIImpactFeedbackGenerator, UIImpactFeedbackStyle, UITapGestureRecognizer, UITextInput,
    UITextInputDelegate, UITextInputStringTokenizer, UITextInteraction, UITextInteractionMode,
    UITextLayoutDirection, UITextPosition, UITextRange, UITextSelectionRect, UITouch, UIView,
};

use crate::{
    native_view::NshView,
    text::{CoreTextLayout, line_of},
    text_view::TextView,
};

define_class!(
    /// A position in the text (UTF-16 offset).
    #[unsafe(super(UITextPosition, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = usize]
    pub(crate) struct Position;
);

impl Position {
    fn make(mtm: MainThreadMarker, offset: usize) -> Retained<UITextPosition> {
        let this = Self::alloc(mtm).set_ivars(offset);
        // SAFETY: NSObject's `init`.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        Retained::into_super(this)
    }
}

define_class!(
    /// A range of the text (UTF-16 offsets, `start <= end`).
    #[unsafe(super(UITextRange, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = (usize, usize)]
    pub(crate) struct Range;

    impl Range {
        #[unsafe(method(isEmpty))]
        fn is_empty(&self) -> bool {
            let (start, end) = *self.ivars();
            start == end
        }

        #[unsafe(method_id(start))]
        fn start(&self) -> Retained<UITextPosition> {
            Position::make(self.mtm(), self.ivars().0)
        }

        #[unsafe(method_id(end))]
        fn end(&self) -> Retained<UITextPosition> {
            Position::make(self.mtm(), self.ivars().1)
        }
    }
);

impl Range {
    fn make(mtm: MainThreadMarker, a: usize, b: usize) -> Retained<UITextRange> {
        let this = Self::alloc(mtm).set_ivars((a.min(b), a.max(b)));
        // SAFETY: NSObject's `init`.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        Retained::into_super(this)
    }
}

define_class!(
    /// One line's part of a selection, for UIKit's highlight and handles.
    #[unsafe(super(UITextSelectionRect, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SelectionRectIvars]
    pub(crate) struct SelectionRect;

    impl SelectionRect {
        #[unsafe(method(rect))]
        fn rect(&self) -> CGRect {
            self.ivars().rect
        }

        #[unsafe(method(writingDirection))]
        fn writing_direction(&self) -> NSWritingDirection {
            self.ivars().direction
        }

        #[unsafe(method(containsStart))]
        fn contains_start(&self) -> bool {
            self.ivars().start
        }

        #[unsafe(method(containsEnd))]
        fn contains_end(&self) -> bool {
            self.ivars().end
        }

        #[unsafe(method(isVertical))]
        fn is_vertical(&self) -> bool {
            false
        }
    }
);

pub(crate) struct SelectionRectIvars {
    rect: CGRect,
    direction: NSWritingDirection,
    start: bool,
    end: bool,
}

impl SelectionRect {
    /// One left-to-right line's rect of a range, holding its start and/or
    /// end (a rich editor sink's selection for accessibility clients,
    /// `input::SinkMirror`).
    pub(crate) fn line(
        mtm: MainThreadMarker,
        rect: CGRect,
        start: bool,
        end: bool,
    ) -> Retained<UITextSelectionRect> {
        Self::make(
            mtm,
            SelectionRectIvars {
                rect,
                direction: NSWritingDirection::LeftToRight,
                start,
                end,
            },
        )
    }

    fn make(mtm: MainThreadMarker, ivars: SelectionRectIvars) -> Retained<UITextSelectionRect> {
        let this = Self::alloc(mtm).set_ivars(ivars);
        // SAFETY: NSObject's `init`.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        Retained::into_super(this)
    }
}

pub(crate) struct OutsideTapIvars {
    /// The first responder the selection ends with.
    responder: Weak<UIView>,
    /// The view the selection is in: taps on it are its own.
    inside: Weak<UIView>,
}

define_class!(
    /// The tap that ends a selection: on the page around what is selected,
    /// where nothing takes it. UIKit does not end one there, and a view that
    /// takes presses or a control may act on what is selected (a toolbar of
    /// the app's, a header's button). It is on the page only while the
    /// selection's view is the first responder, and only watches: the touch
    /// goes on to the views under it.
    #[unsafe(super(UITapGestureRecognizer, UIGestureRecognizer, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = OutsideTapIvars]
    pub(crate) struct OutsideTap;

    impl OutsideTap {
        #[unsafe(method(touchesBegan:withEvent:))]
        fn touches_began(&self, touches: &NSSet<UITouch>, event: &UIEvent) {
            if touches.anyObject().is_some_and(|touch| self.ignores(&touch)) {
                // SAFETY: `setState:` is the subclass API of
                // UIGestureRecognizer.
                let _: () = unsafe { msg_send![self, setState: UIGestureRecognizerState::Failed] };
                return;
            }
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), touchesBegan: touches, withEvent: event] };
        }

        #[unsafe(method(canPreventGestureRecognizer:))]
        fn can_prevent(&self, _other: &UIGestureRecognizer) -> bool {
            false
        }

        /// Only a scroll fails it: a page flicked a little way is still a tap
        /// to UIKit, and scrolling keeps the selection.
        #[unsafe(method(canBePreventedByGestureRecognizer:))]
        fn can_be_prevented(&self, other: &UIGestureRecognizer) -> bool {
            crate::selectable_view::is_scroll_pan(other)
        }

        #[unsafe(method(endSelection:))]
        fn end_selection(&self, _recognizer: &UIGestureRecognizer) {
            match self.ivars().responder.load() {
                Some(responder) => {
                    responder.resignFirstResponder();
                }
                // Gone without resigning.
                None => self.detach(),
            }
        }
    }
);

impl OutsideTap {
    /// Watches the page around `inside`, whose selection `responder` (the
    /// first responder) has. `None` out of a page.
    pub(crate) fn attach(responder: &UIView, inside: &UIView) -> Option<Retained<Self>> {
        // The outermost of NSH's own views: the surface's root or a modal's.
        // UIKit shows the edit menu beside it, in the window.
        let mut page = None;
        let mut parent = inside.superview();
        while let Some(view) = parent {
            parent = view.superview();
            if view.isKindOfClass(NshView::class()) {
                page = Some(view);
            }
        }
        let page = page?;
        let this = Self::alloc(responder.mtm()).set_ivars(OutsideTapIvars {
            responder: Weak::from_retained(&responder.retain()),
            inside: Weak::from_retained(&inside.retain()),
        });
        // SAFETY: UIGestureRecognizer's `init`; the action is its own.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        // SAFETY: a recognizer does not retain its targets: this one lives as
        // long as itself.
        unsafe { this.addTarget_action(&this, sel!(endSelection:)) };
        this.setCancelsTouchesInView(false);
        this.setDelaysTouchesEnded(false);
        page.addGestureRecognizer(&this);
        Some(this)
    }

    /// Leaves the page.
    pub(crate) fn detach(&self) {
        if let Some(page) = self.view() {
            page.removeGestureRecognizer(self);
        }
    }

    /// Whether a tap of `touch` keeps the selection.
    fn ignores(&self, touch: &UITouch) -> bool {
        let (Some(hit), Some(inside), Some(page)) =
            (touch.view(), self.ivars().inside.load(), self.view())
        else {
            return false;
        };
        let control = |view: &UIView| {
            let mut current = Some(view.retain());
            while let Some(view) = current {
                if view.isKindOfClass(UIControl::class()) {
                    return true;
                }
                current = view.superview();
            }
            false
        };
        hit.isDescendantOfView(&inside)
            || control(&hit)
            || crate::selectable_view::has_press_target(&page, touch.locationInView(Some(&page)))
    }
}

/// The offset of a position UIKit got from the view (0 for any other).
pub(crate) fn offset(position: &UITextPosition) -> usize {
    position
        .downcast_ref::<Position>()
        .map_or(0, |p| *p.ivars())
}

/// The offsets of a range UIKit got from the view.
pub(crate) fn bounds(range: &UITextRange) -> (usize, usize) {
    range.downcast_ref::<Range>().map_or((0, 0), |r| *r.ivars())
}

/// A text view's selection state.
#[derive(Default)]
pub(crate) struct Selection {
    /// The selected range, while there is one.
    range: Cell<Option<(usize, usize)>>,
    interaction: RefCell<Option<Retained<UITextInteraction>>>,
    /// UIKit's observer of the selection, while the view is first responder.
    delegate: RefCell<Option<Weak<ProtocolObject<dyn UITextInputDelegate>>>>,
    /// The text as UIKit reads it (made on first use).
    text: RefCell<Option<Retained<NSString>>>,
    tokenizer: RefCell<Option<Retained<UITextInputStringTokenizer>>>,
    /// The haptic of a long press selecting (made on first use).
    feedback: RefCell<Option<Retained<UIImpactFeedbackGenerator>>>,
    /// Ends the selection from around the text, while the view is first
    /// responder.
    outside_tap: RefCell<Option<Retained<OutsideTap>>>,
}

impl Selection {
    /// Selection is on (the interaction is attached).
    pub(crate) fn is_on(&self) -> bool {
        self.interaction.borrow().is_some()
    }
}

impl TextView {
    /// Turns selection on or off and gives it `color` (the view's tint;
    /// the inherited one when `None`). Called with every new text.
    pub(crate) fn set_selectable(
        &self,
        selectable: bool,
        color: Option<nsh_core::Color>,
        text_changed: bool,
    ) {
        let state = &self.ivars().selection;
        if text_changed {
            *state.text.borrow_mut() = None;
            if state.range.get().is_some() {
                // Offsets into the old text mean nothing in the new one.
                self.resignFirstResponder();
            }
        }
        let has = state.interaction.borrow().is_some();
        match (has, selectable) {
            (false, true) => {
                let interaction = UITextInteraction::textInteractionForMode(
                    UITextInteractionMode::NonEditable,
                    self.mtm(),
                );
                // SAFETY: the view adopts UITextInput; the interaction keeps
                // it weakly.
                unsafe { interaction.setTextInput(Some(self)) };
                self.addInteraction(ProtocolObject::from_ref(&*interaction));
                self.setUserInteractionEnabled(true);
                *state.interaction.borrow_mut() = Some(interaction);
            }
            (true, false) => {
                self.resignFirstResponder();
                if let Some(interaction) = state.interaction.borrow_mut().take() {
                    self.removeInteraction(ProtocolObject::from_ref(&*interaction));
                }
            }
            _ => {}
        }
        if selectable {
            // UIKit draws the handles, and the highlight from them, in one
            // tint: the color made opaque, so a translucent highlight keeps
            // handles as solid as UIKit's (`handle_color`).
            let tint = color.map(|c| {
                let (r, g, b, a) = nsh_core::selection::handle_color(c).to_f64();
                objc2_ui_kit::UIColor::colorWithRed_green_blue_alpha(r, g, b, a)
            });
            // SAFETY: a plain setter.
            unsafe { self.setTintColor(tint.as_deref()) };
        }
    }

    /// The text has a selection.
    pub(crate) fn has_selection(&self) -> bool {
        self.ivars()
            .selection
            .range
            .get()
            .is_some_and(|(a, b)| a < b)
    }

    /// The whole text is selected.
    pub(crate) fn all_selected(&self) -> bool {
        self.ivars().selection.range.get() == Some((0, self.text_length()))
    }

    /// The selected text as a copy gives it
    /// ([`nsh_core::AttributedText::copied_text`]; `None` when nothing is
    /// left of it).
    pub(crate) fn selected_string(&self) -> Option<String> {
        let (a, b) = self.ivars().selection.range.get().filter(|(a, b)| a < b)?;
        let text = self.ivars().text.borrow();
        Some(text.as_ref()?.copied_text(a as u32..b as u32)).filter(|t| !t.is_empty())
    }

    /// Changes the selection from code (not UIKit), telling UIKit's
    /// observer.
    pub(crate) fn change_selection(&self, range: Option<(usize, usize)>) {
        let state = &self.ivars().selection;
        if state.range.get() == range {
            return;
        }
        let delegate = state.delegate.borrow().as_ref().and_then(Weak::load);
        let input = ProtocolObject::<dyn UITextInput>::from_ref(self);
        if let Some(d) = &delegate {
            d.selectionWillChange(Some(input));
        }
        state.range.set(range);
        if let Some(d) = &delegate {
            d.selectionDidChange(Some(input));
        }
    }

    /// The view became first responder: its selection starts.
    pub(crate) fn start_selection(&self) {
        let tap = OutsideTap::attach(self, self);
        if let Some(old) = self.ivars().selection.outside_tap.replace(tap) {
            old.detach();
        }
    }

    /// The view stopped being first responder: no selection, and no
    /// tokenizer (it may hold the view) until UIKit asks again.
    pub(crate) fn end_selection(&self) {
        if let Some(tap) = self.ivars().selection.outside_tap.take() {
            tap.detach();
        }
        self.change_selection(None);
        *self.ivars().selection.tokenizer.borrow_mut() = None;
    }

    pub(crate) fn sel_selected_range(&self) -> Option<Retained<UITextRange>> {
        let (a, b) = self.ivars().selection.range.get()?;
        Some(Range::make(self.mtm(), a, b))
    }

    pub(crate) fn sel_set_selected_range(&self, range: Option<&UITextRange>) {
        let range = range.map(bounds).filter(|(a, b)| a < b);
        let len = self.text_length();
        let had = self.has_selection();
        self.ivars()
            .selection
            .range
            .set(range.map(|(a, b)| (a.min(len), b.min(len))));
        // Only UIKit's interaction sets the range here (code goes through
        // `change_selection`): a gesture (the long press, a double tap)
        // started a selection. UIKit's own text views play a haptic then;
        // the interaction on a custom `UITextInput` plays none (#2513 gave
        // selectable views theirs).
        if !had && self.has_selection() {
            self.feedback().impactOccurred();
        }
    }

    /// The haptic of a long press selecting: a medium impact, the weight
    /// of a long press opening a menu, as in a selectable view
    /// (`selectable_view.rs`).
    // `initWithStyle:` is deprecated from iOS 17.5 for
    // `feedbackGeneratorForView:`, which iOS 15 lacks.
    #[allow(deprecated)]
    fn feedback(&self) -> Retained<UIImpactFeedbackGenerator> {
        self.ivars()
            .selection
            .feedback
            .borrow_mut()
            .get_or_insert_with(|| {
                UIImpactFeedbackGenerator::initWithStyle(
                    self.mtm().alloc(),
                    UIImpactFeedbackStyle::Medium,
                )
            })
            .clone()
    }

    /// A finger landed on selectable text with nothing selected: readies
    /// the Taptic Engine, so the haptic comes as the long press selects
    /// (UIKit keeps it ready for a few seconds).
    pub(crate) fn prepare_selection_haptic(&self) {
        if self.ivars().selection.is_on() && !self.has_selection() {
            self.feedback().prepare();
        }
    }

    pub(crate) fn sel_delegate(&self) -> Option<Retained<ProtocolObject<dyn UITextInputDelegate>>> {
        self.ivars()
            .selection
            .delegate
            .borrow()
            .as_ref()
            .and_then(Weak::load)
    }

    pub(crate) fn sel_set_delegate(
        &self,
        delegate: Option<&ProtocolObject<dyn UITextInputDelegate>>,
    ) {
        *self.ivars().selection.delegate.borrow_mut() = delegate.map(Weak::from);
    }

    pub(crate) fn sel_tokenizer(
        &self,
    ) -> Retained<ProtocolObject<dyn objc2_ui_kit::UITextInputTokenizer>> {
        let mut tokenizer = self.ivars().selection.tokenizer.borrow_mut();
        let tokenizer = tokenizer.get_or_insert_with(|| {
            // SAFETY: the view adopts UITextInput.
            unsafe {
                UITextInputStringTokenizer::initWithTextInput(
                    UITextInputStringTokenizer::alloc(self.mtm()),
                    self,
                )
            }
        });
        ProtocolObject::from_retained(tokenizer.clone())
    }

    /// The text as an NSString (UTF-16, as UIKit counts).
    pub(crate) fn ns_text(&self) -> Retained<NSString> {
        let mut cached = self.ivars().selection.text.borrow_mut();
        cached
            .get_or_insert_with(|| {
                let text = self.ivars().text.borrow();
                NSString::from_str(text.as_ref().map_or("", |t| &t.text))
            })
            .clone()
    }

    pub(crate) fn text_length(&self) -> usize {
        self.ns_text().length()
    }

    pub(crate) fn sel_text_in(&self, range: &UITextRange) -> Option<Retained<NSString>> {
        let len = self.text_length();
        let (a, b) = bounds(range);
        let (a, b) = (a.min(len), b.min(len));
        Some(self.ns_text().substringWithRange(NSRange::new(a, b - a)))
    }

    pub(crate) fn sel_position(&self, offset: usize) -> Retained<UITextPosition> {
        Position::make(self.mtm(), offset)
    }

    pub(crate) fn sel_range(
        &self,
        a: &UITextPosition,
        b: &UITextPosition,
    ) -> Retained<UITextRange> {
        Range::make(self.mtm(), offset(a), offset(b))
    }

    /// `offset` moved by `by`, if it stays in the text.
    pub(crate) fn sel_moved(
        &self,
        position: &UITextPosition,
        by: isize,
    ) -> Option<Retained<UITextPosition>> {
        let to = offset(position).checked_add_signed(by)?;
        (to <= self.text_length()).then(|| Position::make(self.mtm(), to))
    }

    /// `position` moved `by` in `direction`: characters left and right,
    /// lines up and down (keeping the x).
    pub(crate) fn sel_moved_in(
        &self,
        position: &UITextPosition,
        direction: UITextLayoutDirection,
        by: isize,
    ) -> Option<Retained<UITextPosition>> {
        let rtl = self.ivars().text.borrow().as_ref().is_some_and(|t| t.rtl);
        let forward = if rtl {
            UITextLayoutDirection::Left
        } else {
            UITextLayoutDirection::Right
        };
        let backward = if rtl {
            UITextLayoutDirection::Right
        } else {
            UITextLayoutDirection::Left
        };
        if direction == forward {
            return self.sel_moved(position, by);
        }
        if direction == backward {
            return self.sel_moved(position, -by);
        }
        let at = offset(position);
        let len = self.text_length();
        let to = self
            .with_text(|text, _| {
                let lines = text.boxes();
                let line = line_of(&lines, at, Affinity::Downstream)?;
                let target = if direction == UITextLayoutDirection::Up {
                    line as isize - by
                } else {
                    line as isize + by
                };
                Some(match usize::try_from(target) {
                    Err(_) => 0,
                    Ok(t) if t >= lines.len() => len,
                    Ok(t) => lines.get(t)?.index_at(lines.get(line)?.x_of(at)),
                })
            })
            .flatten()?;
        Some(Position::make(self.mtm(), to))
    }

    /// The end of `range` farthest in `direction`.
    pub(crate) fn sel_farthest(
        &self,
        range: &UITextRange,
        direction: UITextLayoutDirection,
    ) -> Retained<UITextPosition> {
        let (a, b) = bounds(range);
        let start =
            direction == UITextLayoutDirection::Left || direction == UITextLayoutDirection::Up;
        Position::make(self.mtm(), if start { a } else { b })
    }

    /// The character next to `position` in `direction`.
    pub(crate) fn sel_extend(
        &self,
        position: &UITextPosition,
        direction: UITextLayoutDirection,
    ) -> Retained<UITextRange> {
        let at = offset(position);
        let back =
            direction == UITextLayoutDirection::Left || direction == UITextLayoutDirection::Up;
        let other = if back {
            at.saturating_sub(1)
        } else {
            (at + 1).min(self.text_length())
        };
        Range::make(self.mtm(), at, other)
    }

    pub(crate) fn sel_direction(&self) -> NSWritingDirection {
        if self.ivars().text.borrow().as_ref().is_some_and(|t| t.rtl) {
            NSWritingDirection::RightToLeft
        } else {
            NSWritingDirection::LeftToRight
        }
    }

    /// Runs `f` with the laid out text and the origin of its content box
    /// (the view coordinates of the layout's content coordinates). `None`
    /// without a layout.
    fn with_text<R>(&self, f: impl FnOnce(&CoreTextLayout, CGPoint) -> R) -> Option<R> {
        let layout = self.ivars().layout.borrow();
        let (layout, content) = layout.as_ref()?;
        let text = layout.downcast::<CoreTextLayout>()?;
        let origin = CGPoint::new(content.origin.x.0 as CGFloat, content.origin.y.0 as CGFloat);
        Some(f(text, origin))
    }

    /// The caret position nearest to `point` (view coordinates), within
    /// `range` if given.
    pub(crate) fn sel_closest(
        &self,
        point: CGPoint,
        range: Option<&UITextRange>,
    ) -> Option<Retained<UITextPosition>> {
        let mut at = self.closest_offset(point);
        if let Some(range) = range {
            let (a, b) = bounds(range);
            at = at.clamp(a, b);
        }
        Some(Position::make(self.mtm(), at.min(self.text_length())))
    }

    /// The caret offset nearest to `point` (view coordinates).
    pub(crate) fn closest_offset(&self, point: CGPoint) -> usize {
        self.with_text(|text, o| {
            text.position_at(CGPoint::new(point.x - o.x, point.y - o.y))
                .offset as usize
        })
        .unwrap_or(0)
    }

    /// The character under `point`.
    pub(crate) fn sel_character_at(&self, point: CGPoint) -> Option<Retained<UITextRange>> {
        let at = offset(&*self.sel_closest(point, None)?);
        Some(Range::make(
            self.mtm(),
            at,
            (at + 1).min(self.text_length()),
        ))
    }

    /// The caret's rect before character `position`.
    pub(crate) fn sel_caret(&self, position: &UITextPosition) -> CGRect {
        self.caret_rect_at(offset(position), false)
    }

    /// The caret's rect at offset `at` (view coordinates); `trailing`
    /// puts an offset where a line wraps at the end of the line before
    /// (where a selection that ends there ends) rather than at the start
    /// of the next.
    pub(crate) fn caret_rect_at(&self, at: usize, trailing: bool) -> CGRect {
        let affinity = if trailing {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        };
        let position = TextPosition::new(u32::try_from(at).unwrap_or(u32::MAX), affinity);
        // UIKit's caret is a 2 point wide bar; the layout's is zero wide.
        self.with_text(|text, o| {
            let rect = text.caret_box(position)?;
            Some(CGRect::new(
                CGPoint::new(rect.origin.x + o.x, rect.origin.y + o.y),
                CGSize::new(2.0, rect.size.height),
            ))
        })
        .flatten()
        .unwrap_or_else(|| {
            let content = self
                .content_box()
                .unwrap_or(CGRect::new(CGPoint::ZERO, CGSize::ZERO));
            CGRect::new(content.origin, CGSize::new(2.0, content.size.height))
        })
    }

    /// The box the text is laid out in (view coordinates).
    pub(crate) fn content_box(&self) -> Option<CGRect> {
        let layout = self.ivars().layout.borrow();
        let (_, c) = layout.as_ref()?;
        Some(CGRect::new(
            CGPoint::new(c.origin.x.0 as CGFloat, c.origin.y.0 as CGFloat),
            CGSize::new(c.size.width.0 as CGFloat, c.size.height.0 as CGFloat),
        ))
    }

    /// The rects of `range` on each line it covers.
    fn rects(&self, range: &UITextRange) -> Vec<(CGRect, bool, bool)> {
        let (a, b) = bounds(range);
        self.range_rects(a, b)
    }

    /// The rects of the UTF-16 range `a..b` on each line it covers (view
    /// coordinates), with whether each holds its start and its end.
    pub(crate) fn range_rects(&self, a: usize, b: usize) -> Vec<(CGRect, bool, bool)> {
        self.with_text(|text, o| {
            let mut boxes = text.range_boxes(a, b);
            for (rect, ..) in &mut boxes {
                rect.origin.x += o.x;
                rect.origin.y += o.y;
            }
            boxes
        })
        .unwrap_or_default()
    }

    pub(crate) fn sel_first_rect(&self, range: &UITextRange) -> CGRect {
        self.rects(range)
            .first()
            .map_or(CGRect::new(CGPoint::ZERO, CGSize::ZERO), |r| r.0)
    }

    pub(crate) fn sel_rects(&self, range: &UITextRange) -> Retained<NSArray<UITextSelectionRect>> {
        let direction = self.sel_direction();
        let rects: Vec<_> = self
            .rects(range)
            .into_iter()
            .map(|(rect, start, end)| {
                SelectionRect::make(
                    self.mtm(),
                    SelectionRectIvars {
                        rect,
                        direction,
                        start,
                        end,
                    },
                )
            })
            .collect();
        NSArray::from_retained_slice(&rects)
    }

    /// No keyboard comes up for a text that is only selected.
    pub(crate) fn sel_input_view(&self) -> Retained<UIView> {
        UIView::initWithFrame(
            UIView::alloc(self.mtm()),
            CGRect::new(CGPoint::ZERO, CGSize::ZERO),
        )
    }
}

#[cfg(test)]
mod tests {
    use objc2::{ClassType, ProtocolType};

    use super::*;

    /// The classes register: their methods' types match UIKit's protocols
    /// and superclasses (objc2 checks them in debug builds).
    #[test]
    fn classes_register() {
        let _ = Position::class();
        let _ = Range::class();
        let _ = SelectionRect::class();
        let class = TextView::class();
        assert!(class.conforms_to(<dyn UITextInput>::protocol().expect("UITextInput")));
        // Declared by `UITextInput` only from iOS 18, so defined on the
        // class itself: still there for UIKit to ask.
        assert!(class.instance_method(objc2::sel!(isEditable)).is_some());
    }

    /// UIKit can pass nil where `UITextInput` declares a position or a
    /// range (the edit menu of a secondary click on text with nothing
    /// selected asked for a position moved from a nil one): every method
    /// answers "nothing" instead of messaging nil, which aborts the app.
    #[test]
    fn nil_positions_and_ranges_answer_nothing() {
        use objc2_foundation::{NSComparisonResult, NSInteger};
        use objc2_ui_kit::{UITextSelectionRect, UITextStorageDirection};

        // SAFETY: the view is made, used and dropped on this thread
        // alone, outside any window: UIKit never sees it. (Answers that
        // make a position, such as `closestPositionToPoint:withinRange:`'s
        // for a nil range, check for the main thread and are left out.)
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let view = TextView::new(mtm);
        let view = &*view;
        let none_position: Option<&UITextPosition> = None;
        let none_range: Option<&UITextRange> = None;
        // Made here: the view's own would ask for the main thread, and a
        // test runs on another.
        let start = Position::make(mtm, 0);
        let start = Some(&*start);
        let right = UITextLayoutDirection::Right;

        // SAFETY (each call below): the selectors of `UITextInput` with
        // the argument types it declares, nil where UIKit passed nil.
        unsafe {
            let p: Option<Retained<UITextPosition>> =
                msg_send![view, positionFromPosition: none_position, offset: 1 as NSInteger];
            assert!(p.is_none());
            let p: Option<Retained<UITextPosition>> = msg_send![
                view,
                positionFromPosition: none_position,
                inDirection: right,
                offset: 1 as NSInteger
            ];
            assert!(p.is_none());
            let r: Option<Retained<UITextRange>> =
                msg_send![view, textRangeFromPosition: none_position, toPosition: start];
            assert!(r.is_none());
            let r: Option<Retained<UITextRange>> =
                msg_send![view, textRangeFromPosition: start, toPosition: none_position];
            assert!(r.is_none());
            let c: NSComparisonResult =
                msg_send![view, comparePosition: none_position, toPosition: start];
            assert_eq!(c, NSComparisonResult::Same);
            let c: NSComparisonResult =
                msg_send![view, comparePosition: start, toPosition: none_position];
            assert_eq!(c, NSComparisonResult::Same);
            let o: NSInteger =
                msg_send![view, offsetFromPosition: none_position, toPosition: start];
            assert_eq!(o, 0);
            let o: NSInteger =
                msg_send![view, offsetFromPosition: start, toPosition: none_position];
            assert_eq!(o, 0);
            let p: Option<Retained<UITextPosition>> =
                msg_send![view, positionWithinRange: none_range, farthestInDirection: right];
            assert!(p.is_none());
            let r: Option<Retained<UITextRange>> = msg_send![view, characterRangeByExtendingPosition: none_position, inDirection: right];
            assert!(r.is_none());
            let _: NSWritingDirection = msg_send![
                view,
                baseWritingDirectionForPosition: none_position,
                inDirection: UITextStorageDirection::Forward
            ];
            let _: () = msg_send![
                view,
                setBaseWritingDirection: NSWritingDirection::LeftToRight,
                forRange: none_range
            ];
            let rect: CGRect = msg_send![view, firstRectForRange: none_range];
            assert_eq!(rect, CGRect::ZERO);
            let rect: CGRect = msg_send![view, caretRectForPosition: none_position];
            assert_eq!(rect, CGRect::ZERO);
            let rects: Retained<NSArray<UITextSelectionRect>> =
                msg_send![view, selectionRectsForRange: none_range];
            assert_eq!(rects.count(), 0);
            let t: Option<Retained<NSString>> = msg_send![view, textInRange: none_range];
            assert!(t.is_none());
            let text = NSString::from_str("x");
            let _: () = msg_send![view, replaceRange: none_range, withText: &*text];
            let none_text: Option<&NSString> = None;
            let _: () = msg_send![view, insertText: none_text];
            let _: () = msg_send![view, setSelectedTextRange: none_range];
        }
    }

    /// A selection puts the tap that ends it on the page around it, and
    /// takes it along as it ends.
    #[test]
    #[ignore = "requires a UIKit main-thread harness"]
    fn a_selection_listens_for_a_tap_around_it() {
        let mtm = MainThreadMarker::new().expect("UIKit needs the main thread");
        let (page, row) = (NshView::new(mtm), NshView::new(mtm));
        let text = TextView::new(mtm);
        page.addSubview(&row);
        row.addSubview(&text);
        let taps = |view: &UIView| {
            let all = view.gestureRecognizers();
            all.map_or(0, |all| {
                all.iter()
                    .filter(|r| r.isKindOfClass(OutsideTap::class()))
                    .count()
            })
        };
        for _ in 0..2 {
            text.start_selection();
            text.start_selection();
            assert_eq!((taps(&page), taps(&row)), (1, 0));
            text.end_selection();
            assert_eq!(taps(&page), 0);
        }
    }

    /// A type encoding without its frame offsets (`@24@0:8` → `@@:`).
    fn shape(types: &std::ffi::CStr) -> String {
        types
            .to_string_lossy()
            .chars()
            .filter(|c| !c.is_ascii_digit())
            .collect()
    }

    /// The methods each class defines have the types UIKit declares for
    /// them (objc2 does not check protocols': a wrong one would crash
    /// when UIKit calls it), and every required one of UITextInput is
    /// there.
    #[test]
    fn methods_match_uikit() {
        use objc2::{ffi, runtime::AnyClass};
        let protocols = [
            <dyn UITextInput>::protocol().expect("UITextInput"),
            <dyn objc2_ui_kit::UIKeyInput>::protocol().expect("UIKeyInput"),
        ];
        let check = |class: &AnyClass, superclass: &AnyClass| {
            let mut checked = 0;
            for method in class.instance_methods().iter() {
                let sel = method.name();
                // SAFETY: a method of the class.
                let ours = shape(unsafe {
                    std::ffi::CStr::from_ptr(ffi::method_getTypeEncoding(*method))
                });
                let mut declared = None;
                for protocol in protocols {
                    for required in [true, false] {
                        // SAFETY: a protocol and a selector.
                        let d = unsafe {
                            ffi::protocol_getMethodDescription(
                                protocol,
                                sel,
                                objc2::runtime::Bool::new(required),
                                objc2::runtime::Bool::YES,
                            )
                        };
                        if d.name.is_some() && !d.types.is_null() {
                            // SAFETY: the runtime's C string.
                            declared = Some(shape(unsafe { std::ffi::CStr::from_ptr(d.types) }));
                        }
                    }
                }
                if declared.is_none()
                    && let Some(inherited) = superclass.instance_method(sel)
                {
                    // SAFETY: a method of the superclass.
                    declared = Some(shape(unsafe {
                        std::ffi::CStr::from_ptr(ffi::method_getTypeEncoding(inherited))
                    }));
                }
                if let Some(declared) = declared {
                    assert_eq!(ours, declared, "{sel}");
                    checked += 1;
                }
            }
            checked
        };
        assert!(check(TextView::class(), UIView::class()) >= 30);
        assert_eq!(check(Range::class(), UITextRange::class()), 3);
        assert_eq!(
            check(SelectionRect::class(), UITextSelectionRect::class()),
            5
        );
        for protocol in protocols {
            let mut count = 0;
            // SAFETY: a protocol; the list is freed below.
            let list = unsafe {
                ffi::protocol_copyMethodDescriptionList(
                    protocol,
                    objc2::runtime::Bool::YES,
                    objc2::runtime::Bool::YES,
                    &mut count,
                )
            };
            for i in 0..count as usize {
                // SAFETY: `count` descriptions.
                let sel = unsafe { (*list.add(i)).name }.expect("name");
                assert!(
                    TextView::class().instance_method(sel).is_some(),
                    "{sel} is missing"
                );
            }
            // SAFETY: the runtime's allocation.
            unsafe { ffi::free(list.cast()) };
        }
    }
}
