//! [`EditorSession`]: the one live editor a `RichEditor` view and the app's
//! code share. It holds the current [`EditorState`], applies transactions
//! (or hands them to the app's `dispatch_transaction`), runs commands and
//! tells subscribers about each new state. The view is one subscriber; JS's
//! class over the session is another.

use std::{
    collections::HashMap,
    fmt,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::ThreadId,
};

use nsh_core::{
    element::{JsHost, JsIn, JsOwned, JsValue, PropError, TsTypes},
    prelude::*,
};
use serde_json::{Value, json};

use super::node_view::NodeView;
use crate::rich_editor::{
    commands::{BoxCommand, helpers, tiptap::FOCUS_META},
    formats::{DomParser, slice_from_text_with_marks},
    model::{Attrs, Mark, Slice},
    state::{EditorState, StateError, Transaction, TransactionOrigin},
    transform::StepMap,
};

/// What a session tells its event listeners about ([`EditorSession::on`]),
/// after the fact: Tiptap's editor events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SessionEventKind {
    /// The document changed (`{ revision }`).
    Update,
    /// The selection changed (`{ anchor, head, from, to, empty }`).
    SelectionUpdate,
    /// A transaction applied (`{ origin, docChanged, meta, steps }`, `meta`
    /// the keys of its metadata).
    Transaction,
    /// A view of the session took the focus (`{}`).
    Focus,
    /// The views of the session lost the focus (`{}`).
    Blur,
    /// A transaction removed content (`{ from, to, newFrom, newTo }`:
    /// positions before the transaction and where they map to after).
    Delete,
}

impl SessionEventKind {
    /// Every kind.
    pub const ALL: [SessionEventKind; 6] = [
        Self::Update,
        Self::SelectionUpdate,
        Self::Transaction,
        Self::Focus,
        Self::Blur,
        Self::Delete,
    ];

    /// Its name, Tiptap's (`update`, `selectionUpdate`, ...).
    pub fn name(self) -> &'static str {
        match self {
            Self::Update => "update",
            Self::SelectionUpdate => "selectionUpdate",
            Self::Transaction => "transaction",
            Self::Focus => "focus",
            Self::Blur => "blur",
            Self::Delete => "delete",
        }
    }

    /// The kind named `name`.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// An event of a session: its kind and its payload, as JSON.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SessionEvent {
    /// What happened.
    pub kind: SessionEventKind,
    /// Its details (see [`SessionEventKind`]).
    pub payload: Value,
}

/// A listener of a session's events of one kind.
pub type EventListener = Arc<dyn Fn(&SessionEvent) + Send + Sync>;

/// Where a view shows a session's document, for the queries that need
/// the screen: what a view registers with [`EditorSession::attach_geometry`].
/// Coordinates are the view's own.
pub trait ViewGeometry: Send + Sync {
    /// The caret's box at `pos`; at a soft line break, `side < 0` gives the
    /// end of the line before and `side >= 0` the start of the line after.
    fn coords_at_pos(&self, pos: usize, side: i32) -> Option<Bounds<Points>>;
    /// The document position at `point`.
    fn pos_at_coords(&self, point: Point<Points>) -> Option<usize>;
    /// The box around the selection (a node selection's: its node's).
    fn selection_rect(&self) -> Option<Bounds<Points>>;
    /// The box of the block starting at `pos`, as it is laid out.
    fn node_rect(&self, pos: usize) -> Option<Bounds<Points>> {
        let _ = pos;
        None
    }
    /// The visible box of the independently scrolling grid at this document position.
    fn table_viewport(&self, _pos: usize) -> Option<Bounds<Points>> {
        None
    }

    /// A content point less the same point in the root view, now (its
    /// scrolling included), once the pointer has been over the content.
    fn page_shift(&self) -> Option<Point<Points>> {
        None
    }
}

fn origin_name(origin: Option<&TransactionOrigin>) -> String {
    match origin {
        Some(TransactionOrigin::User) => "user".into(),
        Some(TransactionOrigin::Input) => "input".into(),
        Some(TransactionOrigin::Paste) => "paste".into(),
        Some(TransactionOrigin::Drop) => "drop".into(),
        Some(TransactionOrigin::Remote(who)) => format!("remote:{who}"),
        Some(TransactionOrigin::History) => "history".into(),
        Some(TransactionOrigin::Plugin(key)) => format!("plugin:{key}"),
        _ => "api".into(),
    }
}

