//! The web text engine (`src/text.rs`) off WebAssembly, with the browser's
//! measurements stubbed (every character of a font equally wide), so its
//! line breaking, layout and their costs can be checked on the host.

// In a module of the source directory, so `text.rs`'s own modules
// (`src/text/*.rs`) are found where the crate finds them.
#[path = "../../src"]
#[allow(dead_code, unused_imports)]
mod src {
    pub(crate) mod text;
}
use src::text;

/// What `canvas_width` and `canvas_extent` in `src/text.rs` ask for.
mod canvas {
    pub(crate) fn font(font: &nsh_core::canvas::CanvasFont) -> String {
        let family = font.family.as_deref().unwrap_or("sans-serif");
        format!("{}px {family}", font.size.0)
    }
}

/// What `src/text.rs` asks the browser (`src/ffi.rs`), answered by rule.
mod ffi {
    use std::cell::Cell;

    thread_local! {
        pub(crate) static SINGLE_CALLS: Cell<usize> = const { Cell::new(0) };
        pub(crate) static BATCH_CALLS: Cell<usize> = const { Cell::new(0) };
        pub(crate) static BATCH_ITEMS: Cell<usize> = const { Cell::new(0) };
        /// When enabled by cursive shaping tests, cursive letters joined on an
        /// edge narrow by 1.5pt per joined side (including across synthetic
        /// U+200D) and transparent marks have 0 advance, modelling HarfBuzz.
        pub(crate) static CURSIVE_SHAPING: Cell<bool> = const { Cell::new(false) };
    }

    pub(crate) fn reset_measure_counts() {
        SINGLE_CALLS.set(0);
        BATCH_CALLS.set(0);
        BATCH_ITEMS.set(0);
    }

    pub(crate) fn measure_counts() -> (usize, usize, usize) {
        (SINGLE_CALLS.get(), BATCH_CALLS.get(), BATCH_ITEMS.get())
    }

    fn unit_advances(font: &str, features: &str, word_spacing: f32, text: &str) -> Vec<f32> {
        let base = (8.0 + (font.len() % 3) as f32) + if features == "normal" { 0.0 } else { 3.0 };
        let shaped = CURSIVE_SHAPING.get();
        let chars: Vec<char> = text.chars().collect();
        let types: Vec<crate::text::JoiningType> = if shaped {
            chars
                .iter()
                .copied()
                .map(crate::text::joining_type)
                .collect()
        } else {
            Vec::new()
        };
        let mut out = Vec::with_capacity(text.len());
        for (i, &c) in chars.iter().enumerate() {
            let mut w = if c == '\u{200d}'
                || (shaped
                    && (c == '\u{200c}' || types[i] == crate::text::JoiningType::Transparent))
            {
                0.0
            } else if shaped {
                let jt = types[i];
                let prev_joins = types[..i]
                    .iter()
                    .rev()
                    .find(|&&t| t != crate::text::JoiningType::Transparent)
                    .is_some_and(|t| t.joins_next() && jt.joins_prev());
                let next_joins = types[i + 1..]
                    .iter()
                    .find(|&&t| t != crate::text::JoiningType::Transparent)
                    .is_some_and(|t| jt.joins_next() && t.joins_prev());
                base - if prev_joins { 1.5 } else { 0.0 } - if next_joins { 1.5 } else { 0.0 }
            } else {
                base
            };
            if matches!(c, ' ' | '\u{a0}') {
                w += word_spacing;
            }
            out.push(w);
            if c.len_utf16() == 2 {
                out.push(0.0);
            }
        }
        out
    }

    fn width_for(font: &str, features: &str, text: &str) -> f32 {
        // Fonts differ in width, so a style's change shows.
        unit_advances(font, features, 0.0, text).into_iter().sum()
    }

    pub(crate) fn measure_text(font: &str, text: &str) -> f32 {
        SINGLE_CALLS.set(SINGLE_CALLS.get() + 1);
        width_for(font, "normal", text)
    }
    pub(crate) fn measure_numeric_text(
        font: &str,
        _numeric: &str,
        features: &str,
        text: &str,
    ) -> f32 {
        SINGLE_CALLS.set(SINGLE_CALLS.get() + 1);
        width_for(font, features, text)
    }
    pub(crate) fn measure_text_batch(
        styles_buf: &[u8],
        styles_meta: &[u32],
        texts_buf: &[u8],
        items_meta: &[u32],
        out: &mut [f32],
    ) {
        BATCH_CALLS.set(BATCH_CALLS.get() + 1);
        BATCH_ITEMS.set(BATCH_ITEMS.get() + out.len());
        let style_count = styles_meta.len() / 6;
        let mut styles: Vec<(&str, &str)> = Vec::with_capacity(style_count);
        for s in 0..style_count {
            let b = s * 6;
            let font = std::str::from_utf8(
                &styles_buf
                    [styles_meta[b] as usize..(styles_meta[b] + styles_meta[b + 1]) as usize],
            )
            .unwrap();
            let features = std::str::from_utf8(
                &styles_buf[styles_meta[b + 4] as usize
                    ..(styles_meta[b + 4] + styles_meta[b + 5]) as usize],
            )
            .unwrap();
            styles.push((font, features));
        }
        for (i, dst) in out.iter_mut().enumerate() {
            let b = i * 3;
            let (font, features) = styles[items_meta[b] as usize];
            let text = std::str::from_utf8(
                &texts_buf
                    [items_meta[b + 1] as usize..(items_meta[b + 1] + items_meta[b + 2]) as usize],
            )
            .unwrap();
            *dst = width_for(font, features, text);
        }
    }
    pub(crate) fn font_metrics(font: &str) -> (f32, f32) {
        // A face the browser has no metrics for yet answers zeros.
        if font.contains("unloaded") {
            (0.0, 0.0)
        } else {
            (12.0, 4.0)
        }
    }
    pub(crate) fn font_x_height(_font: &str) -> f32 {
        8.0
    }
    thread_local! {
        /// The `FontFace`s added: family and weight range.
        pub(crate) static REGISTERED: std::cell::RefCell<Vec<(String, u16, u16)>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    pub(crate) fn register_font(family: &str, _: &[u8], weight: u16, max_weight: u16, _: bool) {
        REGISTERED.with(|r| r.borrow_mut().push((family.to_owned(), weight, max_weight)));
    }
    pub(crate) fn text_cluster_boxes(
        font: &str,
        (_, features): (&str, &str),
        (_, word_spacing): (f32, f32),
        text: &str,
        rtl: bool,
        ranges: &[[u32; 2]],
        out: &mut [[f32; 2]],
    ) {
        let adv = unit_advances(
            font,
            if features.is_empty() {
                "normal"
            } else {
                features
            },
            word_spacing,
            text,
        );
        let mut pos = Vec::with_capacity(adv.len() + 1);
        pos.push(0.0);
        for w in adv {
            pos.push(pos.last().unwrap() + w);
        }
        let full = *pos.last().unwrap();
        for (r, o) in ranges.iter().zip(out) {
            let left = pos[r[0] as usize];
            let right = pos[r[1] as usize];
            *o = if rtl {
                [full - right, full - left]
            } else {
                [left, right]
            };
        }
    }
}

mod batch;
mod bidi;
mod canvas_font;
mod clamp;
mod cursive_join;
mod edits;
mod fit_content;
mod justify;
mod line_box;
mod padding_glue;
mod register_font;
mod style_runs;
mod trailing_spaces;
