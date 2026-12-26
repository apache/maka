//! Text at the surface's UI scale ([`crate::Core::set_ui_scale`]).
//!
//! The core lays out in the app's points; the platform draws in its own,
//! the app's times the UI scale. Text is typeset by the platform's engine
//! at the size it is drawn at, so glyphs are as sharp and lines break as
//! they will on screen: [`UiScaled`] hands the engine every length of a
//! text (font sizes, line heights, spacings, attachments, widths) in the
//! platform's points and gives the core what comes back in the app's. The
//! layouts it makes are the platform's, mounted as they are.

use std::{cell::Cell, ops::Range};

use super::{
    AttachmentAlignments, AttributedText, PrepareRequest, ResolvedTextStyle, TextEngine,
    TextLayout, TextLine, TextOptions, TextPosition,
};
use crate::geometry::{Bounds, Point, Points, Size};

/// A text engine typesetting at a UI scale: lengths go to the inner engine
/// multiplied by it, and come back divided. At 1.0 every call goes through
/// unchanged.
pub(crate) struct UiScaled<M> {
    inner: M,
    scale: Cell<f32>,
}

impl<M> UiScaled<M> {
    pub(crate) fn new(inner: M) -> Self {
        Self {
            inner,
            scale: Cell::new(1.0),
        }
    }

    pub(crate) fn set_scale(&self, scale: f32) {
        self.scale.set(scale);
    }

    fn scaled(&self) -> Option<f32> {
        let s = self.scale.get();
        (s != 1.0).then_some(s)
    }
}

/// The core's tests read their engines' counters through the wrapper.
#[cfg(test)]
impl<M> std::ops::Deref for UiScaled<M> {
    type Target = M;

    fn deref(&self) -> &M {
        &self.inner
    }
}

impl ResolvedTextStyle {
    /// This style with its lengths multiplied by `s`.
    pub(crate) fn ui_scaled(mut self, s: f32) -> Self {
        self.font_size *= s;
        self.line_height *= s;
        self.letter_spacing *= s;
        self.decoration_thickness = self.decoration_thickness.map(|t| t * s);
        self.underline_offset = self.underline_offset.map(|o| o * s);
        self.baseline_shift *= s;
        if let Some(background) = self.background.as_mut() {
            background.radius *= s;
            background.top *= s;
            background.bottom *= s;
        }
        self
    }
}

impl AttributedText {
    /// This text with its lengths multiplied by `s`: what the platform
    /// typesets and draws at UI scale `s`.
    pub(crate) fn ui_scaled(&self, s: f32) -> AttributedText {
        let mut text = self.clone();
        for span in &mut text.spans {
            span.style = span.style.ui_scaled(s);
        }
        text.paragraph_strut = text.paragraph_strut.map(|style| style.ui_scaled(s));
        if let Some(shadow) = text.shadow.as_mut() {
            shadow.offset_x *= s;
            shadow.offset_y *= s;
            shadow.radius *= s;
        }
        for attachment in &mut text.attachments {
            attachment.width *= s;
            attachment.height *= s;
        }
        text
    }
}

impl AttachmentAlignments {
    /// These alignments with their lengths multiplied by `s`.
    pub(crate) fn ui_scaled(&self, s: f32) -> AttachmentAlignments {
        let scale = |bits: u32| (f32::from_bits(bits) * s).to_bits();
        let mut alignments = self.clone();
        for (_, bits) in alignments
            .baselines
            .iter_mut()
            .chain(&mut alignments.shifts)
        {
            *bits = scale(*bits);
        }
        alignments
    }
}

fn scaled_options(options: &TextOptions, s: f32) -> TextOptions {
    let mut options = *options;
    options.indent = options.indent.map(|indent| indent * s);
    options
}

fn unscaled_line(mut line: TextLine, s: f32) -> TextLine {
    line.x /= s;
    line.y /= s;
    line.width /= s;
    line.height /= s;
    line.ascender /= s;
    line.descender /= s;
    line.cap_height /= s;
    line.x_height /= s;
    line
}

impl<M: TextEngine> TextEngine for UiScaled<M> {
    type Prepared = M::Prepared;

    fn prepare(&self, text: &AttributedText) -> Self::Prepared {
        match self.scaled() {
            Some(s) => self.inner.prepare(&text.ui_scaled(s)),
            None => self.inner.prepare(text),
        }
    }

    fn prepare_aligned(
        &self,
        text: &AttributedText,
        alignments: &AttachmentAlignments,
    ) -> Self::Prepared {
        match self.scaled() {
            Some(s) => self
                .inner
                .prepare_aligned(&text.ui_scaled(s), &alignments.ui_scaled(s)),
            None => self.inner.prepare_aligned(text, alignments),
        }
    }

    fn prepare_with(
        &self,
        text: &AttributedText,
        alignments: &AttachmentAlignments,
        options: &TextOptions,
    ) -> Self::Prepared {
        match self.scaled() {
            Some(s) => self.inner.prepare_with(
                &text.ui_scaled(s),
                &alignments.ui_scaled(s),
                &scaled_options(options, s),
            ),
            None => self.inner.prepare_with(text, alignments, options),
        }
    }