/// The events a change from `old` to `new` through `applied` makes, in
/// order: per transaction its summary and the ranges it removed, then the
/// update and the selection's.
fn change_events(
    old: &EditorState,
    new: &EditorState,
    applied: &[Transaction],
) -> Vec<SessionEvent> {
    let mut events = Vec::new();
    let event = |kind, payload| SessionEvent { kind, payload };
    for tr in applied {
        let meta: Vec<&str> = tr.meta_entries().map(|(k, _)| k).collect();
        events.push(event(
            SessionEventKind::Transaction,
            json!({
                "origin": origin_name(tr.origin()),
                "docChanged": tr.doc_changed(),
                "meta": meta,
                "steps": tr.steps.len(),
            }),
        ));
        let count = tr.mapping.maps.len();
        // The maps before a step, inverted once each and only when a step
        // deletes: back from the document the step applied to, to the one
        // before the transaction.
        let mut inverted: Vec<StepMap> = Vec::new();
        for (i, map) in tr.mapping.maps.iter().enumerate() {
            let forward = tr.mapping.slice_ref(i + 1, count);
            map.for_each(|old_start, old_end, new_start, new_end| {
                if old_end > old_start {
                    let done = inverted.len();
                    inverted.extend(tr.mapping.maps[done..i].iter().map(StepMap::invert));
                    let back = |pos: usize, assoc: i8| {
                        inverted[..i]
                            .iter()
                            .rev()
                            .fold(pos, |pos, map| map.map(pos, assoc))
                    };
                    events.push(event(
                        SessionEventKind::Delete,
                        json!({
                            "from": back(old_start, 1),
                            "to": back(old_end, -1),
                            "newFrom": forward.map(new_start, -1),
                            "newTo": forward.map(new_end, 1),
                        }),
                    ));
                }
            });
        }
    }
    if !old.doc().eq(new.doc()) {
        events.push(event(
            SessionEventKind::Update,
            json!({ "revision": new.revision() }),
        ));
    }
    if old.selection() != new.selection() {
        let s = new.selection();
        events.push(event(
            SessionEventKind::SelectionUpdate,
            json!({
                "anchor": s.anchor(),
                "head": s.head(),
                "from": s.from(),
                "to": s.to(),
                "empty": s.empty(),
            }),
        ));
    }
    events
}

/// What a subscriber of a session is known by ([`EditorSession::subscribe`]).
pub type SubscriptionId = u64;

/// A subscriber of a session: called with every new state.
pub type Subscriber = Arc<dyn Fn(&EditorState) + Send + Sync>;

/// The app's own commit of transactions
/// ([`EditorSession::set_dispatch_transaction`]).
pub type DispatchTransaction = Arc<dyn Fn(&EditorSession, Transaction) + Send + Sync>;

/// The node views of an editor: by node type name, what renders nodes of
/// that type ([`NodeView`]).
#[derive(Clone, Default)]
pub struct NodeViews(HashMap<String, Arc<dyn NodeView>>);

impl NodeViews {
    /// No node views: every node renders as the view's default.
    pub fn new() -> Self {
        Self::default()
    }

    /// Renders nodes of type `name` with `view` (replacing another one).
    pub fn insert(&mut self, name: impl Into<String>, view: Arc<dyn NodeView>) -> &mut Self {
        self.0.insert(name.into(), view);
        self
    }

    /// [`NodeViews::insert`], by value.
    pub fn with(mut self, name: impl Into<String>, view: Arc<dyn NodeView>) -> Self {
        self.insert(name, view);
        self
    }

    /// The view of nodes of type `name`.
    pub fn get(&self, name: &str) -> Option<&Arc<dyn NodeView>> {
        self.0.get(name)
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for NodeViews {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

/// What a session asks of the views showing it.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum ViewRequest {
    /// Take the keyboard focus.
    Focus,
    /// Give the keyboard focus up.
    Blur,
    /// Start moving the block at `pos` from the page point `page` (a drag
    /// handle's press, as Tiptap's `DragHandle` starts ProseMirror's
    /// drag): the block is selected and carried.
    DragBlock {
        /// The block's position.
        pos: usize,
        /// Where the press is, in the root view.
        page: Point<Points>,
    },
    /// The block drag moved to this page point: the drop cursor follows,
    /// and the view scrolls at its edges.
    DragTo(Point<Points>),
    /// The block drag ended: the block drops at the drop cursor, or stays
    /// selected when it never left its place.
    EndDrag,
    /// Measure where the content is on the page again, for the page
    /// queries (`page_coords_at_pos`): what is around it may have moved.
    Place,
}

/// A view's handler of [`ViewRequest`]s.
pub(crate) type ViewHook = Arc<dyn Fn(ViewRequest) + Send + Sync>;

struct Inner {
    state: EditorState,
    /// The threads applying a transaction now: their plugins' hooks run
    /// outside the lock ([`Applying`]).
    applying: Vec<ThreadId>,
    node_views: NodeViews,
    dispatch: Option<DispatchTransaction>,
    subscribers: Vec<(SubscriptionId, Subscriber)>,
    views: Vec<(SubscriptionId, ViewHook)>,
    listeners: Vec<(SubscriptionId, SessionEventKind, EventListener)>,
    geometry: Vec<(SubscriptionId, Arc<dyn ViewGeometry>)>,
}

struct Shared {
    inner: Mutex<Inner>,
    next_id: AtomicU64,
    composing: AtomicBool,
    focused: AtomicBool,
    editable: AtomicBool,
}

/// This thread is applying a transaction to the session while it lives:
/// what its plugins' hooks may read but not change.
struct Applying<'a>(&'a EditorSession);

impl Drop for Applying<'_> {
    fn drop(&mut self) {
        let thread = std::thread::current().id();
        self.0.lock().applying.retain(|t| *t != thread);
    }
}

/// The one live editor a `RichEditor` view and the app's code share:
/// cheap to clone (a handle), `Send` and `Sync`. Every change goes through
/// [`EditorSession::dispatch`]; subscribers hear every new state after it.
#[derive(Clone)]
pub struct EditorSession(Arc<Shared>);

impl PartialEq for EditorSession {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for EditorSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditorSession")
            .field("revision", &self.state().revision())
            .finish_non_exhaustive()
    }
}

