//! The typesetting of a text that grew, reused: the finished paragraphs of a
//! few recent long texts stay typeset, so a text that starts with one of them
//! (a streamed code block, a log, a reply streamed into one text) typesets
//! only the rest.
//!
//! A paragraph typesets alone as it does within its text when it is laid out
//! in its resolved reading direction, with its root strut and indent, at its
//! width: bidi, shaping, line breaking and the indent's margin start again
//! after a paragraph separator. A grown text is then its pieces (runs of
//! finished paragraphs typeset alone) and a tail prepared as any text: its
//! lines stack on from piece to piece in order, and its width is the widest
//! same-direction run of their extents, as DirectWrite measures each chunk.
//!
//! A long text seen first is typeset whole and only recorded, so a static
//! one costs what it did; its finished paragraphs become pieces once a
//! longer text agrees with it through the last of them.

use super::*;

/// The fewest UTF-16 units of a text kept (the web engine's).
const MIN_UNITS: usize = 1024;
/// How many texts are kept.
const RECENT: usize = 4;
/// The most paragraphs and units of a piece made of several: a new width
/// lays a long text out in a few layouts, not one per paragraph.
const CHUNK_PARAGRAPHS: u32 = 256;
const CHUNK_UNITS: u32 = 16 * 1024;
/// How many measure widths a piece keeps results for (a flex layout
/// measures at a few).
const MEASURES: usize = 4;

/// A text that grew, as prepared: the whole of it, and the pieces its start
/// is typeset in. Shared by its tail's [`Prepared`] and the engine's recent
/// texts.
pub(super) struct Grown {
    text: AttributedText,
    alignments: nsh_core::AttachmentAlignments,
    indent: Option<Points>,
    generation: u64,
    /// Its UTF-16 units.
    len: u32,
    /// Where its last finished paragraph ends (`len` when none has): a
    /// longer text that agrees with it that far grew from it.
    settled: u32,
    /// In order from the start of the text; merged on a new width.
    pieces: RefCell<Vec<Rc<Paragraphs>>>,
    touched: Instant,
}

/// A piece: paragraphs of a grown text typeset alone.
struct Paragraphs {
    start: u32,
    end: u32,
    count: u32,
    rtl: bool,
    prepared: Prepared,
    /// What it measures at a width (bits), the latest first.
    measured: RefCell<Vec<(Option<u32>, Rc<Measured>)>>,
    laid: RefCell<Option<Laid>>,
}

/// A piece laid out at a width from a top (their bits), with its text's
/// offsets and y.
struct Laid {
    width: u32,
    top: u32,
    layout: WinLayout,
    /// The y below its lines.
    bottom: f32,
}

/// A piece measured: the heights of its lines (not the empty line after its
/// last break, which is the next piece's first) and its extent.
struct Measured {
    heights: Vec<f32>,
    /// The left of its lines and the right of their trailing whitespace.
    extent: (f32, f32),
    /// Exact `widthIncludingTrailingWhitespace` for a single layout so
    /// `UNBOUNDED_WIDTH - w` does not lose precision when directions differ.
    width: f32,
}

/// Accumulates text width across contiguous same-direction runs without
/// unioning opposite-direction `m.left` origins at `UNBOUNDED_WIDTH`.
#[derive(Default)]
pub(super) struct PiecesWidth {
    done: f32,
    /// `(rtl, extent, exact_width)` of the current same-direction run.
    /// `exact_width` stays `Some` while the run holds one layout.
    run: Option<(bool, (f32, f32), Option<f32>)>,
}

impl PiecesWidth {
    pub(super) fn push(&mut self, rtl: bool, extent: (f32, f32), width: f32) {
        match self.run {
            Some((r, prev, _)) if r == rtl => {
                self.run = Some((r, union(prev, extent), None));
            }
            Some((_, prev, exact)) => {
                self.done = self.done.max(exact.unwrap_or(prev.1 - prev.0));
                self.run = Some((rtl, extent, Some(width)));
            }
            None => {
                self.run = Some((rtl, extent, Some(width)));
            }
        }
    }

    pub(super) fn push_width(&mut self, width: f32) {
        self.flush();
        self.done = self.done.max(width);
    }

    fn flush(&mut self) {
        if let Some((_, ext, exact)) = self.run.take() {
            self.done = self.done.max(exact.unwrap_or(ext.1 - ext.0));
        }
    }

    pub(super) fn finish(mut self) -> f32 {
        self.flush();
        self.done
    }
}

impl Paragraphs {
    fn measured_at(&self, width: Option<u32>) -> Option<Rc<Measured>> {
        self.measured
            .borrow()
            .iter()
            .find(|m| m.0 == width)
            .map(|m| m.1.clone())
    }
}

fn union(a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    (a.0.min(b.0), a.1.max(b.1))
}

impl Grown {
    /// Whether `t` is set as this text is, so their equal starts are
    /// typeset alike.
    fn sets_like(&self, t: &AttributedText, indent: Option<Points>) -> bool {
        let a = &self.text;
        self.indent == indent
            && self.generation == font_generation()
            && a.paragraph_strut_or_first() == t.paragraph_strut_or_first()
            && a.align == t.align
            && a.no_wrap == t.no_wrap
            && a.writing_direction == t.writing_direction
            && a.rtl == t.rtl
            && a.locale == t.locale
    }

    /// Up to where `t` is this text: its units, spans and attachments.
    fn agreement(
        &self,
        t: &AttributedText,
        units: &[u16],
        alignments: &nsh_core::AttachmentAlignments,
    ) -> u32 {
        let old = &self.text;
        let mut at = old
            .text
            .encode_utf16()
            .zip(units)
            .take_while(|(a, b)| a == *b)
            .count() as u32;
        if let Some((a, b)) = old.spans.iter().zip(&t.spans).find(|(a, b)| a != b) {
            at = at.min(if (a.start, a.style) == (b.start, b.style) {
                a.end.min(b.end)
            } else {
                a.start.min(b.start)
            });
        }
        let same = |a: &nsh_core::TextAttachment, b: &nsh_core::TextAttachment| {
            a == b
                && self.alignments.get(a.index) == alignments.get(b.index)
                && self.alignments.baseline(a.index) == alignments.baseline(b.index)
        };
        let (a, b) = (&old.attachments, &t.attachments);
        if let Some(i) = (0..a.len().max(b.len())).find(|&i| match (a.get(i), b.get(i)) {
            (Some(a), Some(b)) => !same(a, b),
            _ => true,
        }) {
            let index = |v: &[nsh_core::TextAttachment]| v.get(i).map_or(u32::MAX, |a| a.index);
            at = at.min(index(a).min(index(b)));
        }
        at
    }

