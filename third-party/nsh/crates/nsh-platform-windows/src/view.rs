//! `NshView`: the retained view of one node.
//!
//! The core lays everything out, so a view never measures itself: it sits
//! at the frame the core gave it ([`ViewState::frame`], points in its
//! parent), moved by its parent's scroll offset, a sticky shift and its own
//! transform ([`ViewState::transform`], around its transform origin).
//!
//! Views form a tree of reference-counted nodes: a parent holds its
//! children in drawing order (bottom to top), a child its parent weakly.
//! A view draws itself in [`crate::render`]: shadows and background
//! ([`crate::decor`]), its shader ([`crate::shader`]), its content (text,
//! image, canvas), its children
//! (clipped to the rounded bounds when `overflow: hidden`), the items it
//! hosts ([`ViewState::natives`]: text editors, web views, ...), then its
//! border, as UIKit draws layer borders over the content.
//!
//! Changing what a view draws calls [`NshView::changed`], which walks up to
//! the root and asks its surface to draw again: all views of a window are
//! drawn in one pass, so damage is the window.

use std::{
    cell::{Cell, Ref, RefCell, RefMut},
    rc::{Rc, Weak},
};

// The scroll position, extent and motion of a `ViewKind::Scroll` view.
pub(crate) use nsh_core::scroll::ScrollState;
use nsh_core::{
    Bounds, EventMask, NodeId, Points, TransformKind, ViewKind, ViewProps, ViewStyle,
    animation::AnimValues,
    geometry::{AbsoluteLength, DefiniteLength, REM_SIZE},
};
use rustc_hash::FxHashSet;

use crate::{geom::Mat4, render::DrawCx};

/// A pointer event a hosted item gets, in its own coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ItemPointer {
    /// What happened.
    pub(crate) kind: crate::input::PointerKind,
    /// Where (points, item coordinates).
    pub(crate) x: f32,
    /// Where.
    pub(crate) y: f32,
    /// Consecutive clicks (1, 2 for a double click, ...).
    pub(crate) clicks: u32,
    /// Shift, Ctrl and Alt.
    pub(crate) modifiers: crate::input::Modifiers,
    /// The button of a press or release: 0 left, 1 right, 2 middle, 3 back
    /// (X1), 4 forward (X2). Items other than [`Hosted::raw`] ones only
    /// get the left one.
    pub(crate) button: u8,
    /// Which pointer: 1 is the mouse, touch and pen contacts have their own
    /// (their `WM_POINTER` id plus 2).
    pub(crate) pointer: u32,
    /// A finger.
    pub(crate) touch: bool,
    /// A pen.
    pub(crate) pen: bool,
}