impl EditorSession {
    /// A session over `state`, rendering the node types `node_views` names
    /// with their views.
    pub fn new(state: EditorState, node_views: NodeViews) -> Self {
        Self(Arc::new(Shared {
            inner: Mutex::new(Inner {
                state,
                applying: Vec::new(),
                node_views,
                dispatch: None,
                subscribers: Vec::new(),
                views: Vec::new(),
                listeners: Vec::new(),
                geometry: Vec::new(),
            }),
            next_id: AtomicU64::new(1),
            composing: AtomicBool::new(false),
            focused: AtomicBool::new(false),
            editable: AtomicBool::new(true),
        }))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // A panicking subscriber never runs under the lock: the state is
        // whole whatever poisoned it.
        self.0.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The current state.
    pub fn state(&self) -> EditorState {
        self.lock().state.clone()
    }

    /// The node views.
    pub fn node_views(&self) -> NodeViews {
        self.lock().node_views.clone()
    }

    /// Replaces the node views (views made already stay until their nodes
    /// render again).
    pub fn set_node_views(&self, node_views: NodeViews) {
        self.lock().node_views = node_views;
        let state = self.state();
        self.notify(&state);
    }

    /// Commits `tr`: through the app's `dispatch_transaction` when one is
    /// set (which commits with [`EditorSession::update_state`]), else by
    /// applying it to the current state (plugins' filters and appended
    /// transactions included) and notifying the subscribers. A transaction
    /// the state refuses changes nothing.
    ///
    /// The plugins' `filter_transaction` and `append_transaction` may read
    /// the session, which has the state from before `tr` until all of them
    /// answered. They do not change it: a dispatch from inside one is
    /// refused ([`StateError::DispatchInHook`]).
    ///
    /// Another thread's change does not wait for the hooks. When one lands
    /// meanwhile, `tr` applies again to the new state, asking them again;
    /// if that change edited the document, `tr` no longer fits it and fails
    /// with [`StateError::MismatchedTransaction`], although it started
    /// first. The caller then makes the transaction again from
    /// [`EditorSession::state`].
    pub fn dispatch(&self, tr: Transaction) -> Result<(), StateError> {
        self.try_dispatch(tr).map(|_| ())
    }

    /// [`EditorSession::dispatch`], and whether a plugin's filter let `tr`
    /// through. The app's `dispatch_transaction` may commit it later, so
    /// one it takes counts as let through.
    fn try_dispatch(&self, tr: Transaction) -> Result<bool, StateError> {
        let custom = self.lock().dispatch.clone();
        if let Some(custom) = custom {
            custom(self, tr);
            return Ok(true);
        }
        let mut tr = tr;
        let (old, state, applied) = loop {
            let (old, applying) = self.start_applying()?;
            // Outside the lock: the plugins' hooks read the session.
            let (state, applied) = old.apply_transaction(tr)?;
            drop(applying);
            if applied.is_empty() {
                // A filter dropped it.
                return Ok(false);
            }
            let mut inner = self.lock();
            if inner.state.ptr_eq(&old) {
                inner.state = state.clone();
                break (old, state, applied);
            }
            // Another thread changed the state meanwhile: `tr` (the first
            // of those applied) goes to the new one, or is refused by it.
            drop(inner);
            let Some(root) = applied.into_iter().next() else {
                return Ok(false);
            };
            tr = root;
        };
        self.after_change(&old, &state, &applied);
        Ok(true)
    }

    /// The state to apply a transaction to, and the mark that this thread
    /// is at it. Fails inside a hook of a transaction it is applying.
    fn start_applying(&self) -> Result<(EditorState, Applying<'_>), StateError> {
        let thread = std::thread::current().id();
        let mut inner = self.lock();
        if inner.applying.contains(&thread) {
            return Err(StateError::DispatchInHook);
        }
        inner.applying.push(thread);
        Ok((inner.state.clone(), Applying(self)))
    }

    /// Fails inside a plugin's hook of a transaction this thread is
    /// applying, where the session does not change.
    pub(crate) fn check_not_applying(&self) -> Result<(), StateError> {
        if self.lock().applying.contains(&std::thread::current().id()) {
            return Err(StateError::DispatchInHook);
        }
        Ok(())
    }

    /// Makes `state` the state, as `applied` (the transactions that made
    /// it from the current one, from the app's own commit) did: notifies
    /// the subscribers and posts the events. Inside a plugin's hook of a
    /// transaction [`EditorSession::dispatch`] is applying it does nothing
    /// (the state is the transaction's to make) and logs so.
    pub fn commit(&self, state: EditorState, applied: &[Transaction]) {
        if let Err(e) = self.check_not_applying() {
            log::warn!("RichEditor: a new state was refused: {e}");
            return;
        }
        let old = std::mem::replace(&mut self.lock().state, state.clone());
        self.after_change(&old, &state, applied);
    }

    fn after_change(&self, old: &EditorState, state: &EditorState, applied: &[Transaction]) {
        self.notify(state);
        self.emit_all(change_events(old, state, applied));
        let focus = applied
            .iter()
            .any(|tr| tr.get_meta(FOCUS_META) == Some(&Value::Bool(true)));
        if focus {
            self.focus();
        }
    }

    /// Lets the app commit transactions itself (`None`: the session
    /// applies them again).
    pub fn set_dispatch_transaction(&self, dispatch: Option<DispatchTransaction>) {
        self.lock().dispatch = dispatch;
    }

    /// Replaces the state (from the app's `dispatch_transaction`, a loaded
    /// document, a reconfiguration) and notifies the subscribers.
    pub fn update_state(&self, state: EditorState) {
        self.commit(state, &[]);
    }

    /// Runs `command` on the current state, dispatching what it does:
    /// whether it applied. It did not when the state refuses its
    /// transaction (a plugin's filter, such as the character limit). With a
    /// `dispatch_transaction` set, the answer is the command's own.
    pub fn run(&self, command: &BoxCommand) -> bool {
        let state = self.state();
        let mut trs = Vec::new();
        let mut applied = command(&state, Some(&mut |tr| trs.push(tr)));
        for tr in trs {
            applied &= self.try_dispatch(tr).unwrap_or_else(|e| {
                log::warn!("RichEditor: a command's transaction was refused: {e}");
                false
            });
        }
        applied
    }

    /// Pastes `html` at the selection as a paste of it would go in
    /// (ProseMirror's `pasteHTML`): through the plugins'
    /// `transform_pasted_html` and the clipboard parser (the schema's parse
    /// rules, fitted to the selection: an `isolating` node, such as a
    /// figure holding its caption, stays whole), then `transform_pasted`
    /// and `handle_paste`, else a replace of the selection (origin
    /// `Paste`). Whether it pasted: HTML that parses to nothing, or HTML
    /// into code, pastes nothing. A plugin's `handle_paste` taking it
    /// counts as pasted; a transaction the state refuses is logged, and
    /// does not change the answer, except inside a plugin's transaction
    /// hook, where nothing can be pasted (see [`EditorSession::dispatch`]).
    ///
    /// The app's JS paste hooks are not asked: they answer a JS turn later,
    /// and this is what one calls to go on with a paste it handled
    /// (`handlePaste` with HTML it cleaned up), which would ask it again.
    pub fn paste_html(&self, html: &str) -> bool {
        self.paste("", html, false)
    }

    /// Pastes `text` at the selection as a plain-text paste of it would go
    /// in (ProseMirror's `pasteText`): through the plugins'
    /// `transform_pasted_text` and `clipboard_text_parser` (else a
    /// paragraph per line), then as [`EditorSession::paste_html`].
    pub fn paste_text(&self, text: &str) -> bool {
        self.paste(text, "", true)
    }

    fn paste(&self, text: &str, html: &str, plain: bool) -> bool {
        let state = self.state();
        let Some(mut slice) = parse_paste(&state, text, html, plain) else {
            return false;
        };
        for plugin in state.plugins() {
            slice = plugin.transform_pasted(&state, slice);
        }
        let mut trs = Vec::new();
        let handled = state
            .plugins()
            .iter()
            .any(|p| p.handle_paste(&state, &slice, &mut |tr| trs.push(tr)));
        if !handled {
            trs.push(paste_transaction(&state, slice));
        }
        let mut pasted = true;
        for tr in trs {
            if let Err(e) = self.dispatch(tr) {
                log::warn!("RichEditor: a paste's transaction was refused: {e}");
                pasted &= e != StateError::DispatchInHook;
            }
        }
        pasted
    }

    /// Whether `command` applies to the current state (it dispatches
    /// nothing).
    pub fn can(&self, command: &BoxCommand) -> bool {
        command(&self.state(), None)
    }

    /// Whether the node or mark type `name` (any, without one) is active
    /// at the selection with `attrs` (Tiptap's `isActive`: over a range,
    /// the type must cover all of it).
    pub fn is_active(&self, name: Option<&str>, attrs: Option<Attrs>) -> bool {
        helpers::is_active(&self.state(), name, &attrs.unwrap_or_default())
    }

    /// The attributes of the node or mark type `name` at the selection
    /// (Tiptap's `getAttributes`).
    pub fn get_attributes(&self, name: &str) -> Attrs {
        helpers::get_attributes(&self.state(), name)
    }

    /// Calls `listener` with every event of `kind` from now on (after the
    /// change, outside the session's lock); [`EditorSession::unsubscribe`]
    /// stops it.
    pub fn on(&self, kind: SessionEventKind, listener: EventListener) -> SubscriptionId {
        let id = self.0.next_id.fetch_add(1, Ordering::Relaxed);
        self.lock().listeners.push((id, kind, listener));
        id
    }

    /// Stops calling a listener [`EditorSession::on`] added.
    pub fn off(&self, id: SubscriptionId) {
        self.unsubscribe(id);
    }

    /// Posts `event` to its listeners.
    pub fn emit(&self, event: SessionEvent) {
        self.emit_all(vec![event]);
    }

    fn emit_all(&self, events: Vec<SessionEvent>) {
        if events.is_empty() {
            return;
        }
        let listeners: Vec<(SessionEventKind, EventListener)> = self
            .lock()
            .listeners
            .iter()
            .map(|(_, kind, l)| (*kind, l.clone()))
            .collect();
        if listeners.is_empty() {
            return;
        }
        for event in &events {
            for (kind, listener) in &listeners {
                if *kind == event.kind {
                    listener(event);
                }
            }
        }
    }

    /// Whether a view of the session has the keyboard focus.
    pub fn is_focused(&self) -> bool {
        self.0.focused.load(Ordering::Relaxed)
    }

    /// Records whether a view of the session has the focus (the views call
    /// it as theirs changes), posting `focus` or `blur` on a change.
    pub fn set_focused(&self, focused: bool) {
        if self.0.focused.swap(focused, Ordering::Relaxed) != focused {
            self.emit(SessionEvent {
                kind: if focused {
                    SessionEventKind::Focus
                } else {
                    SessionEventKind::Blur
                },
                payload: json!({}),
            });
        }
    }

    /// Whether the views let the user edit the document (true by default;
    /// the app's code edits it either way).
    pub fn is_editable(&self) -> bool {
        self.0.editable.load(Ordering::Relaxed)
    }

    /// Lets the user edit the document or not; the views hear it as a new
    /// state.
    pub fn set_editable(&self, editable: bool) {
        if self.0.editable.swap(editable, Ordering::Relaxed) != editable {
            let state = self.state();
            self.notify(&state);
        }
    }

    /// Registers where a view shows the session (the last registered
    /// answers the queries); [`EditorSession::unsubscribe`] removes it.
    pub fn attach_geometry(&self, geometry: Arc<dyn ViewGeometry>) -> SubscriptionId {
        let id = self.0.next_id.fetch_add(1, Ordering::Relaxed);
        self.lock().geometry.push((id, geometry));
        id
    }

    fn geometry(&self) -> Option<Arc<dyn ViewGeometry>> {
        self.lock().geometry.last().map(|(_, g)| g.clone())
    }

    /// The caret's box at `pos` in the view showing the session, if one
    /// is (ProseMirror's `coordsAtPos(pos, side)`): at a soft line break,
    /// `side < 0` gives the end of the line before and `side >= 0` the
    /// start of the line after.
    pub fn coords_at_pos(&self, pos: usize, side: i32) -> Option<Bounds<Points>> {
        self.geometry()?.coords_at_pos(pos, side)
    }

    /// The document position at `point` in the view showing the session
    /// (Tiptap's `posAtCoords`).
    pub fn pos_at_coords(&self, point: Point<Points>) -> Option<usize> {
        self.geometry()?.pos_at_coords(point)
    }

    /// The box around the selection in the view showing the session: a
    /// node selection's is its node's box, as Tiptap's bubble menu places
    /// itself by the node's DOM.
    pub fn selection_rect(&self) -> Option<Bounds<Points>> {
        self.geometry()?.selection_rect()
    }

    /// Measures the view's placement again: an enclosing scroll view or
    /// layout can move it with no layout of its own. Page queries ask for
    /// it, so their answers follow such a move once measured (the next
    /// query, a frame later).
    pub(crate) fn refresh_geometry(&self) {
        self.request(ViewRequest::Place);
    }

    /// The caret's box at `pos` in the root view (page coordinates, as
    /// ProseMirror's `coordsAtPos` gives the window's). The view measures
    /// where it is as it lays out and after each page query, so the answer
    /// follows a move of what is around it a frame later.
    pub fn page_coords_at_pos(&self, pos: usize) -> Option<Bounds<Points>> {
        let geometry = self.geometry()?;
        self.refresh_geometry();
        let shift = geometry.page_shift()?;
        let b = geometry.coords_at_pos(pos, 1)?;
        Some(Bounds::new(
            Point::new(b.origin.x - shift.x, b.origin.y - shift.y),
            b.size,
        ))
    }

    /// The box of the block starting at `pos`, in points of the content box
    /// of the view showing the session (where `contentLayer` places its
    /// children), or `None` when no view does.
    pub fn node_rect(&self, pos: usize) -> Option<Bounds<Points>> {
        self.geometry()?.node_rect(pos)
    }

    /// The visible part of the table starting at `pos`, in content coordinates.
    /// Content overlays can use its edges to avoid drawing over neighboring paragraphs.
    pub fn table_viewport(&self, pos: usize) -> Option<Bounds<Points>> {
        self.geometry()?.table_viewport(pos)
    }

    /// The box of the block starting at `pos` in the root view (page
    /// coordinates, as ProseMirror's `nodeDOM(pos).getBoundingClientRect()`
    /// gives the window's): where to place what goes around a table or an
    /// image.
    pub fn page_node_rect(&self, pos: usize) -> Option<Bounds<Points>> {
        let geometry = self.geometry()?;
        self.refresh_geometry();
        let shift = geometry.page_shift()?;
        let b = geometry.node_rect(pos)?;
        Some(Bounds::new(
            Point::new(b.origin.x - shift.x, b.origin.y - shift.y),
            b.size,
        ))
    }

    /// The document position at a point of the root view (page
    /// coordinates, as ProseMirror's `posAtCoords` takes the window's).
    pub fn pos_at_page_coords(&self, page: Point<Points>) -> Option<usize> {
        let geometry = self.geometry()?;
        self.refresh_geometry();
        let shift = geometry.page_shift()?;
        geometry.pos_at_coords(Point::new(page.x + shift.x, page.y + shift.y))
    }

    /// Starts moving the block at `pos` from the page point `page` in the
    /// views showing the session (a drag handle's press).
    pub fn drag_block(&self, pos: usize, page: Point<Points>) {
        self.request(ViewRequest::DragBlock { pos, page });
    }

    /// A block drag moved to the page point `page`.
    pub fn drag_to(&self, page: Point<Points>) {
        self.request(ViewRequest::DragTo(page));
    }

    /// A block drag ended: the block drops at the drop cursor.
    pub fn end_drag(&self) {
        self.request(ViewRequest::EndDrag);
    }

    /// Calls `subscriber` with every new state from now on.
    pub fn subscribe(&self, subscriber: Subscriber) -> SubscriptionId {
        let id = self.0.next_id.fetch_add(1, Ordering::Relaxed);
        self.lock().subscribers.push((id, subscriber));
        id
    }

    /// Stops calling subscriber `id` (or a view hook).
    pub fn unsubscribe(&self, id: SubscriptionId) {
        let mut inner = self.lock();
        inner.subscribers.retain(|(i, _)| *i != id);
        inner.views.retain(|(i, _)| *i != id);
        inner.listeners.retain(|(i, _, _)| *i != id);
        inner.geometry.retain(|(i, _)| *i != id);
    }

    /// Asks the views showing the session to take the keyboard focus.
    pub fn focus(&self) {
        self.request(ViewRequest::Focus);
    }

    /// Asks the views showing the session to give the focus up.
    pub fn blur(&self) {
        self.request(ViewRequest::Blur);
    }

    /// Whether an input method is composing in a view of the session (its
    /// text is not in the document until it commits).
    pub fn composing(&self) -> bool {
        self.0.composing.load(Ordering::Relaxed)
    }

    pub(crate) fn set_composing(&self, composing: bool) {
        self.0.composing.store(composing, Ordering::Relaxed);
    }

    /// Registers a view's handler of requests.
    pub(crate) fn attach_view(&self, hook: ViewHook) -> SubscriptionId {
        let id = self.0.next_id.fetch_add(1, Ordering::Relaxed);
        self.lock().views.push((id, hook));
        id
    }

    fn request(&self, request: ViewRequest) {
        let views: Vec<ViewHook> = self.lock().views.iter().map(|(_, h)| h.clone()).collect();
        for view in views {
            view(request);
        }
    }

    fn notify(&self, state: &EditorState) {
        // Called outside the lock: subscribers read the session.
        let subscribers: Vec<Subscriber> = self
            .lock()
            .subscribers
            .iter()
            .map(|(_, s)| s.clone())
            .collect();
        for subscriber in subscribers {
            subscriber(state);
        }
    }
}

/// How an [`EditorSession`] crosses to JS and back, as the JS class over it
/// makes it: set once by that class's module ([`set_session_js`]), it is
/// what the `RichEditor`'s `session` prop decodes with.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub struct SessionJs {
    /// The session a JS value holds (an instance of the class), if any.
    pub from_js: fn(JsIn<'_>) -> Option<EditorSession>,
    /// The JS object of a session.
    pub to_js: for<'a> fn(&EditorSession, &'a dyn JsHost) -> Result<JsOwned<'a>, PropError>,
}

