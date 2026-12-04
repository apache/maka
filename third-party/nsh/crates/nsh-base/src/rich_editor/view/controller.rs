//! The view's controller: the session it shows, the tree of rendered
//! blocks and their ids, the geometry, the revisions bindings subscribe to,
//! and what typing, keys, presses, drags, the clipboard and input methods
//! do: each becomes a transaction on the session, after the plugins' hooks
//! had their turn.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use nsh_core::{
    EventPayload, PayloadValue,
    keymap::{Modifiers, When},
    platform::Os,
    prelude::*,
};
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

use super::{
    RichEditorChange, RichEditorEvent, RichEditorFile, RichEditorPastedFiles, RichEditorProps,
    RichEditorSelection, RichEditorUnreadFile,
    geometry::{DOC, Geometry, Hit, Shifts, slot_id},
    geometry_handle::{LocalGeometry, attach_geometry},
    keys::{self, Move, Unit},
    node_view::{NodeView, NodeViewEvent},
    session::{EditorSession, NodeViews, ViewRequest, parse_paste, paste_transaction},
    table::{TableGesture, TablePreview},
};
use crate::{
    autoscroll::{self, AutoScroll},
    rich_editor::{
        commands::base_keymap,
        extensions::{HistoryOptions, Keymap, KeymapOptions, history, starter},
        formats::{DomSerializer, slice_to_text},
        js::{RichClipboardContent, SliceJson, paste_hooks},
        model::{Fragment, Mark, Node, SchemaSpec, Slice, utf16_len, utf16_slice},
        state::{
            Affinity, ClickEvent, Decoration, DecorationSet, EditorState, EditorStateConfig,
            GapCursor, KeyEvent, NodeSelection, Plugin, Selection, TextSelection, Transaction,
            TransactionOrigin,
        },
        tables::{CellSelection, cell_around, is_table, table_role},
        transform::drop_point,
    },
    sink_text::{common_prefix, exact_deletion, sink_edit, utf16_to_byte},
};

/// The sink is emptied once it holds this many bytes (and no composition
/// is in progress).
const SINK_LIMIT: usize = 256;

/// How much of the text before the caret the sink holds on iOS, at most
/// (bytes, [`Rv::sink_context`]).
const SINK_CONTEXT: usize = 128;

/// How long a forward move of the sink's own caret waits for the text it
/// may belong to (`sink_selection`).
const SINK_TEXT_WAIT: Duration = Duration::from_millis(50);

/// The meta prosemirror-view sets on a selection the pointer made (a
/// press, a drag, a touch), which plugins tell it from the keyboard's by.
const POINTER_META: &str = "pointer";

/// How much nearer a drop place that takes a block as it is counts than
/// one that takes it wrapped, between blocks.
const DIRECT_SLACK: f32 = 6.0;
/// How many half-line steps a caret moving up or down probes past a gap
/// between blocks before it takes the document's edge.
const GAP_PROBES: usize = 64;

/// A rendered block: its id (kept while the block is the same block across
/// changes), its node and the box its frame is measured in.
#[derive(Clone, Debug)]
pub(crate) struct BlockItem {
    pub(crate) id: u64,
    pub(crate) node: Node,
    /// The id of the box its frame is measured in.
    pub(crate) parent: u64,
}

impl PartialEq for BlockItem {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.parent == other.parent && self.node.ptr_eq(&other.node)
    }
}

/// The blocks' ids, positions and tables.
#[derive(Default)]
pub(crate) struct Tree {
    pub(crate) children: FxHashMap<u64, Vec<BlockItem>>,
    /// Each block's position and the [`Shifts::epoch`] it was written at:
    /// read through [`Tree::pos`].
    pub(crate) positions: rustc_hash::FxHashMap<u64, (usize, u32)>,
    /// The shifts edits made to the positions after them (as
    /// [`Geometry::shifts`], kept in step).
    pub(crate) shifts: Shifts,
    /// The blocks by position, in document order.
    pub(crate) by_pos: Vec<(usize, u64)>,
    pub(crate) tables: Vec<(u64, Node)>,
    /// The tables in each box around a table (the blocks and node views'
    /// slots it is in, and the document's box, [`DOC`]): what a move of
    /// the box moves.
    pub(crate) table_holders: rustc_hash::FxHashMap<u64, Vec<u64>>,
    /// The boxes the walk is in, outermost first.
    path: Vec<u64>,
    next: u64,
    /// The blocks the walks have visited: what an edit costs.
    pub(crate) walked: usize,
    /// The size of the document's content the tree is of.
    doc_size: usize,
}

impl Tree {
    pub(crate) fn pos(&self, id: u64) -> Option<usize> {
        self.positions
            .get(&id)
            .map(|&(pos, epoch)| self.shifts.at(pos, epoch))
    }

    /// Applies the pending shifts to every position.
    pub(crate) fn flush_shifts(&mut self) {
        if self.shifts.len() == 0 {
            return;
        }
        let shifts = std::mem::take(&mut self.shifts);
        for (pos, epoch) in self.positions.values_mut() {
            *pos = shifts.at(*pos, *epoch);
            *epoch = 0;
        }
    }

    pub(crate) fn id_at(&self, pos: usize) -> Option<u64> {
        self.by_pos
            .binary_search_by_key(&pos, |&(at, _)| at)
            .ok()
            .map(|i| self.by_pos[i].1)
    }
}

type BlockActive = (bool, bool);
type BlockRects = Vec<Bounds<Points>>;

#[derive(Default)]
pub(crate) struct ActiveBlocks {
    signals: rustc_hash::FxHashMap<u64, Signal<BlockActive>>,
    selected: Option<u64>,
    focused: rustc_hash::FxHashSet<u64>,
}

#[derive(Default)]
pub(crate) struct SelRects {
    signals: rustc_hash::FxHashMap<u64, Signal<BlockRects>>,
    active: rustc_hash::FxHashSet<u64>,
}

/// The content's offset from the page (content less page) and the scroll
/// offset it was noted at.
pub(super) type PageOffset = (Point<Points>, Points);

/// A press being dragged.
#[derive(Debug, Clone)]
struct Drag {
    /// The selection's anchor.
    anchor: usize,
    /// The press in the content less the press in the root.
    shift: Point<Points>,
    /// The scroll offset at the press.
    scroll: Points,
    /// Set when the press started inside the selection (or on a draggable
    /// node): the drag moves what is selected rather than selecting.
    moving: Option<Moving>,
    /// Pressed with Mod: a selection the drag makes across blocks covers
    /// them whole on release (Tiptap's NodeRange).
    blocks: bool,
}

/// What a drag that started inside the selection carries
/// (prosemirror-view's `Dragging`).
#[derive(Debug, Clone)]
struct Moving {
    /// The selection's content.
    slice: Slice,
    /// Whether the source is deleted (a move, not a copy).
    moved: bool,
    /// What a release without a drag selects: a caret at the press.
    click: Option<Selection>,
    /// The dragged range, deleted on a move rather than the selection
    /// (prosemirror-view's `dragging.node`: a plugin may turn a selected
    /// table into its cells while it is dragged).
    source: Option<(usize, usize)>,
}

/// What the native input that takes typed text holds.
#[derive(Debug, Default)]
struct Sink {
    text: String,
    /// Where the editor's caret stands in `text` (bytes), when not at its
    /// end: the platform moved the sink's own caret (an input method that
    /// types a pair of brackets and puts its caret between them).
    caret: Option<usize>,
    /// The sink's own caret as the platform last reported it (UTF-16), to
    /// be read against the text it belongs to (`follow_sink_caret`).
    reported: Option<u32>,
    /// The text the platform last reported, once the sink was set since.
    emptied: Option<String>,
    composing: bool,
    /// The composition whose commit is still to come (its id).
    composition: Option<i64>,
    /// The sink's text last reported while composing, taken when the
    /// composition ends.
    held: Option<String>,
    /// The sink's edit is being applied on iOS: the keys it makes leave the
    /// sink as the platform holds it, checked once they ran.
    editing: bool,
    /// The range of its text (UTF-16) the platform said it is about to
    /// delete, read with the text it reports next (`sink_edited`): iOS
    /// says where each deletion is, which the text after it cannot (a
    /// deletion in "hello" reads "helo" whichever "l" went).
    deletion: Option<(usize, usize)>,
}

impl Sink {
    /// Whether the text before the place the editor's caret stands for ends
    /// with `context`, and is empty when that is.
    fn holds(&self, context: &str) -> bool {
        let before = &self.text[..self.caret.unwrap_or(self.text.len())];
        before.ends_with(context) && (before.is_empty() || !context.is_empty())
    }
}

/// Whether the sink holds the text before the caret ([`Rv::sink_context`])
/// rather than nothing: UIKit's keyboard repeats a held Delete (and speeds
/// up to words) only over text it sees before the input's caret; in an
/// empty input it deletes once. On macOS, input methods that put a space
/// between Chinese and Latin text read the character before the caret
/// from it. On Android, Gboard's space-bar cursor control moves the caret
/// only through text the input reports around it; in an empty input it
/// does nothing.
fn sink_holds_context() -> bool {
    matches!(os(), Os::Ios | Os::MacOs | Os::Android)
}

/// How much of the text before the caret the sink holds ([`SINK_CONTEXT`]):
/// on macOS a character or two, what an input method reads, and no more:
/// the sink is a point wide, so each character it holds is a line of it,
/// and the candidates open where its text ends.
fn sink_context_limit() -> usize {
    if os() == Os::MacOs { 8 } else { SINK_CONTEXT }
}

/// The view's controller. Cloned into the closures that need it.
#[derive(Clone, Copy)]
struct ScrollWait {
    pending: bool,
    /// Generation of the active scroll request (non-zero).
    epoch: u64,
    /// `epoch` for which an `after_answer` callback is currently queued (0 if none).
    queued_epoch: u64,
    /// `epoch` for which a bounded `next_frame` fallback is already armed (0 if none).
    measure_fallback_epoch: u64,
    /// Off-window estimated jumps issued for the active request.
    unmounted_jumps: u8,
    /// Editable node-view slots whose async origin measurement is in flight.
    measuring_slots: u32,
}

impl Default for ScrollWait {
    fn default() -> Self {
        Self {
            pending: false,
            epoch: 1,
            queued_epoch: 0,
            measure_fallback_epoch: 0,
            unmounted_jumps: 0,
            measuring_slots: 0,
        }
    }
}

/// RAII guard keeping `ScrollWait::measuring_slots` elevated until an editable
/// node-view slot finishes its async `measure()` round-trip or unmounts.
pub(super) struct SlotMeasure(Rv);

impl Drop for SlotMeasure {
    fn drop(&mut self) {
        let mut wait = self.0.scroll_wait.get();
        wait.measuring_slots = wait.measuring_slots.saturating_sub(1);
        self.0.scroll_wait.set(wait);
        if wait.measuring_slots == 0 && wait.pending {
            self.0.schedule_scroll(false);
        }
    }
}

#[derive(Clone)]
pub(crate) struct Rv {
    pub(crate) session: EditorSession,
    pub(crate) props: RichEditorProps,
    pub(crate) cx: Scope<RichEditorEvent>,
    /// The state rendered last.
    pub(crate) st: Rc<RefCell<EditorState>>,
    pub(crate) node_views: Rc<RefCell<NodeViews>>,
    pub(crate) tree: Rc<RefCell<Tree>>,
    pub(crate) geo: Rc<RefCell<Geometry>>,
    /// The plugins' decoration sets, in the plugins' order, without
    /// empty ones.
    pub(crate) decorations: Rc<RefCell<Vec<DecorationSet>>>,
    /// The document changed: the blocks.
    pub(crate) doc_rev: Signal<u64>,
    /// The selection changed.
    pub(crate) sel_rev: Signal<u64>,
    /// The decorations changed.
    pub(crate) deco_rev: Signal<u64>,
    /// A block's frame or a text's lines changed.
    pub(crate) layout_rev: Signal<u64>,
    /// A top-level block's frame changed: the only layout a long
    /// document's window reads (`render::doc_window`). The blocks inside
    /// them (a table's cells) and texts' lines change far more often and
    /// leave it standing.
    pub(crate) doc_frames_rev: Signal<u64>,
    /// The session has a state the view has not taken yet.
    pub(crate) notified: Signal<u64>,
    pub(crate) focused: Signal<bool>,
    pub(crate) blink: Signal<bool>,
    pub(crate) composition: Signal<Option<String>>,
    pub(crate) sink_value: Signal<String>,
    sink: Rc<RefCell<Sink>>,
    next_composition: Rc<Cell<i64>>,
    drag: Rc<RefCell<Option<Drag>>>,
    /// Pastes waiting for the app's JS paste hooks, in order (text, HTML).
    pastes: Rc<RefCell<VecDeque<(String, String)>>>,
    /// A task is pasting the waiting pastes.
    pasting: Rc<Cell<bool>>,
    /// The content point less the page point of the last pointer over the
    /// content, and the scroll offset then: how a drag the app starts
    /// from a page point (a drag handle's) maps into the content.
    pointer: Rc<Cell<Option<PageOffset>>>,
    /// A [`Rv::place`] measurement is in flight.
    placing: Rc<Cell<bool>>,
    /// Where a drag that moves the selection would drop it (the drop
    /// cursor).
    pub(crate) drop_at: Signal<Option<usize>>,
    /// The x Up and Down keep to.
    goal_x: Rc<Cell<Option<Points>>>,
    /// The node a node selection holds, as last told to its view.
    selected: Rc<RefCell<Option<(usize, Node)>>>,
    pub(crate) input: ElementRef,
    pub(crate) scroll: ElementRef,
    pub(crate) content: ElementRef,
    pub(crate) scroll_y: Signal<Points>,
    /// `scroll_y` outside the reactive graph, for the page queries JS
    /// asks (`pageCoordsAtPos`, `posAtPageCoords`).
    pub(crate) scrolled: Rc<Cell<Points>>,
    pub(crate) viewport: Signal<Size<Points>>,
    /// The content box's height, how far the scroll view scrolls.
    pub(crate) content_height: Signal<Points>,
    /// Intrinsic flow extent, without the content box's minimum viewport height.
    pub(crate) document_size: Signal<Size<Points>>,
    /// A drag scrolling on its own past the viewport's edge.
    autoscroll: Rc<RefCell<AutoScroll>>,
    /// Pending scroll-to-selection state and in-flight slot measurement count.
    scroll_wait: Rc<Cell<ScrollWait>>,
    /// Component owner used to schedule post-layout `after_answer` scrolls.
    scroll_owner: Owner,
    /// The top-level block index range currently mounted by `doc_window`.
    pub(super) mounted_window: Rc<Cell<(usize, usize)>>,
    blink_task: Rc<RefCell<Option<Spawned<()>>>>,
    base_keymap: Rc<Keymap>,
    /// A press on a table's handle or grip being dragged.
    pub(crate) table_gesture: Rc<RefCell<Option<TableGesture>>>,
    /// What that drag shows: a column's or row's new size, a drop line.
    pub(crate) table_preview: Signal<Option<TablePreview>>,
    pub(crate) hovered_table_cell: Signal<Option<u64>>,
    /// The selection a touch made, its handles and edit menu.
    pub(crate) touch: super::touch::Touch,
    /// Per-block `(selected, focused)` state, notified only for changed blocks.
    active_blocks: Rc<RefCell<ActiveBlocks>>,
    /// Per-textblock range selection rectangles, notified only for overlapped blocks.
    sel_rects: Rc<RefCell<SelRects>>,
    /// Per-table layout revisions, of the tables whose controls are drawn
    /// (`Rv::watch_table`), moved only for the tables a layout changes.
    pub(crate) table_revs: Rc<RefCell<rustc_hash::FxHashMap<u64, Signal<u64>>>>,
    /// Position of the current `NodeSelection`, `None` for any other selection.
    pub(crate) node_sel_pos: Signal<Option<usize>>,
}

fn copy_or_cut(event: &KeyEvent) -> bool {
    event.mod_key && !event.alt && !event.shift && matches!(event.key.as_str(), "c" | "x")
}

impl Rv {
    pub(crate) fn new(props: RichEditorProps, cx: Scope<RichEditorEvent>) -> Rv {
        let session = props
            .editor
            .get_untracked()
            .unwrap_or_else(|| own_session(&props));
        let state = session.state();
        let mac = apple_keys();
        let base_keymap = Keymap::new(base_keymap_for(mac), &KeymapOptions { mac: Some(mac) })
            .unwrap_or_default();
        let rv = Rv {
            node_views: Rc::new(RefCell::new(session.node_views())),
            session,
            props,
            cx,
            st: Rc::new(RefCell::new(state.clone())),
            tree: Rc::default(),
            geo: Rc::default(),
            decorations: Rc::default(),
            doc_rev: signal(0),
            sel_rev: signal(0),
            deco_rev: signal(0),
            layout_rev: signal(0),
            doc_frames_rev: signal(0),
            notified: signal(0),
            focused: signal(false),
            blink: signal(true),
            composition: signal(None),
            sink_value: signal(String::new()),
            sink: Rc::default(),
            next_composition: Rc::new(Cell::new(1)),
            drag: Rc::default(),
            pastes: Rc::default(),
            pasting: Rc::default(),
            pointer: Rc::default(),
            placing: Rc::default(),
            drop_at: signal(None),
            goal_x: Rc::default(),
            selected: Rc::default(),
            input: element_ref(),
            scroll: element_ref(),
            content: element_ref(),
            scroll_y: signal(px(0.0)),
            scrolled: Rc::default(),
            viewport: signal(Size::default()),
            content_height: signal(px(0.0)),
            document_size: signal(Size::default()),
            autoscroll: Rc::default(),
            scroll_wait: Rc::default(),
            scroll_owner: Owner::current(),
            mounted_window: Rc::default(),
            blink_task: Rc::default(),
            base_keymap: Rc::new(base_keymap),
            table_gesture: Rc::default(),
            table_preview: signal(None),
            hovered_table_cell: signal(None),
            touch: super::touch::Touch::new(),
            active_blocks: Rc::default(),
            sel_rects: Rc::default(),
            table_revs: Rc::default(),
            node_sel_pos: signal(None),
        };
        rv.sync_tree(&state);
        rv.sync_decorations(&state);
        rv.sync_active_blocks();
        rv.connect();
        rv
    }

