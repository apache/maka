use std::{cell::RefCell, sync::Arc};

use nsh_core::{
    AttributedText, Bounds, Points, TextLayout, TextLink,
    transition::{Recolor, TextColor},
};
use nsh_platform_apple::core_text::{
    RunUnderline, decoration_key, is_attachment_run, line_underlines, run_visual_span,
    strikethrough_key, stroke_decoration, stroke_underline, underline_key,
};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, ProtocolObject, Sel},
    sel,
};
use objc2_core_foundation::{
    CFArray, CFDictionary, CFIndex, CFNumber, CFRange, CFRetained, CFString, CFType,
    CGAffineTransform, CGFloat, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{CGColor, CGContext};
use objc2_core_text::{CTFont, CTRun, kCTBaselineOffsetAttributeName, kCTFontAttributeName};
use objc2_foundation::{
    NSArray, NSAttributedStringKey, NSComparisonResult, NSDictionary, NSInteger, NSObject,
    NSObjectProtocol, NSRange, NSSet, NSString,
};
use objc2_quartz_core::{CALayer, CALayerDelegate};
use objc2_ui_kit::{
    NSWritingDirection, UIAccessibilityTraitStaticText, UIAccessibilityTraits, UIColor, UIEvent,
    UIGraphicsGetCurrentContext, UIKeyInput, UIResponder, UITextInput, UITextInputDelegate,
    UITextInputTokenizer, UITextInputTraits, UITextLayoutDirection, UITextPosition, UITextRange,
    UITextSelectionRect, UITextStorageDirection, UITouch, UIView,
};

use crate::{
    native_view::NshView,
    text::{CoreTextLayout, LaidLine},
    text_selection::{self, Selection},
};

/// A run's decoration lines, which [`draw_decorations`] draws once it has
/// the line's all.
struct DecorationPiece {
    /// The run's decoration attributes (style, thickness and offset), and
    /// its strikethrough's and its underline's color: the runs of a span's
    /// text in several fonts have the same, and side by side they make one
    /// line.
    decoration: Option<CFRetained<CFType>>,
    /// Where its strikethrough and its underline go (y-up), if drawn.
    strike: Option<(CFRetained<CGColor>, CGFloat)>,
    /// With the line's underline (`line_underlines`), whose style,
    /// thickness and length it draws.
    under: Option<(CFRetained<CGColor>, CGFloat, RunUnderline)>,
    x: CGFloat,
    width: CGFloat,
    style: i32,
    thickness: CGFloat,
}

/// Draws the decoration lines: strikethroughs and underlines (y-up text
/// space).
fn draw_decorations(cx: &CGContext, line: &LaidLine) {
    let mut pieces = Vec::new();
    let mut positions = Vec::new();
    let whole = CFRange {
        location: 0,
        length: 0,
    };
    // SAFETY: the line's own run array (of CTRuns) and their attribute
    // dictionaries, whose values have the types set by the text engine.
    unsafe {
        let underlines = line_underlines(&line.line);
        let runs = line.line.glyph_runs();
        for i in 0..runs.count() {
            let run = &*runs.value_at_index(i).cast::<CTRun>();
            if is_attachment_run(run) {
                continue;
            }
            let attributes = run.attributes();
            let attributes: &CFDictionary<CFString, CFType> = attributes.cast_unchecked();
            let strike = attributes
                .get(strikethrough_key())
                .and_then(|c| c.downcast::<CGColor>().ok());
            let under = attributes
                .get(underline_key())
                .and_then(|c| c.downcast::<CGColor>().ok());
            if strike.is_none() && under.is_none() {
                continue;
            }
            let Some(font) = attributes
                .get(kCTFontAttributeName)
                .and_then(|f| f.downcast::<CTFont>().ok())
            else {
                continue;
            };
            // The strikethrough's style and thickness; an underline's
            // come with it.
            let (mut style, mut thickness) = (0, 0.0);
            let decoration = attributes.get(decoration_key());
            if let Some(d) = decoration
                .clone()
                .and_then(|d| d.downcast::<CFArray>().ok())
            {
                let n = |i: CFIndex| {
                    (*d.value_at_index(i).cast::<CFNumber>())
                        .as_cgfloat()
                        .unwrap_or(0.0)
                };
                style = n(0) as i32;
                thickness = n(1);
            }
            if thickness <= 0.0 {
                thickness = font.underline_thickness().max(1.0);
            }
            // The lines of a shifted run go with its glyphs.
            let shift = attributes
                .get(kCTBaselineOffsetAttributeName)
                .and_then(|n| n.downcast::<CFNumber>().ok())
                .and_then(|n| n.as_cgfloat())
                .unwrap_or(0.0);
            let Some((left, width)) = run_visual_span(run, whole, &mut positions) else {
                continue;
            };
            let mut piece = DecorationPiece {
                decoration,
                strike: None,
                under: None,
                x: line.origin.x + left,
                width,
                style,
                thickness,
            };
            if let Some(color) = strike {
                piece.strike = Some((color, line.origin.y + shift + font.x_height() / 2.0));
            }
            // Below the baseline: the browser's position, or the offset
            // (`line_underlines`).
            if let Some((color, u)) = under.zip(underlines.get(i as usize).copied().flatten()) {
                piece.under = Some((color, line.origin.y + u.shift - u.below, u));
            }
            pieces.push(piece);
        }
    }
    nsh_core::decoration_strokes(
        &pieces,
        |p| {
            let colors = (
                p.strike.as_ref().map(|s| &*s.0),
                p.under.as_ref().map(|u| &*u.0),
            );
            let extend = p.under.as_ref().map_or(0.0, |u| u.2.extend);
            let (left, right) = (p.x as f32, (p.x + p.width + extend) as f32);
            (
                (p.decoration.as_deref(), colors),
                Points(left),
                Points(right),
            )
        },
        |run, left, right| {
            let extent = (CGFloat::from(left.0), CGFloat::from((right - left).0));
            // The strikethrough's line ends with the text: the underline's
            // `extend` is not its.
            let strike_right = run
                .iter()
                .map(|p| p.x + p.width)
                .fold(CGFloat::MIN, CGFloat::max);
            let strike_extent = (extent.0, strike_right - extent.0);
            for p in run {
                if let Some((color, y)) = &p.strike {
                    let (w, t) = (p.width, p.thickness);
                    stroke_decoration(cx, color, p.style, p.x, *y, w, t, strike_extent);
                }
                if let Some((color, y, u)) = &p.under {
                    let width = p.width + u.extend;
                    let at = (p.x, *y, width, u.thickness);
                    stroke_underline(cx, color, u.style, at, extent, &line.line, line.origin);
                }
            }
        },
    );
}

/// Clips `cx` to all but the hidden runs of `line` (y-up text space), if
/// it has some, saving the state first; returns whether it did. CoreText
/// draws a color emoji in its own colors whatever its run's color, so a
/// hidden run's glyphs are clipped out, with their shadow and decorations.
fn clip_hidden(cx: &CGContext, line: &LaidLine, text: &AttributedText) -> bool {
    let mut hidden: Vec<(CGFloat, CGFloat)> = Vec::new();
    let mut positions = Vec::new();
    let whole = CFRange {
        location: 0,
        length: 0,
    };
    // SAFETY: the line's own run array (of CTRuns) holds valid `CTRun`s.
    unsafe {
        let runs = line.line.glyph_runs();
        for i in 0..runs.count() {
            let run = &*runs.value_at_index(i).cast::<CTRun>();
            let range = run.string_range();
            if range.length <= 0 || !text.hidden_at(range.location as u32) {
                continue;
            }
            let Some((left, width)) = run_visual_span(run, whole, &mut positions) else {
                continue;
            };
            let x = line.origin.x + left;
            hidden.push((x, x + width));
        }
    }
    if hidden.is_empty() {
        return false;
    }
    hidden.sort_by(|a, b| a.0.total_cmp(&b.0));
    let c = Some(cx);
    CGContext::save_g_state(c);
    // Far past the line's own extent: only the hidden runs' edges clip.
    let (bottom, height) = (line.origin.y - 1.0e4, 2.0e4);
    let mut from = line.origin.x - 1.0e4;
    for (left, right) in hidden.into_iter().chain([(line.origin.x + 1.0e5, 0.0)]) {
        if left > from {
            CGContext::add_rect(
                c,
                CGRect::new(CGPoint::new(from, bottom), CGSize::new(left - from, height)),
            );
        }
        from = from.max(right);
    }
    CGContext::clip(c);
    true
}

#[derive(Default)]
pub(crate) struct TextViewIvars {
    pub(crate) layout: RefCell<Option<(TextLayout, Bounds<Points>)>>,
    /// The content, for accessibility and the block's shadow.
    pub(crate) text: RefCell<Option<Arc<AttributedText>>>,
    /// `selectable`: the range selection (`text_selection.rs`).
    pub(crate) selection: Selection,
    /// An animated `color` (`0xRRGGBBAA`): the whole text is drawn in it.
    color: std::cell::Cell<Option<u32>>,
    /// A transition of the text's color (`transition-colors`): while it
    /// runs, the whole text is drawn in its color (under an animated one).
    transition: RefCell<TextColor>,
    /// The part a selectable view selected (UTF-16 offsets) and its
    /// highlight (`selectable_view.rs`).
    area_highlight: std::cell::Cell<Option<((usize, usize), nsh_core::Color)>>,
    /// `backgroundClip: "text"`: the view's background color and gradients
    /// (top first), painted inside the glyphs instead of the box.
    clipped_background: RefCell<Option<(nsh_core::Color, Vec<nsh_core::Gradient>)>>,
    /// The parts VoiceOver reads one by one, made when it asks
    /// (`text_access.rs`).
    pub(crate) access: RefCell<Option<std::rc::Rc<crate::text_access::Snapshot>>>,
    /// The layer a `whitespace-nowrap` line laid out past the box draws in,
    /// wider than the view (its own backing store stops at its bounds), and
    /// its delegate. `overflow` is visible; `overflow-hidden` clips the
    /// view's sublayers.
    overflow: RefCell<Option<(Retained<CALayer>, Retained<OverflowDrawer>)>>,
}

define_class!(
    /// Draws a text view's text into its overflow layer.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = objc2::rc::Weak<TextView>]
    #[name = "NshTextOverflowDrawer"]
    struct OverflowDrawer;

    unsafe impl NSObjectProtocol for OverflowDrawer {}

    unsafe impl CALayerDelegate for OverflowDrawer {
        #[unsafe(method(drawLayer:inContext:))]
        fn draw_layer(&self, _layer: &CALayer, cx: &CGContext) {
            if let Some(view) = self.ivars().load() {
                view.paint(cx);
            }
        }
    }
);

define_class!(
    /// Draws a `CTFrame` laid out on the engine thread. No text layout
    /// happens on the main thread.
    #[unsafe(super(NshView, UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TextViewIvars]
    pub(crate) struct TextView;

    impl TextView {
        #[unsafe(method(isAccessibilityElement))]
        fn is_accessibility_element(&self) -> bool {
            // SAFETY: calling the superclass implementation.
            let explicit: bool = unsafe { msg_send![super(self), isAccessibilityElement] };
            // Text with links or inline views is their container instead.
            explicit
                || (!self.hidden_from_accessibility()
                    && self.has_visible_text()
                    && !self.reads_in_parts())
        }

        #[unsafe(method_id(accessibilityElements))]
        fn accessibility_elements(&self) -> Option<Retained<NSArray>> {
            self.access_elements().or_else(|| {
                // SAFETY: calling the superclass implementation.
                unsafe { msg_send![super(self), accessibilityElements] }
            })
        }

        #[unsafe(method_id(accessibilityLabel))]
        fn accessibility_label(&self) -> Option<Retained<NSString>> {
            // SAFETY: calling the superclass implementation (the explicit label).
            let explicit: Option<Retained<NSString>> = unsafe { msg_send![super(self), accessibilityLabel] };
            explicit.or_else(|| {
                // Hidden runs are not read.
                self.ivars().text.borrow().as_ref().map(|t| NSString::from_str(&t.visible_text()))
            })
        }

        #[unsafe(method(accessibilityTraits))]
        fn accessibility_traits(&self) -> UIAccessibilityTraits {
            // SAFETY: calling the superclass implementation; an immutable constant.
            let traits: UIAccessibilityTraits = unsafe { msg_send![super(self), accessibilityTraits] };
            traits | unsafe { UIAccessibilityTraitStaticText }
        }

        #[unsafe(method(canBecomeFirstResponder))]
        fn can_become_first_responder(&self) -> bool {
            self.selectable()
        }

        #[unsafe(method(touchesBegan:withEvent:))]
        fn touches_began(&self, touches: &NSSet<UITouch>, event: Option<&UIEvent>) {
            self.prepare_selection_haptic();
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), touchesBegan: touches, withEvent: event] };
        }

        #[unsafe(method(didMoveToWindow))]
        fn did_move_to_window(&self) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), didMoveToWindow] };
            // Into or out of a selectable view, which selects instead.
            self.update_own_selection();
        }

        #[unsafe(method(canPerformAction:withSender:))]
        fn can_perform_action(&self, action: Sel, sender: Option<&AnyObject>) -> bool {
            // (No early returns: the method's result is converted to BOOL.)
            let editing = [
                sel!(cut:),
                sel!(paste:),
                sel!(delete:),
                sel!(toggleBoldface:),
                sel!(toggleItalics:),
                sel!(toggleUnderline:),
            ];
            if !self.selectable() || editing.contains(&action) {
                // Nothing edits the text.
                false
            } else if action == sel!(copy:) {
                self.has_selection()
            } else if action == sel!(selectAll:) {
                !self.all_selected() && self.text_length() > 0
            } else {
                // The system's own (Look Up, Translate, Share) where it offers them.
                // SAFETY: calling the superclass implementation.
                let can: bool =
                    unsafe { msg_send![super(self), canPerformAction: action, withSender: sender] };
                can
            }
        }

        #[unsafe(method(copy:))]
        fn copy(&self, _sender: Option<&AnyObject>) {
            if let Some(text) = self.selected_string() {
                crate::system::set_clipboard(&text);
            }
        }

        #[unsafe(method(selectAll:))]
        fn select_all(&self, _sender: Option<&AnyObject>) {
            let len = self.text_length();
            if len > 0 {
                self.change_selection(Some((0, len)));
            }
        }

        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> bool {
            // SAFETY: calling the superclass implementation.
            let became: bool = unsafe { msg_send![super(self), becomeFirstResponder] };
            if became {
                self.start_selection();
            }
            became
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            // SAFETY: calling the superclass implementation.
            let resigned: bool = unsafe { msg_send![super(self), resignFirstResponder] };
            if resigned {
                self.end_selection();
            }
            resigned
        }

        #[unsafe(method_id(inputView))]
        fn input_view(&self) -> Option<Retained<UIView>> {
            Some(self.sel_input_view())
        }

        /// `UITextInput`'s `isEditable`: the text is not editable. Defined
        /// on the class rather than in the protocol's block because the
        /// protocol declares it only from iOS 18 (objc2 checks a protocol
        /// block's selectors against the running OS's protocol).
        #[unsafe(method(isEditable))]
        fn is_editable(&self) -> bool {
            false
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            // A line past the box draws in its overflow layer instead.
            if self.ivars().overflow.borrow().is_some() {
                return;
            }
            if let Some(cx) = UIGraphicsGetCurrentContext() {
                self.paint(&cx);
            }
        }

        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), layoutSubviews] };
            // A box that changed size without a new layout: its line may
            // now fit, or reach past it.
            let had = self.ivars().overflow.borrow().is_some();
            self.sync_overflow();
            if had != self.ivars().overflow.borrow().is_some() {
                self.setNeedsDisplay();
            }
        }

        #[unsafe(method(setNeedsDisplay))]
        fn set_needs_display(&self) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), setNeedsDisplay] };
            if let Some((layer, _)) = &*self.ivars().overflow.borrow() {
                layer.setNeedsDisplay();
            }
        }
    }

    unsafe impl NSObjectProtocol for TextView {}

    unsafe impl UITextInputTraits for TextView {}

    // Not editable: the input methods do nothing.
    unsafe impl UIKeyInput for TextView {
        #[unsafe(method(hasText))]
        fn key_has_text(&self) -> bool {
            self.has_text()
        }

        #[unsafe(method(insertText:))]
        fn insert_text(&self, _text: Option<&NSString>) {}

        #[unsafe(method(deleteBackward))]
        fn delete_backward(&self) {}
    }

    // UIKit declares every position and range these methods take nonnull,
    // yet passes nil at times (the edit menu of a secondary click on text
    // with nothing selected moves a nil position): each takes an `Option`
    // and answers nil with "nothing", as a message to nil would, rather
    // than messaging it.
    unsafe impl UITextInput for TextView {
        #[unsafe(method_id(textInRange:))]
        fn text_in_range(&self, range: Option<&UITextRange>) -> Option<Retained<NSString>> {
            range.and_then(|range| self.sel_text_in(range))
        }

        #[unsafe(method(replaceRange:withText:))]
        fn replace_range(&self, _range: Option<&UITextRange>, _text: Option<&NSString>) {}

        #[unsafe(method_id(selectedTextRange))]
        fn selected_text_range(&self) -> Option<Retained<UITextRange>> {
            self.sel_selected_range()
        }

        #[unsafe(method(setSelectedTextRange:))]
        fn set_selected_text_range(&self, range: Option<&UITextRange>) {
            self.sel_set_selected_range(range);
        }

        #[unsafe(method_id(markedTextRange))]
        fn marked_text_range(&self) -> Option<Retained<UITextRange>> {
            None
        }

        #[unsafe(method_id(markedTextStyle))]
        fn marked_text_style(&self) -> Option<Retained<NSDictionary<NSAttributedStringKey, AnyObject>>> {
            None
        }

        #[unsafe(method(setMarkedTextStyle:))]
        fn set_marked_text_style(&self, _style: Option<&NSDictionary<NSAttributedStringKey, AnyObject>>) {}

        #[unsafe(method(setMarkedText:selectedRange:))]
        fn set_marked_text(&self, _text: Option<&NSString>, _range: NSRange) {}

        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {}

        #[unsafe(method_id(beginningOfDocument))]
        fn beginning_of_document(&self) -> Retained<UITextPosition> {
            self.sel_position(0)
        }

        #[unsafe(method_id(endOfDocument))]
        fn end_of_document(&self) -> Retained<UITextPosition> {
            self.sel_position(self.text_length())
        }

        #[unsafe(method_id(textRangeFromPosition:toPosition:))]
        fn text_range(
            &self,
            from: Option<&UITextPosition>,
            to: Option<&UITextPosition>,
        ) -> Option<Retained<UITextRange>> {
            from.zip(to).map(|(from, to)| self.sel_range(from, to))
        }

        #[unsafe(method_id(positionFromPosition:offset:))]
        fn position_offset(
            &self,
            position: Option<&UITextPosition>,
            offset: NSInteger,
        ) -> Option<Retained<UITextPosition>> {
            position.and_then(|position| self.sel_moved(position, offset))
        }

        #[unsafe(method_id(positionFromPosition:inDirection:offset:))]
        fn position_direction(
            &self,
            position: Option<&UITextPosition>,
            direction: UITextLayoutDirection,
            offset: NSInteger,
        ) -> Option<Retained<UITextPosition>> {
            position.and_then(|position| self.sel_moved_in(position, direction, offset))
        }

        #[unsafe(method(comparePosition:toPosition:))]
        fn compare_position(
            &self,
            position: Option<&UITextPosition>,
            other: Option<&UITextPosition>,
        ) -> NSComparisonResult {
            let (Some(position), Some(other)) = (position, other) else {
                return NSComparisonResult::Same;
            };
            match text_selection::offset(position).cmp(&text_selection::offset(other)) {
                std::cmp::Ordering::Less => NSComparisonResult::Ascending,
                std::cmp::Ordering::Equal => NSComparisonResult::Same,
                std::cmp::Ordering::Greater => NSComparisonResult::Descending,
            }
        }

        #[unsafe(method(offsetFromPosition:toPosition:))]
        fn offset_from(&self, from: Option<&UITextPosition>, to: Option<&UITextPosition>) -> NSInteger {
            let (Some(from), Some(to)) = (from, to) else {
                return 0;
            };
            text_selection::offset(to) as NSInteger - text_selection::offset(from) as NSInteger
        }

        #[unsafe(method_id(inputDelegate))]
        fn input_delegate(&self) -> Option<Retained<ProtocolObject<dyn UITextInputDelegate>>> {
            self.sel_delegate()
        }

        #[unsafe(method(setInputDelegate:))]
        fn set_input_delegate(&self, delegate: Option<&ProtocolObject<dyn UITextInputDelegate>>) {
            self.sel_set_delegate(delegate);
        }

        #[unsafe(method_id(tokenizer))]
        fn tokenizer(&self) -> Retained<ProtocolObject<dyn UITextInputTokenizer>> {
            self.sel_tokenizer()
        }

        #[unsafe(method_id(positionWithinRange:farthestInDirection:))]
        fn farthest(
            &self,
            range: Option<&UITextRange>,
            direction: UITextLayoutDirection,
        ) -> Option<Retained<UITextPosition>> {
            range.map(|range| self.sel_farthest(range, direction))
        }

        #[unsafe(method_id(characterRangeByExtendingPosition:inDirection:))]
        fn extending(
            &self,
            position: Option<&UITextPosition>,
            direction: UITextLayoutDirection,
        ) -> Option<Retained<UITextRange>> {
            position.map(|position| self.sel_extend(position, direction))
        }

        #[unsafe(method(baseWritingDirectionForPosition:inDirection:))]
        fn writing_direction(
            &self,
            _position: Option<&UITextPosition>,
            _direction: UITextStorageDirection,
        ) -> NSWritingDirection {
            self.sel_direction()
        }

        #[unsafe(method(setBaseWritingDirection:forRange:))]
        fn set_writing_direction(&self, _direction: NSWritingDirection, _range: Option<&UITextRange>) {}

        #[unsafe(method(firstRectForRange:))]
        fn first_rect(&self, range: Option<&UITextRange>) -> CGRect {
            range.map_or(CGRect::ZERO, |range| self.sel_first_rect(range))
        }

        #[unsafe(method(caretRectForPosition:))]
        fn caret_rect(&self, position: Option<&UITextPosition>) -> CGRect {
            position.map_or(CGRect::ZERO, |position| self.sel_caret(position))
        }

        #[unsafe(method_id(selectionRectsForRange:))]
        fn selection_rects(&self, range: Option<&UITextRange>) -> Retained<NSArray<UITextSelectionRect>> {
            range.map_or_else(NSArray::new, |range| self.sel_rects(range))
        }

        #[unsafe(method_id(closestPositionToPoint:))]
        fn closest(&self, point: CGPoint) -> Option<Retained<UITextPosition>> {
            self.sel_closest(point, None)
        }

        #[unsafe(method_id(closestPositionToPoint:withinRange:))]
        fn closest_within(&self, point: CGPoint, range: Option<&UITextRange>) -> Option<Retained<UITextPosition>> {
            self.sel_closest(point, range)
        }

        #[unsafe(method_id(characterRangeAtPoint:))]
        fn character_at(&self, point: CGPoint) -> Option<Retained<UITextRange>> {
            self.sel_character_at(point)
        }

        #[unsafe(method_id(textInputView))]
        fn text_input_view(&self) -> Retained<UIView> {
            self.retain().into_super().into_super()
        }
    }

);

