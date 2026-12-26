//! The full text of a text that is cut, shown while the pointer rests on
//! it: what AppKit calls an expansion tooltip (`allowsExpansionToolTips`),
//! UIKit's labels `showsExpansionTextWhenTruncated`. The app says nothing
//! and works nothing out: a text whose line limit leaves some of it out
//! behind an ellipsis shows all of it, one that fits shows nothing.
//!
//! A text that can be cut (`numberOfLines`, `truncate`, `line-clamp-*`,
//! without `textOverflow: "clip"`) hears the pointer coming and going
//! ([`watch::CUT`]): one bit of its mounted events, nothing per layout. Only
//! when the pointer comes to it is it measured without its limit
//! ([`Core::is_cut`]), and only when that says it is cut are the hint and its
//! bubble made, inside the text, as the core makes the overlay of an
//! element's `tooltip`. The hint's machinery (`overlay.rs`) does the rest: the
//! delay, the grace period, a press, the text leaving the view. They are
//! released when the pointer leaves.
//!
//! What the app says itself goes first: a text with a hint of its own, or in
//! an element with one (a `tooltip`, a link's URL), shows that hint only.
//! A terminal shows none (its hints take a framed box of rows), nor do
//! touch screens, which have no pointer to rest.

use std::sync::Arc;

use super::{Core, Key, LeafContext, NO_KEY, overlay::watch};
use crate::{
    AttributedText, EllipsizeMode, NodeId, Prop, Tag, TextEngine,
    geometry::px,
    ops::{Op, OverlayProp},
    overlay::{Align, HINT_DELAY, Placement},
    platform::Idiom,
    props::PointerEvents,
};

/// The bubble's look, as a link's hint (`nsh-base`'s `link_hint`): the
/// theme's popover, in the small interface size. The text's own style (a
/// bold heading, a struck out row) is not the bubble's.
const BUBBLE: &str = "max-w-[480px] px-2 py-1.5 border rounded-md shadow-md";
const LABEL: &str = "text-xs font-normal not-italic no-underline text-start tracking-normal \
     normal-case whitespace-normal line-clamp-20";

/// The colors of the app's theme, or plain ones where no UI set reads one.
const THEMED: [&str; 2] = ["bg-popover border-border", "text-popover-foreground"];
const PLAIN: [&str; 2] = [
    "bg-white border-neutral-200 dark:bg-neutral-900 dark:border-neutral-700",
    "text-neutral-900 dark:text-neutral-100",
];

/// The cut text the pointer is on, with the nodes made to show all of it.
#[derive(Debug, Clone)]
pub(super) struct CutText {
    /// The text block.
    text: NodeId,
    /// The hint overlay, a child of the block.
    overlay: NodeId,
    /// In the overlay: the bubble, its text and the characters.
    inside: [NodeId; 3],
    /// What the block showed then: another text is another one's full text.
    of: Arc<AttributedText>,
}

/// Whether `text` is cut with an ellipsis when it does not fit.
fn can_be_cut(text: &AttributedText) -> bool {
    text.max_lines > 0 && text.ellipsize != EllipsizeMode::Clip && !text.text.is_empty()
}

impl<M: TextEngine> Core<M> {
    /// Text block `key` was built again as `text`: it hears the pointer
    /// while it can be cut, on the desktops.
    pub(super) fn watch_cut(&mut self, key: Key, text: &AttributedText) {
        let environment = &self.components.environment;
        let on = can_be_cut(text)
            && environment.idiom != Idiom::Terminal
            && environment.idiom.desktop_on(environment.os);
        let node = &mut self.nodes[key as usize];
        if on == (node.overlay_watched & watch::CUT != 0) {
            return;
        }
        node.overlay_watched ^= watch::CUT;
        // One not made yet is made hearing it.
        if node.created {
            self.mark(key, super::dirty::EVENTS);
        }
    }

