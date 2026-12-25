//! A node's cached layouts, as Taffy's `Cache` keeps them, sized to what
//! the node used.
//!
//! Taffy's `Cache` keeps room for nine measuring answers inline, 408 bytes
//! a node, while most nodes are asked one or two: a page of a few thousand
//! rows carried a megabyte of empty slots. This keeps the final layout
//! inline and the measuring answers in a list that grows to what is
//! stored, up to the same nine, with the same keys, lookups and eviction
//! (an entry used since it was stored gets a second chance).
//!
//! The final layout is not kept here: its node keeps what its parent's
//! last full layout gave it and what it gave back (`LayoutNode::last` in
//! `layout_tree.rs`), the same input and output, for its boundary
//! relayouts. The cache only says whether that one still stands and is
//! handed it to answer from.

use std::{cell::Cell, num::NonZeroU8};

use taffy::{
    AvailableSpace, CollapsibleMarginSet, LayoutInput, LayoutOutput, RequestedAxis, RunMode, Size,
    SizingMode,
};

use super::layout_tree::Images;

/// As many measuring answers as Taffy keeps.
const CACHE_SIZE: usize = 9;

const INFINITY_BITS: u32 = f32::INFINITY.to_bits();
const NEG_INFINITY_BITS: u32 = f32::NEG_INFINITY.to_bits();
const SIGN_BIT_1: u64 = 1u64 << 63;
const SIGN_BIT_2: u64 = 1u64 << 31;
const BOTH_SIGN_BITS_MASK: u64 = SIGN_BIT_1 | SIGN_BIT_2;
const NON_SIGN_BITS_MASK: u64 = !BOTH_SIGN_BITS_MASK;
const X_AXIS_VALUE_MASK: u64 = (u32::MAX as u64) << 32;

fn option_key(input: Option<f32>) -> u32 {
    input.map_or(INFINITY_BITS, f32::to_bits)
}

fn space_key(input: AvailableSpace) -> u32 {
    match input {
        AvailableSpace::Definite(value) => (-value).to_bits(),
        AvailableSpace::MinContent => NEG_INFINITY_BITS,
        AvailableSpace::MaxContent => INFINITY_BITS,
    }
}

fn mixed_key(known: Option<f32>, space: AvailableSpace) -> u32 {
    known.map_or_else(|| space_key(space), f32::to_bits)
}

/// What an input is looked up by: Taffy's own key.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    known_space: u64,
    /// The parent's size, its sign bits the axes asked for.
    parent: u64,
    definite: Size<bool>,
    /// `View::keyed_nest` of the node (`layout_tree.rs`).
    nest: u8,
}

impl Key {
    fn of(input: &LayoutInput, nest: u8) -> Self {
        let axis = match input.axis {
            RequestedAxis::Horizontal => SIGN_BIT_1,
            RequestedAxis::Vertical => SIGN_BIT_2,
            RequestedAxis::Both => BOTH_SIGN_BITS_MASK,
        };
        let known = input.known_dimensions;
        let space = input.available_space;
        let parent = input.parent_size;
        Key {
            known_space: (mixed_key(known.width, space.width) as u64) << 32
                | mixed_key(known.height, space.height) as u64,
            parent: ((option_key(parent.width) as u64) << 32 | option_key(parent.height) as u64)
                & NON_SIGN_BITS_MASK
                | axis,
            definite: input
                .known_dimensions_are_definite
                .zip_map(known, |definite, known| definite || known.is_none()),
            nest,
        }
    }

    /// Whether a measuring answer stored under this key answers `other`.
    fn answers(&self, other: &Key) -> bool {
        let axes = self.parent & BOTH_SIGN_BITS_MASK;
        self.known_space == other.known_space
            && self.definite == other.definite
            && self.nest == other.nest
            && self.parent & X_AXIS_VALUE_MASK & NON_SIGN_BITS_MASK
                == other.parent & X_AXIS_VALUE_MASK & NON_SIGN_BITS_MASK
            && (axes == BOTH_SIGN_BITS_MASK || axes == other.parent & BOTH_SIGN_BITS_MASK)
    }
}

fn mode(input: &LayoutInput) -> u8 {
    let collapsible = input.vertical_margins_are_collapsible;
    matches!(input.sizing_mode, SizingMode::InherentSize) as u8
        | (collapsible.start as u8) << 1
        | (collapsible.end as u8) << 2
}

/// The items in a node that read the width of the box they are in
/// (`View::widths_in`), in one byte of the node.
#[derive(Clone, Copy)]
pub(super) struct Widths(NonZeroU8);

impl Widths {
    pub(super) fn new(own: bool, under: u8) -> Self {
        Self(NonZeroU8::MIN | u8::from(own) << 1 | under << 2)
    }

    /// Whether the node has such items itself.
    pub(super) fn own(self) -> bool {
        self.0.get() & 2 != 0
    }

    /// How many boxes that have are inside each other in it, up to a limit.
    pub(super) fn under(self) -> u8 {
        self.0.get() >> 2
    }
}

/// A node's cached layouts.
pub(crate) struct LayoutCache {
    /// The node's last full layout, which its node keeps, stands: what it
    /// was given and gave back answers the same input again.
    laid_out: bool,
    measures: Vec<(Key, Size<f32>)>,
    /// Which measuring answers were used since stored: a bit each.
    used: Cell<u16>,
    next: u8,
    mode: u8,
    /// The nest the last full layout was keyed by.
    nest: u8,
    /// `View::widths_in` the node (`layout_tree.rs`), once asked: that only
    /// changes with its cache cleared.
    pub(super) widths_in: Cell<Option<Widths>>,
    /// The images in the node (`View::images_in`), once asked, likewise.
    pub(super) images: Cell<Option<Images>>,
}

