//! The `TextView` component: a [`Document`] shown with the primitives.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
    sync::Arc,
};

use nsh_core::{
    ListContentStyle, ListSourceRows, ListViewport, ResizeMode,
    color::Hsla,
    desktop::MenuRole,
    element::{
        Arg, CallCx, ElementRef, InContext, Instance, JsHost, JsIn, JsOwned, JsValue, Owner,
        PropError, Reactive, Renderer, Ret, ScrollIntent, StyleRefinement, TsTypes, ViewableItems,
        desktop::{MenuItem, popup_menu_at},
    },
    geometry::{Edges, Length, Percentage},
    keymap::Modifiers,
    prelude::*,
};

use super::{
    Alert, Block, CodeBlock, ColumnAlign, CustomNode, Document, Image, ImageLength, Inline,
    ListItem, MarkdownExtension, MarkdownOptions, MarkdownPlugins, Parser, Table, TextViewMark,
    TextViewMarkPressEvent, TextViewMarksMatchEvent,
    markdown::{Projection, ProjectionKind},
    merge_styles,
    parse::{DocumentState, SourceOrigin},
    parts::{TextViewClasses, TextViewPart as Part, TextViewParts, TextViewStyles},
    search::TextViewRange,
    selection::{Reported, Source, TextSelectionFormat, TextSelectionOptions, selected},
};
use crate::{
    link_hint::{HintAt, link_hint},
    terminal::is_terminal,
    theme::theme,
};

/// The props of [`TextView`].
#[derive(Debug, Clone, Copy, PartialEq, Props)]
pub struct TextViewProps {
    /// The document as Markdown (CommonMark and GitHub's: tables, task
    /// lists, footnotes, alerts; formulas; HTML inside). A reply streamed
    /// by an AI model can be passed as it grows (with `options={{
    /// streaming: true }}`): only the blocks that changed are shown again.
    pub markdown: Prop<Option<SharedString>>,
    /// Stable identity of the original UTF-8 source for reading anchors.
    pub source_id: Prop<Option<SharedString>>,
    /// UTF-8 byte offset of this Markdown excerpt in that source.
    #[prop(default)]
    pub source_offset: Prop<u64>,
    /// Accessible labels and feedback supplied by the app.
    #[prop(default)]
    pub labels: Prop<TextViewLabels>,
    /// The document as HTML (simple markup as a reader shows it: no CSS or
    /// scripts), when `markdown` is not given.
    pub html: Prop<Option<SharedString>>,
    /// The document as blocks the app made, when neither `markdown` nor
    /// `html` is given.
    pub document: Prop<Option<Document>>,
    /// The Markdown syntax read beyond CommonMark and GitHub's.
    #[prop(default)]
    pub options: Prop<MarkdownOptions>,
    /// Syntax of the app's that becomes custom nodes, shown by
    /// `renderCustom` (mentions, charts, callouts, ...).
    #[prop(default)]
    pub extensions: Prop<Vec<MarkdownExtension>>,
    /// Clickable prose passage marks overlaid on the parsed document without
    /// altering Markdown source or `afterByte` anchors.
    #[prop(default)]
    pub marks: Prop<Vec<TextViewMark>>,
    /// Tailwind classes by part (`{ heading1: "text-2xl font-bold", code:
    /// "font-mono bg-muted" }`), after the part's own styles.
    #[prop(default)]
    pub classes: Prop<TextViewClasses>,
    /// Inline styles by part, over their classes.
    #[prop(default)]
    pub styles: Prop<TextViewStyles>,
    /// Padding and spacing of the native document rows, in points.
    /// Supplying a value replaces the complete content layout.
    pub content_style: Prop<Option<ListContentStyle>>,
    /// Whether blocks virtualize in parent-viewport mode (`ListViewport::Parent`).
    /// Defaults to `true` when `source_id` or `content_style` is set, and `false`
    /// otherwise (a regular flex-column layout that sizes naturally inside
    /// shrink-to-fit containers). Set `false` to keep intrinsic sizing while
    /// retaining `source_id` text anchors and `content_style` spacing.
    pub virtualized: Prop<Option<bool>>,
    /// Its mounted texts share one selection for copying (a long press,
    /// or a drag with a pointer), joined by a surrounding selectable View.
    #[prop(default)]
    pub selectable: Prop<bool>,
    /// Ranges of its plain text (`TextView.plainText`, in UTF-16 code
    /// units) to show as search matches: a background behind their glyphs
    /// (the `searchMatch` part, a translucent amber), their text and
    /// layout as they are. A find bar's results. Ranges in code blocks,
    /// formulas and images count but are not drawn; overlapping ranges
    /// keep what the ones before leave. They are the text's they were given
    /// with: once the text changes they show no more, until new ones are
    /// given.
    #[prop(default)]
    pub search_matches: Prop<Vec<TextViewRange>>,
    /// Optional document-version token for `searchMatches`. When updated alongside
    /// a new or appended document, matching highlights stay bound to the new
    /// document even when the numeric UTF-16 ranges are unchanged.
    #[prop(default)]
    pub search_matches_version: Prop<Option<SharedString>>,
    /// The match of `searchMatches` (its place, from 0) the find is on:
    /// drawn over its others (the `currentSearchMatch` part, a stronger
    /// amber). `revealRange` with its range brings it into view.
    pub current_search_match: Prop<Option<u32>>,
    /// What a press on a link does: `"report"` (the default) reports it
    /// (`onLinkPress`) and opens nothing; `"open"` also opens a link to
    /// another app or site outside the app (`openUrl` of `nsh/device`,
    /// under the app's `openUrl` capability; the embedding app may route
    /// it), while anchors in the document (`#…`) are only reported.
    #[prop(default)]
    pub links: Prop<TextViewLinks>,
    /// The items of the menu a right click opens on the desktops, in
    /// order. Built in: `{ id: "openLink" }` (does what a press on the link
    /// does) and `{ id: "copyLink" }` (copies its URL), shown over a link;
    /// `{ id: "copy" }`, the platform's Copy of the selection. Other ids are
    /// the app's, shown everywhere in the view. Every choice is reported
    /// (`onContextMenuSelect`). A `label` replaces a built-in item's own;
    /// `linkSchemes` restricts an item to links with one of those schemes,
    /// `"path"` matching paths.
    /// The default is the link's two items; `[]` leaves every right click
    /// to the platform. Whether the text outside links listens (an item
    /// that is not a link's) is read when the view is made.
    #[prop(default = default_context_menu())]
    pub context_menu: Prop<Vec<TextViewMenuItem>>,
    /// Whether code blocks show the scroll indicator of their horizontal
    /// scroll view (default true).
    #[prop(default = true)]
    pub code_block_scrollbar: Prop<bool>,
    /// Whether code blocks name their language where the view shows it:
    /// in a terminal, a label above the code (default true). Off where the
    /// app names the language itself, around the view (a header of its
    /// own over a view that shows only the code); the code is highlighted
    /// by its language either way.
    #[prop(default = true)]
    pub code_block_language_label: Prop<bool>,
    /// Give each built-in code block a shared element key for its action's zoom transition.
    #[prop(default)]
    pub code_block_zoom: Prop<bool>,
    /// Whether tables show the scroll indicator of their horizontal scroll
    /// view (default true).
    #[prop(default = true)]
    pub table_scrollbar: Prop<bool>,
    /// Shown inline at the end of the last block (a streaming reply's
    /// caret).
    pub streaming_caret: Prop<Option<Slot>>,
    /// Paced streaming reveal settings (buffer cadence + visual transition).
    #[prop(default)]
    pub stream_reveal: Prop<Option<super::stream::StreamReveal>>,
    /// Shows a custom node (an extension's or the document's): `node.name`
    /// tells which. Without it, a custom node shows its content.
    pub render_custom: Prop<Option<Renderer<CustomNode>>>,
    /// Shows a code block in place of the default (the code in a
    /// horizontal scroll view): syntax highlighting of the app's.
    pub render_code_block: Prop<Option<Renderer<CodeBlock>>>,
    /// Content of the app's floating over each code block's top right
    /// The icon of a code block's action of the app's (`codeBlockActions`):
    /// the button around it (its size, hover and press backgrounds) is the
    /// text view's, so every action looks alike. Without it, an action
    /// shows its label.
    pub render_code_block_action: Prop<Option<Renderer<TextViewCodeAction>>>,
    /// The buttons over each code block's top right corner, in order:
    /// `{ id: "copy" }` is built in (it copies the code and shows a check
    /// for a moment), other ids are the app's (their icon from
    /// `renderCodeBlockAction`, a press reported by `onCodeBlockAction`).
    /// All are ghost buttons that show while a pointer hovers the block on
    /// desktops, always on touch screens.
    #[prop(default)]
    pub code_block_actions: Prop<Vec<TextViewCodeAction>>,
    /// Content of the app's above each table (a copy or export button).
    pub render_table_actions: Prop<Option<Renderer<Table>>>,
    /// Shows a formula (`$…$` in text, `$$…$$` blocks); without it, its
    /// TeX shows as code. Give a formula in text a `copyText` (its `$…$`
    /// source) so that a copy of the text keeps it in place, as the
    /// built-in formulas do.
    pub render_math: Prop<Option<Renderer<TextViewMath>>>,
    /// Shows an image in place of the default: alone in a paragraph, the
    /// image at the size it asks for (`width` / `height`) or its natural
    /// size, at most as wide as the text; in a line of text, the size it
    /// asks for, else three quarters of a line tall. A press on an image in
    /// a link reports the link (`onLinkPress`), on another the image
    /// (`onImagePress`). Beside the image it gets what surrounds it: the
    /// link it is in (`context.link`), to draw a linked image as a link.
    pub render_image: Prop<Option<Renderer<InContext<Image, TextViewImageContext>>>>,
}

/// Localized labels for TextView interactive chrome.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct TextViewLabels {
    /// The table's accessible name.
    pub table: Option<SharedString>,
    /// Feedback after copying a code block.
    pub copied: Option<SharedString>,
}

/// What surrounds an image of a [`TextView`]'s document, beside the image
/// its `renderImage` gets.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct TextViewImageContext {
    /// The link the image is in (`[![alt](src)](url)`): the one a press on
    /// the image reports (`onLinkPress`). None for an image outside links.
    pub link: Option<TextViewImageLink>,
    /// Whether the image stands alone or is an attachment in text.
    pub flow: TextViewImageFlow,
    /// Height of its surrounding text line, in points.
    pub line_height: f32,
    /// 0-based index of this unlinked image in document reading order (`None` inside links).
    pub index: Option<u32>,
}

/// The link around an image of a [`TextView`] ([`TextViewImageContext`]).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct TextViewImageLink {
    /// The link's URL.
    pub url: SharedString,
    /// The link's title (`[..](url "title")`), if it has one.
    pub title: Option<SharedString>,
}

/// How an image participates in the document's text flow.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
pub enum TextViewImageFlow {
    /// An image on its own line.
    #[default]
    Block,
    /// An attachment inside a text line.
    Inline,
}

/// A focus capability bound to the exact originating Link's lifetime.
#[class(interface)]
#[derive(Debug, Clone)]
pub struct TextViewLinkTarget {
    element: ElementRef,
    owner: Owner,
    origin: SourceOrigin,
    lifetime: Weak<()>,
}

impl PartialEq for TextViewLinkTarget {
    fn eq(&self, other: &Self) -> bool {
        self.element == other.element && Weak::ptr_eq(&self.lifetime, &other.lifetime)
    }
}
#[class]
impl TextViewLinkTarget {
    /// Whether the exact original Link still owns this capability.
    pub fn is_live(&self) -> bool {
        self.lifetime.strong_count() != 0
    }

    /// Accept a focus restoration request while the original Link still
    /// lives. It runs natively in order with the caller's earlier UI changes.
    pub fn focus(&self, cx: CallCx<'_>) -> bool {
        if !self.is_live() {
            return false;
        }
        let target = self.clone();
        cx.start(async move {
            target.focus_native();
        });
        true
    }
}
impl TextViewLinkTarget {
    fn focus_native(&self) -> bool {
        if self.lifetime.strong_count() == 0
            || !self.owner.is_live()
            || !self.origin.is_current()
            || self.element.node().is_none()
        {
            return false;
        }
        self.element.focus();
        true
    }
}
/// A formula of a [`TextView`]'s document, for its `renderMath`.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct TextViewMath {
    /// The formula, in TeX.
    pub tex: SharedString,
    /// A block of its own (`$$…$$`), not inside text.
    pub display: bool,
}

/// The items of a [`TextView`]'s context menu by default: the link's.
fn default_context_menu() -> Vec<TextViewMenuItem> {
    vec![
        TextViewMenuItem::new(TextViewMenuItem::OPEN_LINK),
        TextViewMenuItem::new(TextViewMenuItem::COPY_LINK),
    ]
}

/// An item of a [`TextView`]'s context menu (`contextMenu`).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct TextViewMenuItem {
    /// Which it is: `"openLink"`, `"copyLink"` and `"copy"` are built in,
    /// other ids are the app's.
    pub id: SharedString,
    /// What it shows; a built-in item has its own.
    #[prop(skip_none)]
    pub label: Option<SharedString>,
    /// Show this item only when opening the menu over a link (never on plain
    /// text outside links). Built-in `"openLink"` and `"copyLink"` are always
    /// link-only.
    #[prop(default)]
    pub link_only: bool,
    /// Restricts this item to links with one of these URI schemes.
    /// `"path"` matches links without a scheme, including Windows drive paths.
    #[prop(skip_none)]
    pub link_schemes: Option<Vec<SharedString>>,
}

impl TextViewMenuItem {
    /// Opens the link as a press on it does (`onLinkPress`, and `links`).
    pub const OPEN_LINK: &str = "openLink";
    /// Copies the link's URL.
    pub const COPY_LINK: &str = "copyLink";
    /// The platform's Copy of the selection.
    pub const COPY: &str = "copy";

    /// Item `id`.
    pub fn new(id: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: None,
            link_only: false,
            link_schemes: None,
        }
    }

    /// Showing `label`.
    pub fn with_label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Restrict this item to link context menus so it never intercepts right
    /// clicks on non-link text.
    pub fn link_only(mut self) -> Self {
        self.link_only = true;
        self
    }

    /// Whether this item appears only when right-clicking a link.
    fn of_link(&self) -> bool {
        self.link_only || self.id == Self::OPEN_LINK || self.id == Self::COPY_LINK
    }

    fn visible_for(&self, url: Option<&str>) -> bool {
        let Some(schemes) = &self.link_schemes else {
            return url.is_some() || !self.of_link();
        };
        let Some(url) = url.map(str::trim) else {
            return false;
        };
        if url.is_empty() || url.starts_with(['#', '?']) {
            return false;
        }
        // `None`: a path (no scheme), matched by `"path"`.
        let scheme = match url.split_once(':') {
            Some((drive, tail)) if drive.len() == 1 && tail.starts_with(['/', '\\']) => None,
            Some((name, _))
                if name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) =>
            {
                Some(name)
            }
            _ => None,
        };
        schemes.iter().any(|s| match scheme {
            Some(scheme) => s.as_ref() != "path" && s.eq_ignore_ascii_case(scheme),
            None => s.as_ref() == "path",
        })
    }
}

/// An item of a [`TextView`]'s context menu was chosen
/// (`onContextMenuSelect`).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct TextViewContextMenuSelectEvent {
    /// The item's id.
    pub id: SharedString,
    /// The URL of the link the menu was opened on, none outside links.
    #[prop(skip_none)]
    pub url: Option<SharedString>,
}

/// What a press on a link of a [`TextView`] does (`links`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
pub enum TextViewLinks {
    /// It is reported (`onLinkPress`); the app decides what opens.
    #[default]
    Report,
    /// It is reported, then a URL of another app or site (with a scheme:
    /// `https:`, `mailto:`, ...) opens outside the app
    /// ([`nsh_core::element::open_url`]); an anchor in the document (`#…`) is
    /// only reported.
    Open,
}

/// The events of a [`TextView`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum TextViewEvent {
    /// A link was pressed: its URL (`#anchor` for a heading of the
    /// document, `#footnote-<label>` for a footnote). Nothing opens it
    /// unless `links` is `"open"`: the app decides.
    #[args(event)]
    LinkPress(TextViewLinkPressEvent),
    /// An image that is not in a link was pressed: the image (its `src`,
    /// `alt`, `title`, size), for the app to show it larger (a zoomable
    /// viewer of its own).
    #[args(image)]
    ImagePress(Image),
    /// The box of a task item was pressed: which task of
    /// the document, and the state the press asks for. The document does
    /// not change: the app gives the view its edited source.
    #[args(event)]
    TaskPress(TextViewTaskPressEvent),
    /// An action of a code block was pressed (after the built-in `copy`
    /// copied): its id and the code block.
    #[args(event)]
    CodeBlockAction(TextViewCodeActionEvent),
    /// User scrolling in a code block or table.
    ScrollIntent,
    /// Native formatting failed; the complete original text remains visible.
    #[args(reason)]
    ParseError(Option<SharedString>),
    /// The selection of a `selectable` text view changed: the selected
    /// text, as a copy gives it, empty once nothing is selected (to quote
    /// a part of a reply). Inside another `selectable` view the outer
    /// view's selection is the one there is, and it reports it.
    #[args(event)]
    SelectionChange(TextViewSelectionEvent),
    /// A marked prose passage (`marks`) was pressed.
    #[args(event)]
    MarkPress(TextViewMarkPressEvent),
    /// Which `marks` ids matched at least one passage in the current document.
    #[args(event)]
    MarksMatch(TextViewMarksMatchEvent),
    /// The top-level headings of the parsed document changed: emitted once
    /// parsing completes and only when the outline changes.
    #[args(event)]
    HeadingsChange(TextViewHeadingsEvent),
    /// The range of document blocks intersecting the viewport changed
    /// (virtualized `TextView`s).
    #[args(event)]
    VisibleBlocksChange(TextViewVisibleBlocksEvent),
    /// An item of the context menu was chosen (after a built-in one did
    /// its part): its id, and the link's URL when it was opened on one.
    #[args(event)]
    ContextMenuSelect(TextViewContextMenuSelectEvent),
}

/// A top-level heading of a [`TextView`]'s document (`onHeadingsChange`).
#[derive(Debug, Clone, Default, PartialEq, Eq, JsObject)]
#[non_exhaustive]
pub struct TextViewHeading {
    /// Block index in the document, accepted by `scrollToBlock`.
    pub block_index: u32,
    /// Heading level, 1 to 6.
    pub level: u32,
    /// Rendered plain text of the heading.
    pub text: SharedString,
}

/// Top-level headings of a [`TextView`]'s document (`onHeadingsChange`).
#[derive(Debug, Clone, Default, PartialEq, Eq, JsObject)]
#[non_exhaustive]
pub struct TextViewHeadingsEvent {
    /// Top-level headings in document order.
    pub headings: Vec<TextViewHeading>,
}

/// Visible block range of a virtualized [`TextView`] (`onVisibleBlocksChange`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, JsObject)]
#[non_exhaustive]
pub struct TextViewVisibleBlocksEvent {
    /// First visible document block index, or `None` when outside the viewport.
    pub first_block: Option<u32>,
    /// Last visible document block index, or `None` when outside the viewport.
    pub last_block: Option<u32>,
}

/// Placement options for [`TextViewApi::scroll_to_block`].
#[derive(Debug, Clone, Copy, Default, PartialEq, JsObject)]
pub struct TextViewScrollToBlockOptions {
    /// Position in the viewport: `0` at the start (default), `0.5` centered, `1` at the end.
    #[prop(default)]
    pub view_position: Option<f32>,
    /// Offset in points (positive places the block further from the start).
    #[prop(default)]
    pub view_offset: Option<f32>,
    /// Whether to animate the scroll (default `false`).
    #[prop(default)]
    pub animated: Option<bool>,
}

/// The methods of a [`TextView`]'s ref.
pub struct TextViewApi {
    document: Signal<Projection>,
    props: TextViewProps,
    reported: Rc<RefCell<Reported>>,
    list_ref: ElementRef,
    found: Found,
    blocks: Rows,
}

#[methods]
impl TextViewApi {
    /// The selected part of a `selectable` view, in `options.format`: its
    /// text as a copy gives it (`plain`, the default), or the selected
    /// nodes as Markdown or HTML (the source as written when all of it is
    /// selected). Empty when nothing is selected; inside another
    /// `selectable` view, the outer view holds the selection and this
    /// view's is empty.
    pub fn selected_text(&self, options: Option<TextSelectionOptions>) -> String {
        let format = options.unwrap_or_default().format;
        let reported = self.reported.borrow();
        // A plain selection is the text the platform reported: it needs
        // neither the source nor a copy of the document, whose cost grows
        // with the document rather than the selection.
        if reported.text.is_empty() || format == TextSelectionFormat::Plain {
            return reported.text.clone();
        }
        let source = if let Some(md) = self.props.markdown.get_untracked() {
            Source::Markdown(md.to_string())
        } else if let Some(html) = self.props.html.get_untracked() {
            Source::Html(html.to_string())
        } else {
            Source::None
        };
        self.document
            .with_untracked(|doc| selected(&doc.document, &source, &reported, format))
    }

    /// Scrolls a virtualized `TextView` so
    /// document block `block_index` is positioned in its viewport. Returns
    /// `true` when the scroll command was issued.
    pub fn scroll_to_block(
        &self,
        block_index: u32,
        options: Option<TextViewScrollToBlockOptions>,
    ) -> bool {
        if self.list_ref.node().is_none() {
            return false;
        }
        let target = block_index as usize;
        let terminal = untracked(is_terminal);
        let slot = self.document.with_untracked(|proj| {
            if proj.kind != ProjectionKind::Parsed || target >= proj.document.blocks.len() {
                return None;
            }
            if !terminal {
                return Some(target as u32);
            }
            if blank_in_terminal(&proj.document.blocks[target]) {
                return None;
            }
            let preceding = proj.document.blocks[..target]
                .iter()
                .filter(|b| !blank_in_terminal(b))
                .count();
            Some(preceding as u32)
        });
        let Some(slot) = slot else {
            return false;
        };
        let opts = options.unwrap_or_default();
        self.list_ref.scroll_to_index(
            slot,
            Percentage(opts.view_position.unwrap_or(0.0)),
            px(opts.view_offset.unwrap_or(0.0)),
            opts.animated.unwrap_or(false),
        );
        true
    }

    /// Last laid-out top of a heading block in this document, in points.
    /// None before layout, for other blocks, or in virtualized documents
    /// (use `scrollToBlock` there).
    pub fn heading_offset(&self, block_index: u32) -> Option<Points> {
        self.blocks.borrow().get(&(block_index as usize))?.heading_y
    }

    /// Scrolls the scroll views around the view so `range` of its plain
    /// text (`TextView.plainText`, as `searchMatches`) shows in their
    /// middle, from the next frame on, so a `currentSearchMatch` set just
    /// before is shown by then: the paragraph (or heading, list item, table
    /// cell) of the first search match it meets, else the block it starts
    /// in. A range past the end reveals the last block.
    pub fn reveal_range(&self, range: TextViewRange) {
        let (found, blocks) = (self.found.clone(), self.blocks.clone());
        let (matches, document) = (self.props.search_matches, self.document);
        // The blocks a new current match leaves and enters are made again
        // with the change: their texts are known once that is shown.
        request_animation_frame(move |_| {
            let meets = |m: &TextViewRange| {
                m.start < m.end
                    && m.start < range.end.max(range.start.saturating_add(1))
                    && m.end > range.start
            };
            let held = matches.with_untracked(|matches| {
                let found = found.borrow();
                matches
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| meets(m))
                    .find_map(|(i, _)| found.get(&(i as u32)).copied())
            });
            let target = held.or_else(|| {
                let block = document.with_untracked(|d| {
                    super::search::block_at_blocks(&d.document.blocks, range.start)
                })?;
                blocks.borrow().get(&block).map(|row| row.root)
            });
            if let Some(target) = target {
                target.reveal(RevealOptions::default().vertical(ScrollAlignment::Center));
            }
        });
    }
}

fn extract_headings(doc: &Document) -> Vec<TextViewHeading> {
    doc.blocks
        .iter()
        .enumerate()
        .filter_map(|(index, block)| {
            let Block::Heading { level, .. } = block else {
                return None;
            };
            let plain = block.plain_text();
            let text = plain.split_whitespace().collect::<Vec<_>>().join(" ");
            if text.is_empty() {
                return None;
            }
            Some(TextViewHeading {
                block_index: index as u32,
                level: u32::from(*level),
                text: text.into(),
            })
        })
        .collect()
}

/// The texts holding each search match a view draws, by the match's place:
/// what `revealRange` brings into view.
type Found = Rc<std::cell::RefCell<std::collections::HashMap<u32, ElementRef>>>;

/// The rows a view shows, by their block's place: what `revealRange`
/// brings into view for a range outside the search matches.
type Rows = Rc<RefCell<std::collections::HashMap<usize, MountedRow>>>;

struct MountedRow {
    root: ElementRef,
    heading_y: Option<Points>,
}

/// The selection of a [`TextView`] changed (`onSelectionChange`).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct TextViewSelectionEvent {
    /// The selected text, as a copy gives it (blocks joined by line
    /// breaks); empty when nothing is selected.
    pub text: SharedString,
    /// Where it starts in the view's whole text (UTF-16 units), when the
    /// platform knows it.
    pub start: Option<u32>,
    /// The box around it in the view, while something is selected and the
    /// platform knows it.
    pub bounds: Option<Bounds<Points>>,
    /// The same box in the root view the view is in, as of the event (an
    /// `Overlay`'s `anchor`).
    pub page_bounds: Option<Bounds<Points>>,
    /// True while a pointer or selection-handle drag is still extending the
    /// selection; flips to `false` once the drag ends.
    pub dragging: bool,
}

/// An action of the code blocks of a [`TextView`] (`codeBlockActions`).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct TextViewCodeAction {
    /// The mounted block in `renderCodeBlockAction`, also reported by `onCodeBlockAction`.
    pub block_key: Option<u32>,
    /// Which it is: `"copy"` (built in: copies the code, then shows a check
    /// for a moment), or an id of the app's.
    pub id: SharedString,
    /// What screen readers say for it (default: its id).
    pub label: Option<SharedString>,
}

impl TextViewCodeAction {
    /// Action `id`.
    pub fn new(id: impl Into<SharedString>) -> Self {
        Self {
            block_key: None,
            id: id.into(),
            label: None,
        }
    }

    /// With label `label` for screen readers.
    pub fn with_label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }
}

/// A press on a link of a [`TextView`] (`onLinkPress`).
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct TextViewLinkPressEvent {
    /// The link's URL (`#anchor` for a heading of the document,
    /// `#footnote-<label>` for a footnote).
    pub url: SharedString,
    /// The modifier keys held when the press began: none when the
    /// keyboard or an assistive technology pressed the link.
    pub modifiers: Modifiers,
    /// Exact original native Link; its capability expires with that Link.
    pub target: Option<TextViewLinkTarget>,
}

// Classes cross through Arg/Ret, rather than JsValue's blanket Ret. Keep
// this event's conversion at that boundary and derive its target declaration
// from the actual class spec registered by nsh/base.
impl JsValue for TextViewLinkPressEvent {
    fn ts_type(types: &mut TsTypes) -> String {
        types.declare("TextViewLinkPressEvent", |types| {
            let url = <SharedString as JsValue>::ts_type(types);
            let modifiers = <Modifiers as JsValue>::ts_type(types);
            let target = <Option<Instance<TextViewLinkTarget>> as Arg>::ts_type(types);
            format!(
                "/** A native document link press and its original focus capability. */\n\
                 export interface TextViewLinkPressEvent {{\n\
                   url: {url};\n\
                   modifiers: {modifiers};\n\
                   target: {target};\n\
                 }}"
            )
        })
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        let url = <SharedString as JsValue>::from_js(value.field("url")?.get())?;
        let modifiers = match value.field("modifiers") {
            Ok(field) => <Modifiers as JsValue>::from_js(field.get())?,
            Err(_) => Modifiers::default(),
        };
        let target =
            <Option<Instance<TextViewLinkTarget>> as Arg>::from_js(value.field("target")?.get())?
                .map(|target| target.with(Clone::clone));
        Ok(Self {
            url,
            modifiers,
            target,
        })
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let object = JsOwned::new(host, host.new_object()?);
        host.set_field(
            object.get().raw(),
            "url",
            <SharedString as JsValue>::to_js(&self.url, host)?.into_raw(),
        )?;
        host.set_field(
            object.get().raw(),
            "modifiers",
            <Modifiers as JsValue>::to_js(&self.modifiers, host)?.into_raw(),
        )?;
        let target = match &self.target {
            Some(target) => target.clone().into_js(host)?,
            None => JsOwned::new(host, host.null()),
        };
        host.set_field(object.get().raw(), "target", target.into_raw())?;
        Ok(object)
    }
}