/// Something a view hosts and draws above its children: a text editor, a
/// header with its title and buttons, a dialog. Items take the pointer
/// before the views below them ([`crate::input`]).
pub(crate) trait Hosted {
    /// Draws the item in `size` (points; the context is in item
    /// coordinates).
    fn draw(&self, cx: &mut DrawCx<'_>, size: (f32, f32));

    /// True when the item takes the pointer at `(x, y)` (item coordinates).
    fn hit(&self, x: f32, y: f32, size: (f32, f32)) -> bool {
        x >= 0.0 && y >= 0.0 && x < size.0 && y < size.1
    }

    /// Offer non-primary mouse presses before the view handles them.
    fn accepts_aux_buttons(&self) -> bool {
        false
    }

    /// A pointer event while the item has the pointer (it was pressed on
    /// it, or it is under the pointer). True when handled.
    fn pointer(&self, event: &ItemPointer) -> bool {
        let _ = event;
        false
    }

    /// The cursor over `(x, y)`.
    fn cursor(&self, x: f32, y: f32) -> Option<crate::input::Cursor> {
        let _ = (x, y);
        None
    }

    /// Where the last frame drew it, in window pixels, or `None` when it
    /// was not drawn (hidden, clipped away): items backed by a child
    /// window (a web view) move it there.
    fn placed(&self, rect: Option<windows::Win32::Foundation::RECT>) {
        let _ = rect;
    }

    /// As [`Hosted::placed`], qualified by the window `owner` whose frame
    /// issued the placement update so a late `None` from an old window cannot
    /// hide a native child already adopted by a new window.
    fn placed_in(
        &self,
        _owner: windows::Win32::Foundation::HWND,
        rect: Option<windows::Win32::Foundation::RECT>,
    ) {
        self.placed(rect);
    }

    /// True for an item whose content the system composes itself (a web
    /// view's page): the frame's drawing splits there, and what is drawn
    /// after it goes on a layer above it ([`crate::compose`]).
    fn composed(&self) -> bool {
        false
    }

    /// True for a composed item that also keeps a child window for its
    /// input (an embedded `AppView`): the frame records its rectangle
    /// with the drawn items as well, so [`Hosted::placed`] keeps the
    /// window under its view, while its picture stacks in the window's
    /// composition.
    fn keeps_child_window(&self) -> bool {
        false
    }

    /// True when the item's visuals clip to rounded clipping ancestors
    /// (a web view's page, an embedded `AppView`'s tree): only then does
    /// a frame collect them for the item.
    fn wants_clips(&self) -> bool {
        false
    }

    /// As [`Hosted::composed`], scoped to the window `owner` currently being
    /// drawn so a component that falls back to software drawing in one window
    /// keeps its composed binding intact if its view returns to another window.
    fn composed_in(&self, _owner: windows::Win32::Foundation::HWND) -> bool {
        self.composed()
    }

    /// The visual of a [`Hosted::composed`] item, stacked between the
    /// layers.
    fn visual(&self) -> Option<windows::Win32::Graphics::DirectComposition::IDCompositionVisual2> {
        None
    }

    /// Where the last frame put a [`Hosted::composed`] item (`clips`: its
    /// clipping ancestors' rounded rectangles), or `None` when it was not
    /// drawn.
    fn compose_at(
        &self,
        at: Option<&crate::compose::Placement>,
        clips: &[crate::compose::RoundedClip],
    ) {
        let _ = (at, clips);
    }

    /// As [`Hosted::compose_at`], qualified by the window `owner` whose frame
    /// issued the placement update so a late `None` from an old window cannot
    /// hide a composed visual already adopted by a new window. Returns `true`
    /// when `at` is `Some` and the item is bound to `owner` (so its visual may
    /// be stacked in `owner`'s composition).
    fn compose_at_in(
        &self,
        _owner: windows::Win32::Foundation::HWND,
        at: Option<&crate::compose::Placement>,
        clips: &[crate::compose::RoundedClip],
    ) -> bool {
        self.compose_at(at, clips);
        at.is_some()
    }

    /// True when the item takes the pointer as it comes (every button,
    /// every move while one is down, no presses or drags of its views): a
    /// web view's page.
    fn raw(&self) -> bool {
        false
    }

    /// A wheel or touchpad scroll at `(x, y)` (item coordinates): for a
    /// [`Hosted::raw`] item under the pointer, or any other item of the
    /// view under it (a native component); true when it took it (else the
    /// scroll views around it get it).
    fn wheel(&self, x: f32, y: f32, event: &crate::input::WheelEvent) -> bool {
        let _ = (x, y, event);
        false
    }

    /// The keyboard focus came to the item's view, a stop (`focusable`), the
    /// way `direction` says: an item with controls of its own (a native
    /// component's child window) gives one of them the focus. True when it
    /// did; the view holds NSH's focus either way.
    fn focus(&self, direction: nsh_core::FocusDirection) -> bool {
        let _ = direction;
        false
    }

    /// The keyboard focus left the item's view.
    fn blur(&self) {}

    /// True when this hosted item paints strictly within its hosted rectangle
    /// and does not manage a child HWND that needs placement clears (`placed`
    /// while out of sight): off-screen culling, partial-damage skipping, and
    /// [`crate::render::drawn_area`] can treat it like ordinary view content.
    fn clips_to_bounds(&self) -> bool {
        false
    }

    /// True for surface-level system or dev overlays hosted on a root view
    /// (alerts, dev error/reload overlays) that stay interactive even if the
    /// host view sets `pointerEvents: "box-only"`.
    fn bypasses_box_only(&self) -> bool {
        false
    }
}

/// An item a view hosts at `rect` (view coordinates).
#[derive(Clone)]
pub(crate) struct Native {
    /// The item.
    pub(crate) item: Rc<dyn Hosted>,
    /// Where it goes.
    pub(crate) rect: Bounds<Points>,
}

/// Everything the mounter set on one view.
pub(crate) struct ViewState {
    /// Node id.
    pub(crate) id: NodeId,
    /// What it is.
    pub(crate) kind: ViewKind,
    /// Frame in the parent (points).
    pub(crate) frame: Bounds<Points>,
    /// Visual style.
    pub(crate) style: Box<ViewStyle>,
    /// Native animation values.
    pub(crate) anim: AnimValues,
    /// Events JS listens to.
    pub(crate) events: EventMask,
    /// Touch, accessibility and test properties.
    pub(crate) props: Box<ViewProps>,
    /// States to report (`TrackStates`), and the current ones.
    pub(crate) tracked: u16,
    /// Current interaction states (pressed, hovered, focused).
    pub(crate) states: u16,
    /// Extra translation (sticky list cells, screen transitions).
    pub(crate) shift: (f32, f32),
    /// Extra opacity (press feedback, screen and modal transitions).
    pub(crate) fade: f32,
    /// Not drawn and not hit (screens below the top one of a stack).
    pub(crate) concealed: bool,
    /// Place in the logical tree order (`MountItem::TreeOrder`): Tab goes
    /// through siblings in it, not in their paint order, which `zIndex`
    /// changes (#6276).
    pub(crate) tree_order: usize,
    /// Scroll state (scroll views).
    pub(crate) scroll: Option<ScrollState>,
    /// Text content (text views).
    pub(crate) text: Option<crate::text::DrawnText>,
    /// Image content (image views).
    pub(crate) image: Option<crate::image::ImageState>,
    /// Canvas content.
    pub(crate) canvas: Option<crate::canvas::CanvasState>,
    /// What a shader draws under the content and children
    /// ([`crate::shader`]).
    pub(crate) shader: Option<crate::shader::ShaderState>,
    /// What a GPU view's renderer draws under the content and children
    /// ([`crate::gpu_view`]).
    pub(crate) gpu: Option<Box<crate::gpu_view::GpuState>>,
    /// Text field (input views).
    pub(crate) input: Option<Rc<crate::text_input::InputState>>,
    /// Hosted items, drawn above the children.
    pub(crate) natives: Vec<Native>,
    /// The area descendants cover outside the bounds (`MountItem::Overflow`):
    /// hit testing looks there too.
    pub(crate) overflow: Option<Bounds<Points>>,
    /// Running layout / style transitions and keyframes.
    pub(crate) live: Option<Box<crate::transition::Live>>,
    /// What accessibility last exposed.
    pub(crate) access: crate::access::Applied,
}

impl ViewState {
    fn new(id: NodeId, kind: ViewKind) -> Self {
        ViewState {
            id,
            kind,
            frame: Bounds::default(),
            style: Box::default(),
            anim: AnimValues::default(),
            events: EventMask::default(),
            props: Box::default(),
            tracked: 0,
            states: 0,
            shift: (0.0, 0.0),
            fade: 1.0,
            concealed: false,
            tree_order: usize::MAX,
            // Its children are drawn, hit and exposed through the zoom
            // ([`ViewState::child_place`]).
            scroll: matches!(kind, ViewKind::Scroll).then(|| {
                let mut s = ScrollState::default();
                s.can_zoom = true;
                s
            }),
            text: None,
            image: None,
            canvas: None,
            shader: None,
            gpu: None,
            input: None,
            natives: Vec::new(),
            overflow: None,
            live: None,
            access: Default::default(),
        }
    }

    /// The opacity it is drawn with.
    pub(crate) fn opacity(&self) -> f32 {
        let live = self.live.as_ref().map_or(1.0, |l| l.opacity());
        self.anim.opacity.unwrap_or(self.style.opacity) * self.fade * live
    }

    /// True when any hosted item on this view may paint outside its hosted
    /// rectangle or requires placement updates even when clipped/off-screen.
    pub(crate) fn has_unclipped_natives(&self) -> bool {
        self.natives.iter().any(|n| !n.item.clips_to_bounds())
    }

    /// Its borders, with an animated color.
    pub(crate) fn borders(&self) -> nsh_core::Borders {
        let mut b = self.style.borders;
        if let Some(c) = self.anim.border_color {
            b.colors = [c; 4];
        }
        b
    }

    /// Its background color, animated or not.
    pub(crate) fn background(&self) -> nsh_core::Color {
        self.anim.background.unwrap_or(self.style.background_color)
    }

    /// The corner radii (top left, top right, bottom right, bottom left),
    /// clamped as CSS clamps them to the box.
    pub(crate) fn radii(&self) -> nsh_core::CornerRadii {
        self.style.radii().fit(self.frame.size)
    }

    /// True if its children are clipped to its rounded bounds: by its
    /// `overflow`, its kind, or a shared element's move
    /// ([`nsh_core::transition::Live::clips_content`]).
    pub(crate) fn clips(&self) -> bool {
        self.style.overflow_hidden
            || matches!(
                self.kind,
                ViewKind::Scroll | ViewKind::Image | ViewKind::Stack | ViewKind::Input
            )
            || self.live.as_ref().is_some_and(|l| l.clips_content())
    }

    /// While a shared element's move scales its children
    /// ([`nsh_core::transition::Live::content_scale`]): their scale and
    /// where their top left corner goes, at its current frame.
    pub(crate) fn content_scale(&self) -> Option<(f32, nsh_core::geometry::Point<Points>)> {
        self.live.as_ref()?.content_scale(self.frame.size)
    }