impl SessionJs {
    /// The bridge of a JS class: `from_js` reads a session out of an
    /// instance, `to_js` makes one.
    pub fn new(
        from_js: fn(JsIn<'_>) -> Option<EditorSession>,
        to_js: for<'a> fn(&EditorSession, &'a dyn JsHost) -> Result<JsOwned<'a>, PropError>,
    ) -> Self {
        Self { from_js, to_js }
    }
}

// Code, not state: one bridge per build, the same for every engine.
static SESSION_JS: OnceLock<SessionJs> = OnceLock::new();

/// Sets how sessions cross to JS (the JS class's module calls it once; a
/// second call is ignored).
pub fn set_session_js(bridge: SessionJs) {
    let _ = SESSION_JS.set(bridge);
}

/// The TypeScript name of the JS class over [`EditorSession`].
pub const SESSION_TS_TYPE: &str = "RichEditorSession";

/// TS: the `RichEditorSession` class's instances.
impl JsValue for EditorSession {
    fn ts_type(_types: &mut TsTypes) -> String {
        SESSION_TS_TYPE.into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        SESSION_JS
            .get()
            .and_then(|bridge| (bridge.from_js)(value))
            .ok_or_else(|| value.expected(&format!("a {SESSION_TS_TYPE}")))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        match SESSION_JS.get() {
            Some(bridge) => (bridge.to_js)(self, host),
            None => Ok(JsOwned::new(host, host.null())),
        }
    }
}