/// A press on a task item's box of a [`TextView`] (`onTaskPress`).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct TextViewTaskPressEvent {
    /// Which task item of the document, counted from 0 in reading order
    /// (its footnotes' after its blocks').
    pub index: u32,
    /// The state the press asks for: the opposite of the one shown.
    pub checked: bool,
}

/// A press on a code block's action (`onCodeBlockAction`).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct TextViewCodeActionEvent {
    /// The mounted block, also passed to `renderCodeBlockAction`.
    pub block_key: u32,
    /// The action's id.
    pub id: SharedString,
    /// The code block.
    pub code: CodeBlock,
    /// The presenting block's shared element key when codeBlockZoom is enabled.
    pub zoom_source: Option<SharedString>,
}

/// A document of Markdown, HTML or the app's own blocks (`markdown`,
/// `html` or `document`), shown with texts, views and images: headings,
/// paragraphs, emphasis, links, lists and task lists, quotes and alerts,
/// code, tables, images, formulas, footnotes and disclosures, and the
/// custom nodes of the app's extensions.
///
/// It has a reading typography of its own (15pt text in 25.5pt lines,
/// semibold headings with room above them, tinted alerts, code in bordered
/// boxes, ruled tables), colored with the theme's tokens, so a theme or the
/// dark appearance reaches it natively. The app restyles each part with
/// `classes` or `styles` (or a Rust view's [`TextViewParts`]), its root
/// with `class` and `style` (text styles there pass to every part): they
/// apply over these defaults. Links report presses
/// (`onLinkPress`). Content of the app's goes in with render functions:
/// custom nodes (`renderCustom`), code blocks and their actions, tables'
/// actions, formulas, images. Made for replies streamed by AI models:
/// blocks are kept by position, so only those that changed are made
/// again, and `streaming_caret` follows the end of the text.
#[component(methods = TextViewApi)]
pub fn TextView(props: TextViewProps, cx: Scope<TextViewEvent>) -> impl IntoElement {
    let plugins = use_context::<MarkdownPlugins>().unwrap_or_default();
    let stream = super::stream::StreamController::new(props.markdown, props.stream_reveal);
    let parsed = super::parse::document(
        props,
        stream.markdown,
        stream.has_backlog,
        plugins.clone(),
        cx,
    );
    let source_document = parsed.document;
    let was_announced = std::cell::Cell::new(false);
    effect({
        let announced = stream.announced;
        move || {
            let now = announced.get();
            if now && !was_announced.replace(now) {
                let text = source_document.with_untracked(|p| p.document.plain_text());
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    announce_for_accessibility(trimmed.to_owned());
                }
            } else if !now {
                was_announced.set(false);
            }
        }
    });
    #[derive(Clone, Copy)]
    struct DisplayDocument {
        source: Signal<Projection>,
        marked: Memo<Option<(Projection, Vec<SharedString>)>>,
    }
    impl DisplayDocument {
        fn with<R>(&self, f: impl FnOnce(&Projection) -> R) -> R {
            self.marked.with(|entry| match entry {
                Some((projected, _)) => f(projected),
                None => self.source.with(f),
            })
        }
    }
    let input_rev_counter = std::cell::Cell::new(0u64);
    let input_rev = computed(move || {
        props.markdown.with(|_| ());
        props.html.with(|_| ());
        props.document.with(|_| ());
        let next = input_rev_counter.get().wrapping_add(1);
        input_rev_counter.set(next);
        next
    });
    let given = RefCell::new(None::<(Vec<TextViewRange>, Option<SharedString>, u64)>);
    let marked = computed(move || {
        let current = props.current_search_match.get();
        let version = props.search_matches_version.get();
        let doc_rev = input_rev.get();
        props.marks.with(|marks| {
            props.search_matches.with(|ranges| {
                if ranges.is_empty() {
                    *given.borrow_mut() = None;
                }
                if marks.is_empty() && ranges.is_empty() {
                    return None;
                }
                source_document.with(|projection| {
                    let active_ranges = if ranges.is_empty()
                        || (projection.document.blocks.is_empty()
                            && projection.document.footnotes.is_empty())
                    {
                        false
                    } else {
                        let mut given = given.borrow_mut();
                        if given.as_ref().is_none_or(|(old_ranges, old_version, _)| {
                            old_ranges != ranges || old_version != &version
                        }) {
                            *given = Some((ranges.clone(), version.clone(), doc_rev));
                        }
                        matches!(&*given, Some((_, _, of_rev)) if *of_rev == doc_rev)
                    };
                    if marks.is_empty() && !active_ranges {
                        return None;
                    }
                    let mut projected = projection.clone();
                    let matched = if marks.is_empty() {
                        Vec::new()
                    } else {
                        super::marks::apply(&mut projected.document, marks)
                    };
                    if active_ranges {
                        super::search::mark_document(&mut projected.document, ranges, current);
                    }
                    Some((projected, matched))
                })
            })
        })
    });
    let document = DisplayDocument {
        source: source_document,
        marked,
    };
    let last_matched = RefCell::new(Vec::<SharedString>::new());
    effect(move || {
        let ids = marked.with(|entry| {
            entry
                .as_ref()
                .map(|(_, ids)| ids.clone())
                .unwrap_or_default()
        });
        let mut previous = last_matched.borrow_mut();
        if *previous != ids {
            *previous = ids.clone();
            cx.emit(TextViewEvent::MarksMatch(TextViewMarksMatchEvent { ids }));
        }
    });
    let plugins = Rc::new(plugins);
    let math_loaded = signal(false);
    let reported = Rc::new(RefCell::new(Reported::default()));
    let list_ref = element_ref();
    let found: Found = Rc::default();
    let row_found = found.clone();
    let blocks: Rows = Rc::default();
    let row_blocks = blocks.clone();
    let last_headings: Rc<RefCell<Option<Vec<TextViewHeading>>>> = Rc::new(RefCell::new(None));
    effect({
        let last_headings = last_headings.clone();
        move || {
            let next = source_document.with(|proj| {
                (proj.kind == ProjectionKind::Parsed).then(|| extract_headings(&proj.document))
            });
            let Some(next) = next else {
                return;
            };
            let mut prev = last_headings.borrow_mut();
            if prev.as_ref() == Some(&next) {
                return;
            }
            *prev = Some(next.clone());
            drop(prev);
            cx.emit(TextViewEvent::HeadingsChange(TextViewHeadingsEvent {
                headings: next,
            }));
        }
    });
    cx.methods(TextViewApi {
        document: source_document,
        props,
        reported: reported.clone(),
        list_ref,
        found: found.clone(),
        blocks: blocks.clone(),
    });
    let has_link_menu = computed(move || props.context_menu.with(|items| !items.is_empty()));
    let has_text_menu = computed(move || {
        props
            .context_menu
            .with(|items| items.iter().any(|item| item.visible_for(None)))
    });
    let has_content_style = computed(move || props.content_style.with(Option::is_some));
    // Virtualize in parent-viewport mode only when requested, or by default
    // when source-addressed reading or explicit list content styling is active;
    // non-virtualized TextViews keep regular flex-column layout so they size
    // naturally inside shrink-to-fit containers while retaining `source_id`
    // text anchors.
    let virtualized = computed(move || {
        props
            .virtualized
            .get()
            .unwrap_or_else(|| props.source_id.with(Option::is_some) || has_content_style.get())
    });
    view()
        .flex_col()
        .text_size(px(BODY_SIZE))
        .line_height(px(BODY_SIZE * BODY_LINE))
        .text_color(move || theme().foreground)
        .child(dynamic(move || {
            parsed.track_source();
            let _ = has_link_menu.get();
            let text_menu = has_text_menu
                .get()
                .then(|| context_menu_handler(props.context_menu, None, cx, TextViewLinks::Report));
            // User choices belong to the source, not to a recycled list cell.
            // Signals and event owners are still made under each logical row.
            let choices = BlockChoices::new(source_document);
            let prune = choices.clone();
            effect(move || source_document.with(|document| prune.retain(document)));
            let visible = computed(move || {
                let terminal = is_terminal();
                document.with(|d| {
                    d.blocks
                        .iter()
                        .enumerate()
                        .filter(|(_, b)| !terminal || !blank_in_terminal(b))
                        .map(|(i, _)| i)
                        .collect::<Vec<_>>()
                })
            });
            let virtualized = virtualized.get();
            let block_offsets = computed(move || {
                document.with(|d| {
                    let mut out = Vec::with_capacity(d.blocks.len() + 1);
                    let mut acc = 0usize;
                    out.push(0);
                    for b in &d.blocks {
                        acc += super::stream::block_char_count(b);
                        out.push(acc);
                    }
                    out
                })
            });
            let block_image_offsets = computed(move || {
                document.with(|d| {
                    let mut out = Vec::with_capacity(d.blocks.len() + 1);
                    let mut acc = 0u32;
                    out.push(0);
                    for b in &d.blocks {
                        acc = acc.saturating_add(previewable_images_in_block(b));
                        out.push(acc);
                    }
                    out
                })
            });
            effect({
                let stream = stream.clone();
                move || {
                    source_document.with(|_| ());
                    let total = block_offsets.with(|o| o.last().copied().unwrap_or(0));
                    let pending = parsed.pending.get();
                    stream.sync_document(total, pending);
                }
            });

            let first_active_block = computed({
                let stream = stream.clone();
                move || {
                    stream.frame.get()?;
                    let settled = stream.settled_before();
                    block_offsets.with(|offsets| {
                        let count = offsets.len().saturating_sub(1);
                        if count == 0 {
                            return None;
                        }
                        let idx = offsets[1..].partition_point(|&end| end <= settled);
                        (idx < count).then_some(idx)
                    })
                }
            });
            let row_stream = stream.clone();
            let render_row = move |item: ReadSignal<DocumentRow>,
                                   plugins: Rc<MarkdownPlugins>,
                                   choices: BlockChoices,
                                   found: Found,
                                   blocks: Rows| {
                let mut cx = Cx::read(
                    &props,
                    cx,
                    plugins,
                    parsed,
                    choices,
                    math_loaded,
                    found,
                    row_stream.clone(),
                    virtualized,
                );
                match item.get_untracked() {
                    DocumentRow::Block(_, index, initial) => {
                        let heading = !virtualized && matches!(*initial, Block::Heading { .. });
                        let root = element_ref();
                        blocks.borrow_mut().insert(
                            index,
                            MountedRow {
                                root,
                                heading_y: None,
                            },
                        );
                        let rows = blocks.clone();
                        cleanup(move || {
                            let mut blocks = rows.borrow_mut();
                            if blocks.get(&index).is_some_and(|row| row.root == root) {
                                blocks.remove(&index);
                            }
                        });
                        cx.stream_active = Some(computed(move || {
                            first_active_block.get().is_some_and(|first| index >= first)
                        }));
                        cx.stream_block_start = Some(computed(move || {
                            block_offsets.with(|offsets| offsets.get(index).copied().unwrap_or(0))
                        }));
                        cx.image_block_start = Some(computed(move || {
                            block_image_offsets
                                .with(|offsets| offsets.get(index).copied().unwrap_or(0))
                        }));
                        let last = computed(move || visible.with(|v| v.last() == Some(&index)));
                        let before = computed(move || {
                            let prev = visible.with(|v| {
                                v.binary_search(&index)
                                    .ok()
                                    .and_then(|pos| pos.checked_sub(1))
                                    .and_then(|p| v.get(p).copied())
                            });
                            document.with(|d| Before::of(prev.and_then(|i| d.blocks.get(i))))
                        });
                        let block = computed(move || match item.get() {
                            DocumentRow::Block(_, _, block) => *block,
                            DocumentRow::Footnotes => unreachable!(),
                        });
                        view()
                            .__pass_position(true)
                            .element_ref(&root)
                            .when(heading, |v| {
                                v.on_layout(move |frame: &Bounds<Points>| {
                                    if let Some(row) = blocks.borrow_mut().get_mut(&index)
                                        && row.root == root
                                    {
                                        row.heading_y = Some(frame.origin.y);
                                    }
                                })
                            })
                            .child(cx.block(block, index.to_string(), last, before))
                            .into_element()
                    }
                    DocumentRow::Footnotes => {
                        cx.image_block_start = Some(computed(move || {
                            block_image_offsets.with(|offsets| offsets.last().copied().unwrap_or(0))
                        }));
                        cx.footnotes(computed(move || document.with(|d| d.footnotes.clone())))
                    }
                }
            };
            let row_gap = || {
                if is_terminal() {
                    nsh_core::element::cell_size()
                        .map_or_else(crate::terminal::cell_height, |c| c.height)
                } else {
                    px(BLOCK_GAP)
                }
            };
            let row_plugins = plugins.clone();
            let row_found = row_found.clone();
            let row_blocks = row_blocks.clone();
            let reported = reported.clone();
            if virtualized {
                let count = computed(move || {
                    visible.with(Vec::len) + document.with(|d| usize::from(!d.footnotes.is_empty()))
                });
                list(count, move |at| {
                    let rows = computed(move || {
                        let slot = at.index();
                        let indices = visible.get();
                        document.with(|d| {
                            indices
                                .get(slot)
                                .and_then(|&index| {
                                    d.blocks.get(index).cloned().map(|block| {
                                        DocumentRow::Block(d.kind, index, Box::new(block))
                                    })
                                })
                                .or_else(|| {
                                    (slot == indices.len() && !d.footnotes.is_empty())
                                        .then_some(DocumentRow::Footnotes)
                                })
                                .into_iter()
                                .collect::<Vec<_>>()
                        })
                    });
                    let plugins = row_plugins.clone();
                    let choices = choices.clone();
                    let found = row_found.clone();
                    let blocks = row_blocks.clone();
                    let render_row = render_row.clone();
                    each(rows, DocumentRow::key, move |item, _| {
                        // A cell follows Position. This owner instead follows the
                        // logical block, so its old callbacks cannot address a row
                        // that the cell starts showing later.
                        view().__pass_position(true).child(render_row(
                            item,
                            plugins.clone(),
                            choices.clone(),
                            found.clone(),
                            blocks.clone(),
                        ))
                    })
                })
                .element_ref(&list_ref)
                .viewport(ListViewport::Parent)
                .on_viewable_items_change({
                    let last_visible = Cell::new(None::<TextViewVisibleBlocksEvent>);
                    move |v: &ViewableItems| {
                        let event = visible.with_untracked(|indices| {
                            let (first_block, last_block) = match v.viewable {
                                Some((first, last)) if first < indices.len() => {
                                    let hi = last.min(indices.len() - 1);
                                    (Some(indices[first] as u32), Some(indices[hi] as u32))
                                }
                                _ => (None, None),
                            };
                            TextViewVisibleBlocksEvent {
                                first_block,
                                last_block,
                            }
                        });
                        if last_visible.get() != Some(event) {
                            last_visible.set(Some(event));
                            cx.emit(TextViewEvent::VisibleBlocksChange(event));
                        }
                    }
                })
                .source_rows(move || {
                    // The live domain may be longer than this worker publication.
                    // Neither the repaired parser input nor an admitted old prefix
                    // may claim the current source's complete byte coverage.
                    let source = props.markdown.get()?;
                    let id = props.source_id.get()?;
                    let offset = props.source_offset.get();
                    let indices = visible.get();
                    document.with(|projection| {
                        let mut rows = ListSourceRows::default();
                        rows.id = Arc::from(id.as_str());
                        rows.source_len = offset.saturating_add(source.len() as u64);
                        rows.projection_len = offset.saturating_add(projection.raw_len);
                        rows.provisional =
                            parsed.pending.get() || rows.projection_len < rows.source_len;
                        if indices.len() == projection.blocks.len() {
                            rows.rows = projection.rows.clone();
                        } else {
                            let mut mapped = Vec::with_capacity(
                                indices.len() + usize::from(!projection.footnotes.is_empty()),
                            );
                            for index in indices {
                                mapped
                                    .push(projection.rows.get(index).cloned().unwrap_or_default());
                            }
                            if !projection.footnotes.is_empty() {
                                mapped.push(projection.rows.last().cloned().unwrap_or_default());
                            }
                            rows.rows = mapped.into();
                        }
                        if offset != 0 {
                            for ranges in Arc::make_mut(&mut rows.rows) {
                                for range in ranges {
                                    range.start = range.start.saturating_add(offset);
                                    range.end = range.end.saturating_add(offset);
                                }
                            }
                        }
                        Some(Arc::new(rows))
                    })
                })
                .content_style(move || {
                    props
                        .content_style
                        .get()
                        .unwrap_or_else(|| ListContentStyle {
                            row_gap: row_gap(),
                            ..ListContentStyle::default()
                        })
                })
                .when_some(text_menu.clone(), |v, menu| v.on_context_menu(menu))
                .flex_col()
                .keys(move || {
                    let indices = visible.get();
                    document.with(|d| {
                        indices
                            .into_iter()
                            .filter_map(|index| {
                                d.blocks
                                    .get(index)
                                    .map(|block| DocumentRowKey::block(d.kind, index, block))
                            })
                            .chain((!d.footnotes.is_empty()).then_some(DocumentRowKey::Footnotes))
                            .collect::<Vec<_>>()
                    })
                })
                // Parent mode contributes these mounted texts to the surrounding
                // reader and selection area; it owns no independent scroll offset.
                .accessibility_state({
                    let busy = stream.busy;
                    move || AccessibilityState {
                        busy: busy.get(),
                        ..AccessibilityState::default()
                    }
                })
                .selectable(props.selectable)
                .on_text_selection_change(move |e: &nsh_core::element::TextSelectionEvent| {
                    *reported.borrow_mut() = Reported {
                        text: e.text.clone(),
                        start: e.start,
                    };
                    cx.emit(TextViewEvent::SelectionChange(TextViewSelectionEvent {
                        text: e.text.clone().into(),
                        start: e.start,
                        bounds: e.bounds,
                        page_bounds: e.page_bounds,
                        dragging: e.dragging,
                    }));
                })
                .map(|mut el| {
                    if let Some(parts) = use_context::<TextViewParts>() {
                        let style = std::mem::take(el.style());
                        *el.style() = parts.refine(Part::Root, style);
                    }
                    el
                })
                .app_class(move || props.classes.with(|c| c.root.clone()))
                .inline_style(move || {
                    props
                        .styles
                        .with(|s| s.root.as_ref().map(|s| s.0.clone()).unwrap_or_default())
                })
                .into_element()
            } else {
                let rows = computed(move || {
                    let indices = visible.get();
                    document.with(|d| {
                        indices
                            .into_iter()
                            .filter_map(|index| {
                                d.blocks
                                    .get(index)
                                    .cloned()
                                    .map(|block| DocumentRow::Block(d.kind, index, Box::new(block)))
                            })
                            .chain((!d.footnotes.is_empty()).then_some(DocumentRow::Footnotes))
                            .collect::<Vec<_>>()
                    })
                });
                let has_content_style = has_content_style.get();
                view()
                    .when_some(text_menu.clone(), |v, menu| v.on_context_menu(menu))
                    .flex_col()
                    .gap(move || {
                        Length::from(
                            props
                                .content_style
                                .get()
                                .map_or_else(row_gap, |style| style.row_gap),
                        )
                    })
                    .when(has_content_style, |el| {
                        el.pt(move || {
                            Length::from(
                                props
                                    .content_style
                                    .get()
                                    .map_or(px(0.0), |style| style.padding.top),
                            )
                        })
                        .pr(move || {
                            Length::from(
                                props
                                    .content_style
                                    .get()
                                    .map_or(px(0.0), |style| style.padding.right),
                            )
                        })
                        .pb(move || {
                            Length::from(
                                props
                                    .content_style
                                    .get()
                                    .map_or(px(0.0), |style| style.padding.bottom),
                            )
                        })
                        .pl(move || {
                            Length::from(
                                props
                                    .content_style
                                    .get()
                                    .map_or(px(0.0), |style| style.padding.left),
                            )
                        })
                    })
                    .accessibility_state({
                        let busy = stream.busy;
                        move || AccessibilityState {
                            busy: busy.get(),
                            ..AccessibilityState::default()
                        }
                    })
                    .accessibility_live_region({
                        let announced = stream.announced;
                        move || {
                            if announced.get() {
                                nsh_core::LiveRegion::Polite
                            } else {
                                nsh_core::LiveRegion::None
                            }
                        }
                    })
                    .selectable(props.selectable)
                    .on_text_selection_change(move |e: &nsh_core::element::TextSelectionEvent| {
                        *reported.borrow_mut() = Reported {
                            text: e.text.clone(),
                            start: e.start,
                        };
                        cx.emit(TextViewEvent::SelectionChange(TextViewSelectionEvent {
                            text: e.text.clone().into(),
                            start: e.start,
                            bounds: e.bounds,
                            page_bounds: e.page_bounds,
                            dragging: e.dragging,
                        }));
                    })
                    .map(|mut el| {
                        if let Some(parts) = use_context::<TextViewParts>() {
                            let style = std::mem::take(el.style());
                            *el.style() = parts.refine(Part::Root, style);
                        }
                        el
                    })
                    .app_class(move || props.classes.with(|c| c.root.clone()))
                    .inline_style(move || {
                        props
                            .styles
                            .with(|s| s.root.as_ref().map(|s| s.0.clone()).unwrap_or_default())
                    })
                    .child(each(rows, DocumentRow::key, {
                        let found = row_found.clone();
                        let blocks = row_blocks.clone();
                        move |item, _| {
                            render_row(
                                item,
                                row_plugins.clone(),
                                choices.clone(),
                                found.clone(),
                                blocks.clone(),
                            )
                        }
                    }))
                    .into_element()
            }
        }))
}

#[derive(Clone, PartialEq)]
enum DocumentRow {
    Block(ProjectionKind, usize, Box<Block>),
    Footnotes,
}
#[derive(Clone, PartialEq, Eq, Hash)]
enum DocumentRowKey {
    LiteralWholeDocument,
    Block(usize, String),
    Footnotes,
}
impl DocumentRowKey {
    fn block(projection: ProjectionKind, index: usize, block: &Block) -> Self {
        match projection {
            ProjectionKind::Unparsed => Self::LiteralWholeDocument,
            ProjectionKind::Parsed => Self::Block(index, row_kind(block)),
        }
    }
}
impl DocumentRow {
    fn key(&self) -> DocumentRowKey {
        match self {
            Self::Block(projection, index, block) => {
                DocumentRowKey::block(*projection, *index, block)
            }
            Self::Footnotes => DocumentRowKey::Footnotes,
        }
    }
}

/// Only user decisions outlive cells. Each mounted logical row creates its
/// own signal; the source keeps values, never handles owned by retired cells.
#[derive(Clone)]
struct BlockChoices {
    document: Signal<Projection>,
    values: Rc<RefCell<HashMap<ChoiceAddress, SavedChoice>>>,
    footnote: Option<String>,
}

struct SavedChoice {
    owners: Vec<String>,
    value: bool,
}
impl BlockChoices {
    fn new(document: Signal<Projection>) -> Self {
        Self {
            document,
            values: Rc::default(),
            footnote: None,
        }
    }

    fn for_footnote(&self, label: String) -> Self {
        Self {
            footnote: Some(label),
            ..self.clone()
        }
    }

    fn address(&self, path: &str) -> ChoiceAddress {
        ChoiceAddress {
            footnote: self.footnote.clone(),
            // The renderer's footnote key contains a display number; its
            // logical owner, and hence its choices, belong to the label.
            path: if self.footnote.is_some() {
                path.split_once('.').map_or("", |(_, path)| path).to_owned()
            } else {
                path.to_owned()
            },
        }
    }

    fn signal(&self, path: &str, initial: bool) -> Signal<bool> {
        let address = self.address(path);
        let owners = self.document.with_untracked(|d| choice_owners(d, &address));
        let initial = self
            .values
            .borrow()
            .get(&address)
            .filter(|choice| Some(&choice.owners) == owners.as_ref())
            .map_or(initial, |choice| choice.value);
        signal(initial)
    }

    fn has(&self, path: &str) -> bool {
        let address = self.address(path);
        let owners = self.document.with_untracked(|d| choice_owners(d, &address));
        self.values
            .borrow()
            .get(&address)
            .is_some_and(|choice| Some(&choice.owners) == owners.as_ref())
    }

    fn set(&self, path: &str, value: bool) {
        let address = self.address(path);
        if let Some(owners) = self.document.with_untracked(|d| choice_owners(d, &address)) {
            self.values
                .borrow_mut()
                .insert(address, SavedChoice { owners, value });
        }
    }

    fn retain(&self, document: &Document) {
        self.values
            .borrow_mut()
            .retain(|path, choice| choice_owners(document, path).as_ref() == Some(&choice.owners));
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct ChoiceAddress {
    footnote: Option<String>,
    path: String,
}

/// Resolve on press so recycled cells, closed disclosures and offscreen rows
/// all use the current document's reading order.
fn task_index(document: &Document, address: &ChoiceAddress) -> Option<u32> {
    let count = |blocks: &[Block]| blocks.iter().map(Block::tasks).sum::<u32>();
    let mut index = 0;
    let mut blocks = document.blocks.as_slice();
    if let Some(label) = &address.footnote {
        index = count(blocks);
        let i = document.footnotes.iter().position(|n| &n.label == label)?;
        index += document.footnotes[..i]
            .iter()
            .map(|n| count(&n.children))
            .sum::<u32>();
        blocks = &document.footnotes[i].children;
    }
    let mut path = address.path.split('.').peekable();
    loop {
        let i = path.next()?.parse::<usize>().ok()?;
        let block = blocks.get(i)?;
        index += count(&blocks[..i]);
        blocks = match block {
            Block::Blockquote { children, .. } | Block::Details { children, .. } => children,
            Block::Custom(node) => &node.children,
            Block::List { items, .. } => {
                let j = path.next()?.parse::<usize>().ok()?;
                let item = items.get(j)?;
                index += items[..j]
                    .iter()
                    .map(|it| u32::from(it.checked.is_some()) + count(&it.children))
                    .sum::<u32>();
                if path.peek().is_none() {
                    return item.checked.map(|_| index);
                }
                index += u32::from(item.checked.is_some());
                &item.children
            }
            _ => return None,
        };
    }
}

/// Kind changes at any ancestor replace its logical owner and choices.
/// Footnotes are addressed by label, independently of their display number.
fn choice_owners(document: &Document, address: &ChoiceAddress) -> Option<Vec<String>> {
    let mut indices = address.path.split('.');
    let root = indices.next()?.parse::<usize>().ok()?;
    let mut owners = Vec::new();
    let mut block = if let Some(label) = &address.footnote {
        let note = document
            .footnotes
            .iter()
            .find(|note| &note.label == label)?;
        owners.push(format!("footnote:{}", note.label));
        note.children.get(root)?
    } else {
        document.blocks.get(root)?
    };
    owners.push(row_kind(block));
    while let Some(index) = indices.next() {
        let index = index.parse::<usize>().ok()?;
        block = match block {
            Block::Blockquote { children, .. } | Block::Details { children, .. } => {
                children.get(index)?
            }
            Block::Custom(node) => node.children.get(index)?,
            Block::List { items, .. } => {
                let item = items.get(index)?;
                owners.push(format!("item:{}", item.checked.is_some()));
                item.children.get(indices.next()?.parse::<usize>().ok()?)?
            }
            _ => return None,
        };
        owners.push(row_kind(block));
    }
    Some(owners)
}

/// Syntax highlighting of code blocks, for Rust views: given to the text
/// views below with `provide_context`, in place of the built-in one
/// (feature `highlight`, on by default: syntect, in Allsum's reading palette). The
/// app's (`tree-sitter`, its own theme, ...) returns the styles of byte
/// ranges of the code; the text view shows the code with them. A TS app
/// shows its own highlighted code with `renderCodeBlock`.
///
/// ```ignore
/// provide_context(CodeHighlighter::new(|code: &CodeBlock| my_highlighter(code)));
/// ```
#[derive(Clone)]
pub struct CodeHighlighter(Rc<HighlightFn>);

type HighlightFn = dyn Fn(&CodeBlock) -> Vec<(std::ops::Range<usize>, StyleRefinement)>;

impl CodeHighlighter {
    /// A highlighter returning the styles of byte ranges of a block's
    /// code (in order, not overlapping; what they leave out is plain).
    pub fn new(
        highlight: impl Fn(&CodeBlock) -> Vec<(std::ops::Range<usize>, StyleRefinement)> + 'static,
    ) -> Self {
        Self(Rc::new(highlight))
    }

    /// `code` in spans styled as the highlighter says, overlaid with search matches.
    fn spans_with_matches(
        &self,
        code: &CodeBlock,
        matches: &[super::document::CodeSearchMatch],
        mark: impl Fn(Text, bool) -> Text,
    ) -> Vec<AnyElement> {
        let source = code.code.as_str();
        let mut out = Vec::new();
        let mut match_idx = 0usize;
        let emit = |out: &mut Vec<AnyElement>,
                    start: usize,
                    end: usize,
                    style: Option<&StyleRefinement>,
                    match_idx: &mut usize| {
            if start >= end {
                return;
            }
            while *match_idx < matches.len() && matches[*match_idx].end <= start {
                *match_idx += 1;
            }
            let mut cur = start;
            let mut scan = *match_idx;
            while scan < matches.len() && matches[scan].start < end {
                let m = &matches[scan];
                let m_start = cur.max(m.start);
                let m_end = end.min(m.end);
                if m_start > cur {
                    let mut span = text(source[cur..m_start].to_owned());
                    if let Some(style) = style {
                        *span.style() = style.clone();
                    }
                    out.push(span.into_element());
                }
                if m_end > m_start {
                    let mut span = text(source[m_start..m_end].to_owned());
                    if let Some(style) = style {
                        *span.style() = style.clone();
                    }
                    out.push(mark(span, m.current).into_element());
                    cur = m_end;
                }
                if m.end <= end {
                    scan += 1;
                } else {
                    break;
                }
            }
            *match_idx = scan;
            if cur < end {
                let mut span = text(source[cur..end].to_owned());
                if let Some(style) = style {
                    *span.style() = style.clone();
                }
                out.push(span.into_element());
            }
        };
        let mut at = 0;
        for (range, style) in (self.0)(code) {
            // Ranges out of order, overlapping or off a character boundary
            // are skipped rather than trusted.
            if range.start < at
                || range.end <= range.start
                || source.get(range.clone()).is_none()
                || !source.is_char_boundary(range.start)
            {
                continue;
            }
            if range.start > at {
                emit(&mut out, at, range.start, None, &mut match_idx);
            }
            emit(
                &mut out,
                range.start,
                range.end,
                Some(&style),
                &mut match_idx,
            );
            at = range.end;
        }
        if at < source.len() {
            emit(&mut out, at, source.len(), None, &mut match_idx);
        }
        out
    }
}

impl std::fmt::Debug for CodeHighlighter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CodeHighlighter")
    }
}