    /// Subscribes to the session and binds the keys while focused.
    fn connect(&self) {
        // Sessions change inside JS's calls (`run`), on other threads and
        // in the view's own handlers, where the components' graph may not
        // be entered: subscribers only mark the change and wake a task,
        // which writes the view's signals on the engine thread.
        let wake = Wake::default();
        let changed = wake.clone();
        let id = self.session.subscribe(Arc::new(move |_| changed.wake()));
        let pending: Arc<std::sync::Mutex<Vec<ViewRequest>>> = Arc::default();
        let queue = pending.clone();
        let requested = wake.clone();
        let hook = self.session.attach_view(Arc::new(move |request| {
            queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(request);
            requested.wake();
        }));
        let notified = self.notified;
        spawn(async move {
            loop {
                wake.wait().await;
                notified.update(|n| *n += 1);
            }
        });
        let geometry = attach_geometry(
            &self.session,
            LocalGeometry {
                geo: self.geo.clone(),
                state: self.st.clone(),
                tree: self.tree.clone(),
                pointer: self.pointer.clone(),
                scrolled: self.scrolled.clone(),
            },
        );
        let session = self.session.clone();
        cleanup(move || {
            session.unsubscribe(id);
            session.unsubscribe(hook);
            drop(geometry);
            session.set_focused(false);
        });
        let rv = self.clone();
        effect(move || {
            rv.notified.get();
            let requests: Vec<ViewRequest> =
                std::mem::take(&mut *pending.lock().unwrap_or_else(|e| e.into_inner()));
            untracked(|| {
                let state = rv.session.state();
                rv.take_state(state);
                for request in requests {
                    match request {
                        ViewRequest::Focus => rv.focus(),
                        ViewRequest::Blur => rv.blur(),
                        ViewRequest::DragBlock { pos, page } => {
                            rv.drag_block(pos, page);
                        }
                        ViewRequest::DragTo(page) => rv.drag_to(page),
                        ViewRequest::EndDrag => rv.release(),
                        ViewRequest::Place => rv.place(),
                    }
                }
            });
        });
        let editable = {
            let rv = self.clone();
            computed(move || {
                rv.notified.get();
                rv.props.editable.get();
                rv.editable()
            })
        };
        let rv = self.clone();
        effect(move || {
            if !rv.focused.get() || rv.composition.get().is_some() {
                return;
            }
            let tab_focus_mode = rv.props.tab_focus_mode.get();
            for spec in keys::key_table(editable.get())
                .into_iter()
                .filter(|spec| !spec.copy)
            {
                if tab_focus_mode
                    && spec.event.key == "Tab"
                    && !(spec.event.ctrl || spec.event.alt || spec.event.meta)
                {
                    continue;
                }
                let rv = rv.clone();
                let event = spec.event.clone();
                on_key_with(
                    &spec.keystroke,
                    KeyOptions {
                        when: When::Always,
                        repeat: spec.repeat,
                        for_focus: true,
                        ..Default::default()
                    },
                    move |_| rv.key(&event),
                );
            }
        });
        // Copy, bound again as the selection empties or fills: with nothing
        // selected in the editor the key also goes on to the platform, whose
        // Copy takes what is selected around it (a chat's messages above its
        // composer, which keeps the focus while they are selected), as an
        // `Input`'s does. Plugins still hear it.
        let rv = self.clone();
        let copy_keys: Vec<keys::KeySpec> = keys::key_table(true)
            .into_iter()
            .filter(|spec| spec.copy)
            .collect();
        effect(move || {
            if !rv.focused.get() || rv.composition.get().is_some() {
                return;
            }
            rv.sel_rev.get();
            let empty = untracked(|| rv.session.state().selection().empty());
            for spec in &copy_keys {
                let rv = rv.clone();
                let event = spec.event.clone();
                on_key_with(
                    &spec.keystroke,
                    KeyOptions {
                        when: When::Always,
                        for_focus: true,
                        pass_through: empty,
                        ..Default::default()
                    },
                    move |_| rv.key(&event),
                );
            }
        });
        // Retries a pending scroll once initial viewport sizing or a newly
        // windowed block's layout lands.
        let rv = self.clone();
        effect(move || {
            rv.layout_rev.get();
            rv.viewport.get();
            let wait = rv.scroll_wait.get();
            if wait.pending && wait.measuring_slots == 0 {
                rv.schedule_scroll(false);
            }
        });
        let rv = self.clone();
        effect(move || {
            rv.focused.get();
            rv.props.editable.get();
            rv.props.focus_mode.get();
            untracked(|| rv.sync_active_blocks());
        });
        // Native layout reports many block/text frames in one commit. Apps
        // need a settled size, not an event per paragraph: the change is
        // reported once a frame, and only when the size differs from the
        // last one reported. The owner cancels the pending frame on unmount.
        let rv = self.clone();
        let pending = Rc::new(Cell::new(false));
        let reported = Rc::new(Cell::new(Size::<Points>::default()));
        let owner = Owner::current();
        effect(move || {
            rv.document_size.get();
            if pending.replace(true) {
                return;
            }
            let (rv, pending, reported) = (rv.clone(), pending.clone(), reported.clone());
            owner.run(|| {
                spawn(async move {
                    next_frame().await;
                    pending.set(false);
                    let size = rv.document_size.get_untracked();
                    if size.width.0 <= 0.0 || size.height.0 <= 0.0 || reported.replace(size) == size
                    {
                        return;
                    }
                    rv.cx
                        .emit(RichEditorEvent::ContentSizeChange { content_size: size });
                })
            });
        });
    }

    /// Renders `state`: the blocks when the document changed, the
    /// decorations, the selection; reports the changes.
    pub(crate) fn take_state(&self, state: EditorState) {
        let old = std::mem::replace(&mut *self.st.borrow_mut(), state.clone());
        let doc_changed = !old.doc().ptr_eq(state.doc());
        if doc_changed {
            self.sync_tree(&state);
            self.doc_rev.update(|r| *r += 1);
        }
        if self.sync_decorations(&state) {
            self.deco_rev.update(|r| *r += 1);
        }
        let selection_changed = doc_changed
            || old.selection().json_id() != state.selection().json_id()
            || old.selection().anchor() != state.selection().anchor()
            || old.selection().head() != state.selection().head()
            || old.selection().affinity() != state.selection().affinity();
        if selection_changed {
            self.sel_rev.update(|r| *r += 1);
            self.sync_active_blocks();
            self.sync_selection_rects();
            self.sync_node_selection(&state);
            self.touch_follow();
        }
        if state.scroll_to_selection() != old.scroll_to_selection() {
            let mut wait = self.scroll_wait.get();
            wait.pending = true;
            wait.unmounted_jumps = 0;
            self.scroll_wait.set(wait);
            self.schedule_scroll(true);
        }
        if doc_changed {
            self.cx.emit(RichEditorEvent::Change(RichEditorChange {
                revision: state.revision(),
            }));
        }
        if selection_changed {
            self.cx
                .emit(RichEditorEvent::SelectionChange(RichEditorSelection::of(
                    &state,
                )));
        }
        self.restart_blink();
    }

    // The tree of blocks.

    /// Gives the blocks of `state`'s document their ids: a block keeps its
    /// id while it is the same node, or the node at its index with its
    /// type, so a changed block patches its views rather than making them
    /// again.
    fn sync_tree(&self, state: &EditorState) {
        let mut tree = self.tree.borrow_mut();
        let mut geo = self.geo.borrow_mut();
        let views = self.node_views.borrow();
        sync_blocks(&mut tree, &mut geo, &views, state.doc());
    }

    pub(crate) fn block_pos(&self, id: u64) -> Option<usize> {
        self.tree.borrow().pos(id)
    }

    /// Whether block `id` is selected (a node selection holds it) and
    /// focused, kept up to date by `sync_active_blocks`. One signal per
    /// block, watched once, by the block's view: whatever else in it needs
    /// the state shares the block's.
    pub(crate) fn watch_block(&self, id: u64) -> ReadSignal<(bool, bool)> {
        let sig = {
            let mut ab = self.active_blocks.borrow_mut();
            let init = (ab.selected == Some(id), ab.focused.contains(&id));
            let sig = signal(init);
            let old = ab.signals.insert(id, sig);
            // A second watch would take the first one's place, and its
            // watchers would no longer follow the block.
            debug_assert!(old.is_none(), "block {id} is watched twice");
            sig
        };
        let active = self.active_blocks.clone();
        cleanup(move || {
            active.borrow_mut().signals.remove(&id);
        });
        sig.read_only()
    }

    pub(crate) fn sync_active_blocks(&self) {
        let (new_selected, new_focused, sel_pos) = {
            let state = self.st.borrow();
            let tree = self.tree.borrow();
            let sel = state.selection();
            let sel_pos = sel.as_node().map(|_| sel.from());
            let new_selected = sel_pos.and_then(|pos| tree.id_at(pos));
            let mut new_focused = rustc_hash::FxHashSet::default();
            if self.focused.get_untracked() && self.props.editable.get_untracked() {
                let (from, to) = (sel.from(), sel.to());
                let doc = state.doc();
                let mode = self.props.focus_mode.get_untracked();
                if from == to {
                    if let Ok(rp) = doc.resolve(from) {
                        let deepest = rp.depth.max(1);
                        for d in 1..=rp.depth {
                            let keep = match mode.as_deref() {
                                Some("shallowest") => d == 1,
                                Some("deepest") => d == deepest,
                                _ => true,
                            };
                            if keep && let Some(id) = tree.id_at(rp.before(d)) {
                                new_focused.insert(id);
                            }
                        }
                    }
                } else {
                    let depth = |pos: usize| doc.resolve(pos).map(|r| r.depth).unwrap_or(0);
                    let from_depth = depth(from).max(1);
                    doc.nodes_between(from, to, &mut |n, pos, _, _| {
                        if n.is_inline() {
                            return false;
                        }
                        if let Some(id) = tree.id_at(pos) {
                            let keep = match mode.as_deref() {
                                Some("shallowest") => depth(pos) == 0,
                                Some("deepest") => depth(pos) + 1 == from_depth,
                                _ => true,
                            };
                            if keep {
                                new_focused.insert(id);
                            }
                        }
                        true
                    });
                }
            }
            (new_selected, new_focused, sel_pos)
        };
        self.node_sel_pos.set(sel_pos);
        let updates: Vec<(Signal<BlockActive>, BlockActive)> = {
            let mut ab = self.active_blocks.borrow_mut();
            if ab.selected == new_selected && ab.focused == new_focused {
                return;
            }
            let mut dirty = rustc_hash::FxHashSet::default();
            if ab.selected != new_selected {
                dirty.extend(ab.selected);
                dirty.extend(new_selected);
            }
            for &id in ab.focused.symmetric_difference(&new_focused) {
                dirty.insert(id);
            }
            ab.selected = new_selected;
            ab.focused = new_focused;
            dirty
                .into_iter()
                .filter_map(|id| {
                    let sig = *ab.signals.get(&id)?;
                    Some((sig, (ab.selected == Some(id), ab.focused.contains(&id))))
                })
                .collect()
        };
        for (sig, state) in updates {
            sig.set(state);
        }
    }

    pub(crate) fn text_selection_range(&self) -> Option<(usize, usize)> {
        let state = self.st.borrow();
        let s = state.selection();
        let (from, to) = (s.from(), s.to());
        (from < to && s.as_node().is_none() && s.as_custom::<CellSelection>().is_none())
            .then_some((from, to))
    }

    pub(crate) fn watch_selection_rects(&self, id: u64) -> ReadSignal<Vec<Bounds<Points>>> {
        let init = self
            .text_selection_range()
            .map(|(from, to)| self.geo.borrow().text_range_rects(id, from, to))
            .unwrap_or_default();
        let sig = signal(init.clone());
        {
            let mut sr = self.sel_rects.borrow_mut();
            if !init.is_empty() {
                sr.active.insert(id);
            }
            sr.signals.insert(id, sig);
        }
        let rects = self.sel_rects.clone();
        cleanup(move || {
            let mut sr = rects.borrow_mut();
            sr.signals.remove(&id);
            sr.active.remove(&id);
        });
        sig.read_only()
    }

    pub(crate) fn sync_selection_rects(&self) {
        let Some((from, to)) = self.text_selection_range() else {
            let cleared: Vec<Signal<Vec<Bounds<Points>>>> = {
                let mut sr = self.sel_rects.borrow_mut();
                if sr.active.is_empty() {
                    return;
                }
                let active = std::mem::take(&mut sr.active);
                active
                    .into_iter()
                    .filter_map(|id| sr.signals.get(&id).copied())
                    .collect()
            };
            for sig in cleared {
                sig.set(Vec::new());
            }
            return;
        };
        let computed: Vec<(u64, Vec<Bounds<Points>>)> = {
            let geo = self.geo.borrow();
            geo.text_ids_in(from, to)
                .into_iter()
                .map(|id| (id, geo.text_range_rects(id, from, to)))
                .collect()
        };
        let updates: Vec<(Signal<BlockRects>, BlockRects)> = {
            let mut sr = self.sel_rects.borrow_mut();
            let mut next_active = rustc_hash::FxHashSet::default();
            let mut seen = rustc_hash::FxHashSet::default();
            let mut out = Vec::new();
            for (id, rects) in computed {
                seen.insert(id);
                if !rects.is_empty() {
                    next_active.insert(id);
                }
                if (!rects.is_empty() || sr.active.contains(&id))
                    && let Some(&sig) = sr.signals.get(&id)
                {
                    out.push((sig, rects));
                }
            }
            for &old_id in &sr.active {
                if !seen.contains(&old_id)
                    && let Some(&sig) = sr.signals.get(&old_id)
                {
                    out.push((sig, Vec::new()));
                }
            }
            sr.active = next_active;
            out
        };
        for (sig, rects) in updates {
            sig.set(rects);
        }
    }

    pub(crate) fn refresh_block_selection_rects(&self, id: u64) {
        let Some((from, to)) = self.text_selection_range() else {
            return;
        };
        let rects = self.geo.borrow().text_range_rects(id, from, to);
        let sig = {
            let mut sr = self.sel_rects.borrow_mut();
            let was_active = sr.active.contains(&id);
            if rects.is_empty() && !was_active {
                return;
            }
            if rects.is_empty() {
                sr.active.remove(&id);
            } else {
                sr.active.insert(id);
            }
            sr.signals.get(&id).copied()
        };
        if let Some(sig) = sig {
            sig.set(rects);
        }
    }

    /// The plugins' decorations of `state`: whether they changed. A
    /// plugin that hands out the set it keeps gives the same one while
    /// it is unchanged, which compares by identity; sets are cheap to
    /// clone, so nothing is copied per decoration.
    fn sync_decorations(&self, state: &EditorState) -> bool {
        let all: Vec<DecorationSet> = state
            .plugins()
            .iter()
            .filter_map(|plugin| plugin.decorations(state))
            .filter(|set| !set.is_empty())
            .collect();
        let mut current = self.decorations.borrow_mut();
        if *current == all {
            return false;
        }
        *current = all;
        true
    }

