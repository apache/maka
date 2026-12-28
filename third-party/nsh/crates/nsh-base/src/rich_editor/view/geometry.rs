//! Where the document is on screen: the blocks' frames as their views
//! report them, each textblock's laid-out [`TextGeometry`] and lines
//! (`Text::on_text_layout`), and the map between a textblock's document
//! positions and its rendered text offsets (atoms and widgets are one
//! character there; synthetic span-padding spacers are hidden by
//! `TextGeometry`). From them: the caret's box at a position, the boxes
//! of a range, and the position at a point, answered directly by the
//! platform's [`TextEngine`](nsh_core::TextEngine) without re-measuring.
//! Document positions and visual places stay apart: a position at a line
//! wrap is two places, which the selection's affinity tells apart.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

use nsh_core::{TextGeometry, TextLine, TextLineBreak, TextPosition, prelude::*};

use super::controller::BlockItem;
use crate::rich_editor::state::Affinity;

/// The block id of the document itself (its children's parent).
pub(crate) const DOC: u64 = 0;

/// The id of the slot a node view with an editable content slot renders
/// its content in (a box measured in its block's box).
pub(crate) fn slot_id(id: u64) -> u64 {
    id | (1 << 62)
}

/// The side of the run an input method's composition is drawn as. It is drawn
/// where its text will be: after the views that stick before the caret's
/// position, before the others.
pub(crate) const COMPOSITION_SIDE: i32 = i32::MAX;

/// A stretch of a textblock's content and of its rendered text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Run {
    /// Its start in the textblock's content (from its first position).
    pub(crate) doc: usize,
    /// Its length in the document (0 for a widget).
    pub(crate) doc_len: usize,
    /// Its start in the rendered text (UTF-16 units).
    pub(crate) text: u32,
    /// Its length in the rendered text.
    pub(crate) text_len: u32,
    /// For a widget: which side of its position it sticks to.
    pub(crate) side: i32,
}

/// A textblock's content as its text renders it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct InlineMap {
    pub(crate) runs: Vec<Run>,
    /// The content's size in the document.
    pub(crate) size: usize,
    /// The rendered text's length.
    pub(crate) len: u32,
}

impl InlineMap {
    /// The text offset of content offset `d`.
    pub(crate) fn to_text(&self, d: usize) -> u32 {
        let mut t = 0;
        for run in &self.runs {
            if run.doc_len == 0 {
                if run.doc < d || (run.doc == d && run.side < 0) {
                    t = run.text + run.text_len;
                    continue;
                }
                break;
            }
            if d >= run.doc + run.doc_len {
                t = run.text + run.text_len;
                continue;
            }
            if d >= run.doc {
                // Atoms are one unit either way: inside a text run the
                // units match.
                return run.text + (d - run.doc).min(run.text_len as usize) as u32;
            }
            break;
        }
        t
    }

    /// The text offset just past the input method's composition drawn at
    /// content offset `d`, if one is.
    pub(crate) fn past_composition(&self, d: usize) -> Option<u32> {
        self.runs
            .iter()
            .find(|run| run.doc == d && run.doc_len == 0 && run.side == COMPOSITION_SIDE)
            .map(|run| run.text + run.text_len)
    }

    /// The content offset of text offset `t`.
    pub(crate) fn to_doc(&self, t: u32) -> usize {
        for run in &self.runs {
            if t < run.text + run.text_len {
                if t < run.text {
                    return run.doc;
                }
                return if run.doc_len == 0 {
                    run.doc
                } else if run.text_len as usize != run.doc_len {
                    // A leaf drawn as text (a mention): the nearer side, the
                    // caret never stands inside it.
                    run.doc + usize::from(2 * (t - run.text) >= run.text_len) * run.doc_len
                } else {
                    run.doc + ((t - run.text) as usize).min(run.doc_len)
                };
            }
        }
        self.size
    }
}

/// A textblock's place on screen.
#[derive(Debug, Clone, Default)]
pub(crate) struct TextGeo {
    /// The textblock's first content position in the document.
    /// Read through [`Geometry::start`]: later edits' shifts apply lazily.
    pub(crate) start: usize,
    /// The [`Shifts::epoch`] `start` was written at.
    pub(crate) epoch: u32,
    pub(crate) map: InlineMap,
    /// The lines of its text, in the text's box (content offsets).
    pub(crate) lines: Vec<TextLine>,
    /// The text's frame in its block's box.
    pub(crate) frame: Bounds<Points>,
    /// The box the frame is in (the block's own, else a node view's
    /// content slot).
    pub(crate) owner: Option<u64>,
    /// The text engine's final layout of it (`Text::on_text_layout`),
    /// answering hit testing, caret edges and range boxes directly.
    pub(crate) geometry: Option<TextGeometry>,
}

/// The geometry of a rendered document.
#[derive(Default)]
pub(crate) struct Geometry {
    /// Each block's frame in its parent's box, and its parent (a node view's
    /// content slot: its block, measured in the block's box); `None` for a
    /// frame in the content box.
    pub(crate) frames: rustc_hash::FxHashMap<u64, (Option<u64>, Bounds<Points>)>,
    /// The room each top-level block takes, as the window of a long document
    /// counts it ([`Geometry::measure_blocks`]); kept while it is unmounted.
    pub(crate) block_rooms: RefCell<rustc_hash::FxHashMap<u64, BlockRoom>>,
    /// The spacer above the blocks mounted of a long document.
    pub(crate) upper_spacer: Cell<UpperSpacer>,
    /// The frames are the last layout's, and what they say about the space
    /// above the first block mounted was not taken yet.
    pub(crate) lead_laid_out: Cell<bool>,
    /// The space above a long document's first block.
    pub(crate) top_lead: Cell<f32>,
    /// Where a block's children start in its box, when they sit in a
    /// holder that is not the block's own origin (a task item's content,
    /// after its checkbox): their frames are in the holder, not the block.
    pub(crate) insets: HashMap<u64, Point<Points>>,
    /// Where a block's own holder sits among its parent's children, when
    /// its frame is measured in that holder (a `details` summary, beside
    /// its marker): added to its frame's origin.
    pub(crate) holders: HashMap<u64, Point<Points>>,
    /// Horizontal scroll offset and visible width of each independently scrolling grid.
    pub(crate) table_scroll: HashMap<u64, (Points, Points)>,
    pub(crate) table_scroll_handles: HashMap<u64, ElementRef>,
    /// The textblocks, by block id.
    pub(crate) texts: rustc_hash::FxHashMap<u64, TextGeo>,
    /// Textblock ids ordered by `TextGeo::start`.
    pub(crate) text_order: Vec<(usize, u64)>,
    /// The atoms and node views edited as units, by block id: their
    /// position (and the [`Shifts::epoch`] it was written at).
    pub(crate) atoms: rustc_hash::FxHashMap<u64, (usize, u32)>,
    /// The shifts edits made to the positions after them, not yet applied
    /// to `texts` and `atoms`.
    pub(crate) shifts: Shifts,
}

