//! `RichEditor`: the native editing view over an [`EditorState`]
//! (`nsh/base`), after ProseMirror's `EditorView`.
//!
//! The view renders the document with primitives: a view per block (its
//! node type's part, which the app styles by name), a text per textblock
//! whose spans are its text with their marks' parts, node views
//! ([`NodeView`]) for the types the app renders itself, and the plugins'
//! decorations. Input becomes transactions natively: typed text goes
//! through plugins' `handle_text_input` (input rules) before it is
//! inserted, keys through their `handle_key_down` (keymaps) before the base
//! keymap and the view's caret movement, presses through their click hooks
//! before they select, and pastes through the clipboard hooks. The text
//! the platforms take keys, text and input methods with is an invisible
//! native input at the caret, as the code `Editor`'s. Changes go through
//! the [`EditorSession`] the view shares with the app, which hears of them
//! afterwards: the main thread never waits for JS.
//!
//! `docs/dev/rich-editor.md` has the design.

mod controller;
mod geometry;
mod geometry_handle;
mod keys;
mod node_view;
mod parts;
mod render;
mod session;
mod table;
mod touch;

use std::collections::BTreeMap;

use nsh_core::prelude::*;
use serde_json::Value;

use self::controller::Rv;
pub use self::{
    node_view::{DecorationViewCx, MarkView, NodeView, NodeViewCx, NodeViewEvent},
    parts::{PartStyles, RichEditorClasses, RichEditorStyles},
    session::{
        DispatchTransaction, EditorSession, EventListener, NodeViews, SESSION_TS_TYPE,
        SessionEvent, SessionEventKind, SessionJs, Subscriber, SubscriptionId, ViewGeometry,
        ViewRequest, set_session_js,
    },
};
use crate::rich_editor::state::EditorState;