    /// Its transform (static entries, overridden by animated ones) around
    /// its transform origin, or `None` when it has none.
    pub(crate) fn transform(&self) -> Option<Mat4> {
        let t = &self.style.transform;
        let animated = self.anim.transform.iter().any(Option::is_some);
        let extra = self.live.as_ref().and_then(|l| l.extra());
        if extra.is_none() && (t.ops().is_empty() || (!animated && t.is_identity())) {
            return None;
        }
        let (w, h) = (self.frame.size.width.0, self.frame.size.height.0);
        let o = self.style.transform_origin;
        let at = |l: DefiniteLength, side: f32| {
            l.to_points(AbsoluteLength::Points(Points(side)), REM_SIZE)
                .0
        };
        let (ox, oy, oz) = (at(o.x, w), at(o.y, h), o.z.0);
        let mut m = Mat4::new().translate_3d(ox, oy, oz);
        for (i, op) in t.ops().iter().enumerate() {
            let v = self.anim.transform[i].unwrap_or(op.value);
            m = match op.kind {
                TransformKind::TranslateX => m.translate(v, 0.0),
                TransformKind::TranslateY => m.translate(0.0, v),
                TransformKind::TranslateXFraction => m.translate(v * w, 0.0),
                TransformKind::TranslateYFraction => m.translate(0.0, v * h),
                TransformKind::Scale => m.scale(v, v),
                TransformKind::ScaleX => m.scale(v, 1.0),
                TransformKind::ScaleY => m.scale(1.0, v),
                TransformKind::Rotate => m.rotate(v),
                TransformKind::RotateX => m.rotate_x(v),
                TransformKind::RotateY => m.rotate_y(v),
                TransformKind::SkewX => m.skew(v, 0.0),
                TransformKind::SkewY => m.skew(0.0, v),
                TransformKind::Perspective => m.perspective(v),
            };
        }
        if let Some(extra) = extra {
            m = crate::transition::apply_extra(extra, m, h);
        }
        Some(m.translate_3d(-ox, -oy, -oz))
    }

    /// Where a child at `frame` (with its `shift`) goes in this view's
    /// coordinates: its frame's origin, less the scroll offset, mirrored in
    /// a right-to-left list; in a zoomed scroll view, where its zoomed
    /// origin shows ([`ViewState::child_scale`]).
    pub(crate) fn child_origin(&self, frame: Bounds<Points>, shift: (f32, f32)) -> (f32, f32) {
        if let Some(s) = self.scroll.as_ref().filter(|s| s.zooms() || s.zoom != 1.0) {
            let at = nsh_core::geometry::point(
                frame.origin.x + Points(shift.0),
                frame.origin.y + Points(shift.1),
            );
            let p = s.to_viewport(self.frame.size, at);
            return (p.x.0, p.y.0);
        }
        let (sx, sy) = self.scroll.as_ref().map_or((0.0, 0.0), |s| {
            let o = s.origin();
            (o.x.0, o.y.0)
        });
        let mut x = frame.origin.x.0 - sx + shift.0;
        if self.scroll.as_ref().is_some_and(|s| s.mirrored) {
            x = self.frame.size.width.0 - x - frame.size.width.0;
        }
        (x, frame.origin.y.0 - sy + shift.1)
    }

    /// How much the children are scaled: a zoomed scroll view's zoom, 1
    /// for any other view.
    pub(crate) fn child_scale(&self) -> f32 {
        self.scroll.as_ref().map_or(1.0, |s| s.zoom)
    }

    /// The transform from a child's coordinates to this view's, before
    /// the child's own transform: its place ([`ViewState::child_origin`])
    /// and the zoom ([`ViewState::child_scale`]).
    pub(crate) fn child_place(&self, frame: Bounds<Points>, shift: (f32, f32)) -> Mat4 {
        let (x, y) = self.child_origin(frame, shift);
        let place = Mat4::new().translate(x, y);
        let place = match self.child_scale() {
            1.0 => place,
            z => place.scale(z, z),
        };
        self.scale_content(place)
    }

    /// The transform from `child`'s coordinates to this view's: its place
    /// ([`ViewState::child_place`]) and its own transform.
    pub(crate) fn child_matrix(&self, child: &ViewState) -> Mat4 {
        let place = self.child_place(child.frame, child.shift);
        match child.transform() {
            Some(t) => Mat4::mul(&t, &place),
            None => place,
        }
    }