/// What a paste of `text` and `html` is in `state`: HTML through the
/// plugins' `transform_pasted_html` and the clipboard parser (the schema's
/// parse rules), else text through `transform_pasted_text` and
/// `clipboard_text_parser` (`plain`: a paste as plain text), and text no
/// parser takes with the stored marks when set, else the marks at the
/// selection. Into code, HTML is skipped; HTML that parses to nothing
/// falls back to the text.
pub(crate) fn parse_paste(
    state: &EditorState,
    text: &str,
    html: &str,
    plain: bool,
) -> Option<Slice> {
    let from = state.selection().resolved_from().clone();
    let in_code = from.parent().ty().spec().code;
    if !html.is_empty() && !in_code {
        let mut html = html.to_owned();
        for plugin in state.plugins() {
            html = plugin.transform_pasted_html(state, html);
        }
        let parser = state
            .some_prop(|p| p.clipboard_parser(state))
            .unwrap_or_else(|| DomParser::from_schema(state.schema()));
        let slice = parser.parse_from_clipboard(&html, &from);
        if slice.content.size() > 0 {
            return Some(slice);
        }
    }
    if text.is_empty() {
        return None;
    }
    let mut text = text.to_owned();
    for plugin in state.plugins() {
        text = plugin.transform_pasted_text(state, text, plain);
    }
    Some(
        state
            .some_prop(|p| p.clipboard_text_parser(state, &text, &from, plain))
            .unwrap_or_else(|| {
                // A format chosen with nothing selected (the stored marks)
                // is what the next text gets, typed or pasted, as the
                // toolbar shows it on. ProseMirror's paste takes only the
                // marks at the selection, which drops it.
                let marks = state
                    .stored_marks()
                    .map_or_else(|| from.marks(), <[Mark]>::to_vec);
                slice_from_text_with_marks(state.schema(), &text, &from, marks)
            }),
    )
}