/// A rich text editor over a document the schema defines.
#[derive(Clone, Copy, PartialEq, Props)]
pub struct RichEditorProps {
    /// The editor the view shows and edits, shared with the app's code
    /// (its state, commands, node views). Taken when the view is made: a
    /// new session needs a new view (a `key`).
    pub editor: Prop<Option<EditorSession>>,
    /// Without an `editor`: the schema, as JSON (ProseMirror's spec of
    /// `nodes` and `marks`; default the starter schema: paragraphs,
    /// headings, quotes, code, lists, images and the common marks).
    pub schema: Prop<Option<Value>>,
    /// Without an `editor`: the first document, as ProseMirror's JSON
    /// (default an empty document).
    pub content: Prop<Option<Value>>,
    /// Without an `editor`: the built-in behavior, by name: `"starter"`
    /// (the starter's keymap and input rules, the base keymap and the
    /// history), `"history"`, `"baseKeymap"`, `"markdown"` (Markdown
    /// shortcuts, paste and copy). Default `["starter"]`.
    pub plugins: Prop<Option<Vec<SharedString>>>,
    /// The document can be edited (default true); plugins can make it
    /// read-only too. A read-only editor still selects and copies.
    #[prop(default = true)]
    pub editable: Prop<bool>,
    /// The largest pasted file read, in bytes. Larger files reach
    /// `onPasteFiles` in `tooLarge` with only their name, MIME type and size.
    /// By default files of any size are read, as for an `Input`.
    #[prop(default = u64::MAX)]
    pub paste_max_size: Prop<u64>,
    /// Room kept between the selection and the editor's edges when it is
    /// scrolled into view, as ProseMirror's `scrollMargin`: one number for
    /// every side, or the sides named (each left out 0). An app with a
    /// toolbar floating over the editor's top keeps the caret clear of it
    /// with `{ top: <the toolbar's height> }`. Default 0: the selection
    /// scrolls just into the visible area. The layout does not change.
    #[prop(default)]
    pub scroll_margin: Prop<EdgeInsets>,
    /// Shown in an empty textblock while the document has no content
    /// (Tiptap's placeholder extension): the one the selection is in, at
    /// the document's top level, while the document can be edited (`showOnlyCurrent`, `includeChildren`,
    /// `showOnlyWhenEditable`), in the block's own typography and the
    /// `placeholder` part. The block an input method composes in shows
    /// the composition instead.
    pub placeholder: Prop<Option<SharedString>>,
    /// Placeholders by node type name (`{ heading: "Heading", paragraph:
    /// "Write…" }`), over `placeholder` for the blocks of those types.
    pub placeholders: Prop<Option<BTreeMap<String, String>>>,
    /// Placeholders show only while the document can be edited (default
    /// true).
    #[prop(default = true)]
    pub show_only_when_editable: Prop<bool>,
    /// Only the empty block the selection's anchor is in shows its
    /// placeholder (default true); `false`: every empty block.
    #[prop(default = true)]
    pub show_only_current: Prop<bool>,
    /// Empty blocks nested in others (in quotes, list items) show
    /// placeholders too (default false: the document's top level only).
    #[prop(default)]
    pub include_children: Prop<bool>,
    /// Which blocks around the selection take the `focusedNode` part while
    /// the editor has the focus (Tiptap's focus extension): `"all"` (the
    /// default: every block the selection is in), `"deepest"` (the
    /// innermost) or `"shallowest"` (the top-level one).
    pub focus_mode: Prop<Option<SharedString>>,
    /// The editor takes the focus when it appears.
    #[prop(default)]
    pub auto_focus: Prop<bool>,
    /// Classes of the editor's parts and of the document's nodes and marks
    /// (by type name), after their own styles.
    #[prop(default)]
    pub classes: Prop<RichEditorClasses>,
    /// Inline styles of the parts, over their classes.
    #[prop(default)]
    pub styles: Prop<RichEditorStyles>,
    /// What screen readers call the editor (default: its `placeholder`).
    pub accessibility_label: Prop<Option<SharedString>>,
    /// Shows the input accessory with this `nativeID` over the keyboard
    /// while the editor has the focus (`input_accessory_view`, TS
    /// `InputAccessoryView` of `nsh/mobile`; iOS), as `Input`'s
    /// `input_accessory` (TS `ios={{ inputAccessoryViewID }}`) does. The
    /// platforms without one show nothing.
    #[prop(rename = "inputAccessoryViewID")]
    pub input_accessory: Prop<Option<SharedString>>,
    /// The keyboard corrects what is typed, as an `Input`'s `auto_correct`
    /// (TS `autoCorrect`) lets it: spelling, the suggestions over a soft
    /// keyboard and, on iOS and macOS, smart quotes, dashes and text
    /// replacement. Default false: a document may hold code and
    /// identifiers. Turn it on for an editor of prose (notes, a message).
    #[prop(default)]
    pub auto_correct: Prop<bool>,
    /// Automatic capitalization, as an `Input`'s `auto_capitalize` (TS
    /// `autoCapitalize`). Default `"none"`; `"sentences"` is what a
    /// platform's own text view does for prose.
    #[prop(default = AutoCapitalize::None)]
    pub auto_capitalize: Prop<AutoCapitalize>,
    /// Tiptap's bubble menu: shown next to the selection while the app
    /// fills it (the app decides when, from the session's state: a link
    /// under the caret, a selection of text), above it, below it where
    /// there is no room, in an overlay that follows the text as it
    /// scrolls. It looks like nothing: the app's content is the menu.
    pub bubble_menu: Prop<Option<Slot>>,
    /// Where the bubble menu goes against the selection (default
    /// `"top"`; it flips to the other side without room).
    #[prop(default = Placement::Top)]
    pub bubble_menu_placement: Prop<Placement>,
    /// The gap between the selection and the bubble menu (default 8).
    #[prop(default = px(8.0))]
    pub bubble_menu_offset: Prop<Points>,
    /// The app's own layer over the document, inside the box that scrolls:
    /// what it holds moves with the text in the same frame (a block's
    /// handle in the margin, a marker beside a node). It covers the
    /// content box and takes no press itself; the app places its children
    /// in the content box's points, where `nodeRect` and `coordsAtPos`
    /// answer.
    pub content_layer: Prop<Option<Slot>>,
}

/// A change of a `RichEditor`'s document. The document itself is read on
/// demand (`docJson()`), never sent with every change.
#[derive(Debug, Clone, Copy, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct RichEditorChange {
    /// The state's revision after the change (it counts the transactions
    /// applied).
    pub revision: u64,
}