    /// Its pieces, after merging adjacent ones that are `stale` and hold no
    /// DirectWrite state: they are typeset again anyway.
    fn merged(
        &self,
        engine: &DWriteTextEngine,
        stale: impl Fn(&Paragraphs) -> bool,
    ) -> Vec<Rc<Paragraphs>> {
        let mut pieces = self.pieces.borrow_mut();
        let idle = |p: &Paragraphs| stale(p) && !p.prepared.has_dwrite();
        let units = std::cell::OnceCell::new();
        let mut out = Vec::with_capacity(pieces.len());
        let mut i = 0;
        while i < pieces.len() {
            let (first, mut j) = (&pieces[i], i + 1);
            if idle(first) {
                let mut paragraphs = first.count;
                while let Some(next) = pieces.get(j)
                    && idle(next)
                    && first.rtl == next.rtl
                    && paragraphs + next.count <= CHUNK_PARAGRAPHS
                    && next.end - first.start <= CHUNK_UNITS
                {
                    paragraphs += next.count;
                    j += 1;
                }
            }
            out.push(if j == i + 1 {
                first.clone()
            } else {
                let units =
                    units.get_or_init(|| self.text.text.encode_utf16().collect::<Vec<u16>>());
                Rc::new(self.chunk(engine, units, &pieces[i..j]))
            });
            i = j;
        }
        *pieces = out;
        pieces.clone()
    }

    /// `group`'s paragraphs as one piece, with what they measured.
    fn chunk(
        &self,
        engine: &DWriteTextEngine,
        units: &[u16],
        group: &[Rc<Paragraphs>],
    ) -> Paragraphs {
        let (start, end) = (group[0].start, group[group.len() - 1].end);
        let paragraphs = group.iter().map(|p| p.count).sum();
        let piece = engine.piece(self, units, (start, end, paragraphs), group[0].rtl);
        let widths: Vec<Option<u32>> = group[0].measured.borrow().iter().map(|m| m.0).collect();
        for width in widths {
            let parts: Option<Vec<_>> = group.iter().map(|p| p.measured_at(width)).collect();
            if let Some(parts) = parts {
                let extent = parts
                    .iter()
                    .fold((f32::INFINITY, f32::NEG_INFINITY), |e, m| {
                        union(e, m.extent)
                    });
                let measured = Measured {
                    heights: parts
                        .iter()
                        .flat_map(|m| m.heights.iter().copied())
                        .collect(),
                    extent,
                    width: extent.1 - extent.0,
                };
                piece.measured.borrow_mut().push((width, Rc::new(measured)));
            }
        }
        piece
    }
}

impl DWriteTextEngine {
    /// `t`, grown from a recent text, prepared as the tail after the pieces
    /// it shares with one, and after its own finished paragraphs, which
    /// become pieces; `None` when it is prepared as one (and recorded, seen
    /// first).
    pub(super) fn prepare_grown(
        &self,
        t: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
        indent: Option<Points>,
    ) -> Option<Prepared> {
        // shortcut: only the core sets an attachment's baseline shift, so a text with one is
        // typeset whole; split it once a piece can carry the shift.
        let shifted = |a: &nsh_core::TextAttachment| alignments.shift(a.index) != Points::ZERO;
        if t.text.len() < MIN_UNITS || t.max_lines > 0 || t.attachments.iter().any(shifted) {
            return None;
        }
        let units: Vec<u16> = t.text.encode_utf16().collect();
        if units.len() < MIN_UNITS {
            return None;
        }
        self.sweep_hot_reflow();
        let indented = indent.is_some_and(|indent| indent.0 > 0.0);
        let dirs: Vec<(u32, u32, bool)> = paragraphs(&units)
            .into_iter()
            .map(|(s, c, e)| {
                let rtl = t.writing_direction.unwrap_or_else(|| {
                    paragraph_strong_rtl(&units[s as usize..c as usize]).unwrap_or(t.rtl)
                });
                (s, e, rtl)
            })
            .collect();
        let is_cut_pair = |prev: (u32, u32, bool), next: (u32, u32, bool)| {
            // `prepare_alone` always splits on a direction switch, so a span
            // ending there never joins the next paragraph's margin anyway.
            prev.2 != next.2
                || !(indented && t.spans.binary_search_by_key(&prev.1, |s| s.end).is_ok())
        };
        let cut = |at: u32| {
            let k = dirs.partition_point(|d| d.1 < at);
            let (Some(&prev), Some(&next)) = (dirs.get(k), dirs.get(k + 1)) else {
                return false;
            };
            prev.1 == at && is_cut_pair(prev, next)
        };
        let len = units.len() as u32;
        let (mut pieces, kept_from, grew, seen) = {
            let recent = self.grown.borrow();
            let (mut best, mut grew, mut seen) = ((Vec::new(), None), None, false);
            for g in recent.iter() {
                if !g.sets_like(t, indent) {
                    continue;
                }
                let agree = g.agreement(t, &units, alignments);
                seen |= g.len == len && agree == len;
                // The core prepares a text anew after each final layout, and the same text keeps
                // its pieces.
                let again = g.len == len && agree == len && !g.pieces.borrow().is_empty();
                if grew.is_none() && agree >= g.settled && (g.len < len || again) {
                    grew = Some(g.clone());
                }
                let pieces = g.pieces.borrow();
                let mut n = pieces.partition_point(|p| p.end <= agree);
                while n > 0 && !cut(pieces[n - 1].end) {
                    n -= 1;
                }
                let covered = |pieces: &[Rc<Paragraphs>]| pieces.last().map_or(0, |p| p.end);
                if covered(&pieces[..n]) > covered(&best.0) {
                    best = (pieces[..n].to_vec(), Some(g.clone()));
                }
            }
            (best.0, best.1, grew, seen)
        };
        let settled = dirs
            .windows(2)
            .rev()
            .find(|pair| is_cut_pair(pair[0], pair[1]))
            .map_or(len, |pair| pair[0].1);
        let record = || Grown {
            text: t.clone(),
            alignments: alignments.clone(),
            indent,
            generation: font_generation(),
            len,
            settled,
            pieces: RefCell::default(),
            touched: self.hot_reflow_clock.get().unwrap_or_else(Instant::now),
        };
        // A text seen first is typeset whole, as a static one, and only recorded.
        let Some(grew) = grew else {
            if !seen {
                self.remember(Rc::new(record()), [None, None]);
            }
            return None;
        };
        let from = pieces.last().map_or(0, |p| p.end);
        let first_idx = dirs.partition_point(|d| d.0 < from);
        let mut cuts: Vec<(u32, u32, bool)> = Vec::new();
        let mut count = 0u32;
        for pair in dirs[first_idx..].windows(2) {
            count += 1;
            if is_cut_pair(pair[0], pair[1]) {
                cuts.push((pair[0].1, count, pair[0].2));
                count = 0;
            }
        }
        let grown = record();
        if cuts.is_empty() && pieces.is_empty() {
            self.remember(Rc::new(grown), [Some(grew), None]);
            return None;
        }
        let (mut start, mut chunk_count) = (from, 0u32);
        for (k, &(at, seg_count, seg_rtl)) in cuts.iter().enumerate() {
            chunk_count += seg_count;
            let next = cuts.get(k + 1).copied();
            if next.is_none_or(|(next_at, next_count, next_rtl)| {
                next_rtl != seg_rtl
                    || chunk_count + next_count > CHUNK_PARAGRAPHS
                    || next_at - start > CHUNK_UNITS
            }) {
                pieces.push(Rc::new(self.piece(
                    &grown,
                    &units,
                    (start, at, chunk_count),
                    seg_rtl,
                )));
                (start, chunk_count) = (at, 0);
            }
        }
        let end = pieces.last().map_or(0, |p| p.end);
        *grown.pieces.borrow_mut() = pieces;
        let (tail, _) = slice_text(t, &units, alignments, t.writing_direction, (end, len));
        let mut prepared = self.prepare_single(&tail, alignments, end, indent);
        let grown = Rc::new(grown);
        prepared.grown = Some(grown.clone());
        self.remember(grown, [Some(grew), kept_from]);
        Some(prepared)
    }