/// What the blocks of one run are made with: the props read.
#[derive(Clone, Copy)]
enum InheritedDone {
    Static(bool),
    Reactive(Memo<bool>),
}

impl InheritedDone {
    fn reset_nested<E: Styled>(self, el: E) -> E {
        match self {
            Self::Static(false) => el,
            Self::Static(true) => el.text_color(move || theme().foreground).no_underline(),
            Self::Reactive(done) => el.style_when(done, |s| {
                s.text_color(move || theme().foreground).no_underline()
            }),
        }
    }
}

#[derive(Clone)]
struct Cx {
    selectable: bool,
    virtualized: bool,
    props: TextViewProps,
    source: DocumentState,
    choices: BlockChoices,
    code_scroll_indicator: bool,
    /// Whether a terminal's code block names its language above it.
    code_language_label: bool,
    table_scrollbar: bool,
    caret: Option<Slot>,
    render_custom: Option<Renderer<CustomNode>>,
    code_block_actions: Vec<TextViewCodeAction>,
    render_table_actions: Option<Renderer<Table>>,
    render_math: Option<Renderer<TextViewMath>>,
    render_image: Option<Renderer<InContext<Image, TextViewImageContext>>>,
    plugins: Rc<MarkdownPlugins>,
    /// Set when the formula typesetter finished loading (`formula.rs`).
    math_loaded: Signal<bool>,
    typed: TextViewParts,
    /// Whether the caret is placed in this run.
    caret_placed: Rc<std::cell::Cell<bool>>,
    /// How many lists the blocks being made are in (a copy keeps the depth
    /// it was made at, for content made later).
    list_depth: std::cell::Cell<u8>,
    /// Inside a checked task item's content: its muted, struck-through
    /// style is inherited, so the items nested in it reset it.
    in_done: InheritedDone,
    /// The line height of the text being made, which images in it are
    /// sized by.
    line: std::cell::Cell<f32>,
    /// The URL and title of the link the content being made is in: a press
    /// on an image there is the link's, and its hint the link's.
    link: std::cell::RefCell<Option<LinkTo>>,
    highlighter: Option<CodeHighlighter>,
    links: TextViewLinks,
    has_context_menu: bool,
    scope: Scope<TextViewEvent>,
    /// The texts holding search matches (`revealRange`).
    found: Found,
    stream: super::stream::StreamController,
    stream_active: Option<Memo<bool>>,
    stream_block_start: Option<Memo<usize>>,
    stream_frame: Option<super::stream::RevealFrame>,
    stream_offset: std::cell::Cell<usize>,
    image_block_start: Option<Memo<u32>>,
    image_offset: std::cell::Cell<u32>,
}

impl Cx {
    #[allow(clippy::too_many_arguments)]
    fn read(
        props: &TextViewProps,
        scope: Scope<TextViewEvent>,
        plugins: Rc<MarkdownPlugins>,
        source: DocumentState,
        choices: BlockChoices,
        math_loaded: Signal<bool>,
        found: Found,
        stream: super::stream::StreamController,
        virtualized: bool,
    ) -> Self {
        Self {
            selectable: props.selectable.get(),
            virtualized,
            props: *props,
            source,
            choices,
            code_scroll_indicator: props.code_block_scrollbar.get(),
            code_language_label: props.code_block_language_label.get(),
            table_scrollbar: props.table_scrollbar.get(),
            caret: props.streaming_caret.get(),
            render_custom: props.render_custom.get(),
            code_block_actions: props.code_block_actions.get(),
            render_table_actions: props.render_table_actions.get(),
            render_math: props.render_math.get(),
            render_image: props.render_image.get(),
            plugins,
            math_loaded,
            typed: use_context::<TextViewParts>().unwrap_or_default(),
            highlighter: use_context::<CodeHighlighter>(),
            caret_placed: Rc::default(),
            list_depth: std::cell::Cell::new(0),
            in_done: InheritedDone::Static(false),
            line: std::cell::Cell::new(BODY_SIZE * BODY_LINE),
            link: std::cell::RefCell::new(None),
            links: props.links.get(),
            has_context_menu: !props.context_menu.get_untracked().is_empty(),
            scope,
            found,
            stream,
            stream_active: None,
            stream_block_start: None,
            stream_frame: None,
            stream_offset: std::cell::Cell::new(0),
            image_block_start: None,
            image_offset: std::cell::Cell::new(0),
        }
    }

    fn refresh(&self) -> Self {
        let mut next = Self::read(
            &self.props,
            self.scope,
            self.plugins.clone(),
            self.source,
            self.choices.clone(),
            self.math_loaded,
            self.found.clone(),
            self.stream.clone(),
            self.virtualized,
        );
        next.stream_active = self.stream_active;
        next.stream_block_start = self.stream_block_start;
        next.stream_frame = self.stream_frame;
        next.stream_offset = std::cell::Cell::new(self.stream_offset.get());
        next.image_block_start = self.image_block_start;
        next.image_offset = std::cell::Cell::new(self.image_offset.get());
        next
    }

    fn active_reveal_frame(&self) -> Option<super::stream::RevealFrame> {
        self.stream_active
            .and_then(|active| active.get().then(|| self.stream.frame.get()))
            .flatten()
    }

    /// `tex` typeset, when it can be now.
    fn formula(&self, tex: &str, display: bool) -> Option<AnyElement> {
        if !super::formula::ready(self.math_loaded) {
            return None;
        }
        super::formula::formula(tex, display)
    }