impl LayoutCache {
    pub(crate) const fn new() -> Self {
        LayoutCache {
            laid_out: false,
            measures: Vec::new(),
            used: Cell::new(0),
            next: 0,
            mode: 0,
            nest: 0,
            widths_in: Cell::new(None),
            images: Cell::new(None),
        }
    }

    /// The answer cached for `input`, if any. `last` is the node's last
    /// full layout, its input keyed as `input` is: the output stored with
    /// the last [`LayoutCache::store`] of a full layout, which the cache
    /// does not keep itself.
    pub(crate) fn get(
        &self,
        input: &LayoutInput,
        nest: u8,
        last: Option<(&LayoutInput, &LayoutOutput)>,
    ) -> Option<LayoutOutput> {
        if self.mode != mode(input) {
            return None;
        }
        let key = Key::of(input, nest);
        match input.run_mode {
            RunMode::PerformLayout => last
                .filter(|(given, _)| self.laid_out && Key::of(given, self.nest) == key)
                .map(|(_, output)| output.clone()),
            RunMode::ComputeSize => {
                let index = self.measures.iter().position(|(k, _)| k.answers(&key))?;
                self.used.set(self.used.get() | 1 << index);
                Some(LayoutOutput::from_outer_size(self.measures[index].1))
            }
            RunMode::PerformHiddenLayout => None,
        }
    }

    /// Caches `output` as the answer to `input`. Of a full layout only the
    /// fact is kept: the caller keeps the input and output, and passes
    /// them to [`LayoutCache::get`].
    pub(crate) fn store(&mut self, input: &LayoutInput, nest: u8, output: LayoutOutput) {
        if input.run_mode == RunMode::PerformHiddenLayout {
            return;
        }
        let mode = mode(input);
        if self.mode != mode {
            self.clear();
            self.mode = mode;
        }
        if input.run_mode == RunMode::PerformLayout {
            self.laid_out = true;
            self.nest = nest;
            return;
        }
        let key = Key::of(input, nest);
        if output.margins_can_collapse_through
            || output.top_margin != CollapsibleMarginSet::ZERO
            || output.bottom_margin != CollapsibleMarginSet::ZERO
        {
            return;
        }
        let used = self.used.get_mut();
        if let Some(index) = self.measures.iter().position(|(k, _)| *k == key) {
            self.measures[index].1 = output.size;
            *used |= 1 << index;
            return;
        }
        if self.measures.len() < CACHE_SIZE {
            *used |= 1 << self.measures.len();
            self.measures.push((key, output.size));
            return;
        }
        while *used & (1 << self.next) != 0 {
            *used &= !(1 << self.next);
            self.next = (self.next + 1) % CACHE_SIZE as u8;
        }
        let index = self.next as usize;
        self.measures[index] = (key, output.size);
        *used |= 1 << index;
        self.next = (self.next + 1) % CACHE_SIZE as u8;
    }

    pub(crate) fn clear(&mut self) {
        self.laid_out = false;
        self.widths_in.set(None);
        self.images.set(None);
        self.clear_measures();
    }

    pub(crate) fn clear_measures(&mut self) {
        // Its room is kept: a node cleared is mostly laid out again.
        self.measures.clear();
        *self.used.get_mut() = 0;
        self.next = 0;
    }

    pub(crate) fn is_empty(&self) -> bool {
        !self.laid_out && self.measures.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use taffy::Line;

    use super::*;

    fn input(width: f32) -> LayoutInput {
        LayoutInput {
            run_mode: RunMode::ComputeSize,
            sizing_mode: SizingMode::InherentSize,
            axis: RequestedAxis::Both,
            known_dimensions: Size {
                width: Some(width),
                height: None,
            },
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: Size::NONE,
            available_space: Size {
                width: AvailableSpace::MaxContent,
                height: AvailableSpace::MaxContent,
            },
            vertical_margins_are_collapsible: Line::FALSE,
        }
    }

    fn output(width: f32) -> LayoutOutput {
        LayoutOutput::from_outer_size(Size {
            width,
            height: width,
        })
    }

    /// Answers as Taffy's own cache does, store for store.
    #[test]
    fn answers_as_taffy() {
        let mut ours = LayoutCache::new();
        let mut theirs = taffy::Cache::new();
        let widths = [
            0., 1., 2., 3., 1., 4., 5., 6., 7., 8., 9., 2., 10., 1., 11., 12., 3.,
        ];
        for (i, &w) in widths.iter().enumerate() {
            ours.store(&input(w), 0, output(w));
            theirs.store(&input(w), output(w));
            for probe in 0..14 {
                let probe = input(probe as f32);
                if i % 3 == 0 {
                    assert_eq!(ours.get(&probe, 0, None), theirs.get(&probe));
                }
            }
        }
        let mut layout = input(3.);
        layout.run_mode = RunMode::PerformLayout;
        ours.store(&layout, 0, output(3.));
        theirs.store(&layout, output(3.));
        // The node keeps the full layout's input and output.
        let last = (layout, output(3.));
        let kept = Some((&last.0, &last.1));
        assert_eq!(ours.get(&layout, 0, kept), theirs.get(&layout));
        assert!(ours.get(&layout, 0, kept).is_some());
        let mut other = layout;
        other.known_dimensions.width = Some(4.);
        assert_eq!(ours.get(&other, 0, kept), theirs.get(&other));
        layout.sizing_mode = SizingMode::ContentSize;
        assert_eq!(ours.get(&layout, 0, kept), theirs.get(&layout));
        ours.clear();
        theirs.clear();
        assert!(ours.is_empty() && theirs.is_empty());
    }
}