/// The shifts edits made to the positions after them, recorded in order
/// and applied when a position is read, so an edit does not rewrite every
/// later block's position: `(from, delta)` moved those at `from` or after.
#[derive(Debug, Default, Clone)]
pub(crate) struct Shifts {
    ops: Vec<(usize, isize)>,
}

impl Shifts {
    /// How many shifts there are: a position written now is current at it.
    pub(crate) fn epoch(&self) -> u32 {
        self.ops.len() as u32
    }

    /// `pos`, written at `epoch`, with the shifts since.
    pub(crate) fn at(&self, mut pos: usize, epoch: u32) -> usize {
        for &(from, delta) in self.ops.get(epoch as usize..).unwrap_or_default() {
            if pos >= from {
                pos = pos.wrapping_add_signed(delta);
            }
        }
        pos
    }

    pub(crate) fn push(&mut self, from: usize, delta: isize) {
        self.ops.push((from, delta));
    }

    pub(crate) fn len(&self) -> usize {
        self.ops.len()
    }

    pub(crate) fn clear(&mut self) {
        self.ops.clear();
    }
}

/// How far apart two carets may be and still show at one place.
const SAME_PLACE: f32 = 0.1;

/// Where [`Geometry::visual_step`] starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VisualStart {
    /// The caret at this position.
    Caret(usize, Affinity),
    /// The selected chip at this position.
    Chip(usize),
}

/// Where [`Geometry::visual_step`] leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VisualStep {
    /// To this position of the textblock.
    To(usize),
    /// Onto the chip at this position.
    Chip(usize),
    /// Out of the textblock, to what comes after it or before it.
    Out { forward: bool },
}

fn to_text_affinity(affinity: Affinity) -> nsh_core::Affinity {
    match affinity {
        Affinity::Upstream => nsh_core::Affinity::Upstream,
        Affinity::Downstream => nsh_core::Affinity::Downstream,
    }
}

fn from_text_affinity(affinity: nsh_core::Affinity) -> Affinity {
    match affinity {
        nsh_core::Affinity::Upstream => Affinity::Upstream,
        nsh_core::Affinity::Downstream => Affinity::Downstream,
    }
}

/// The caret's height in the font's ascender and descender: about one em
/// for common fonts, whose ascender and descender span some 1.2 em.
const CARET_EM: f32 = 0.85;

/// A textblock's part of a selection, as [`Geometry::selection_key`]
/// gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SelectionKey {
    start: usize,
    end: usize,
    from: usize,
    to: usize,
    through: bool,
    before: bool,
}

/// A place a point lands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hit {
    /// A position in a textblock, with the side of a wrap it showed on.
    Text(usize, Affinity),
    /// An atom block (its position).
    Node(usize),
}

/// The room a top-level block takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BlockRoom {
    pub(crate) height: f32,
    /// From its top to the next block's.
    pub(crate) pitch: f32,
    /// The space above it when it is the first one mounted, below the upper
    /// spacer: its own margin and the gap, without the margin below the
    /// block before it. `None` until it was the first.
    pub(crate) lead: Option<f32>,
    /// The next block had no frame: `pitch` is worked out from the others.
    guessed: bool,
}

/// The spacer above the blocks mounted.
#[derive(Clone, Copy, Default)]
pub(crate) struct UpperSpacer {
    /// The block it ends at.
    pub(crate) first: u64,
    /// The height it was given for that.
    pub(crate) asked: f32,
    /// The height it was last laid out with.
    pub(crate) laid_out: f32,
}

/// The spaces two blocks can have between them. A larger one is no margin:
/// the frames are from layouts with other spacers. Far down a document, the
/// frames of blocks that touch overlap by what an `f32` cannot tell.
const GAPS: std::ops::Range<f32> = -0.5..200.0;

impl BlockRoom {
    /// A room whose pitch is not from two frames.
    pub(super) fn guess(height: f32, pitch: f32) -> Self {
        Self {
            height,
            pitch,
            lead: None,
            guessed: true,
        }
    }

    /// The space below it, where two frames told it.
    pub(super) fn space_below(&self) -> Option<f32> {
        (!self.guessed).then(|| (self.pitch - self.height).max(0.0))
    }
}