    /// What a press on a link to `url` does: reported, and opened outside
    /// the app when `links` says so.
    fn link_press(
        &self,
        url: SharedString,
        element: ElementRef,
    ) -> impl Fn(&PressEvent) + Clone + 'static {
        let (scope, links) = (self.scope, self.links);
        let owner = Owner::current();
        let origin = self.source.origin();
        // The owner already owns disposal. JS only retains a weak capability;
        // a synchronous class method must never enter the reactive graph.
        let lifetime = Rc::new(());
        let weak = Rc::downgrade(&lifetime);
        cleanup(move || drop(lifetime));
        move |press: &PressEvent| {
            if !origin.is_current() || !owner.is_live() || element.node().is_none() {
                return;
            }
            scope.emit(TextViewEvent::LinkPress(TextViewLinkPressEvent {
                url: url.clone(),
                modifiers: press.modifiers,
                target: Some(TextViewLinkTarget {
                    element,
                    owner,
                    origin: origin.clone(),
                    lifetime: weak.clone(),
                }),
            }));
            if links == TextViewLinks::Open && !url.starts_with('#') {
                drop(open_url(url.to_string()));
            }
        }
    }

    /// The context menu of a link to `url` (none outside links), when its
    /// items have any for it.
    fn link_menu(
        &self,
        url: Option<SharedString>,
    ) -> Option<impl Fn(&ContextMenuEvent) + Clone + 'static> {
        if !self.has_context_menu {
            return None;
        }
        if let Some(ref href) = url
            && !has_link_url(href)
        {
            return None;
        }
        Some(context_menu_handler(
            self.props.context_menu,
            url,
            self.scope,
            self.links,
        ))
    }

    fn mark_press(&self, id: SharedString) -> impl Fn(&PressEvent) + Clone + 'static {
        let scope = self.scope;
        let owner = Owner::current();
        let origin = self.source.origin();
        move |press: &PressEvent| {
            if !origin.is_current() || !owner.is_live() {
                return;
            }
            scope.emit(TextViewEvent::MarkPress(TextViewMarkPressEvent {
                id: id.clone(),
                modifiers: press.modifiers,
            }));
        }
    }

    fn source(&self, el: Text, segments: Vec<nsh_core::TextSourceSegment>) -> Text {
        let source_id = self.props.source_id;
        let source_offset = self.props.source_offset;
        el.text_source(move || {
            source_id.get().map(|id| {
                let offset = source_offset.get();
                let mut segments = segments.clone();
                for segment in &mut segments {
                    segment.source_start = segment.source_start.saturating_add(offset);
                    segment.source_end = segment.source_end.saturating_add(offset);
                }
                std::sync::Arc::new(nsh_core::TextSource::Mapped {
                    id: id.to_string().into(),
                    segments,
                })
            })
        })
    }

    fn source_live(&self, el: Text, code: Memo<CodeBlock>) -> Text {
        let source_id = self.props.source_id;
        let source_offset = self.props.source_offset;
        el.text_source(move || {
            source_id.get().map(|id| {
                let offset = source_offset.get();
                let mut segments = code.with(|c| c.source.clone());
                for segment in &mut segments {
                    segment.source_start = segment.source_start.saturating_add(offset);
                    segment.source_end = segment.source_end.saturating_add(offset);
                }
                std::sync::Arc::new(nsh_core::TextSource::Mapped {
                    id: id.to_string().into(),
                    segments,
                })
            })
        })
    }

    fn block(
        &self,
        block: Memo<Block>,
        key: String,
        tail: Memo<bool>,
        before: Memo<Before>,
    ) -> AnyElement {
        if matches!(block.get_untracked(), Block::CodeBlock(_)) {
            let code = computed(move || match block.get() {
                Block::CodeBlock(code) => code,
                _ => unreachable!(),
            });
            let render = self.props.render_code_block;
            let cx = self.clone();
            return dynamic(move || match render.get() {
                Some(render) => {
                    let key = format!("code:{key}");
                    let cx = cx.clone();
                    dynamic(move || {
                        let code = code.get();
                        cx.attachment(
                            render.render(key.clone(), code.clone()).into_element(),
                            &code.source,
                        )
                    })
                    .into_element()
                }
                None => untracked(|| cx.code_block(code, &key, tail)),
            })
            .into_element();
        }
        match block.get_untracked() {
            Block::Blockquote { alert, .. } => {
                let children = computed(move || match block.get() {
                    Block::Blockquote { children, .. } => children,
                    _ => unreachable!(),
                });
                if let Some(alert) = alert {
                    if is_terminal() {
                        let (part, glyph) = alert_part_glyph(alert);
                        let tint = move || alert_color(alert);
                        let icon = text(glyph)
                            .flex_none()
                            .select_none()
                            .font_weight(FontWeight::BOLD)
                            .text_color(tint);
                        let band = view()
                            .flex_row()
                            .flex_1()
                            .min_w(px(0.0))
                            .px(crate::terminal::cell_width())
                            .bg(move || tint().opacity(0.12))
                            .border_l(px(1.0))
                            .border_color(tint)
                            .child(self.part(icon, Part::AlertIcon))
                            .child(self.blocks(
                                view().flex_col().flex_1().min_w(px(0.0)),
                                children,
                                key,
                                tail,
                            ));
                        return view()
                            .flex_row()
                            .child(self.parts(band, &[Part::Blockquote, Part::Alert, part]))
                            .into_element();
                    }
                    let column = self.blocks(
                        view().flex_col().flex_1().gap(px(BLOCK_GAP)),
                        children,
                        key,
                        tail,
                    );
                    return self.alert_frame(alert).child(column).into_element();
                }
                if is_terminal() {
                    let quote = crate::terminal::quoted(
                        self.blocks(
                            view()
                                .flex_col()
                                .flex_1()
                                .text_color(move || theme().muted_foreground),
                            children,
                            key,
                            tail,
                        ),
                    );
                    return self.part(quote, Part::Blockquote).into_element();
                }
                let column = self.blocks(
                    view().flex_col().flex_1().gap(px(BLOCK_GAP)),
                    children,
                    key,
                    tail,
                );
                return self
                    .part(
                        view()
                            .flex_col()
                            .border_s(px(2.0))
                            .border_color(strong_border)
                            .ps(px(BODY_SIZE * 0.9))
                            .text_color(move || theme().foreground.opacity(0.8)),
                        Part::Blockquote,
                    )
                    .child(column)
                    .into_element();
            }
            Block::Table(_) => {
                let table_shape = computed(move || block.with(regular_table_shape));
                let cx = self.clone();
                let key = key.clone();
                return dynamic(move || {
                    let mut current = cx.refresh();
                    if !is_terminal()
                        && (cx.props.options.get().streaming || cx.stream.has_backlog.get())
                        && current.render_table_actions.is_none()
                        && let Some((columns, align)) = table_shape.get()
                    {
                        return current.streaming_grid(block, &key, tail, columns, align);
                    }
                    current.list_depth = std::cell::Cell::new(cx.list_depth.get());
                    current.line = std::cell::Cell::new(cx.line.get());
                    current.stream_frame = cx.active_reveal_frame();
                    if current.stream_frame.is_some() {
                        current
                            .stream_offset
                            .set(cx.stream_block_start.map_or(0, |s| s.get()));
                    }
                    current
                        .image_offset
                        .set(cx.image_block_start.map_or(0, |s| s.get()));
                    let el = current.leaf(&block.get(), &key, tail.get(), before.get());
                    if tail.get() && current.caret.is_some() && !current.caret_placed.get() {
                        view()
                            .flex_col()
                            .__pass_position(true)
                            .child(el)
                            .child(current.caret_after(current.chrome(text("")), true))
                            .into_element()
                    } else {
                        el
                    }
                })
                .into_element();
            }
            Block::List { .. } if self.list_depth.get() == 0 => {
                let shown = ShownRuns::default();
                let cx = self.clone();
                let props = cx.props;
                let typed_empty = cx.typed.is_empty();
                let stream_backlog = cx.stream.has_backlog;
                let list_shape = computed(move || {
                    if is_terminal()
                        || !(props.options.with(|o| o.streaming) || stream_backlog.get())
                    {
                        return None;
                    }
                    block.with(|b| match b {
                        Block::List {
                            ordered,
                            start,
                            loose,
                            items,
                        } if b.tasks() == 0 && !items.is_empty() => {
                            Some((*ordered, *start, *loose))
                        }
                        _ => None,
                    })
                });
                let should_defer = computed(move || {
                    !(props.options.get().streaming || stream_backlog.get())
                        && !is_terminal()
                        && props.streaming_caret.get().is_none()
                        && typed_empty
                        && props.classes.get() == TextViewClasses::default()
                        && !props.styles.with(TextViewStyles::changes_copy)
                        && block.with(|b| {
                            matches!(b, Block::List { items, .. } if items.len() >= 6 * DEFERRED_RUN)
                        })
                });
                return dynamic(move || {
                    if let Some(shape) = list_shape.get() {
                        let current = cx.refresh();
                        return current.streaming_list(block, &key, tail, shape);
                    }
                    if should_defer.get() {
                        let current = cx.refresh();
                        current
                            .image_offset
                            .set(cx.image_block_start.map_or(0, |s| s.get()));
                        if let Some(list) = current.deferred_list(block, &key, tail.get(), &shown) {
                            return list;
                        }
                    }
                    cx.list(block, key.clone(), tail)
                })
                .into_element();
            }
            Block::List { .. } => return self.list(block, key, tail),
            Block::Details { open, .. } => {
                let shown = self.choices.signal(&key, open);
                let prop_open = computed(move || match block.get() {
                    Block::Details { open, .. } => open,
                    _ => unreachable!(),
                });
                let sync_choices = self.choices.clone();
                let sync_key = key.clone();
                effect(move || {
                    let open = prop_open.get();
                    if !sync_choices.has(&sync_key) {
                        shown.set(open);
                    }
                });
                let choices = self.choices.clone();
                let choice_key = key.clone();
                let children = computed(move || match block.get() {
                    Block::Details { children, .. } => children,
                    _ => unreachable!(),
                });
                let cx = self.clone();
                let summary_cx = self.clone();
                let summary_key = key.clone();
                return self
                    .part(view().flex_col().gap(px(ITEM_GAP * 2.0)), Part::Details)
                    .child(
                        self.part(
                            view()
                                .flex_row()
                                .role(AccessibilityRole::Button)
                                .focusable(true)
                                .accessibility_state(move || AccessibilityState {
                                    expanded: Some(shown.get()),
                                    ..AccessibilityState::default()
                                })
                                .on_press(move || {
                                    let value = !shown.get_untracked();
                                    shown.set(value);
                                    choices.set(&choice_key, value);
                                }),
                            Part::Summary,
                        )
                        .child(
                            self.part(
                                text(move || if shown.get() { "▾ " } else { "▸ " })
                                    .select_none()
                                    .text_color(move || theme().muted_foreground),
                                Part::SummaryMarker,
                            ),
                        )
                        .child(dynamic(move || match block.get() {
                            Block::Details { summary, .. } => {
                                let mut cur = summary_cx.clone();
                                cur.stream_frame = summary_cx.active_reveal_frame();
                                if cur.stream_frame.is_some() {
                                    cur.stream_offset
                                        .set(summary_cx.stream_block_start.map_or(0, |s| s.get()));
                                }
                                cur.image_offset
                                    .set(summary_cx.image_block_start.map_or(0, |s| s.get()));
                                cur.paragraph(&summary, &summary_key, false).into_element()
                            }
                            _ => unreachable!(),
                        })),
                    )
                    .child(dynamic(move || {
                        shown.get().then(|| {
                            let mut body_cx = cx.clone();
                            if let Some(parent_start) = cx.stream_block_start {
                                body_cx.stream_block_start = Some(computed(move || {
                                    let summary_len = block.with(|b| match b {
                                        Block::Details { summary, .. } => {
                                            super::stream::inlines_char_count(summary)
                                        }
                                        _ => 0,
                                    });
                                    parent_start.get() + summary_len
                                }));
                            }
                            if let Some(parent_img) = cx.image_block_start {
                                body_cx.image_block_start = Some(computed(move || {
                                    let summary_imgs = block.with(|b| match b {
                                        Block::Details { summary, .. } => {
                                            previewable_images_in_inlines(summary)
                                        }
                                        _ => 0,
                                    });
                                    parent_img.get().saturating_add(summary_imgs)
                                }));
                            }
                            body_cx.blocks(
                                view().flex_col().gap(px(BLOCK_GAP)),
                                children,
                                key.clone(),
                                tail,
                            )
                        })
                    }))
                    .into_element();
            }
            Block::Custom(_) => {
                let node = computed(move || match block.get() {
                    Block::Custom(node) => node,
                    _ => unreachable!(),
                });
                return self.custom(node, key, tail);
            }
            _ => {}
        }
        let cx = self.clone();
        dynamic(move || {
            let mut current = cx.refresh();
            current.list_depth = std::cell::Cell::new(cx.list_depth.get());
            current.line = std::cell::Cell::new(cx.line.get());
            current.stream_frame = cx.active_reveal_frame();
            if current.stream_frame.is_some() {
                current
                    .stream_offset
                    .set(cx.stream_block_start.map_or(0, |s| s.get()));
            }
            current
                .image_offset
                .set(cx.image_block_start.map_or(0, |s| s.get()));
            let el = current.leaf(&block.get(), &key, tail.get(), before.get());
            if tail.get() && current.caret.is_some() && !current.caret_placed.get() {
                view()
                    .flex_col()
                    .__pass_position(true)
                    .child(el)
                    .child(current.caret_after(current.chrome(text("")), true))
                    .into_element()
            } else {
                el
            }
        })
        .into_element()
    }

    fn custom(&self, node: Memo<CustomNode>, key: String, tail: Memo<bool>) -> AnyElement {
        let fallback = signal(true);
        let plugins = self.plugins.clone();
        let render = self.props.render_custom;
        let hook_cx = self.clone();
        let hook_key = key.clone();
        let hook = dynamic(move || {
            let render = render.get();
            let el = if plugins.is_empty() && render.is_none() {
                None
            } else {
                let node = node.get();
                plugins
                    .render(&node)
                    .or_else(|| {
                        render.map(|render| {
                            render
                                .render(format!("custom:{hook_key}"), node.clone())
                                .into_element()
                        })
                    })
                    .map(|el| hook_cx.attachment(el, &node.source))
            };
            fallback.set(el.is_none());
            el
        });
        let children = computed(move || node.with(|node| node.children.clone()));
        let has_children = computed(move || children.with(|children| !children.is_empty()));
        let native_cx = self.clone();
        let native = when(
            move || fallback.get(),
            move || {
                let cx = native_cx.clone();
                let key = key.clone();
                dynamic(move || {
                    if has_children.get() {
                        untracked(|| {
                            cx.blocks(
                                view().flex_col().gap(px(BLOCK_GAP)),
                                children,
                                key.clone(),
                                tail,
                            )
                        })
                        .into_element()
                    } else {
                        let cx = cx.clone();
                        let key = key.clone();
                        dynamic(move || {
                            let node = node.get();
                            if !node.content.is_empty() {
                                cx.paragraph(&node.content, &key, tail.get()).into_element()
                            } else {
                                cx.caret_after(
                                    cx.source(
                                        text(node.text.clone())
                                            .when(cx.selectable, |t| t.select_text()),
                                        node.source.clone(),
                                    ),
                                    tail.get(),
                                )
                                .into_element()
                            }
                        })
                        .into_element()
                    }
                })
            },
        );
        self.part(view().flex_col().child(hook).child(native), Part::Custom)
            .into_element()
    }

    /// A custom render's single actual Text attachment has one canonical atom.
    fn attachment(&self, el: AnyElement, segments: &[nsh_core::TextSourceSegment]) -> AnyElement {
        let Some(start) = segments.iter().map(|s| s.source_start).min() else {
            return el;
        };
        let end = segments.iter().map(|s| s.source_end).max().unwrap_or(start);
        self.source(
            text("")
                .when(self.selectable, |t| t.select_text())
                .child(el),
            vec![nsh_core::TextSourceSegment {
                start: 0,
                end: 1,
                source_start: start,
                source_end: end,
                kind: nsh_core::TextSourceKind::Replacement,
            }],
        )
        .into_element()
    }

    /// `el`, the text of `content`, kept for `revealRange` when it
    /// holds search matches.
    fn holding_matches<E: Element>(&self, el: E, content: &[Inline]) -> E {
        fn indices(inlines: &[Inline], out: &mut Vec<u32>) {
            for inline in inlines {
                match inline {
                    Inline::SearchMatch { index, .. } => out.push(*index),
                    Inline::Source { content, .. }
                    | Inline::Strong { content }
                    | Inline::Emphasis { content }
                    | Inline::Strikethrough { content }
                    | Inline::Underline { content }
                    | Inline::Highlight { content, .. }
                    | Inline::TextStyle { content, .. }
                    | Inline::Superscript { content }
                    | Inline::Subscript { content }
                    | Inline::Small { content }
                    | Inline::CodeMarked { content }
                    | Inline::Link { content, .. } => indices(content, out),
                    _ => {}
                }
            }
        }
        let mut held = Vec::new();
        indices(content, &mut held);
        self.holding_match_indices(el, held)
    }

    fn holding_match_indices<E: Element>(&self, el: E, held: Vec<u32>) -> E {
        if held.is_empty() {
            return el;
        }
        let target = element_ref();
        let found = self.found.clone();
        found.borrow_mut().extend(held.iter().map(|&i| (i, target)));
        cleanup(move || {
            let mut map = found.borrow_mut();
            for i in held {
                if map.get(&i) == Some(&target) {
                    map.remove(&i);
                }
            }
        });
        el.element_ref(&target)
    }

    fn footnotes(&self, footnotes: Memo<Vec<super::Footnote>>) -> AnyElement {
        let note_image_offsets = computed(move || {
            footnotes.with(|list| {
                let mut out = Vec::with_capacity(list.len() + 1);
                let mut acc = 0u32;
                out.push(0);
                for note in list {
                    for b in &note.children {
                        acc = acc.saturating_add(previewable_images_in_block(b));
                    }
                    out.push(acc);
                }
                out
            })
        });
        let cx = self.clone();
        self.part(
            view()
                .flex_col()
                .gap(px(4.0))
                .text_size(px(SMALL_SIZE))
                .line_height(px(SMALL_SIZE * 1.6))
                .text_color(move || theme().muted_foreground),
            Part::Footnotes,
        )
        .child(each(
            footnotes,
            |note: &super::Footnote| note.label.clone(),
            move |note, note_index| {
                let children = computed(move || note.get().children);
                let key = format!("f{}", note.get_untracked().index);
                let mut cx = cx.clone();
                if let Some(parent_img) = cx.image_block_start {
                    cx.image_block_start = Some(computed(move || {
                        let idx = note_index.get();
                        parent_img.get().saturating_add(
                            note_image_offsets.with(|o| o.get(idx).copied().unwrap_or(0)),
                        )
                    }));
                }
                cx.choices = cx.choices.for_footnote(note.get_untracked().label);
                cx.part(view().flex_row().gap(px(6.0)), Part::Footnote)
                    .child(cx.part(
                        text(move || format!("{}.", note.get().index)).select_none(),
                        Part::FootnoteLabel,
                    ))
                    .child(cx.with_line(SMALL_SIZE * 1.6, || {
                        cx.blocks(
                            view().flex_col().flex_1().gap(px(4.0)),
                            children,
                            key,
                            computed(|| false),
                        )
                    }))
            },
        ))
        .into_element()
    }

    fn blocks<E: ParentElement + Styled>(
        &self,
        column: E,
        blocks: Memo<Vec<Block>>,
        key: String,
        tail: Memo<bool>,
    ) -> E {
        let rows = computed(move || {
            let terminal = is_terminal();
            blocks
                .get()
                .into_iter()
                .enumerate()
                .filter(|(_, b)| !terminal || !blank_in_terminal(b))
                .collect::<Vec<_>>()
        });
        let child_offsets = computed(move || {
            blocks.with(|list| {
                let mut out = Vec::with_capacity(list.len() + 1);
                let mut acc = 0usize;
                out.push(0);
                for b in list {
                    acc += super::stream::block_char_count(b);
                    out.push(acc);
                }
                out
            })
        });
        let child_image_offsets = computed(move || {
            blocks.with(|list| {
                let mut out = Vec::with_capacity(list.len() + 1);
                let mut acc = 0u32;
                out.push(0);
                for b in list {
                    acc = acc.saturating_add(previewable_images_in_block(b));
                    out.push(acc);
                }
                out
            })
        });
        let cx = self.clone();
        let empty_caret_cx = self.clone();
        column
            .child(each(
                rows,
                |(i, block): &(usize, Block)| (*i, row_kind(block)),
                move |item, index| {
                    let block = computed(move || item.get().1);
                    let before = computed(move || match index.get() {
                        0 => Before::Nothing,
                        i => rows.with(|r| Before::of(r.get(i - 1).map(|(_, b)| b))),
                    });
                    let last =
                        computed(move || tail.get() && index.get() + 1 == rows.with(Vec::len));
                    let raw_index = item.get_untracked().0;
                    let mut child_cx = cx.clone();
                    if let Some(parent_start) = cx.stream_block_start {
                        child_cx.stream_block_start = Some(computed(move || {
                            parent_start.get()
                                + child_offsets.with(|o| o.get(raw_index).copied().unwrap_or(0))
                        }));
                    }
                    if let Some(parent_img) = cx.image_block_start {
                        child_cx.image_block_start = Some(computed(move || {
                            parent_img.get().saturating_add(
                                child_image_offsets
                                    .with(|o| o.get(raw_index).copied().unwrap_or(0)),
                            )
                        }));
                    }
                    let el = child_cx.block(block, format!("{key}.{raw_index}"), last, before);
                    let list_depth = cx.list_depth.get();
                    view()
                        .flex_col()
                        .__pass_position(true)
                        .child(dynamic(move || {
                            (is_terminal() && list_depth == 0 && index.get() > 0)
                                .then(|| view().h(crate::terminal::cell_height()))
                        }))
                        .child(el)
                },
            ))
            .child(dynamic(move || {
                (tail.get() && rows.with(Vec::is_empty))
                    .then(|| {
                        let current = empty_caret_cx.refresh();
                        current
                            .caret
                            .is_some()
                            .then(|| current.caret_after(current.chrome(text("")), true))
                    })
                    .flatten()
            }))
    }

    fn list_column(&self, ordered: bool) -> View {
        let kind = if ordered {
            Part::OrderedList
        } else {
            Part::UnorderedList
        };
        self.parts(view().flex_col().gap(px(ITEM_GAP)), &[Part::List, kind])
    }

    fn list_static_item(
        &self,
        (ordered, start, loose, indent): (bool, u32, bool, ListIndent),
        item: &ListItem,
        (i, total, depth): (usize, usize, u8),
        item_key: &str,
        last: bool,
    ) -> View {
        let task = item.checked.is_some();
        let done = item.checked == Some(true);
        let address = task.then(|| self.choices.address(item_key));
        let marker = self.list_marker((ordered, start, total, i), item, address.as_ref(), depth);
        let (before, inside) = if task {
            (Some(marker), None)
        } else {
            (None, Some(marker))
        };
        let mut container = view()
            .flex_col()
            .flex_1()
            .gap(px(if loose { BLOCK_GAP } else { ITEM_GAP }))
            .when(done, |v| {
                v.text_color(move || theme().muted_foreground)
                    .line_through()
                    .text_decoration_color(move || theme().muted_foreground.opacity(0.6))
            })
            .child(inside);
        let mut item_cx = self.clone();
        item_cx.list_depth = std::cell::Cell::new(depth.saturating_add(1));
        item_cx.in_done = InheritedDone::Static(done);
        let all_static = item.children.iter().all(|b| {
            matches!(
                b,
                Block::Paragraph { .. }
                    | Block::Heading { .. }
                    | Block::Math { .. }
                    | Block::Rule
                    | Block::List { .. }
            ) && b.tasks() == 0
        });
        let content = if all_static {
            let count = item.children.len();
            for (ci, child) in item.children.iter().enumerate() {
                let child_key = format!("{item_key}.{ci}");
                let child_last = last && ci + 1 == count;
                let before = if ci == 0 {
                    Before::Nothing
                } else {
                    Before::of(Some(&item.children[ci - 1]))
                };
                match child {
                    Block::Paragraph { .. }
                    | Block::Heading { .. }
                    | Block::Math { .. }
                    | Block::Rule => {
                        container =
                            container.child(item_cx.leaf(child, &child_key, child_last, before));
                    }
                    Block::List {
                        ordered,
                        start,
                        loose,
                        items,
                    } => {
                        let nested =
                            item_cx
                                .list_column(*ordered)
                                .children(item_cx.list_static_rows(
                                    (*ordered, *start, *loose),
                                    items,
                                    &child_key,
                                    child_last,
                                    0..items.len(),
                                ));
                        container = container.child(nested);
                    }
                    _ => unreachable!(),
                }
            }
            self.image_offset.set(item_cx.image_offset.get());
            container
        } else {
            if last {
                self.caret_placed.set(true);
            }
            let item_start = self.image_offset.get();
            let item_imgs = item.children.iter().fold(0u32, |acc, child| {
                acc.saturating_add(previewable_images_in_block(child))
            });
            self.image_offset.set(item_start.saturating_add(item_imgs));
            item_cx.image_block_start = Some(computed(move || item_start));
            let children = item.children.clone();
            let children_memo = computed(move || children.clone());
            let last_memo = computed(move || last);
            item_cx.blocks(container, children_memo, item_key.to_owned(), last_memo)
        };
        let row = self.in_done.reset_nested(view().flex_row()).map(|v| {
            if task {
                v.gap(px(8.0)).ps(px(1.5))
            } else {
                match indent {
                    ListIndent::Static(indent) => v.ps(px(indent)),
                    ListIndent::Reactive(indent) => v.ps(move || px(indent.get())),
                }
            }
        });
        self.part(row, Part::ListItem)
            .child(before)
            .child(self.part(content, Part::ListItemContent))
    }

    fn list_static_rows(
        &self,
        (ordered, start, loose): (bool, u32, bool),
        items: &[ListItem],
        key: &str,
        tail: bool,
        range: std::ops::Range<usize>,
    ) -> Vec<View> {
        let total = items.len();
        let depth = self.list_depth.get();
        let indent = ListIndent::Static(list_indent(ordered, start, total));
        range
            .map(|i| {
                self.list_static_item(
                    (ordered, start, loose, indent),
                    &items[i],
                    (i, total, depth),
                    &format!("{key}.{i}"),
                    tail && i + 1 == total,
                )
            })
            .collect()
    }

    /// Keep the column and the items of a list mounted while its last item
    /// is being written: an item is made again only when it changes, or
    /// when it stops being the last. Lists with tasks (whose boxes number
    /// the document's tasks) and terminals (whose numbers align to the
    /// widest) use the general renderer.
    fn streaming_list(
        &self,
        block: Memo<Block>,
        key: &str,
        tail: Memo<bool>,
        shape: (bool, u32, bool),
    ) -> AnyElement {
        let cache = std::cell::RefCell::new(ListItemCache::default());
        let items = computed(move || {
            let last = tail.get();
            block.with(|b| {
                let Block::List { items, .. } = b else {
                    return Vec::new();
                };
                cache.borrow_mut().update(items, last)
            })
        });
        let item_offsets = computed(move || {
            block.with(|b| match b {
                Block::List { items, .. } => {
                    let mut out = Vec::with_capacity(items.len() + 1);
                    let mut acc = 0usize;
                    out.push(0);
                    for it in items {
                        acc += it
                            .children
                            .iter()
                            .map(super::stream::block_char_count)
                            .sum::<usize>();
                        out.push(acc);
                    }
                    out
                }
                _ => vec![0],
            })
        });
        let first_active_item = computed({
            let cx = self.clone();
            move || {
                if !cx.stream_active.is_some_and(|a| a.get()) {
                    return None;
                }
                cx.stream.frame.get()?;
                let base = cx.stream_block_start.map_or(0, |s| s.get());
                let settled = cx.stream.settled_before().saturating_sub(base);
                item_offsets.with(|offsets| {
                    let count = offsets.len().saturating_sub(1);
                    if count == 0 {
                        return None;
                    }
                    let idx = offsets[1..].partition_point(|&end| end <= settled);
                    (idx < count).then_some(idx)
                })
            }
        });
        let indent = computed(move || {
            block.with(|b| match b {
                Block::List {
                    ordered,
                    start,
                    items,
                    ..
                } => list_indent(*ordered, *start, items.len()),
                _ => LIST_INDENT,
            })
        });
        let item_image_offsets = computed(move || {
            block.with(|b| match b {
                Block::List { items, .. } => {
                    let mut out = Vec::with_capacity(items.len() + 1);
                    let mut acc = 0u32;
                    out.push(0);
                    for it in items {
                        for child in &it.children {
                            acc = acc.saturating_add(previewable_images_in_block(child));
                        }
                        out.push(acc);
                    }
                    out
                }
                _ => vec![0],
            })
        });
        let key = key.to_owned();
        let depth = self.list_depth.get();
        let cx = self.clone();
        let rows = each(
            items,
            |r| r.index,
            move |item, _| {
                let r_index = item.with_untracked(|r| r.index);
                let item_active = computed(move || {
                    first_active_item
                        .get()
                        .is_some_and(|first| r_index >= first)
                });
                let base_img = cx.image_block_start;
                let item_img_start = computed(move || {
                    base_img.map_or(0, |s| s.get()).saturating_add(
                        item_image_offsets.with(|o| o.get(r_index).copied().unwrap_or(0)),
                    )
                });
                let cx = cx.clone();
                let key = key.clone();
                dynamic(move || {
                    let mut item_cx = cx.clone();
                    if item_active.get() {
                        item_cx.stream_frame = cx.stream.frame.get();
                        let base = cx.stream_block_start.map_or(0, |s| s.get());
                        let start =
                            base + item_offsets.with(|o| o.get(r_index).copied().unwrap_or(0));
                        item_cx.stream_offset.set(start);
                    } else {
                        item_cx.stream_frame = None;
                    }
                    item_cx.image_block_start = Some(item_img_start);
                    item_cx.image_offset.set(item_img_start.get());
                    item.with(|r| {
                        if r.tail {
                            item_cx.caret_placed.set(false);
                        }
                        let el = item_cx.list_static_item(
                            (shape.0, shape.1, shape.2, ListIndent::Reactive(indent)),
                            &r.item,
                            (r.index, r.index + 1, depth),
                            &format!("{key}.{}", r.index),
                            r.tail,
                        );
                        if r.tail && item_cx.caret.is_some() && !item_cx.caret_placed.get() {
                            return view()
                                .flex_col()
                                .__pass_position(true)
                                .child(el)
                                .child(item_cx.caret_after(item_cx.chrome(text("")), true))
                                .into_element();
                        }
                        el.into_element()
                    })
                })
            },
        );
        self.list_column(shape.0).child(rows).into_element()
    }

    /// A long static list whose middle runs wait until scrolled near them.
    fn deferred_list(
        &self,
        block_memo: Memo<Block>,
        key: &str,
        tail: bool,
        shown: &ShownRuns,
    ) -> Option<AnyElement> {
        const RUN: usize = DEFERRED_RUN;
        let block = Rc::new(block_memo.get());
        let Block::List {
            ordered,
            start,
            loose,
            items,
        } = &*block
        else {
            return None;
        };
        if items.len() < 6 * RUN
            || is_terminal()
            || self.caret.is_some()
            || !self.typed.is_empty()
            || self.props.classes.get() != TextViewClasses::default()
            || self.props.styles.with(TextViewStyles::changes_copy)
        {
            return None;
        }
        let shape = (*ordered, *start, *loose);
        let count = items.len();
        let key = Rc::<str>::from(key);
        let context = Rc::new(self.clone());
        let mut column = self.list_column(*ordered);
        column = column.children(self.list_static_rows(shape, items, &key, false, 0..1));
        for from in (1..count - 1).step_by(RUN) {
            let end = (from + RUN).min(count - 1);
            let plain = items[from..end].iter().all(|item| {
                let [Block::Paragraph { content, .. }] = &item.children[..] else {
                    return false;
                };
                item.checked.is_none() && copyable_inlines(content)
            });
            if !plain {
                column =
                    column.children(self.list_static_rows(shape, items, &key, false, from..end));
                continue;
            }
            let revealed = shown.run(from);
            let block = block.clone();
            let cx = context.clone();
            let key = key.clone();
            let lines = end - from;
            let shown = shown.clone();
            column = column.child(dynamic(move || {
                if revealed.get() {
                    let Block::List { items, .. } = &*block else {
                        unreachable!()
                    };
                    return cx
                        .list_static_rows(shape, items, &key, false, from..end)
                        .into_iter()
                        .map(IntoElement::into_element)
                        .collect();
                }
                // Plain texts supply wrapping and the complete copy until
                // the parent's overscan reaches this run. The probe asks for the rows once, after this render: a
                // render writes no state.
                let asked = std::cell::Cell::new(false);
                let shown = shown.clone();
                let probe = list(1, move |_| {
                    if !asked.replace(true) {
                        shown.show(from);
                    }
                    view()
                })
                .viewport(ListViewport::Parent)
                .estimated_item_size(px(
                    lines as f32 * (BODY_SIZE * BODY_LINE + ITEM_GAP) - ITEM_GAP
                ))
                .absolute()
                .inset_0()
                .pointer_events(PointerEvents::None);
                // A text a row: laid out as the rows are (each its own
                // line box, so rounded as theirs; the gaps between them;
                // bold and code runs as wide as theirs), so showing them
                // moves nothing after the run. Its characters are the
                // copy's, the marker and the item's text.
                let Block::List { items, .. } = &*block else {
                    unreachable!()
                };
                let (ordered, start, _) = shape;
                let rows = items[from..end].iter().enumerate().map(|(i, item)| {
                    let [Block::Paragraph { content, .. }] = &item.children[..] else {
                        unreachable!()
                    };
                    let mut plain = String::new();
                    super::document::inline_text(content, &mut plain);
                    let marker = if ordered {
                        std::borrow::Cow::Owned(format!("{}.", start as usize + from + i))
                    } else {
                        std::borrow::Cow::Borrowed(bullet(0))
                    };
                    // Match `nsh_core::selection::marker_of` and `SelectionModel`:
                    // copies prepend markers up to 4 chars, and an empty item has no
                    // selected characters to take one.
                    let marker = if !plain.is_empty() && marker.chars().count() <= 4 {
                        format!("{marker} ")
                    } else {
                        String::new()
                    };
                    text("")
                        .when(!marker.is_empty(), |t| t.child(text(marker)))
                        .children(cx.inlines(content, &format!("{key}.{}.0", from + i)))
                        .when(cx.selectable, |t| t.select_text())
                });
                vec![
                    view()
                        .flex_col()
                        .gap(px(ITEM_GAP))
                        .ps(px(list_indent(ordered, start, items.len())))
                        .children(rows)
                        .child(probe)
                        .into_element(),
                ]
            }));
        }
        Some(
            column
                .children(self.list_static_rows(shape, items, &key, tail, count - 1..count))
                .into_element(),
        )
    }

    fn list(&self, block: Memo<Block>, key: String, tail: Memo<bool>) -> AnyElement {
        let items = computed(move || match block.get() {
            Block::List { items, .. } => items.into_iter().enumerate().collect::<Vec<_>>(),
            _ => unreachable!(),
        });
        let item_image_offsets = computed(move || {
            items.with(|list| {
                let mut out = Vec::with_capacity(list.len() + 1);
                let mut acc = 0u32;
                out.push(0);
                for (_, item) in list {
                    for b in &item.children {
                        acc = acc.saturating_add(previewable_images_in_block(b));
                    }
                    out.push(acc);
                }
                out
            })
        });
        let ordered = matches!(block.get_untracked(), Block::List { ordered: true, .. });
        let indent = computed(move || {
            block.with(|b| match b {
                Block::List {
                    ordered,
                    start,
                    items,
                    ..
                } => list_indent(*ordered, *start, items.len()),
                _ => LIST_INDENT,
            })
        });
        let kind = if ordered {
            Part::OrderedList
        } else {
            Part::UnorderedList
        };
        let depth = self.list_depth.get();
        let cx = self.clone();
        let empty_caret_cx = self.clone();
        self.parts(view().flex_col().gap(px(ITEM_GAP)), &[Part::List, kind])
            .child(each(
                items,
                |(i, item): &(usize, ListItem)| (*i, item.checked.is_some()),
                move |item, index| {
                    let key = format!("{key}.{}", item.get_untracked().0);
                    let task = item.get_untracked().1.checked.is_some();
                    let done = task.then(|| computed(move || item.get().1.checked == Some(true)));
                    let terminal = is_terminal();
                    let children = computed(move || item.get().1.children);
                    let last =
                        computed(move || tail.get() && index.get() + 1 == items.with(Vec::len));
                    let raw_item_index = item.get_untracked().0;
                    let mut child_cx = cx.clone();
                    if let Some(parent_img) = cx.image_block_start {
                        child_cx.image_block_start = Some(computed(move || {
                            parent_img.get().saturating_add(
                                item_image_offsets
                                    .with(|o| o.get(raw_item_index).copied().unwrap_or(0)),
                            )
                        }));
                    }
                    child_cx.list_depth = std::cell::Cell::new(depth.saturating_add(1));
                    child_cx.in_done =
                        done.map_or(InheritedDone::Static(false), InheritedDone::Reactive);
                    let address = task.then(|| cx.choices.address(&key));
                    let marker_cx = cx.clone();
                    let marker = dynamic(move || {
                        let (ordered, start, total) = match block.get() {
                            Block::List {
                                ordered,
                                start,
                                items,
                                ..
                            } => (ordered, start, items.len()),
                            _ => unreachable!(),
                        };
                        marker_cx.list_marker(
                            (ordered, start, total, index.get()),
                            &item.get().1,
                            address.as_ref(),
                            depth,
                        )
                    })
                    .into_element();
                    let (before, inside) = if task || terminal {
                        (Some(marker), None)
                    } else {
                        (None, Some(marker))
                    };
                    let content = child_cx.blocks(
                        view()
                            .flex_col()
                            .flex_1()
                            .gap(move || {
                                px(match block.get() {
                                    Block::List { loose: true, .. } => BLOCK_GAP,
                                    _ => ITEM_GAP,
                                })
                            })
                            .when_some(done, |v, done| {
                                v.style_when(done, |s| {
                                    s.text_color(move || theme().muted_foreground)
                                        .line_through()
                                        .text_decoration_color(move || {
                                            theme().muted_foreground.opacity(0.6)
                                        })
                                })
                            })
                            .child(inside),
                        children,
                        key,
                        last,
                    );
                    let row = cx.in_done.reset_nested(view().flex_row()).map(|v| {
                        if terminal {
                            v
                        } else if task {
                            v.gap(px(8.0)).ps(px(1.5))
                        } else {
                            v.ps(move || px(indent.get()))
                        }
                    });
                    cx.part(row, Part::ListItem)
                        .child(before)
                        .child(cx.part(content, Part::ListItemContent))
                },
            ))
            .child(dynamic(move || {
                (tail.get() && items.with(Vec::is_empty))
                    .then(|| {
                        let current = empty_caret_cx.refresh();
                        current
                            .caret
                            .is_some()
                            .then(|| current.caret_after(current.chrome(text("")), true))
                    })
                    .flatten()
            }))
            .into_element()
    }

    fn list_marker(
        &self,
        (ordered, start, total, index): (bool, u32, usize, usize),
        item: &ListItem,
        address: Option<&ChoiceAddress>,
        depth: u8,
    ) -> AnyElement {
        let terminal = is_terminal();
        let task_action = |checked: bool| {
            let mut label = String::new();
            if let Some(Block::Paragraph { content, .. }) = item.children.first() {
                super::document::inline_text(content, &mut label);
            }
            let document = self.choices.document;
            let address = address.expect("task marker has a document address").clone();
            let scope = self.scope;
            (label, move || {
                if let Some(index) = document.with_untracked(|d| task_index(d, &address)) {
                    scope.emit(TextViewEvent::TaskPress(TextViewTaskPressEvent {
                        index,
                        checked: !checked,
                    }));
                }
            })
        };
        match item.checked {
            Some(checked) if terminal => {
                let (label, press) = task_action(checked);
                let mut parts = vec![Part::ListMarker, Part::TaskMarker];
                if checked {
                    parts.push(Part::TaskMarkerChecked);
                }
                let marker = text(if checked { "☑ " } else { "☐ " })
                    .flex_none()
                    .select_none()
                    .text_color(move || match checked {
                        true => AdaptiveColor::from(crate::terminal::ACCENT),
                        false => theme().muted_foreground,
                    })
                    .role(AccessibilityRole::Checkbox)
                    .label(label)
                    .on_press(press)
                    .accessibility_state(AccessibilityState {
                        checked: Some(if checked {
                            nsh_core::Checked::True
                        } else {
                            nsh_core::Checked::False
                        }),
                        ..AccessibilityState::default()
                    });
                self.parts(marker, &parts).into_element()
            }
            None if terminal => {
                let digits =
                    decimal_digits((start as usize).saturating_add(total.saturating_sub(1)));
                let marker = if ordered {
                    format!("{:>digits$}. ", start as usize + index)
                } else {
                    format!("{} ", bullet(depth))
                };
                let marker = text(marker)
                    .flex_none()
                    .select_none()
                    .text_color(move || theme().muted_foreground);
                self.part(marker, Part::ListMarker).into_element()
            }
            Some(checked) => {
                let (label, press) = task_action(checked);
                let mut parts = vec![Part::ListMarker, Part::TaskMarker];
                if checked {
                    parts.push(Part::TaskMarkerChecked);
                }
                // A box centered on the first line.
                let marker = self
                    .chrome(view())
                    .flex_none()
                    .size(px(TASK_BOX))
                    .mt(px((BODY_SIZE * BODY_LINE - TASK_BOX) / 2.0))
                    .rounded(px(4.0))
                    .border(px(1.5))
                    .items_center()
                    .justify_center()
                    .role(AccessibilityRole::Checkbox)
                    .label(label)
                    .on_press(press)
                    .accessibility_state(AccessibilityState {
                        checked: Some(if checked {
                            nsh_core::Checked::True
                        } else {
                            nsh_core::Checked::False
                        }),
                        ..AccessibilityState::default()
                    });
                let marker = if checked {
                    marker
                        .bg(move || theme().primary)
                        .border_color(move || theme().primary)
                        .child(
                            text("✓")
                                .select_none()
                                .text_size(px(11.0))
                                .line_height(px(13.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(move || theme().primary_foreground),
                        )
                } else {
                    marker.border_color(move || theme().muted_foreground)
                };
                self.parts(marker, &parts).into_element()
            }
            None => {
                let marker = if ordered {
                    format!("{}.", start as usize + index)
                } else {
                    bullet(depth).to_owned()
                };
                // In the indent before the content, its end against
                // it, as a browser places CSS `::marker`: wider numbers
                // reach further into the indent and the content stays in
                // line, on the right in a right-to-left layout. Kept
                // out of text selection and pointer hit-testing so drags
                // across the indent or past an item's end never capture
                // the marker.
                let marker_box = MARKER_BOX.max(list_indent(ordered, start, index + 1));
                let marker = self
                    .chrome(text(marker))
                    .absolute()
                    .top(px(0.0))
                    .end(relative(1.0))
                    .w(px(marker_box))
                    .pe(px(MARKER_GAP))
                    .text_end()
                    .pointer_events(PointerEvents::None)
                    .text_color(move || theme().muted_foreground);
                self.part(marker, Part::ListMarker).into_element()
            }
        }
    }

    /// Marks generated document chrome (list markers, task boxes, alert
    /// icons, disclosure triangles, footnote numbers, action bars and
    /// terminal borders) as outside text selection (`userSelect: "none"`).
    /// Applied before [`Self::part`] / [`Self::parts`] so an app's own part
    /// classes or styles can still override it.
    fn chrome<E: Styled>(&self, el: E) -> E {
        el.select_none()
    }

    /// `el` with part `part`'s classes and style.
    fn part<E: Element>(&self, el: E, part: Part) -> E {
        self.parts(el, &[part])
    }

    /// `el` with the classes and styles of `parts`, in order.
    fn parts<E: Element>(&self, mut el: E, parts: &[Part]) -> E {
        if !self.typed.is_empty() {
            for part in parts {
                let style = std::mem::take(el.style());
                *el.style() = self.typed.refine(*part, style);
            }
        }
        let class_prop = self.props.classes;
        let style_prop = self.props.styles;
        let class_parts = parts.to_vec();
        let style_parts = parts.to_vec();
        el.app_class(move || {
            class_prop.with(|classes| {
                let classes = class_parts
                    .iter()
                    .filter_map(|p| classes.get(*p))
                    .map(|s| s.as_ref())
                    .collect::<Vec<&str>>()
                    .join(" ");
                (!classes.is_empty()).then(|| SharedString::from(classes))
            })
        })
        .inline_style(move || {
            style_prop
                .with(|styles| merge_styles(style_parts.iter().filter_map(|p| styles.get(*p))))
        })
    }

    /// A text of the block's inline content, selectable when asked.
    fn paragraph(&self, content: &[Inline], key: &str, tail: bool) -> Text {
        let el = text("")
            .when(self.selectable, |t| t.select_text())
            .children(self.inlines(content, key));
        let el = self.holding_matches(el, content);
        self.caret_after(el, tail)
    }

    /// The caret at the end of `el` when it is the last text.
    fn caret_after<E: ParentElement>(&self, el: E, tail: bool) -> E {
        if tail && !self.caret_placed.replace(true) {
            el.slot(self.caret, |s| s)
        } else {
            el
        }
    }

    fn leaf(&self, block: &Block, key: &str, tail: bool, before: Before) -> AnyElement {
        match block {
            Block::Paragraph { content, align } => match only_images(content) {
                // Images with no text around them are blocks: as wide as
                // they ask, at most the text's width.
                Some(images) => {
                    let column = self.image_column(&images, key);
                    let column = match align {
                        ColumnAlign::Center => column.items_center(),
                        ColumnAlign::Right => column.items_end(),
                        ColumnAlign::Left | ColumnAlign::None => column,
                    };
                    self.part(column, Part::Paragraph).into_element()
                }
                None => self
                    .part(
                        aligned(self.paragraph(content, key, tail), *align),
                        Part::Paragraph,
                    )
                    .into_element(),
            },
            Block::Heading {
                level,
                content,
                align,
                ..
            } => {
                let part = match level {
                    1 => Part::Heading1,
                    2 => Part::Heading2,
                    3 => Part::Heading3,
                    4 => Part::Heading4,
                    5 => Part::Heading5,
                    _ => Part::Heading6,
                };
                if is_terminal() {
                    return self
                        .parts(
                            self.terminal_heading(*level, content, tail),
                            &[Part::Heading, part],
                        )
                        .into_element();
                }
                let h = Heading::of(*level);
                let el = self.with_line(h.size * h.line, || {
                    aligned(self.paragraph(content, key, tail), *align)
                });
                let el = el
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(h.size))
                    .line_height(px(h.size * h.line))
                    .letter_spacing(px(h.size * h.tracking))
                    // A terminal's blank row before it is the one every
                    // block after another takes (`block`).
                    .mt(px(h.margin_top(before)))
                    .role(AccessibilityRole::Header);
                if before == Before::Rule {
                    self.parts(el, &[Part::Heading, part, Part::HeadingAfterRule])
                } else {
                    self.parts(el, &[Part::Heading, part])
                }
                .into_element()
            }
            Block::Math { tex, source } => match &self.render_math {
                Some(render) => self.attachment(
                    render
                        .render(
                            format!("math:{key}"),
                            TextViewMath {
                                tex: tex.clone().into(),
                                display: true,
                            },
                        )
                        .into_element(),
                    source,
                ),
                // A terminal's as text in a band as a code block's.
                None if is_terminal() => {
                    let rendered = super::tex_text::tex_text(tex);
                    let segments = replacement_segments(&rendered, source);
                    self.part(
                        view().flex_col().items_start().child(
                            terminal_band(
                                self.source(text(rendered), segments)
                                    .font_family(mono_font)
                                    .when(self.selectable, |t| t.select_text()),
                            )
                            .bg(move || theme().muted),
                        ),
                        Part::MathBlock,
                    )
                    .into_element()
                }
                // Typeset, centered, scrolling sideways when wider than
                // the view. In a text, as the one thing in its line, so a
                // selection takes it in as it does an inline formula
                // (#2121), and a copy gives its source.
                None if let Some(formula) = self.formula(tex, true) => {
                    let formula_box = view()
                        .flex_row()
                        .align_middle()
                        .label(tex.clone())
                        .copy_text(format!("$$\n{tex}\n$$"))
                        .child(formula);
                    let line = if source.is_empty() {
                        text("")
                            .when(self.selectable, |t| t.select_text())
                            .child(formula_box)
                            .into_element()
                    } else {
                        self.attachment(formula_box.into_element(), source)
                    };
                    self.part(
                        scroll()
                            .horizontal()
                            .scrollbar(false)
                            .text_size(relative(1.1))
                            .child(
                                view()
                                    .flex_row()
                                    .justify_center()
                                    .min_w(relative(1.0))
                                    .py(px(BODY_SIZE * 0.25))
                                    .child(line),
                            ),
                        Part::MathBlock,
                    )
                    .into_element()
                }
                // TeX it cannot read: in a box as a code block's, as gpui-kit
                // shows a formula it has no renderer for.
                None => self
                    .part(
                        view()
                            .py(px(14.0))
                            .px(px(16.0))
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(move || theme().border)
                            .bg(move || theme().muted)
                            .child(
                                self.source(text(tex.clone()), source.clone())
                                    .font_family(mono_font)
                                    .text_size(px(CODE_SIZE))
                                    .line_height(px(CODE_SIZE * CODE_LINE))
                                    .when(self.selectable, |t| t.select_text()),
                            ),
                        Part::MathBlock,
                    )
                    .into_element(),
            },
            Block::Table(table) => self.table(table, key, tail),
            Block::Rule => self
                .part(
                    view()
                        .border_t_1()
                        .border_color(strong_border)
                        // 1.6em in all with the gap.
                        .my(px(BODY_SIZE * 1.6 - BLOCK_GAP)),
                    Part::Rule,
                )
                .into_element(),
            Block::Blockquote { .. }
            | Block::List { .. }
            | Block::CodeBlock(_)
            | Block::Details { .. }
            | Block::Custom(_) => unreachable!("containers use the Memo renderer"),
        }
    }

    /// A heading in a terminal, which has one text size: its text in its
    /// level's weight and color, over any inline styles in it, so the line
    /// reads as one heading (h1 and h2 bold in the accent, h3 bold, the
    /// others bold and muted); h1 has a rule in the border color across
    /// the view under it.
    fn terminal_heading(&self, level: u8, content: &[Inline], tail: bool) -> View {
        let mut line = String::new();
        super::document::inline_text(content, &mut line);
        let color: AdaptiveColor = match level {
            1 | 2 => crate::terminal::ACCENT.into(),
            3 => theme().foreground,
            _ => theme().muted_foreground,
        };
        let segments = inline_source_bounds(content)
            .filter(|_| !line.is_empty())
            .map(|(start, end)| {
                vec![nsh_core::TextSourceSegment {
                    start: 0,
                    end: line.encode_utf16().count() as u32,
                    source_start: start,
                    source_end: end,
                    kind: nsh_core::TextSourceKind::Replacement,
                }]
            })
            .unwrap_or_default();
        let heading = self.caret_after(
            self.source(text(line), segments)
                .font_weight(FontWeight::BOLD)
                .text_color(color)
                .when(self.selectable, |t| t.select_text())
                .role(AccessibilityRole::Header),
            tail,
        );
        view()
            .flex_col()
            .child(heading)
            .child((level == 1).then(crate::terminal::rule_line))
    }

    fn alert_frame(&self, alert: Alert) -> View {
        let (part, glyph) = alert_part_glyph(alert);
        let tint = move || alert_color(alert);
        let icon = self
            .chrome(view())
            .flex_none()
            .size(px(ALERT_ICON))
            .mt(px((BODY_SIZE * BODY_LINE - ALERT_ICON) / 2.0))
            .rounded_full()
            .border(px(1.5))
            .border_color(tint)
            .items_center()
            .justify_center()
            .child(
                text(glyph)
                    .select_none()
                    .text_size(px(10.0))
                    .line_height(px(12.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(tint),
            );
        let row = view()
            .flex_row()
            .gap(px(10.0))
            .py(px(12.0))
            .px(px(16.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(move || tint().opacity(0.3))
            .bg(move || tint().opacity(0.08));
        self.parts(row, &[Part::Blockquote, Part::Alert, part])
            .child(self.part(icon, Part::AlertIcon))
    }

    /// The row owns controls and Wrap state. Only the code body changes as
    /// the source grows, so keyboard focus and the user's wrap choice survive.
    fn code_block(&self, code: Memo<CodeBlock>, key: &str, tail: Memo<bool>) -> AnyElement {
        if is_terminal() && self.code_block_actions.is_empty() {
            return self.terminal_code_block(code, key.to_owned(), tail);
        }
        let wrapped = self.choices.signal(
            key,
            self.code_block_actions
                .iter()
                .any(|a| a.id.as_ref() == "wrap"),
        );
        let props = self.props;
        let block_key = {
            use std::sync::atomic::{AtomicU32, Ordering};
            static NEXT: AtomicU32 = AtomicU32::new(0);
            NEXT.fetch_add(1, Ordering::Relaxed)
        };
        let zoom_source = computed(move || {
            props
                .code_block_zoom
                .get()
                .then(|| Arc::<str>::from(format!("nsh-code-{block_key}")))
        });
        let actions = computed(move || props.code_block_actions.get());
        let action_cx = self.clone();
        let action_key = key.to_owned();
        let code_key = key.to_owned();
        let language = computed(move || code.get().language.unwrap_or_default());
        // The language at the start, the actions at the end.
        let header = self
            .part(
                self.chrome(view().flex_row().items_center().gap(px(4.0))),
                Part::CodeBlockHeader,
            )
            .child(
                self.part(
                    text(move || SharedString::from(language.get()))
                        .select_none()
                        .flex_1()
                        .min_w(px(0.0)),
                    Part::CodeBlockLanguage,
                ),
            )
            .child(each(
                actions,
                |action: &TextViewCodeAction| action.id.clone(),
                move |action, _| {
                    let action = computed(move || TextViewCodeAction {
                        block_key: Some(block_key),
                        ..action.get()
                    });
                    action_cx.code_action_live(
                        action,
                        code,
                        wrapped,
                        block_key,
                        &action_key,
                        zoom_source,
                    )
                },
            ));
        let app_highlighter = self.highlighter.is_some();
        let stream_backlog = self.stream.has_backlog;
        let streamed_code = computed(move || {
            let built_in = !is_terminal()
                && !app_highlighter
                && (props.options.with(|o| o.streaming) || stream_backlog.get());
            if !built_in {
                return None;
            }
            let wrap = wrapped.get();
            let last = tail.get();
            code.with(|block| {
                if !block.content.is_empty() || !block.search_matches.is_empty() {
                    return None;
                }
                let tokens = super::highlight::highlighted_now(block)?;
                Some(StreamedCode {
                    shape: CodeShape {
                        language: block.language.clone(),
                        wrap: wrap || block.wrap,
                        last,
                    },
                    tokens,
                })
            })
        });
        let code_shape =
            computed(move || streamed_code.with(|c| c.as_ref().map(|c| c.shape.clone())));
        let cx = self.clone();
        self.part(
            view()
                .shared_element(move || zoom_source.get())
                .flex_col()
                .direction(LayoutDirection::Ltr)
                .rounded(px(8.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().muted)
                .text_size(px(CODE_SIZE))
                .line_height(px(CODE_SIZE * CODE_LINE)),
            Part::CodeBlock,
        )
        .child(header)
        .child(dynamic(move || {
            let cx = cx.refresh();
            let (body, wrap, is_tail) = if let Some(shape) = code_shape.get() {
                let body = Self::streaming_code_body(code, streamed_code);
                (cx.source_live(body, code), shape.wrap, shape.last)
            } else {
                let code = code.get();
                let body = cx.code_body(&code, &code_key);
                let wrap = wrapped.get() || code.wrap;
                (cx.source(body, code.source.clone()), wrap, tail.get())
            };
            let body = body
                .font_family(mono_font)
                .writing_direction(WritingDirection::Ltr)
                .px(px(16.0))
                .py(px(14.0))
                .min_w(px(0.0))
                .when(wrap, |t| t.w_full())
                .when(cx.selectable, |t| t.select_text());
            let body = cx.caret_after(body, is_tail);
            let scope = cx.scope;
            cx.part(
                scroll()
                    .when(!wrap, |s| s.horizontal())
                    .scrollable(!wrap)
                    .scrollbar(cx.code_scroll_indicator)
                    .on_scroll_intent(move |_: &ScrollIntent| {
                        scope.emit(TextViewEvent::ScrollIntent)
                    }),
                Part::CodeBlockScroll,
            )
            .child(cx.part(body, Part::CodeBlockCode))
        }))
        .into_element()
    }

    fn streaming_code_body(code: Memo<CodeBlock>, streamed: Memo<Option<StreamedCode>>) -> Text {
        let cache = std::cell::RefCell::new(super::highlight::CodeParts::default());
        let parts = computed(move || {
            let tokens = streamed.with(|c| c.as_ref().map(|c| c.tokens.clone()));
            code.with(|block| {
                let mut cache = cache.borrow_mut();
                match tokens {
                    Some(tokens) => cache.update(&block.code, &tokens),
                    None => cache.current(),
                }
            })
        });
        text("").children((0..super::highlight::CodeParts::COUNT).map(|i| {
            let part = computed(move || parts.with(|p| p.get(i).cloned()));
            dynamic(move || part.with(|p| p.as_ref().map(|p| p.spans()).unwrap_or_default()))
        }))
    }

    fn style_search_match(&self, span: Text, current: bool) -> Text {
        let opacity = if current { 0.55 } else { 0.25 };
        let span = span
            .bg(move || SEARCH_MATCH.opacity(opacity))
            .rounded(px(2.0));
        let part = if current {
            Part::CurrentSearchMatch
        } else {
            Part::SearchMatch
        };
        self.part(span, part)
    }

    fn code_body(&self, code: &CodeBlock, key: &str) -> Text {
        match annotated(code) {
            Some(content) => self.holding_matches(self.span(content, key), content),
            None => {
                let held: Vec<u32> = code.search_matches.iter().map(|m| m.index).collect();
                let mark_cx = self.clone();
                let mark =
                    move |span: Text, current: bool| mark_cx.style_search_match(span, current);
                let body = match &self.highlighter {
                    Some(h) => {
                        text("").children(h.spans_with_matches(code, &code.search_matches, mark))
                    }
                    None => match super::highlight::built_in(code, mark.clone()) {
                        Some(spans) => text("").children(spans),
                        None if !code.search_matches.is_empty() => {
                            text("").children(super::highlight::spans_with_matches(
                                &code.code,
                                &[],
                                &code.search_matches,
                                mark,
                            ))
                        }
                        None => text(code.code.clone()),
                    },
                };
                self.holding_match_indices(body, held)
            }
        }
    }

    /// A code block in a terminal: a band as wide as its longest line and
    /// a Cell each side (at most the text's width, its longer lines
    /// wrapping), from the text's left edge, with no rows of padding; its
    /// language named above it in reverse (` ts `, bold, on the border
    /// color).
    fn terminal_code_block(
        &self,
        code: Memo<CodeBlock>,
        key: String,
        tail: Memo<bool>,
    ) -> AnyElement {
        let cx = self.clone();
        dynamic(move || {
            let cx = cx.refresh();
            let code = code.get();
            let body = cx.code_body(&code, &key);
            let body = cx.caret_after(
                cx.source(body, code.source.clone())
                    .font_family(mono_font)
                    .when(cx.selectable, |t| t.select_text()),
                tail.get(),
            );
            let language = code
                .language
                .as_deref()
                .map(str::trim)
                .filter(|l| cx.code_language_label && !l.is_empty())
                .map(|l| {
                    cx.chrome(text(format!(" {l} ")))
                        .flex_none()
                        .font_weight(FontWeight::BOLD)
                        .text_color(move || theme().background)
                        .bg(move || theme().border)
                });
            let band = terminal_band(cx.part(body, Part::CodeBlockCode)).bg(move || theme().muted);
            cx.part(
                view().flex_col().items_start().child(language).child(band),
                Part::CodeBlock,
            )
            .into_element()
        })
        .into_element()
    }

    /// A table as one grid, so its columns line up across rows: each column
    /// takes a share of the width in proportion to its estimated content
    /// ([`grid_tracks`]), shrinks (its cells wrapping) down to a floor when the view is
    /// narrower, and below the floors the grid keeps them and scrolls
    /// horizontally ([`column_floor`]).
    ///
    /// A row is a view behind its cells (the same grid row, every column),
    /// so its classes draw backgrounds and borders; text styles go on the
    /// cells.
    fn table(&self, table: &Table, key: &str, tail: bool) -> AnyElement {
        if is_terminal() {
            return self.table_cells(table, key, tail);
        }
        self.with_line(TABLE_SIZE * TABLE_LINE, || {
            self.table_grid(table, key, tail)
        })
    }

    /// A table in a terminal: its rows one after the other, each column as
    /// many Cells wide as its widest cell's text, ruled in box drawing
    /// (`┌─┬─┐` above, `│` between the cells, `├─┼─┤` under the header,
    /// `└─┴─┘` below), the header bold. A cell spanning columns takes their
    /// Cells and the rules between them. A table wider than the view
    /// scrolls, as everywhere.
    fn table_cells(&self, table: &Table, key: &str, tail: bool) -> AnyElement {
        let columns = table.columns().max(1);
        let align = |i: usize| table.align.get(i).copied().unwrap_or_default();
        let glyph = measure_text("", "0");
        let natural = Rc::new(column_cells(table, |line| match glyph.0 > 0.0 {
            true => (measure_text("", line).0 / glyph.0 - 0.01).ceil().max(0.0) as usize,
            false => line.chars().count(),
        }));
        let cell = crate::terminal::cell_width();
        // The Cells the text is wide, once laid out: the columns fit them
        // (their cells wrapping), or the table scrolls.
        let room = signal(0usize);
        let widths = computed(move || fit_columns(&natural, room.get()));
        let ruled = |ends: [char; 3]| {
            self.chrome(text(move || {
                widths.with(|widths| SharedString::from(table_rule(widths, ends)))
            }))
            .number_of_lines(1u32)
            .text_color(move || theme().border)
            .into_element()
        };
        // A side as tall as its row: cells that wrap keep it on every line.
        let bar =
            |glyph: &'static str| crate::terminal::glyph_column(glyph, move || theme().border);
        let last_row = table.rows.len();
        let mut lines = vec![ruled(['┌', '┬', '┐'])];
        // Row 0 is the header's, when there is one.
        let headless = usize::from(table.head.is_empty());
        let rows = std::iter::once(&table.head).chain(&table.rows);
        for (r, cells) in rows.enumerate().skip(headless) {
            let head = r == 0;
            let row_parts: &[Part] = if head {
                &[Part::TableRow, Part::TableHead]
            } else {
                &[Part::TableRow]
            };
            let cell_parts: &[Part] = if head {
                &[Part::TableCell, Part::TableHeaderCell]
            } else {
                &[Part::TableCell]
            };
            let placed = super::document::placed_cells(cells, columns);
            let mut row = view().flex_row().child(bar("│ "));
            for (n, (c, span, content)) in placed.into_iter().enumerate() {
                if n > 0 {
                    row = row.child(bar(" │ "));
                }
                let end = tail && r == last_row && c + span == columns;
                let key = format!("{key}.{r}.{c}");
                // The columns it spans and the ` │ ` between them.
                let cells = move || {
                    widths.with(|widths| widths[c..c + span].iter().sum::<usize>() + 3 * (span - 1))
                };
                let t = self.paragraph(content, &key, end);
                let t = match align(c) {
                    ColumnAlign::Center => t.text_center(),
                    ColumnAlign::Right => t.text_right(),
                    ColumnAlign::Left => t.text_left(),
                    ColumnAlign::None => t,
                };
                let t = t.when(head, |t| t.font_weight(FontWeight::BOLD));
                let cell = view()
                    .flex_none()
                    .w(move || Length::from(cell * cells() as f32));
                row = row.child(self.parts(cell, cell_parts).child(t));
            }
            lines.push(self.parts(row.child(bar(" │")), row_parts).into_element());
            if head {
                lines.push(ruled(['├', '┼', '┤']));
            }
        }
        lines.push(ruled(['└', '┴', '┘']));
        let actions = self.render_table_actions.as_ref().map(|r| {
            self.chrome(view())
                .child(r.render(format!("table:{key}"), table.clone()))
        });
        let table_view = view().flex_col().on_layout(move |frame: &Bounds<Points>| {
            let n = crate::terminal::columns_in(frame.size.width, cell);
            if room.get_untracked() != n {
                room.set(n);
            }
        });
        self.part(table_view, Part::Table)
            .child(actions)
            .child(
                self.part(
                    scroll()
                        .horizontal()
                        .scrollbar(self.table_scrollbar)
                        .optional_label({
                            let labels = self.props.labels;
                            move || labels.with(|labels| labels.table.clone())
                        })
                        .on_scroll_intent({
                            let scope = self.scope;
                            move |_: &ScrollIntent| scope.emit(TextViewEvent::ScrollIntent)
                        }),
                    Part::TableScroll,
                )
                .child(
                    self.part(view().flex_col().items_start(), Part::TableGrid)
                        .children(lines),
                ),
            )
            .into_element()
    }

    /// A code block's action: a ghost button (its background shows while
    /// hovered or pressed) around the action's icon.
    fn code_action_live(
        &self,
        action: Memo<TextViewCodeAction>,
        code: Memo<CodeBlock>,
        wrapped: Signal<bool>,
        block_key: u32,
        choice_key: &str,
        zoom_source: Memo<Option<Arc<str>>>,
    ) -> AnyElement {
        let scope = self.scope;
        let owner = Owner::current();
        let choices = self.choices.clone();
        let choice_key = choice_key.to_owned();
        let id = action.get_untracked().id;
        let copy = id.as_ref() == "copy";
        let wrap = id.as_ref() == "wrap";
        let label = computed(move || {
            let action = action.get();
            action.label.unwrap_or(action.id)
        });
        let labels = self.props.labels;
        let done = animated_value(0.0);
        let copied = signal(false);
        let icon = if copy {
            copy_icon(&done)
        } else {
            let render = self.props.render_code_block_action;
            let key = format!("action:{choice_key}.{id}");
            dynamic(move || match render.get() {
                Some(render) => render.render(key.clone(), action.get()).into_element(),
                None => text(move || label.get())
                    .select_none()
                    .text_size(px(11.0))
                    .into_element(),
            })
            .into_element()
        };
        // The button looks 24 x 24; its press area reaches the
        // accessibility floor around it: 44 points on touch, 28 for a
        // pointer. Slop never takes a press from a neighbor's frame.
        let slop = px(if is_desktop() { 2.0 } else { 10.0 });
        view()
            .flex_row()
            .gap(px(4.0))
            .min_w(px(24.0))
            .h(px(24.0))
            .px(px(5.0))
            .rounded(px(6.0))
            .hit_slop(Edges::all(slop))
            .items_center()
            .justify_center()
            .hover(|s| s.bg(theme().foreground.opacity(0.08)))
            .active(|s| s.bg(theme().foreground.opacity(0.14)))
            .role(AccessibilityRole::Button)
            .focusable(true)
            .label(move || label.get())
            .accessibility_state(move || AccessibilityState {
                selected: wrap && wrapped.get(),
                ..AccessibilityState::default()
            })
            .on_press(move || {
                if !owner.is_live() {
                    return;
                }
                let code = code.get_untracked();
                if wrap {
                    let value = !wrapped.get_untracked();
                    wrapped.set(value);
                    choices.set(&choice_key, value);
                }
                if copy {
                    drop(set_clipboard_text(code.code.clone()));
                    copied.set(true);
                    let _ = done.spring(
                        1.0,
                        Spring {
                            stiffness: 320.0,
                            damping: 18.0,
                            ..Spring::default()
                        },
                    );
                    set_timeout(std::time::Duration::from_millis(1600), move || {
                        copied.set(false);
                        let _ = done.timing(0.0, 180.0, Easing::EaseOut);
                    });
                }
                scope.emit(TextViewEvent::CodeBlockAction(TextViewCodeActionEvent {
                    block_key,
                    id: id.clone(),
                    code,
                    zoom_source: zoom_source.get_untracked().map(SharedString::from),
                }));
            })
            .child(icon)
            .child(
                text(move || {
                    if copied.get() {
                        labels.with(|labels| labels.copied.clone().unwrap_or_default())
                    } else {
                        "".into()
                    }
                })
                .select_none(),
            )
            .into_element()
    }

    fn table_grid(&self, table: &Table, key: &str, tail: bool) -> AnyElement {
        let last_row = table.rows.len();
        let columns = table.columns();
        let align = |i: usize| table.align.get(i).copied().unwrap_or_default();
        // The cells that start at column `c` and span it alone (a spanning
        // cell's width is shared by its columns).
        let at = |row: &'_ [super::TableCell], c: usize| -> Option<usize> {
            let mut col = 0;
            for (i, cell) in row.iter().enumerate() {
                if col == c {
                    return (cell.span() == 1).then_some(i);
                }
                col += cell.span();
                if col > c {
                    return None;
                }
            }
            None
        };
        let (floors, widths): (Vec<f32>, Vec<f32>) = (0..columns)
            .map(|c| {
                let cells = std::iter::once(&table.head).chain(&table.rows);
                let cells = cells.filter_map(|row| at(row, c).map(|i| &row[i]));
                (column_floor(cells.clone()), column_width(cells))
            })
            .unzip();
        let tracks = grid_tracks(&floors, &widths);
        let mut grid = Vec::with_capacity((columns + 1) * (last_row + 1));
        // Row 0 is the header's, when there is one.
        let headless = usize::from(table.head.is_empty());
        let rows = std::iter::once(&table.head).chain(&table.rows);
        for (r, cells) in rows.enumerate().skip(headless) {
            let line = i16::try_from(r + 1 - headless).unwrap_or(i16::MAX);
            grid.push(self.grid_row_background(r, line));
            // Each cell where it starts, as wide as it spans; the columns no
            // cell covers (a short row) are empty cells.
            let placed = super::document::placed_cells(cells, columns);
            grid.extend(placed.into_iter().map(|(c, span, content)| {
                let end = tail && r == last_row && c + span == columns;
                let content = self.grid_content(content, &format!("{key}.{r}.{c}"), end, align(c));
                self.grid_cell(r, line, c, span)
                    .child(content)
                    .into_element()
            }));
        }
        let actions = self.render_table_actions.as_ref().map(|r| {
            self.chrome(view())
                .child(r.render(format!("table:{key}"), table.clone()))
        });
        self.grid_frame(
            tracks,
            Length::from(rems(floors.iter().sum())),
            actions,
            grid,
        )
    }

    /// Keep the grid and the cells of completed Markdown rows mounted while
    /// their last sibling is being written. Other document shapes (including
    /// spanning HTML cells) and action slots use the general renderer.
    fn streaming_grid(
        &self,
        block: Memo<Block>,
        key: &str,
        tail: Memo<bool>,
        columns: usize,
        align: Vec<ColumnAlign>,
    ) -> AnyElement {
        let cache = std::cell::RefCell::new(GridRowCache::default());
        let has_caret = self.caret.is_some();
        let projection = computed(move || {
            let last = tail.get();
            block.with(|b| {
                let Block::Table(table) = b else {
                    return Vec::new();
                };
                cache.borrow_mut().update(table, columns, has_caret && last)
            })
        });
        let floors = computed(move || {
            projection.with(|rows| rows.last().map(|r| r.floors.clone()).unwrap_or_default())
        });
        let widths = computed(move || {
            projection.with(|rows| rows.last().map(|r| r.widths.clone()).unwrap_or_default())
        });
        // Rows in fixed blocks, each its own grid on the same tracks: a
        // change in the row being written lays out its block only, and the
        // settled blocks answer from the layout cache. One grid of every
        // row re-ran grid placement over all of them on each update.
        let chunks = computed(move || {
            projection.with(|rows| {
                rows.chunks(GRID_CHUNK)
                    .enumerate()
                    .map(|(index, rows)| GridChunk {
                        index,
                        rows: rows.to_vec(),
                    })
                    .collect::<Vec<_>>()
            })
        });
        let row_image_offsets = computed(move || {
            block.with(|b| match b {
                Block::Table(table) => {
                    let mut out = Vec::with_capacity(table.rows.len() + 2);
                    let mut acc = 0u32;
                    out.push(0);
                    for cell in &table.head {
                        acc = acc.saturating_add(previewable_images_in_inlines(&cell.content));
                    }
                    out.push(acc);
                    for row in &table.rows {
                        for cell in row {
                            acc = acc.saturating_add(previewable_images_in_inlines(&cell.content));
                        }
                        out.push(acc);
                    }
                    out
                }
                _ => vec![0],
            })
        });
        let key = key.to_owned();
        let cx = self.clone();
        cx.line.set(TABLE_SIZE * TABLE_LINE);
        let blocks = each(
            chunks,
            |c| c.index,
            move |chunk, _| {
                let cx = cx.clone();
                let key = key.clone();
                let align = align.clone();
                let rows = each(
                    move || chunk.with(|c| c.rows.clone()),
                    |r| r.index,
                    move |item, _| {
                        let r = item.with_untracked(|r| r.index);
                        let line = i16::try_from(r % GRID_CHUNK + 1).unwrap_or(i16::MAX);
                        let base_img = cx.image_block_start;
                        let row_img_start = computed(move || {
                            base_img.map_or(0, |s| s.get()).saturating_add(
                                row_image_offsets.with(|o| o.get(r).copied().unwrap_or(0)),
                            )
                        });
                        let mut cells = Vec::with_capacity(columns + 1);
                        cells.push(cx.grid_row_background(r, line));
                        for c in 0..columns {
                            let cx = cx.clone();
                            let text_key = format!("{key}.{r}.{c}");
                            let alignment = align.get(c).copied().unwrap_or_default();
                            let cell = cx.grid_cell(r, line, c, 1);
                            cells.push(
                                cell.child(dynamic(move || {
                                    item.with(|record| {
                                        let cell_offset = record.cells.iter().take(c).fold(
                                            row_img_start.get(),
                                            |acc, cell| {
                                                acc.saturating_add(previewable_images_in_inlines(
                                                    &cell.content,
                                                ))
                                            },
                                        );
                                        cx.image_offset.set(cell_offset);
                                        let end = record.tail && c + 1 == columns;
                                        if end {
                                            cx.caret_placed.set(false);
                                        }
                                        cx.grid_content(
                                            record
                                                .cells
                                                .get(c)
                                                .map_or(&[], |cell| cell.content.as_slice()),
                                            &text_key,
                                            end,
                                            alignment,
                                        )
                                    })
                                }))
                                .into_element(),
                            );
                        }
                        cells
                    },
                );
                view()
                    .grid()
                    .grid_template_columns(move || {
                        floors.with(|f| widths.with(|w| grid_tracks(f, w)))
                    })
                    .child(rows)
            },
        );
        let frame = view()
            .flex_col()
            .w_full()
            .min_w(move || Length::from(rems(floors.with(|f| f.iter().sum()))))
            .border_t_1()
            .border_l_1()
            .border_color(move || theme().border);
        let grid = self.table_frame(self.part(frame, Part::TableGrid).child(blocks), None);
        if self.caret.is_none() {
            return grid;
        }
        // A last cell of images alone has no text to carry the caret. As in
        // the general renderer it goes on a line after the table; the tail
        // cell's content decides this, so no render-pass state can race it.
        let image_tail = computed(move || {
            projection.with(|rows| {
                rows.last().is_some_and(|r| {
                    r.tail
                        && r.cells
                            .get(columns.saturating_sub(1))
                            .is_some_and(|cell| only_images(&cell.content).is_some())
                })
            })
        });
        let cx = self.clone();
        view()
            .flex_col()
            .__pass_position(true)
            .child(grid)
            .child(dynamic(move || {
                if image_tail.get() {
                    vec![cx.chrome(text("")).slot(cx.caret, |s| s).into_element()]
                } else {
                    Vec::new()
                }
            }))
            .into_element()
    }

    fn grid_row_background(&self, r: usize, line: i16) -> AnyElement {
        let head = r == 0;
        let parts: &[Part] = if head {
            &[Part::TableRow, Part::TableHead]
        } else {
            &[Part::TableRow]
        };
        self.parts(
            view()
                .row_start(line)
                .col_span_full()
                .when(head, |v| v.bg(move || theme().muted)),
            parts,
        )
        .into_element()
    }

    fn grid_content(
        &self,
        content: &[Inline],
        key: &str,
        end: bool,
        align: ColumnAlign,
    ) -> AnyElement {
        match only_images(content) {
            Some(images) => {
                let column = self.image_column(&images, key);
                match align {
                    ColumnAlign::Center => column.items_center(),
                    ColumnAlign::Right => column.items_end(),
                    ColumnAlign::Left | ColumnAlign::None => column,
                }
                .into_element()
            }
            None => {
                let t = self.paragraph(content, key, end);
                // A stretched paragraph typesets at the final width before its animated
                // frame gets there, clipping the last glyphs. Move the text box instead.
                match align {
                    ColumnAlign::Center => t.text_center().mx(auto()),
                    ColumnAlign::Right => t.text_right().ml(auto()),
                    ColumnAlign::Left => t.text_left(),
                    ColumnAlign::None => t,
                }
                .into_element()
            }
        }
    }

    fn grid_cell(&self, r: usize, line: i16, c: usize, span: usize) -> View {
        let head = r == 0;
        let cell_parts: &[Part] = if head {
            &[Part::TableCell, Part::TableHeaderCell]
        } else {
            &[Part::TableCell]
        };
        // On the cell, so its classes can set another weight. Each
        // cell draws its right and bottom lines, the grid the top
        // and left ones: no line is drawn twice.
        let cell = view()
            .row_start(line)
            // Start and end lines: a span would replace the start.
            .col_start(i16::try_from(c + 1).unwrap_or(i16::MAX))
            .col_end(i16::try_from(c + 1 + span).unwrap_or(i16::MAX))
            .py(px(8.0))
            .px(px(12.0))
            .border_r_1()
            .border_b_1()
            .border_color(move || theme().border)
            .when(head, |v| {
                v.text_size(px(CODE_SIZE))
                    .text_color(move || theme().muted_foreground)
            });
        self.parts(cell, cell_parts)
    }

    fn grid_frame(
        &self,
        tracks: impl IntoReactive<SharedString>,
        minimum: impl IntoReactive<Length>,
        actions: Option<View>,
        grid: Vec<AnyElement>,
    ) -> AnyElement {
        // As wide as the view, never narrower than the floors: past them,
        // the scroll view moves it.
        let frame = view()
            .grid()
            .grid_template_columns(tracks)
            .w_full()
            .min_w(minimum)
            .border_t_1()
            .border_l_1()
            .border_color(move || theme().border);
        let grid = self.part(frame, Part::TableGrid).children(grid);
        self.table_frame(grid, actions)
    }

    /// The table around a grid: text size, the actions, the scroll view.
    fn table_frame(&self, grid: View, actions: Option<View>) -> AnyElement {
        let table = view()
            .flex_col()
            .text_size(px(TABLE_SIZE))
            .line_height(px(TABLE_SIZE * TABLE_LINE));
        self.part(table, Part::Table)
            .child(actions)
            .child(
                self.part(
                    scroll()
                        .horizontal()
                        .scrollbar(self.table_scrollbar)
                        .optional_label({
                            let labels = self.props.labels;
                            move || labels.with(|labels| labels.table.clone())
                        })
                        .on_scroll_intent({
                            let scope = self.scope;
                            move |_: &ScrollIntent| scope.emit(TextViewEvent::ScrollIntent)
                        }),
                    Part::TableScroll,
                )
                .child(grid),
            )
            .into_element()
    }

    /// The spans of `content`.
    fn inlines(&self, content: &[Inline], key: &str) -> Vec<AnyElement> {
        content
            .iter()
            .enumerate()
            .map(|(i, inline)| self.inline(inline, &format!("{key}.{i}")))
            .collect()
    }

    fn span(&self, content: &[Inline], key: &str) -> Text {
        text("").children(self.inlines(content, key))
    }

    fn inline(&self, inline: &Inline, key: &str) -> AnyElement {
        match inline {
            Inline::Source { content, segments } => {
                if matches!(content.as_slice(), [Inline::Math { .. }]) && self.render_math.is_some()
                {
                    self.attachment(self.inline(&content[0], key), segments)
                } else if is_terminal() {
                    let segs = match content.as_slice() {
                        [Inline::Math { tex }] => {
                            replacement_segments(&super::tex_text::tex_text(tex), segments)
                        }
                        [Inline::FootnoteReference { index, .. }] => {
                            replacement_segments(&format!("[{index}]"), segments)
                        }
                        _ => segments.clone(),
                    };
                    self.source(self.span(content, key), segs).into_element()
                } else {
                    self.source(self.span(content, key), segments.clone())
                        .into_element()
                }
            }
            Inline::Text { text: t } => {
                if let Some(frame) = self.stream_frame {
                    let offset = self.stream_offset.get();
                    self.stream_offset.set(offset + t.chars().count());
                    super::stream::render_stream_text(&self.stream, frame, offset, t)
                } else {
                    text(t.clone()).into_element()
                }
            }
            Inline::Strong { content } => self
                .part(
                    self.span(content, key).font_weight(FontWeight::SEMIBOLD),
                    Part::Strong,
                )
                .into_element(),
            Inline::Emphasis { content } => self
                .part(self.span(content, key).italic(), Part::Emphasis)
                .into_element(),
            Inline::Strikethrough { content } => self
                .part(self.span(content, key).line_through(), Part::Strikethrough)
                .into_element(),
            Inline::Underline { content } => self
                .part(self.span(content, key).underline(), Part::Underline)
                .into_element(),
            Inline::Highlight { content, color } => {
                // The document's color, else the view's own.
                let color = color.as_deref().and_then(|c| c.parse::<Hsla>().ok());
                let span = self
                    .span(content, key)
                    .bg(move || color.map_or_else(|| HIGHLIGHT.opacity(0.4), AdaptiveColor::from))
                    .rounded(px(3.0));
                // A solid color of the document's is the same in both
                // appearances: its text takes the ink that reads on it
                // (as Allsum's `--mark-solid-text`), not the page's.
                let span = match color {
                    Some(c) => span.text_color(ink_on(c)),
                    None => span,
                };
                self.part(span, Part::Highlight).into_element()
            }
            // A search match: a background behind its glyphs (as the
            // `Editor`'s: amber, stronger on the current one), its text as
            // it is.
            Inline::SearchMatch {
                content, current, ..
            } => {
                let opacity = if *current { 0.55 } else { 0.25 };
                let span = self
                    .span(content, key)
                    .bg(move || SEARCH_MATCH.opacity(opacity))
                    .rounded(px(2.0));
                let part = if *current {
                    Part::CurrentSearchMatch
                } else {
                    Part::SearchMatch
                };
                self.part(span, part).into_element()
            }
            // A span in the document's color, which the app's `textStyle`
            // part can override (a theme's own colors in dark appearance).
            Inline::TextStyle { content, color } => {
                let color = color.as_deref().and_then(|c| c.trim().parse::<Hsla>().ok());
                let span = self.span(content, key);
                let span = match color {
                    Some(c) => span.text_color(c),
                    None => span,
                };
                self.part(span, Part::TextStyle).into_element()
            }
            // Smaller, and off the baseline as a browser's `<sup>` and
            // `<sub>` (`vertical-align: super` / `sub`).
            Inline::Superscript { content } => self
                .part(
                    self.span(content, key).text_size(rems(0.75)).align_super(),
                    Part::Superscript,
                )
                .into_element(),
            Inline::Subscript { content } => self
                .part(
                    self.span(content, key).text_size(rems(0.75)).align_sub(),
                    Part::Subscript,
                )
                .into_element(),
            // As a browser's `smaller`: 13 of the body's 15.
            Inline::Small { content } => self
                .part(self.span(content, key).text_size(px(13.0)), Part::Small)
                .into_element(),
            Inline::Code { code } => {
                let inner = if let Some(frame) = self.stream_frame {
                    let offset = self.stream_offset.get();
                    self.stream_offset.set(offset + code.chars().count());
                    text("").child(super::stream::render_stream_text(
                        &self.stream,
                        frame,
                        offset,
                        code,
                    ))
                } else {
                    text(code.clone())
                };
                self.part(code_span(inner), Part::Code).into_element()
            }
            Inline::CodeMarked { content } => self
                .part(code_span(self.span(content, key)), Part::Code)
                .into_element(),
            Inline::Keyboard { text: keys } => {
                if self.stream_frame.is_some() {
                    self.stream_offset
                        .set(self.stream_offset.get() + keys.chars().count());
                }
                self.part(code_span(text(keys.clone())), Part::Keyboard)
                    .into_element()
            }
            Inline::Link {
                url,
                title,
                content,
            } => {
                let url = SharedString::from(url.clone());
                let outer = self
                    .link
                    .replace(Some((url.clone(), title.clone().map(SharedString::from))));
                let span = self.span(content, key);
                let mut label = String::new();
                super::document::inline_text(content, &mut label);
                self.link.replace(outer);
                let target = element_ref();
                // Where it goes, shown while the pointer rests on it (an
                // `#anchor` of the document and a path too: every
                // destination shows, in a terminal too, where the keyboard's
                // focus on the link shows it as well).
                let hint = {
                    let href = url.clone();
                    let title = title.clone().map(SharedString::from);
                    Some(link_hint(
                        move || Some(href.clone()),
                        move || title.clone(),
                        HintAt::Pointer,
                    ))
                };
                let has_mark = inlines_have_mark(content);
                let el = span
                    .element_ref(&target)
                    .focusable(true)
                    .text_color(move || theme().primary)
                    .when(!has_mark, |t| {
                        t.underline()
                            .text_decoration_color(move || theme().primary.opacity(0.4))
                            .text_decoration_thickness(px(1.0))
                    })
                    // No offset of its own: the native backends clip a
                    // decoration to the text's box, so a fixed one below a
                    // tight line's box hides the underline (#447).
                    .role(AccessibilityRole::Link)
                    .label(SharedString::from(label))
                    .when_some(title.clone(), |t, title| t.hint(title))
                    .when_some(hint, |t, hint| t.child(hint))
                    // Where it goes, as data for the platform (the web
                    // draws its characters as an `<a href>`), as a `Link`
                    // carries its `href`.
                    .__link_href(Reactive::Static(Some(url.clone())))
                    .when_some(self.link_menu(Some(url.clone())), |t, menu| {
                        t.on_context_menu(menu)
                    })
                    .on_press(self.link_press(url, target));
                self.part(el, Part::Link).into_element()
            }
            Inline::Mark {
                id,
                title,
                active,
                content,
            } => {
                let id = SharedString::from(id.clone());
                let in_link = self.link.borrow().is_some();
                let span = self.span(content, key);
                let active = *active;
                let part = if active { Part::ActiveMark } else { Part::Mark };
                if in_link {
                    let class_prop = self.props.classes;
                    let style_prop = self.props.styles;
                    let mut el = span
                        .underline()
                        .text_decoration_color(move || {
                            theme().primary.opacity(if active { 0.65 } else { 0.45 })
                        })
                        .text_decoration_thickness(px(1.0));
                    if !self.typed.is_empty() {
                        let style = std::mem::take(el.style());
                        *el.style() = self.typed.refine(part, style);
                    }
                    return el
                        .app_class(move || class_prop.with(|classes| classes.get(part).cloned()))
                        .inline_style(move || {
                            style_prop.with(|styles| {
                                styles
                                    .get(part)
                                    .map(style_without_color)
                                    .unwrap_or_default()
                            })
                        })
                        .into_element();
                }
                let mut label = String::new();
                super::document::inline_text(content, &mut label);
                let hint = (!is_terminal() && title.is_some()).then(|| {
                    let title = title.clone().map(SharedString::from);
                    link_hint(|| None, move || title.clone(), HintAt::Pointer)
                });
                let el = span
                    .focusable(true)
                    .when(active, |t| t.text_color(move || theme().primary))
                    .underline()
                    .text_decoration_color(move || {
                        theme().primary.opacity(if active { 0.65 } else { 0.45 })
                    })
                    .text_decoration_thickness(px(1.0))
                    .role(AccessibilityRole::Button)
                    .label(SharedString::from(label))
                    .when_some(title.clone(), |t, title| t.hint(title))
                    .when_some(hint, |t, hint| t.child(hint))
                    .on_press(self.mark_press(id));
                self.part(el, part).into_element()
            }
            Inline::Image(image) => {
                if self.stream_frame.is_some() {
                    self.stream_offset.set(self.stream_offset.get() + 1);
                }
                let link = self.link.borrow().clone();
                self.image(image, link, ImageFlow::Inline(self.line.get()), key)
            }
            Inline::Math { tex } => {
                if self.stream_frame.is_some() {
                    self.stream_offset
                        .set(self.stream_offset.get() + tex.chars().count());
                }
                match &self.render_math {
                    Some(render) => render
                        .render(
                            format!("math:{key}"),
                            TextViewMath {
                                tex: tex.clone().into(),
                                display: false,
                            },
                        )
                        .into_element(),
                    // A terminal reads the formula as text (`16.7 ms`), not
                    // its source.
                    None if is_terminal() => self
                        .part(text(super::tex_text::tex_text(tex)), Part::Math)
                        .into_element(),
                    // Typeset in the line, its middle on the text's; a copy
                    // of the text keeps its source in place.
                    None => match self.formula(tex, false) {
                        Some(formula) => self
                            .part(
                                view()
                                    .flex_row()
                                    .align_middle()
                                    .label(tex.clone())
                                    .copy_text(format!("${tex}$"))
                                    .child(formula),
                                Part::Math,
                            )
                            .into_element(),
                        None => self
                            .part(code_span(text(tex.clone())), Part::Math)
                            .into_element(),
                    },
                }
            }
            Inline::Break => {
                if self.stream_frame.is_some() {
                    self.stream_offset.set(self.stream_offset.get() + 1);
                }
                text("\n").into_element()
            }
            Inline::FootnoteReference { label, index } => {
                if self.stream_frame.is_some() {
                    self.stream_offset.set(self.stream_offset.get() + 1);
                }
                let url = SharedString::from(format!("#footnote-{label}"));
                let target = element_ref();
                // A terminal has one text size: the number in brackets,
                // apart from the word it follows.
                let number = match is_terminal() {
                    true => format!("[{index}]"),
                    false => index.to_string(),
                };
                self.part(
                    text(number)
                        .text_size(rems(0.75))
                        .align_super()
                        .text_color(move || theme().primary)
                        .role(AccessibilityRole::Link)
                        .focusable(true)
                        .element_ref(&target)
                        .on_press(self.link_press(url, target)),
                    Part::FootnoteReference,
                )
                .into_element()
            }
            Inline::Custom(node) => {
                if self.stream_frame.is_some() {
                    self.stream_offset.set(self.stream_offset.get() + 1);
                }
                if let Some(el) = self.plugins.render(node) {
                    return self.attachment(el, &node.source);
                }
                if let Some(render) = &self.render_custom {
                    return self.attachment(
                        render
                            .__render_inline(format!("custom:{key}"), node.clone())
                            .into_element(),
                        &node.source,
                    );
                }
                let el = if node.content.is_empty() {
                    self.source(text(node.text.clone()), node.source.clone())
                } else {
                    self.span(&node.content, key)
                };
                self.part(el, Part::Custom).into_element()
            }
        }
    }

    /// `f`'s result, made with images in text sized by line height
    /// `line`.
    fn with_line<R>(&self, line: f32, f: impl FnOnce() -> R) -> R {
        let outer = self.line.replace(line);
        let out = f();
        self.line.set(outer);
        out
    }

    /// Images that stand alone (a paragraph or a cell with no text), one
    /// under another.
    fn image_column(&self, images: &[ImageOnly<'_>], key: &str) -> View {
        let terminal = is_terminal();
        let width = self.virtualized.then(|| signal(px(0.0)));
        let flow = ImageFlow::Block(width);
        view()
            .flex_col()
            .when(!terminal, |v| v.w_full())
            .items_start()
            .when_some(width, |v, width| {
                v.on_layout(move |frame: &Bounds<Points>| width.set(frame.size.width))
            })
            .children(images.iter().enumerate().map(|(i, (image, link, source))| {
                let link = link.map(|(url, title)| {
                    (
                        SharedString::from(url.to_owned()),
                        title.map(|t| SharedString::from(t.to_owned())),
                    )
                });
                let image = self.image(image, link, flow, &format!("{key}.{i}"));
                if terminal {
                    return image;
                }
                match source {
                    Some(segments) => self
                        .source(
                            text("")
                                .when(!self.virtualized, |t| t.w_full().max_w(relative(1.0)))
                                .when(self.selectable, |t| t.select_text())
                                .child(image),
                            segments.to_vec(),
                        )
                        .into_element(),
                    None => image,
                }
            }))
    }

    /// Image `image`, in a link to `link` (its URL and title) if it is in
    /// one (a press on it is the link's, and so is its hint), sized as
    /// `flow` says.
    fn image(&self, image: &Image, link: Option<LinkTo>, flow: ImageFlow, key: &str) -> AnyElement {
        let scope = self.scope;
        let target = element_ref();
        let pressed = image.clone();
        let is_link = link.is_some();
        let index = if is_link || image.src.is_empty() {
            None
        } else {
            let current = self.image_offset.get();
            self.image_offset.set(current.saturating_add(1));
            Some(current)
        };
        let context = TextViewImageContext {
            link: link
                .clone()
                .map(|(url, title)| TextViewImageLink { url, title }),
            flow: match flow {
                ImageFlow::Block(_) => TextViewImageFlow::Block,
                ImageFlow::Inline(_) => TextViewImageFlow::Inline,
            },
            line_height: match flow {
                ImageFlow::Inline(line) => line,
                ImageFlow::Block(_) => self.line.get(),
            },
            index,
        };
        // Where the link goes, on the image that takes its press (below
        // it: the image's own title, a tooltip, shows above), as on a link
        // of text.
        let hint = link.clone().map(|(url, title)| {
            LinkImageHint(link_hint(
                move || Some(url.clone()),
                move || title.clone(),
                HintAt::Link,
            ))
        });
        let link_menu = link
            .as_ref()
            .and_then(|(url, _)| self.link_menu(Some(url.clone())));
        let press_link = link.map(|(url, _)| self.link_press(url, target));
        // In a link it is the link's; else a press reports the image.
        let press = move |e: &PressEvent| match &press_link {
            Some(press) => press(e),
            None => scope.emit(TextViewEvent::ImagePress(pressed.clone())),
        };
        let role = if is_link {
            AccessibilityRole::Link
        } else {
            AccessibilityRole::ImageButton
        };
        if let Some(render) = &self.render_image {
            let el = render.render(format!("image:{key}"), InContext(image.clone(), context));
            let wrapper = if is_link {
                view()
                    .role(role)
                    .focusable(true)
                    .element_ref(&target)
                    .label(SharedString::from(image.alt.clone()))
            } else {
                view().__fallback_image_button(&image.alt)
            };
            let wrapper = match flow {
                ImageFlow::Block(Some(width)) => wrapper.w(move || width.get()),
                ImageFlow::Block(None) => wrapper.w_full().max_w(relative(1.0)),
                ImageFlow::Inline(_) => wrapper.max_w(relative(1.0)),
            };
            return wrapper
                .on_press(press)
                .when_some(link_menu, |v, menu| v.on_context_menu(menu))
                .child(el)
                .when_some(hint, |v, hint| v.child(hint.0))
                .into_element();
        }
        // A source no image loads from (an email's `cid:` part the app
        // did not resolve) shows its alt text, not a blank box its size.
        if !loadable(&image.src) {
            return alt_text(image.alt.clone());
        }
        // A terminal draws the picture as the desktops do (in half
        // blocks or with kitty graphics); one that cannot shows its alt text
        // in brackets in its box instead.
        let (width, height) = (image.width, image.height);
        // It failed to load: it takes no room, and its alt text shows.
        let failed = signal(false);
        // Its natural size (a pixel a point, as a browser takes it), once
        // known, for what its own size leaves to its aspect ratio.
        let natural = signal(None::<Size<Points>>);
        let sized =
            matches!(
                (width, height),
                (Some(ImageLength::Points(_)), Some(ImageLength::Points(_)))
            ) || matches!(flow, ImageFlow::Inline(_)) && width.is_some() && height.is_some();
        if !sized {
            let src = image.src.clone();
            spawn(async move {
                if let Ok(size) = image_size(src).await {
                    natural.set(Some(Size::new(
                        px(size.width.0 as f32),
                        px(size.height.0 as f32),
                    )));
                }
            });
        }
        let aspect = move || {
            natural
                .get()
                .filter(|s| s.width > px(0.0) && s.height > px(0.0))
                .map(|s| s.width / s.height)
        };
        let el = nsh_core::element::image(image.src.clone())
            .on_error(move |_: &str| failed.set(true))
            .object_fit(ResizeMode::Contain)
            .label(SharedString::from(image.alt.clone()))
            .when_some(image.title.clone(), |el, title| el.hint(title));
        let el = match flow {
            // At most as wide as the text: as wide as it asks, the height
            // following (at its natural size when it asks for nothing). The
            // width is a box's around it, so the image's height follows
            // the width it ends up with, not the one it asked for.
            ImageFlow::Block(available) => {
                let ratio = match (width, height) {
                    (Some(ImageLength::Points(w)), Some(ImageLength::Points(h))) if h > px(0.0) => {
                        Some(w / h)
                    }
                    _ => None,
                };
                let box_width = move || -> Length {
                    if failed.get() {
                        return Length::Auto;
                    }
                    match (width, height) {
                        (Some(ImageLength::Points(w)), _) => w.into(),
                        (Some(ImageLength::Fraction(w)), _) => match available {
                            Some(available) => (available.get() * w.0).into(),
                            None => relative(w.0).into(),
                        },
                        (None, Some(ImageLength::Points(h))) => {
                            (h * aspect().unwrap_or(1.0)).into()
                        }
                        (None, _) => natural.get().map_or(px(0.0), |s| s.width).into(),
                    }
                };
                let el = el
                    .rounded(px(8.0))
                    .w(move || -> Length {
                        match failed.get() {
                            true => px(0.0).into(),
                            false => relative(1.0).into(),
                        }
                    })
                    .aspect_ratio(move || ratio.or_else(aspect).unwrap_or(1.0));
                let el = el
                    .role(role)
                    .focusable(true)
                    .element_ref(&target)
                    .on_press(press)
                    .when_some(link_menu.clone(), |el, menu| el.on_context_menu(menu))
                    .when_some(hint, |el, hint| el.tooltip(hint));
                let alt = image.alt.clone();
                let container = view().w(box_width);
                let container = match available {
                    Some(available) => container.max_w(move || available.get()),
                    None => container.max_w(relative(1.0)),
                };
                return container
                    .child(self.part(el, Part::Image))
                    .child(when(failed, move || alt_text(alt.clone())))
                    .into_element();
            }
            // In a line of text: its size, else as tall as most of the
            // line, as gpui-kit's text flow sizes images.
            ImageFlow::Inline(line) => {
                let size = move || match failed.get() {
                    true => Size::new(px(0.0), px(0.0)),
                    false => inline_image_size(width, height, aspect(), line),
                };
                el.w(move || size().width)
                    .h(move || size().height)
                    .translate_y(move || inline_image_shift(size().height, line))
            }
        };
        let el = el
            .role(role)
            .focusable(true)
            .element_ref(&target)
            .on_press(press)
            .when_some(link_menu, |el, menu| el.on_context_menu(menu))
            .when_some(hint, |el, hint| el.tooltip(hint));
        let alt = image.alt.clone();
        view()
            .flex_row()
            .child(self.part(el, Part::Image))
            .child(when(failed, move || alt_text(alt.clone())))
            .into_element()
    }
}

/// Whether an image may load from `src`: not from a part of an email
/// (`cid:`, `mid:`, RFC 2392), which only the app that has the email can
/// resolve (to a `data:` URL, or with its own `renderImage`).
fn loadable(src: &str) -> bool {
    let scheme = src.trim_start().split_once(':').map(|(s, _)| s);
    !scheme.is_some_and(|s| s.eq_ignore_ascii_case("cid") || s.eq_ignore_ascii_case("mid"))
}

/// An image's alt text, in its place when the image cannot show: as much
/// room as its text, none when it has none.
fn alt_text(alt: String) -> AnyElement {
    match alt.trim().is_empty() {
        true => view().into_element(),
        false => text(alt)
            .text_color(move || theme().muted_foreground)
            .into_element(),
    }
}

/// A container changes presentation kind as its opening syntax completes.
/// Ordinary value updates (including a growing code body) retain the row.
fn previewable_images_in_inlines(inlines: &[Inline]) -> u32 {
    let mut total = 0u32;
    for inline in inlines {
        match inline {
            Inline::Image(image) => {
                if !image.src.is_empty() {
                    total = total.saturating_add(1);
                }
            }
            Inline::Link { .. } | Inline::Custom(_) => {}
            Inline::Source { content, .. }
            | Inline::Strong { content }
            | Inline::Emphasis { content }
            | Inline::Strikethrough { content }
            | Inline::Underline { content }
            | Inline::Highlight { content, .. }
            | Inline::TextStyle { content, .. }
            | Inline::Superscript { content }
            | Inline::Small { content }
            | Inline::Subscript { content }
            | Inline::SearchMatch { content, .. }
            | Inline::Mark { content, .. } => {
                total = total.saturating_add(previewable_images_in_inlines(content));
            }
            Inline::Text { .. }
            | Inline::Code { .. }
            | Inline::CodeMarked { .. }
            | Inline::Keyboard { .. }
            | Inline::Math { .. }
            | Inline::Break { .. }
            | Inline::FootnoteReference { .. } => {}
        }
    }
    total
}

fn previewable_images_in_block(block: &Block) -> u32 {
    match block {
        Block::Paragraph { content, .. } | Block::Heading { content, .. } => {
            previewable_images_in_inlines(content)
        }
        Block::Blockquote { children, .. } => children.iter().fold(0u32, |acc, child| {
            acc.saturating_add(previewable_images_in_block(child))
        }),
        Block::Details {
            summary, children, ..
        } => children
            .iter()
            .fold(previewable_images_in_inlines(summary), |acc, child| {
                acc.saturating_add(previewable_images_in_block(child))
            }),
        Block::List { items, .. } => items.iter().fold(0u32, |acc, item| {
            item.children.iter().fold(acc, |inner, child| {
                inner.saturating_add(previewable_images_in_block(child))
            })
        }),
        Block::Table(table) => {
            let head = table.head.iter().fold(0u32, |acc, cell| {
                acc.saturating_add(previewable_images_in_inlines(&cell.content))
            });
            table.rows.iter().fold(head, |acc, row| {
                row.iter().fold(acc, |inner, cell| {
                    inner.saturating_add(previewable_images_in_inlines(&cell.content))
                })
            })
        }
        Block::CodeBlock(_) | Block::Math { .. } | Block::Rule | Block::Custom(_) => 0,
    }
}

fn row_kind(block: &Block) -> String {
    match block {
        Block::Blockquote {
            alert: Some(alert), ..
        } => format!("alert:{alert:?}"),
        _ => block.kind().to_owned(),
    }
}

/// How far an image `height` tall in text with lines `line` tall is moved
/// down (drawing only) from the baseline it sits on. One as tall as the
/// line or less: its middle on the middle of the lowercase letters (about
/// 0.35 em above the baseline; the text's size is its line's over 1.7),
/// centered on the line. A taller one (a picture on a line of its own)
/// stays as low as a line-tall one: its bottom near the line's, as a
/// browser's, not half its height below the room the line made for it.
fn inline_image_shift(height: Points, line: f32) -> Points {
    let em = line / 1.7;
    height.min(px(line)) / 2.0 - px(0.35 * em)
}

/// A link's URL and title.
type LinkTo = (SharedString, Option<SharedString>);

/// A press on the link to `url`: reported, and opened outside the app
/// when `links` says so.
fn press_link(
    scope: Scope<TextViewEvent>,
    links: TextViewLinks,
    url: &SharedString,
    modifiers: Modifiers,
) {
    scope.emit(TextViewEvent::LinkPress(TextViewLinkPressEvent {
        url: url.clone(),
        modifiers,
        target: None,
    }));
    if links == TextViewLinks::Open && !url.starts_with('#') {
        // Whether it opened is the platform's to show; a refused URL or
        // capability is logged.
        drop(open_url(url.to_string()));
    }
}

/// Only empty or whitespace-only hrefs omit the link context menu; scheme
/// validation belongs to link opening (`open_url` / host routing), while
/// copying a link only writes plain text.
fn has_link_url(url: &str) -> bool {
    !url.trim().is_empty()
}

/// What a right click shows of `items_prop`: over the link to `url`, every
/// item visible for `url`; outside links, only non-link items. Items are read
/// untracked at click time so reactive label or selection changes never
/// re-render the document.
fn context_menu_handler(
    items_prop: Prop<Vec<TextViewMenuItem>>,
    url: Option<SharedString>,
    scope: Scope<TextViewEvent>,
    links: TextViewLinks,
) -> impl Fn(&ContextMenuEvent) + Clone + 'static {
    move |e: &ContextMenuEvent| {
        let items: Vec<_> = items_prop
            .get_untracked()
            .into_iter()
            .filter(|item| item.visible_for(url.as_deref()))
            .map(|item| (item.id, item.label))
            .collect();
        if items.is_empty() {
            return;
        }
        let menu = items
            .iter()
            .map(|(item_id, label)| {
                let id = item_id.clone();
                let url = url.clone();
                let chosen = move || {
                    match (&*id, &url) {
                        (TextViewMenuItem::OPEN_LINK, Some(url)) if has_link_url(url) => {
                            press_link(scope, links, url, Modifiers::default())
                        }
                        (TextViewMenuItem::COPY_LINK, Some(url)) if has_link_url(url) => {
                            drop(set_clipboard_text(url.to_string()))
                        }
                        _ => {}
                    }
                    scope.emit(TextViewEvent::ContextMenuSelect(
                        TextViewContextMenuSelectEvent {
                            id: id.clone(),
                            url: url.clone(),
                        },
                    ));
                };
                let entry = match item_id.as_ref() {
                    TextViewMenuItem::OPEN_LINK => MenuItem::new("Open Link"),
                    TextViewMenuItem::COPY_LINK => MenuItem::new("Copy Link"),
                    TextViewMenuItem::COPY => MenuItem::role(MenuRole::Copy),
                    other => MenuItem::new(other),
                };
                let entry = match label {
                    Some(label) => entry.label(label.to_string()),
                    None => entry,
                };
                entry.on_select(chosen)
            })
            .collect();
        drop(popup_menu_at(menu, e.page_position));
    }
}

/// A link's URL and title, borrowed from its document.
type LinkRef<'a> = (&'a str, Option<&'a str>);

/// A link's hint on an image in the link: a child of the image, which
/// takes the link's press and is the hint's anchor (an image takes no
/// children but its tooltip, which this is, as `Tooltip` is an element's).
struct LinkImageHint(nsh_core::element::Overlay);

impl IntoTooltip for LinkImageHint {
    fn apply_tooltip(self, node: &mut nsh_core::element::ElNode) {
        nsh_core::element::__hint_tooltip(node, self.0.into_element());
    }
}

/// Where an image is laid out.
#[derive(Debug, Clone, Copy)]
enum ImageFlow {
    /// On its own: a block, with an explicit measured column width in
    /// virtualized mode, or `None` in non-virtualized flex layout.
    Block(Option<Signal<Points>>),
    /// In text whose lines are this tall.
    Inline(f32),
}

/// Text `t` aligned by `align` (a paragraph's, a heading's).
fn aligned(t: Text, align: ColumnAlign) -> Text {
    match align {
        ColumnAlign::Center => t.text_center(),
        ColumnAlign::Right => t.text_right(),
        ColumnAlign::Left => t.text_left(),
        ColumnAlign::None => t,
    }
}

/// The images of content that is only images (each in a link or not), with
/// their links: shown as blocks, as gpui-kit shows a paragraph of images
/// with no text.
type ImageOnly<'a> = (
    &'a Image,
    Option<LinkRef<'a>>,
    Option<&'a [nsh_core::TextSourceSegment]>,
);
fn only_images(content: &[Inline]) -> Option<Vec<ImageOnly<'_>>> {
    fn walk<'a>(
        content: &'a [Inline],
        link: Option<LinkRef<'a>>,
        source: Option<&'a [nsh_core::TextSourceSegment]>,
        out: &mut Vec<ImageOnly<'a>>,
    ) -> bool {
        content.iter().all(|inline| match inline {
            Inline::Image(image) => {
                out.push((image, link, source));
                true
            }
            Inline::Source { content, segments } => walk(content, link, Some(segments), out),
            Inline::Link {
                url,
                title,
                content,
            } => walk(content, Some((url.as_str(), title.as_deref())), source, out),
            _ => false,
        })
    }
    let mut out = Vec::new();
    (walk(content, None, None, &mut out) && !out.is_empty()).then_some(out)
}

/// The size of an image in text with lines `line` tall, as gpui-kit's text
/// flow sizes it: its width and height, one of them and the other from its
/// aspect ratio (`aspect`, once known; a line until then), or neither and
/// three quarters of a line tall. A percentage is of the line's height,
/// the length gpui-kit resolves it against in text.
fn inline_image_size(
    width: Option<ImageLength>,
    height: Option<ImageLength>,
    aspect: Option<f32>,
    line: f32,
) -> Size<Points> {
    let resolve = |length: ImageLength| match length {
        ImageLength::Points(points) => points,
        ImageLength::Fraction(fraction) => fraction.of(px(line)),
    };
    let (w, h) = match (width.map(resolve), height.map(resolve)) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, aspect.map_or(px(line), |a| w / a)),
        (None, Some(h)) => (aspect.map_or(h, |a| h * a), h),
        (None, None) => {
            let h = px(line * 0.75);
            (h * aspect.unwrap_or(1.0), h)
        }
    };
    Size::new(w.max(px(1.0)), h.max(px(1.0)))
}