    /// `m`, a child's place in its coordinates, then the scale a shared
    /// element's move draws its children at ([`Self::content_scale`]):
    /// drawing and hit testing both go through [`Self::child_place`].
    pub(crate) fn scale_content(&self, m: Mat4) -> Mat4 {
        match self.content_scale() {
            Some((k, at)) => m.then(&Mat4::new().translate(at.x.0, at.y.0).scale(k, k)),
            None => m,
        }
    }
}

/// What changed in a root's tree and must be redrawn.
pub(crate) enum InvalidateTarget<'a> {
    /// Redraw the whole window.
    All,
    /// Redraw `view` and its subtree.
    View(&'a NshView),
    /// Redraw `rect` (in `view`'s local coordinates).
    ViewRect(&'a NshView, Bounds<Points>),
    /// Redraw a detached subtree's previously painted rectangle (in window
    /// DIPs), snapshotted before unlinking so a subsequent move/paint in
    /// another window cannot overwrite it.
    DetachedRect(WindowRect),
}

/// Called with what changed in a root's tree so its owning surface or window
/// records damage and schedules a paint.
pub(crate) type Invalidate = Rc<dyn Fn(InvalidateTarget<'_>)>;

/// A rectangle in the window's DIPs (points).
pub(crate) type WindowRect = windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

struct Node {
    state: RefCell<ViewState>,
    parent: RefCell<Weak<Node>>,
    children: RefCell<Vec<NshView>>,
    /// Set on a surface's root only.
    invalidate: RefCell<Option<Invalidate>>,
    /// The window root id whose dirty queue currently holds this view, if any.
    queued_in: Cell<Option<NodeId>>,
    /// The window root id this view was most recently detached from via
    /// [`NshView::unparent`], cleared on next insertion so a separate
    /// `Remove(A) -> Insert(B)` move invalidates destination root B whole.
    detached_from: Cell<Option<NodeId>>,
    /// Where the window's last frame painted it (not its children), clipped
    /// to what was visible: the area to draw again when it changes.
    painted: Cell<Option<WindowRect>>,
    /// It or a view in its subtree may hold a `painted` record: false
    /// only when none does, so walks for the records stop here.
    painted_below: Cell<bool>,
    /// The newest change in it or what it holds ([`NshView::changes`]).
    changes: Cell<u64>,
    /// The newest visual/content change inside it (excluding pure 2D
    /// translations of this node itself), used to validate a motion-scoped
    /// subtree cache in O(1).
    content_changes: Cell<u64>,
    /// Last blitted window bounds while this node holds an active motion-cache
    /// bitmap, so descendants that mutate or detach mid-slide keep full screen
    /// damage even after their own `painted` records were cleared.
    cached_painted: Cell<Option<WindowRect>>,
    /// Non-zero while imperative `Animator` updates translate this node in 2D
    /// without changing other animated properties.
    anim_translating: Cell<u8>,
    /// Fast-path flag: true only while this node has an entry in the
    /// thread-local motion cache.
    has_motion_cache: Cell<bool>,
    /// Scroll views in this subtree, including this view. Nested bars
    /// follow a parent that scrolled without walking the other children.
    scrolls: Cell<u32>,
}

thread_local! {
    /// The last change stamped on the views ([`NshView::changed`]).
    static CHANGES: Cell<u64> = const { Cell::new(0) };
    /// Monotonic stamp bumped on every mutable view state borrow or tree link
    /// change, used by UIA navigation caching to avoid stale sibling orders.
    static STATE_STAMP: Cell<u64> = const { Cell::new(0) };
}

/// The newest change stamp: a picture taken now holds every change up to
/// it ([`NshView::changes`]).
pub(crate) fn change_stamp() -> u64 {
    CHANGES.with(Cell::get)
}

/// The newest view-state / tree-structure stamp for read-only caches.
pub(crate) fn state_stamp() -> u64 {
    STATE_STAMP.with(Cell::get)
}

/// Bumps [`state_stamp`].
pub(crate) fn bump_state_stamp() {
    STATE_STAMP.with(|s| s.set(s.get().wrapping_add(1)));
}

/// A change stamp newer than every one before ([`NshView::changed`],
/// [`crate::surface::Surface::invalidate`]).
pub(crate) fn next_change_stamp() -> u64 {
    CHANGES.with(|c| {
        c.set(c.get() + 1);
        c.get()
    })
}

/// The smallest rectangle holding `a` and `b`.
pub(crate) fn union(a: &WindowRect, b: &WindowRect) -> WindowRect {
    WindowRect {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

/// The view of one node (a cheap, reference-counted handle).
#[derive(Clone)]
pub(crate) struct NshView(Rc<Node>);

impl PartialEq for NshView {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for NshView {}

impl std::fmt::Debug for NshView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0.state.try_borrow() {
            Ok(s) => write!(f, "NshView({} {:?})", s.id, s.kind),
            Err(_) => f.write_str("NshView(..)"),
        }
    }
}

/// A view that does not keep its node alive ([`NshView::downgrade`]).
#[derive(Clone)]
pub(crate) struct WeakView(Weak<Node>);

impl WeakView {
    /// The view, while its node lives.
    pub(crate) fn upgrade(&self) -> Option<NshView> {
        self.0.upgrade().map(NshView)
    }

    /// True when this weak handle refers to `view`'s node.
    pub(crate) fn ptr_eq(&self, view: &NshView) -> bool {
        std::ptr::eq(self.0.as_ptr(), Rc::as_ptr(&view.0))
    }

    /// True while the referenced node still has at least one strong handle.
    pub(crate) fn is_alive(&self) -> bool {
        self.0.strong_count() > 0
    }
}

impl NshView {
    /// Stable pointer identity of this view's node for O(1) damage-set
    /// deduplication without borrowing [`ViewState`].
    pub(crate) fn ptr_id(&self) -> usize {
        Rc::as_ptr(&self.0) as usize
    }

    /// A handle that does not keep the node alive (callbacks the node's
    /// own state holds).
    pub(crate) fn downgrade(&self) -> WeakView {
        WeakView(Rc::downgrade(&self.0))
    }

    /// A new, detached view of node `id`.
    pub(crate) fn new(id: NodeId, kind: ViewKind) -> Self {
        NshView(Rc::new(Node {
            state: RefCell::new(ViewState::new(id, kind)),
            parent: RefCell::new(Weak::new()),
            children: RefCell::new(Vec::new()),
            invalidate: RefCell::new(None),
            queued_in: Cell::new(None),
            detached_from: Cell::new(None),
            painted: Cell::new(None),
            painted_below: Cell::new(false),
            changes: Cell::new(0),
            content_changes: Cell::new(0),
            cached_painted: Cell::new(None),
            anim_translating: Cell::new(0),
            has_motion_cache: Cell::new(false),
            scrolls: Cell::new(u32::from(kind == ViewKind::Scroll)),
        }))
    }

    /// Its state.
    pub(crate) fn state(&self) -> Ref<'_, ViewState> {
        self.0.state.borrow()
    }

    /// Its state, to change. Call [`NshView::changed`] or
    /// [`NshView::moved`] afterwards.
    pub(crate) fn state_mut(&self) -> RefMut<'_, ViewState> {
        bump_state_stamp();
        self.0.state.borrow_mut()
    }

    /// Its state, if it is not borrowed mutably right now.
    pub(crate) fn try_state(&self) -> Option<Ref<'_, ViewState>> {
        self.0.state.try_borrow().ok()
    }

    /// Its state to change, unless an outer UI callback still borrows it.
    pub(crate) fn try_state_mut(&self) -> Option<RefMut<'_, ViewState>> {
        let guard = self.0.state.try_borrow_mut().ok()?;
        bump_state_stamp();
        Some(guard)
    }

    /// Node id.
    pub(crate) fn id(&self) -> NodeId {
        self.state().id
    }

    /// Kind.
    pub(crate) fn kind(&self) -> ViewKind {
        self.state().kind
    }

    /// Makes this view a surface's root: changes anywhere in its tree call
    /// `invalidate`.
    pub(crate) fn set_invalidate(&self, invalidate: Invalidate) {
        bump_state_stamp();
        *self.0.invalidate.borrow_mut() = Some(invalidate);
    }

    /// It no longer roots a surface's tree ([`Self::set_invalidate`]).
    pub(crate) fn clear_invalidate(&self) {
        bump_state_stamp();
        self.0.invalidate.borrow_mut().take();
    }

    /// Something it or its subtree draws changed: its surface draws that
    /// again (if it is in one), and it and the views it is in hold a newer
    /// change ([`Self::changes`]: a shader picturing them takes them again).
    pub(crate) fn changed(&self) {
        self.changed_in(None);
    }

    /// Part of what it draws changed (`rect`, in its own coordinates, y
    /// down): only that is drawn again (a canvas's animated values).
    pub(crate) fn changed_rect(&self, rect: Bounds<Points>) {
        self.changed_in(Some(rect));
    }

    /// It changed in `rect` (all of it without one).
    fn changed_in(&self, rect: Option<Bounds<Points>>) {
        let stamp = next_change_stamp();
        let mut node = self.0.clone();
        loop {
            node.changes.set(stamp);
            node.content_changes.set(stamp);
            if let Some(area) = node.cached_painted.get() {
                let merged = match self.0.painted.get() {
                    Some(own) => union(&own, &area),
                    None => area,
                };
                self.set_painted(Some(merged));
            }
            let parent = node.parent.borrow().upgrade();
            match parent {
                Some(p) => node = p,
                None => break,
            }
        }
        let root_id = node.state.borrow().id;
        if self.0.queued_in.get() == Some(root_id) {
            return;
        }
        let invalidate = node.invalidate.borrow().clone();
        if let Some(f) = invalidate {
            match rect {
                Some(rect) => f(InvalidateTarget::ViewRect(self, rect)),
                None => f(InvalidateTarget::View(self)),
            }
        }
    }