impl TextView {
    pub(crate) fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TextViewIvars::default());
        // SAFETY: NshView's `initWithFrame:` initializes its ivars, then UIView.
        let view: Retained<Self> = unsafe {
            msg_send![super(this), initWithFrame: CGRect::new(CGPoint::ZERO, CGSize::ZERO)]
        };
        view.setOpaque(false);
        // Text can arrive before the view's frame (a list cell laid out
        // before it is placed): draw again when the size changes.
        view.setContentMode(objc2_ui_kit::UIViewContentMode::Redraw);
        view
    }

    /// Draws the whole text in `color` (an animated `color`), or in its
    /// own colors.
    pub(crate) fn set_color(&self, color: Option<nsh_core::Color>) {
        let color = color.map(|c| c.0);
        if self.ivars().color.replace(color) != color {
            self.setNeedsDisplay();
        }
    }

    /// Sets the background `backgroundClip: "text"` paints inside its
    /// glyphs (color and gradients, top first), or none.
    pub(crate) fn set_clipped_background(
        &self,
        background: Option<(nsh_core::Color, &[nsh_core::Gradient])>,
    ) {
        let mut current = self.ivars().clipped_background.borrow_mut();
        let same = match (&*current, background) {
            (None, None) => true,
            (Some((c, g)), Some((nc, ng))) => *c == nc && g[..] == *ng,
            _ => false,
        };
        if same {
            return;
        }
        *current = background.map(|(c, g)| (c, g.to_vec()));
        drop(current);
        self.setNeedsDisplay();
    }

    /// The content shown.
    pub(crate) fn text(&self) -> Option<Arc<AttributedText>> {
        self.ivars().text.borrow().clone()
    }

    /// Starts, keeps or stops the transition of the text's color, as
    /// `transition::recolor` found for its new content. True while it
    /// runs: something steps it ([`TextView::step_color`]).
    pub(crate) fn recolor(&self, recolor: Recolor) -> bool {
        let mut transition = self.ivars().transition.borrow_mut();
        let shown = transition.value();
        transition.recolor(recolor);
        if transition.value() != shown {
            self.setNeedsDisplay();
        }
        transition.running()
    }

    /// One display frame of the text's color transition at `now` (ms):
    /// draws the text again in its next color, from the lines already laid
    /// out. True while it runs.
    pub(crate) fn step_color(&self, now: f64) -> bool {
        let mut transition = self.ivars().transition.borrow_mut();
        if transition.step_frame(now) {
            self.setNeedsDisplay();
        }
        transition.running()
    }

    pub(crate) fn set_layout(
        &self,
        text: Arc<AttributedText>,
        layout: TextLayout,
        content: Bounds<Points>,
    ) {
        let (selectable, color) = (
            text.is_selectable() && !self.in_selectable_view(),
            text.selection_color,
        );
        let changed = self
            .ivars()
            .text
            .borrow()
            .as_ref()
            .is_none_or(|t| t.text != text.text);
        *self.ivars().layout.borrow_mut() = Some((layout, content));
        *self.ivars().text.borrow_mut() = Some(text);
        if selectable || self.ivars().selection.is_on() {
            self.set_selectable(selectable, color, changed);
        }
        self.sync_overflow();
        self.setNeedsDisplay();
    }

    /// Draws a `whitespace-nowrap` line the core laid out past the box
    /// (`content` wider than the view) in a layer as wide as it, so it shows
    /// past the box as `overflow` is visible; back in the view's own
    /// backing store once it fits.
    ///
    /// A wrapping text a selectable view highlights draws there too when
    /// its lines hang whitespace past the box, so the highlight of a space
    /// a line wrapped at shows (DiffView's soft-wrapped parts, #6110):
    /// unhighlighted, that whitespace draws nothing.
    fn sync_overflow(&self) {
        let reach = {
            let text = self.ivars().text.borrow();
            let layout = self.ivars().layout.borrow();
            let highlighted = self.has_area_highlight();
            match (text.as_ref(), layout.as_ref()) {
                (Some(t), Some((_, content))) if t.no_wrap => Some((
                    (content.origin.x.0 + content.size.width.0) as CGFloat,
                    (content.origin.y.0 + content.size.height.0) as CGFloat,
                )),
                (Some(_), Some((layout, content))) if highlighted => {
                    layout.downcast::<CoreTextLayout>().map(|l| {
                        (
                            content.origin.x.0 as CGFloat + l.hanging_reach(),
                            (content.origin.y.0 + content.size.height.0) as CGFloat,
                        )
                    })
                }
                _ => None,
            }
        };
        let size = self.bounds().size;
        // Underlines can reach under a box sized to its text: drawn there too, as a browser draws decorations
        // outside the box (`overflow-hidden` still clips them).
        let under = {
            let layout = self.ivars().layout.borrow();
            layout.as_ref().map_or(0.0, |(layout, content)| {
                layout
                    .downcast::<CoreTextLayout>()
                    .filter(|l| l.underline_bottom > 0.0)
                    .map_or(0.0, |l| content.origin.y.0 as CGFloat + l.underline_bottom)
            })
        };
        let tall = under.ceil() > size.height;
        let reach = match reach {
            Some((w, h)) => Some((w, h.max(under))),
            None if tall => Some((size.width, under)),
            None => None,
        };
        let Some((width, height)) = reach.filter(|(w, _)| w.ceil() > size.width || tall) else {
            if let Some((layer, _)) = self.ivars().overflow.borrow_mut().take() {
                layer.removeFromSuperlayer();
            }
            return;
        };
        let frame = CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(width.ceil().max(size.width), size.height.max(height.ceil())),
        );
        let mut overflow = self.ivars().overflow.borrow_mut();
        let (layer, _) = overflow.get_or_insert_with(|| {
            let mtm = MainThreadMarker::from(self);
            let drawer = mtm
                .alloc::<OverflowDrawer>()
                .set_ivars(objc2::rc::Weak::from_retained(&self.retain()));
            // SAFETY: NSObject's initializer.
            let drawer: Retained<OverflowDrawer> = unsafe { msg_send![super(drawer), init] };
            let layer = CALayer::new();
            layer.setDelegate(Some(ProtocolObject::from_ref(&*drawer)));
            layer.setAnchorPoint(CGPoint::new(0.0, 0.0));
            // Where the view's own picture is: under its other sublayers.
            self.layer().insertSublayer_atIndex(&layer, 0);
            (layer, drawer)
        });
        let scale = self.contentScaleFactor();
        if layer.contentsScale() != scale {
            layer.setContentsScale(scale);
        }
        if layer.frame() != frame {
            layer.setFrame(frame);
        }
    }

    fn selectable(&self) -> bool {
        self.ivars()
            .text
            .borrow()
            .as_ref()
            .is_some_and(|t| t.is_selectable())
            && !self.in_selectable_view()
    }

    /// Whether a view above is a selectable view: the area selects this
    /// text with the others, so the text has no selection of its own.
    pub(crate) fn in_selectable_view(&self) -> bool {
        let mut view = self.superview();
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

    /// Turns the text's own selection on or off after it moved into or
    /// out of a selectable view (or one appeared or went above it).
    pub(crate) fn update_own_selection(&self) {
        let Some((selectable, color)) = self
            .ivars()
            .text
            .borrow()
            .as_ref()
            .map(|t| (t.is_selectable(), t.selection_color))
        else {
            return;
        };
        if !selectable && !self.ivars().selection.is_on() {
            return;
        }
        let on = selectable && !self.in_selectable_view();
        if on != self.ivars().selection.is_on() {
            self.set_selectable(on, color, false);
        }
    }

    pub(crate) fn has_area_highlight(&self) -> bool {
        self.ivars()
            .area_highlight
            .get()
            .is_some_and(|((a, b), _)| a < b)
    }

    /// Highlights a UTF-16 range in a color (the text's part of a
    /// selectable view's selection), or nothing.
    pub(crate) fn set_area_highlight(&self, highlight: Option<((usize, usize), nsh_core::Color)>) {
        if self.ivars().area_highlight.replace(highlight) != highlight {
            self.sync_overflow();
            self.setNeedsDisplay();
        }
    }

    /// The text's content.
    pub(crate) fn attributed(&self) -> Option<Arc<AttributedText>> {
        self.ivars().text.borrow().clone()
    }

    /// Whether the text has pressable spans.
    pub(crate) fn has_links(&self) -> bool {
        self.ivars()
            .text
            .borrow()
            .as_ref()
            .is_some_and(|t| !t.links.is_empty())
    }

    /// Whether a pressable span listens to long presses.
    pub(crate) fn links_long_press(&self) -> bool {
        self.ivars().text.borrow().as_ref().is_some_and(|t| {
            t.links
                .iter()
                .any(|l| l.events.contains(nsh_core::EventKind::LongPress))
        })
    }

    /// The pressable span under `point` (view coordinates).
    pub(crate) fn link_at(&self, point: CGPoint) -> Option<TextLink> {
        let text = self.ivars().text.borrow();
        let text = text.as_ref().filter(|t| !t.links.is_empty())?;
        let layout = self.ivars().layout.borrow();
        let (layout, content) = layout.as_ref()?;
        let layout = layout.downcast::<CoreTextLayout>()?;
        let index = layout.char_at(CGPoint::new(
            point.x - content.origin.x.0 as CGFloat,
            point.y - content.origin.y.0 as CGFloat,
        ))?;
        text.link_at(u32::try_from(index).ok()?).copied()
    }

    fn has_text(&self) -> bool {
        self.ivars()
            .text
            .borrow()
            .as_ref()
            .is_some_and(|t| !t.text.is_empty())
    }

    /// Whether some of the text is not hidden: what a screen reader reads.
    fn has_visible_text(&self) -> bool {
        self.ivars()
            .text
            .borrow()
            .as_ref()
            .is_some_and(|t| !t.visible_text().is_empty())
    }

    pub(crate) fn hidden_from_accessibility(&self) -> bool {
        // SAFETY: a plain getter.
        unsafe { msg_send![self, accessibilityElementsHidden] }
    }
}