#[module]
impl TextView {
    /// Markdown `markdown` read into a document, as the `markdown` prop
    /// reads it (with `options` and `extensions`).
    pub fn parse(
        markdown: String,
        options: Option<MarkdownOptions>,
        extensions: Option<Vec<MarkdownExtension>>,
    ) -> Document {
        Parser::new()
            .options(options.unwrap_or_default())
            .extensions(extensions.unwrap_or_default())
            .markdown(&markdown)
    }

    /// HTML `html` read into a document, as the `html` prop reads it.
    pub fn parse_html(html: String, extensions: Option<Vec<MarkdownExtension>>) -> Document {
        Parser::new()
            .extensions(extensions.unwrap_or_default())
            .html(&html)
    }

    /// The text of `document` without markup (what copying a whole reply
    /// gives): blocks separated by blank lines, list items and table rows
    /// by line breaks, cells by tabs.
    pub fn plain_text(document: Document) -> String {
        document.plain_text()
    }

    /// Top-level headings of Markdown `markdown`, using the same parser,
    /// `options`, `extensions`, and block indices as [`TextView`].
    pub fn headings(
        markdown: String,
        options: Option<MarkdownOptions>,
        extensions: Option<Vec<MarkdownExtension>>,
    ) -> Vec<TextViewHeading> {
        let doc = Parser::new()
            .options(options.unwrap_or_default())
            .extensions(extensions.unwrap_or_default())
            .markdown(&markdown);
        extract_headings(&doc)
    }

