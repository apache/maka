//! A scroll view the user jumped to an edge of its content (Home, End, a
//! scrollbar flung to an end) stays there while what it shows is made.
//!
//! Far from the viewport a long document's texts are estimated, not
//! typeset (`cull.rs`): the platform lands Home and End where the
//! estimated extent puts the edge, and the blocks made there are measured
//! for real, which moves the edge. Without a pin the view is left where
//! the estimate put it: rows short of the end (or past the start), and
//! another round of made views each time the user presses again. Pinned,
//! each layout that changes the extent scrolls the view back to its edge
//! in the same batch, and culling makes the views of the edge in the
//! round that follows, before the batch goes out.
//!
//! The pin lasts while the edge settles: it is released by the first
//! commit after its last correction that finds the edge in place, by any
//! move of the user's, and by a scroll the core sends the view (an app's
//! `scrollTo`). It does not make a plain scroll view follow content that
//! keeps growing once it settled. Only plain vertical scroll views pin:
//! lists target their own end (`Core::key_scrolled`, `PinTarget::End`).

use super::*;

/// The edge a scroll view is pinned to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Edge {
    Start,
    End,
}

/// A scroll view's pin: its edge, and the batch that last scrolled it
/// back there (or pinned it).
#[derive(Clone, Copy, Debug)]
pub(super) struct EdgePin {
    edge: Edge,
    moved: u64,
    /// Requested by a key before the host moves. Its rows must already be
    /// visible to culling, including while older host reports are in flight.
    target: Option<f32>,
}

/// How near an edge a report must land to count as reaching it.
const AT_EDGE: f32 = 1.0;

impl ScrollState {
    pub(super) fn edge_offset(&self) -> (f32, f32) {
        (self.offset.0, self.key_target().unwrap_or(self.offset.1))
    }

    pub(super) fn key_target(&self) -> Option<f32> {
        self.edge.and_then(|p| p.target)
    }
}

impl<M: TextEngine> Core<M> {
    /// A desktop view asks to move to an edge before moving its native
    /// offset. Cull at a distant destination now: the command that exposes
    /// it will follow its rows in the same batch.
    pub(super) fn key_edge(&mut self, view: Key, movement: crate::scroll::KeyMove) -> bool {
        use crate::scroll::KeyMove;
        let edge = match movement {
            KeyMove::Start => Edge::Start,
            KeyMove::End => Edge::End,
            _ => return false,
        };
        let node = &self.nodes[view as usize];
        let Some(scroll) = node.scroll.as_ref() else {
            return false;
        };
        if scroll.horizontal || scroll.behavior.zooms() {
            return false;
        }
        let Some((min, max)) = parent_viewport::scroll_bounds(node) else {
            return false;
        };
        let to = match edge {
            Edge::Start => min,
            Edge::End => max,
        };
        let far = (to - scroll.edge_offset().1).abs()
            > crate::scroll::KEY_JUMP_PAGES * node.frame.size.height.0;
        let animated = !far && !self.components.environment.reduce_motion;
        if scroll
            .edge
            .is_some_and(|p| p.edge == edge && p.target.is_some())
        {
            return true;
        }
        let absolute = Command::ScrollTo {
            x: Points::ZERO,
            y: Points(to),
            animated,
        };
        // A parent-mode list scrolls this same view. A later key takes
        // over from its earlier command or its still-refining target.
        for i in 0..scroll.dependents.len() {
            let child = self.nodes[view as usize]
                .scroll
                .as_ref()
                .expect("scroll")
                .dependents[i];
            let node = &mut self.nodes[child as usize];
            if let Some(list) = &mut node.list {
                list.unpin();
            }
            self.commands.retain(|(to, cmd)| {
                *to != node.id
                    || !matches!(
                        cmd,
                        Command::ScrollTo { .. }
                            | Command::ScrollToEnd { .. }
                            | Command::ScrollToIndex { .. }
                    )
            });
        }
        if let Some(list) = &self.nodes[view as usize].list {
            let command = if edge == Edge::End && !list.inverted {
                Command::ScrollToEnd { animated }
            } else {
                absolute
            };
            self.queue_list_key(view, command);
        } else {
            self.cancel_key_edge(view);
            if !animated {
                let scroll = self.nodes[view as usize].scroll.as_mut().expect("scroll");
                if !self.edge_pinned.contains(&view) {
                    self.edge_pinned.push(view);
                }
                scroll.edge = Some(EdgePin {
                    edge,
                    moved: self.batches,
                    target: Some(to),
                });
                scroll.step = (0.0, 0.0);
                self.cull_moved(view);
            }
            self.ask_outer(view, Some((to, animated)), 0.0);
            if let Some(asked) = self.nodes[view as usize]
                .scroll
                .as_mut()
                .and_then(|s| s.asked.as_mut())
            {
                asked.key = true;
            }
        }
        true
    }