    /// Tells node views a node selection took or left their node.
    fn sync_node_selection(&self, state: &EditorState) {
        let now = state
            .selection()
            .as_node()
            .map(|n| (state.selection().from(), n.node().clone()));
        let mut selected = self.selected.borrow_mut();
        let same = match (&*selected, &now) {
            (Some((a, x)), Some((b, y))) => a == b && x.ptr_eq(y),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        if let Some((_, node)) = selected.take()
            && let Some(view) = self.node_view(node.ty().name())
        {
            view.deselect();
        }
        if let Some((_, node)) = &now
            && let Some(view) = self.node_view(node.ty().name())
        {
            view.select();
        }
        *selected = now;
    }

    /// The node view of type `name`: the session's, else a plugin's.
    pub(crate) fn node_view(&self, name: &str) -> Option<Arc<dyn NodeView>> {
        if let Some(view) = self.node_views.borrow().get(name) {
            return Some(view.clone());
        }
        let state = self.st.borrow();
        for plugin in state.plugins() {
            for (n, factory) in plugin.node_views() {
                if n == name
                    && let Some(view) = factory.downcast_ref::<Arc<dyn NodeView>>()
                {
                    return Some(view.clone());
                }
            }
        }
        None
    }

    /// The decorations over `from..to`.
    pub(crate) fn decorations_in(&self, from: usize, to: usize) -> Vec<Decoration> {
        self.decorations
            .borrow()
            .iter()
            .flat_map(|set| set.find(Some(from), Some(to)))
            .cloned()
            .collect()
    }

    // Committing.

    pub(crate) fn dispatch(&self, tr: Transaction) {
        if let Err(e) = self.session.dispatch(tr) {
            log::warn!("RichEditor: a transaction was refused: {e}");
        }
    }

    /// Whether the document can be edited: the prop and every plugin.
    pub(crate) fn editable(&self) -> bool {
        if !self.props.editable.get_untracked() || !self.session.is_editable() {
            return false;
        }
        let state = self.session.state();
        state
            .plugins()
            .iter()
            .all(|p| p.editable(&state) != Some(false))
    }

    /// Asks each plugin's hook in turn until one handles the event,
    /// dispatching what it does.
    fn some_hook(
        &self,
        state: &EditorState,
        hook: impl Fn(&Plugin, &mut dyn FnMut(Transaction)) -> bool,
    ) -> bool {
        let mut trs = Vec::new();
        let handled = state
            .plugins()
            .iter()
            .any(|p| hook(p, &mut |tr| trs.push(tr)));
        for tr in trs {
            self.dispatch(tr);
        }
        handled
    }

    // Text.

    /// Text typed at the selection: the plugins' `handle_text_input`
    /// first (input rules), then inserted with the stored marks.
    pub(crate) fn text_input(&self, text: &str, composed: bool) {
        if text.is_empty() || !self.editable() {
            return;
        }
        let state = self.session.state();
        // At a gap cursor, the default textblock comes first (as
        // prosemirror-gapcursor's `beforeinput`), then the text.
        if state.selection().is_gap_cursor() {
            if let Some(mut tr) = fill_gap(&state) {
                tr.insert_text(text, None, None);
                tr.set_origin(TransactionOrigin::Input);
                tr.scroll_into_view();
                self.dispatch(tr);
            }
            return;
        }
        let (from, to) = (state.selection().from(), state.selection().to());
        if self.some_hook(&state, |p, d| {
            p.handle_text_input(&state, from, to, text, d)
        }) {
            return;
        }
        let mut tr = state.tr();
        tr.insert_text(text, None, None);
        tr.set_origin(TransactionOrigin::Input);
        tr.scroll_into_view();
        if composed && let Some(id) = self.sink.borrow().composition {
            tr.set_meta("composition", Value::from(id));
        }
        self.dispatch(tr);
    }

    /// The sink's text changed: what was deleted and typed since.
    pub(crate) fn sink_changed(&self, text: &str) {
        // Platforms report the uncommitted text (pinyin, kana) as the sink's
        // while it lasts; the document takes only the commit.
        if self.sink.borrow().composing {
            self.sink.borrow_mut().held = Some(text.to_owned());
            self.sink_value.set(text.to_owned());
            return;
        }
        self.sink_edited(text);
    }

    /// Applies the sink's `text`: what was deleted and typed since, at the
    /// place in it the editor's caret stands for.
    fn sink_edited(&self, text: &str) {
        let holds_context = sink_holds_context();
        let (edit, composed, astray) = {
            let mut sink = self.sink.borrow_mut();
            // What the sink was set to when emptied: nothing, or on iOS the
            // text before the caret.
            let set = std::mem::take(&mut sink.text);
            // Where the editor's caret stands in what was set: the end,
            // unless the platform moved the sink's own caret since
            // (`follow_sink_caret`, the keyboard's trackpad).
            let set_caret = sink.caret.take().unwrap_or(set.len());
            let emptied = sink.emptied.take();
            // A deletion the platform said it makes, where it makes it: read
            // against the text it held, the value set or, when it dropped
            // that, the text it last reported.
            let exact = sink.deletion.take().and_then(|range| {
                exact_deletion(&set, set_caret, range, text).or_else(|| {
                    let old = emptied.as_deref()?;
                    exact_deletion(old, old.len(), range, text)
                })
            });
            if let Some((edit, aligned)) = exact {
                sink.reported = None;
                sink.text = text.to_owned();
                sink.caret = (edit.caret < text.len()).then_some(edit.caret);
                sink.editing = holds_context;
                (edit, sink.composition.is_some(), !aligned)
            } else {
                let (base, caret) = match emptied {
                    // The platform dropped the value set: the text still extends
                    // what it last reported, at least as far as it extends the
                    // value set (read against the value set, the edit would have
                    // typed again the text the platform held). A text equal to
                    // what it held was typed again into the emptied sink:
                    // platforms report each edit, so an edit to the text the
                    // platform kept would show. Linux reports the edits made
                    // before it is idle as one: there, the text deleted and typed
                    // again before the empty value arrives reads the same, and is
                    // inserted a second time.
                    Some(old)
                        if text != old
                            && text.starts_with(old.as_str())
                            && old.len() >= common_prefix(&set, text) =>
                    {
                        let len = old.len();
                        (old, len)
                    }
                    Some(_) | None => (set, set_caret),
                };
                let edit = sink_edit(&base, caret, text);
                sink.reported = None;
                sink.text = text.to_owned();
                sink.caret = (edit.caret < text.len()).then_some(edit.caret);
                sink.editing = holds_context;
                (edit, sink.composition.is_some(), false)
            }
        };
        self.sink_value.set(text.to_owned());
        // Reported here, not in `text_input`: a soft keyboard's text reaches
        // the editor only through the sink, and `text_input` also takes the
        // app's own `insertText`, which is not the user typing.
        if !edit.inserted.is_empty()
            && !self.editable()
            && !self.props.input_read_only.get_untracked()
        {
            self.cx.emit(RichEditorEvent::ReadonlyInput);
        }
        for _ in 0..edit.backspaces {
            self.key(&KeyEvent::new("Backspace"));
        }
        for _ in 0..edit.deletes {
            self.key(&KeyEvent::new("Delete"));
        }
        let mut parts = edit.inserted.split('\n').peekable();
        while let Some(part) = parts.next() {
            for piece in typed_pieces(part, composed) {
                self.text_input(piece, composed);
            }
            if parts.peek().is_some() {
                self.key(&KeyEvent::new("Enter"));
            }
        }
        let context = self.sink_context();
        let refill = {
            let mut sink = self.sink.borrow_mut();
            sink.editing = false;
            if !sink.composing {
                sink.composition = None;
            }
            // On iOS the platform's text stays while it still ends with the
            // caret's (setting it again would stop a held Delete), unless the
            // edit went elsewhere (an input rule, a new block).
            // A deletion the platform made away from the editor's caret
            // (the two had parted) was made at the caret, where it shows:
            // the sink no longer holds what is before it.
            astray || sink.text.len() > SINK_LIMIT || holds_context && !sink.holds(&context)
        };
        if refill {
            self.empty_sink();
        }
    }

    /// The sink's own caret moved to `selection` (UTF-16 offsets in its
    /// text): one the platform placed itself, without a key the editor
    /// hears (an input method that types "（）" and puts its caret between
    /// them). The editor's caret moves by as much, so what is typed next
    /// goes in where the caret is drawn. While an input method composes
    /// its caret is the composition's; a selection in the sink, a move past
    /// what the sink is known to hold (its text is reported after it) or
    /// across text the document does not show the same way is left alone.
    pub(crate) fn sink_selection(&self, selection: &nsh_core::element::Selection) {
        let forward = {
            let mut sink = self.sink.borrow_mut();
            sink.reported = None;
            if sink.composing || selection.start != selection.end {
                return;
            }
            // Where the editor's caret already stands for (typing at it), or
            // past what the sink holds: nothing to follow.
            let Some(to) = utf16_to_byte(&sink.text, selection.end as usize) else {
                return;
            };
            let from = sink.caret.unwrap_or(sink.text.len());
            if to == from {
                return;
            }
            sink.reported = Some(selection.end);
            to > from
        };
        // AppKit reports the caret an insertion leaves before the insertion's
        // text, which may come a turn later: a change of the text drops the
        // report (it puts the caret there itself), and a move forward, as an
        // insertion's report reads, waits for one. A move back (an input
        // method stepping into the pair it typed) is read next turn.
        let delay = if forward {
            SINK_TEXT_WAIT
        } else {
            Duration::ZERO
        };
        let rv = self.clone();
        drop(set_timeout(delay, move || rv.follow_sink_caret()));
    }

    /// Moves the editor's caret to where the sink's own caret was last
    /// reported, read against the text the sink holds now.
    fn follow_sink_caret(&self) {
        let (from, to) = {
            let mut sink = self.sink.borrow_mut();
            let Some(reported) = sink.reported.take() else {
                return;
            };
            if sink.composing {
                return;
            }
            let Some(to) = utf16_to_byte(&sink.text, reported as usize) else {
                return;
            };
            (sink.caret.unwrap_or(sink.text.len()), to)
        };
        if from == to {
            return;
        }
        let moved = {
            let sink = self.sink.borrow();
            let (a, b) = (from.min(to), from.max(to));
            sink.text[a..b].to_owned()
        };
        if moved.contains('\n') {
            return;
        }
        let state = self.session.state();
        if state.selection().as_text().is_none() || !state.selection().empty() {
            return;
        }
        let head = state.selection().head();
        let units = utf16_len(&moved);
        let Ok(at) = state.doc().resolve(head) else {
            return;
        };
        if !at.parent().inline_content() {
            return;
        }
        let start = at.start(at.depth);
        let off = head - start;
        let line = inline_text(at.parent());
        let (target, shown) = if to < from {
            if units > off {
                return;
            }
            (head - units, utf16_slice(&line, off - units, off))
        } else {
            if off + units > utf16_len(&line) {
                return;
            }
            (head + units, utf16_slice(&line, off, off + units))
        };
        if shown != moved {
            return;
        }
        let Ok(target) = state.doc().resolve(target) else {
            return;
        };
        let mut tr = state.tr();
        tr.set_selection(TextSelection::new(target.clone(), target).into());
        tr.set_origin(TransactionOrigin::Input);
        self.dispatch(tr);
        let mut sink = self.sink.borrow_mut();
        sink.caret = (to < sink.text.len()).then_some(to);
    }

    /// Empties the sink, unless an input method is composing there or its
    /// edit is being applied; on iOS, sets it to the text before the caret
    /// ([`Self::sink_context`]).
    fn empty_sink(&self) {
        let context = self.sink_context();
        let mut sink = self.sink.borrow_mut();
        if sink.composing || sink.editing || sink.text == context {
            return;
        }
        sink.caret = None;
        sink.reported = None;
        let held = std::mem::replace(&mut sink.text, context.clone());
        // Kept until the platform's next report: the text it last reported,
        // which it still holds if it drops the values set since (an edit
        // made before they arrived), not a value set and replaced since.
        sink.emptied.get_or_insert(held);
        drop(sink);
        self.sink_value.set(context);
    }

    /// The text the sink holds for the caret on iOS ([`sink_holds_context`]):
    /// its textblock's before it, the last [`SINK_CONTEXT`] bytes. Empty for
    /// a range, a node selection or a gap cursor, and on other platforms.
    fn sink_context(&self) -> String {
        if !sink_holds_context() {
            return String::new();
        }
        let state = self.session.state();
        let selection = state.selection();
        if selection.as_text().is_none() || !selection.empty() {
            return String::new();
        }
        let head = selection.head();
        let Ok(at) = state.doc().resolve(head) else {
            return String::new();
        };
        if !at.parent().inline_content() {
            return String::new();
        }
        let line = inline_text(at.parent());
        let before = utf16_slice(&line, 0, head - at.start(at.depth));
        let mut cut = before.len().saturating_sub(sink_context_limit());
        while !before.is_char_boundary(cut) {
            cut += 1;
        }
        before[cut..].to_owned()
    }

    /// An input method's composition started, changed or ended: its text
    /// shows at the caret, the document waits for the commit (one
    /// transaction, grouped in the history with the composition's).
    pub(crate) fn composition_changed(&self, composing: bool, text: &str) {
        let (held, changed) = {
            let mut sink = self.sink.borrow_mut();
            let changed = sink.composing != composing;
            if composing && sink.composition.is_none() {
                let id = self.next_composition.get();
                self.next_composition.set(id + 1);
                sink.composition = Some(id);
            }
            sink.composing = composing;
            (if composing { None } else { sink.held.take() }, changed)
        };
        self.session.set_composing(composing);
        if let Some(held) = held {
            self.sink_edited(&held);
        }
        self.composition.set(composing.then(|| text.to_owned()));
        // Observers can unmount the editor, so publish the transition only
        // after its sink and composition state have reached their final values.
        if changed {
            self.cx.emit(RichEditorEvent::CompositionChange(composing));
        }
    }

    /// A key the sink reports itself (soft keyboards: Backspace in an
    /// empty sink), and on iOS where a deletion it is about to make goes
    /// (`range`, UTF-16 in its text).
    pub(crate) fn sink_key(&self, key: &str, range: Option<(usize, usize)>) {
        if key == "Backspace" && self.sink.borrow().text.is_empty() {
            self.key(&KeyEvent::new("Backspace"));
            return;
        }
        let mut sink = self.sink.borrow_mut();
        // Where the platform is about to delete (iOS says): read with the
        // text it reports next. Composing, the text is the composition's.
        sink.deletion = match (key, range) {
            ("Backspace", Some((start, end))) if start < end && !sink.composing => {
                Some((start, end))
            }
            _ => None,
        };
    }

    /// The sink's key press: its key, and where the platform says the edit
    /// goes (`start`, `end`, UTF-16, on iOS).
    pub(crate) fn sink_key_event(&self, payload: &EventPayload) {
        let EventPayload::Map(fields) = payload else {
            return;
        };
        let field = |name: &str| {
            fields
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value)
        };
        let Some(PayloadValue::Str(key)) = field("key") else {
            return;
        };
        let range = match (field("start"), field("end")) {
            (Some(PayloadValue::Number(start)), Some(PayloadValue::Number(end)))
                if *start >= 0.0 && *end >= *start =>
            {
                Some((*start as usize, *end as usize))
            }
            _ => None,
        };
        self.sink_key(key, range);
    }

    // Keys.

    /// A key: the selected node's view, the plugins' `handle_key_down`
    /// (keymaps), the base keymap, the clipboard keys, then the view's
    /// caret movement.
    pub(crate) fn key(&self, event: &KeyEvent) {
        if self.sink.borrow().composing {
            return;
        }
        let state = self.session.state();
        if let Some(node) = state.selection().as_node()
            && let Some(view) = self.node_view(node.node().ty().name())
            && view.handle_event(&NodeViewEvent::Key(event.clone()))
        {
            return;
        }
        let editable = self.editable();
        let plain = !(event.mod_key || event.ctrl || event.alt || event.meta || event.shift);
        if editable && plain {
            // Enter at a gap cursor opens a textblock there.
            if event.key == "Enter"
                && state.selection().is_gap_cursor()
                && let Some(mut tr) = fill_gap(&state)
            {
                tr.scroll_into_view();
                self.dispatch(tr);
                self.after_key(event);
                return;
            }
            // Tiptap's exitable marks: ArrowRight at the end of one at its
            // textblock's end leaves the mark, not the place.
            if event.key == "ArrowRight" && self.exit_mark(&state) {
                self.after_key(event);
                return;
            }
            // Up and Down from a cell's first or last line: the cell above
            // or below, at the x the caret keeps (the table keys only know
            // positions, not lines).
            let dir = match event.key.as_str() {
                "ArrowUp" => -1,
                "ArrowDown" => 1,
                _ => 0,
            };
            if dir != 0
                && let Some(next) = self.cell_vertical(state.selection(), dir)
            {
                self.set_selection(next, true);
                self.after_key(event);
                return;
            }
        }
        if editable {
            if self.some_hook(&state, |p, d| p.handle_key_down(&state, event, d)) {
                self.after_key(event);
                return;
            }
            let mut trs = Vec::new();
            if self
                .base_keymap
                .handle(&state, event, &mut |tr| trs.push(tr))
            {
                for mut tr in trs {
                    tr.scroll_into_view();
                    self.dispatch(tr);
                }
                self.after_key(event);
                return;
            }
        }
        if copy_or_cut(event) {
            self.copy();
            if editable && event.key == "x" {
                self.delete_selection();
            }
            return;
        }
        if event.mod_key && !event.alt && !event.shift && event.key == "a" {
            return self.select_all();
        }
        if editable && self.delete_by_key(event) {
            self.after_key(event);
            return;
        }
        // Escape no plugin, node view or keymap took collapses a selection
        // to its head. With nothing to collapse, a terminal's focus leaves
        // the editor, so it is no trap there (Tab then goes on after it);
        // the other platforms keep Escape as it was. It stays bound for the
        // plugins' own Escape (a suggestion's).
        if plain && event.key == "Escape" {
            let sel = state.selection();
            if sel.empty() {
                if crate::terminal::is_terminal() {
                    self.blur();
                }
            } else if let Ok(p) = state.doc().resolve(sel.head()) {
                self.set_selection(Selection::near(&p, 1), false);
            }
            return;
        }
        if let Some(m) = keys::movement(event) {
            self.move_caret(m);
        }
    }

    /// Backspace and Delete in a textblock's text, which the keymaps leave
    /// to the platform's editing (ProseMirror leaves them to the
    /// browser's): the grapheme before or after the caret, the word with
    /// Control (Option on Apple's), the rest of the line with Command.
    fn delete_by_key(&self, event: &KeyEvent) -> bool {
        let dir = match event.key.as_str() {
            "Backspace" => -1,
            "Delete" => 1,
            _ => return false,
        };
        let state = self.session.state();
        let sel = state.selection();
        if !sel.empty() || sel.as_node().is_some() {
            return false;
        }
        let doc = state.doc().clone();
        let head = sel.head();
        let Ok(at) = doc.resolve(head) else {
            return false;
        };
        if !at.parent().inline_content() {
            return false;
        }
        let apple = apple_keys();
        let (start, end) = (at.start(at.depth), at.end(at.depth));
        let target = if apple && event.meta {
            let geo = self.geo.borrow();
            geo.line_edge(head, sel.affinity(), dir > 0)
        } else if (apple && event.alt) || (!apple && event.ctrl) {
            self.word_step(&doc, head, dir)
        } else {
            self.char_step(&doc, sel, dir).map(|s| s.head())
        };
        // Within the textblock: what lies past its edges is the keymaps'.
        let Some(target) = target.map(|t| t.clamp(start, end)) else {
            return false;
        };
        if target == head {
            return false;
        }
        let (from, to) = (head.min(target), head.max(target));
        let mut tr = state.tr();
        if tr.delete(from, to).is_err() {
            return false;
        }
        tr.scroll_into_view();
        self.dispatch(tr);
        true
    }

    /// Leaves an exitable mark the caret is at the end of, at the end of
    /// its textblock (Tiptap's `Mark.handleExit`): the mark is removed
    /// from the stored marks, so what is typed next is outside it.
    fn exit_mark(&self, state: &EditorState) -> bool {
        let Some(cursor) = state.selection().cursor() else {
            return false;
        };
        if cursor.pos != cursor.end(cursor.depth) || !cursor.parent().inline_content() {
            return false;
        }
        let marks = state
            .stored_marks()
            .map(<[Mark]>::to_vec)
            .unwrap_or_else(|| cursor.marks());
        let Some(mark) = marks.iter().find(|m| mark_exitable(m)) else {
            return false;
        };
        let mut tr = state.tr();
        tr.remove_stored_mark(mark);
        self.dispatch(tr);
        true
    }

    fn after_key(&self, event: &KeyEvent) {
        if !matches!(event.key.as_str(), "ArrowUp" | "ArrowDown") {
            self.goal_x.set(None);
        }
        self.empty_sink();
    }

    pub(crate) fn delete_selection(&self) {
        let state = self.session.state();
        if state.selection().empty() {
            return;
        }
        let mut tr = state.tr();
        tr.delete_selection();
        tr.scroll_into_view();
        self.dispatch(tr);
    }

    pub(crate) fn select_all(&self) {
        let state = self.session.state();
        let mut tr = state.tr();
        tr.set_selection(crate::rich_editor::state::AllSelection::new(state.doc()).into());
        self.dispatch(tr);
    }