    /// Ensures the math engine and KaTeX font pack are loaded (async on Web WASM, immediate on native).
    pub async fn prepare_math() -> bool {
        super::formula::ensure_ready().await
    }

    /// Typesets a TeX formula into a self-contained SVG with vector glyph outlines.
    pub fn render_math_svg(
        tex: String,
        display: Option<bool>,
        font_size: Option<f64>,
    ) -> Option<String> {
        super::formula::render_svg(
            &tex,
            display.unwrap_or(true),
            font_size.unwrap_or(18.0) as f32,
        )
    }
}

/// Lines that stand out more than the theme's borders (quotes' and
/// rules'): the text's color, faint.
fn strong_border() -> AdaptiveColor {
    theme().foreground.opacity(0.15)
}

/// Code in text: monospace, smaller, on a rounded background (the text's
/// color, faint, so it shows on any surface).
fn code_span(span: Text) -> Text {
    span.font_family(mono_font)
        .text_size(px(CODE_SIZE))
        .bg(move || theme().foreground.opacity(0.06))
        .rounded(px(4.0))
}

/// The color of an alert of kind `alert`: GitHub's alert colors (shadcn's
/// tokens have no status colors), a caution the theme's `destructive`.
fn alert_color(alert: Alert) -> AdaptiveColor {
    match alert {
        Alert::Note => AdaptiveColor::rgb(0x0969da, 0x4493f8),
        Alert::Tip => AdaptiveColor::rgb(0x1a7f37, 0x3fb950),
        Alert::Important => AdaptiveColor::rgb(0x8250df, 0xab7df8),
        Alert::Warning => AdaptiveColor::rgb(0x9a6700, 0xd29922),
        Alert::Caution => theme().destructive,
    }
}