    /// Only this view's 2D translation changed (size, visual style, and
    /// subtree content are unchanged): stamps `changes` on `self` and all
    /// ancestors, stamps `content_changes` only on strict ancestors, and
    /// queues a redraw.
    pub(crate) fn moved_translation_only(&self) {
        let stamp = next_change_stamp();
        self.0.changes.set(stamp);
        let mut node = self.0.clone();
        loop {
            let parent = node.parent.borrow().upgrade();
            match parent {
                Some(p) => {
                    p.changes.set(stamp);
                    p.content_changes.set(stamp);
                    if let Some(area) = p.cached_painted.get() {
                        let merged = match self.0.painted.get() {
                            Some(own) => union(&own, &area),
                            None => area,
                        };
                        self.set_painted(Some(merged));
                    }
                    node = p;
                }
                None => break,
            }
        }
        let root_id = node.state.borrow().id;
        if self.0.queued_in.get() == Some(root_id) {
            return;
        }
        let invalidate = node.invalidate.borrow().clone();
        if let Some(f) = invalidate {
            f(InvalidateTarget::View(self));
        }
    }

    /// Draws again what it draws itself (a shader's own frame): a change
    /// of what the views it is in hold, not of what it holds (a shader
    /// picturing its children does not take them again for its own frame).
    pub(crate) fn redraw(&self) {
        let stamp = next_change_stamp();
        self.0.content_changes.set(stamp);
        let mut node = self.0.clone();
        loop {
            let parent = node.parent.borrow().upgrade();
            match parent {
                Some(p) => {
                    p.changes.set(stamp);
                    p.content_changes.set(stamp);
                    if let Some(area) = p.cached_painted.get() {
                        let merged = match self.0.painted.get() {
                            Some(own) => union(&own, &area),
                            None => area,
                        };
                        self.set_painted(Some(merged));
                    }
                    node = p;
                }
                None => break,
            }
        }
        let root_id = node.state.borrow().id;
        if self.0.queued_in.get() == Some(root_id) {
            return;
        }
        let invalidate = node.invalidate.borrow().clone();
        if let Some(f) = invalidate {
            f(InvalidateTarget::View(self));
        }
    }

    /// The stamp of the newest change in it or what it holds
    /// ([`change_stamp`] when it was made).
    pub(crate) fn changes(&self) -> u64 {
        self.0.changes.get()
    }

    /// Records which window root's dirty queue holds this view (`None`: none).
    pub(crate) fn set_queued_in(&self, root: Option<NodeId>) {
        self.0.queued_in.set(root);
    }

    /// The stamp of the newest content/appearance change in it or its
    /// descendants (unaffected by [`Self::moved_translation_only`] on `self`).
    pub(crate) fn content_changes(&self) -> u64 {
        self.0.content_changes.get()
    }

    /// Records or clears the last blitted window bounds of an active motion
    /// cache on this view.
    pub(crate) fn set_cached_painted(&self, rect: Option<WindowRect>) {
        self.0.cached_painted.set(rect);
    }

    /// Remaining frames of imperative `Animator` pure-2D translation tracking.
    pub(crate) fn anim_translating(&self) -> u8 {
        self.0.anim_translating.get()
    }

    /// Updates imperative `Animator` pure-2D translation tracking.
    pub(crate) fn set_anim_translating(&self, count: u8) {
        self.0.anim_translating.set(count);
    }

    /// True while this view holds an entry in the thread-local motion cache.
    pub(crate) fn has_motion_cache(&self) -> bool {
        self.0.has_motion_cache.get()
    }

    /// Marks whether this view holds an entry in the thread-local motion cache.
    pub(crate) fn set_has_motion_cache(&self, active: bool) {
        self.0.has_motion_cache.set(active);
    }

    /// The window root id whose dirty queue holds this view, if any.
    pub(crate) fn queued_in(&self) -> Option<NodeId> {
        self.0.queued_in.get()
    }

    /// Whether it is queued on `root_id`'s list of changed views.
    pub(crate) fn is_queued_in(&self, root_id: NodeId) -> bool {
        self.0.queued_in.get() == Some(root_id)
    }

    /// True when `self` is `root` or a descendant of `root`. Walks parent
    /// pointers by `Rc::ptr_eq` without borrowing any `ViewState` so draining
    /// one root's stale dirty entries can never panic on another root's borrow.
    pub(crate) fn is_under(&self, root: &NshView) -> bool {
        let mut node = self.0.clone();
        loop {
            if Rc::ptr_eq(&node, &root.0) {
                return true;
            }
            let parent = node.parent.borrow().upgrade();
            match parent {
                Some(p) => node = p,
                None => return false,
            }
        }
    }

    /// Records where the window's frame painted it.
    pub(crate) fn set_painted(&self, rect: Option<WindowRect>) {
        self.0.painted.set(rect);
        if rect.is_some() {
            self.mark_painted_below();
        }
    }

    /// It and the views it is in may hold a record ([`Self::set_painted`]).
    fn mark_painted_below(&self) {
        let mut node = self.0.clone();
        while !node.painted_below.replace(true) {
            let parent = node.parent.borrow().upgrade();
            match parent {
                Some(p) => node = p,
                None => break,
            }
        }
    }

    /// Forgets where it and its subtree were painted: a frame left them
    /// out (hidden, out of sight), so no record of theirs stands for what
    /// is on screen any more. Their old area was drawn again by the change
    /// that left them out; kept, it would be drawn again with every later
    /// change of a view around them.
    pub(crate) fn forget_painted(&self) {
        if self.0.has_motion_cache.get() {
            crate::render::drop_view_motion_cache(self);
        }
        if !self.0.painted_below.replace(false) {
            return;
        }
        self.0.painted.set(None);
        for child in self.0.children.borrow().iter() {
            child.forget_painted();
        }
    }

    /// Forgets where this view's descendants were painted while keeping this
    /// view's own `painted` record intact.
    pub(crate) fn forget_children_painted(&self) {
        for child in self.0.children.borrow().iter() {
            child.forget_painted();
        }
    }

    /// Where the window's last frames painted it and its subtree, as one
    /// rectangle (`None`: nowhere).
    pub(crate) fn painted_subtree(&self) -> Option<WindowRect> {
        if !self.0.painted_below.get() {
            return None;
        }
        let mut area = self.0.painted.get();
        for child in self.0.children.borrow().iter() {
            if let Some(b) = child.painted_subtree() {
                area = Some(match area {
                    Some(a) => union(&a, &b),
                    None => b,
                });
            }
        }
        if area.is_none() {
            self.0.painted_below.set(false);
        }
        area
    }

    /// Its frame, transform or shift changed.
    pub(crate) fn moved(&self) {
        self.changed();
    }

    /// True when it is in a tree with a surface (its root draws).
    pub(crate) fn attached(&self) -> bool {
        let mut node = self.0.clone();
        loop {
            let parent = node.parent.borrow().upgrade();
            match parent {
                Some(p) => node = p,
                None => break,
            }
        }
        node.invalidate.borrow().is_some()
    }

    /// Whether it is in the subtree of an overlay the platform shows beyond
    /// its root view ([`nsh_core::ViewProps::beyond_root`]): that overlay's
    /// popup window draws it ([`crate::popup`]), not the window its tree is
    /// in.
    ///
    /// Every change of a view asks this ([`crate::surface::Damage::view`]):
    /// while the thread shows no popup it answers at once, and otherwise
    /// walks up as [`Self::changed`] does.
    pub(crate) fn in_popup(&self) -> bool {
        if !crate::popup::any_open() {
            return false;
        }
        if self.0.state.borrow().props.beyond_root {
            return true;
        }
        let mut parent = self.0.parent.borrow().upgrade();
        while let Some(node) = parent {
            if node.state.borrow().props.beyond_root {
                return true;
            }
            parent = node.parent.borrow().upgrade();
        }
        false
    }