impl Geometry {
    /// Notes the room the top-level blocks `mounted` take, by their frames.
    ///
    /// Frames are rounded to device pixels where they are, so a block's
    /// height and pitch vary by a pixel with its position, and that is up to
    /// the spacer before it, worked out from the pitches. Following them
    /// would move the blocks to round once more, without end, so a change by
    /// rounding is not taken. The blocks that enter and leave the window
    /// together, `step` of them, are noted together: pitches from one layout
    /// add up to the way it had between them, whatever each was rounded to,
    /// so the spacer that takes their place is as high within a pixel.
    ///
    /// `at_start`: the document's first block is mounted, with no spacer
    /// above it.
    pub(super) fn measure_blocks(
        &self,
        mounted: &[BlockItem],
        at_start: bool,
        step: usize,
        pixel_ratio: f32,
    ) {
        let mut known_rooms = self.block_rooms.borrow_mut();
        let frames: Vec<Option<(f32, f32)>> = mounted
            .iter()
            .map(|item| match self.frames.get(&item.id) {
                Some((Some(DOC), b)) => Some((b.origin.y.0, b.size.height.0)),
                _ => None,
            })
            .collect();
        // Each block's height and pitch now, the pitch where the next block
        // has a frame too.
        let rooms: Vec<Option<(f32, Option<f32>)>> = frames
            .iter()
            .enumerate()
            .map(|(i, frame)| {
                let (top, height) = (*frame)?;
                let pitch = frames
                    .get(i + 1)
                    .copied()
                    .flatten()
                    .map(|(next, _)| next - top)
                    .filter(|pitch| GAPS.contains(&(pitch - height)));
                Some((height, pitch))
            })
            .collect();
        let (gaps, count) = rooms
            .iter()
            .flatten()
            .filter_map(|&(height, pitch)| Some(pitch? - height))
            .fold((0.0f32, 0usize), |(sum, n), gap| (sum + gap, n + 1));
        let gap = if count > 0 { gaps / count as f32 } else { 0.0 };

        // Two roundings of one length are at most a pixel apart.
        let differs = |by: f32| (by * pixel_ratio).abs() > 1.5;

        // The space between the blocks changed (a style, not an edit of one
        // block): the blocks not mounted have the new one too. By rounding,
        // pitches change to both sides and nothing in all. Where the heights
        // changed as well (a text zoom), only the spaces tell, and rounding
        // can change every one of them by the same pixel, but by no more.
        let (mut by_pitch, mut by_space) = (Vec::new(), Vec::new());
        for (item, room) in mounted.iter().zip(&rooms) {
            if let &Some((height, Some(pitch))) = room
                && let Some(known) = known_rooms.get(&item.id).filter(|known| !known.guessed)
            {
                let (taller, by) = (height - known.height, pitch - known.pitch);
                match differs(taller) {
                    true => by_space.push(by - taller),
                    false => by_pitch.push(by),
                }
            }
        }
        let (mut shifts, rounding) = match by_pitch.len() >= step / 2 {
            true => (by_pitch, 0.25),
            false => (by_space, 1.05),
        };
        let count = shifts.len();
        shifts.sort_by(f32::total_cmp);
        let median = shifts.get(count / 2).copied().unwrap_or_default();
        // One block with another neighbour than before does not count.
        shifts.retain(|by| !differs(by - median));
        let shift = shifts.iter().sum::<f32>() / shifts.len().max(1) as f32;
        let along = shifts
            .iter()
            .filter(|by| **by * shift.signum() * pixel_ratio > 0.25)
            .count();
        if count >= step / 2 && along * 4 > count * 3 && (shift * pixel_ratio).abs() > rounding {
            for room in known_rooms.values_mut() {
                room.pitch += shift;
                room.lead = room.lead.map(|lead| lead + shift);
            }
        }

        for (items, rooms) in mounted.chunks(step).zip(rooms.chunks(step)) {
            let mut drift = 0.0f32;
            let changed = items.iter().zip(rooms).any(|(item, room)| {
                let &Some((height, pitch)) = room else {
                    return false;
                };
                let Some(known) = known_rooms.get(&item.id) else {
                    return true;
                };
                let by = pitch.map_or(0.0, |pitch| pitch - known.pitch);
                drift += by;
                differs(height - known.height) || differs(by) || known.guessed && pitch.is_some()
            });
            if !changed && !differs(drift) {
                continue;
            }
            for (item, room) in items.iter().zip(rooms) {
                let &Some((height, pitch)) = room else {
                    continue;
                };
                let known = known_rooms.get(&item.id);
                let room = match (pitch, known) {
                    (Some(pitch), _) => BlockRoom {
                        height,
                        pitch,
                        lead: known.and_then(|known| known.lead),
                        guessed: false,
                    },
                    (None, Some(known)) if !differs(height - known.height) => continue,
                    (None, _) => BlockRoom {
                        lead: known.and_then(|known| known.lead),
                        ..BlockRoom::guess(height, height + gap)
                    },
                };
                known_rooms.insert(item.id, room);
            }
        }

        // An edit or a scroll works the window out before it is laid out: its
        // first block then has a frame below another spacer or other blocks.
        if !self.lead_laid_out.take() {
            return;
        }
        let (Some(first), Some(&Some((top, _)))) = (mounted.first(), frames.first()) else {
            return;
        };
        if at_start {
            if GAPS.contains(&top) && differs(top - self.top_lead.get()) {
                self.top_lead.set(top);
            }
            return;
        }
        let spacer = self.upper_spacer.get();
        let lead = top - spacer.laid_out;
        if spacer.first == first.id
            && !differs(spacer.asked - spacer.laid_out)
            && GAPS.contains(&lead)
            && let Some(room) = known_rooms.get_mut(&first.id)
            && room.lead.is_none_or(|known| differs(lead - known))
        {
            room.lead = Some(lead);
        }
    }

    /// Textblock `g`'s first content position, with the shifts since.
    pub(crate) fn start(&self, g: &TextGeo) -> usize {
        self.shifts.at(g.start, g.epoch)
    }

    /// Atom `id`'s position.
    #[cfg(test)]
    pub(crate) fn atom(&self, id: u64) -> Option<usize> {
        self.atoms
            .get(&id)
            .map(|&(pos, epoch)| self.shifts.at(pos, epoch))
    }

    /// Applies the pending shifts to every position, so reads stop paying
    /// for them.
    pub(crate) fn flush_shifts(&mut self) {
        if self.shifts.len() == 0 {
            return;
        }
        let shifts = std::mem::take(&mut self.shifts);
        for g in self.texts.values_mut() {
            g.start = shifts.at(g.start, g.epoch);
            g.epoch = 0;
        }
        for (pos, epoch) in self.atoms.values_mut() {
            *pos = shifts.at(*pos, *epoch);
            *epoch = 0;
        }
    }

    pub(crate) fn table_viewport(&self, id: u64) -> Option<Bounds<Points>> {
        let (offset, width) = self.table_scroll.get(&id)?;
        let original = self.origin(id)?;
        let (_, grid) = self.frames.get(&id)?;
        Some(Bounds::new(
            Point::new(original.x + *offset, original.y),
            Size::new(*width, grid.size.height),
        ))
    }

    /// Whether the content point `at` is in a block's box before where its
    /// children start: on a task item's checkbox, or under it.
    pub(crate) fn before_holder(&self, at: Point<Points>) -> bool {
        self.insets.iter().any(|(id, inset)| {
            let (Some(origin), Some((_, frame))) = (self.origin(*id), self.frames.get(id)) else {
                return false;
            };
            at.x >= origin.x
                && at.x < origin.x + inset.x
                && at.y >= origin.y
                && at.y < origin.y + frame.size.height
        })
    }

    /// Block `id`'s top left in the content box.
    pub(crate) fn origin(&self, id: u64) -> Option<Point<Points>> {
        let mut at = Point::default();
        let mut id = Some(id);
        let mut guard = 0;
        while let Some(current) = id {
            if current == DOC {
                return Some(at);
            }
            let (parent, frame) = self.frames.get(&current)?;
            at.x += frame.origin.x;
            at.y += frame.origin.y;
            if let Some(holder) = self.holders.get(&current) {
                at.x += holder.x;
                at.y += holder.y;
            }
            id = match parent {
                Some(p) => {
                    // A slot is measured in its block's box, its holder's
                    // offset included.
                    if current != slot_id(*p)
                        && let Some(inset) = self.insets.get(p)
                    {
                        at.x += inset.x;
                        at.y += inset.y;
                    }
                    Some(*p)
                }
                None => return Some(at),
            };
            guard += 1;
            if guard > 256 {
                return None;
            }
        }
        Some(at)
    }

    /// Textblock `id`'s text box in the content box.
    fn text_box(&self, id: u64) -> Option<(Point<Points>, &TextGeo)> {
        let geo = self.texts.get(&id)?;
        let origin = self.origin(geo.owner.unwrap_or(id))?;
        Some((
            Point::new(origin.x + geo.frame.origin.x, origin.y + geo.frame.origin.y),
            geo,
        ))
    }

    /// The textblock holding position `pos` (its content's range).
    pub(crate) fn text_at(&self, pos: usize) -> Option<u64> {
        if self.text_order.len() != self.texts.len() {
            return self
                .texts
                .iter()
                .find(|(_, g)| pos >= self.start(g) && pos <= self.start(g) + g.map.size)
                .map(|(id, _)| *id);
        }
        let idx = self.text_order.partition_point(|&(start, _)| start <= pos);
        let &(_, id) = self.text_order.get(idx.checked_sub(1)?)?;
        let g = self.texts.get(&id)?;
        (pos >= self.start(g) && pos <= self.start(g) + g.map.size).then_some(id)
    }