    /// Scroll view `key` reported a new offset: a jump of more than a
    /// viewport by the user that lands on an edge pins it there, any other
    /// move of the user's releases the pin. Reports that predate the
    /// core's own scrolls ([`issue`](parent_viewport)) change nothing.
    pub(super) fn edge_reported(&mut self, key: Key, applied: u32) {
        let batch = self.batches;
        let node = &mut self.nodes[key as usize];
        let plain = node.kind == Kind::Scroll && node.list.is_none();
        let bounds = parent_viewport::scroll_bounds(node);
        let viewport = node.frame.size.height.0;
        let Some(scroll) = node.scroll.as_deref_mut() else {
            return;
        };
        if !plain || scroll.horizontal {
            return;
        }
        // A report from before the core's scrolls applied, or one of them
        // landing: not the user's move.
        if applied < scroll.issued || scroll.step.1 == 0.0 {
            return;
        }
        let Some((min, max)) = bounds else { return };
        let y = scroll.offset.1;
        if let Some(target) = scroll.key_target() {
            if (y - target).abs() > AT_EDGE {
                self.cancel_key_edge(key);
            }
            return;
        }
        if !scroll.dependents.is_empty() {
            return;
        }
        let jump = scroll.step.1.abs() > viewport;
        let edge = match () {
            _ if jump && max > min && y >= max - AT_EDGE => Some(Edge::End),
            _ if jump && y <= min + AT_EDGE => Some(Edge::Start),
            _ => None,
        };
        let pin = edge.map(|edge| EdgePin {
            edge,
            moved: batch,
            target: None,
        });
        let was = std::mem::replace(&mut scroll.edge, pin);
        if pin.is_some() && was.is_none() {
            self.edge_pinned.push(key);
        }
    }

    /// A later key or app scroll wins even when both arrived before commit.
    pub(super) fn cancel_key_edge(&mut self, key: Key) {
        let Some(s) = self.nodes[key as usize].scroll.as_mut() else {
            return;
        };
        if s.key_target().is_some() || s.asked.is_some_and(|a| a.key) {
            s.asked = None;
            s.edge = None;
            self.cull_moved(key);
            self.dependents_dirty(key);
        }
    }

    /// The core sends scroll view `key` a scroll of its own (an app's
    /// `scrollTo`): it goes where that puts it, not back to an edge.
    pub(super) fn edge_released(&mut self, key: Key) {
        if let Some(scroll) = self.nodes[key as usize].scroll.as_deref_mut() {
            scroll.edge = None;
        }
    }

    /// After a layout: each pinned scroll view whose edge moved scrolls
    /// back to it (sent with the batch, as resize anchors are), and culls
    /// at the new offset in the next round.
    pub(super) fn keep_edge_pins(&mut self) {
        let mut pinned = std::mem::take(&mut self.edge_pinned);
        pinned.retain(|&view| self.keep_edge_pin(view));
        // Pins made while this ran (none today) are kept too.
        pinned.append(&mut self.edge_pinned);
        self.edge_pinned = pinned;
    }

    /// Scrolls `view` back to its edge; whether it is still pinned.
    fn keep_edge_pin(&mut self, view: Key) -> bool {
        let Some(node) = self.nodes.get(view as usize) else {
            return false;
        };
        let bounds = parent_viewport::scroll_bounds(node);
        // A parent-viewport list can grow later in this commit when its
        // newly bound destination rows get their real heights.
        let waiting = node.scroll.as_ref().is_some_and(|s| {
            s.key_target().is_some()
                && s.dependents.iter().any(|&key| {
                    let child = &self.nodes[key as usize];
                    child.created
                        && child.list.as_ref().is_some_and(|l| !l.viewport_measured())
                        && !self.displays_none(key)
                })
        });
        let batch = self.batches;
        let Some(scroll) = self.nodes[view as usize].scroll.as_deref_mut() else {
            return false;
        };
        let Some(pin) = scroll.edge.as_mut() else {
            return false;
        };
        let Some((min, max)) = bounds.filter(|_| scroll.content.is_some()) else {
            return true;
        };
        let to = match pin.edge {
            Edge::Start => min,
            Edge::End => max,
        };
        let by = to - pin.target.unwrap_or(scroll.offset.1);
        if by.abs() < 0.01 {
            // Settled: in place through a whole later commit.
            if batch > pin.moved
                && !waiting
                && (pin.target.is_none() || (scroll.offset.1 - to).abs() <= AT_EDGE)
            {
                scroll.edge = None;
                return false;
            }
        } else {
            pin.moved = batch;
            // Reports of the platform follow; what culling makes next
            // should not wait for them.
            if pin.target.is_some() {
                pin.target = Some(to);
                self.ask_outer(view, Some((to, false)), 0.0);
            } else {
                scroll.offset.1 = to;
                self.ask_outer(view, None, by);
            }
            self.cull_moved(view);
        }
        true
    }
}