    /// The view's parent view, if it is attached to one.
    pub(crate) fn parent_view(&self) -> Option<NshView> {
        self.0.parent.borrow().upgrade().map(NshView)
    }

    /// Its child views, bottom to top.
    pub(crate) fn child_views(&self) -> Vec<NshView> {
        self.0.children.borrow().clone()
    }

    /// Calls `f` with its children, bottom to top, without copying them
    /// (`f` must not change this view's children).
    pub(crate) fn with_children<R>(&self, f: impl FnOnce(&[NshView]) -> R) -> R {
        f(&self.0.children.borrow())
    }

    /// Moves every direct child matching `is_target` to the end of `self`'s
    /// child list in one O(N) pass, preserving the relative order of both
    /// matching and non-matching children. Does nothing when matching children
    /// are already a contiguous suffix.
    pub(crate) fn move_children_to_end(&self, mut is_target: impl FnMut(&NshView) -> bool) {
        let moved = {
            let mut children = self.0.children.borrow_mut();
            let mut first_target = None;
            let mut needs_reorder = false;
            for (i, child) in children.iter().enumerate() {
                if is_target(child) {
                    if first_target.is_none() {
                        first_target = Some(i);
                    }
                } else if first_target.is_some() {
                    needs_reorder = true;
                    break;
                }
            }
            if !needs_reorder {
                false
            } else {
                let start = first_target.unwrap();
                let mut targets = Vec::new();
                let mut write = start;
                for read in start..children.len() {
                    if is_target(&children[read]) {
                        targets.push(children[read].clone());
                    } else {
                        if write != read {
                            children.swap(write, read);
                        }
                        write += 1;
                    }
                }
                children.truncate(write);
                children.extend(targets);
                true
            }
        };
        if moved {
            self.changed();
        }
    }

    /// Calls `f` with its children in the order Tab and screen readers go
    /// through them: a scroll view's, and a list's in its parent's viewport
    /// (`ViewProps::screen_order`), as they are on screen (a list's
    /// recycled cells are not in their rows' order in the tree:
    /// [`nsh_core::scroll::reading_order`]), any other view's in tree order
    /// (`ViewState::tree_order`), whatever their `zIndex`.
    pub(crate) fn with_children_in_reading_order<R>(&self, f: impl FnOnce(&[NshView]) -> R) -> R {
        let sorted = self.try_state().and_then(|s| {
            let axis = match &s.scroll {
                Some(scroll) if scroll.horizontal => nsh_core::geometry::Axis::Horizontal,
                Some(_) => nsh_core::geometry::Axis::Vertical,
                None => s.props.screen_order?,
            };
            let mut kids = self.child_views();
            nsh_core::scroll::reading_order(axis, &mut kids, |v| {
                v.try_state()
                    .map_or_else(Default::default, |s| s.frame.origin)
            });
            Some(kids)
        });
        match sorted {
            Some(kids) => f(&kids),
            None => self.with_children(|kids| {
                // Paint order, which `zIndex` changes; Tab follows the
                // tree's (#6276).
                let order = |v: &NshView| v.try_state().map_or(usize::MAX, |s| s.tree_order);
                if kids.windows(2).all(|w| order(&w[0]) <= order(&w[1])) {
                    return f(kids);
                }
                let mut kids = kids.to_vec();
                kids.sort_by_key(order);
                f(&kids)
            }),
        }
    }

    /// The attached root node of this view, if its tree is rooted on a window.
    fn attached_root_node(&self) -> Option<Rc<Node>> {
        let mut node = self.0.clone();
        loop {
            let parent = node.parent.borrow().upgrade();
            match parent {
                Some(p) => node = p,
                None => {
                    let attached = node.invalidate.borrow().is_some();
                    return attached.then_some(node);
                }
            }
        }
    }

    /// Inserts this view into `parent`, below `before` (on top when `None`
    /// or not a child of `parent`). Detaches it from its old parent first.
    pub(crate) fn insert_before(&self, parent: &NshView, before: Option<&NshView>) {
        bump_state_stamp();
        let old_root = self.attached_root_node();
        let new_root = parent.attached_root_node();
        let new_root_id = new_root.as_ref().map(|n| n.state.borrow().id);
        let direct_cross_root = match (&old_root, &new_root) {
            (Some(old), Some(new)) => !Rc::ptr_eq(old, new),
            _ => false,
        };
        // Also detect separate `Remove(A)` -> `Insert(B)` moves where `self`
        // was detached from root A (either recorded via `detached_from` or
        // still queued in A) and is now inserted into a different root B.
        let prev_root = self
            .0
            .detached_from
            .get()
            .or_else(|| self.0.queued_in.get());
        let deferred_cross_root = !direct_cross_root
            && new_root_id.is_some()
            && prev_root.is_some_and(|prev| Some(prev) != new_root_id);
        if direct_cross_root {
            // Stamp the entire former ancestor chain so any shader effect
            // picturing its children in the old window sees the removal, then
            // invalidate the old root whole (clearing its queue).
            let stamp = next_change_stamp();
            let mut ancestor = self.0.clone();
            loop {
                ancestor.changes.set(stamp);
                ancestor.content_changes.set(stamp);
                let next = ancestor.parent.borrow().upgrade();
                match next {
                    Some(p) => ancestor = p,
                    None => break,
                }
            }
            crate::render::clear_subtree_motion_caches(self);
            if let Some(old) = &old_root
                && let Some(f) = old.invalidate.borrow().clone()
            {
                f(InvalidateTarget::All);
            }
            let prev_parent = self.0.parent.replace(Weak::new()).upgrade();
            if let Some(prev_parent) = prev_parent {
                prev_parent.children.borrow_mut().retain(|c| c != self);
                NshView(prev_parent).track_scrolls(self.scroll_count(), false);
            }
            self.forget_painted();
            self.0.queued_in.set(None);
            self.0.detached_from.set(None);
        } else {
            self.unparent();
        }
        self.0.detached_from.set(None);
        *self.0.parent.borrow_mut() = Rc::downgrade(&parent.0);
        let mut children = parent.0.children.borrow_mut();
        let at = before
            .and_then(|b| children.iter().position(|c| c == b))
            .unwrap_or(children.len());
        children.insert(at, self.clone());
        drop(children);
        parent.track_scrolls(self.scroll_count(), true);
        // Its records count in its new parent's.
        if self.0.painted_below.get() {
            parent.mark_painted_below();
        }
        if new_root.is_some() {
            crate::shader::attached(self);
        }
        if direct_cross_root || deferred_cross_root {
            if let Some(new) = &new_root {
                let stamp = next_change_stamp();
                let mut node = self.0.clone();
                loop {
                    node.changes.set(stamp);
                    node.content_changes.set(stamp);
                    let parent = node.parent.borrow().upgrade();
                    match parent {
                        Some(p) => node = p,
                        None => break,
                    }
                }
                if let Some(f) = new.invalidate.borrow().clone() {
                    f(InvalidateTarget::All);
                }
            }
        } else {
            // Where it draws now (its parent draws nothing new of its own).
            self.changed();
        }
    }