impl TextView {
    /// Paints its text in `cx` (y down, in its own points): span
    /// backgrounds, a selectable view's highlight and the lines.
    fn paint(&self, cx: &CGContext) {
        let layout = self.ivars().layout.borrow();
        let Some((layout, content)) = layout.as_ref() else {
            return;
        };
        let Some(text) = layout.downcast::<CoreTextLayout>() else {
            return;
        };
        let c = Some(cx);
        CGContext::save_g_state(c);
        if let Some(t) = self
            .ivars()
            .text
            .borrow()
            .as_ref()
            .filter(|t| t.has_backgrounds())
        {
            crate::text::draw_backgrounds(cx, t, text, *content);
        }
        if let Some((background, gradients)) = &*self.ivars().clipped_background.borrow()
            && let Some(attributed) = &*self.ivars().text.borrow()
        {
            paint_clipped_background(
                cx,
                attributed,
                text,
                *content,
                *background,
                gradients,
                self.bounds().size,
            );
        }
        if let Some(((a, b), color)) = self.ivars().area_highlight.get() {
            CGContext::set_fill_color_with_color(c, crate::decor::cg_color(color).as_deref());
            for (rect, ..) in self.range_rects(a, b) {
                CGContext::fill_rect(c, rect);
            }
        }
        // CoreText draws in a y-up space with the origin at the bottom of
        // the box.
        CGContext::set_text_matrix(
            c,
            CGAffineTransform {
                a: 1.0,
                b: 0.0,
                c: 0.0,
                d: 1.0,
                tx: 0.0,
                ty: 0.0,
            },
        );
        CGContext::translate_ctm(
            c,
            content.origin.x.0 as CGFloat,
            (content.origin.y.0 + content.size.height.0) as CGFloat,
        );
        CGContext::scale_ctm(c, 1.0, -1.0);
        if let Some(shadow) = self.ivars().text.borrow().as_ref().and_then(|t| t.shadow) {
            let (r, g, b, a) = shadow.color.to_f64();
            let color = UIColor::colorWithRed_green_blue_alpha(r, g, b, a);
            // The context is flipped: a positive offset must still go down.
            CGContext::set_shadow_with_color(
                c,
                CGSize::new(shadow.offset_x.0 as CGFloat, -shadow.offset_y.0 as CGFloat),
                shadow.radius.0 as CGFloat,
                // SAFETY: a plain getter.
                Some(&*unsafe { color.CGColor() }),
            );
        }
        // An animated color, or a transition of the text's color: the
        // text (decorations too) drawn as is into a layer, then painted
        // over in the color where it drew, so its antialiasing stays;
        // the layer casts the shadow.
        let color = self
            .ivars()
            .color
            .get()
            .or_else(|| Some(self.ivars().transition.borrow().value()?.0));
        if color.is_some() {
            // SAFETY: no auxiliary info.
            unsafe { CGContext::begin_transparency_layer(c, None) };
        }
        let attributed = self.ivars().text.borrow();
        let hidden = attributed.as_ref().filter(|t| t.has_hidden());
        for line in &text.lines {
            // Nothing of a hidden run is drawn.
            let clipped = hidden.is_some_and(|t| clip_hidden(cx, line, t));
            CGContext::set_text_position(c, line.origin.x, line.origin.y);
            // SAFETY: a valid line and context.
            unsafe { line.line.draw(cx) };
            if text.strikethrough {
                draw_decorations(cx, line);
            }
            if clipped {
                CGContext::restore_g_state(c);
            }
        }
        if let Some(color) = color {
            CGContext::set_blend_mode(c, objc2_core_graphics::CGBlendMode::SourceIn);
            CGContext::set_fill_color_with_color(
                c,
                crate::decor::cg_color(nsh_core::Color(color)).as_deref(),
            );
            // Wherever the text drew (glyphs may reach past the box);
            // the clip bounds the rest.
            CGContext::fill_rect(c, CGContext::clip_bounding_box(c));
            CGContext::end_transparency_layer(c);
        }
        CGContext::restore_g_state(c);
    }
}

/// `backgroundClip: "text"`: paints the view's background (a box of
/// `size`) inside the glyphs of `text`, laid out in `content`, under them.
fn paint_clipped_background(
    cx: &CGContext,
    attributed: &AttributedText,
    text: &CoreTextLayout,
    content: Bounds<Points>,
    background: nsh_core::Color,
    gradients: &[nsh_core::Gradient],
    size: CGSize,
) {
    use nsh_platform_apple::background_clip;
    let space = background_clip::text_to_view(CGRect::new(
        CGPoint::new(content.origin.x.0 as CGFloat, content.origin.y.0 as CGFloat),
        CGSize::new(
            content.size.width.0 as CGFloat,
            content.size.height.0 as CGFloat,
        ),
    ));
    let glyphs = objc2_core_graphics::CGMutablePath::new();
    for line in &text.lines {
        background_clip::add_line_glyphs(&glyphs, attributed, &line.line, line.origin, space);
    }
    background_clip::paint(cx, &glyphs, background, gradients, size);
}