    /// Moves (or extends) the selection.
    fn move_caret(&self, m: Move) {
        let state = self.session.state();
        let doc = state.doc().clone();
        let sel = state.selection().clone();
        let vertical = matches!(m.unit, Unit::Line | Unit::Page);
        if !vertical {
            self.goal_x.set(None);
        }
        if !m.extend
            && matches!(m.unit, Unit::Char | Unit::Line)
            && let Some(gap) = self.gap_step(&doc, &sel, m)
        {
            return self.set_selection(gap, true);
        }
        // Without Shift a range collapses to its side first.
        if !m.extend && !sel.empty() && m.unit == Unit::Char {
            let pos = if m.dir < 0 { sel.from() } else { sel.to() };
            let next = match doc.resolve(pos) {
                Ok(p) => Selection::near(&p, m.dir),
                Err(_) => return,
            };
            return self.set_selection(next, true);
        }
        // Up and down from a selected node leave it on that side, as
        // ProseMirror moves out of a node selection.
        if vertical && !m.extend && sel.as_node().is_some() {
            let pos = if m.dir > 0 { sel.to() } else { sel.from() };
            if let Ok(p) = doc.resolve(pos) {
                self.set_selection(Selection::near(&p, m.dir), true);
            }
            return;
        }
        // Left or Right onto a selectable inline atom drawn by a node view
        // (a chip) selects it as a node, as ProseMirror does; the next one
        // leaves it on the far side. Only a node view shows it is selected
        // (its `selected`): an atom drawn otherwise (a built-in image) is
        // stepped over, as the caret, hidden under a node selection, would
        // leave nothing to see.
        if !m.extend
            && m.unit == Unit::Char
            && let Some(node) = inline_node_beside(&doc, &sel, m.dir, |node| {
                self.node_view(node.ty().name()).is_some()
            })
        {
            return self.set_selection(node, true);
        }
        let head = sel.head();
        let affinity = sel.affinity();
        let target: Option<(usize, Affinity, Option<Selection>)> = match m.unit {
            Unit::Char => self
                .char_step(&doc, &sel, m.dir)
                .map(|s| (s.head(), Affinity::Downstream, Some(s))),
            Unit::Word => self
                .word_step(&doc, head, m.dir)
                .map(|p| (p, Affinity::Downstream, None)),
            Unit::LineEdge => {
                let head = if sel.as_text().is_none() {
                    match doc.resolve(head) {
                        Ok(pos) => Selection::near(&pos, -m.dir).head(),
                        Err(_) => return,
                    }
                } else {
                    head
                };
                let geo = self.geo.borrow();
                geo.line_edge(head, affinity, m.dir > 0).map(|p| {
                    let side = if m.dir > 0 {
                        Affinity::Upstream
                    } else {
                        Affinity::Downstream
                    };
                    (p, side, None)
                })
            }
            Unit::Doc => {
                let s = if m.dir < 0 {
                    Selection::at_start(&doc)
                } else {
                    Selection::at_end(&doc)
                };
                Some((s.head(), Affinity::Downstream, Some(s)))
            }
            Unit::Line | Unit::Page => self.vertical(head, affinity, m),
        };
        let Some((pos, side, whole)) = target else {
            return;
        };
        let next = if m.extend {
            let anchor = sel.anchor();
            match (doc.resolve(anchor), doc.resolve(pos)) {
                (Ok(a), Ok(h)) => TextSelection::between(&a, &h, Some(m.dir)),
                _ => return,
            }
        } else if let Some(whole) = whole {
            whole
        } else {
            match doc.resolve(pos) {
                Ok(p) if p.parent().inline_content() => {
                    TextSelection::with_affinity(p.clone(), p, side).into()
                }
                Ok(p) => Selection::near(&p, m.dir),
                Err(_) => return,
            }
        };
        self.set_selection(next, true);
    }

    /// prosemirror-gapcursor's arrow handler: from the edge of a textblock
    /// (its last or first line, for Up and Down), a selected node or a gap
    /// cursor, the next place a gap cursor can stand, if it comes before
    /// any other selection.
    fn gap_step(&self, doc: &Node, sel: &Selection, m: Move) -> Option<Selection> {
        let dir = m.dir;
        let mut start = if dir > 0 {
            sel.resolved_to().clone()
        } else {
            sel.resolved_from().clone()
        };
        let mut must_move = sel.empty();
        if sel.as_text().is_some() {
            if start.depth == 0 || !self.end_of_textblock(sel, m) {
                return None;
            }
            must_move = false;
            let edge = if dir > 0 {
                start.after(start.depth)
            } else {
                start.before(start.depth)
            };
            start = doc.resolve(edge).ok()?;
        } else if sel.is_all() {
            return None;
        }
        GapCursor::find_from(&start, dir, must_move).map(GapCursor::create)
    }

    /// Whether the head is at its textblock's edge toward the move: its
    /// end or start (graphemes), its last or first line (lines).
    fn end_of_textblock(&self, sel: &Selection, m: Move) -> bool {
        let head = sel.resolved_head();
        if !head.parent().inline_content() {
            return false;
        }
        match m.unit {
            Unit::Char => {
                if m.dir > 0 {
                    head.pos == head.end(head.depth)
                } else {
                    head.pos == head.start(head.depth)
                }
            }
            _ => match self.geo.borrow().line_index(head.pos, sel.affinity()) {
                Some((index, count)) => {
                    if m.dir > 0 {
                        index + 1 == count
                    } else {
                        index == 0
                    }
                }
                None => true,
            },
        }
    }

    /// Up or Down (`dir`) from a caret on its cell's first or last line:
    /// the cell above or below ([`Rv::table_vertical`]).
    fn cell_vertical(&self, sel: &Selection, dir: i32) -> Option<Selection> {
        if sel.as_text().is_none() || !sel.empty() {
            return None;
        }
        let m = Move {
            unit: Unit::Line,
            dir,
            extend: false,
        };
        if !self.end_of_textblock(sel, m) {
            return None;
        }
        let caret = self.geo.borrow().caret_rect(sel.head(), sel.affinity())?;
        let x = self.goal_x.get().unwrap_or(caret.origin.x);
        let next = self.table_vertical(sel.resolved_head(), x, dir)?;
        self.goal_x.set(Some(x));
        Some(next)
    }

    /// One grapheme toward `dir` from the head, out of the textblock at
    /// its ends (to the next cursor or selectable node).
    fn char_step(&self, doc: &Node, sel: &Selection, dir: i32) -> Option<Selection> {
        if let Some(node) = sel.as_node() {
            let _ = node;
            let pos = if dir > 0 { sel.to() } else { sel.from() };
            return Selection::find_from(&doc.resolve(pos).ok()?, dir, false);
        }
        let head = sel.head();
        let p = doc.resolve(head).ok()?;
        if p.parent().inline_content() {
            let start = p.start(p.depth);
            let text = inline_text(p.parent());
            let off = head - start;
            let next = if dir > 0 {
                next_boundary(&text, off)
            } else {
                prev_boundary(&text, off)
            };
            if let Some(next) = next {
                let at = doc.resolve(start + next).ok()?;
                return Some(TextSelection::new(at.clone(), at).into());
            }
            if p.depth == 0 {
                return None;
            }
            let edge = if dir > 0 {
                p.after(p.depth)
            } else {
                p.before(p.depth)
            };
            return Selection::find_from(&doc.resolve(edge).ok()?, dir, false);
        }
        Selection::find_from(&p, dir, false)
    }

    /// The next word's edge toward `dir`, within the head's textblock
    /// (its edge, then the next block's).
    fn word_step(&self, doc: &Node, head: usize, dir: i32) -> Option<usize> {
        let p = doc.resolve(head).ok()?;
        if !p.parent().inline_content() {
            return None;
        }
        let start = p.start(p.depth);
        let text = inline_text(p.parent());
        let off = head - start;
        let words = word_bounds(&text);
        let found = if dir > 0 {
            words.iter().map(|w| w.1).find(|end| *end > off)
        } else {
            words.iter().rev().map(|w| w.0).find(|s| *s < off)
        };
        match found {
            Some(o) => Some(start + o),
            None => self
                .char_step(doc, &TextSelection::new(p.clone(), p).into(), dir)
                .map(|s| s.head()),
        }
    }

    /// The position a line (or a page) up or down, at the goal x.
    #[allow(clippy::cast_precision_loss)]
    fn vertical(
        &self,
        head: usize,
        affinity: Affinity,
        m: Move,
    ) -> Option<(usize, Affinity, Option<Selection>)> {
        let geo = self.geo.borrow();
        let caret = geo.caret_rect(head, affinity)?;
        let x = self.goal_x.get().unwrap_or(caret.origin.x);
        self.goal_x.set(Some(x));
        let distance = match m.unit {
            Unit::Page => self.viewport.get_untracked().height.max(caret.size.height),
            _ => caret.size.height * 0.5 + px(1.0),
        };
        // A gap between blocks (margins, a divider) can be taller than a
        // line: a probe landing in it hits the caret's own block again, so
        // the probe steps on by half a line until it reaches another
        // position or runs out of document.
        let step = caret.size.height * 0.5;
        let mut hit = None;
        let mut moved = false;
        for i in 0..GAP_PROBES {
            let reach = distance + step * i as f32;
            let y = if m.dir < 0 {
                caret.origin.y - reach - px(1.0)
            } else {
                caret.origin.y + caret.size.height + reach - caret.size.height * 0.5
            };
            let Some(found) = geo.hit(Point::new(x, y)) else {
                break;
            };
            // Only a position past the caret, the way it goes, is a move:
            // a probe in a block's padding hits its own line again.
            moved = match found {
                Hit::Text(pos, _) => {
                    if m.dir < 0 {
                        pos < head
                    } else {
                        pos > head
                    }
                }
                Hit::Node(_) => true,
            };
            hit = Some(found);
            if moved || m.unit == Unit::Page {
                break;
            }
        }
        let (pos, side) = match hit? {
            // Nothing past the caret: the first or last line.
            Hit::Text(..) if !moved => (head, affinity),
            Hit::Text(pos, side) => (pos, side),
            Hit::Node(pos) => {
                drop(geo);
                let doc = self.session.state().doc().clone();
                return Some((
                    pos,
                    Affinity::Downstream,
                    Some(NodeSelection::create(&doc, pos)),
                ));
            }
        };
        if pos == head {
            // Past the first or last line: to the document's edge.
            let doc = self.session.state().doc().clone();
            let s = if m.dir < 0 {
                Selection::at_start(&doc)
            } else {
                Selection::at_end(&doc)
            };
            return Some((s.head(), Affinity::Downstream, None));
        }
        Some((pos, side, None))
    }

    /// Selects `selection` (a move: it scrolls into view).
    pub(crate) fn set_selection(&self, selection: Selection, scroll: bool) {
        self.select(selection, scroll, false);
    }

    /// Selects `selection`, which the pointer made: with the `pointer`
    /// meta.
    pub(crate) fn set_pointer_selection(&self, selection: Selection, scroll: bool) {
        self.select(selection, scroll, true);
    }

    fn select(&self, selection: Selection, scroll: bool, pointer: bool) {
        let state = self.session.state();
        let mut tr = state.tr();
        tr.set_selection(selection);
        if scroll {
            tr.scroll_into_view();
        }
        if pointer {
            tr.set_meta(POINTER_META, Value::Bool(true));
        }
        self.dispatch(tr);
        self.empty_sink();
    }

    /// Selects `anchor..head` (the ref's `setSelection`).
    pub(crate) fn select_range(&self, anchor: usize, head: usize) {
        let state = self.session.state();
        let doc = state.doc();
        let size = doc.content().size();
        // A ref's command runs at the commit and cannot throw: positions
        // outside the document leave the selection as it is, logged.
        if anchor > size || head > size {
            log::warn!(
                "RichEditor.setSelection: {anchor}..{head} out of range (the document's positions are 0 to {size})"
            );
            return;
        }
        let (Ok(a), Ok(h)) = (doc.resolve(anchor), doc.resolve(head)) else {
            return;
        };
        let selection = if anchor == head
            && let Some(node) = h.node_after()
            && !node.is_inline()
            && NodeSelection::is_selectable(&node)
        {
            NodeSelection::create(doc, head)
        } else {
            TextSelection::between(&a, &h, None)
        };
        self.set_selection(selection, true);
    }

    /// Replaces the document (the ref's `setDocJson`): why not, when it
    /// cannot.
    pub(crate) fn set_doc_json(&self, json: &Value) -> Result<(), String> {
        let state = self.session.state();
        let doc = state
            .schema()
            .node_from_json(json)
            .map_err(|e| format!("setDocJson: not a document of the editor's schema: {e}"))?;
        let mut tr = state.tr();
        let size = state.doc().content().size();
        tr.replace_with(0, size, doc.content().clone())
            .map_err(|e| format!("setDocJson: the document does not fit: {e}"))?;
        tr.set_origin(TransactionOrigin::Api);
        self.session
            .dispatch(tr)
            .map_err(|e| format!("setDocJson: {e}"))?;
        // The sink held what was typed into the document this replaced:
        // an input method must not read it as text still there.
        self.empty_sink();
        Ok(())
    }

    // The clipboard.

    /// A copy of the selection (ProseMirror's), also what a cut and the
    /// touch edit menu's Copy and Cut put on the clipboard: through the
    /// plugins' `transform_copied`, as plain text (the
    /// `clipboard_text_serializer`'s, else the slice's text) and, in the
    /// same write, as HTML (the schema's `to_dom`), marked with the
    /// slice's open depths so a paste into an editor gets the same nodes
    /// back.
    pub(crate) fn copy(&self) {
        let state = self.session.state();
        if state.selection().empty() {
            return;
        }
        let mut slice = state.selection().content();
        for plugin in state.plugins() {
            slice = plugin.transform_copied(&state, slice);
        }
        let text = state
            .some_prop(|p| p.clipboard_text_serializer(&state, &slice))
            .unwrap_or_else(|| slice_to_text(&slice));
        let mut item = ClipboardItem::default();
        item.text = text;
        item.html =
            Some(DomSerializer::from_schema(state.schema()).serialize_for_clipboard(&slice));
        drop(set_clipboard_item(item));
    }

    /// A paste of `text` and, when the clipboard had it, the same content as
    /// `html` (ProseMirror's order): HTML goes through the plugins'
    /// `transform_pasted_html` and the clipboard parser (the schema's parse
    /// rules), plain text through `transform_pasted_text` and
    /// `clipboard_text_parser`; then `transform_pasted`, and `handle_paste`
    /// or a replace of the selection. Into code, the plain text is pasted
    /// as it is; HTML that parses to nothing falls back to the text.
    /// A paste: files go to the app (`onPasteFiles`) with any text and HTML
    /// copied along with them, which the app inserts if it wants; otherwise
    /// text and HTML go into the document.
    pub(crate) fn paste_event(&self, p: &nsh_core::PasteEvent) {
        if self.editable() && (!p.files.is_empty() || !p.too_large.is_empty() || !p.uris.is_empty())
        {
            let files = p
                .files
                .iter()
                .map(|f| RichEditorFile {
                    name: f.name.clone(),
                    mime: f.mime.clone(),
                    data: f.data.clone(),
                })
                .collect();
            self.cx
                .emit(RichEditorEvent::PasteFiles(RichEditorPastedFiles {
                    files,
                    too_large: p
                        .too_large
                        .iter()
                        .map(|file| RichEditorUnreadFile {
                            name: file.name.clone(),
                            mime: file.mime.clone(),
                            size: file.len,
                        })
                        .collect(),
                    uris: p.uris.clone(),
                    text: p.text.clone(),
                    html: p.html.clone(),
                }));
            return;
        }
        self.paste(&p.text, &p.html);
    }

    pub(crate) fn paste(&self, text: &str, html: &str) {
        if !self.editable() || (text.is_empty() && html.is_empty()) {
            return;
        }
        let state = self.session.state();
        // The app's JS hooks answer in a JS turn: the pastes wait in order
        // and go in one after another once they did.
        if state.plugins().iter().any(|p| paste_hooks(p).is_some()) {
            self.pastes
                .borrow_mut()
                .push_back((text.to_owned(), html.to_owned()));
            if !self.pasting.replace(true) {
                let rv = self.clone();
                spawn(async move { rv.drain_pastes().await });
            }
            return;
        }
        let Some(mut slice) = parse_paste(&state, text, html, false) else {
            return;
        };
        for plugin in state.plugins() {
            slice = plugin.transform_pasted(&state, slice);
        }
        if self.some_hook(&state, |p, d| p.handle_paste(&state, &slice, d)) {
            return;
        }
        self.insert_paste(&state, slice);
    }

    /// Text dropped on the editor at `page` (the root view's coordinates):
    /// the caret goes where it was let go, then the text goes in as a paste
    /// of it would (the paste hooks see it), one undo step, as editors such
    /// as ProseMirror insert dropped text.
    pub(crate) fn drop_text(&self, text: &str, html: &str, page: Point<Points>) {
        if !self.editable() || (text.is_empty() && html.is_empty()) {
            return;
        }
        let state = self.session.state();
        if let Some(pos) = self.session.pos_at_page_coords(page)
            && let Ok(at) = state.doc().resolve(pos)
        {
            self.set_selection(Selection::near(&at, 1), false);
        }
        self.focus();
        self.paste(text, html);
    }

    /// Replaces the selection of `state` (the current one) with `slice`.
    fn insert_paste(&self, state: &EditorState, slice: Slice) {
        self.dispatch(paste_transaction(state, slice));
        self.empty_sink();
    }

    /// Pastes the waiting pastes in order, each once its JS hooks answered.
    async fn drain_pastes(&self) {
        loop {
            let next = self.pastes.borrow_mut().pop_front();
            let Some((text, html)) = next else { break };
            self.paste_through_js(&text, &html).await;
        }
        self.pasting.set(false);
    }