    /// Takes this view out of its parent.
    pub(crate) fn unparent(&self) {
        bump_state_stamp();
        // Snapshot the subtree's old painted rectangle directly into the old
        // root's damage queue BEFORE unlinking (and before clearing `painted`),
        // so a subsequent `Insert(B)` + paint in another window cannot
        // overwrite `painted` before the old root drains its damage.
        if self.parent_view().is_some() {
            let mut old_painted = self.painted_subtree();
            let has_natives = self.subtree_has_natives();
            let stamp = next_change_stamp();
            let mut shader_ancestors = Vec::new();
            let mut node = self.0.clone();
            loop {
                node.changes.set(stamp);
                node.content_changes.set(stamp);
                if let Some(area) = node.cached_painted.get() {
                    old_painted = Some(match old_painted {
                        Some(own) => union(&own, &area),
                        None => area,
                    });
                }
                let parent = node.parent.borrow().upgrade();
                match parent {
                    Some(p) => {
                        if p.state.borrow().shader.is_some() {
                            shader_ancestors.push(NshView(p.clone()));
                        }
                        node = p;
                    }
                    None => break,
                }
            }
            let invalidate = node.invalidate.borrow().clone();
            let old_root_id = invalidate.is_some().then(|| node.state.borrow().id);
            self.forget_painted();
            if let Some(root_id) = old_root_id {
                self.0.detached_from.set(Some(root_id));
                if self.0.queued_in.get() == Some(root_id) {
                    self.0.queued_in.set(None);
                }
            }
            if let Some(f) = invalidate {
                // Unclipped hosted items can paint beyond `old_painted`, so
                // detaching any subtree with hosted items invalidates the
                // source root whole. Unpainted non-native views need no
                // detached damage entry at all.
                if has_natives {
                    f(InvalidateTarget::All);
                } else if let Some(rect) = old_painted {
                    f(InvalidateTarget::DetachedRect(rect));
                }
                for ancestor in &shader_ancestors {
                    f(InvalidateTarget::View(ancestor));
                }
            }
        }
        crate::render::clear_subtree_motion_caches(self);
        let parent = self.0.parent.replace(Weak::new()).upgrade();
        if let Some(parent) = parent {
            parent.children.borrow_mut().retain(|c| c != self);
            NshView(parent).track_scrolls(self.scroll_count(), false);
        }
    }

    /// Takes `children` out of `self` in a single pass ($O(N + K)$ instead of
    /// $O(K \cdot N)$), coalescing ancestor stamping and root invalidation into
    /// one walk up to the root.
    pub(crate) fn unparent_children(&self, children: &[NshView]) {
        if children.is_empty() {
            return;
        }
        if children.len() == 1 {
            if children[0].parent_view().as_ref() == Some(self) {
                children[0].unparent();
            }
            return;
        }
        let mut removed_ids =
            FxHashSet::with_capacity_and_hasher(children.len(), Default::default());
        let mut attached = Vec::with_capacity(children.len());
        for child in children {
            if child.parent_view().as_ref() == Some(self) && removed_ids.insert(child.ptr_id()) {
                attached.push(child);
            }
        }
        if attached.is_empty() {
            return;
        }
        bump_state_stamp();
        let mut old_painted = None;
        let mut has_natives = false;
        for child in &attached {
            if let Some(area) = child.painted_subtree() {
                old_painted = Some(match old_painted {
                    Some(acc) => union(&acc, &area),
                    None => area,
                });
            }
            if !has_natives && child.subtree_has_natives() {
                has_natives = true;
            }
        }
        let stamp = next_change_stamp();
        let mut shader_ancestors = Vec::new();
        let mut node = self.0.clone();
        loop {
            node.changes.set(stamp);
            node.content_changes.set(stamp);
            if let Some(area) = node.cached_painted.get() {
                old_painted = Some(match old_painted {
                    Some(own) => union(&own, &area),
                    None => area,
                });
            }
            if node.state.borrow().shader.is_some() {
                shader_ancestors.push(NshView(node.clone()));
            }
            let parent = node.parent.borrow().upgrade();
            match parent {
                Some(p) => node = p,
                None => break,
            }
        }
        let invalidate = node.invalidate.borrow().clone();
        let old_root_id = invalidate.is_some().then(|| node.state.borrow().id);
        let mut removed_scrolls = 0u32;
        for child in &attached {
            removed_scrolls += child.scroll_count();
            child.0.changes.set(stamp);
            child.0.content_changes.set(stamp);
            child.forget_painted();
            if let Some(root_id) = old_root_id {
                child.0.detached_from.set(Some(root_id));
                if child.0.queued_in.get() == Some(root_id) {
                    child.0.queued_in.set(None);
                }
            }
            crate::render::clear_subtree_motion_caches(child);
            child.0.parent.replace(Weak::new());
        }
        self.track_scrolls(removed_scrolls, false);
        if let Some(f) = invalidate {
            if has_natives {
                f(InvalidateTarget::All);
            } else if let Some(rect) = old_painted {
                f(InvalidateTarget::DetachedRect(rect));
            }
            for ancestor in &shader_ancestors {
                f(InvalidateTarget::View(ancestor));
            }
        }
        self.0
            .children
            .borrow_mut()
            .retain(|c| !removed_ids.contains(&c.ptr_id()));
    }

    /// Drops parent/child links and motion caches on a view that is already
    /// detached from any live root (used by `Mounter::clear` in $O(1)$ per view).
    pub(crate) fn clear_detached_links(&self) {
        bump_state_stamp();
        if self.has_motion_cache() {
            crate::render::drop_view_motion_cache(self);
        }
        self.0.parent.replace(Weak::new());
        self.0.children.borrow_mut().clear();
        self.0
            .scrolls
            .set(u32::from(self.kind() == ViewKind::Scroll));
    }

    fn track_scrolls(&self, count: u32, attached: bool) {
        if count == 0 {
            return;
        }
        let mut cur = Some(self.0.clone());
        while let Some(node) = cur {
            let current = node.scrolls.get();
            debug_assert!(attached || current >= count);
            node.scrolls.set(if attached {
                current + count
            } else {
                current.saturating_sub(count)
            });
            cur = node.parent.borrow().upgrade();
        }
    }

    /// Scroll views in this subtree, including this view.
    pub(crate) fn scroll_count(&self) -> u32 {
        self.0.scrolls.get()
    }

    fn subtree_has_natives(&self) -> bool {
        if !self.0.state.borrow().natives.is_empty() {
            return true;
        }
        self.0
            .children
            .borrow()
            .iter()
            .any(NshView::subtree_has_natives)
    }

    /// Hosts `item` at `rect` (or moves it there).
    pub(crate) fn set_native(&self, item: &Rc<dyn Hosted>, rect: Bounds<Points>) {
        {
            let mut s = self.state_mut();
            match s.natives.iter_mut().find(|n| Rc::ptr_eq(&n.item, item)) {
                Some(n) => n.rect = rect,
                None => s.natives.push(Native {
                    item: item.clone(),
                    rect,
                }),
            }
        }
        self.changed();
    }