    /// Puts `grown` first among the recent texts, in place of those it `replaces`.
    fn remember(&self, grown: Rc<Grown>, replaces: [Option<Rc<Grown>>; 2]) {
        let mut recent = self.grown.borrow_mut();
        recent.retain(|g| !replaces.iter().flatten().any(|r| Rc::ptr_eq(g, r)));
        recent.insert(0, grown);
        recent.truncate(RECENT);
    }

    /// `grown`'s units `start..end`, `paragraphs` of them, prepared alone in
    /// `rtl`.
    fn piece(
        &self,
        grown: &Grown,
        units: &[u16],
        (start, end, paragraphs): (u32, u32, u32),
        rtl: bool,
    ) -> Paragraphs {
        let (t, _) = slice_text(
            &grown.text,
            units,
            &grown.alignments,
            Some(rtl),
            (start, end),
        );
        Paragraphs {
            start,
            end,
            count: paragraphs,
            rtl,
            prepared: self.prepare_single(&t, &grown.alignments, start, grown.indent),
            measured: RefCell::default(),
            laid: RefCell::default(),
        }
    }

    /// Adds the heights of `grown`'s pieces' lines at `max_width` to
    /// `height`, in order, and returns their accumulated width across
    /// same-direction runs.
    pub(super) fn measure_pieces(
        &self,
        grown: &Grown,
        max_width: Option<f32>,
        height: &mut f32,
    ) -> PiecesWidth {
        let width = max_width.map(width_bits);
        let mut acc = PiecesWidth::default();
        for piece in grown.merged(self, |p| p.measured_at(width).is_none()) {
            let measured = match piece.measured_at(width) {
                Some(measured) => measured,
                None => {
                    // DirectWrite failed: nothing is kept, so the next call tries again.
                    let Some(measured) = self.measure_piece(&piece.prepared, max_width) else {
                        continue;
                    };
                    let measured = Rc::new(measured);
                    let mut kept = piece.measured.borrow_mut();
                    kept.insert(0, (width, measured.clone()));
                    kept.truncate(MEASURES);
                    measured
                }
            };
            for h in &measured.heights {
                *height += h;
            }
            acc.push(piece.rtl, measured.extent, measured.width);
        }
        acc
    }

    fn measure_piece(&self, p: &Prepared, max_width: Option<f32>) -> Option<Measured> {
        p.pending_measure_width.set(max_width.map(width_bits));
        if !self.ensure_dwrite(p) {
            return None;
        }
        let dwrite = p.transient.dwrite.borrow();
        let dw = dwrite.as_ref()?;
        let shown = self.configure_layout(p, &dw.layout, max_width);
        let lines = p.transient.lines.borrow();
        let m = Self::metrics(&dw.layout);
        Some(Measured {
            heights: Self::line_heights(p, &lines[..shown.saturating_sub(1)]).collect(),
            extent: (m.left, m.left + m.widthIncludingTrailingWhitespace),
            width: m.widthIncludingTrailingWhitespace,
        })
    }

    /// Appends `grown`'s pieces laid out at `width` to `out`, and returns
    /// where the tail starts: its offset and y.
    pub(super) fn lay_out_pieces(
        &self,
        grown: &Grown,
        width: f32,
        out: &mut WinLayout,
    ) -> (u32, f32) {
        let bits = width_bits(width);
        let stale = |p: &Paragraphs| p.laid.borrow().as_ref().is_none_or(|l| l.width != bits);
        let mut at = (0, 0.0f32);
        for piece in grown.merged(self, stale) {
            let top = at.1.to_bits();
            let stale = |l: &Laid| (l.width, l.top) != (bits, top);
            if piece.laid.borrow().as_ref().is_none_or(stale) {
                let size = Size::new(Points(width), Points(0.0));
                let from = (piece.start, at.1);
                let mut layout = self.lay_out(&piece.prepared, size, ReleasePolicy::Adaptive, from);
                // The empty line after its last break is the next piece's first;
                // with none, DirectWrite failed: nothing is kept, so the next call tries again,
                // and the tail still starts after the piece.
                let Some(last) = layout.lines.pop() else {
                    at.0 = piece.end;
                    continue;
                };
                let bottom = last.info.y.0;
                *piece.laid.borrow_mut() = Some(Laid {
                    width: bits,
                    top,
                    layout,
                    bottom,
                });
            }
            if let Some(laid) = piece.laid.borrow().as_ref() {
                out.append(&laid.layout);
                at = (piece.end, laid.bottom);
            }
        }
        at
    }

    pub(super) fn sweep_grown(&self, now: Instant) {
        self.grown
            .borrow_mut()
            .retain(|g| now.saturating_duration_since(g.touched) < HOT_REFLOW_TTL);
    }
}