    fn prepare_batch(&self, texts: &[PrepareRequest<'_>]) -> Vec<Self::Prepared> {
        let Some(s) = self.scaled() else {
            return self.inner.prepare_batch(texts);
        };
        let owned: Vec<_> = texts
            .iter()
            .map(|t| {
                (
                    t.text.ui_scaled(s),
                    t.alignments.ui_scaled(s),
                    scaled_options(t.options, s),
                )
            })
            .collect();
        let requests: Vec<_> = owned
            .iter()
            .map(|(text, alignments, options)| PrepareRequest {
                text,
                alignments,
                options,
            })
            .collect();
        self.inner.prepare_batch(&requests)
    }

    fn prepares_in_batches(&self) -> bool {
        self.inner.prepares_in_batches()
    }

    fn measure(&self, prepared: &Self::Prepared, max_width: Option<Points>) -> Size<Points> {
        match self.scaled() {
            Some(s) => self.inner.measure(prepared, max_width.map(|w| w * s)) / s,
            None => self.inner.measure(prepared, max_width),
        }
    }

    fn first_baseline(&self, prepared: &Self::Prepared, width: Points) -> Option<Points> {
        match self.scaled() {
            Some(s) => self
                .inner
                .first_baseline(prepared, width * s)
                .map(|b| b / s),
            None => self.inner.first_baseline(prepared, width),
        }
    }

    fn uniform_input_line_height(&self) -> bool {
        self.inner.uniform_input_line_height()
    }

    fn supports_input_font_features(&self) -> bool {
        self.inner.supports_input_font_features()
    }

    fn breaks_lines_greedily(&self) -> bool {
        self.inner.breaks_lines_greedily()
    }

    fn draws_colors_from_text(&self) -> bool {
        self.inner.draws_colors_from_text()
    }

    fn shapes_across_paint_spans(&self) -> bool {
        self.inner.shapes_across_paint_spans()
    }

    fn layout(&self, prepared: &Self::Prepared, size: Size<Points>) -> TextLayout {
        match self.scaled() {
            Some(s) => self.inner.layout(prepared, size * s),
            None => self.inner.layout(prepared, size),
        }
    }

    fn lines(&self, layout: &TextLayout) -> Vec<TextLine> {
        let lines = self.inner.lines(layout);
        match self.scaled() {
            Some(s) => lines.into_iter().map(|l| unscaled_line(l, s)).collect(),
            None => lines,
        }
    }

    fn attachments(&self, layout: &TextLayout) -> Vec<Option<Point<Points>>> {
        let mut places = self.inner.attachments(layout);
        if let Some(s) = self.scaled() {
            for place in places.iter_mut().flatten() {
                *place = *place / s;
            }
        }
        places
    }

    fn hit_test(&self, layout: &TextLayout, point: Point<Points>) -> TextPosition {
        match self.scaled() {
            Some(s) => self.inner.hit_test(layout, point * s),
            None => self.inner.hit_test(layout, point),
        }
    }

    fn caret_rect(&self, layout: &TextLayout, position: TextPosition) -> Option<Bounds<Points>> {
        let rect = self.inner.caret_rect(layout, position);
        match self.scaled() {
            Some(s) => rect.map(|r| r / s),
            None => rect,
        }
    }

    fn range_rects(&self, layout: &TextLayout, range: Range<u32>, out: &mut Vec<Bounds<Points>>) {
        let from = out.len();
        self.inner.range_rects(layout, range, out);
        if let Some(s) = self.scaled() {
            for rect in &mut out[from..] {
                *rect = *rect / s;
            }
        }
    }

    fn register_font(&self, data: &[u8]) -> Result<(), String> {
        self.inner.register_font(data)
    }

    fn register_font_file(
        &self,
        resolve: &mut dyn FnMut() -> Option<std::path::PathBuf>,
    ) -> Result<bool, String> {
        self.inner.register_font_file(resolve)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        geometry::{point, px, size_pt},
        text::{ApproxTextEngine, TextSpan},
    };

    fn text(font: f32) -> AttributedText {
        AttributedText {
            text: "abcdefgh".into(),
            spans: vec![TextSpan {
                start: 0,
                end: 8,
                style: ResolvedTextStyle {
                    font_size: px(font),
                    ..Default::default()
                },
            }],
            ..Default::default()
        }
    }

    #[test]
    fn typesets_at_the_scale_and_reports_in_the_apps_points() {
        let engine = UiScaled::new(ApproxTextEngine);
        let plain = ApproxTextEngine;
        for s in [1.25, 0.8] {
            engine.set_scale(s);
            let prepared = engine.prepare(&text(16.0));
            // What the platform's engine makes of the text drawn at the
            // scale, in the app's points.
            let drawn = plain.prepare(&text(16.0 * s));
            assert_eq!(
                engine.measure(&prepared, None),
                plain.measure(&drawn, None) / s
            );
            let wrapped = engine.measure(&prepared, Some(px(30.0)));
            assert_eq!(wrapped, plain.measure(&drawn, Some(px(30.0 * s))) / s);
            let size = engine.measure(&prepared, None);
            let layout = engine.layout(&prepared, size);
            let line = &engine.lines(&layout)[0];
            assert_eq!(line.height, plain.lines(&layout)[0].height / s);
            // A point in the app's points hits the character under it.
            let advance = 16.0 * 0.55;
            let hit = engine.hit_test(&layout, point(px(advance * 3.0 + 1.0), px(2.0)));
            assert_eq!(hit.offset, 3, "scale {s}");
            let caret = engine.caret_rect(&layout, hit).unwrap();
            assert!((caret.origin.x.0 - advance * 3.0).abs() < 0.01, "{caret:?}");
        }
    }

    #[test]
    fn at_one_every_call_goes_through() {
        let engine = UiScaled::new(ApproxTextEngine);
        let prepared = engine.prepare(&text(16.0));
        let plain = ApproxTextEngine.prepare(&text(16.0));
        assert_eq!(
            engine.measure(&prepared, None),
            ApproxTextEngine.measure(&plain, None)
        );
        assert_eq!(
            engine.measure(&prepared, None),
            size_pt(8.0 * 16.0 * 0.55, 16.0 * 1.2)
        );
    }
}