/// The transaction that pastes `slice` over the selection of `state`.
pub(crate) fn paste_transaction(state: &EditorState, slice: Slice) -> Transaction {
    let mut tr = state.tr();
    tr.replace_selection(slice);
    tr.set_origin(TransactionOrigin::Paste);
    tr.set_meta("paste", Value::Bool(true));
    tr.scroll_into_view();
    tr
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;
    use crate::rich_editor::{
        commands::{command, tiptap},
        extensions::{
            character_count::{CharacterCountOptions, character_count},
            starter,
        },
        model::Fragment,
        state::{EditorStateConfig, PluginSpec, TextSelection},
    };

    fn session() -> EditorSession {
        let schema = starter::schema();
        let state = EditorState::create(
            EditorStateConfig::new(schema.clone()).plugins(starter::plugins(&schema)),
        )
        .unwrap();
        EditorSession::new(state, NodeViews::new())
    }

    #[test]
    fn dispatch_applies_and_notifies() {
        let s = session();
        let heard = Arc::new(AtomicUsize::new(0));
        let h = heard.clone();
        let id = s.subscribe(Arc::new(move |_| {
            h.fetch_add(1, Ordering::Relaxed);
        }));
        let mut tr = s.state().tr();
        tr.insert_text("hi", None, None);
        s.dispatch(tr).unwrap();
        assert_eq!(s.state().doc().text_content(), "hi");
        assert_eq!(heard.load(Ordering::Relaxed), 1);
        s.unsubscribe(id);
        let mut tr = s.state().tr();
        tr.insert_text("!", None, None);
        s.dispatch(tr).unwrap();
        assert_eq!(heard.load(Ordering::Relaxed), 1);
    }

    type Hook = Box<dyn Fn(&EditorSession) + Send + Sync>;

    /// A plugin whose transaction hooks call `hook` with the session.
    struct Hooked {
        session: OnceLock<EditorSession>,
        hook: Hook,
        append: bool,
    }

    impl Hooked {
        fn call(&self) {
            if let Some(session) = self.session.get() {
                (self.hook)(session);
            }
        }
    }

    impl PluginSpec for Hooked {
        fn filter_transaction(&self, _tr: &Transaction, _state: &EditorState) -> bool {
            if !self.append {
                self.call();
            }
            true
        }

        fn append_transaction(
            &self,
            _trs: &[Transaction],
            _old: &EditorState,
            _new: &EditorState,
        ) -> Option<Transaction> {
            if self.append {
                self.call();
            }
            None
        }
    }

    fn hooked(append: bool, hook: Hook) -> EditorSession {
        let schema = starter::schema();
        let plugin = Arc::new(Hooked {
            session: OnceLock::new(),
            hook,
            append,
        });
        let mut plugins = starter::plugins(&schema);
        plugins.push(plugin.clone());
        let state =
            EditorState::create(EditorStateConfig::new(schema.clone()).plugins(plugins)).unwrap();
        let session = EditorSession::new(state, NodeViews::new());
        plugin.session.set(session.clone()).unwrap();
        session
    }

    fn insert(session: &EditorSession, text: &str) -> Result<(), StateError> {
        let mut tr = session.state().tr();
        tr.insert_text(text, None, None);
        session.dispatch(tr)
    }

    #[test]
    fn a_transaction_hook_reads_the_state_from_before() {
        for append in [false, true] {
            let seen = Arc::new(Mutex::new(Vec::new()));
            let s = seen.clone();
            let session = hooked(
                append,
                Box::new(move |session| {
                    let state = session.state();
                    let text = state.doc().text_content();
                    s.lock().unwrap().push((state.revision(), text));
                }),
            );
            insert(&session, "a").unwrap();
            insert(&session, "b").unwrap();
            assert_eq!(session.state().doc().text_content(), "ab");
            assert_eq!(*seen.lock().unwrap(), [(0, "".into()), (1, "a".into())]);
        }
    }

    #[test]
    fn a_transaction_hook_does_not_change_the_session() {
        for append in [false, true] {
            let answers = Arc::new(Mutex::new(Vec::new()));
            let a = answers.clone();
            let other = session().state();
            let session = hooked(
                append,
                Box::new(move |session| {
                    a.lock().unwrap().push(insert(session, "no"));
                    assert!(!session.paste_text("no"));
                    assert!(!session.paste_html("<p>no</p>"));
                    session.update_state(other.clone());
                }),
            );
            insert(&session, "a").unwrap();
            assert_eq!(*answers.lock().unwrap(), [Err(StateError::DispatchInHook)]);
            assert_eq!(session.state().doc().text_content(), "a");
            assert_eq!(session.state().revision(), 1);
        }
    }

    #[test]
    fn a_change_from_another_thread_during_a_hook_is_kept() {
        // What the other thread does meanwhile: a transaction that leaves
        // the document as it is, so `a` still goes in, or an edit.
        for edit in [false, true] {
            let calls = Arc::new(AtomicUsize::new(0));
            let c = calls.clone();
            let session = hooked(
                false,
                Box::new(move |session| {
                    if c.fetch_add(1, Ordering::Relaxed) != 0 {
                        return;
                    }
                    let session = session.clone();
                    std::thread::spawn(move || {
                        let mut tr = session.state().tr();
                        if edit {
                            tr.insert_text("other", None, None);
                        } else {
                            tr.set_meta("other", Value::Bool(true));
                        }
                        session.dispatch(tr).unwrap();
                    })
                    .join()
                    .unwrap();
                }),
            );
            let result = insert(&session, "a");
            // The hook: for `a`, for the other thread's, for `a` again.
            assert_eq!(calls.load(Ordering::Relaxed), 3);
            let text = session.state().doc().text_content();
            if edit {
                assert_eq!(result, Err(StateError::MismatchedTransaction));
                assert_eq!((text.as_str(), session.state().revision()), ("other", 1));
            } else {
                assert_eq!(result, Ok(()));
                assert_eq!((text.as_str(), session.state().revision()), ("a", 2));
            }
        }
    }

    #[test]
    fn the_app_can_take_over_dispatching() {
        let s = session();
        let seen = Arc::new(AtomicUsize::new(0));
        let n = seen.clone();
        s.set_dispatch_transaction(Some(Arc::new(move |session, tr| {
            n.fetch_add(1, Ordering::Relaxed);
            let next = session.state().apply(tr).unwrap();
            session.update_state(next);
        })));
        let mut tr = s.state().tr();
        tr.insert_text("x", None, None);
        s.dispatch(tr).unwrap();
        assert_eq!(seen.load(Ordering::Relaxed), 1);
        assert_eq!(s.state().doc().text_content(), "x");
    }

    #[test]
    fn commands_run_and_report_activity() {
        let s = session();
        let mut tr = s.state().tr();
        tr.insert_text("word", None, None);
        let doc = tr.transform().doc().clone();
        tr.set_selection(TextSelection::create(&doc, 1, Some(5)));
        s.dispatch(tr).unwrap();
        let bold = s.state().schema().mark_type("bold").unwrap();
        let toggle = crate::rich_editor::commands::toggle_mark(bold, None, true);
        assert!(s.can(&toggle));
        assert!(!s.is_active(Some("bold"), None));
        assert!(s.run(&toggle));
        assert!(s.is_active(Some("bold"), None));
        assert!(s.is_active(Some("paragraph"), None));
        assert!(!s.run(&command(|_, _| false)));
    }

    #[test]
    fn a_command_the_state_refuses_did_not_apply() {
        let schema = starter::schema();
        let mut plugins = starter::plugins(&schema);
        plugins.push(character_count(CharacterCountOptions {
            limit: Some(5),
            ..Default::default()
        }));
        let state =
            EditorState::create(EditorStateConfig::new(schema.clone()).plugins(plugins)).unwrap();
        let s = EditorSession::new(state, NodeViews::new());
        let insert = |text: &str| {
            tiptap::insert_content(
                Fragment::from(vec![schema.text(text, vec![])]),
                Default::default(),
            )
        };
        assert!(s.run(&insert("four")));
        assert!(!s.run(&insert("{ticket_no}")));
        assert_eq!(s.state().doc().text_content(), "four");
        assert!(s.run(&insert("5")));
        assert_eq!(s.state().doc().text_content(), "four5");
        // Another state's transaction fails to apply.
        let stale = s.state();
        let mut tr = s.state().tr();
        tr.delete(1, 2).unwrap();
        s.dispatch(tr).unwrap();
        assert!(!s.run(&command(move |_, dispatch| {
            if let Some(dispatch) = dispatch {
                let mut tr = stale.tr();
                tr.delete(1, 2).unwrap();
                dispatch(tr);
            }
            true
        })));
    }

    #[test]
    fn events_follow_changes() {
        let s = session();
        let heard = Arc::new(Mutex::new(Vec::<String>::new()));
        for kind in SessionEventKind::ALL {
            let h = heard.clone();
            s.on(
                kind,
                Arc::new(move |e: &SessionEvent| h.lock().unwrap().push(e.kind.name().into())),
            );
        }
        let mut tr = s.state().tr();
        tr.insert_text("hi", None, None);
        s.dispatch(tr).unwrap();
        let mut tr = s.state().tr();
        tr.delete(1, 2).unwrap();
        s.dispatch(tr).unwrap();
        s.set_focused(true);
        s.set_focused(true);
        s.set_focused(false);
        let heard = heard.lock().unwrap().clone();
        assert_eq!(
            heard,
            [
                "transaction",
                "update",
                "selectionUpdate",
                "transaction",
                "delete",
                "update",
                "selectionUpdate",
                "focus",
                "blur"
            ]
        );
    }

    #[test]
    fn a_deletion_between_other_steps_is_mapped_to_both_documents() {
        let s = session();
        let mut tr = s.state().tr();
        tr.insert_text("abcdef", None, None);
        s.dispatch(tr).unwrap();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let h = heard.clone();
        s.on(
            SessionEventKind::Delete,
            Arc::new(move |e: &SessionEvent| h.lock().unwrap().push(e.payload.clone())),
        );
        // "XYabcdef", then "cd" removed, then "Z" before it all.
        let mut tr = s.state().tr();
        tr.insert_text("XY", Some(1), None);
        tr.delete(5, 7).unwrap();
        tr.insert_text("Z", Some(1), None);
        s.dispatch(tr).unwrap();
        assert_eq!(s.state().doc().text_content(), "ZXYabef");
        assert_eq!(
            *heard.lock().unwrap(),
            vec![json!({"from": 3, "to": 5, "newFrom": 6, "newTo": 6})]
        );
    }

    #[test]
    fn a_focus_command_asks_the_views() {
        let s = session();
        let asked = Arc::new(AtomicUsize::new(0));
        let a = asked.clone();
        s.attach_view(Arc::new(move |request| {
            if request == ViewRequest::Focus {
                a.fetch_add(1, Ordering::Relaxed);
            }
        }));
        let focus = crate::rich_editor::commands::tiptap::focus(
            crate::rich_editor::commands::tiptap::FocusPosition::End,
        );
        assert!(s.run(&focus));
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        assert!(s.is_editable());
        s.set_editable(false);
        assert!(!s.is_editable());
        assert!(s.coords_at_pos(0, 1).is_none());
    }
}