impl WinLayout {
    /// Appends `other`'s lines, runs and attachments, shared.
    pub(super) fn append(&mut self, other: &WinLayout) {
        let shift = self.runs.len();
        self.lines.extend(other.lines.iter().map(|l| Line {
            runs: l.runs.start + shift..l.runs.end + shift,
            ..l.clone()
        }));
        self.runs.extend_from_slice(&other.runs);
        self.attachments.extend_from_slice(&other.attachments);
        self.inline.extend_from_slice(&other.inline);
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::{AttachmentAlignments, VerticalAlign, geometry::point};

    use super::*;

    fn engine() -> DWriteTextEngine {
        engine_in(ui_family())
    }

    /// An engine whose clock stands still, so that no text it keeps expires
    /// in a test that a slow runner holds up.
    fn engine_in(family: Arc<str>) -> DWriteTextEngine {
        let engine = DWriteTextEngine::new(family);
        engine.set_hot_reflow_clock(Instant::now());
        engine
    }

    fn style(size: f32) -> ResolvedTextStyle {
        ResolvedTextStyle {
            font_size: px(size),
            ..Default::default()
        }
    }

    fn plain_text(text: String) -> AttributedText {
        let end = text.encode_utf16().count() as u32;
        AttributedText {
            spans: vec![TextSpan {
                start: 0,
                end,
                style: style(15.0),
            }],
            text,
            ..Default::default()
        }
    }

    /// The xorshift of nsh-base's incremental Markdown tests.
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    /// Texts shaped as streamed ones (prose with every break, code, a
    /// table, a list, a Markdown reply, right-to-left, neutral, CJK, emoji
    /// and combining marks, inline attachments in every alignment), each
    /// repeated to at least `min` UTF-16 units.
    fn corpus(min: u32) -> Vec<(&'static str, AttributedText, AttachmentAlignments)> {
        let body = style(15.0);
        let bold = ResolvedTextStyle {
            font_weight: 700,
            ..body
        };
        let italic = ResolvedTextStyle {
            italic: true,
            ..body
        };
        let big = style(22.0);
        let mono = ResolvedTextStyle {
            font_family: Some(FontFamily::new("Consolas")),
            ..style(13.3)
        };
        let keyword = ResolvedTextStyle {
            color: Color::rgba(200, 40, 90, 255),
            font_weight: 700,
            ..mono
        };
        let strut = ResolvedTextStyle {
            line_height: px(22.7),
            ..body
        };
        let prose: &[(&str, ResolvedTextStyle)] = &[
            (
                "A paragraph long enough to wrap at the narrow width, with ",
                body,
            ),
            ("bold words", bold),
            (" and ", body),
            ("italic ones", italic),
            (" and a ", body),
            ("bigger", big),
            (
                " one before a hard break.\nA line break\u{2028}inside, a tab\tthen more, and trailing spaces   \n\n",
                body,
            ),
            (
                "Supercalifragilisticexpialidociousandmoreunbrokenletters",
                big,
            ),
            (
                " start this one.\r\nA Windows break, then\ra lone CR, a vertical\u{b}tab and a form\u{c}feed.\u{2029}A separator ended the last one.\n",
                body,
            ),
            ("The last paragraph streams on with words that wrap.", body),
        ];
        let code: &[(&str, ResolvedTextStyle)] = &[
            ("Here is the program:\n\n\u{60}\u{60}\u{60}rust\n", body),
            ("\tlet", keyword),
            (" value = compute(&items[3], Some(\"x\"))?;\n\t", mono),
            ("if", keyword),
            (
                " value > 4 { return Err(value); }\n\u{60}\u{60}\u{60}\n",
                mono,
            ),
        ];
        let plain = [
            (
                "table",
                "| Name | Type | Notes |\n|---|---|---|\n| \u{60}field_1\u{60} | \u{60}Option<u32>\u{60} | see \u{60}docs\u{60} |\n",
            ),
            (
                "list",
                "Intro.\n\n- \u{60}item_1\u{60}: calls \u{60}foo()\u{60} then \u{60}bar()\u{60}\n- item two with *emphasis*\n",
            ),
            (
                "reply",
                "## Section\n\nSome **bold** text with \u{60}code\u{60}, a [link](https://example.com) and $x^2$.\n\n> [!NOTE]\n> A note.\n\n",
            ),
            (
                "right to left first",
                "שלום עולם, זהו טקסט ארוך בעברית שעובר שורה.\nAnd then English after it, long enough to wrap at the narrow width.\nمرحبا بالعالم with Latin inside, 123 and 4.5%, mixed.\n",
            ),
            (
                "neutral first",
                "1. 2. 3. — 42 (…)\n\n\"…\" 7\nשלום עולם, ואז עוד מילים בעברית.\nThen Latin, and مرحبا at the end.",
            ),
            (
                "scripts",
                "中文的段落，没有空格也会换行，因为每个字都可以断开。日本語も同じです。\nCombining: e\u{301}te\u{301}, a\u{308}\u{332}.\nEmoji: 👩\u{200d}👩\u{200d}👧\u{200d}👦 🇯🇵 ❤\u{fe0f} 👍🏽 and text after them.\n\tTabs\tbetween\twords.\n",
            ),
        ];
        let repeat = |parts: &[(&str, ResolvedTextStyle)]| {
            let mut t = AttributedText::default();
            while t.len_utf16() < min.max(1) {
                for (s, style) in parts {
                    t.push(s, *style);
                }
            }
            t
        };
        let mut out = vec![
            (
                "prose",
                AttributedText {
                    paragraph_strut: Some(strut),
                    ..repeat(prose)
                },
                AttachmentAlignments::default(),
            ),
            ("code", repeat(code), AttachmentAlignments::default()),
        ];
        for (name, s) in plain {
            out.push((name, repeat(&[(s, body)]), AttachmentAlignments::default()));
        }
        let (mut t, mut aligned) = (AttributedText::default(), AttachmentAlignments::default());
        while t.len_utf16() < min.max(1) {
            let mut at = |t: &mut AttributedText, w: f32, h: f32, align, style| {
                aligned.push(
                    t,
                    nsh_core::geometry::size(Points(w), Points(h)),
                    align,
                    style,
                );
            };
            t.push("An image ", body);
            at(&mut t, 10.0, 30.0, VerticalAlign::Baseline, body);
            t.push(" on the baseline, one at the text top ", body);
            at(&mut t, 24.0, 8.0, VerticalAlign::TextTop, big);
            t.push(" and one at the bottom ", body);
            at(&mut t, 12.0, 20.0, VerticalAlign::TextBottom, body);
            t.push(".\n", body);
            at(&mut t, 40.0, 40.0, VerticalAlign::Middle, body);
            t.push(
                " a middle one starts this paragraph, which wraps at the narrow width.\n",
                body,
            );
            at(&mut t, 16.0, 16.0, VerticalAlign::TextTop, body);
            t.push("\nThe last one ", bold);
            at(&mut t, 14.0, 14.0, VerticalAlign::Middle, bold);
            t.push(" ends here\n", body);
        }
        out.push(("attachments", t, aligned));
        // Spans raised and lowered (`super`, `sub`, a length), and a span padded as the
        // core pads one: an empty attachment glued to its text by a word joiner at each end.
        let shifted = |shift: f32| ResolvedTextStyle {
            baseline_shift: Points(shift),
            ..body
        };
        let (mut t, mut padded) = (AttributedText::default(), AttachmentAlignments::default());
        while t.len_utf16() < min.max(1) {
            t.push("Water is H", body);
            t.push("2", shifted(-3.0));
            t.push("O and energy is mc", body);
            t.push("2", shifted(5.0));
            t.push(", and these words are", body);
            t.push(" lowered two points", shifted(-2.0));
            t.push(" in a paragraph that wraps at the narrow width.\n", body);
            for part in [None, Some("a padded span\nacross a hard break"), None] {
                match part {
                    Some(s) => t.push(&format!("\u{2060}{s}\u{2060}"), body),
                    None => {
                        let size = nsh_core::geometry::size(Points(6.0), Points(0.0));
                        padded.push(&mut t, size, VerticalAlign::Baseline, body);
                    }
                }
            }
            t.push(" and words after it.\n", body);
        }
        out.push(("shifts and padding", t, padded));
        out
    }

    /// The alignment, max width, direction (`writingDirection`, the
    /// block's) and indent of setting `k`: every value of each in turn.
    fn setting(k: usize) -> (TextAlign, Option<f32>, (Option<bool>, bool), Option<Points>) {
        let aligns = [
            TextAlign::Auto,
            TextAlign::Left,
            TextAlign::Center,
            TextAlign::Right,
            TextAlign::Justify,
        ];
        let widths = [Some(90.0), Some(260.0), None];
        let directions = [
            (None, false),
            (Some(false), false),
            (Some(true), false),
            (None, true),
        ];
        let indent = (k % 7 % 2 == 1).then_some(px(18.0));
        (aligns[k % 5], widths[k % 3], directions[k % 4], indent)
    }

    /// `t`'s first `end` units, as given.
    fn prefix(
        t: &AttributedText,
        units: &[u16],
        alignments: &AttachmentAlignments,
        end: u32,
    ) -> (AttributedText, AttachmentAlignments) {
        let (mut prefix, alignments) =
            slice_text(t, units, alignments, t.writing_direction, (0, end));
        prefix.paragraph_strut = t.paragraph_strut;
        (prefix, alignments)
    }

    /// A run's font, place and glyphs (`{:?}` of an `f32` tells every bit
    /// pattern apart).
    fn run_text(r: &Run) -> String {
        let layers: Vec<String> = r
            .layers
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|l| {
                let face = l.face.0.as_raw();
                let (glyphs, advances, offsets) = (&l.glyphs, &l.advances, &l.offsets);
                format!(
                    "{face:?} {:?} {glyphs:?} {advances:?} {offsets:?} {:?} {:?} {:?}",
                    l.size, l.dx, l.dy, l.color
                )
            })
            .collect();
        format!(
            "{:?} {:?} x {:?} baseline {:?} bidi {} {:?} {:?} {:?} {:?} sign {} {layers:?}",
            r.font.face.0.as_raw(),
            r.font.size,
            r.x,
            r.baseline,
            r.bidi,
            r.glyphs,
            r.advances,
            r.offsets,
            r.indices,
            r.sign,
        )
    }