    /// The textblock ids whose content overlaps `from..=to`, in document order.
    pub(crate) fn text_ids_in(&self, from: usize, to: usize) -> Vec<u64> {
        if self.text_order.len() != self.texts.len() {
            let mut ids: Vec<(&u64, &TextGeo)> = self
                .texts
                .iter()
                .filter(|(_, g)| self.start(g) + g.map.size >= from && self.start(g) <= to)
                .collect();
            crate::sort::sort_by_key(&mut ids, |(_, g)| self.start(g));
            return ids.into_iter().map(|(id, _)| *id).collect();
        }
        let first = self
            .text_order
            .partition_point(|&(start, _)| start < from)
            .saturating_sub(1);
        let end_idx = self.text_order.partition_point(|&(start, _)| start <= to);
        self.text_order[first.min(end_idx)..end_idx]
            .iter()
            .filter_map(|&(_, id)| {
                let g = self.texts.get(&id)?;
                (self.start(g) + g.map.size >= from && self.start(g) <= to).then_some(id)
            })
            .collect()
    }

    /// The content UTF-16 offset for document position `pos` in `geo`.
    fn text_offset(&self, geo: &TextGeo, pos: usize) -> u32 {
        if geo.map.size == 0 {
            0
        } else {
            geo.map.to_text(pos - self.start(geo))
        }
    }

    /// The caret's box at `pos`: as high as its line, without width.
    pub(crate) fn caret_rect(&self, pos: usize, affinity: Affinity) -> Option<Bounds<Points>> {
        let id = self.text_at(pos)?;
        let (origin, geo) = self.text_box(id)?;
        Some(text_caret_rect(
            origin,
            geo,
            self.text_offset(geo, pos),
            affinity,
        ))
    }

    /// The box of the inline leaf at `pos` (content box): from the text
    /// engine's range box for its single position.
    pub(crate) fn inline_rect(&self, pos: usize) -> Option<Bounds<Points>> {
        self.range_rects(pos, pos + 1)
            .into_iter()
            .reduce(|a, b| a.union(&b))
    }

    /// The drawn caret at `pos`: about the font's em tall (the ascender
    /// and descender less their own gap, as gpui-kit's input draws 0.85 of
    /// a normal line), centred in the line, rather than the whole line box
    /// [`Self::caret_rect`] gives. While an input method composes at
    /// `pos`, after the composed text and on its line, as a native text
    /// view draws it: where the next character wraps, not at that one.
    pub(crate) fn caret_glyph_rect(
        &self,
        pos: usize,
        affinity: Affinity,
    ) -> Option<Bounds<Points>> {
        let id = self.text_at(pos)?;
        let (origin, geo) = self.text_box(id)?;
        let (t, affinity) = match geo.map.past_composition(pos - self.start(geo)) {
            Some(t) => (t, Affinity::Upstream),
            None => (self.text_offset(geo, pos), affinity),
        };
        let b = text_caret_rect(origin, geo, t, affinity);
        let Some(line) = line_of(&geo.lines, t, affinity).map(|i| &geo.lines[i]) else {
            return Some(b);
        };
        let glyphs = (line.ascender + line.descender) * CARET_EM;
        if glyphs <= px(0.0) || glyphs >= b.size.height {
            return Some(b);
        }
        let top = b.origin.y + (b.size.height - glyphs) * 0.5;
        Some(Bounds::new(
            Point::new(b.origin.x, top),
            Size::new(px(0.0), glyphs),
        ))
    }

    /// The boxes covering `from..to`, one per line of each textblock it
    /// crosses (through a line's end where it goes on).
    pub(crate) fn range_rects(&self, from: usize, to: usize) -> Vec<Bounds<Points>> {
        let mut out = Vec::new();
        for id in self.text_ids_in(from, to) {
            let Some((origin, _)) = self.text_box(id) else {
                continue;
            };
            out.extend(
                self.text_range_rects(id, from, to)
                    .into_iter()
                    .map(|b| Bounds::new(origin + b.origin, b.size)),
            );
        }
        out
    }

    /// Whether `at` lies inside the drawn boxes of `from..to`.
    pub(crate) fn range_contains_point(&self, from: usize, to: usize, at: Point<Points>) -> bool {
        from < to
            && self
                .range_rects(from, to)
                .iter()
                .any(|bounds| bounds.contains(&at))
    }

    /// What [`Self::text_range_rects`] of `from..to` in textblock `id`
    /// depends on besides the block's layout: its range and the
    /// selection's part of it. `None` without the block.
    pub(crate) fn selection_key(&self, id: u64, from: usize, to: usize) -> Option<SelectionKey> {
        let geo = self.texts.get(&id)?;
        let (start, end) = (self.start(geo), self.start(geo) + geo.map.size);
        Some(SelectionKey {
            start,
            end,
            from: from.clamp(start, end.max(start)),
            to: to.clamp(start, end.max(start)),
            through: to > end,
            before: from <= start,
        })
    }

    /// The boxes of `from..to` in textblock `id`, in its text's box: one
    /// per line it crosses (through a line's end where it goes on), none
    /// when the range misses the block.
    pub(crate) fn text_range_rects(&self, id: u64, from: usize, to: usize) -> Vec<Bounds<Points>> {
        let mut out = Vec::new();
        let Some(geo) = self.texts.get(&id) else {
            return out;
        };
        let (start, end) = (self.start(geo), self.start(geo) + geo.map.size);
        if end < from || start > to {
            return out;
        }
        let through = to > end;
        if geo.lines.is_empty() {
            if from <= start && through {
                out.push(Bounds::new(
                    Point::default(),
                    Size::new(px(4.0), geo.frame.size.height),
                ));
            }
            return out;
        }
        if geo.map.size == 0 {
            if from <= start && through {
                let line = &geo.lines[0];
                out.push(Bounds::new(
                    Point::new(line.x, line.y),
                    Size::new(px(4.0), line.height),
                ));
            }
            return out;
        }
        let a = geo.map.to_text(from.max(start) - start);
        let b = geo.map.to_text(to.min(end) - start);
        if a < b {
            if let Some(g) = &geo.geometry {
                out = g.range_rects(a..b);
            } else {
                fallback_range_rects(&geo.lines, a..b, &mut out);
            }
            if through {
                if let Some(last) = out.last_mut() {
                    last.size.width += px(4.0);
                } else if let Some(line) = geo.lines.last() {
                    out.push(Bounds::new(
                        Point::new(line.x + line.width, line.y),
                        Size::new(px(4.0), line.height),
                    ));
                }
            }
        } else if through {
            let caret = geo
                .geometry
                .as_ref()
                .and_then(|g| g.caret_rect(TextPosition::new(b, nsh_core::Affinity::Downstream)))
                .unwrap_or_else(|| fallback_caret_rect(geo, b, Affinity::Downstream));
            out.push(Bounds::new(
                caret.origin,
                Size::new(px(4.0), caret.size.height),
            ));
        }
        out
    }

    /// The place at `p` (content box): an atom it is on, else the nearest
    /// textblock's nearest position.
    pub(crate) fn hit(&self, p: Point<Points>) -> Option<Hit> {
        self.hit_in(p, None)
    }

