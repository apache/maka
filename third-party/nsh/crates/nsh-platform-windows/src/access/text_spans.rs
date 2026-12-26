//! Drawn text's inline links as logical accessibility spans, mirroring
//! `nsh_platform_apple::text_access` and `nsh_platform_macos::access::text_spans`.
//!
//! Unlabelled plain body text with pressable inline links becomes a container
//! whose children interleave plain stretches, links, and inline attachment
//! views in document order. Headings, app-labelled text, and text with hints or
//! descriptions keep their own control type and name and expose only their
//! links. Pressable text views and grouping roles stay single elements.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    rc::Rc,
    sync::Arc,
};

use nsh_core::{AccessibilityRole as Role, AttributedText, EventKind, NodeId, ViewKind};

use super::Part;
use crate::view::{NshView, ViewState};

/// Logical identity of a span within a text view, surviving relayout and
/// streamed text updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct SpanId {
    /// The pressable link's core node, or `None` for a plain text stretch.
    pub(crate) node: Option<NodeId>,
    /// Occurrence index of `node` in document order within the text view.
    pub(crate) ordinal: u32,
}

/// One exposed span of a text view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SpanPart {
    /// Its logical identity inside the owning text view.
    pub(crate) id: SpanId,
    /// Its UTF-16 range in the attributed text.
    pub(crate) range: Range<u32>,
    /// Its spoken label with attachments, padding glue, and hidden runs stripped.
    pub(crate) label: String,
}

/// Cached split of an [`AttributedText`] for UI Automation getters.
#[derive(Debug)]
pub(crate) struct Snapshot {
    text: Arc<AttributedText>,
    separate_text: bool,
    pub(crate) parts: Vec<SpanPart>,
}

/// Whether `text` contains at least one inline link that takes presses.
pub(crate) fn has_pressable_links(text: &AttributedText) -> bool {
    text.links
        .iter()
        .any(|link| link.events.contains(EventKind::Press))
}

/// Disjoint stretches of `text` in document order, each tagged with the
/// innermost pressable link covering it (matching pointer hit-testing), or
/// `None` for plain text. Shown attachments (positive width) end plain
/// stretches and are omitted so their own views stay elements between them.
pub(crate) fn stretches(text: &AttributedText) -> Vec<(Range<u32>, Option<NodeId>)> {
    let length = text.text.encode_utf16().count() as u32;
    let mut edges = BTreeMap::<u32, Vec<(usize, bool)>>::new();
    edges.entry(0).or_default();
    edges.entry(length).or_default();
    for (index, link) in text.links.iter().enumerate() {
        if link.events.contains(EventKind::Press) && link.start < link.end && link.end <= length {
            edges.entry(link.start).or_default().push((index, true));
            edges.entry(link.end).or_default().push((index, false));
        }
    }
    let attachments: BTreeSet<_> = text
        .attachments
        .iter()
        .filter(|attachment| attachment.width.0 > 0.0)
        .map(|attachment| attachment.index)
        .collect();
    for &at in &attachments {
        edges.entry(at).or_default();
        edges.entry((at + 1).min(length)).or_default();
    }
    let mut active = BTreeSet::new();
    let mut output: Vec<(Range<u32>, Option<NodeId>)> = Vec::new();
    let mut edges = edges.into_iter().peekable();
    while let Some((start, changes)) = edges.next() {
        for (index, added) in changes {
            let link = &text.links[index];
            let priority = (link.end - link.start, index);
            if added {
                active.insert(priority);
            } else {
                active.remove(&priority);
            }
        }
        let Some(&(end, _)) = edges.peek() else {
            break;
        };
        if attachments.contains(&start) && end == start + 1 {
            continue;
        }
        let node = active.first().map(|(_, index)| text.links[*index].node);
        if let Some((range, last)) = output.last_mut()
            && *last == node
            && (range.end == start || node.is_some())
        {
            range.end = end;
        } else {
            output.push((start..end, node));
        }
    }
    output
}

/// Exposed spans of `text`, skipping silent pieces and (for plain stretches)
/// whitespace-only pieces between links and inline views.
pub(crate) fn build_parts(text: &AttributedText, separate: bool) -> Vec<SpanPart> {
    let mut ordinals = BTreeMap::<Option<NodeId>, u32>::new();
    stretches(text)
        .into_iter()
        .filter_map(|(range, node)| {
            if node.is_none() && !separate {
                return None;
            }
            let label = text.text_without_attachments(range.clone());
            let silent = if node.is_some() {
                label.is_empty()
            } else {
                label.trim().is_empty()
            };
            if silent {
                return None;
            }
            let ordinal = ordinals.entry(node).or_default();
            let id = SpanId {
                node,
                ordinal: *ordinal,
            };
            *ordinal += 1;
            Some(SpanPart { id, range, label })
        })
        .collect()
}