    /// Every line of a layout with its runs, then its attachments.
    fn dump(l: &WinLayout) -> Vec<String> {
        let mut out: Vec<String> = l
            .lines
            .iter()
            .map(|line| {
                let runs: Vec<String> = l.runs[line.runs.clone()]
                    .iter()
                    .map(|r| run_text(r))
                    .collect();
                format!("{:?} {runs:?}", line.info)
            })
            .collect();
        out.push(format!("{:?}", l.attachments));
        out.extend(
            l.inline
                .iter()
                .map(|i| format!("{} {:?} {:?}", i.index, i.x, i.width)),
        );
        out
    }

    fn assert_same(a: &WinLayout, b: &WinLayout, at: &str) {
        let (a, b) = (dump(a), dump(b));
        assert_eq!(a.len(), b.len(), "{at}: lines");
        for (k, (a, b)) in a.iter().zip(&b).enumerate() {
            assert_eq!(a, b, "{at}, line {k}");
        }
    }

    /// The extent of a measured text's lines, trailing whitespace in.
    fn extent(p: &Prepared) -> (f32, f32) {
        let dwrite = p.transient.dwrite.borrow();
        let m = DWriteTextEngine::metrics(&dwrite.as_ref().expect("measured").layout);
        (m.left, m.left + m.widthIncludingTrailingWhitespace)
    }

    /// What reusing a grown text's paragraphs rests on: a paragraph
    /// typeset alone, in its text's resolved direction with its root strut
    /// and indent and at its width, sets as within the text, its lines
    /// stacked on from the paragraphs before it, and the text's width is
    /// the union of the paragraphs' extents. Every prefix at a stride and
    /// around each break, in every alignment, three widths and each way a
    /// direction is given.
    #[test]
    fn a_paragraph_sets_alone_as_within_its_text() {
        let engine = engine();
        let mut margins_alone = 0;
        for (name, t, alignments) in &corpus(0) {
            let units: Vec<u16> = t.text.encode_utf16().collect();
            let near_break =
                |e: usize| (1..=2).any(|d| e >= d && matches!(units[e - d], 0x0A | 0x0D | 0x2029));
            let ends: Vec<u32> = (1..=units.len())
                .filter(|&e| e % 9 == 0 || e == units.len() || near_break(e))
                .filter(|&e| !(0xD800..0xDC00).contains(&units[e - 1]))
                .map(|e| e as u32)
                .collect();
            for k in 0..15 {
                let (align, width, (writing_direction, rtl), indent) = setting(k);
                let t = AttributedText {
                    align,
                    writing_direction,
                    rtl,
                    ..t.clone()
                };
                for &end in &ends {
                    let at = format!("{name}, setting {k}, prefix {end}");
                    let (t, alignments) = prefix(&t, &units, alignments, end);
                    let whole = engine.prepare_alone(&t, &alignments, indent);
                    let size = engine.measure(&whole, width.map(px));
                    let whole_extent = whole.bidi.is_none().then(|| extent(&whole));
                    let laid = engine.lay_out(&whole, size, ReleasePolicy::Adaptive, (0, 0.0));
                    let units = &whole.text;
                    let dirs: Vec<(u32, u32, bool)> = paragraphs(units)
                        .into_iter()
                        .map(|(s, c, e)| {
                            let rtl = t.writing_direction.unwrap_or_else(|| {
                                paragraph_strong_rtl(&units[s as usize..c as usize])
                                    .unwrap_or(t.rtl)
                            });
                            (s, e, rtl)
                        })
                        .collect();
                    let mut cuts = vec![0];
                    cuts.extend(dirs.windows(2).filter_map(|pair| {
                        let (prev, next) = (pair[0], pair[1]);
                        let switch = prev.2 != next.2;
                        (switch
                            || !(indent.is_some()
                                && t.spans.binary_search_by_key(&prev.1, |s| s.end).is_ok()))
                        .then_some(prev.1)
                    }));
                    cuts.push(end);
                    let mut pieces = WinLayout::default();
                    let mut from = (0, 0.0f32);
                    let mut union_extent = (f32::INFINITY, f32::NEG_INFINITY);
                    let mut width_acc = PiecesWidth::default();
                    for cut in cuts.windows(2) {
                        let piece_dir = t.writing_direction.or_else(|| {
                            dirs.iter()
                                .find(|d| d.0 >= cut[0] && d.0 < cut[1])
                                .map(|d| d.2)
                        });
                        let (piece, _) =
                            slice_text(&t, units, &alignments, piece_dir, (cut[0], cut[1]));
                        let piece = engine.prepare_single(&piece, &alignments, cut[0], indent);
                        let piece_width = engine.measure_exact(&piece, width.map(px)).width.0;
                        let piece_extent = extent(&piece);
                        union_extent = union(union_extent, piece_extent);
                        width_acc.push(piece.rtl, piece_extent, piece_width);
                        let mut l = engine.lay_out(&piece, size, ReleasePolicy::Adaptive, from);
                        if cut[1] < end {
                            let last = l.lines.pop().expect("the line after its break");
                            let empty = (last.info.start, last.info.end, last.runs.len());
                            assert_eq!(empty, (cut[1], cut[1], 0), "{at}");
                            from = (cut[1], last.info.y.0);
                        }
                        pieces.append(&l);
                    }
                    assert_same(&laid, &pieces, &at);
                    if let Some(whole_extent) = whole_extent {
                        assert_eq!(
                            format!("{whole_extent:?}"),
                            format!("{union_extent:?}"),
                            "{at}: a text's width is the union of its paragraphs' extents"
                        );
                    } else {
                        let mut expected = width_acc.finish();
                        if let Some(max) = width
                            && !t.no_wrap
                        {
                            expected = expected.min(max.max(0.0));
                        }
                        assert_eq!(
                            format!("{size:?}"),
                            format!("{:?}", Size::new(Points(expected.ceil()), size.height)),
                            "{at}: a mixed-direction text's width is the widest same-direction run"
                        );
                    }
                    // A margin-only first line reads the span before it: never cut there.
                    for l in &laid.lines {
                        let s = l.info.start;
                        if l.info.end == s
                            && units
                                .get(s as usize)
                                .is_some_and(|u| !matches!(u, 0x0A | 0x0D | 0x2029))
                        {
                            margins_alone += 1;
                            let dir_switch = dirs
                                .windows(2)
                                .any(|pair| pair[0].1 == s && pair[0].2 != pair[1].2);
                            if !dir_switch && t.spans.iter().any(|span| span.end == s) {
                                assert!(
                                    !cuts.contains(&s),
                                    "{at}: cut before a line of only a margin"
                                );
                            }
                        }
                    }
                }
            }
        }
        assert!(margins_alone > 0, "no first line held only its margin");
    }