    /// [`Rv::paste`] through plugins some of whose hooks are the app's JS
    /// functions (`transformPasted`, `handlePaste`): the same steps in the
    /// same order, each JS hook awaited (what it throws or answers wrong is
    /// logged, and the step goes on as without it). A JS turn passes while
    /// a hook answers: when the document or the selection changed
    /// meanwhile (typing, another change of the app's), the content was
    /// made for a place that is not the paste's any more, and the paste
    /// starts over from the current state; one that keeps changing is
    /// dropped after a few tries.
    async fn paste_through_js(&self, text: &str, html: &str) {
        const TRIES: usize = 3;
        'paste: for _ in 0..TRIES {
            let state = self.session.state();
            if !self.editable() {
                return;
            }
            let changed = |rv: &Rv| {
                let now = rv.session.state();
                !now.doc().ptr_eq(state.doc()) || !now.selection().eq(state.selection())
            };
            let schema = state.schema().clone();
            let slice_of = |json: &Value| match Slice::from_json(&schema, json) {
                Ok(slice) => Some(slice),
                Err(e) => {
                    log::warn!(
                        "RichEditor: transformPasted's slice is not one of the schema's: {e}"
                    );
                    None
                }
            };
            let Some(mut slice) = parse_paste(&state, text, html, false) else {
                return;
            };
            let plugins: Vec<Plugin> = state.plugins().to_vec();
            for plugin in &plugins {
                slice = match paste_hooks(plugin).and_then(|h| h.transform) {
                    Some(hook) => {
                        let answered = hook.call_async(SliceJson(slice.to_json())).await;
                        if changed(self) {
                            continue 'paste;
                        }
                        answer(answered, "transformPasted")
                            .and_then(|json| slice_of(&json.0))
                            .unwrap_or(slice)
                    }
                    None => plugin.transform_pasted(&state, slice),
                };
            }
            let clipboard = RichClipboardContent {
                text: text.to_owned(),
                html: html.to_owned(),
            };
            for plugin in &plugins {
                let handled = match paste_hooks(plugin).and_then(|h| h.handle) {
                    Some(hook) => {
                        let answered = hook
                            .call_async((SliceJson(slice.to_json()), clipboard.clone()))
                            .await;
                        let handled = answer(answered, "handlePaste").unwrap_or(false);
                        // What a hook that handled the paste changed is its
                        // own; one that did not leaves the paste to the
                        // state now.
                        if !handled && changed(self) {
                            continue 'paste;
                        }
                        handled
                    }
                    // The state is the current one: every await above
                    // checked it.
                    None => {
                        let mut trs = Vec::new();
                        let handled = plugin.handle_paste(&state, &slice, &mut |tr| trs.push(tr));
                        for tr in trs {
                            self.dispatch(tr);
                        }
                        handled
                    }
                };
                if handled {
                    return;
                }
            }
            self.insert_paste(&state, slice);
            return;
        }
        log::warn!(
            "RichEditor: a paste was dropped: the document kept changing while its hooks ran"
        );
    }

    // Presses.

    /// A press at `at` in the content box.
    pub(crate) fn press(
        &self,
        at: Point<Points>,
        page: Point<Points>,
        modifiers: Modifiers,
        clicks: u32,
    ) {
        self.focus();
        self.goal_x.set(None);
        // A table's handle or grip: resizing, or selecting and moving a
        // row or column.
        if self.editable()
            && clicks == 1
            && let Some(target) = self.table_target(at)
        {
            self.start_table_drag(target, at, page);
            return;
        }
        let Some(hit) = self.hit(at) else { return };
        let mod_key = if apple_keys() {
            modifiers.cmd
        } else {
            modifiers.ctrl
        };
        // A press on an inline node view's own area selects its node, as one
        // on a block's does (prosemirror-view's `selectClickedLeaf`); Shift
        // and Mod keep their meaning (extend the selection, drag blocks).
        let hit = match hit {
            Hit::Text(..) if !modifiers.shift && !mod_key => {
                self.inline_view_at(at).map_or(hit, Hit::Node)
            }
            hit => hit,
        };
        let state = self.session.state();
        let doc = state.doc().clone();
        let click = ClickEvent {
            button: 0,
            mod_key,
            ctrl: modifiers.ctrl,
            alt: modifiers.alt,
            shift: modifiers.shift,
            meta: modifiers.cmd,
            read_only: !self.editable(),
        };
        let pos = match hit {
            Hit::Text(pos, _) | Hit::Node(pos) => pos,
        };
        if let Hit::Node(node_pos) = hit
            && let Some(node) = doc.node_at(node_pos)
            && let Some(view) = self.node_view(node.ty().name())
        {
            let origin = self.node_origin(node_pos);
            let local = Point::new(at.x - origin.x, at.y - origin.y);
            if view.handle_event(&NodeViewEvent::Press {
                at: local,
                click: click.clone(),
            }) {
                return;
            }
        }
        if self.click_hooks(&state, pos, &click, clicks) {
            return;
        }
        self.note_pointer(at, page);
        let shift = Point::new(at.x - page.x, at.y - page.y);
        let scroll = self.scroll_y.get_untracked();
        // A press inside the selection (or on a draggable node) may drag
        // it somewhere else, as prosemirror-view's: it selects only when
        // released without a drag.
        if clicks == 1
            && !modifiers.shift
            && self.editable()
            && let Some((selection, click_sel)) = self.drag_source(&state, hit)
        {
            if !selection.eq(state.selection()) {
                self.set_pointer_selection(selection.clone(), false);
            }
            let copy = if apple_keys() {
                modifiers.alt
            } else {
                modifiers.ctrl
            };
            *self.drag.borrow_mut() = Some(Drag {
                anchor: selection.anchor(),
                shift,
                scroll,
                moving: Some(Moving {
                    slice: selection.content(),
                    moved: !copy,
                    click: click_sel,
                    source: None,
                }),
                blocks: false,
            });
            return;
        }
        // A press on a container's own area (its padding, a list item's
        // marker), off its children's text, selects the container.
        if clicks == 1
            && !modifiers.shift
            && let Some(p) = self.container_at(at)
            && let Some(node) = doc.node_at(p)
            && NodeSelection::is_selectable(&node)
            && table_role(node.ty()).is_none()
        {
            self.set_pointer_selection(NodeSelection::create(&doc, p), false);
            return;
        }
        let selection = match (hit, clicks) {
            (Hit::Node(p), _) => {
                let Some(node) = doc.node_at(p) else { return };
                if !NodeSelection::is_selectable(&node) {
                    return;
                }
                NodeSelection::create(&doc, p)
            }
            (Hit::Text(p, side), 1) => {
                let Ok(head) = doc.resolve(p) else { return };
                if modifiers.shift {
                    let Ok(anchor) = doc.resolve(state.selection().anchor()) else {
                        return;
                    };
                    self.between(&state, &anchor, &head)
                } else {
                    TextSelection::with_affinity(head.clone(), head, side).into()
                }
            }
            (Hit::Text(p, _), 2) => match word_at(&doc, p) {
                Some((a, b)) => TextSelection::create(&doc, a, Some(b)),
                None => return,
            },
            (Hit::Text(p, _), _) => {
                let Ok(r) = doc.resolve(p) else { return };
                if r.depth == 0 {
                    return;
                }
                TextSelection::create(&doc, r.start(r.depth), Some(r.end(r.depth)))
            }
        };
        let anchor = selection.anchor();
        self.set_pointer_selection(selection, false);
        *self.drag.borrow_mut() = Some(Drag {
            anchor,
            shift,
            scroll,
            moving: None,
            blocks: mod_key,
        });
    }

    /// What a press at `hit` drags, if it starts a drag of the selection:
    /// the selection to drag (the pressed draggable node's, else the
    /// current one) and what a release without a drag selects.
    fn drag_source(&self, state: &EditorState, hit: Hit) -> Option<(Selection, Option<Selection>)> {
        let sel = state.selection();
        let doc = state.doc();
        match hit {
            Hit::Node(p) => {
                if sel.as_node().is_some() && sel.from() == p {
                    return Some((sel.clone(), None));
                }
                let node = doc.node_at(p)?;
                (node.ty().spec().draggable && NodeSelection::is_selectable(&node))
                    .then(|| (NodeSelection::create(doc, p), None))
            }
            Hit::Text(p, side) => {
                if sel.empty()
                    || sel.is_all()
                    || sel.is_gap_cursor()
                    || sel.as_custom::<CellSelection>().is_some()
                    || p <= sel.from()
                    || p >= sel.to()
                {
                    return None;
                }
                let at = doc.resolve(p).ok()?;
                Some((
                    sel.clone(),
                    Some(TextSelection::with_affinity(at.clone(), at, side).into()),
                ))
            }
        }
    }

    /// The container block whose own area (not its children's) `at` is
    /// on: where it starts. A point in a container's indent beside one of
    /// its children (a list item's marker) is that child's.
    fn container_at(&self, at: Point<Points>) -> Option<usize> {
        let tree = self.tree.borrow();
        let geo = self.geo.borrow();
        let inside = |id: u64| -> Option<Bounds<Points>> {
            let origin = geo.origin(id)?;
            let (_, frame) = geo.frames.get(&id)?;
            Some(Bounds::new(origin, frame.size))
        };
        let contains = |b: &Bounds<Points>| {
            at.x >= b.origin.x
                && at.x < b.origin.x + b.size.width
                && at.y >= b.origin.y
                && at.y < b.origin.y + b.size.height
        };
        let mut parent = DOC;
        let mut found: Option<usize> = None;
        loop {
            let children = tree.children.get(&parent)?;
            let mut next = None;
            for item in children {
                if let Some(b) = inside(item.id)
                    && contains(&b)
                {
                    next = Some(item);
                    break;
                }
            }
            let Some(item) = next else {
                // Beside a child, in the indent before it.
                if found.is_some() {
                    for item in children {
                        if let Some(b) = inside(item.id)
                            && at.y >= b.origin.y
                            && at.y < b.origin.y + b.size.height
                            && at.x < b.origin.x
                        {
                            return tree.pos(item.id);
                        }
                    }
                }
                return found;
            };
            let container = !item.node.is_textblock()
                && !geo.atoms.contains_key(&item.id)
                && tree.children.contains_key(&item.id);
            if !container {
                return None;
            }
            found = tree.pos(item.id);
            parent = item.id;
        }
    }

    /// The plugins' click hooks of a `clicks`-fold press at `pos`: each
    /// node around it, innermost first, then the position.
    fn click_hooks(
        &self,
        state: &EditorState,
        pos: usize,
        click: &ClickEvent,
        clicks: u32,
    ) -> bool {
        let Ok(r) = state.doc().resolve(pos) else {
            return false;
        };
        let direct_node = state.doc().node_at(pos).filter(|n| !n.is_text());
        let mut nodes: Vec<(Node, usize, bool)> = Vec::new();
        if let Some(n) = &direct_node
            && !n.is_inline()
        {
            nodes.push((n.clone(), pos, true));
        }
        for depth in (1..=r.depth).rev() {
            nodes.push((r.node(depth).clone(), r.before(depth), false));
        }
        for (node, node_pos, direct) in &nodes {
            let handled = self.some_hook(state, |p, d| match clicks {
                1 => p.handle_click_on(state, pos, node, *node_pos, click, *direct, d),
                2 => p.handle_double_click_on(state, pos, node, *node_pos, click, *direct, d),
                _ => p.handle_triple_click_on(state, pos, node, *node_pos, click, *direct, d),
            });
            if handled {
                return true;
            }
        }
        self.some_hook(state, |p, d| match clicks {
            1 => p.handle_click(state, pos, click, d),
            2 => p.handle_double_click(state, pos, click, d),
            _ => p.handle_triple_click(state, pos, click, d),
        })
    }

    /// The selection a pointer makes from `anchor` to `head`: a plugin's,
    /// else a text selection.
    pub(crate) fn between(
        &self,
        state: &EditorState,
        anchor: &crate::rich_editor::model::ResolvedPos,
        head: &crate::rich_editor::model::ResolvedPos,
    ) -> Selection {
        state
            .some_prop(|p| p.create_selection_between(state, anchor, head))
            .unwrap_or_else(|| TextSelection::between(anchor, head, None))
    }

    /// Whether the content point `at` is on a task item's checkbox: its
    /// press is the checkbox's, and neither moves the caret nor starts a
    /// selection.
    pub(crate) fn on_checkbox(&self, at: Point<Points>) -> bool {
        self.geo.borrow().before_holder(at)
    }

    /// The pointer is over the content at `at` and the page at `page`: the
    /// offset a drag the app starts from the page (a handle's) maps by.
    pub(crate) fn note_pointer(&self, at: Point<Points>, page: Point<Points>) {
        self.pointer.set(Some((
            Point::new(at.x - page.x, at.y - page.y),
            self.scroll_y.get_untracked(),
        )));
    }

    /// The content point less the root view's point now: the offset the
    /// pointer (or the last layout) showed, moved by the scroll since.
    pub(crate) fn page_shift(&self) -> Option<Point<Points>> {
        let (shift, scroll) = self.pointer.get()?;
        Some(Point::new(
            shift.x,
            shift.y + (self.scroll_y.get_untracked() - scroll),
        ))
    }

    /// Measures where the content is on the page (after a layout of the
    /// editor or its content, after a page query, and as a handle drag
    /// starts): the offset page queries and handle drags map by, before
    /// any pointer has been over the content. What is around the editor
    /// can move it (an outer scroll view, a sibling's layout) with no
    /// layout of its own, so each page query measures again; one
    /// measurement is in flight at a time.
    pub(crate) fn place(&self) {
        if self.placing.replace(true) {
            return;
        }
        let content = self.content;
        let pointer = self.pointer.clone();
        let scroll = self.scroll_y;
        let drag = self.drag.clone();
        let placing = self.placing.clone();
        spawn(async move {
            let measured = content.measure().await;
            placing.set(false);
            if let Some(m) = measured {
                let at = scroll.get_untracked();
                let shift = Point::new(-m.page.x, -m.page.y);
                pointer.set(Some((shift, at)));
                // A drag begun on an older offset (the content moved on the
                // page without a layout of its own) maps by the new one.
                if let Some(drag) = drag.borrow_mut().as_mut() {
                    drag.shift = Point::new(shift.x, shift.y - (at - drag.scroll));
                }
            }
        });
    }

    /// Starts moving the block at `pos` from the page point `page`
    /// (prosemirror-view's `dragging` as Tiptap's drag handle sets it): the
    /// block is selected and carried; a release that never moves it keeps
    /// it selected.
    pub(crate) fn drag_block(&self, pos: usize, page: Point<Points>) -> bool {
        if !self.editable() {
            return false;
        }
        let Some((shift, scroll)) = self.pointer.get() else {
            return false;
        };
        let state = self.session.state();
        let doc = state.doc().clone();
        let Some(node) = doc.node_at(pos) else {
            return false;
        };
        // A handle carries any block, a table too: what a press may
        // select (`selectable`) does not limit what the handle moves.
        if node.is_inline() {
            return false;
        }
        // Pressed inside a selection over several of its siblings, the
        // handle carries them all (Tiptap's drag handle with a range
        // selected); else the block alone, closed (a selection's content
        // would carry a list item inside its open list).
        let (from, to) = self
            .sibling_range(state.selection(), pos)
            .unwrap_or((pos, pos + node.node_size()));
        let selection: Selection = if to - from == node.node_size() {
            NodeSelection::create(&doc, pos)
        } else {
            state.selection().clone()
        };
        let Ok(carried) = doc.slice(from, to, false) else {
            return false;
        };
        // The handle owns the pointer: a table's grip under it (a row's,
        // on the table's left border) does not drag along.
        self.table_gesture.borrow_mut().take();
        self.set_pointer_selection(selection.clone(), false);
        // The press is where the pointer is now; the scroll since the
        // offset was noted moves the content under it.
        let scrolled = self.scroll_y.get_untracked() - scroll;
        *self.drag.borrow_mut() = Some(Drag {
            anchor: pos,
            shift: Point::new(shift.x, shift.y - scrolled),
            scroll: self.scroll_y.get_untracked(),
            moving: Some(Moving {
                slice: Slice::new(carried.content, 0, 0),
                moved: true,
                click: None,
                source: Some((from, to)),
            }),
            blocks: false,
        });
        // The content may have moved on the page since its last layout.
        self.place();
        // The press is the handle's, off the content; it starts no
        // move of its own, so the drop cursor waits for the first `page`.
        self.drag_at(page);
        true
    }

    /// The blocks a non-empty `selection` spans beside the block at `pos`,
    /// when it covers that block and at least one sibling: `from..to`.
    fn sibling_range(&self, selection: &Selection, pos: usize) -> Option<(usize, usize)> {
        if selection.empty() {
            return None;
        }
        let doc = self.session.state().doc().clone();
        let (from, to) = (
            doc.resolve(selection.from()).ok()?,
            doc.resolve(selection.to()).ok()?,
        );
        let depth = doc.resolve(pos).ok()?.depth;
        let range = from.block_range(&to, None)?;
        (range.depth == depth
            && range.end_index() - range.start_index() > 1
            && range.start() <= pos
            && pos < range.end())
        .then(|| (range.start(), range.end()))
    }

    /// The pointer dragged to `page` (root): the selection extends there.
    pub(crate) fn drag_to(&self, page: Point<Points>) {
        if self.table_dragging() {
            return self.table_drag_to(page);
        }
        self.follow_drag_edge(page);
        self.drag_at(page);
    }

    /// Extends the selection (or moves the drop cursor) to `page`.
    fn drag_at(&self, page: Point<Points>) {
        let Some(drag) = self.drag.borrow().clone() else {
            return;
        };
        let scrolled = self.scroll_y.get_untracked() - drag.scroll;
        let at = Point::new(page.x + drag.shift.x, page.y + drag.shift.y + scrolled);
        if let Some(moving) = &drag.moving {
            let state = self.session.state();
            // A whole block goes between blocks, by the half of the block
            // the pointer is over (ProseMirror's drop point, as Tiptap's
            // drag handle sees it), wherever the pointer is across: a
            // handle sits in the gutter, off the text; other content
            // where it is dropped.
            let slice = &moving.slice;
            // Blocks carried together share a parent: the first stands for
            // them all in where they fit.
            let block =
                (slice.open_start == 0 && slice.open_end == 0 && slice.content.child_count() > 0)
                    .then(|| slice.content.child(0))
                    .filter(|n| n.is_block());
            // ProseMirror's drop point looks for a place the slice fits as
            // it is: a place that takes the block wrapped (an item out of
            // its list) stays where the pointer chose.
            let target = block
                .and_then(|node| {
                    let p = self.block_drop(at, node)?;
                    let rp = state.doc().resolve(p).ok()?;
                    let index = rp.index(rp.depth);
                    if rp.parent().can_replace_with(index, index, node.ty(), None) {
                        return drop_point(state.doc(), p, slice);
                    }
                    // Next to a list that takes the item, it joins that list
                    // (at its start or end) rather than making another.
                    let takes = |n: &Node, i: usize| n.can_replace_with(i, i, node.ty(), None);
                    if let Some(after) = rp.node_after()
                        && takes(&after, 0)
                    {
                        return Some(p + 1);
                    }
                    if let Some(before) = rp.node_before()
                        && takes(&before, before.child_count())
                    {
                        return Some(p - 1);
                    }
                    Some(p)
                })
                .or_else(|| {
                    self.hit_clamped(at)
                        .and_then(|p| drop_point(state.doc(), p, slice))
                });
            if let Some(target) = target
                && self.drop_at.get_untracked() != Some(target)
            {
                self.drop_at.set(Some(target));
            }
            return;
        }
        let Some(pos) = self.hit_clamped(at) else {
            return;
        };
        let state = self.session.state();
        let doc = state.doc();
        let (Ok(a), Ok(h)) = (doc.resolve(drag.anchor), doc.resolve(pos)) else {
            return;
        };
        let selection = self.between(&state, &a, &h);
        let current = state.selection();
        if selection.anchor() == current.anchor() && selection.head() == current.head() {
            return;
        }
        let mut tr = state.tr();
        tr.set_selection(selection);
        tr.set_meta(POINTER_META, Value::Bool(true));
        self.dispatch(tr);
    }

    /// The position at content point `at`; above or below the content, on
    /// the first or last line (a block dropped past the end goes last).
    fn hit_clamped(&self, at: Point<Points>) -> Option<usize> {
        let bottom = (self.content_height.get_untracked() - px(1.0)).max(px(0.0));
        match self
            .hit(at)
            .or_else(|| self.hit(Point::new(at.x, at.y.min(bottom).max(px(0.0)))))?
        {
            Hit::Text(p, _) | Hit::Node(p) => Some(p),
        }
    }

    /// Where block `node` dropped at content point `at` goes: before or
    /// after the innermost block at that height whose parent takes the
    /// node, by the half the pointer is over; else beside the nearest
    /// block whose parent takes it.
    fn block_drop(&self, at: Point<Points>, node: &Node) -> Option<usize> {
        let state = self.session.state();
        let doc = state.doc();
        let tree = self.tree.borrow();
        let geo = self.geo.borrow();
        let mut inside: Option<(usize, usize)> = None;
        let mut nearest: Option<(Points, usize)> = None;
        for b in tree.children.values().flatten() {
            let Some(b_pos) = tree.pos(b.id) else {
                continue;
            };
            let (Some(origin), Some((_, frame))) = (geo.origin(b.id), geo.frames.get(&b.id)) else {
                continue;
            };
            let Ok(rp) = doc.resolve(b_pos) else {
                continue;
            };
            let index = rp.index(rp.depth);
            // A node the parent takes wrapped goes there too (a list item
            // dropped between paragraphs lands in a list of its own).
            let direct = rp.parent().can_replace_with(index, index, node.ty(), None);
            let fits = direct
                || rp
                    .parent()
                    .content_match_at(index)
                    .and_then(|m| m.find_wrapping(node.ty()))
                    .is_some();
            if !fits {
                continue;
            }
            let (top, bottom) = (origin.y, origin.y + frame.size.height);
            let boundary = if at.y < top + frame.size.height * 0.5 {
                b_pos
            } else {
                b_pos + b.node.node_size()
            };
            if at.y >= top && at.y < bottom {
                if inside.is_none_or(|(depth, _)| rp.depth > depth) {
                    inside = Some((rp.depth, boundary));
                }
            } else {
                // Past a list's last item, the item still goes in the list.
                let distance = if at.y < top {
                    top - at.y
                } else {
                    at.y - bottom
                };
                // Between blocks, places that take the node as it is win
                // a near tie: an item just past its list's end stays in it,
                // one dragged into the gap above a paragraph leaves it.
                let rank = if direct {
                    distance - px(DIRECT_SLACK)
                } else {
                    distance
                };
                if nearest.is_none_or(|(r, _)| rank < r) {
                    nearest = Some((rank, boundary));
                }
            }
        }
        inside.map(|(_, pos)| pos).or(nearest.map(|(_, pos)| pos))
    }

    /// The press ended: a drag that moves the selection drops it where
    /// the drop cursor is, or selects as a press when it never moved.
    pub(crate) fn release(&self) {
        if self.table_dragging() {
            return self.table_release();
        }
        self.autoscroll.borrow_mut().stop();
        let drag = self.drag.borrow_mut().take();
        let target = self.drop_at.get_untracked();
        if target.is_some() {
            self.drop_at.set(None);
        }
        let Some(Drag {
            moving: Some(moving),
            ..
        }) = drag
        else {
            if drag.is_some_and(|d| d.blocks) {
                self.snap_to_blocks();
            }
            return;
        };
        match target {
            Some(target) => self.drop(&moving.slice, target, moving.moved, moving.source),
            None => {
                if let Some(click) = moving.click {
                    self.set_pointer_selection(click, false);
                }
            }
        }
    }

    /// Widens a selection across sibling blocks to cover them whole.
    fn snap_to_blocks(&self) {
        let state = self.session.state();
        if let Some(selection) = blocks_selection(state.doc(), state.selection()) {
            let mut tr = state.tr();
            tr.set_selection(selection);
            tr.set_meta(POINTER_META, Value::Bool(true));
            self.dispatch(tr);
        }
    }

    /// Starts, changes or stops scrolling on its own as a drag at `page`
    /// (in the root view) nears or leaves the viewport's top or bottom, as
    /// the code `Editor` does, so a selection grows past what shows.
    fn follow_drag_edge(&self, page: Point<Points>) {
        let Some(drag) = self.drag.borrow().clone() else {
            self.autoscroll.borrow_mut().stop();
            return;
        };
        let scroll_y = self.scroll_y.get_untracked();
        let y = page.y + drag.shift.y + (scroll_y - drag.scroll) - scroll_y;
        let viewport = self.viewport.get_untracked();
        let dy = autoscroll::edge_speed(y, viewport.height, autoscroll::AUTOSCROLL_INNER_ZONE);
        let mut auto = self.autoscroll.borrow_mut();
        auto.page = page;
        if dy.0 == 0.0 {
            auto.stop();
            return;
        }
        auto.speed = Point::new(px(0.0), dy);
        if auto.task.is_none() {
            let rv = self.clone();
            let period = Duration::from_millis(autoscroll::AUTOSCROLL_PERIOD_MS);
            auto.task = Some(set_interval(period, move || rv.autoscroll_tick()));
        }
    }

    /// A period of scrolling while dragging: the scroll view moves by the
    /// speed (within its content) and the selection follows the pointer.
    fn autoscroll_tick(&self) {
        if self.drag.borrow().is_none() {
            self.autoscroll.borrow_mut().stop();
            return;
        }
        let (page, speed) = {
            let auto = self.autoscroll.borrow();
            (auto.page, auto.speed)
        };
        let max = (self.content_height.get_untracked() - self.viewport.get_untracked().height)
            .max(px(0.0));
        let from = self.scroll_y.get_untracked();
        let to = (from + speed.y).min(max).max(px(0.0));
        if to != from {
            self.scroll_y.set(to);
            self.scrolled.set(to);
            self.scroll.scroll_to(Point::new(px(0.0), to), false);
            self.drag_at(page);
        }
    }

    /// Drops `slice` at `pos` (prosemirror-view's drop): the plugins'
    /// `handle_drop` first, else the source deleted when `moved` and the
    /// slice inserted, selected (origin `Drop`, meta `uiEvent: "drop"`).
    pub(crate) fn drop(
        &self,
        slice: &Slice,
        pos: usize,
        moved: bool,
        source: Option<(usize, usize)>,
    ) {
        if !self.editable() {
            return;
        }
        let state = self.session.state();
        if self.some_hook(&state, |p, d| p.handle_drop(&state, slice, pos, moved, d)) {
            return;
        }
        if let Some(tr) = drop_transaction(&state, slice, pos, moved, source) {
            self.dispatch(tr);
        }
        self.focus();
    }

    /// A horizontal line at block position `pos` (a gap cursor, a drop
    /// between blocks): along the top of the block starting there, else
    /// the bottom of the block ending there; as wide as that block.
    pub(crate) fn block_edge_rect(&self, pos: usize) -> Option<Bounds<Points>> {
        let tree = self.tree.borrow();
        let geo = self.geo.borrow();
        let place = |id: u64| -> Option<Bounds<Points>> {
            let origin = geo.origin(id)?;
            let (_, frame) = geo.frames.get(&id)?;
            Some(Bounds::new(origin, frame.size))
        };
        if let Some(id) = tree.id_at(pos)
            && let Some(b) = place(id)
        {
            return Some(Bounds::new(b.origin, Size::new(b.size.width, px(0.0))));
        }
        let b = tree
            .children
            .values()
            .flatten()
            .filter(|b| {
                tree.pos(b.id)
                    .is_some_and(|p| p + b.node.node_size() == pos)
            })
            .find_map(|b| place(b.id))?;
        Some(Bounds::new(
            Point::new(b.origin.x, b.origin.y + b.size.height),
            Size::new(b.size.width, px(0.0)),
        ))
    }

    /// Block `pos`'s top left in the content box.
    fn node_origin(&self, pos: usize) -> Point<Points> {
        let tree = self.tree.borrow();
        let id = tree.id_at(pos);
        let geo = self.geo.borrow();
        // An inline node's box is where its one position is drawn.
        id.and_then(|id| geo.origin(id))
            .or_else(|| geo.range_rects(pos, pos + 1).first().map(|b| b.origin))
            .unwrap_or_default()
    }

    /// The inline node view whose box holds the content point `at`: its
    /// node's position.
    pub(crate) fn inline_view_at(&self, at: Point<Points>) -> Option<usize> {
        let Some(Hit::Text(p, _)) = self.hit(at) else {
            return None;
        };
        let state = self.session.state();
        let doc = state.doc();
        [p.checked_sub(1), Some(p)]
            .into_iter()
            .flatten()
            .find(|&q| {
                let viewed = doc.node_at(q).is_some_and(|n| {
                    n.is_inline()
                        && !n.is_text()
                        && NodeSelection::is_selectable(&n)
                        && self.node_view(n.ty().name()).is_some()
                });
                viewed
                    && self.geo.borrow().range_rects(q, q + 1).iter().any(|b| {
                        at.x >= b.origin.x
                            && at.x < b.origin.x + b.size.width
                            && at.y >= b.origin.y
                            && at.y < b.origin.y + b.size.height
                    })
            })
    }

    // Focus and the caret.

    pub(crate) fn focus(&self) {
        self.input.focus();
    }

    pub(crate) fn blur(&self) {
        self.input.blur();
    }

    pub(crate) fn focus_changed(&self, focused: bool) {
        if self.focused.get_untracked() == focused {
            return;
        }
        self.focused.set(focused);
        self.session.set_focused(focused);
        self.cx.emit(if focused {
            RichEditorEvent::Focus
        } else {
            RichEditorEvent::Blur
        });
        if !focused {
            self.drag.borrow_mut().take();
            self.drop_at.set(None);
            self.close_edit_menu();
        }
        self.restart_blink();
    }

    fn restart_blink(&self) {
        if let Some(task) = self.blink_task.borrow_mut().take() {
            task.cancel();
        }
        self.blink.set(true);
        if !self.focused.get_untracked() {
            return;
        }
        let blink = self.blink;
        let task = set_interval(Duration::from_millis(530), move || {
            blink.update(|b| *b = !*b);
        });
        *self.blink_task.borrow_mut() = Some(task);
    }

    /// The caret's box in the content box (the selection's head).
    pub(crate) fn caret_rect(&self) -> Option<Bounds<Points>> {
        let state = self.st.borrow();
        let sel = state.selection();
        self.geo.borrow().caret_rect(sel.head(), sel.affinity())
    }

    /// The caret as drawn: the glyphs' height of its line.
    pub(crate) fn caret_glyph_rect(&self) -> Option<Bounds<Points>> {
        let state = self.st.borrow();
        let sel = state.selection();
        self.geo
            .borrow()
            .caret_glyph_rect(sel.head(), sel.affinity())
    }

    /// The box around the selection in the content box: its cells' (a
    /// cell selection), its node's (a node selection), its text's lines,
    /// else the caret's box.
    pub(crate) fn selection_box(&self) -> Option<Bounds<Points>> {
        if let Some(cells) = self.cells_box() {
            return Some(cells);
        }
        if let Some(node) = self.node_selection_box() {
            return Some(node);
        }
        let state = self.st.borrow();
        let sel = state.selection();
        let geo = self.geo.borrow();
        geo.range_rects(sel.from(), sel.to())
            .into_iter()
            .reduce(|a, b| a.union(&b))
            .or_else(|| geo.caret_rect(sel.head(), sel.affinity()))
    }

    /// The box of the node at `pos` in the content box: a block's, else an
    /// inline leaf's (image, node view, mention) on its line.
    pub(crate) fn node_box(&self, pos: usize) -> Option<Bounds<Points>> {
        node_box(
            &self.tree.borrow(),
            &self.geo.borrow(),
            &self.st.borrow(),
            pos,
        )
    }

    /// The selected node's box in the content box, for a node selection:
    /// a block atom has no text and no caret to place things by.
    pub(crate) fn node_selection_box(&self) -> Option<Bounds<Points>> {
        let pos = {
            let state = self.st.borrow();
            let sel = state.selection();
            sel.as_node()?;
            sel.from()
        };
        self.node_box(pos)
    }

    fn scroll_selected_cell(&self, state: &EditorState, caret: Bounds<Points>) {
        let Some(cell) = cell_around(state.selection().resolved_head()) else {
            return;
        };
        let tree = self.tree.borrow();
        let geo = self.geo.borrow();
        let Some(table_id) = tree.id_at(cell.before(cell.depth - 1)) else {
            return;
        };
        let (Some(viewport), Some((offset, _)), Some(handle)) = (
            geo.table_viewport(table_id),
            geo.table_scroll.get(&table_id),
            geo.table_scroll_handles.get(&table_id),
        ) else {
            return;
        };
        let selection = state.selection();
        let mut visible = caret;
        if !selection.empty()
            && selection
                .resolved_anchor()
                .same_parent(selection.resolved_head())
            && let Some(anchor) = geo.caret_rect(selection.anchor(), Affinity::Downstream)
        {
            let both = anchor.union(&caret);
            if both.size.width <= viewport.size.width {
                visible = both;
            }
        }
        if visible.origin.x >= viewport.origin.x
            && visible.origin.x + visible.size.width <= viewport.origin.x + viewport.size.width
        {
            return;
        }
        let target = node_box(&tree, &geo, state, cell.pos)
            .filter(|cell| cell.size.width <= viewport.size.width)
            .unwrap_or(visible);
        let left = target.origin.x - viewport.origin.x;
        let right = left + target.size.width - viewport.size.width;
        let delta = if left < px(0.) {
            left
        } else if right > px(0.) {
            right
        } else {
            return;
        };
        handle.scroll_to(Point::new((*offset + delta).max(px(0.)), px(0.)), false);
    }

    /// Schedules a post-layout scroll inside the current commit's merged
    /// `after_answer` round, after this round's `on_layout` and `on_text_layout`
    /// events have been delivered.
    ///
    /// `fresh_request` advances `epoch` so a newer scroll request waits for its
    /// own commit boundary; retries for the same request coalesce when an
    /// `after_answer` callback is already queued for the current epoch.
    pub(crate) fn schedule_scroll(&self, fresh_request: bool) {
        let mut wait = self.scroll_wait.get();
        let target = if fresh_request {
            wait.epoch = wait.epoch.wrapping_add(1).max(1);
            wait.epoch
        } else {
            if wait.queued_epoch == wait.epoch {
                return;
            }
            wait.epoch
        };
        wait.queued_epoch = target;
        self.scroll_wait.set(wait);
        let rv = self.clone();
        self.scroll_owner.run(|| {
            after_answer(move || {
                let mut wait = rv.scroll_wait.get();
                if wait.queued_epoch == target {
                    wait.queued_epoch = 0;
                    rv.scroll_wait.set(wait);
                }
                if wait.epoch == target && wait.pending {
                    rv.scroll_into_view(false);
                }
            });
        });
    }

    /// Marks an editable node-view slot origin measurement as in flight until
    /// the returned guard drops (on measurement completion or unmount).
    pub(super) fn begin_slot_measure(&self) -> SlotMeasure {
        let mut wait = self.scroll_wait.get();
        wait.measuring_slots = wait.measuring_slots.saturating_add(1);
        self.scroll_wait.set(wait);
        SlotMeasure(self.clone())
    }

    fn clear_scroll_pending(&self) {
        let mut wait = self.scroll_wait.get();
        wait.pending = false;
        self.scroll_wait.set(wait);
    }

    fn scroll_target_rect(&self, state: &EditorState) -> Option<Bounds<Points>> {
        use crate::rich_editor::state::SelectionKind;
        let sel = state.selection();
        match sel.kind() {
            SelectionKind::Node(_) => self.node_selection_box(),
            SelectionKind::Text(_) => self.caret_rect(),
            SelectionKind::All(_) => self.block_edge_rect(sel.head()),
            SelectionKind::Custom(_) => {
                if let Some(cells) = sel.as_custom::<CellSelection>() {
                    self.node_box(cells.head_cell().pos)
                } else {
                    self.caret_rect()
                        .or_else(|| self.block_edge_rect(sel.head()))
                }
            }
        }
    }

    /// Scrolls the head into view, once it is laid out: a selected node
    /// whole, as ProseMirror scrolls its DOM node, else the caret.
    fn scroll_into_view(&self, allow_measuring: bool) {
        let state = self.st.borrow().clone();
        if state
            .plugins()
            .iter()
            .any(|p| p.handle_scroll_to_selection(&state))
        {
            self.clear_scroll_pending();
            return;
        }
        let height = self.viewport.get_untracked().height;
        if height <= px(0.0) {
            return;
        }
        if let Some((y, h)) = super::render::unmounted_block_span(self, state.selection().head()) {
            let top = self.scroll_y.get_untracked();
            let target = if y < top {
                Some(y.max(px(0.0)))
            } else if y + h > top + height {
                Some((y + h - height).max(px(0.0)))
            } else {
                None
            };
            let mut wait = self.scroll_wait.get();
            if let Some(target) = target
                && (target - top).0.abs() > 0.5
                && wait.unmounted_jumps < 2
            {
                wait.unmounted_jumps += 1;
                self.scroll_wait.set(wait);
                self.scroll.scroll_to(Point::new(px(0.0), target), false);
            } else {
                self.clear_scroll_pending();
            }
            return;
        }
        if !allow_measuring && self.scroll_wait.get().measuring_slots > 0 {
            let mut wait = self.scroll_wait.get();
            if wait.measure_fallback_epoch != wait.epoch {
                let target = wait.epoch;
                wait.measure_fallback_epoch = target;
                self.scroll_wait.set(wait);
                let rv = self.clone();
                self.scroll_owner.run(|| {
                    spawn(async move {
                        next_frame().await;
                        let wait = rv.scroll_wait.get();
                        if wait.epoch == target && wait.pending {
                            rv.scroll_into_view(true);
                        }
                    });
                });
            }
            return;
        }
        let Some(caret) = self.scroll_target_rect(&state) else {
            self.clear_scroll_pending();
            return;
        };
        self.clear_scroll_pending();
        self.scroll_selected_cell(&state, caret);
        let top = self.scroll_y.get_untracked();
        let y = if caret.origin.y < top {
            caret.origin.y
        } else if caret.origin.y + caret.size.height > top + height {
            caret.origin.y + caret.size.height - height
        } else {
            return;
        };
        self.scroll
            .scroll_to(Point::new(px(0.0), y.max(px(0.0))), false);
    }
}

