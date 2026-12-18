//! What a [`Sankey`](super::Sankey) draws, apart from its look: its
//! nodes' rectangles and its ribbons' outlines (the pose `motion.update`
//! moves), and its moves from one pose to the next, as `Pie`'s `Update`
//! moves its poses: a change while one runs moves on from where the marks
//! are drawn.

use std::sync::Arc as Shared;

use nsh_core::prelude::*;

use super::{
    LinkKey,
    layout::{Graph, Ribbon},
    link_keys, node_rect,
};

/// Where a node's label goes (`gpui-component`'s placement,
/// `chart/sankey_chart.rs:666-689`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Side {
    /// Left of a node in the first column, at its middle.
    Before,
    /// Right of a node in the last column, at its middle.
    After,
    /// Centered above a node between them.
    Above,
}

impl Side {
    /// The point a label on this side of `rect` hangs from.
    pub(super) fn anchor(self, rect: Bounds<Points>) -> (f32, f32) {
        let (x0, y0) = (rect.origin.x.0, rect.origin.y.0);
        let (w, h) = (rect.size.width.0, rect.size.height.0);
        match self {
            Side::Before => (x0, y0 + h / 2.0),
            Side::After => (x0 + w, y0 + h / 2.0),
            Side::Above => (x0 + w / 2.0, y0),
        }
    }
}

/// A node as drawn: its rectangle, and the side its label goes on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct NodePose {
    pub(super) rect: Bounds<Points>,
    pub(super) side: Side,
}

/// What a sankey draws: its nodes by row and its ribbons by link key, the
/// thinnest a ribbon draws (`minLinkWidth`) with them.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Pose {
    nodes: Shared<[NodePose]>,
    /// Sorted by key: each ribbon's canvas looks its own up on each
    /// drawing, and each move looks every ribbon up in the pose before, so
    /// a scan per lookup would be quadratic in the links. The order the
    /// ribbons draw in is the links' (`link_keys`), not this one.
    ribbons: Shared<[(LinkKey, Ribbon)]>,
    min: f32,
}

impl Pose {
    /// What `graph` draws, its ribbons at least `min` thick.
    pub(super) fn of(graph: &Graph, min: f32) -> Self {
        let last = graph.layer_count().saturating_sub(1);
        let nodes = graph.nodes.iter().map(|n| NodePose {
            rect: node_rect(n),
            side: match n.layer {
                0 => Side::Before,
                l if l == last => Side::After,
                _ => Side::Above,
            },
        });
        let mut ribbons: Vec<(LinkKey, Ribbon)> = link_keys(graph)
            .into_iter()
            .map(|(key, i)| (key, Ribbon::of(graph, &graph.links[i], min)))
            .collect();
        // The keys are distinct.
        ribbons.sort_unstable_by_key(|(key, _)| *key);
        Pose {
            nodes: nodes.collect(),
            ribbons: ribbons.into(),
            min,
        }
    }

    /// Node `i`.
    pub(super) fn node(&self, i: usize) -> Option<NodePose> {
        self.nodes.get(i).copied()
    }

    /// Link `key`'s ribbon.
    pub(super) fn ribbon(&self, key: LinkKey) -> Option<Ribbon> {
        let at = self.ribbons.binary_search_by_key(&key, |(k, _)| *k).ok()?;
        Some(self.ribbons[at].1)
    }

    /// Where node `i` moves from when this pose moves to one where it is
    /// `to`: where it is here, or for a node new to it, `to` with no
    /// height at its middle (it grows from there).
    pub(super) fn node_from(&self, i: usize, to: Bounds<Points>) -> Bounds<Points> {
        match self.node(i) {
            Some(n) => n.rect,
            None => Bounds::new(
                point(to.origin.x, to.origin.y + to.size.height / 2.0),
                size(to.size.width, px(0.0)),
            ),
        }
    }

    /// Where link `key`'s ribbon moves from when this pose moves to one
    /// where it is `to`: where it is here, or for a link new to it, `to`
    /// at its least width.
    pub(super) fn ribbon_from(&self, key: LinkKey, to: &Ribbon, min: f32) -> Ribbon {
        self.ribbon(key).unwrap_or_else(|| to.thin(min))
    }

    /// What is drawn `t` of the way from this pose to `to`: `to`'s nodes
    /// and ribbons, each that far from where it moves from.
    pub(super) fn lerp(&self, to: &Pose, t: f32) -> Pose {
        let at = |a: f32, b: f32| a + (b - a) * t;
        let nodes = to.nodes.iter().enumerate().map(|(i, n)| {
            let (a, b) = (self.node_from(i, n.rect), n.rect);
            NodePose {
                rect: Bounds::new(
                    point(
                        px(at(a.origin.x.0, b.origin.x.0)),
                        px(at(a.origin.y.0, b.origin.y.0)),
                    ),
                    size(
                        px(at(a.size.width.0, b.size.width.0)),
                        px(at(a.size.height.0, b.size.height.0)),
                    ),
                ),
                side: n.side,
            }
        });
        // In `to`'s order, so sorted by key as well.
        let ribbons = to.ribbons.iter().map(|(key, b)| {
            let a = self.ribbon_from(*key, b, to.min);
            let r = Ribbon {
                sx: at(a.sx, b.sx),
                s_top: at(a.s_top, b.s_top),
                s_bottom: at(a.s_bottom, b.s_bottom),
                tx: at(a.tx, b.tx),
                t_top: at(a.t_top, b.t_top),
                t_bottom: at(a.t_bottom, b.t_bottom),
            };
            (*key, r)
        });
        Pose {
            nodes: nodes.collect(),
            ribbons: ribbons.collect(),
            min: to.min,
        }
    }

    /// The thinnest its ribbons draw.
    pub(super) fn min(&self) -> f32 {
        self.min
    }
}

/// A sankey's moves to new flows (`motion.update`, d3's transitions of a
/// sankey's attributes), as [`Moves`](crate::plot::moves::Moves) moves
/// any pose: every number it draws is linear in the pose's, so each moves
/// on the animator from its old value to its new one.
pub(super) type Moves = crate::plot::moves::Moves<Pose>;

impl crate::plot::pie::Pose for Pose {
    fn lerp(&self, to: &Self, t: f32) -> Self {
        Pose::lerp(self, to, t)
    }
}