/// Whether `s` is unlabelled plain body text whose inline links and plain
/// stretches are exposed as separate siblings under a nameless `Group`.
///
/// Does not call [`super::part`] so `part` can consult it without recursing.
pub(crate) fn separate_text(s: &ViewState) -> bool {
    let a = &s.props.accessibility;
    s.kind == ViewKind::Text
        && a.role == Role::None
        && a.label.is_none()
        && a.value.is_none()
        && a.hint.is_none()
        && a.description.is_none()
        && a.accessible.is_none()
        && a.actions.is_empty()
        && !super::is_pressable(s.events)
        && s.props.window_control.is_none()
        && s.text
            .as_ref()
            .is_some_and(|text| has_pressable_links(&text.text))
}

/// Whether `s` exposes inline link (and optionally plain-text) child spans.
pub(crate) fn has_spans(s: &ViewState) -> bool {
    s.kind == ViewKind::Text
        && !super::is_pressable(s.events)
        && s.props.window_control.is_none()
        && !s
            .props
            .accessibility
            .actions
            .iter()
            .any(|action| &*action.name == "activate")
        && matches!(super::part(s), Part::Element(c) if !super::groups(s, c))
        && s.text
            .as_ref()
            .is_some_and(|text| has_pressable_links(&text.text))
}

/// Lazily builds and caches the span snapshot for `view`.
pub(crate) fn snapshot(view: &NshView) -> Option<Rc<Snapshot>> {
    let (text, separate) = {
        let s = view.try_state()?;
        if !has_spans(&s) {
            return None;
        }
        let text = s.text.as_ref()?.text.clone();
        let separate = separate_text(&s);
        if let Some(cached) = s.access.text_spans.as_ref()
            && Arc::ptr_eq(&cached.text, &text)
            && cached.separate_text == separate
        {
            return Some(cached.clone());
        }
        (text, separate)
    };
    let parts = build_parts(&text, separate);
    if parts.is_empty() {
        return None;
    }
    let snap = Rc::new(Snapshot {
        text,
        separate_text: separate,
        parts,
    });
    if let Some(mut s) = view.try_state_mut()
        && s.text
            .as_ref()
            .is_some_and(|drawn| Arc::ptr_eq(&drawn.text, &snap.text))
        && separate_text(&s) == snap.separate_text
    {
        s.access.text_spans = Some(snap.clone());
    }
    Some(snap)
}

/// Resolves the logical span `id` within `view`'s current text.
pub(crate) fn resolve(view: &NshView, id: SpanId) -> Option<SpanPart> {
    let snap = snapshot(view)?;
    snap.parts.iter().find(|part| part.id == id).cloned()
}

/// The exposed span covering UTF-16 `offset` in `view`'s current text.
pub(crate) fn span_at(view: &NshView, offset: u32) -> Option<SpanPart> {
    let snap = snapshot(view)?;
    snap.parts
        .iter()
        .find(|part| part.range.start <= offset && offset < part.range.end)
        .cloned()
}

/// Interleaves text `parts` and `inline` views by document UTF-16 offset.
/// On a tie, the inline view comes first because its caret may sit at the
/// start of the following text part.
pub(crate) fn reading_order<T>(parts: Vec<(u32, T)>, inline: Vec<(u32, T)>) -> Vec<T> {
    let mut all: Vec<(u32, bool, T)> = inline
        .into_iter()
        .map(|(at, item)| (at, false, item))
        .chain(parts.into_iter().map(|(at, item)| (at, true, item)))
        .collect();
    all.sort_by_key(|(at, is_part, _)| (*at, *is_part));
    all.into_iter().map(|(.., item)| item).collect()
}