/// Gives the blocks of `doc` their ids ([`Rv::sync_tree`]): walks only the
/// top-level blocks between the unchanged ones at its start and end, and
/// moves those after them by the size the edit added; the whole document
/// when that cannot be done (the first document, a table in the change).
fn sync_blocks(tree: &mut Tree, geo: &mut Geometry, views: &NodeViews, doc: &Node) {
    if !sync_changed_blocks(tree, geo, views, doc) {
        sync_all_blocks(tree, geo, views, doc);
    }
}

/// [`sync_blocks`] over the whole document.
fn sync_all_blocks(tree: &mut Tree, geo: &mut Geometry, views: &NodeViews, doc: &Node) {
    let prev_blocks = tree.positions.len();
    let prev_texts = geo.texts.len();
    tree.positions.clear();
    tree.shifts.clear();
    geo.shifts.clear();
    tree.by_pos.clear();
    tree.tables.clear();
    tree.table_holders.clear();
    tree.path.clear();
    tree.path.push(DOC);
    geo.text_order.clear();
    let mut alive = FxHashSet::with_capacity_and_hasher(prev_blocks, Default::default());
    let mut texts = FxHashMap::with_capacity_and_hasher(prev_texts, Default::default());
    let mut atoms = FxHashMap::default();
    walk(
        tree,
        views,
        DOC,
        DOC,
        doc,
        0,
        &mut alive,
        &mut texts,
        &mut geo.text_order,
        &mut atoms,
    );
    tree.path.clear();
    tree.children
        .retain(|id, _| *id == DOC || alive.contains(id));
    geo.frames
        .retain(|id, _| alive.contains(&(id & !(1 << 62))));
    geo.texts.retain(|id, _| texts.contains_key(id));
    for (id, start) in texts {
        let g = geo.texts.entry(id).or_default();
        g.start = start;
        g.epoch = 0;
    }
    geo.atoms = atoms.into_iter().map(|(id, pos)| (id, (pos, 0))).collect();
    tree.doc_size = doc.content().size();
}