/// Search matches' background (the `Editor`'s amber), at 25%, the
/// current one's at 55%.
const SEARCH_MATCH: AdaptiveColor = AdaptiveColor::rgb(0xfbbf24, 0xa14906);

/// Highlighted text's background, at 40% (`==text==`, `<mark>`): a
/// marker's yellow.
const HIGHLIGHT: AdaptiveColor = AdaptiveColor::rgb(0xfde047, 0xca8a04);

/// The theme's monospaced font (`font-mono`), else the system's.
fn mono_font() -> SharedString {
    theme()
        .font_mono
        .clone()
        .unwrap_or_else(|| SharedString::from("monospace"))
}

// The reading typography (sizes in points), after Allsum's documents.

/// The text's size.
const BODY_SIZE: f32 = 15.0;
/// The text's line height, a multiple of its size.
const BODY_LINE: f32 = 1.7;
/// The size of code.
const CODE_SIZE: f32 = 13.0;
/// The line height of code blocks, a multiple of [`CODE_SIZE`].
const CODE_LINE: f32 = 1.6;
/// How many Cells each of `table`'s columns takes in a terminal: its
/// widest cell's widest line (`cells` measures one), at least one; a
/// spanning cell widens its last column by what its columns and the rules
/// between them lack.
fn column_cells(table: &Table, cells: impl Fn(&str) -> usize) -> Vec<usize> {
    let columns = table.columns().max(1);
    let mut widths = vec![1; columns];
    let mut spans = Vec::new();
    for row in std::iter::once(&table.head).chain(&table.rows) {
        let mut col = 0;
        for cell in row {
            if col >= columns {
                break;
            }
            let span = cell.span().min(columns - col);
            let mut text = String::new();
            super::document::inline_text(&cell.content, &mut text);
            let width = text.lines().map(&cells).max().unwrap_or(0);
            match span {
                1 => widths[col] = widths[col].max(width),
                _ => spans.push((col, span, width)),
            }
            col += span;
        }
    }
    for (col, span, width) in spans {
        let has = widths[col..col + span].iter().sum::<usize>() + 3 * (span - 1);
        if width > has {
            widths[col + span - 1] += width - has;
        }
    }
    widths
}

/// The narrowest a terminal's table narrows a column to: 6 Cells.
const MIN_COLUMN: usize = 6;

/// `natural`'s column widths fitted to `room` Cells (none yet: as they
/// are): the widest column narrowed a Cell at a time, its cells wrapping,
/// until the table and its rules (a `│` before each column and after the
/// last, a Cell each side in each) fit or every column is down to
/// [`MIN_COLUMN`], when it scrolls.
fn fit_columns(natural: &[usize], room: usize) -> Vec<usize> {
    let mut widths = natural.to_vec();
    if room == 0 {
        return widths;
    }
    let budget = room.saturating_sub(3 * widths.len() + 1);
    while widths.iter().sum::<usize>() > budget {
        let widest = widths
            .iter()
            .enumerate()
            .filter(|(_, w)| **w > MIN_COLUMN)
            .max_by_key(|(i, w)| (**w, std::cmp::Reverse(*i)))
            .map(|(i, _)| i);
        let Some(i) = widest else {
            break;
        };
        widths[i] -= 1;
    }
    widths
}

/// A table's rule in a terminal across columns `widths` Cells wide, each
/// padded a Cell on both sides: `ends[0]`, `ends[1]` between two columns,
/// `ends[2]`.
fn table_rule(widths: &[usize], ends: [char; 3]) -> String {
    let mut line = String::from(ends[0]);
    for (i, w) in widths.iter().enumerate() {
        if i > 0 {
            line.push(ends[1]);
        }
        line.extend(std::iter::repeat_n('─', w + 2));
    }
    line.push(ends[2]);
    line
}

/// `content` in a terminal's band: a Cell of padding each side, no rows,
/// as wide as `content` up to the text's width, from the text's left
/// edge (not stretched, so it does not reach across the padding of a card
/// around the document, as a band of its own would).
fn terminal_band(content: impl IntoElement) -> View {
    view()
        .flex_none()
        .max_w(relative(1.0))
        .px(crate::terminal::cell_width())
        .child(content)
}

fn alert_part_glyph(alert: Alert) -> (Part, &'static str) {
    match alert {
        Alert::Note => (Part::AlertNote, "i"),
        Alert::Tip => (Part::AlertTip, "✓"),
        Alert::Important => (Part::AlertImportant, "i"),
        Alert::Warning => (Part::AlertWarning, "!"),
        Alert::Caution => (Part::AlertCaution, "!"),
    }
}

fn replacement_segments(
    rendered: &str,
    segments: &[nsh_core::TextSourceSegment],
) -> Vec<nsh_core::TextSourceSegment> {
    let Some(start) = segments.iter().map(|s| s.source_start).min() else {
        return Vec::new();
    };
    if rendered.is_empty() {
        return Vec::new();
    }
    let end = segments.iter().map(|s| s.source_end).max().unwrap_or(start);
    vec![nsh_core::TextSourceSegment {
        start: 0,
        end: rendered.encode_utf16().count() as u32,
        source_start: start,
        source_end: end,
        kind: nsh_core::TextSourceKind::Replacement,
    }]
}

fn inline_source_bounds(content: &[Inline]) -> Option<(u64, u64)> {
    let mut bounds: Option<(u64, u64)> = None;
    let mut extend = |start: u64, end: u64| match &mut bounds {
        Some((s, e)) => {
            *s = (*s).min(start);
            *e = (*e).max(end);
        }
        None => bounds = Some((start, end)),
    };
    for inline in content {
        match inline {
            Inline::Source { content, segments } => {
                for seg in segments {
                    extend(seg.source_start, seg.source_end);
                }
                if let Some((s, e)) = inline_source_bounds(content) {
                    extend(s, e);
                }
            }
            Inline::Strong { content }
            | Inline::Emphasis { content }
            | Inline::Strikethrough { content }
            | Inline::Underline { content }
            | Inline::Highlight { content, .. }
            | Inline::TextStyle { content, .. }
            | Inline::Superscript { content }
            | Inline::Subscript { content }
            | Inline::Small { content }
            | Inline::Link { content, .. }
            | Inline::Mark { content, .. } => {
                if let Some((s, e)) = inline_source_bounds(content) {
                    extend(s, e);
                }
            }
            Inline::Custom(node) => {
                for seg in &node.source {
                    extend(seg.source_start, seg.source_end);
                }
                if let Some((s, e)) = inline_source_bounds(&node.content) {
                    extend(s, e);
                }
            }
            _ => {}
        }
    }
    bounds
}

/// Whether a terminal leaves `block` out, its row and the blank row
/// before it with it: a rule, as the blank row between the blocks around
/// it is the break. Images show, with alt text or without: the terminal
/// draws the picture.
fn blank_in_terminal(block: &Block) -> bool {
    matches!(block, Block::Rule)
}

/// A browser's list markers by depth: disc, circle, square.
fn bullet(depth: u8) -> &'static str {
    match depth {
        0 => "•",
        1 => "◦",
        _ => "▪",
    }
}

/// The size of footnotes' text.
const SMALL_SIZE: f32 = 13.0;
/// The size of tables' text.
const TABLE_SIZE: f32 = 14.0;
/// The line height of tables' text, a multiple of [`TABLE_SIZE`].
const TABLE_LINE: f32 = 1.55;
/// The space between blocks (0.75em).
const BLOCK_GAP: f32 = BODY_SIZE * 0.75;
/// The space between list items (0.25em).
const ITEM_GAP: f32 = BODY_SIZE * 0.25;
/// The indent of list items, their markers in it (1.4em).
const LIST_INDENT: f32 = BODY_SIZE * 1.4;
// Extra leading indent per digit past single-digit ordered markers so wide
// numbers stay inside x >= 0 when parent-viewport virtualization clips cells.
const ORDERED_DIGIT_STEP: f32 = BODY_SIZE * 0.7;
const MARKER_GAP: f32 = 6.0;
/// Minimum width of the box a list marker is right-aligned in before content.
const MARKER_BOX: f32 = BODY_SIZE * 3.0;

#[derive(Clone, Copy)]
enum ListIndent {
    Static(f32),
    Reactive(Memo<f32>),
}

fn decimal_digits(mut n: usize) -> usize {
    let mut digits = 1;
    while n >= 10 {
        n /= 10;
        digits += 1;
    }
    digits
}

fn list_indent(ordered: bool, start: u32, total: usize) -> f32 {
    if !ordered {
        return LIST_INDENT;
    }
    let last = (start as usize).saturating_add(total.saturating_sub(1));
    let extra = decimal_digits(last).saturating_sub(1);
    LIST_INDENT + extra as f32 * ORDERED_DIGIT_STEP
}
/// The size of a task item's box.
const TASK_BOX: f32 = 15.0;
/// The size of an alert's icon.
const ALERT_ICON: f32 = 16.0;

const DEFERRED_RUN: usize = 20;

fn regular_table_shape(block: &Block) -> Option<(usize, Vec<ColumnAlign>)> {
    let Block::Table(table) = block else {
        return None;
    };
    let n = table.head.len();
    (n > 0
        && table.align.len() <= n
        && std::iter::once(&table.head)
            .chain(&table.rows)
            .all(|row| row.len() == n && row.iter().all(|c| c.span() == 1)))
    .then(|| (n, table.align.clone()))
}

/// Inlines whose rendered copy is exactly their document text.
fn copyable_inlines(inlines: &[Inline]) -> bool {
    inlines.iter().all(|inline| match inline {
        Inline::Text { .. } | Inline::Code { .. } | Inline::Keyboard { .. } | Inline::Break => true,
        Inline::Source { content, .. }
        | Inline::Strong { content }
        | Inline::Emphasis { content }
        | Inline::Strikethrough { content }
        | Inline::Underline { content }
        | Inline::Highlight { content, .. }
        | Inline::CodeMarked { content }
        | Inline::SearchMatch { content, .. }
        | Inline::TextStyle { content, .. }
        | Inline::Superscript { content }
        | Inline::Subscript { content }
        | Inline::Small { content } => copyable_inlines(content),
        _ => false,
    })
}

/// The runs of a long list (`Cx::deferred_list`) a row has shown, by their
/// first item: made with the row, outside its renders, so a render again
/// (a theme, a prop) keeps the rows a scroll brought in.
#[derive(Clone)]
struct ShownRuns {
    owner: Owner,
    runs: Rc<std::cell::RefCell<std::collections::HashMap<usize, Signal<bool>>>>,
}

impl Default for ShownRuns {
    fn default() -> Self {
        Self {
            owner: Owner::current(),
            runs: Rc::default(),
        }
    }
}

impl ShownRuns {
    /// Whether the run from item `from` is shown, made in the row's scope.
    fn run(&self, from: usize) -> Signal<bool> {
        *self
            .runs
            .borrow_mut()
            .entry(from)
            .or_insert_with(|| self.owner.run(|| signal(false)))
    }

    /// Shows the run from item `from` at the next frame, not in the render
    /// that asks: a task of the row's, so it outlives the probe that asked.
    fn show(&self, from: usize) {
        let run = self.run(from);
        self.owner.run(|| {
            request_animation_frame(move |_| run.set(true));
        });
    }
}

/// Each column at least its floor, and the spare width shared out in
/// proportion to its estimated content width ([`column_width`]). The
/// shares are flexible (`fr`), not `auto`: an `auto` maximum is the cells'
/// measured max-content, so the cell being written (or a text measured
/// again in a later layout round of the same commit) would move every
/// column and re-place every cell of every row. These tracks change only
/// when the estimates do.
fn grid_tracks(floors: &[f32], widths: &[f32]) -> SharedString {
    if floors.is_empty() {
        return SharedString::from("");
    }
    // `Part::TableGrid` draws a 1 pt left border (`border_l_1`), so its
    // content box is 1 pt narrower than its `min_w` (`rems(floors.sum())`).
    // Reserve that 1 pt out of the track floors (and floor to 0.01 pt
    // instead of rounding up) so the tracks never push the grid 1 pt past
    // its own `min_w` and spuriously overflow `Part::TableScroll`.
    let share = 1.0 / floors.len() as f32;
    floors
        .iter()
        .zip(widths)
        .map(|(f, w)| {
            let floor =
                (((*f * nsh_core::geometry::REM_SIZE.0 - share).max(0.0)) * 100.0).floor() / 100.0;
            format!("minmax({floor:.2}px, {:.2}fr)", w.max(*f).max(1.0))
        })
        .collect::<Vec<_>>()
        .join(" ")
        .into()
}

#[derive(Clone, PartialEq)]
struct GridRow {
    index: usize,
    cells: Rc<[super::TableCell]>,
    // The document's last row, whose last cell the caret follows.
    tail: bool,
    // Column floors through this row, so replacing even the widest last
    // cell restores the right minimum without measuring earlier cells.
    floors: Rc<[f32]>,
    // Estimated content widths through this row ([`column_width`]), the
    // columns' shares of the spare width.
    widths: Rc<[f32]>,
}

/// Rows per grid block of a streaming table.
const GRID_CHUNK: usize = 32;

#[derive(Clone, PartialEq)]
struct GridChunk {
    index: usize,
    rows: Vec<GridRow>,
}

#[derive(Default)]
struct GridRowCache(Vec<GridRow>);

impl GridRowCache {
    fn update(&mut self, table: &Table, columns: usize, last: bool) -> Vec<GridRow> {
        let rows = std::iter::once(&table.head).chain(&table.rows);
        let same = self
            .0
            .iter()
            .zip(rows.clone())
            .take_while(|(old, row)| old.cells.as_ref() == row.as_slice())
            .count();
        self.0.truncate(same);
        for (index, cells) in rows.enumerate().skip(same) {
            let (mut floors, mut widths) = self.0.last().map_or_else(
                || (vec![0.0; columns], vec![0.0; columns]),
                |r| (r.floors.to_vec(), r.widths.to_vec()),
            );
            for ((floor, width), cell) in floors.iter_mut().zip(&mut widths).zip(cells) {
                *floor = floor.max(column_floor(std::iter::once(cell)));
                *width = width.max(column_width(std::iter::once(cell)));
            }
            self.0.push(GridRow {
                index,
                cells: cells.clone().into(),
                tail: false,
                floors: floors.into(),
                widths: widths.into(),
            });
        }
        // Cells can compare equal while the table stops being last (or
        // shrinks): the document's last row changes independently of them.
        let n = self.0.len();
        for (i, r) in self.0.iter_mut().enumerate() {
            r.tail = last && i + 1 == n;
        }
        self.0.clone()
    }
}

#[derive(Clone)]
struct ListRow {
    index: usize,
    item: Rc<ListItem>,
    // The last item of the document's last block, which the caret and a
    // fading tail follow.
    tail: bool,
}

/// By pointer: the cache keeps an unchanged item's allocation, so another
/// allocation is a changed item.
impl PartialEq for ListRow {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index && self.tail == other.tail && Rc::ptr_eq(&self.item, &other.item)
    }
}

/// The items of a streaming list, an unchanged one keeping its allocation.
#[derive(Default)]
struct ListItemCache(Vec<ListRow>);

impl ListItemCache {
    fn update(&mut self, items: &[ListItem], last: bool) -> Vec<ListRow> {
        let same = self
            .0
            .iter()
            .zip(items)
            .take_while(|(old, item)| *old.item == **item)
            .count();
        self.0.truncate(same);
        self.0.extend(
            items
                .iter()
                .enumerate()
                .skip(same)
                .map(|(index, item)| ListRow {
                    index,
                    item: Rc::new(item.clone()),
                    tail: false,
                }),
        );
        let n = self.0.len();
        for (i, r) in self.0.iter_mut().enumerate() {
            r.tail = last && i + 1 == n;
        }
        self.0.clone()
    }
}

/// What comes before a block in its column, for the room above it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Before {
    /// Nothing: the block is the first.
    Nothing,
    /// A heading.
    Heading,
    /// A horizontal rule.
    Rule,
    /// Another block.
    Block,
    /// An alert (another block).
    Alert,
}

impl Before {
    fn of(block: Option<&Block>) -> Self {
        match block {
            None => Self::Nothing,
            Some(Block::Heading { .. }) => Self::Heading,
            Some(Block::Rule) => Self::Rule,
            Some(Block::Blockquote { alert: Some(_), .. }) => Self::Alert,
            Some(_) => Self::Block,
        }
    }
}

/// A heading level's typography.
struct Heading {
    size: f32,
    /// The line height, a multiple of the size.
    line: f32,
    /// The letter spacing, in ems.
    tracking: f32,
    /// The room above it after a block, in ems.
    above: f32,
}

impl Heading {
    fn of(level: u8) -> Self {
        match level {
            1 => Self {
                size: 27.0,
                line: 1.25,
                tracking: -0.02,
                above: 1.1,
            },
            2 => Self {
                size: 20.0,
                line: 1.35,
                tracking: -0.012,
                above: 1.6,
            },
            3 => Self {
                size: 17.0,
                line: 1.35,
                tracking: -0.012,
                above: 1.4,
            },
            _ => Self {
                size: BODY_SIZE,
                line: 1.35,
                tracking: -0.012,
                above: 1.4,
            },
        }
    }

    /// Its top margin: its room above it less the column's gap (none
    /// first, less after another heading).
    fn margin_top(&self, before: Before) -> f32 {
        let above = match before {
            Before::Nothing => return 0.0,
            Before::Heading => 0.6,
            Before::Block | Before::Alert | Before::Rule => self.above,
        };
        (self.size * above - BLOCK_GAP).max(0.0)
    }
}

/// The width in rems below which a table column stops shrinking (and the
/// table scrolls): about half its content, so long text wraps to two lines
/// or so, clamped to 10 to 30 rems so a huge column cannot push the scroll
/// threshold arbitrarily far; a narrower column keeps its content width
/// plus room for the cells' padding, so it never wraps. The content is
/// estimated from the cells' text, as text is measured on the platforms.
fn column_floor<'a>(cells: impl Iterator<Item = &'a super::TableCell>) -> f32 {
    const MIN: f32 = 10.0;
    const MAX: f32 = 30.0;
    const PADDING: f32 = 2.0;
    let content = column_content(cells);
    (content + PADDING).min((content / 2.0).clamp(MIN, MAX))
}

/// A column's estimated width in ems when nothing wraps: its widest line
/// and the cell padding.
fn column_width<'a>(cells: impl Iterator<Item = &'a super::TableCell>) -> f32 {
    column_content(cells) + 2.0
}

fn column_content<'a>(cells: impl Iterator<Item = &'a super::TableCell>) -> f32 {
    cells
        .map(|cell| {
            let mut text = String::new();
            super::document::inline_text(&cell.content, &mut text);
            text.lines().map(text_width).fold(0.0, f32::max)
        })
        .fold(0.0, f32::max)
}

/// The width of `line` in ems, estimated: wide (East Asian) characters
/// are an em, spaces a third, the rest a little over half.
fn text_width(line: &str) -> f32 {
    line.chars()
        .map(|c| match c as u32 {
            0x20 => 0.3,
            0x1100..=0x115f
            | 0x2e80..=0xa4cf
            | 0xac00..=0xd7a3
            | 0xf900..=0xfaff
            | 0xfe30..=0xfe4f
            | 0xff00..=0xff60
            | 0xffe0..=0xffe6
            | 0x1f300..=0x1faff
            | 0x20000..=0x3fffd => 1.0,
            _ => 0.6,
        })
        .sum()
}

/// The built-in copy action's icon (the gallery's copy glyph), which fades
/// and shrinks away as a check springs in once `done` goes to 1.
fn copy_icon(done: &AnimatedValue) -> AnyElement {
    let muted = theme().muted_foreground;
    let ok = theme().foreground;
    // The gallery's copy and check glyphs, drawn on a 20 unit grid scaled
    // to the icon's 14 pt.
    const K: f32 = 14.0 / 20.0;
    let polyline = |painter: Painter, points: &[f32]| {
        let mut painter = painter.begin_path().move_to(points[0] * K, points[1] * K);
        for p in points[2..].chunks(2) {
            painter = painter.line_to(p[0] * K, p[1] * K);
        }
        painter.stroke()
    };
    let pen = |painter: Painter, c| {
        painter
            .stroke_style(c)
            .line_width(1.6 * K)
            .line_cap(nsh_core::canvas::LineCap::Round)
            .line_join(nsh_core::canvas::LineJoin::Round)
    };
    let sheets = canvas(move || {
        let painter = pen(Painter::new(), color(muted))
            .begin_path()
            .round_rect(
                bounds(
                    point(px(7.0 * K), px(7.0 * K)),
                    size(px(10.0 * K), px(10.0 * K)),
                ),
                px(2.5 * K),
            )
            .stroke();
        polyline(
            painter,
            &[
                13.0, 4.5, 13.0, 4.0, 12.0, 3.0, 4.0, 3.0, 3.0, 4.0, 3.0, 12.0, 4.0, 13.0, 4.5,
                13.0,
            ],
        )
    });
    let check = canvas(move || {
        polyline(
            pen(Painter::new(), color(ok)),
            &[4.5, 10.5, 8.5, 14.0, 15.5, 6.0],
        )
    });
    let layer = |v: View| v.absolute().inset(px(0.0));
    view()
        .size(px(14.0))
        .child(
            layer(view())
                .bind_opacity(&done.interpolate(&[0.0, 1.0], &[1.0, 0.0]))
                .bind_scale(&done.interpolate(&[0.0, 1.0], &[1.0, 0.4]))
                .child(sheets.size(px(14.0))),
        )
        .child(
            layer(view())
                .bind_opacity(&done.interpolate(&[0.0, 1.0], &[0.0, 1.0]))
                .bind_scale(&done.interpolate(&[0.0, 1.0], &[0.4, 1.0]))
                .child(check.size(px(14.0))),
        )
        .into_element()
}