/// A file pasted into a `RichEditor` with its bytes (an image, a screenshot).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct RichEditorFile {
    /// Its name (`image.png` for an image without one).
    pub name: String,
    /// Its MIME type (`image/png`).
    pub mime: String,
    /// Its bytes.
    pub data: Vec<u8>,
}

/// A pasted file whose bytes exceed the editor's `pasteMaxSize`.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct RichEditorUnreadFile {
    /// Its name.
    pub name: String,
    /// Its MIME type.
    pub mime: String,
    /// Its size in bytes.
    pub size: u64,
}

/// Files pasted into a `RichEditor`, which the app inserts as it likes (an
/// image node, a link to a saved copy): the editor inserts nothing for them,
/// as Tiptap's file handler leaves them to its `onPaste`.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct RichEditorPastedFiles {
    /// Files with their bytes, in the platform's order.
    pub files: Vec<RichEditorFile>,
    /// Files over the paste size limit, without their bytes.
    pub too_large: Vec<RichEditorUnreadFile>,
    /// `file:` URLs of local files copied in a file manager.
    pub uris: Vec<String>,
    /// Plain text copied along with the files (an Office copy carries a
    /// picture of the selection as well as its text), or empty.
    pub text: String,
    /// The same content as HTML when the clipboard had it, or empty.
    pub html: String,
}

/// A `RichEditor`'s selection, in document positions.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct RichEditorSelection {
    /// The kind: `"text"`, `"node"`, `"all"` or a custom kind's id.
    pub kind: String,
    /// Where it was started.
    pub anchor: u32,
    /// Where it was extended to (the caret).
    pub head: u32,
    /// Its start.
    pub from: u32,
    /// Its end.
    pub to: u32,
    /// Whether it selects nothing (a caret).
    pub empty: bool,
}

impl RichEditorSelection {
    pub(crate) fn of(state: &EditorState) -> Self {
        let s = state.selection();
        Self {
            kind: s.json_id().to_owned(),
            anchor: s.anchor() as u32,
            head: s.head() as u32,
            from: s.from() as u32,
            to: s.to() as u32,
            empty: s.empty(),
        }
    }
}

/// How [`RichEditorApi::scroll_to_position`] places a document position.
#[derive(Debug, Clone, Copy, Default, PartialEq, JsObject)]
#[non_exhaustive]
#[prop(exact)]
pub struct RichEditorScrollOptions {
    /// Vertical alignment in the viewport. Defaults to `"nearest"`.
    pub block: Option<ScrollAlignment>,
    /// Whether to animate the scroll. Defaults to `true`.
    pub animated: Option<bool>,
}

/// A table's row or column asking for its menu (`onTableMenu`): its handle
/// was pressed and let go without dragging, after the press selected that
/// row or column. A drag moves the row or column instead and reports nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct RichEditorTableMenu {
    /// The position before the table, the `table` the table commands take
    /// (`moveTableRow`, `setColumnWidth`).
    pub table: u32,
    /// The row, for a row's handle.
    #[prop(skip_none)]
    pub row: Option<u32>,
    /// The column, for a column's handle.
    #[prop(skip_none)]
    pub column: Option<u32>,
    /// The pressed handle's box in the root view: what a menu is placed
    /// against.
    pub bounds: Bounds<Points>,
}