    /// The pointer came to node `key`: the hint with all of its text is
    /// made when it is a text that is cut and nothing else hints there.
    pub(super) fn show_cut_text(&mut self, key: Key) {
        if self.nodes[key as usize].overlay_watched & watch::CUT == 0 {
            return;
        }
        let id = self.nodes[key as usize].id;
        if self.has_cut_text(id) {
            return;
        }
        self.drop_cut_text();
        if self.hinted_around(key) || !self.is_cut(key) {
            return;
        }
        let Some(of) = self.shown_text(key) else {
            return;
        };
        self.overlay_state.cut_text = self.make_cut_text(id, of);
    }

    /// The pointer left node `id`: what was made for its text goes.
    pub(super) fn hide_cut_text(&mut self, id: NodeId) {
        if self.has_cut_text(id) {
            self.drop_cut_text();
        }
    }

    /// Before the overlays of a commit are worked out: the text the hint is
    /// of went, or shows something else now (the row under the pointer took
    /// another item).
    pub(super) fn sync_cut_text(&mut self) {
        let Some((id, of)) = self
            .overlay_state
            .cut_text
            .as_ref()
            .map(|c| (c.text, c.of.clone()))
        else {
            return;
        };
        let key = self.key(id).ok();
        // A change of this commit is read now: the texts are built after the
        // overlays, too late to take one away.
        if let Some(k) = key
            && self.nodes[k as usize].layout.is_some()
            && self.nodes[k as usize].dirty & super::dirty::TEXT_BUILD != 0
            && self.rebuild_text(k)
        {
            self.mark(k, super::dirty::TEXT_MOUNT);
        }
        let same = key.and_then(|k| self.shown_text(k)).is_some_and(|text| {
            Arc::ptr_eq(&text, &of) || (text.text == of.text && text.max_lines == of.max_lines)
        });
        if !same {
            self.drop_cut_text();
            // The commit has let go of released children already: the
            // block is built again without looking at this one's key.
            if let Some(k) = key {
                self.flush_detached_node(k);
            }
        }
    }

    /// Whether the hint made for a cut text is text block `id`'s.
    pub(super) fn has_cut_text(&self, id: NodeId) -> bool {
        self.overlay_state
            .cut_text
            .as_ref()
            .is_some_and(|c| c.text == id)
    }

    /// Whether overlay `id` is the hint of a cut text: it says what its
    /// text says already, so it names nothing for screen readers.
    pub(super) fn is_cut_text_overlay(&self, id: NodeId) -> bool {
        self.overlay_state
            .cut_text
            .as_ref()
            .is_some_and(|c| c.overlay == id)
    }

    /// Whether text block `key` has a hint of its own, or a view around it
    /// in the same overlay or root view has one listening to the pointer. A
    /// hint on a link inside the text is the link's: it shows over the link,
    /// the innermost, and the text's over the rest.
    fn hinted_around(&self, key: Key) -> bool {
        if !self.hints_of(key).is_empty() {
            return true;
        }
        let mut k = self.nodes[key as usize].parent;
        while k != NO_KEY {
            let node = &self.nodes[k as usize];
            if node.overlay_watched & watch::HINT != 0 {
                return true;
            }
            if node.is_overlay() {
                return false;
            }
            k = node.parent;
        }
        false
    }

    /// The text of block `key`.
    fn shown_text(&mut self, key: Key) -> Option<Arc<AttributedText>> {
        let layout = self.nodes[key as usize].layout?;
        match self.layout.get_node_context_mut(layout)? {
            LeafContext::Text(cx) => Some(cx.text.clone()),
            _ => None,
        }
    }