/// The text color that reads on background `bg`: near black on a light
/// color, near white on a dark one (by relative luminance).
fn style_without_color(style: &nsh_core::element::Style) -> nsh_core::element::Style {
    nsh_core::element::Style::from_decls(
        style
            .decls()
            .iter()
            .filter(|decl| {
                !matches!(
                    decl,
                    nsh_core::StyleDecl::Set(nsh_core::StyleKey::Color, _)
                        | nsh_core::StyleDecl::Default(nsh_core::StyleKey::Color, _)
                        | nsh_core::StyleDecl::CurrentColor(nsh_core::StyleKey::Color)
                )
            })
            .cloned(),
    )
}

fn inlines_have_mark(inlines: &[Inline]) -> bool {
    inlines.iter().any(|inline| match inline {
        Inline::Mark { .. } => true,
        Inline::Source { content, .. }
        | Inline::Strong { content }
        | Inline::Emphasis { content }
        | Inline::Strikethrough { content }
        | Inline::Underline { content }
        | Inline::Highlight { content, .. }
        | Inline::SearchMatch { content, .. }
        | Inline::TextStyle { content, .. }
        | Inline::Superscript { content }
        | Inline::Subscript { content }
        | Inline::Small { content }
        | Inline::Link { content, .. } => inlines_have_mark(content),
        _ => false,
    })
}

fn ink_on(bg: Hsla) -> Hsla {
    let c = nsh_core::color::Rgba::from(bg);
    let lin = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance = 0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b);
    if luminance > 0.18 {
        rgb(0x1f1e1c).into()
    } else {
        rgb(0xf4f3f0).into()
    }
}

#[derive(Clone, PartialEq)]
struct CodeShape {
    language: Option<String>,
    wrap: bool,
    last: bool,
}

#[derive(Clone)]
struct StreamedCode {
    shape: CodeShape,
    tokens: super::highlight::SharedTokens,
}

impl PartialEq for StreamedCode {
    fn eq(&self, other: &Self) -> bool {
        self.shape == other.shape && std::sync::Arc::ptr_eq(&self.tokens, &other.tokens)
    }
}

/// A code block's annotated `content`, when it has one whose plain text is
/// its `code` (what copying takes): other content would show one text and
/// copy another, so it is ignored with a warning.
fn annotated(code: &CodeBlock) -> Option<&[Inline]> {
    if code.content.is_empty() {
        return None;
    }
    if super::document::has_annotated_content(code) {
        Some(&code.content)
    } else {
        log::warn!("TextView: a code block's content does not spell its code; showing the code");
        None
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::geometry::{Percentage, Points};

    use super::*;

    #[test]
    fn context_menu_link_schemes() {
        let mut item = TextViewMenuItem::new("custom");
        assert!(item.visible_for(None));
        assert!(!TextViewMenuItem::new("openLink").visible_for(None));
        assert!(TextViewMenuItem::new("copyLink").visible_for(Some("#heading")));
        item.link_schemes = Some(vec!["path".into(), "file".into(), "app+doc".into()]);
        assert!(!item.visible_for(None));
        for url in [
            "docs/a.md",
            "src/main.rs:42",
            "/tmp/a",
            r"C:\a",
            "D:/a",
            "FILE:///a",
            "app+doc:1",
        ] {
            assert!(item.visible_for(Some(url)), "{url}");
        }
        for url in [
            "",
            " #heading",
            "?q=1",
            "https://x",
            "mailto:a",
            "data:text",
            "app+doc2:x",
            "path:x",
        ] {
            assert!(!item.visible_for(Some(url)), "{url}");
        }
        item.link_schemes = Some(vec![]);
        assert!(!item.visible_for(Some("docs/a.md")));
    }

    #[test]
    fn streaming_table_retains_completed_cells_and_restores_column_floors() {
        let cell =
            |text: &str| super::super::TableCell::new(vec![Inline::Text { text: text.into() }]);
        let mut table = Table {
            head: vec![cell("H")],
            rows: vec![vec![cell("a")]],
            ..Default::default()
        };
        let mut cache = GridRowCache::default();
        let initial = cache.update(&table, 1, true);
        table.rows.push(vec![cell(&"宽".repeat(40))]);
        let wider = cache.update(&table, 1, true);
        assert!(Rc::ptr_eq(&initial[1].cells, &wider[1].cells));
        assert!(wider[2].floors[0] > initial[1].floors[0]);
        table.rows[1] = vec![cell("")];
        let narrower = cache.update(&table, 1, true);
        assert!(Rc::ptr_eq(&initial[1].cells, &narrower[1].cells));
        assert_eq!(narrower[2].floors, initial[1].floors);
        assert_eq!(narrower[2].widths, initial[1].widths);
        table.rows.clear();
        let truncated = cache.update(&table, 1, true);
        assert_eq!(truncated.len(), 1);
        assert!(Rc::ptr_eq(&initial[0].cells, &truncated[0].cells));
    }

    #[test]
    fn table_tracks_share_the_spare_width_by_estimated_content() {
        // Flexible shares, so measuring a cell again cannot move a column;
        // 1 pt is reserved across the floors for `TableGrid`'s left border.
        assert_eq!(
            grid_tracks(&[10.0, 4.0], &[24.0, 0.5]),
            "minmax(159.50px, 24.00fr) minmax(63.50px, 4.00fr)"
        );
    }

    fn image(src: &str) -> Inline {
        Inline::Image(Image::new(src))
    }

    #[test]
    fn a_terminals_table_columns_are_their_widest_cells_and_spans_widen_the_last() {
        let cell = |t: &str| super::super::TableCell::new(vec![Inline::Text { text: t.into() }]);
        let mut wide = cell("A cell spanning both");
        wide.colspan = Some(2);
        let table = Table {
            head: vec![cell("Platform"), cell("Views")],
            rows: vec![vec![cell("iOS"), cell("UIKit")], vec![wide]],
            ..Table::default()
        };
        let widths = column_cells(&table, |l| l.chars().count());
        // "Platform" 8; "Views" 5, widened so the span's 20 fit 8 + 3 + 9.
        assert_eq!(widths, vec![8, 9]);
        assert_eq!(table_rule(&[2, 1], ['┌', '┬', '┐']), "┌────┬───┐");
    }

    #[test]
    fn content_of_images_alone_is_shown_as_blocks() {
        let link = |content| Inline::Link {
            url: "https://x.y".into(),
            title: Some("X".into()),
            content,
        };
        let content = [image("a.png"), link(vec![image("b.png")])];
        let images = only_images(&content).unwrap();
        let found: Vec<_> = images
            .iter()
            .map(|(i, l, _)| (i.src.as_str(), *l))
            .collect();
        assert_eq!(
            found,
            [("a.png", None), ("b.png", Some(("https://x.y", Some("X"))))]
        );
        // Text, even a space, puts the images in its lines, as gpui-kit's
        // text flow does.
        assert!(only_images(&[image("a.png"), Inline::text(" "), image("b.png")]).is_none());
        assert!(only_images(&[link(vec![image("a.png"), Inline::text("x")])]).is_none());
        assert!(only_images(&[]).is_none());
    }

    #[test]
    fn images_in_text_are_sized_as_gpui_kits_flow_sizes_them() {
        let pt = |p: f32| Some(ImageLength::Points(Points(p)));
        let size = |w: f32, h: f32| Size::new(px(w), px(h));
        let line = 24.0;
        // Both given.
        assert_eq!(
            inline_image_size(pt(32.0), pt(20.0), Some(2.0), line),
            size(32.0, 20.0)
        );
        // One given: the other from the aspect ratio, a line until known.
        assert_eq!(
            inline_image_size(pt(40.0), None, Some(2.0), line),
            size(40.0, 20.0)
        );
        assert_eq!(
            inline_image_size(pt(40.0), None, None, line),
            size(40.0, 24.0)
        );
        assert_eq!(
            inline_image_size(None, pt(10.0), Some(2.0), line),
            size(20.0, 10.0)
        );
        assert_eq!(
            inline_image_size(None, pt(10.0), None, line),
            size(10.0, 10.0)
        );
        // Neither: three quarters of the line tall.
        assert_eq!(
            inline_image_size(None, None, Some(2.0), line),
            size(36.0, 18.0)
        );
        assert_eq!(inline_image_size(None, None, None, line), size(18.0, 18.0));
        // A percentage is of the line's height.
        let half = Some(ImageLength::Fraction(Percentage(0.5)));
        assert_eq!(inline_image_size(half, half, None, line), size(12.0, 12.0));
        // Never below a point.
        assert_eq!(
            inline_image_size(pt(0.0), pt(0.0), None, line),
            size(1.0, 1.0)
        );
    }

    /// An inline image as tall as its line or less is centered on it; a
    /// taller one (a 300pt picture after a `<br>`) is not moved down half
    /// its height, which left a blank as tall above it.
    #[test]
    fn a_tall_inline_image_is_not_moved_down_half_its_height() {
        let line = 25.5;
        let em = line / 1.7;
        let close = |a: Points, b: f32| (a.0 - b).abs() < 1e-3;
        assert!(close(inline_image_shift(px(10.0), line), 5.0 - 0.35 * em));
        let at_line = 12.75 - 0.35 * em;
        assert!(close(inline_image_shift(px(line), line), at_line));
        assert!(close(inline_image_shift(px(300.0), line), at_line));
    }

    /// An email's `cid:` / `mid:` parts never load: their images show
    /// their alt text instead of a blank box their size.
    #[test]
    fn email_part_images_are_not_loadable() {
        assert!(!loadable("cid:logo@example.com"));
        assert!(!loadable(" CID:logo"));
        assert!(!loadable("mid:a@b/c"));
        assert!(loadable("https://example.com/a.png"));
        assert!(loadable("data:image/png;base64,AAAA"));
        assert!(loadable("images/cid.png"));
    }

    /// Render props take closures of the value they render, events their
    /// data, as the setters of other props take their values (built, not
    /// run: an element is made in a component's reactive scope; the core's
    /// tests render a render prop set so).
    #[test]
    fn builds_with_render_closures_and_listeners() {
        let _build = || {
            text_view()
                .markdown("# Title")
                .selectable(true)
                .render_image(
                    |InContext(image, _): &InContext<Image, TextViewImageContext>| {
                        text(image.alt.clone())
                    },
                )
                .render_code_block(|code: &CodeBlock| text(code.code.clone()))
                .on_link_press(|_event: &TextViewLinkPressEvent| {})
                .into_element()
        };
    }
    #[component]
    fn LinksAcrossReplacement() -> impl IntoElement {
        let source = signal(SharedString::from("[same](file.txt)"));
        let first = signal(None::<TextViewLinkTarget>);
        let presses = signal(0);
        let status = signal(String::from("ready"));
        view()
            .flex_col()
            .child(
                view()
                    .test_id("replace")
                    .h(px(30.0))
                    .on_press(move || source.set("[same][ref]\n\n[ref]: file.txt".into())),
            )
            .child(view().test_id("kind").h(px(30.0)).on_press(move || {
                source.set(format!("{}\n---", source.get_untracked()).into());
            }))
            .child(view().test_id("old").h(px(30.0)).on_press(move || {
                status.set(format!(
                    "old {}",
                    first
                        .get_untracked()
                        .is_some_and(|target| target.focus_native())
                ))
            }))
            .child(text(move || status.get()))
            .child(
                text_view()
                    .source_id("message")
                    .markdown(move || Some(source.get()))
                    .on_link_press(move |event: &TextViewLinkPressEvent| {
                        let target = event.target.clone().expect("original Link capability");
                        first.set(Some(target.clone()));
                        presses.update(|n| *n += 1);
                        status.set(format!(
                            "press {} focus {}",
                            presses.get_untracked(),
                            target.focus_native()
                        ));
                    }),
            )
    }

    #[test]
    fn a_same_value_link_after_source_replacement_has_a_new_live_focus_capability() {
        use nsh_core::{Size, element::Root};
        use nsh_testing::Headless;
        let mut app = Headless::start(nsh_engine::EngineConfig {
            viewport: Size::new(px(500.0), px(400.0)),
            ..nsh_engine::EngineConfig::new(Root::of::<LinksAcrossReplacement>())
        })
        .unwrap();
        app.wait_for("text:same").unwrap();
        app.press("text:same").unwrap();
        app.wait_for("press 1 focus true").unwrap();
        // Prefix append keeps the source but changes this row's kind.
        app.press("id:kind").unwrap();
        app.wait_for("role:header").unwrap();
        app.press("id:old").unwrap();
        app.wait_for("old false").unwrap();
        app.press("text:same").unwrap();
        app.wait_for("press 2 focus true").unwrap();
        app.press("id:replace").unwrap();
        app.wait_for("text:same").unwrap();
        app.press("id:old").unwrap();
        app.wait_for("old false").unwrap();
        app.press("text:same").unwrap();
        app.wait_for("press 3 focus true").unwrap();
        let node = app.screen().press_target("text:same").unwrap().unwrap();
        assert!(
            app.screen()
                .commands()
                .iter()
                .any(|(id, command)| *id == node && matches!(command, nsh_core::Command::Focus))
        );
    }

    #[component]
    fn OffsetExcerpt() -> impl IntoElement {
        let reader = element_ref();
        let source = signal(SharedString::from(format!(
            "{}Excerpt tail",
            "Earlier paragraph\n\n".repeat(24)
        )));
        view()
            .flex_col()
            .child(
                view()
                    .test_id("end")
                    .h(px(25.0))
                    .on_press(move || reader.scroll_to_end(false)),
            )
            .child(view().test_id("extend").h(px(25.0)).on_press(move || {
                source.set(format!("{}\n\nNew paragraph", source.get_untracked()).into());
            }))
            .child(
                list(1, move |_| {
                    text_view()
                        .markdown(move || Some(source.get()))
                        .source_id("excerpt")
                        .source_offset(4096)
                })
                .h(px(180.0))
                .element_ref(&reader),
            )
    }

    #[test]
    fn nonzero_markdown_source_offset_does_not_keep_a_settled_scroll_pinned() {
        use nsh_core::{Size, element::Root};
        use nsh_testing::Headless;
        let mut app = Headless::start(nsh_engine::EngineConfig {
            viewport: Size::new(px(400.0), px(400.0)),
            ..nsh_engine::EngineConfig::new(Root::of::<OffsetExcerpt>())
        })
        .unwrap();
        app.wait_for("text:Earlier paragraph").unwrap();
        app.press("id:end").unwrap();
        let tail = "text:Excerpt tail";
        app.wait_for(tail).unwrap();
        assert!(app.settle());
        let before = app.screen().layout(tail).unwrap().unwrap().bounds.origin.y;
        app.press("id:extend").unwrap();
        app.wait_for("text:New paragraph").unwrap();
        assert!(app.settle());
        assert_eq!(
            app.screen().layout(tail).unwrap().unwrap().bounds.origin.y,
            before
        );
    }

    #[component]
    fn DocumentViewportChoices() -> impl IntoElement {
        let page = element_ref();
        let source_id = signal(SharedString::from("first"));
        let target = signal(None::<TextViewLinkTarget>);
        let status = signal(String::from("ready"));
        let presses = signal(0);
        let source = format!(
            "```text\ncode kept across recycling\n```\n\n<details><summary>Disclosure</summary>\n\ndisclosed child\n\n</details>\n\n[saved link](file.txt)\n\n{}\n\nviewport tail",
            (0..80)
                .map(|i| format!("filler {i}\n\n"))
                .collect::<String>(),
        );
        view()
            .flex_col()
            .flex_1()
            .child(
                view()
                    .test_id("bottom")
                    .h(px(25.0))
                    .on_press(move || page.scroll_to_end(false)),
            )
            .child(view().test_id("top").h(px(25.0)).on_press(move || {
                page.scroll_to(point(px(0.0), px(0.0)), false);
            }))
            .child(view().test_id("old-link").h(px(25.0)).on_press(move || {
                status.set(format!(
                    "link live {}",
                    target
                        .get_untracked()
                        .is_some_and(|target| target.is_live())
                ));
            }))
            .child(
                view()
                    .test_id("reset")
                    .h(px(25.0))
                    .on_press(move || source_id.set("second".into())),
            )
            .child(text(move || status.get()))
            .child(
                scroll().flex_1().element_ref(&page).child(
                    text_view()
                        .markdown(source)
                        .source_id(move || Some(source_id.get()))
                        .code_block_actions(vec![
                            TextViewCodeAction::new("wrap").with_label("Wrap code"),
                        ])
                        .on_link_press(move |event: &TextViewLinkPressEvent| {
                            target.set(event.target.clone());
                            presses.update(|value| *value += 1);
                            status.set(format!("link pressed {}", presses.get_untracked()));
                        }),
                ),
            )
    }

    #[test]
    fn document_viewport_recycles_link_owners_and_retains_source_choices() {
        use nsh_core::{Size, element::Root};
        use nsh_testing::Headless;
        let mut app = Headless::start(nsh_engine::EngineConfig {
            viewport: Size::new(px(500.0), px(500.0)),
            ..nsh_engine::EngineConfig::new(Root::of::<DocumentViewportChoices>())
        })
        .unwrap();
        app.wait_for("label:Wrap code").unwrap();
        let first_wrap = app
            .screen()
            .press_target("label:Wrap code")
            .unwrap()
            .unwrap();
        let first_details = app
            .screen()
            .press_target("text:Disclosure")
            .unwrap()
            .unwrap();
        assert!(app.screen().selected("label:Wrap code").unwrap());
        app.press("label:Wrap code").unwrap();
        assert!(!app.screen().selected("label:Wrap code").unwrap());
        app.press("text:Disclosure").unwrap();
        app.wait_for("disclosed child").unwrap();
        app.press("text:saved link").unwrap();
        app.wait_for("link pressed 1").unwrap();
        app.press("id:bottom").unwrap();
        app.wait_for("viewport tail").unwrap();
        // Detached cells keep their last logical content until reused. A
        // larger viewport binds the middle rows as well, reusing those cells.
        app.set_viewport(Size::new(px(500.0), px(1800.0))).unwrap();
        app.wait_for("filler 30").unwrap();
        app.press("id:old-link").unwrap();
        app.wait_for("link live false").unwrap();
        app.set_viewport(Size::new(px(500.0), px(500.0))).unwrap();
        app.press("id:top").unwrap();
        app.wait_for("label:Wrap code").unwrap();
        assert!(!app.screen().selected("label:Wrap code").unwrap());
        assert_ne!(
            app.screen()
                .press_target("label:Wrap code")
                .unwrap()
                .unwrap(),
            first_wrap
        );
        assert_ne!(
            app.screen()
                .press_target("text:Disclosure")
                .unwrap()
                .unwrap(),
            first_details
        );
        app.wait_for("disclosed child").unwrap();
        app.press("text:saved link").unwrap();
        app.wait_for("link pressed 2").unwrap();
        app.press("id:old-link").unwrap();
        app.wait_for("link live true").unwrap();
        app.press("id:reset").unwrap();
        app.wait_for("label:Wrap code").unwrap();
        assert!(app.screen().selected("label:Wrap code").unwrap());
        assert!(!app.screen().shows("disclosed child"));
    }

    #[component]
    fn StreamingFinishPreservesSource() -> impl IntoElement {
        let streaming = signal(true);
        let first = signal(None::<TextViewLinkTarget>);
        let status = signal(String::from("ready"));
        view()
            .flex_col()
            .child(
                view()
                    .test_id("finish")
                    .h(px(30.0))
                    .on_press(move || streaming.set(false)),
            )
            .child(view().test_id("check-old").h(px(30.0)).on_press(move || {
                status.set(format!(
                    "old {}",
                    first
                        .get_untracked()
                        .is_some_and(|target| target.focus_native())
                ))
            }))
            .child(text(move || status.get()))
            .child(
                text_view()
                    .source_id("stream-msg")
                    .markdown(
                        "[keep](file.txt)

<details><summary>Toggle</summary>

inner

</details>

Middle

42",
                    )
                    .options(move || MarkdownOptions {
                        streaming: streaming.get(),
                        ..MarkdownOptions::default()
                    })
                    .on_link_press(move |event: &TextViewLinkPressEvent| {
                        let target = event.target.clone().expect("original Link capability");
                        first.set(Some(target.clone()));
                        status.set(format!("captured {}", target.focus_native()));
                    }),
            )
    }

    #[test]
    fn streaming_finish_reveals_held_digits_without_replacing_source() {
        use nsh_core::{Size, element::Root};
        use nsh_testing::Headless;
        let mut app = Headless::start(nsh_engine::EngineConfig {
            viewport: Size::new(px(500.0), px(400.0)),
            ..nsh_engine::EngineConfig::new(Root::of::<StreamingFinishPreservesSource>())
        })
        .unwrap();
        app.wait_for("text:keep").unwrap();
        assert!(!app.screen().shows("42"));
        app.press("text:Toggle").unwrap();
        app.wait_for("text:inner").unwrap();
        app.press("text:keep").unwrap();
        app.wait_for("captured true").unwrap();

        app.press("id:finish").unwrap();
        app.wait_for("text:42").unwrap();
        assert!(app.screen().shows("inner"));
        app.press("id:check-old").unwrap();
        app.wait_for("old true").unwrap();
    }

    #[component]
    fn StreamingDrainRepairsUntilDrained() -> impl IntoElement {
        let streaming = signal(true);
        let markdown = signal(SharedString::from("**Ready** "));
        view()
            .flex_col()
            .child(
                view()
                    .test_id("append-and-finish")
                    .h(px(30.0))
                    .on_press(move || {
                        markdown.set(
                            "**Ready** **strongly emphasized phrase that drains across multiple frames**\n\n7"
                                .into(),
                        );
                        streaming.set(false);
                    }),
            )
            .child(
                text_view()
                    .source_id("drain-msg")
                    .markdown(move || Some(markdown.get()))
                    .options(move || MarkdownOptions {
                        streaming: streaming.get(),
                        ..MarkdownOptions::default()
                    })
                    .stream_reveal(move || {
                        Some(crate::StreamReveal {
                            active: streaming.get(),
                            speed: 40.0,
                            ..crate::StreamReveal::default()
                        })
                    }),
            )
    }

    #[test]
    fn stream_reveal_keeps_streaming_repair_until_backlog_drains() {
        use nsh_core::{Size, element::Root};
        use nsh_testing::Headless;
        let mut config = nsh_engine::EngineConfig {
            viewport: Size::new(px(500.0), px(400.0)),
            ..nsh_engine::EngineConfig::new(Root::of::<StreamingDrainRepairsUntilDrained>())
        };
        config.clock = nsh_engine::Clock::manual(std::time::SystemTime::now());
        let mut app = Headless::start(config).unwrap();
        app.pause_clock().unwrap();
        app.wait_for("text:Ready").unwrap();

        app.press("id:append-and-finish").unwrap();
        for _ in 0..15 {
            app.run_for(std::time::Duration::from_millis(50)).unwrap();
            let texts = app.screen().texts();
            assert!(
                texts.iter().all(|t| !t.contains("**")),
                "streaming repair must stay active while backlog drains, got: {texts:?}"
            );
        }
        app.wait_for("text:7").unwrap();
    }

    #[component]
    fn ImageOffsetContainers() -> impl IntoElement {
        let scroller = element_ref();
        let initial_streaming = concat!(
            "![EmptyLead]()\n\n",
            "![Body](same.png)\n\n",
            "- ![EmptyList]() ![L0](same.png)\n",
            "  - ![L0a](same.png)\n",
            "  - ![L0b](same.png)\n",
            "- ![L1](same.png)\n\n",
            "| ![EmptyHead]() ![H0](same.png) | Col |\n",
            "| --- | --- |\n",
            "| ![C0](same.png) ![EmptyCell]() ![C1](same.png) | ![C2](same.png) |",
        );
        let source = signal(SharedString::from(initial_streaming));
        let streaming = signal(true);
        view()
            .flex_col()
            .flex_1()
            .child(view().test_id("append-grid").h(px(24.0)).on_press(move || {
                source
                    .set(format!("{}\n| ![C3](same.png) | tail |", source.get_untracked()).into());
            }))
            .child(view().test_id("to-static").h(px(24.0)).on_press(move || {
                streaming.set(false);
            }))
            .child(view().test_id("to-deferred").h(px(24.0)).on_press(move || {
                let mut md = String::from("![Lead](same.png)\n\n");
                md.push_str("- ![First](same.png)\n");
                for i in 1..125 {
                    if i == 2 {
                        md.push_str("- ![Second](same.png)\n");
                    } else {
                        md.push_str(&format!("- plain item {i}\n"));
                    }
                }
                md.push_str("- ![Last](same.png)\n");
                streaming.set(false);
                source.set(md.into());
            }))
            .child(view().test_id("scroll-end").h(px(24.0)).on_press(move || {
                scroller.scroll_to_end(false);
            }))
            .child(
                scroll()
                    .flex_1()
                    .min_h(px(0.0))
                    .element_ref(&scroller)
                    .child(
                        text_view()
                            .source_id("img-offsets")
                            .markdown(move || Some(source.get()))
                            .options(move || MarkdownOptions {
                                streaming: streaming.get(),
                                ..MarkdownOptions::default()
                            })
                            .render_image(
                                |InContext(image, ctx): &InContext<Image, TextViewImageContext>| {
                                    text(format!(
                                        "{}={}",
                                        image.alt,
                                        ctx.index.map_or_else(|| "none".into(), |i| i.to_string())
                                    ))
                                },
                            ),
                    ),
            )
    }

    #[test]
    fn image_offsets_stay_in_document_order_across_tables_and_streaming_containers() {
        use nsh_core::{Size, element::Root};
        use nsh_testing::Headless;
        let mut app = Headless::start(nsh_engine::EngineConfig {
            viewport: Size::new(px(600.0), px(800.0)),
            ..nsh_engine::EngineConfig::new(Root::of::<ImageOffsetContainers>())
        })
        .unwrap();

        // Streaming mode exercises streaming_list (including nested list) and streaming_grid,
        // skipping empty-src images so subsequent occurrence indices never shift.
        for expected in [
            "EmptyLead=none",
            "Body=0",
            "EmptyList=none",
            "L0=1",
            "L0a=2",
            "L0b=3",
            "L1=4",
            "EmptyHead=none",
            "H0=5",
            "C0=6",
            "EmptyCell=none",
            "C1=7",
            "C2=8",
        ] {
            app.wait_for(&format!("text:{expected}")).unwrap();
        }

        // Appending another streaming grid row must keep earlier indices stable and emit C3=9.
        app.press("id:append-grid").unwrap();
        app.wait_for("text:C3=9").unwrap();
        for expected in ["Body=0", "L1=4", "H0=5", "C2=8", "C3=9"] {
            assert!(
                app.shows(expected),
                "expected {expected} after streaming grid append, got: {:?}",
                app.screen().texts()
            );
        }

        // Turning off streaming exercises static Block::Table and Block::List paths.
        app.press("id:to-static").unwrap();
        assert!(app.settle());
        for expected in [
            "Body=0", "L0=1", "L0a=2", "L0b=3", "L1=4", "H0=5", "C0=6", "C1=7", "C2=8", "C3=9",
        ] {
            assert!(
                app.shows(expected),
                "expected {expected} in static mode, got: {:?}",
                app.screen().texts()
            );
        }

        // Long static list exercises deferred_list after a body image.
        app.press("id:to-deferred").unwrap();
        app.wait_for("text:Lead=0").unwrap();
        app.wait_for("text:First=1").unwrap();
        app.wait_for("text:Second=2").unwrap();
        app.press("id:scroll-end").unwrap();
        app.wait_for("text:Last=3").unwrap();
    }
}