    /// The place at `p` among the atoms and textblocks in `range` (all
    /// without one): a table cell's, which its neighbors beside it must
    /// not take a press from.
    pub(crate) fn hit_in(&self, p: Point<Points>, range: Option<(usize, usize)>) -> Option<Hit> {
        let within = |pos: usize| range.is_none_or(|(from, to)| pos >= from && pos < to);
        for (id, &(pos, epoch)) in &self.atoms {
            let pos = self.shifts.at(pos, epoch);
            if within(pos)
                && let (Some(origin), Some((_, frame))) = (self.origin(*id), self.frames.get(id))
            {
                let b = Bounds::new(origin, frame.size);
                if p.x >= b.origin.x
                    && p.x < b.origin.x + b.size.width
                    && p.y >= b.origin.y
                    && p.y < b.origin.y + b.size.height
                {
                    return Some(Hit::Node(pos));
                }
            }
        }
        // The textblock nearest vertically (then horizontally).
        let mut best: Option<(f32, f32, u64, Option<Points>)> = None;
        for (id, text) in &self.texts {
            if !within(self.start(text)) {
                continue;
            }
            let Some((origin, geo)) = self.text_box(*id) else {
                continue;
            };
            let (top, bottom) = match (geo.lines.first(), geo.lines.last()) {
                (Some(a), Some(b)) => (origin.y + a.y, origin.y + b.y + b.height),
                _ => (origin.y, origin.y + geo.frame.size.height.max(px(1.0))),
            };
            // A height-limited block can retain the layout of its hidden
            // lines. Those lines must not take presses from the next block.
            let clip_bottom = self
                .frames
                .get(&geo.owner.unwrap_or(*id))
                .and_then(|(_, frame)| {
                    let edge = origin.y - geo.frame.origin.y + frame.size.height;
                    (edge > top && edge < bottom).then_some(edge)
                });
            let bottom = clip_bottom.unwrap_or(bottom);
            let dy = if p.y < top {
                (top - p.y).0
            } else if p.y >= bottom {
                (p.y - bottom).0 + 0.001
            } else {
                0.0
            };
            let (left, right) = (origin.x, origin.x + geo.frame.size.width);
            let dx = if p.x < left {
                (left - p.x).0
            } else if p.x > right {
                (p.x - right).0
            } else {
                0.0
            };
            if best.is_none_or(|(by, bx, _, _)| dy < by || (dy == by && dx < bx)) {
                best = Some((dy, dx, *id, clip_bottom));
            }
        }
        let (_, _, id, clip_bottom) = best?;
        let (origin, geo) = self.text_box(id)?;
        let y = clip_bottom.map_or(p.y, |bottom| p.y.min(bottom - px(0.001)));
        let local = Point::new(p.x - origin.x, y - origin.y);
        if geo.lines.is_empty() {
            return Some(Hit::Text(self.start(geo), Affinity::Downstream));
        }
        if let Some(g) = &geo.geometry {
            let hit = g.hit_test(local);
            return Some(Hit::Text(
                self.start(geo) + geo.map.to_doc(hit.offset),
                from_text_affinity(hit.affinity),
            ));
        }
        let (offset, affinity) = fallback_hit(&geo.lines, local)?;
        Some(Hit::Text(
            self.start(geo) + geo.map.to_doc(offset),
            affinity,
        ))
    }

    /// The line `pos` shows on in its textblock, and how many lines the
    /// textblock has.
    pub(crate) fn line_index(&self, pos: usize, affinity: Affinity) -> Option<(usize, usize)> {
        let id = self.text_at(pos)?;
        let geo = self.texts.get(&id)?;
        let t = self.text_offset(geo, pos);
        Some((line_of(&geo.lines, t, affinity)?, geo.lines.len()))
    }

    /// Whether Left and Right at `pos` have to look at the screen
    /// ([`Self::visual_step`]): the textblock has right-to-left letters, or
    /// none at all and is among text that reads from the right.
    pub(crate) fn moves_on_screen(&self, pos: usize) -> bool {
        let Some(id) = self.text_at(pos) else {
            return false;
        };
        let Some(geo) = self.texts.get(&id) else {
            return false;
        };
        let mut letters = geo
            .lines
            .iter()
            .flat_map(|l| l.text.chars())
            .filter(|c| c.is_alphabetic())
            .peekable();
        if letters.peek().is_none() {
            self.reads_rtl(id, geo, 0)
        } else {
            letters.any(is_rtl)
        }
    }