/// [`sync_blocks`] over the changed top-level blocks; false when it cannot
/// be done that way.
fn sync_changed_blocks(tree: &mut Tree, geo: &mut Geometry, views: &NodeViews, doc: &Node) -> bool {
    let Some(old) = tree.children.get(&DOC) else {
        return false;
    };
    let content = doc.content();
    let (old_len, new_len) = (old.len(), content.child_count());
    let mut head = 0;
    while head < old_len.min(new_len) && old[head].node.ptr_eq(content.child(head)) {
        head += 1;
    }
    let mut tail = 0;
    while tail < (old_len - head).min(new_len - head)
        && old[old_len - 1 - tail]
            .node
            .ptr_eq(content.child(new_len - 1 - tail))
    {
        tail += 1;
    }
    let (old_end, new_end) = (old_len - tail, new_len - tail);
    // Where the changed blocks start (the same before and after), and where
    // the unchanged ones after them start, before and after: the edit added
    // what the document grew by.
    let delta = content.size() as isize - tree.doc_size as isize;
    let block_end = |item: &BlockItem| tree.pos(item.id).map(|pos| pos + item.node.node_size());
    let mid_start = match head {
        0 => Some(0),
        _ => block_end(&old[head - 1]),
    };
    let old_tail_start = match old.get(old_end) {
        Some(item) => tree.pos(item.id),
        None => Some(usize::MAX),
    };
    let (Some(mid_start), Some(old_tail_start)) = (mid_start, old_tail_start) else {
        return false;
    };
    let mut new = Vec::with_capacity(new_end - head);
    let mut pos = mid_start;
    for i in head..new_end {
        let child = content.child(i);
        new.push((child.clone(), pos));
        pos += child.node_size();
    }
    // The blocks the change had, however deep.
    let mut old_mid = Vec::new();
    for item in &old[head..old_end] {
        subtree_ids(tree, item.id, &mut old_mid);
    }
    // Tables are kept whole-document lists: a change with one walks all.
    if old_mid
        .iter()
        .any(|id| tree.tables.iter().any(|(t, _)| t == id))
        || new.iter().any(|(n, _)| holds_table(n))
    {
        return false;
    }
    // The blocks after the change, however deep: the end of the list by
    // position. The walk adds the change's between those before and them.
    let first_moved = tree
        .by_pos
        .partition_point(|&(pos, _)| pos < old_tail_start);
    let mut moved = tree.by_pos.split_off(first_moved);
    // Recorded before the walk, so the positions it writes are past it.
    if delta != 0 && !moved.is_empty() {
        tree.shifts.push(old_tail_start, delta);
        geo.shifts.push(old_tail_start, delta);
    }
    let first_mid = tree.by_pos.partition_point(|&(pos, _)| pos < mid_start);
    tree.by_pos.truncate(first_mid);

    let mut items = tree.children.remove(&DOC).unwrap_or_default();
    let mut alive = FxHashSet::default();
    let mut texts = FxHashMap::default();
    let mut text_order = Vec::new();
    let mut atoms = FxHashMap::default();
    tree.path.clear();
    tree.path.push(DOC);
    let mid = walk_items(
        tree,
        views,
        DOC,
        &items[head..old_end],
        &new,
        &mut alive,
        &mut texts,
        &mut text_order,
        &mut atoms,
    );
    tree.path.clear();
    items.splice(head..old_end, mid);
    tree.children.insert(DOC, items);

    for id in old_mid {
        if alive.contains(&id) {
            continue;
        }
        tree.children.remove(&id);
        tree.positions.remove(&id);
        geo.frames.remove(&id);
        geo.frames.remove(&slot_id(id));
        geo.texts.remove(&id);
        geo.atoms.remove(&id);
    }
    let shift = |pos: &mut usize| *pos = pos.wrapping_add_signed(delta);
    // The blocks after the change keep their recorded positions: the shift
    // applies when one is read (the change's own, written after it, skip it).
    if delta != 0 {
        for (pos, _) in &mut moved {
            shift(pos);
        }
    }
    tree.by_pos.append(&mut moved);
    let epoch = geo.shifts.epoch();
    for (id, start) in texts {
        let g = geo.texts.entry(id).or_default();
        g.start = start;
        g.epoch = epoch;
    }
    geo.atoms
        .extend(atoms.into_iter().map(|(id, pos)| (id, (pos, epoch))));
    // The textblocks in order: those before the change, the change's, those
    // after it moved.
    let order = &mut geo.text_order;
    let before = order.partition_point(|&(start, _)| start <= mid_start);
    let after = order.partition_point(|&(start, _)| start <= old_tail_start);
    let mut rest = order.split_off(after);
    order.truncate(before);
    order.extend(text_order);
    for entry in &mut rest {
        shift(&mut entry.0);
    }
    order.append(&mut rest);
    tree.doc_size = content.size();
    // Reads pay for each pending shift: past a few, apply them all.
    if tree.shifts.len() >= MAX_SHIFTS {
        tree.flush_shifts();
        geo.flush_shifts();
    }
    true
}

/// How many shifts [`sync_changed_blocks`] leaves pending before applying
/// them to every position: each costs every later read a comparison, the
/// flush costs one pass over the blocks.
const MAX_SHIFTS: usize = 32;

/// Block `id` and the blocks in it, however deep.
fn subtree_ids(tree: &Tree, id: u64, out: &mut Vec<u64>) {
    out.push(id);
    if let Some(children) = tree.children.get(&id) {
        for child in children {
            subtree_ids(tree, child.id, out);
        }
    }
}

/// Whether `node` is or holds a table.
fn holds_table(node: &Node) -> bool {
    is_table(node) || (!node.is_textblock() && node.content().iter().any(holds_table))
}

/// The walk of [`Rv::sync_tree`] over `node`'s children (content starting
/// at `start`), rendered in box `parent`.
#[allow(clippy::too_many_arguments, reason = "the walk's accumulators")]
fn walk(
    tree: &mut Tree,
    views: &NodeViews,
    id: u64,
    parent: u64,
    node: &Node,
    start: usize,
    alive: &mut FxHashSet<u64>,
    texts: &mut FxHashMap<u64, usize>,
    text_order: &mut Vec<(usize, u64)>,
    atoms: &mut FxHashMap<u64, usize>,
) {
    let old = tree.children.remove(&id).unwrap_or_default();
    let children = child_blocks(node, start);
    let items = walk_items(
        tree, views, parent, &old, &children, alive, texts, text_order, atoms,
    );
    tree.children.insert(id, items);
}

/// The blocks among `node`'s children (content starting at `start`), with
/// their positions.
fn child_blocks(node: &Node, start: usize) -> Vec<(Node, usize)> {
    // A table's children are its cells, row after row: rows have no view,
    // the table is the grid its cells are placed in.
    if is_table(node) {
        let mut cells = Vec::new();
        let mut row_pos = start;
        for row in node.content().iter() {
            let mut cell_pos = row_pos + 1;
            for cell in row.content().iter() {
                cells.push((cell.clone(), cell_pos));
                cell_pos += cell.node_size();
            }
            row_pos += row.node_size();
        }
        cells
    } else {
        let mut pos = start;
        node.content()
            .iter()
            .map(|child| {
                let at = pos;
                pos += child.node_size();
                (child.clone(), at)
            })
            .collect()
    }
}

/// The blocks `children` are, in box `parent`, reusing the ids of `old`
/// (the blocks they were).
#[allow(clippy::too_many_arguments, reason = "the walk's accumulators")]
fn walk_items(
    tree: &mut Tree,
    views: &NodeViews,
    parent: u64,
    old: &[BlockItem],
    children: &[(Node, usize)],
    alive: &mut FxHashSet<u64>,
    texts: &mut FxHashMap<u64, usize>,
    text_order: &mut Vec<(usize, u64)>,
    atoms: &mut FxHashMap<u64, usize>,
) -> Vec<BlockItem> {
    let mut used = vec![false; old.len()];
    let mut by_ptr: Option<rustc_hash::FxHashMap<usize, VecDeque<usize>>> = None;
    let mut items = Vec::with_capacity(children.len());
    for (index, (child, pos)) in children.iter().enumerate() {
        let (child, pos) = (child, *pos);
        tree.walked += 1;
        // The same node first (at the same index in O(1), else indexed by
        // pointer), then the node at its index with its type.
        let same_ptr = if old
            .get(index)
            .is_some_and(|b| !used[index] && b.node.ptr_eq(child))
        {
            Some(index)
        } else {
            let map = by_ptr.get_or_insert_with(|| {
                let mut m: rustc_hash::FxHashMap<usize, VecDeque<usize>> =
                    rustc_hash::FxHashMap::default();
                for (i, b) in old.iter().enumerate() {
                    if !used[i] {
                        m.entry(b.node.as_ptr()).or_default().push_back(i);
                    }
                }
                m
            });
            map.get_mut(&child.as_ptr()).and_then(|q| {
                while let Some(i) = q.pop_front() {
                    if !used[i] {
                        return Some(i);
                    }
                }
                None
            })
        };
        let matched = same_ptr.or_else(|| {
            old.get(index)
                .filter(|b| !used[index] && b.node.ty() == child.ty())
                .map(|_| index)
        });
        let child_id = match matched {
            Some(i) => {
                used[i] = true;
                old[i].id
            }
            None => {
                tree.next += 1;
                tree.next
            }
        };
        alive.insert(child_id);
        let epoch = tree.shifts.epoch();
        tree.positions.insert(child_id, (pos, epoch));
        tree.by_pos.push((pos, child_id));
        items.push(BlockItem {
            id: child_id,
            node: child.clone(),
            parent,
        });
        let view = views.get(child.ty().name());
        if is_table(child) && view.is_none() {
            tree.tables.push((child_id, child.clone()));
            let Tree {
                path,
                table_holders,
                ..
            } = &mut *tree;
            for holder in path.iter() {
                table_holders.entry(*holder).or_default().push(child_id);
            }
        }
        let atom = match view {
            Some(v) => !v.editable_content_slot(),
            None => child.is_leaf() || child.is_atom() && !child.is_textblock(),
        };
        if atom {
            atoms.insert(child_id, pos);
        } else if child.is_textblock() {
            texts.insert(child_id, pos + 1);
            text_order.push((pos + 1, child_id));
        } else {
            let box_id = if view.is_some() {
                slot_id(child_id)
            } else {
                child_id
            };
            let depth = tree.path.len();
            tree.path.push(child_id);
            if box_id != child_id {
                tree.path.push(box_id);
            }
            walk(
                tree,
                views,
                child_id,
                box_id,
                child,
                pos + 1,
                alive,
                texts,
                text_order,
                atoms,
            );
            tree.path.truncate(depth);
        }
    }
    items
}

/// The session of a view without one: from the `schema`, `content` and
/// `plugins` props.
fn own_session(props: &RichEditorProps) -> EditorSession {
    let schema = props
        .schema
        .get_untracked()
        .and_then(|json| match SchemaSpec::from_json(&json) {
            Ok(schema) => Some(schema),
            Err(e) => {
                log::warn!("RichEditor: the schema cannot be read ({e}); the starter's is used");
                None
            }
        })
        .unwrap_or_else(starter::schema);
    let names: Vec<String> = props
        .plugins
        .get_untracked()
        .map(|list| list.iter().map(|s| s.to_string()).collect())
        .unwrap_or_else(|| vec!["starter".into()]);
    let starter_on = names.iter().any(|n| n == "starter");
    let mut plugins: Vec<Plugin> = Vec::new();
    for name in &names {
        match name.as_str() {
            "starter" => plugins.extend(starter::plugins(&schema)),
            "history" if !starter_on => plugins.push(history(HistoryOptions::default())),
            "baseKeymap" if !starter_on => {
                plugins.push(crate::rich_editor::extensions::keymap(base_keymap()))
            }
            "markdown" => plugins.extend(crate::rich_editor::extensions::markdown::markdown(
                Default::default(),
            )),
            "history" | "baseKeymap" => {}
            other => log::warn!("RichEditor: no built-in plugins named {other:?}"),
        }
    }
    let mut config = EditorStateConfig::new(schema.clone()).plugins(plugins.clone());
    if let Some(json) = props.content.get_untracked() {
        match schema.node_from_json(&json) {
            Ok(doc) => config = config.doc(doc),
            Err(e) => log::warn!("RichEditor: the content cannot be read: {e}"),
        }
    }
    let state = EditorState::create(config).unwrap_or_else(|e| {
        log::warn!("RichEditor: the state cannot be made ({e}); an empty one is used");
        EditorState::create(EditorStateConfig::new(schema))
            .expect("an empty state of a valid schema")
    });
    EditorSession::new(state, NodeViews::new())
}

/// The base keymap of the platform the view runs on.
fn base_keymap_for(mac: bool) -> Vec<(String, crate::rich_editor::commands::BoxCommand)> {
    if mac {
        crate::rich_editor::commands::mac_base_keymap()
    } else {
        crate::rich_editor::commands::pc_base_keymap()
    }
}

/// Whether a mark leaves at the end of its textblock with ArrowRight
/// (Tiptap's `exitable`).
pub(crate) fn mark_exitable(mark: &Mark) -> bool {
    mark.ty().spec().exitable
}

/// The transaction inserting the default textblock at a gap cursor (the
/// types the parent's content needs around text there), with the caret in
/// it.
pub(crate) fn fill_gap(state: &EditorState) -> Option<Transaction> {
    let from = state.selection().resolved_from().clone();
    let wrapping = from
        .parent()
        .content_match_at(from.index(from.depth))?
        .find_wrapping(&state.schema().text_type())?;
    let mut fragment = Fragment::empty();
    for ty in wrapping.iter().rev() {
        fragment = Fragment::from(ty.create_and_fill(None, fragment, Vec::new())?);
    }
    let mut tr = state.tr();
    tr.replace(from.pos, from.pos, Slice::new(fragment, 0, 0))
        .ok()?;
    let inside = tr.doc().resolve(from.pos + 1).ok()?;
    tr.set_selection(Selection::near(&inside, 1));
    Some(tr)
}

/// prosemirror-view's drop of `slice` at `insert`: the selection deleted
/// first when `moved`, the slice inserted where `insert` maps to (a single
/// closed node as that node), then selected; `None` when nothing changes.
/// `node` as it goes at `pos` in `doc`: as it is where it fits, else in
/// a copy of `home` (the parent it left) when that fits, else in the
/// schema's first wrapping; none where nothing does.
fn wrapped(doc: &Node, pos: usize, node: Node, home: Option<&Node>) -> Option<Node> {
    let rp = doc.resolve(pos).ok()?;
    let (parent, index) = (rp.parent(), rp.index(rp.depth));
    if parent.can_replace_with(index, index, node.ty(), None) {
        return Some(node);
    }
    if let Some(home) = home
        && home.ty().content_match().match_type(node.ty()).is_some()
        && parent.can_replace_with(index, index, home.ty(), None)
    {
        return home
            .ty()
            .create(Some(home.attrs().clone()), Fragment::from(node), vec![])
            .ok();
    }
    let wrappers = parent.content_match_at(index)?.find_wrapping(node.ty())?;
    wrappers.iter().rev().try_fold(node, |inner, ty| {
        ty.create(None, Fragment::from(inner), vec![]).ok()
    })
}