    /// Lays `t` out through `cached` and typeset whole through `whole`,
    /// and checks that they and their carets, hit tests and selection rects
    /// at every seam are the same; returns it as prepared.
    fn check_grown(
        cached: &DWriteTextEngine,
        whole: &DWriteTextEngine,
        t: &AttributedText,
        alignments: &AttachmentAlignments,
        indent: Option<Points>,
        width: Option<f32>,
        at: &str,
    ) -> Prepared {
        let options = nsh_core::TextOptions::default().indent(indent);
        let p = cached.prepare_with(t, alignments, &options);
        let w = whole.prepare_alone(t, alignments, indent);
        let size = whole.measure(&w, width.map(px));
        let measured = cached.measure(&p, width.map(px));
        assert_eq!(
            format!("{measured:?}"),
            format!("{size:?}"),
            "{at}: measure"
        );
        let (a, b) = (cached.layout(&p, size), whole.layout(&w, size));
        let (al, bl) = (
            a.downcast::<WinLayout>().expect("laid"),
            b.downcast::<WinLayout>().expect("laid"),
        );
        assert_same(al, bl, at);
        let seams = seams(&p);
        let rects = |e: &DWriteTextEngine, l: &TextLayout, r: std::ops::Range<u32>| {
            let mut out = Vec::new();
            e.range_rects(l, r, &mut out);
            format!("{out:?}")
        };
        for &c in &seams {
            for o in c - 1..=c + 1 {
                for affinity in [Affinity::Downstream, Affinity::Upstream] {
                    let position = TextPosition::new(o, affinity);
                    assert_eq!(
                        format!("{:?}", cached.caret_rect(&a, position)),
                        format!("{:?}", whole.caret_rect(&b, position)),
                        "{at}: caret at {o} {affinity:?}"
                    );
                }
            }
            let around = c.saturating_sub(5)..c + 5;
            assert_eq!(
                rects(cached, &a, around.clone()),
                rects(whole, &b, around),
                "{at}: rects at {c}"
            );
            let line = bl
                .lines
                .iter()
                .find(|l| l.info.start == c)
                .expect("a line at a seam");
            for dy in [-0.5, 0.5] {
                for i in -1..=9 {
                    let hit = point(
                        Points(i as f32 * size.width.0 / 8.0),
                        Points(line.info.y.0 + dy),
                    );
                    assert_eq!(
                        cached.hit_test(&a, hit),
                        whole.hit_test(&b, hit),
                        "{at}: hit at {hit:?}"
                    );
                }
            }
        }
        p
    }

    /// Where `p`'s pieces end.
    fn seams(p: &Prepared) -> Vec<u32> {
        p.grown
            .as_ref()
            .map(|g| g.pieces.borrow().iter().map(|p| p.end).collect())
            .unwrap_or_default()
    }

    /// A text grown in random steps (now and then shrinking, its width
    /// changing midway, then a size in a finished paragraph, then an
    /// attachment's alignment there and its locale, wrapping or strut) lays out at
    /// every step as the same text typeset whole, in every setting; a
    /// quarter of the streams end in a caret attachment, as a streamed view
    /// shows one.
    #[test]
    fn a_grown_text_lays_out_as_the_same_text_prepared_whole() {
        let (cached, whole) = (engine(), engine());
        let mut rng = Rng(0x00c0_ffee_5eed_0833);
        let caret = style(13.0);
        // Neutral paragraphs, then the first strong letter, right to left.
        let mut corpus = corpus(2200);
        let neutral = format!("{}שלום עולם.\n", "1. 2. 3. — 42 (…)\n".repeat(70));
        corpus.push((
            "neutral, then right to left",
            plain_text(neutral),
            AttachmentAlignments::default(),
        ));
        for (n, (name, t, alignments)) in corpus.iter().enumerate() {
            for j in 0..4 {
                // For one stream, not the whole test, which others would wait for.
                let _fonts = hold_fonts();
                let k = n * 4 + j;
                let (align, mut width, (writing_direction, rtl), indent) = setting(k);
                let mut t = AttributedText {
                    align,
                    writing_direction,
                    rtl,
                    ..t.clone()
                };
                let mut alignments = alignments.clone();
                let units: Vec<u16> = t.text.encode_utf16().collect();
                let (mut end, mut step, mut reused, mut late) = (0usize, 0, 0, 0);
                let mut last = (0, 0);
                while end < units.len() {
                    end = if end > 64 && rng.below(8) == 0 {
                        end - 1 - rng.below(32)
                    } else {
                        (end + 1 + rng.below(64)).min(units.len())
                    };
                    if (0xD800..0xDC00).contains(&units[end - 1]) {
                        end += 1;
                    }
                    step += 1;
                    let grows = end > last.0 && last.1 > 0;
                    // Once paragraphs are kept: a new width, then changes in and around them.
                    if late == 0 && end * 5 > units.len() * 3 {
                        (width, late) = (setting(k + 1).1, 1);
                    }
                    if late == 1 && end * 5 > units.len() * 4 {
                        let span = span_at(&t.spans, end as u32 / 2);
                        (t.spans[span].style.font_size, late) = (px(17.0), 2);
                    } else if late == 2 && grows {
                        // Grown from a text with pieces, so a kept piece would hold these.
                        late = 3;
                        let early = t
                            .attachments
                            .iter()
                            .rev()
                            .find(|a| (a.index as usize) < end / 3);
                        if let Some(a) = early {
                            let top = alignments.get(a.index) == VerticalAlign::TextTop;
                            let align = if top {
                                VerticalAlign::TextBottom
                            } else {
                                VerticalAlign::TextTop
                            };
                            alignments.set(a.index, align);
                        }
                        match j {
                            0 => t.locale = nsh_core::platform::Locale::parse("ja-JP"),
                            1 => t.no_wrap = !t.no_wrap,
                            2 => {
                                let strut = ResolvedTextStyle {
                                    line_height: px(30.0),
                                    ..style(15.0)
                                };
                                t.paragraph_strut = Some(strut);
                            }
                            _ => {}
                        }
                    }
                    let (mut t, mut alignments) = prefix(&t, &units, &alignments, end as u32);
                    if j == 3 {
                        let size = nsh_core::geometry::size(Points(8.0), Points(18.0));
                        alignments.push(&mut t, size, VerticalAlign::Middle, caret);
                    }
                    let at = format!("{name}, setting {k}, step {step}, {end} units");
                    let p = check_grown(&cached, &whole, &t, &alignments, indent, width, &at);
                    last = (end, seams(&p).len());
                    reused += last.1;
                }
                assert!(reused > 0, "{name}, setting {k}: nothing reused");
            }
        }
    }