    /// Moves `item` to the end of `self`'s hosted items (topmost in draw
    /// order and first in hit testing) without clearing its placement.
    #[cfg(feature = "dev")]
    pub(crate) fn raise_native(&self, item: &Rc<dyn Hosted>) {
        let moved = {
            let mut s = self.state_mut();
            let last = s.natives.len().saturating_sub(1);
            match s.natives.iter().position(|n| Rc::ptr_eq(&n.item, item)) {
                Some(i) if i < last => {
                    let native = s.natives.remove(i);
                    s.natives.push(native);
                    true
                }
                _ => false,
            }
        };
        if moved {
            self.changed();
        }
    }

    /// Stops hosting `item`.
    pub(crate) fn remove_native(&self, item: &Rc<dyn Hosted>) {
        self.state_mut()
            .natives
            .retain(|n| !Rc::ptr_eq(&n.item, item));
        item.placed(None);
        self.changed();
    }

    /// True when this view or any of its ancestors is hidden (`style.hidden`)
    /// or concealed (for example a screen below the top of a stack).
    #[cfg(feature = "dev")]
    pub(crate) fn is_hidden(&self) -> bool {
        let mut view = self.clone();
        loop {
            {
                let s = view.state();
                if s.style.hidden || s.concealed {
                    return true;
                }
            }
            match view.parent_view() {
                Some(p) => view = p,
                None => return false,
            }
        }
    }

    /// The transform from this view's coordinates to its root's (the
    /// window's content, points), or `None` when it is not attached.
    pub(crate) fn to_root(&self) -> Option<Mat4> {
        let mut m = Mat4::new();
        let mut view = self.clone();
        loop {
            let parent = view.parent_view();
            let s = view.state();
            let Some(parent) = parent else {
                drop(s);
                return self.attached_root(&view).then_some(m);
            };
            let local = parent.state().child_matrix(&s);
            drop(s);
            m = Mat4::mul(&m, &local);
            view = parent;
        }
    }

    /// The layout transform from this view's coordinates to its root's (the
    /// window's content, points), including frames, scroll offsets, sticky
    /// shifts, RTL mirroring, and zoom, but excluding CSS and animated
    /// transforms; `None` when it is not attached.
    #[cfg(feature = "dev")]
    pub(crate) fn to_root_layout(&self) -> Option<Mat4> {
        let mut m = Mat4::new();
        let mut view = self.clone();
        loop {
            let parent = view.parent_view();
            let s = view.state();
            let Some(parent) = parent else {
                drop(s);
                return self.attached_root(&view).then_some(m);
            };
            let local = parent.state().child_place(s.frame, s.shift);
            drop(s);
            m = Mat4::mul(&m, &local);
            view = parent;
        }
    }

    /// The transform from this view's coordinates to its owning window's
    /// client DIPs, including the root view's own transform (matching
    /// [`crate::render::draw_view`]), or `None` when not attached.
    pub(crate) fn to_window(&self) -> Option<Mat4> {
        let mut m = Mat4::new();
        let mut view = self.clone();
        loop {
            let parent = view.parent_view();
            let s = view.state();
            let Some(parent) = parent else {
                let root_t = s.transform();
                drop(s);
                if !self.attached_root(&view) {
                    return None;
                }
                return Some(match root_t {
                    Some(t) => Mat4::mul(&m, &t),
                    None => m,
                });
            };
            let local = parent.state().child_matrix(&s);
            drop(s);
            m = Mat4::mul(&m, &local);
            view = parent;
        }
    }

    /// The part of this view (its coordinates, an axis-aligned box) that
    /// the views clipping around it leave in sight: where a scroll view
    /// taller or wider than the scroll view it is in draws its indicator
    /// ([`ScrollState::thumb_within`]), so its bar stays in view. Its own
    /// bounds when nothing clips it.
    pub(crate) fn visible_bounds(&self) -> Bounds<Points> {
        let size = self.state().frame.size;
        let full = Bounds::new(Default::default(), size);
        let (mut left, mut top) = (0.0f32, 0.0f32);
        let (mut right, mut bottom) = (size.width.0, size.height.0);
        // This view's coordinates to `view`'s.
        let mut m = Mat4::new();
        let mut view = self.clone();
        while let Some(parent) = view.parent_view() {
            if view.state().props.beyond_root {
                break;
            }
            {
                let s = view.state();
                let local = parent.state().child_matrix(&s);
                m = Mat4::mul(&m, &local);
            }
            let clip = {
                let p = parent.state();
                p.clips()
                    .then_some((p.frame.size.width.0, p.frame.size.height.0))
            };
            if let Some((w, h)) = clip {
                let mut min = (f32::MAX, f32::MAX);
                let mut max = (f32::MIN, f32::MIN);
                for (cx, cy) in [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)] {
                    let Some((x, y)) = m.unproject(cx, cy) else {
                        return full;
                    };
                    min = (min.0.min(x), min.1.min(y));
                    max = (max.0.max(x), max.1.max(y));
                }
                left = left.max(min.0);
                top = top.max(min.1);
                right = right.min(max.0);
                bottom = bottom.min(max.1);
            }
            view = parent;
        }
        Bounds::new(
            nsh_core::geometry::point(Points(left), Points(top)),
            nsh_core::geometry::size(
                Points((right - left).max(0.0)),
                Points((bottom - top).max(0.0)),
            ),
        )
    }

    fn attached_root(&self, root: &NshView) -> bool {
        root.0.invalidate.borrow().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unparent_children_detaches_in_one_pass_and_unions_damage() {
        let root = NshView::new(0, ViewKind::View);
        let parent = NshView::new(1, ViewKind::View);
        parent.insert_before(&root, None);

        let detached_rects: Rc<RefCell<Vec<WindowRect>>> = Rc::default();
        let rects_ref = detached_rects.clone();
        root.set_invalidate(Rc::new(move |target| {
            if let InvalidateTarget::DetachedRect(r) = target {
                rects_ref.borrow_mut().push(r);
            }
        }));

        let mut kids = Vec::new();
        for i in 0..10u32 {
            let child = NshView::new(10 + i, ViewKind::View);
            child.insert_before(&parent, None);
            child.set_painted(Some(WindowRect {
                left: (i * 10) as f32,
                top: 0.0,
                right: (i * 10 + 10) as f32,
                bottom: 20.0,
            }));
            kids.push(child);
        }
        let kept = NshView::new(99, ViewKind::View);
        kept.insert_before(&parent, None);
        detached_rects.borrow_mut().clear();

        let stamp_before = state_stamp();
        parent.unparent_children(&kids);
        assert_ne!(state_stamp(), stamp_before);

        assert_eq!(parent.child_views(), vec![kept.clone()]);
        for child in &kids {
            assert!(child.parent_view().is_none());
            assert_eq!(child.0.detached_from.get(), Some(0));
        }
        let rects = detached_rects.borrow();
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0].left, 0.0);
        assert_eq!(rects[0].top, 0.0);
        assert_eq!(rects[0].right, 100.0);
        assert_eq!(rects[0].bottom, 20.0);

        let stamp_before_clear = state_stamp();
        parent.clear_detached_links();
        assert_ne!(state_stamp(), stamp_before_clear);
    }
}