pub(crate) fn drop_transaction(
    state: &EditorState,
    slice: &Slice,
    insert: usize,
    moved: bool,
    source: Option<(usize, usize)>,
) -> Option<Transaction> {
    let mut tr = state.tr();
    // The parent the moved block leaves, which wraps it again where the
    // drop's place takes it only wrapped (an item dropped out of its list).
    let home = source
        .and_then(|(from, _)| state.doc().resolve(from).ok())
        .filter(|rp| rp.depth > 0)
        .map(|rp| rp.parent().clone());
    match (moved, source) {
        (true, Some((from, to))) => {
            // A parent left empty goes with its last child (a list whose
            // only item moves away).
            let (mut from, mut to) = (from, to);
            while let Ok(rp) = state.doc().resolve(from) {
                if rp.depth == 0 || rp.start(rp.depth) != from || rp.end(rp.depth) != to {
                    break;
                }
                (from, to) = (rp.before(rp.depth), rp.after(rp.depth));
            }
            tr.delete(from, to).ok()?;
        }
        (true, None) => {
            tr.delete_selection();
        }
        (false, _) => {}
    }
    let pos = tr.mapping.map(insert, 1);
    let single = (slice.open_start == 0 && slice.open_end == 0 && slice.content.child_count() == 1)
        .then(|| slice.content.first_child().cloned())
        .flatten();
    let single = single.and_then(|node| wrapped(tr.doc(), pos, node, home.as_ref()));
    let before = tr.doc().clone();
    match &single {
        Some(node) => {
            tr.replace_range_with(pos, pos, node.clone()).ok()?;
        }
        None => {
            tr.replace_range(pos, pos, slice.clone()).ok()?;
        }
    }
    if *tr.doc() == before {
        return None;
    }
    let at = tr.doc().resolve(pos).ok()?;
    let selection = match &single {
        Some(node)
            if NodeSelection::is_selectable(node)
                && at.node_after().is_some_and(|n| n.same_markup(node)) =>
        {
            NodeSelection::new(at).into()
        }
        _ => {
            let mut end = tr.mapping.map(insert, 1);
            if let Some(last) = tr.mapping.maps.last() {
                last.for_each(|_, _, _, new_to| end = new_to);
            }
            let end = tr.doc().resolve(end).ok()?;
            TextSelection::between(&at, &end, None)
        }
    };
    tr.set_selection(selection);
    tr.set_origin(TransactionOrigin::Drop);
    tr.set_meta("uiEvent", Value::from("drop"));
    tr.scroll_into_view();
    Some(tr)
}

/// The node selection of the inline atom right beside a caret toward
/// `dir`, when its type can be selected and `shown` says its selection
/// shows (prosemirror-view's `selectHorizontally`). Atoms whose spec turns
/// `selectable` off (a mention, a hard break) are left to the caret, which
/// steps over them.
fn inline_node_beside(
    doc: &Node,
    sel: &Selection,
    dir: i32,
    shown: impl Fn(&Node) -> bool,
) -> Option<Selection> {
    if !sel.empty() || sel.as_text().is_none() {
        return None;
    }
    let head = sel.resolved_head();
    // An atom is a child of the textblock, so it is beside the caret only
    // between children; inside a text, `node_after` and `node_before`
    // would cut a copy of it on every press.
    if head.text_offset() != 0 || !head.parent().inline_content() {
        return None;
    }
    let node = if dir > 0 {
        head.node_after()
    } else {
        head.node_before()
    }?;
    if node.is_text() || !node.is_atom() || !NodeSelection::is_selectable(&node) || !shown(&node) {
        return None;
    }
    let from = if dir > 0 {
        head.pos
    } else {
        head.pos - node.node_size()
    };
    Some(NodeSelection::create(doc, from))
}

/// A textblock's content as text: its texts, and U+FFFC for each inline
/// leaf, so offsets are the content's.
pub(crate) fn inline_text(block: &Node) -> String {
    let mut out = String::new();
    for child in block.content().iter() {
        match child.text() {
            Some(t) => out.push_str(t),
            None => {
                for _ in 0..child.node_size() {
                    out.push('\u{FFFC}');
                }
            }
        }
    }
    out
}

/// The grapheme boundaries of `text` as UTF-16 offsets.
fn boundaries(text: &str) -> Vec<usize> {
    let mut out = vec![0];
    let mut at = 0;
    for g in text.graphemes(true) {
        at += g.encode_utf16().count();
        out.push(at);
    }
    out
}

fn next_boundary(text: &str, off: usize) -> Option<usize> {
    boundaries(text).into_iter().find(|b| *b > off)
}

fn prev_boundary(text: &str, off: usize) -> Option<usize> {
    boundaries(text).into_iter().rev().find(|b| *b < off)
}

/// The words of `text` (UTF-16 ranges).
fn word_bounds(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut at = 0;
    for w in text.split_word_bounds() {
        let len = w.encode_utf16().count();
        if w.chars().any(|c| c.is_alphanumeric()) {
            out.push((at, at + len));
        }
        at += len;
    }
    out
}

/// The word at `pos` (document positions), for a double press.
pub(crate) fn word_at(doc: &Node, pos: usize) -> Option<(usize, usize)> {
    let p = doc.resolve(pos).ok()?;
    if !p.parent().inline_content() {
        return None;
    }
    let start = p.start(p.depth);
    let text = inline_text(p.parent());
    let off = pos - start;
    let mut at = 0;
    for w in text.split_word_bounds() {
        let len = w.encode_utf16().count();
        if off >= at && off < at + len
            || (off == at + len && at + len == text.encode_utf16().count())
        {
            return Some((start + at, start + at + len));
        }
        at += len;
    }
    Some((pos, pos))
}

/// The insertions a change of the sink's text makes: an input method's
/// commit as one, else each character on its own, as it was typed. A
/// platform may coalesce a frame's keys (or a test's typed string) into one
/// change; input rules must still see each character.
fn typed_pieces(text: &str, composed: bool) -> Vec<&str> {
    if composed {
        return vec![text];
    }
    text.char_indices()
        .map(|(i, c)| &text[i..i + c.len_utf8()])
        .collect()
}

/// `selection` widened to the whole sibling blocks it spans, when it spans
/// more than one parent.
fn blocks_selection(doc: &Node, selection: &Selection) -> Option<Selection> {
    let (a, h) = (
        doc.resolve(selection.anchor()).ok()?,
        doc.resolve(selection.head()).ok()?,
    );
    if a.same_parent(&h) {
        return None;
    }
    let range = a.block_range(&h, None)?;
    let (start, end) = (
        doc.resolve(range.start()).ok()?,
        doc.resolve(range.end()).ok()?,
    );
    let (anchor, head) = if h.pos >= a.pos {
        (start, end)
    } else {
        (end, start)
    };
    Some(TextSelection::between(&anchor, &head, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesced_typing_goes_in_character_by_character() {
        assert_eq!(typed_pieces("a**b", false), ["a", "*", "*", "b"]);
        assert_eq!(typed_pieces("中文", false), ["中", "文"]);
        assert_eq!(typed_pieces("中文", true), ["中文"]);
        assert!(typed_pieces("", false).is_empty());
    }

    #[test]
    fn graphemes_step_whole() {
        let text = "ae\u{301}👍🏽b";
        let b = boundaries(text);
        assert_eq!(b, [0, 1, 3, 7, 8]);
        assert_eq!(next_boundary(text, 1), Some(3));
        assert_eq!(prev_boundary(text, 7), Some(3));
    }

    fn state_of(json: serde_json::Value) -> EditorState {
        let schema = starter::schema();
        let doc = schema.node_from_json(&json).unwrap();
        EditorState::create(EditorStateConfig::new(schema).doc(doc)).unwrap()
    }

    fn para(t: &str) -> serde_json::Value {
        serde_json::json!({"type": "paragraph", "content": [{"type": "text", "text": t}]})
    }

    #[test]
    fn a_drop_moves_the_selection_and_selects_it() {
        let state =
            state_of(serde_json::json!({"type": "doc", "content": [para("abcd"), para("xy")]}));
        // Select "bc" (2..4) and drop it after "x" (8).
        let mut tr = state.tr();
        tr.set_selection(TextSelection::create(state.doc(), 2, Some(4)));
        let state = state.apply(tr).unwrap();
        let slice = state.selection().content();
        let tr = drop_transaction(&state, &slice, 8, true, None).unwrap();
        assert_eq!(
            tr.doc()
                .text_between(0, tr.doc().content().size(), Some("|"), None),
            "ad|xbcy"
        );
        assert_eq!((tr.selection().from(), tr.selection().to()), (6, 8));
        assert_eq!(tr.get_meta("uiEvent"), Some(&Value::from("drop")));
        // A copy keeps the source.
        let tr = drop_transaction(&state, &slice, 8, false, None).unwrap();
        assert_eq!(
            tr.doc()
                .text_between(0, tr.doc().content().size(), Some("|"), None),
            "abcd|xbcy"
        );
    }

    #[test]
    fn a_mod_drag_across_blocks_selects_them_whole() {
        let state = state_of(serde_json::json!({
            "type": "doc",
            "content": [para("one"), para("two"), para("three")],
        }));
        let doc = state.doc();
        // From inside "one" to inside "two": both blocks whole.
        let picked = blocks_selection(doc, &TextSelection::create(doc, 2, Some(7))).unwrap();
        assert_eq!((picked.from(), picked.to()), (1, 9));
        // Backwards keeps its direction.
        let back = blocks_selection(doc, &TextSelection::create(doc, 12, Some(2))).unwrap();
        assert_eq!((back.anchor(), back.head()), (16, 1));
        // Inside one block, nothing changes.
        assert!(blocks_selection(doc, &TextSelection::create(doc, 1, Some(3))).is_none());
    }

    #[test]
    fn filling_a_gap_inserts_the_default_textblock() {
        let state =
            state_of(serde_json::json!({"type": "doc", "content": [{"type": "horizontalRule"}]}));
        let mut tr = state.tr();
        tr.set_selection(GapCursor::create(state.doc().resolve(1).unwrap()));
        let state = state.apply(tr).unwrap();
        let tr = fill_gap(&state).unwrap();
        assert_eq!(tr.doc().child_count(), 2);
        assert!(tr.doc().child(1).is_textblock());
        assert_eq!(tr.selection().head(), 2);
    }

    #[test]
    fn words_skip_punctuation() {
        assert_eq!(word_bounds("hi, you"), [(0, 2), (4, 7)]);
    }

    #[test]
    fn a_tables_cells_are_its_children() {
        use crate::rich_editor::tables::test_util::{cell_pos, doc, grid, p};
        let d = doc(vec![p("x"), grid(&[&["a", "b"], &["c", "d"]])]);
        let mut tree = Tree::default();
        let (mut alive, mut texts, mut text_order, mut atoms) = (
            FxHashSet::default(),
            FxHashMap::default(),
            Vec::new(),
            FxHashMap::default(),
        );
        let views = NodeViews::default();
        walk(
            &mut tree,
            &views,
            DOC,
            DOC,
            &d,
            0,
            &mut alive,
            &mut texts,
            &mut text_order,
            &mut atoms,
        );
        let table = tree.children[&DOC][1].clone();
        let cells = &tree.children[&table.id];
        // Rows have no blocks: the cells, row after row, at their positions.
        assert_eq!(
            cells
                .iter()
                .filter_map(|c| tree.pos(c.id))
                .collect::<Vec<_>>(),
            ["a", "b", "c", "d"].map(|t| cell_pos(&d, t))
        );
        assert!(cells.iter().all(|c| c.parent == table.id));
        // Each cell's paragraph is a textblock of the cell.
        let first = &tree.children[&cells[0].id][0];
        assert_eq!(texts[&first.id], cell_pos(&d, "a") + 2);
    }

    /// The tree and geometry [`sync_blocks`] gives, comparable.
    fn synced_state(tree: &Tree, geo: &Geometry) -> impl PartialEq + std::fmt::Debug {
        let mut positions: Vec<_> = tree
            .positions
            .keys()
            .map(|id| (*id, tree.pos(*id).unwrap()))
            .collect();
        positions.sort_unstable();
        let by_pos = tree.by_pos.clone();
        let mut children: Vec<(u64, Vec<(u64, u64)>)> = tree
            .children
            .iter()
            .map(|(id, items)| (*id, items.iter().map(|b| (b.id, b.parent)).collect()))
            .collect();
        children.sort_unstable();
        let mut texts: Vec<_> = geo
            .texts
            .iter()
            .map(|(id, g)| (*id, geo.start(g)))
            .collect();
        texts.sort_unstable();
        let mut atoms: Vec<_> = geo
            .atoms
            .keys()
            .map(|id| (*id, geo.atom(*id).unwrap()))
            .collect();
        atoms.sort_unstable();
        let tables: Vec<u64> = tree.tables.iter().map(|(id, _)| *id).collect();
        (
            positions,
            by_pos,
            children,
            texts,
            geo.text_order.clone(),
            atoms,
            tables,
        )
    }

    #[test]
    fn an_edit_walks_the_blocks_it_changed() {
        use crate::rich_editor::tables::test_util::{doc, grid, p, schema};
        let s = schema();
        let quote = |text: &str| {
            s.node(
                "blockquote",
                None,
                Fragment::from(vec![p(text), p("more")]),
                vec![],
            )
            .unwrap()
        };
        let views = NodeViews::default();
        for n in [250, 1000, 4000] {
            let blocks: Vec<Node> = (0..n)
                .map(|i| {
                    if i % 7 == 3 {
                        quote(&format!("quote {i}"))
                    } else {
                        p(&format!("paragraph {i}"))
                    }
                })
                .collect();
            let (mut tree, mut geo) = (Tree::default(), Geometry::default());
            sync_blocks(&mut tree, &mut geo, &views, &doc(blocks.clone()));
            assert!(tree.walked > n);

            // Typing in a paragraph, in a quote, splitting one, deleting one,
            // and a table: each edit walks its blocks alone (the table, the
            // whole document), and leaves what a new walk gives.
            let mut edits: Vec<Vec<Node>> = Vec::new();
            let mut typed = blocks.clone();
            typed[10] = p("paragraph 10!");
            edits.push(typed.clone());
            typed[3] = quote("quote 3!");
            edits.push(typed.clone());
            typed.splice(20..21, [p("para"), p("graph 20")]);
            edits.push(typed.clone());
            typed.remove(n / 2);
            edits.push(typed.clone());
            typed[n - 10] = p("near the end");
            edits.push(typed.clone());
            typed.insert(5, grid(&[&["a", "b"]]));
            edits.push(typed.clone());
            typed[40] = p("after a table");
            edits.push(typed.clone());
            for (step, blocks) in edits.into_iter().enumerate() {
                let d = doc(blocks);
                tree.walked = 0;
                sync_blocks(&mut tree, &mut geo, &views, &d);
                let walked = tree.walked;
                if step != 5 {
                    assert!(walked <= 3, "{n} blocks, edit {step}: walked {walked}");
                }
                let (mut fresh, mut fresh_geo) = (Tree::default(), Geometry::default());
                // The same ids: a walk from the tree before reuses them.
                fresh.children = tree.children.clone();
                fresh.next = tree.next;
                sync_all_blocks(&mut fresh, &mut fresh_geo, &views, &d);
                assert_eq!(
                    synced_state(&tree, &geo),
                    synced_state(&fresh, &fresh_geo),
                    "{n} blocks, edit {step}"
                );
            }
        }
    }

    #[test]
    fn the_boxes_around_a_table_hold_it() {
        use crate::rich_editor::{
            model::Fragment,
            tables::test_util::{doc, grid, p, schema, table, tr},
        };
        let s = schema();
        let cell = s
            .node(
                "tableCell",
                None,
                Fragment::from(vec![grid(&[&["inner"]])]),
                vec![],
            )
            .unwrap();
        let quote = s
            .node(
                "blockquote",
                None,
                Fragment::from(vec![table(vec![tr(vec![cell])])]),
                vec![],
            )
            .unwrap();
        let d = doc(vec![p("x"), grid(&[&["top"]]), quote]);
        let mut tree = Tree::default();
        let (mut alive, mut texts, mut text_order, mut atoms) = (
            FxHashSet::default(),
            FxHashMap::default(),
            Vec::new(),
            FxHashMap::default(),
        );
        // As `sync_tree` starts it: in the document's box.
        tree.path.push(DOC);
        walk(
            &mut tree,
            &NodeViews::default(),
            DOC,
            DOC,
            &d,
            0,
            &mut alive,
            &mut texts,
            &mut text_order,
            &mut atoms,
        );
        let ids: Vec<u64> = tree.tables.iter().map(|(id, _)| *id).collect();
        let [top, outer, inner] = ids[..] else {
            panic!("three tables: {ids:?}")
        };
        let quote = tree.children[&DOC][2].id;
        let cell = tree.children[&outer][0].id;
        // A box's move moves the tables in it, however deep, and nothing
        // else: a table holds only the tables in its cells.
        assert_eq!(tree.table_holders[&DOC], [top, outer, inner]);
        assert_eq!(tree.table_holders[&quote], [outer, inner]);
        assert_eq!(tree.table_holders[&outer], [inner]);
        assert_eq!(tree.table_holders[&cell], [inner]);
        assert!(!tree.table_holders.contains_key(&top));
        assert!(!tree.table_holders.contains_key(&inner));
        assert_eq!(tree.table_holders.len(), 4);
    }
}

/// A wake-up that any thread or call may signal and one task awaits:
/// several signals before the task runs count as one.
#[derive(Clone, Default)]
struct Wake(Arc<std::sync::Mutex<(bool, Option<std::task::Waker>)>>);

impl Wake {
    fn wake(&self) {
        let waker = {
            let mut inner = self.0.lock().unwrap_or_else(|e| e.into_inner());
            inner.0 = true;
            inner.1.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    async fn wait(&self) {
        std::future::poll_fn(|cx| {
            let mut inner = self.0.lock().unwrap_or_else(|e| e.into_inner());
            if std::mem::take(&mut inner.0) {
                std::task::Poll::Ready(())
            } else {
                inner.1 = Some(cx.waker().clone());
                std::task::Poll::Pending
            }
        })
        .await;
    }
}

/// The box of the node at `pos` in the content box: a block's, else an
/// inline leaf's (image, node view, mention) on its line.
pub(super) fn node_box(
    tree: &Tree,
    geo: &Geometry,
    state: &EditorState,
    pos: usize,
) -> Option<Bounds<Points>> {
    let Some(id) = tree.id_at(pos) else {
        let node = state.doc().node_at(pos)?;
        if !node.is_inline() || node.is_text() {
            return None;
        }
        return geo.inline_rect(pos);
    };
    let origin = geo.origin(id)?;
    let (_, frame) = geo.frames.get(&id)?;
    Some(Bounds::new(origin, frame.size))
}

/// What a paste hook of the app's answered, or `None` (logged) when it
/// threw or answered something else.
fn answer<T>(result: Result<T, String>, hook: &str) -> Option<T> {
    result
        .map_err(|e| log::warn!("RichEditor: {hook} threw or answered wrong: {e}"))
        .ok()
}