    /// A grown text whose earlier paragraphs contain `baseline_shift` spans
    /// must lay out an unshifted trailing `"Water is "` tail identically to
    /// typesetting the whole text alone (calling `SetTypography` on shifted
    /// spans alters OpenType `kern` for subsequent paragraphs in `Segoe UI`).
    #[test]
    fn a_grown_text_with_baseline_shift_sets_unshifted_tails_as_whole() {
        let _fonts = hold_fonts();
        // Pin Segoe UI so the `Wa` kerning pair is exercised on non-en-US
        // Windows hosts whose system UI font differs from CI's.
        let (cached, whole) = (engine_in("Segoe UI".into()), engine_in("Segoe UI".into()));
        let (_, t, alignments) = corpus(2200)
            .into_iter()
            .find(|(name, _, _)| *name == "shifts and padding")
            .expect("shifts and padding corpus entry");
        let units: Vec<u16> = t.text.encode_utf16().collect();
        let needle: Vec<u16> = "Water is ".encode_utf16().collect();
        let first_cut = paragraphs(&units)
            .into_iter()
            .map(|(_, _, end)| end as usize)
            .find(|at| (MIN_UNITS..units.len()).contains(at))
            .expect("a paragraph boundary past MIN_UNITS");
        let unshifted_tail_end = (first_cut..units.len().saturating_sub(needle.len()))
            .find(|&at| units[at..].starts_with(&needle))
            .map(|at| at + needle.len())
            .expect("unshifted Water is tail after shifted paragraph");
        for k in 36..40 {
            let (align, width, (writing_direction, rtl), indent) = setting(k);
            let t = AttributedText {
                align,
                writing_direction,
                rtl,
                ..t.clone()
            };
            let mut reused = 0;
            for (step, end) in [
                first_cut,
                unshifted_tail_end,
                (first_cut + 60).min(units.len()),
                units.len(),
            ]
            .into_iter()
            .enumerate()
            {
                let (t, alignments) = prefix(&t, &units, &alignments, end as u32);
                let at = format!("shifts and padding, setting {k}, step {step}, {end} units");
                let p = check_grown(&cached, &whole, &t, &alignments, indent, width, &at);
                reused += seams(&p).len();
            }
            assert!(reused > 0, "setting {k}: nothing reused");
        }
    }

    /// A long text seen first is typeset whole and only recorded, and so is
    /// the same text prepared again; once it grows past its last finished
    /// paragraph (its unfinished end may change), those become a piece,
    /// which the same text prepared again keeps.
    #[test]
    fn a_text_seen_first_is_typeset_whole() {
        let _fonts = hold_fonts();
        let (cached, whole) = (engine(), engine());
        let none = AttachmentAlignments::default();
        let line = "Some words on a line.\n";
        for (at, text, cut) in [
            ("first", line.repeat(80), vec![]),
            ("again", line.repeat(80), vec![]),
            ("grown", line.repeat(81), vec![1760]),
            ("grown, again", line.repeat(81), vec![1760]),
            ("ends unfinished", line.repeat(80) + "ab", vec![]),
            (
                "its unfinished end edited",
                line.repeat(80) + "ax more\n",
                vec![1760],
            ),
        ] {
            let p = check_grown(
                &cached,
                &whole,
                &plain_text(text),
                &none,
                None,
                Some(200.0),
                at,
            );
            assert_eq!(seams(&p), cut, "{at}");
        }
        assert_eq!(cached.grown.borrow().len(), 1);
    }

    /// A text that did not grow from a recent one (shrunk, edited in a
    /// finished paragraph, set in the other direction) reuses and cuts
    /// nothing: it is typeset whole.
    #[test]
    fn a_text_that_did_not_grow_is_typeset_whole() {
        let _fonts = hold_fonts();
        let whole = engine();
        let none = AttachmentAlignments::default();
        let line = "Some words on a line.\n";
        let longer = format!("{}More.\n", line.repeat(81));
        let cases = [
            ("shrunk", plain_text(line.repeat(81)[..1500].into())),
            ("edited", plain_text(longer.replacen(" on ", " in ", 1))),
            (
                "right to left",
                AttributedText {
                    writing_direction: Some(true),
                    ..plain_text(longer)
                },
            ),
        ];
        for (at, t) in cases {
            let cached = engine();
            for n in [80, 81] {
                let grew = check_grown(
                    &cached,
                    &whole,
                    &plain_text(line.repeat(n)),
                    &none,
                    None,
                    Some(200.0),
                    at,
                );
                assert_eq!(
                    seams(&grew),
                    if n == 81 { vec![1760] } else { vec![] },
                    "{at}: {n} lines"
                );
            }
            let p = check_grown(&cached, &whole, &t, &none, None, Some(200.0), at);
            assert_eq!(seams(&p), [0u32; 0], "{at}");
        }
    }