    /// Where the caret goes from `start` when it moves to the right on
    /// screen, or to the left: the nearest of `stops` (the textblock's caret
    /// positions, in order) that way on its line, or the first of `chips`
    /// (inline leaves a move selects) that is on the way there; then on to
    /// the line after or before, the way the paragraph reads, as
    /// `GtkTextView` does. `None` without the textblock's layout.
    ///
    /// Two positions can show at one place: the ends of a run whose
    /// direction differs from the text's around it, and the inside of a
    /// ligature. Of the first the one past the letter the caret crosses is
    /// taken, or the nearer in the text; the second is a stop of its own, so
    /// that the caret can get there.
    pub(crate) fn visual_step(
        &self,
        start: VisualStart,
        right: bool,
        stops: &[usize],
        chips: &[usize],
    ) -> Option<VisualStep> {
        let (pos, affinity) = match start {
            VisualStart::Caret(pos, affinity) => (pos, affinity),
            VisualStart::Chip(pos) => (pos, Affinity::Downstream),
        };
        let caret = matches!(start, VisualStart::Caret(..));
        let id = self.text_at(pos)?;
        let geo = self.texts.get(&id)?;
        let line = line_of(&geo.lines, self.text_offset(geo, pos), affinity)?;
        let index = stops.binary_search(&pos).ok()?;
        // How far a caret, or the middle of a chip, is the way the key
        // points.
        let sign = if right { 1.0 } else { -1.0 };
        let place = |stop: usize, affinity| {
            let t = self.text_offset(geo, stop);
            sign * text_caret_rect(Point::default(), geo, t, affinity)
                .origin
                .x
                .0
        };
        let middle = |chip: usize| {
            let boxes = self.text_range_rects(id, chip, chip + 1);
            let b = boxes.first()?;
            Some(sign * (b.origin.x + b.size.width * 0.5).0)
        };
        let on_line = |line: usize| {
            // The line's part of the stops: mapping each one to the text
            // would make a long textblock slow.
            let (first, last) = geo.lines.get(line).map_or((0, 0), |l| {
                let at = |t| self.start(geo) + geo.map.to_doc(t);
                let last = at(l.end);
                let first = stops.partition_point(|&s| s < at(l.start));
                (first, stops.partition_point(|&s| s <= last))
            });
            stops
                .get(first..last)
                .unwrap_or_default()
                .iter()
                .copied()
                .filter(move |&stop| {
                    let t = self.text_offset(geo, stop);
                    !(caret && stop == pos)
                        && line_of(&geo.lines, t, Affinity::Downstream) == Some(line)
                })
                .map(|stop| (stop, place(stop, Affinity::Downstream)))
        };
        // The direction of the letter that starts at stop `i`.
        let rtl = |i: usize| {
            let c = char_at(&geo.lines, self.text_offset(geo, *stops.get(i)?))?;
            c.is_alphabetic().then(|| is_rtl(c))
        };
        let from = if caret {
            place(pos, affinity)
        } else {
            middle(pos)?
        };
        // The stop past the letter that runs away from the caret the way
        // the key points.
        let crossed = [index.checked_sub(1), Some(index)]
            .into_iter()
            .flatten()
            .filter(|_| caret)
            .find(|&letter| rtl(letter) == Some(right == (letter < index)))
            .and_then(|letter| {
                let past = if letter < index { letter } else { letter + 1 };
                Some((letter, *stops.get(past)?))
            });
        let mut on_the_line: Vec<(usize, f32)> = on_line(line).collect();
        if let Some((letter, past)) = crossed
            && on_the_line
                .iter()
                .any(|&(stop, at)| stop == past && (at - from).abs() <= SAME_PLACE)
        {
            // At one place on both sides of a letter: it is a part of a
            // ligature if a letter that runs the same way is beside it.
            let own = rtl(letter);
            if letter.checked_sub(1).and_then(rtl) == own || rtl(letter + 1) == own {
                return Some(VisualStep::To(past));
            }
        }
        on_the_line.retain(|&(_, at)| at > from + SAME_PLACE);
        let nearest = |places: &mut dyn Iterator<Item = (usize, f32)>| {
            let mut best: Option<(usize, f32)> = None;
            let far = |stop: usize| {
                let past = crossed.is_some_and(|(_, past)| past == stop);
                (!past, stop.abs_diff(pos))
            };
            for (stop, at) in places {
                let nearer = best.is_none_or(|(other, best)| {
                    at < best - SAME_PLACE || (at <= best + SAME_PLACE && far(stop) < far(other))
                });
                if nearer {
                    best = Some((stop, at));
                }
            }
            best.map(|(stop, _)| VisualStep::To(stop))
        };
        let step = nearest(&mut on_the_line.into_iter());
        let until = match step {
            Some(VisualStep::To(stop)) => place(stop, Affinity::Downstream),
            _ => f32::INFINITY,
        };
        let on_the_way = chips
            .iter()
            .copied()
            .filter(|&chip| {
                let t = self.text_offset(geo, chip);
                line_of(&geo.lines, t, Affinity::Downstream) == Some(line)
            })
            .filter_map(|chip| Some((chip, middle(chip)?)))
            .filter(|&(_, at)| at > from + SAME_PLACE && at < until)
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((chip, _)) = on_the_way {
            return Some(VisualStep::Chip(chip));
        }
        if step.is_some() {
            return step;
        }
        let forward = right != self.reads_rtl(id, geo, line);
        let next = if forward {
            Some(line + 1).filter(|&n| n < geo.lines.len())
        } else {
            line.checked_sub(1)
        };
        let Some(next) = next else {
            return Some(VisualStep::Out { forward });
        };
        let step = if hard_break(&geo.lines, line.min(next)) {
            // A paragraph of its own, which can read the other way: to its
            // start, or back to its end.
            on_line(next)
                .map(|(stop, _)| stop)
                .reduce(|a, b| if forward { a.min(b) } else { a.max(b) })
                .map(VisualStep::To)
        } else {
            nearest(&mut on_line(next))
        };
        Some(step.unwrap_or(VisualStep::Out { forward }))
    }

    /// Whether the paragraph that line `line` of the textblock `id` is in
    /// reads from right to left: as its first letter does, or without one
    /// as the text before it, then the text after it.
    fn reads_rtl(&self, id: u64, geo: &TextGeo, line: usize) -> bool {
        if let Some(rtl) = direction_before(geo, line) {
            return rtl;
        }
        let index = self
            .text_order
            .partition_point(|&(s, _)| s < self.start(geo));
        let (before, after) = self.text_order.split_at(index);
        let texts = |&(_, other): &(usize, u64)| {
            let geo = self.texts.get(&other).filter(|_| other != id)?;
            direction_before(geo, geo.lines.len().checked_sub(1)?)
        };
        before
            .iter()
            .rev()
            .chain(after)
            .find_map(texts)
            .unwrap_or(false)
    }

    /// The start or end of the line `pos` shows on.
    pub(crate) fn line_edge(
        &self,
        pos: usize,
        affinity: Affinity,
        end: bool,
    ) -> Option<(usize, Affinity)> {
        let id = self.text_at(pos)?;
        let geo = self.texts.get(&id)?;
        let t = self.text_offset(geo, pos);
        let i = line_of(&geo.lines, t, affinity)?;
        let boundary = TextGeometry::line_boundary(&geo.lines, i)?;
        let mut edge = if end { boundary.end } else { boundary.start };
        if end && boundary.kind == TextLineBreak::Soft {
            let text = &geo.lines[i].text;
            let spaces = text.len() - text.trim_end_matches(' ').len();
            edge.offset = edge.offset.saturating_sub(spaces as u32);
            if edge.offset <= boundary.start.offset {
                edge = boundary.start;
            }
        }
        Some((
            self.start(geo) + geo.map.to_doc(edge.offset),
            from_text_affinity(edge.affinity),
        ))
    }
}

/// The caret's box at text offset `t` of `geo`, whose text box is at
/// `origin` in the content box.
fn text_caret_rect(
    origin: Point<Points>,
    geo: &TextGeo,
    t: u32,
    affinity: Affinity,
) -> Bounds<Points> {
    let local = geo
        .geometry
        .as_ref()
        .and_then(|g| g.caret_rect(TextPosition::new(t, to_text_affinity(affinity))))
        .unwrap_or_else(|| fallback_caret_rect(geo, t, affinity));
    Bounds::new(origin + local.origin, local.size)
}

/// Linear fallback caret box when a textblock has lines but no `TextGeometry`.
fn fallback_caret_rect(geo: &TextGeo, offset: u32, affinity: Affinity) -> Bounds<Points> {
    match line_of(&geo.lines, offset, affinity) {
        Some(i) => {
            let line = &geo.lines[i];
            let end =
                TextGeometry::line_boundary(&geo.lines, i).map_or(line.start, |b| b.end.offset);
            Bounds::new(
                Point::new(fallback_x(line, end, offset), line.y),
                Size::new(px(0.0), line.height),
            )
        }
        None => Bounds::new(
            Point::default(),
            Size::new(px(0.0), geo.frame.size.height.max(px(1.0))),
        ),
    }
}

/// Linear fallback x on `line` for content offset `o`.
fn fallback_x(line: &TextLine, end: u32, o: u32) -> Points {
    let count = end - line.start;
    if count == 0 {
        return line.x;
    }
    let done = o.clamp(line.start, end) - line.start;
    line.x + line.width * (done as f32 / count as f32)
}