    /// Whether the final layout of text block `key` leaves some of its text
    /// out: without its line limit it is taller, or wider, than with it.
    fn is_cut(&mut self, key: Key) -> bool {
        // Half a point of slack, as `fitted`: rounding to device pixels.
        const SLACK: f32 = 0.5;
        let Some(layout) = self.nodes[key as usize].layout else {
            return false;
        };
        let Some(LeafContext::Text(cx)) = self.layout.get_node_context_mut(layout) else {
            return false;
        };
        // As it was laid out: shrunk to fit, or with the lines its box holds.
        let Some(laid) = &cx.laid_out else {
            return false;
        };
        let engine = &self.text_engine;
        let width = laid.content.size.width.0 + SLACK;
        let limited = engine.measure(
            &engine.prepare_with(&laid.text, &cx.alignments, &cx.options),
            Some(width.into()),
        );
        let all = AttributedText {
            max_lines: 0,
            ..(*laid.text).clone()
        };
        let full = engine.measure(
            &engine.prepare_with(&all, &cx.alignments, &cx.options),
            Some(width.into()),
        );
        // Newlines at the end leave nothing out but empty lines.
        let empty = laid.text.text.len() - laid.text.text.trim_end_matches('\n').len();
        let empty = empty as f32 * limited.height.0 / laid.text.max_lines.max(1) as f32;
        full.height.0 > limited.height.0 + empty + SLACK || full.width.0 > width + SLACK
    }

    /// Makes the hint in text block `id` showing all of `of`.
    fn make_cut_text(&mut self, id: NodeId, of: Arc<AttributedText>) -> Option<CutText> {
        // Inline views have no characters to show.
        let characters = of.text.replace(crate::ATTACHMENT_CHAR, "");
        let characters = characters.trim();
        if characters.is_empty() {
            return None;
        }
        let overlay = self.components.alloc();
        let inside = [(); 3].map(|()| self.components.alloc());
        let [bubble, label, raw] = inside;
        let gap = px(4.0);
        let hint = |prop| Op::SetProp {
            id: overlay,
            prop: Prop::Overlay(prop),
        };
        let into = |parent, child| Op::Insert {
            parent,
            child,
            before: None,
        };
        let ops = [
            Op::Create {
                id: overlay,
                tag: Tag::Overlay,
            },
            Op::SetProp {
                id: overlay,
                prop: Prop::PointerEvents(PointerEvents::None),
            },
            hint(OverlayProp::Hint(Some(HINT_DELAY))),
            hint(OverlayProp::Placement(Placement::Bottom)),
            hint(OverlayProp::Align(Align::Start)),
            hint(OverlayProp::Offset(gap)),
            hint(OverlayProp::Margin(gap)),
            Op::Create {
                id: bubble,
                tag: Tag::View,
            },
            Op::Create {
                id: label,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: raw,
                text: characters.to_owned(),
            },
            into(label, raw),
            into(bubble, label),
            into(overlay, bubble),
        ];
        let cut = CutText {
            text: id,
            overlay,
            inside,
            of,
        };
        for op in ops {
            if let Err(e) = self.apply_op(op) {
                log::error!(target: "nsh", "a cut text's hint is not made: {e:?}");
                self.release_cut_text(&cut);
                return None;
            }
        }
        let [bubble_colors, label_color] = match self.components.tokens.color("popover") {
            Some(_) => THEMED,
            None => PLAIN,
        };
        for (id, look, colors) in [(bubble, BUBBLE, bubble_colors), (label, LABEL, label_color)] {
            if let Ok(key) = self.key(id) {
                self.set_classes(key, Some(format!("{look} {colors}").into()), None);
            }
        }
        // Known before it is in the text: it names nothing there.
        self.overlay_state.cut_text = Some(cut.clone());
        if let Err(e) = self.insert(id, overlay, None) {
            log::error!(target: "nsh", "a cut text's hint is not made: {e:?}");
            self.release_cut_text(&cut);
            return None;
        }
        Some(cut)
    }

    fn drop_cut_text(&mut self) {
        if let Some(cut) = self.overlay_state.cut_text.take() {
            self.release_cut_text(&cut);
        }
    }

    /// Releases the nodes made for a cut text, the overlay last to go out
    /// of the text.
    fn release_cut_text(&mut self, cut: &CutText) {
        for id in std::iter::once(cut.overlay).chain(cut.inside) {
            let _ = self.release(id);
        }
    }
}