/// The events of a [`RichEditor`].
#[derive(Debug, Clone, PartialEq, Event)]
#[non_exhaustive]
pub enum RichEditorEvent {
    /// The laid-out document's size changed (as `Input`'s
    /// `onContentSizeChange`): its full flow extent in points, offscreen
    /// blocks included, the `content` part's padding excluded.
    ContentSizeChange {
        /// The full flow extent in points.
        content_size: Size<Points>,
    },
    /// The editor's vertical scroll offset, scrollable content size, or viewport
    /// size changed. First reports once the viewport is laid out. Sizes and
    /// offsets are in points. The scrollable size includes content padding and
    /// fills at least the viewport.
    #[args(offset, content_size, size)]
    Scroll(Point<Points>, Size<Points>, Size<Points>),
    /// A table moved inside its horizontal viewport. Content overlays may need to reposition.
    TableScroll,
    /// The document changed.
    #[args(change)]
    Change(RichEditorChange),
    /// The selection changed.
    #[args(selection)]
    SelectionChange(RichEditorSelection),
    /// Files were pasted (images, files copied in a file manager): the
    /// selection is where the app inserts them.
    #[args(paste)]
    PasteFiles(RichEditorPastedFiles),
    /// The editor took the focus.
    Focus,
    /// The editor lost the focus.
    Blur,
    /// An input method started or ended composition in this view. Reports
    /// only state transitions, after the session and composition are
    /// updated; a cancel can end composition without a document change.
    #[args(composing)]
    CompositionChange(bool),
    /// Text was typed while the editor cannot be edited; the document is
    /// unchanged. One per change of the platform's text (a key, a soft
    /// keyboard's word, an input method's commit), not for text the app
    /// inserts. A keyboard that replaces a word it typed (autocorrect, a
    /// picked suggestion) reports again, so this is a sign of typing, not a
    /// count of characters.
    ReadonlyInput,
    /// A table's row or column handle was pressed and let go without
    /// dragging, after the press selected its row or column: where the app
    /// opens its own menu for that row or column.
    #[args(event)]
    TableMenu(RichEditorTableMenu),
}

/// The methods of a [`RichEditor`]'s ref.
pub struct RichEditorApi {
    rv: Rv,
}

#[methods]
impl RichEditorApi {
    /// Takes the focus.
    pub fn focus(&self) {
        self.rv.focus();
    }

    /// Gives the focus up.
    pub fn blur(&self) {
        self.rv.blur();
    }

    /// The document, as ProseMirror's JSON.
    pub fn doc_json(&self) -> Value {
        self.rv.session.state().doc().to_json()
    }

    /// The whole state (document, selection, plugins' states), as JSON.
    pub fn state_json(&self) -> Value {
        self.rv.session.state().to_json()
    }

    /// The selection.
    pub fn selection(&self) -> RichEditorSelection {
        RichEditorSelection::of(&self.rv.session.state())
    }

    /// The current offset of the editor's scroll view, in points. Its `x` is zero.
    pub fn scroll_offset(&self) -> Point<Points> {
        Point::new(Points::ZERO, self.rv.scrolled.get())
    }

    /// Scrolls immediately to the vertical part of `offset` in points,
    /// within the scrollable range.
    pub fn set_scroll_offset(&self, offset: Point<Points>) {
        self.rv.set_scroll_offset(offset.y);
    }

    /// Scrolls the editor to document position `pos` without changing the selection.
    /// Text positions use their line and block starts use the block's bounds.
    /// Positions outside the document's range log a warning.
    pub fn scroll_to_position(&self, pos: u32, options: Option<RichEditorScrollOptions>) {
        self.rv
            .scroll_to_position(pos as usize, options.unwrap_or_default());
    }

    /// Replaces the document with `doc` (ProseMirror's JSON), as a change
    /// undo takes back; an error (a rejection in TSX) when `doc` is not a
    /// document of the editor's schema.
    pub fn set_doc_json(&self, doc: Value) -> Result<(), String> {
        self.rv.set_doc_json(&doc)
    }

    /// Types `text` at the selection, as typing it would (input rules
    /// included).
    pub fn insert_text(&self, text: String) {
        self.rv.text_input(&text, false);
    }

    /// Selects `anchor..head` (document positions; a node or the nearest
    /// valid place where they are no text positions).
    pub fn set_selection(&self, anchor: u32, head: u32) {
        self.rv.select_range(anchor as usize, head as usize);
    }
}

/// A rich text editor: the document of an [`EditorSession`] rendered with
/// native views (every node and mark a part the app styles by name, node
/// views for the types the app renders itself, the plugins' decorations),
/// a caret and selection, the platform's typing, input methods, keys,
/// presses, drags and clipboard turned into transactions natively.
#[component(methods = RichEditorApi)]
pub fn RichEditor(props: RichEditorProps, cx: Scope<RichEditorEvent>) -> impl IntoElement {
    let rv = Rv::new(props, cx);
    cx.methods(RichEditorApi { rv: rv.clone() });
    render::render(rv)
}