/// Linear fallback range boxes when a textblock has lines but no `TextGeometry`.
fn fallback_range_rects(
    lines: &[TextLine],
    range: std::ops::Range<u32>,
    out: &mut Vec<Bounds<Points>>,
) {
    if range.start >= range.end {
        return;
    }
    for (i, line) in lines.iter().enumerate() {
        if line.end <= range.start || line.start >= range.end {
            continue;
        }
        let Some(boundary) = TextGeometry::line_boundary(lines, i) else {
            continue;
        };
        let x0 = fallback_x(line, boundary.end.offset, range.start);
        let x1 = fallback_x(line, boundary.end.offset, range.end);
        if x1 > x0 {
            out.push(Bounds::new(
                Point::new(x0, line.y),
                Size::new(x1 - x0, line.height),
            ));
        }
    }
}

/// Linear fallback hit test when a textblock has lines but no `TextGeometry`.
fn fallback_hit(lines: &[TextLine], local: Point<Points>) -> Option<(u32, Affinity)> {
    let index = lines
        .iter()
        .position(|l| local.y < l.y + l.height)
        .unwrap_or(lines.len() - 1);
    let line = &lines[index];
    let boundary = TextGeometry::line_boundary(lines, index)?;
    let count = boundary.end.offset - line.start;
    let share = if line.width > px(0.0) {
        ((local.x - line.x) / line.width).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let offset = line.start + (share * count as f32).round() as u32;
    let affinity =
        if offset == boundary.end.offset && count > 0 && boundary.kind == TextLineBreak::Soft {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        };
    Some((offset.min(boundary.end.offset), affinity))
}

/// Whether `c` is a letter of a script written from right to left.
fn is_rtl(c: char) -> bool {
    matches!(
        u32::from(c),
        0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF
    ) && c.is_alphabetic()
}

/// The character that starts at text offset `t`.
fn char_at(lines: &[TextLine], t: u32) -> Option<char> {
    let line = lines.iter().find(|l| l.start <= t && t < l.end)?;
    let mut at = line.start;
    line.text.chars().find(|c| {
        let found = at == t;
        at += c.len_utf16() as u32;
        found
    })
}

/// Whether line `line` ends with a hard break rather than by wrapping.
fn hard_break(lines: &[TextLine], line: usize) -> bool {
    TextGeometry::line_boundary(lines, line).is_none_or(|b| b.kind != TextLineBreak::Soft)
}

/// Whether the text of `geo` up to line `line` reads from right to left:
/// the direction of the first letter after the last hard break, `None`
/// without a letter. A letter of a right-to-left script counts as one if it
/// is drawn so; a terminal can draw it to the right of the one before.
fn direction_before(geo: &TextGeo, line: usize) -> Option<bool> {
    let lines = &geo.lines;
    let mut last = (line..lines.len())
        .find(|&i| hard_break(lines, i))
        .unwrap_or(line);
    loop {
        let first = (0..last)
            .rev()
            .find(|&i| hard_break(lines, i))
            .map_or(0, |i| i + 1);
        for line in lines.get(first..=last)? {
            let mut t = line.start;
            for c in line.text.chars() {
                let next = t + c.len_utf16() as u32;
                if c.is_alphabetic() {
                    let x = |t, side| text_caret_rect(Point::default(), geo, t, side).origin.x;
                    let drawn = || x(next, Affinity::Upstream) < x(t, Affinity::Downstream);
                    return Some(is_rtl(c) && drawn());
                }
                t = next;
            }
        }
        last = first.checked_sub(1)?;
    }
}

/// The line text offset `t` shows on.
fn line_of(lines: &[TextLine], t: u32, affinity: Affinity) -> Option<usize> {
    TextPosition::new(t, to_text_affinity(affinity)).line(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_hits_and_ranges_stop_before_the_break() {
        for included in [true, false] {
            let lines = [
                TextLine {
                    text: if included { "ab\r\n" } else { "ab" }.into(),
                    end: if included { 4 } else { 2 },
                    width: px(40.0),
                    height: px(20.0),
                    ..Default::default()
                },
                TextLine {
                    start: 4,
                    end: 4,
                    y: px(20.0),
                    height: px(20.0),
                    ..Default::default()
                },
            ];
            let hit = fallback_hit(&lines, Point::new(px(80.0), px(10.0)));
            assert_eq!(hit, Some((2, Affinity::Downstream)));
            let mut rects = Vec::new();
            fallback_range_rects(&lines, 0..2, &mut rects);
            assert_eq!(rects[0].size.width, px(40.0));
            assert_eq!(line_of(&lines, 4, Affinity::Downstream), Some(1));
        }
        // Wide gap (> 2 UTF-16 units) falls back to `line.start..line.end` instead of failing.
        let wide_gap = [
            TextLine {
                text: "ab".into(),
                end: 2,
                width: px(40.0),
                height: px(20.0),
                ..Default::default()
            },
            TextLine {
                start: 5,
                end: 7,
                y: px(20.0),
                height: px(20.0),
                ..Default::default()
            },
        ];
        assert_eq!(
            fallback_hit(&wide_gap, Point::new(px(80.0), px(10.0))),
            Some((2, Affinity::Downstream))
        );
    }

    #[test]
    fn line_edges_stay_on_their_own_line() {
        use Affinity::{Downstream, Upstream};
        let line = |start, text: &str| TextLine {
            start,
            end: start + text.encode_utf16().count() as u32,
            text: text.into(),
            ..Default::default()
        };
        for (text, gap, end, side) in [
            ("\n", 0, 0, Downstream),
            ("", 1, 0, Downstream),
            ("😀\r\n", 0, 2, Upstream),
            ("xy  \n", 0, 4, Upstream),
            ("   \n", 0, 3, Upstream),
            ("x\u{2028}", 0, 1, Upstream),
            ("xy  ", 1, 4, Upstream),
            ("xy  ", 3, 4, Upstream),
            ("xy ", 0, 2, Upstream),
            ("xy", 0, 2, Upstream),
        ] {
            let middle = line(3, text);
            let last = line(middle.end + gap, "b");
            let len = last.end;
            let mut geo = Geometry::default();
            geo.texts.insert(
                1,
                TextGeo {
                    start: 1,
                    lines: vec![line(0, "xy\n"), middle, last],
                    map: InlineMap {
                        runs: vec![Run {
                            doc: 0,
                            doc_len: len as usize,
                            text: 0,
                            text_len: len,
                            side: 0,
                        }],
                        size: len as usize,
                        len,
                    },
                    ..Default::default()
                },
            );
            let edge = geo.line_edge(4, Downstream, true).unwrap();
            assert_eq!(edge, (4 + end, side), "{text:?}");
            assert_eq!(geo.line_edge(edge.0, edge.1, false), Some((4, Downstream)));
        }
    }

    /// A task item's content holds its blocks after the checkbox: their
    /// frames are in the holder, so the holder's offset is part of where
    /// they are (the caret and the selection of a task's text).
    #[test]
    fn a_holders_inset_is_part_of_its_children_origin() {
        let mut geo = Geometry::default();
        let at =
            |x: f32, y: f32| Bounds::new(Point::new(px(x), px(y)), Size::new(px(100.0), px(20.0)));
        geo.frames.insert(1, (Some(DOC), at(0.0, 40.0)));
        geo.frames.insert(2, (Some(1), at(0.0, 0.0)));
        assert_eq!(geo.origin(2), Some(Point::new(px(0.0), px(40.0))));
        geo.insets.insert(1, Point::new(px(24.0), px(0.0)));
        assert_eq!(geo.origin(2), Some(Point::new(px(24.0), px(40.0))));
        // The item itself is in its own parent's box: no inset of its own.
        assert_eq!(geo.origin(1), Some(Point::new(px(0.0), px(40.0))));
    }

    /// A `details` summary sits in a holder of its own beside the marker:
    /// its frame is in the holder, so the holder's place is part of its
    /// origin, but not of its sibling content's or of its children's twice.
    #[test]
    fn a_blocks_own_holder_is_part_of_its_origin() {
        let mut geo = Geometry::default();
        let at =
            |x: f32, y: f32| Bounds::new(Point::new(px(x), px(y)), Size::new(px(100.0), px(20.0)));
        geo.frames.insert(1, (Some(DOC), at(0.0, 40.0)));
        // The summary, in its holder; the content, below the summary's row.
        geo.frames.insert(2, (Some(1), at(0.0, 0.0)));
        geo.frames.insert(3, (Some(1), at(0.0, 20.0)));
        geo.holders.insert(2, Point::new(px(12.0), px(0.0)));
        assert_eq!(geo.origin(2), Some(Point::new(px(12.0), px(40.0))));
        assert_eq!(geo.origin(3), Some(Point::new(px(0.0), px(60.0))));
        assert_eq!(geo.origin(1), Some(Point::new(px(0.0), px(40.0))));
    }

    /// A node view's slot is measured in its block's box, a holder's offset
    /// (a task item's checkbox before it) included: the holder's inset is
    /// not added again on the way up.
    #[test]
    fn a_slot_in_its_block_takes_no_inset_of_the_block() {
        let mut geo = Geometry::default();
        let at =
            |x: f32, y: f32| Bounds::new(Point::new(px(x), px(y)), Size::new(px(100.0), px(20.0)));
        geo.frames.insert(1, (Some(DOC), at(0.0, 40.0)));
        geo.insets.insert(1, Point::new(px(24.0), px(0.0)));
        geo.frames.insert(slot_id(1), (Some(1), at(24.0, 0.0)));
        assert_eq!(geo.origin(slot_id(1)), Some(Point::new(px(24.0), px(40.0))));
        // The block moves: its slot goes with it.
        geo.frames.insert(1, (Some(DOC), at(0.0, 10.0)));
        assert_eq!(geo.origin(slot_id(1)), Some(Point::new(px(24.0), px(10.0))));
    }

    /// The checkbox is in the item's box before its content: a press there
    /// is the checkbox's, wherever the item is in the document.
    #[test]
    fn a_point_before_a_holder_is_on_the_items_checkbox() {
        let mut geo = Geometry::default();
        let at =
            |x: f32, y: f32| Bounds::new(Point::new(px(x), px(y)), Size::new(px(100.0), px(20.0)));
        geo.frames.insert(1, (Some(DOC), at(10.0, 40.0)));
        geo.frames.insert(2, (Some(DOC), at(10.0, 60.0)));
        geo.insets.insert(1, Point::new(px(24.0), px(0.0)));
        let on = |x: f32, y: f32| geo.before_holder(Point::new(px(x), px(y)));
        assert!(on(10.0, 40.0) && on(33.0, 59.0));
        // The item's text, the margin beside it, and a block without a
        // holder are not.
        assert!(!on(34.0, 50.0) && !on(9.0, 50.0) && !on(20.0, 70.0));
    }

    #[test]
    fn height_limited_text_does_not_take_clicks_from_the_next_block() {
        let mut geo = Geometry::default();
        let frame = |x, y, width, height| {
            Bounds::new(Point::new(px(x), px(y)), Size::new(px(width), px(height)))
        };
        let line = |y| TextLine {
            y: px(y),
            height: px(20.0),
            ..TextLine::default()
        };

        geo.frames
            .insert(1, (Some(DOC), frame(0.0, 0.0, 120.0, 20.0)));
        geo.texts.insert(
            1,
            TextGeo {
                start: 1,
                frame: frame(0.0, 0.0, 120.0, 40.0),
                lines: vec![line(0.0), line(20.0)],
                ..TextGeo::default()
            },
        );
        geo.frames
            .insert(2, (Some(DOC), frame(20.0, 25.0, 120.0, 20.0)));
        geo.texts.insert(
            2,
            TextGeo {
                start: 100,
                frame: frame(0.0, 0.0, 120.0, 20.0),
                lines: vec![line(0.0)],
                ..TextGeo::default()
            },
        );
        assert!(matches!(
            geo.hit(Point::new(px(10.0), px(30.0))),
            Some(Hit::Text(100, _))
        ));
        assert!(matches!(
            geo.hit(Point::new(px(10.0), px(10.0))),
            Some(Hit::Text(1, _))
        ));
    }

    fn map() -> InlineMap {
        // "ab", an atom, a widget before "cd".
        InlineMap {
            runs: vec![
                Run {
                    doc: 0,
                    doc_len: 2,
                    text: 0,
                    text_len: 2,
                    side: 0,
                },
                Run {
                    doc: 2,
                    doc_len: 1,
                    text: 2,
                    text_len: 1,
                    side: 0,
                },
                Run {
                    doc: 3,
                    doc_len: 0,
                    text: 3,
                    text_len: 1,
                    side: -1,
                },
                Run {
                    doc: 3,
                    doc_len: 2,
                    text: 4,
                    text_len: 2,
                    side: 0,
                },
            ],
            size: 5,
            len: 6,
        }
    }

    #[test]
    fn positions_and_text_offsets_map_both_ways() {
        let m = map();
        assert_eq!(m.to_text(0), 0);
        assert_eq!(m.to_text(2), 2);
        // After the widget that sticks before position 3.
        assert_eq!(m.to_text(3), 4);
        assert_eq!(m.to_text(5), 6);
        assert_eq!(m.to_doc(3), 3);
        assert_eq!(m.to_doc(5), 4);
        assert_eq!(m.to_doc(6), 5);
    }

    #[test]
    fn a_leaf_drawn_as_text_is_one_position() {
        // "ab", a mention drawn as "@Alice", "c".
        let run = |doc, doc_len, text, text_len| Run {
            doc,
            doc_len,
            text,
            text_len,
            side: 0,
        };
        let m = InlineMap {
            runs: vec![run(0, 2, 0, 2), run(2, 1, 2, 6), run(3, 1, 8, 1)],
            size: 4,
            len: 9,
        };
        assert_eq!(m.to_text(2), 2);
        assert_eq!(m.to_text(3), 8);
        // Inside its text: the nearer side.
        assert_eq!(m.to_doc(4), 2);
        assert_eq!(m.to_doc(5), 3);
        assert_eq!(m.to_doc(8), 3);
    }
}