    /// The start of a reused paragraph (a piece's end) is on that
    /// paragraph's first line with either caret affinity, and a soft wrap's
    /// offset on the line it ends upstream and on the next downstream.
    #[test]
    fn a_caret_at_a_seam_is_on_the_line_the_paragraph_starts() {
        let _fonts = hold_fonts();
        let (cached, whole) = (engine(), engine());
        let line = "A sentence long enough to wrap a few times at this width.\n";
        let t = plain_text(line.repeat(40));
        let units: Vec<u16> = t.text.encode_utf16().collect();
        let none = AttachmentAlignments::default();
        let mut checked = 0;
        for end in (1100..=units.len() as u32).step_by(line.len()) {
            let (t, _) = prefix(&t, &units, &none, end);
            let p = check_grown(
                &cached,
                &whole,
                &t,
                &none,
                None,
                Some(150.0),
                &format!("prefix {end}"),
            );
            let size = cached.measure(&p, Some(px(150.0)));
            let laid = cached.layout(&p, size);
            let lines = cached.lines(&laid);
            let seams = seams(&p);
            let y = |o, affinity| {
                let caret = cached.caret_rect(&laid, TextPosition::new(o, affinity));
                caret.expect("a caret").origin.y
            };
            for pair in lines.windows(2) {
                let (above, below) = (&pair[0], &pair[1]);
                if seams.contains(&below.start) {
                    let carets = (
                        y(below.start, Affinity::Upstream),
                        y(below.start, Affinity::Downstream),
                    );
                    assert_eq!(
                        carets,
                        (below.y, below.y),
                        "prefix {end}, seam {}",
                        below.start
                    );
                    checked += 1;
                } else if above.end == below.start {
                    let carets = (
                        y(above.end, Affinity::Upstream),
                        y(above.end, Affinity::Downstream),
                    );
                    assert_eq!(
                        carets,
                        (above.y, below.y),
                        "prefix {end}, wrap {}",
                        above.end
                    );
                }
            }
        }
        assert!(checked > 100, "{checked} seams");
    }

    /// Paragraphs typeset before a font was registered may set otherwise
    /// with it: they are not reused.
    #[test]
    fn a_registered_font_drops_the_kept_paragraphs() {
        let engine = engine();
        let t = plain_text("Some words on a line.\n".repeat(80));
        let units: Vec<u16> = t.text.encode_utf16().collect();
        let none = AttachmentAlignments::default();
        let pieces = |end: u32| {
            let p = engine.prepare(&prefix(&t, &units, &none, end).0);
            let size = engine.measure(&p, Some(px(200.0)));
            engine.layout(&p, size);
            p.grown
                .as_ref()
                .map(|g| g.pieces.borrow().clone())
                .unwrap_or_default()
        };
        let shares = |a: &[Rc<Paragraphs>], b: &[Rc<Paragraphs>]| {
            a.iter().any(|a| b.iter().any(|b| Rc::ptr_eq(a, b)))
        };
        // Registers alone: a parallel test's font would drop them too.
        let _fonts = hold_fonts_exclusive();
        let (_, first, second) = (pieces(1100), pieces(1200), pieces(1300));
        assert!(shares(&first, &second));
        FONT_GENERATION.fetch_add(1, Ordering::Release);
        let (_, third) = (pieces(1400), pieces(1500));
        assert!(!third.is_empty() && !shares(&second, &third));
    }

    /// On a new width, kept paragraphs merge into chunks of at most 256
    /// paragraphs or 16 Ki units, laid out as the text typeset whole.
    #[test]
    fn a_new_width_merges_the_kept_paragraphs_into_chunks() {
        let _fonts = hold_fonts();
        let (cached, whole) = (engine(), engine());
        let none = AttachmentAlignments::default();
        for (line, count, chunks) in [(40, 300, [256, 43, 0]), (100, 400, [163, 163, 73])] {
            let t = plain_text(
                (0..count)
                    .map(|n| format!("{n:>w$}\n", w = line - 1))
                    .collect(),
            );
            let units: Vec<u16> = t.text.encode_utf16().collect();
            let last = (count * line - 1) as u32;
            for n in 1..count {
                let p = cached.prepare(&prefix(&t, &units, &none, (n * line - 1) as u32).0);
                let size = cached.measure(&p, Some(px(900.0)));
                cached.layout(&p, size);
            }
            let (t, _) = prefix(&t, &units, &none, last);
            let p = check_grown(
                &cached,
                &whole,
                &t,
                &none,
                None,
                Some(500.0),
                &format!("{line} units a line"),
            );
            let grown = p.grown.as_ref().expect("grown");
            let paragraphs: Vec<u32> = grown.pieces.borrow().iter().map(|p| p.count).collect();
            let chunks: Vec<u32> = chunks.into_iter().filter(|&n| n > 0).collect();
            assert_eq!(paragraphs, chunks, "{line} units a line");
        }
    }

    #[test]
    fn english_text_grows_with_arabic_paragraph() {
        let _fonts = hold_fonts();
        let (cached, whole) = (engine(), engine());
        let none = AttachmentAlignments::default();
        let base = "Some English words on a line.\n".repeat(40);
        let steps = [
            ("base", base.clone()),
            ("first arabic", format!("{base}مرحبا بالعالم.\n")),
            (
                "second arabic",
                format!("{base}مرحبا بالعالم.\nالمزيد من النص العربي.\n"),
            ),
            (
                "back to english",
                format!("{base}مرحبا بالعالم.\nالمزيد من النص العربي.\nBack to English.\n"),
            ),
        ];
        for (k, (at, text)) in steps.iter().enumerate() {
            let t = plain_text(text.clone());
            let p_bounded = check_grown(&cached, &whole, &t, &none, None, Some(260.0), at);
            let p_unbounded = check_grown(&cached, &whole, &t, &none, None, None, at);
            let natural = cached.measure(&p_unbounded, None);
            assert!(
                natural.width.0 > 0.0 && natural.width.0 < 1000.0,
                "{at}: {natural:?}"
            );
            if k >= 1 {
                assert!(!seams(&p_bounded).is_empty(), "{at}: expected reused seams");
                let size = cached.measure(&p_bounded, Some(px(260.0)));
                let laid = cached.layout(&p_bounded, Size::new(px(260.0), size.height));
                let lines = cached.lines(&laid);
                assert!(lines[0].x.0 < 2.0, "{at}: english line {:?}", lines[0]);
                assert!(
                    (lines[40].x.0 + lines[40].width.0 - 260.0).abs() < 2.0,
                    "{at}: arabic line {:?}",
                    lines[40]
                );
            }
        }
    }

    /// At most four texts are kept, the latest, each until it has been
    /// idle for the hot reflow time.
    #[test]
    fn a_grown_text_cache_keeps_four_texts_and_forgets_idle_ones() {
        let engine = engine();
        let start = Instant::now();
        engine.set_hot_reflow_clock(start);
        let text = |n: usize| plain_text(format!("Text {n}, a line of it.\n").repeat(60));
        for n in 0..5 {
            engine.prepare(&text(n));
            assert_eq!(engine.grown.borrow().len(), (n + 1).min(RECENT));
        }
        let kept = |n: usize| engine.grown.borrow().iter().any(|g| g.text == text(n));
        assert_eq!(
            (0..5).map(kept).collect::<Vec<_>>(),
            [false, true, true, true, true]
        );
        engine.set_hot_reflow_clock(start + HOT_REFLOW_TTL - Duration::from_millis(1));
        engine.sweep_hot_reflow();
        assert_eq!(engine.grown.borrow().len(), RECENT);
        engine.set_hot_reflow_clock(start + HOT_REFLOW_TTL);
        engine.sweep_hot_reflow();
        assert_eq!(engine.grown.borrow().len(), 0);
        engine.clear_hot_reflow_clock();
    }
}