/// Estimates the UTF-16 offset of an inline view `descendant` inside `parent`
/// from the origin of its direct child frame inside `parent`.
pub(crate) fn inline_offset(parent: &NshView, descendant: &NshView) -> u32 {
    let mut child = descendant.clone();
    while let Some(above) = child.parent_view() {
        if &above == parent {
            break;
        }
        child = above;
    }
    let Some(frame) = child.try_state().map(|s| s.frame) else {
        return u32::MAX;
    };
    let cy = frame.origin.y.0 + frame.size.height.0 * 0.5;
    parent
        .try_state()
        .and_then(|s| crate::text::caret_at(&s, frame.origin.x.0, cy))
        .unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use nsh_core::{EventMask, ResolvedTextStyle, TextLink, geometry::px};

    use super::*;

    fn link(start: u32, end: u32, node: NodeId, press: bool) -> TextLink {
        let mut events = EventMask::default();
        if press {
            events.set(EventKind::Press, true);
        } else {
            events.set(EventKind::MouseEnter, true);
        }
        TextLink {
            start,
            end,
            node,
            events,
            focus_stop: press,
        }
    }

    fn text_with(s: &str, links: Vec<TextLink>) -> AttributedText {
        let mut text = AttributedText::default();
        text.push(s, ResolvedTextStyle::default());
        text.links = links;
        text
    }

    #[test]
    fn nested_links_split_with_innermost_priority_and_distinct_ordinals() {
        // "Read [outer [inner] end] now"
        let s = "Read outer inner end now";
        let text = text_with(
            s,
            vec![
                link(5, 20, 10, true),
                link(11, 16, 20, true),
                // Hover-only link stays plain text for screen readers.
                link(21, 24, 30, false),
            ],
        );
        let parts = build_parts(&text, true);
        let got: Vec<_> = parts
            .iter()
            .map(|p| (p.id, p.range.clone(), p.label.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    SpanId {
                        node: None,
                        ordinal: 0
                    },
                    0..5,
                    "Read "
                ),
                (
                    SpanId {
                        node: Some(10),
                        ordinal: 0
                    },
                    5..11,
                    "outer "
                ),
                (
                    SpanId {
                        node: Some(20),
                        ordinal: 0
                    },
                    11..16,
                    "inner"
                ),
                (
                    SpanId {
                        node: Some(10),
                        ordinal: 1
                    },
                    16..20,
                    " end"
                ),
                (
                    SpanId {
                        node: None,
                        ordinal: 1
                    },
                    20..24,
                    " now"
                ),
            ]
        );
    }

    #[test]
    fn hidden_runs_and_padding_glue_are_stripped() {
        let style = ResolvedTextStyle::default();
        let hidden = ResolvedTextStyle {
            hidden: true,
            ..style
        };
        let pad = nsh_core::Size {
            width: px(4.0),
            height: px(0.0),
        };
        let mut text = AttributedText::default();
        text.push("a ", style);
        text.push("secret", hidden);
        text.push_attachment(pad, style);
        text.push("\u{2060}link\u{2060}", style);
        text.push_attachment(pad, style);
        text.push(" b", style);
        let end = text.len_utf16();
        text.links.push(link(8, end - 2, 7, true));

        let parts = build_parts(&text, true);
        let labels: Vec<_> = parts
            .iter()
            .map(|p| (p.id.node, p.label.as_str()))
            .collect();
        assert_eq!(labels, vec![(None, "a "), (Some(7), "link"), (None, " b")]);

        // Only links are emitted when `separate` is false.
        let links_only = build_parts(&text, false);
        assert_eq!(links_only.len(), 1);
        assert_eq!(links_only[0].id.node, Some(7));
        assert_eq!(links_only[0].label, "link");
    }

    #[test]
    fn shown_attachments_split_plain_text_but_keep_wrapping_links_whole() {
        let style = ResolvedTextStyle::default();
        let badge = nsh_core::Size {
            width: px(16.0),
            height: px(16.0),
        };
        let zero = nsh_core::Size {
            width: px(0.0),
            height: px(0.0),
        };
        let mut text = AttributedText::default();
        text.push("A ", style);
        let a_att = text.len_utf16();
        text.push_attachment(badge, style);
        text.push(" ", style);
        let link_start = text.len_utf16();
        text.push("Go ", style);
        text.push_attachment(badge, style);
        text.push(" now", style);
        let link_end = text.len_utf16();
        text.push_attachment(zero, style);
        text.push(" Z", style);
        text.links.push(link(link_start, link_end, 42, true));

        let parts = build_parts(&text, true);
        assert_eq!(parts[0].range, 0..a_att);
        assert_eq!(parts[0].label, "A ");
        // Whitespace-only plain stretch between the badge and link is skipped.
        assert_eq!(parts[1].id.node, Some(42));
        assert_eq!(parts[1].range, link_start..link_end);
        assert_eq!(parts[1].label, "Go  now");
        // Zero-width attachment does not split the trailing plain stretch.
        assert_eq!(parts[2].id.node, None);
        assert_eq!(parts[2].label, " Z");
    }

    #[test]
    fn utf16_surrogate_pairs_keep_link_boundaries_exact() {
        let s = "😀 hi ok";
        // "😀" is 2 UTF-16 code units, " " is 1, "hi" is 2 (3..5), " ok" is 3.
        let text = text_with(s, vec![link(3, 5, 9, true)]);
        let parts = build_parts(&text, true);
        let got: Vec<_> = parts
            .iter()
            .map(|p| (p.id.node, p.range.clone(), p.label.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                (None, 0..3, "😀 "),
                (Some(9), 3..5, "hi"),
                (None, 5..8, " ok")
            ]
        );
    }

    #[test]
    fn reading_order_places_inline_views_before_parts_on_tie() {
        let ordered = reading_order(vec![(0, "p0"), (5, "p5"), (12, "p12")], vec![(5, "v5")]);
        assert_eq!(ordered, vec!["p0", "v5", "p5", "p12"]);
    }
}
