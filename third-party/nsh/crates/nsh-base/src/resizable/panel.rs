//! [`ResizablePanelGroup`] and [`ResizablePanel`]: panels side by side
//! (or stacked) whose sizes the user changes by dragging the handles
//! between them, with no look of their own.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use nsh_core::{
    AccessibilityActionDef, AccessibilityValue,
    element::{Style, StyleRefinement},
    geometry::{Along, Axis, Bounds},
    platform::Os,
    prelude::*,
};

use super::{
    resize_handle::{
        Drag, HANDLE_PADDING, HANDLE_SIZE, ResizeHandleContext, ResizeHandleState, band,
        handle_thumb, straddle, terminal_cell,
    },
    state::{PANEL_MAX_SIZE, PANEL_MIN_SIZE, ResizableState, normalize_range},
};

/// The props of [`ResizablePanelGroup`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct ResizablePanelGroupProps {
    /// The axis the panels are laid out and resized along (default
    /// `"horizontal"`: side by side, the handles vertical bands dragged
    /// left and right).
    #[prop(default = Axis::Horizontal)]
    pub axis: Prop<Axis>,
    /// No drags: the handles stay where they are (a locked layout).
    #[prop(default)]
    pub disabled: Prop<bool>,
    /// The Tailwind classes of each handle's indicator, the part the app
    /// draws, centered on the boundary between two panels in the handle's
    /// band, along the whole boundary and 1 point across unless the
    /// classes say otherwise (`bg-border` for a hairline on either axis,
    /// `w-[3px]` thicker; `group-hover:` and `group-active:` restyle it
    /// while the pointer is over the band and while it is pressed or
    /// dragged, and `group-focus-visible:` styles its keyboard focus).
    pub handle_class: Prop<Option<SharedString>>,
    /// The style of each handle's indicator, over `handleClass`.
    #[prop(default)]
    pub handle_style: Prop<Style>,
    /// The Tailwind classes of each handle's thumb: a grip centered on the
    /// indicator's line, drawn upright as on a vertical line and turned a
    /// quarter on a horizontal one, so one class draws it on either axis
    /// (`h-5 w-[3px] rounded-full bg-muted-foreground opacity-0
    /// group-hover:opacity-40 transition`). It stays the same view as the
    /// handle's state changes, so `group-hover:` / `group-active:` changes
    /// transition. Without it (or `handleThumbStyle`) there is none.
    pub handle_thumb_class: Prop<Option<SharedString>>,
    /// The style of each handle's thumb, over `handleThumbClass`.
    #[prop(default)]
    pub handle_thumb_style: Prop<Style>,
    /// What screen readers say for each handle: what it resizes.
    pub handle_accessibility_label: Prop<Option<SharedString>>,
    /// The content of each handle's indicator (`gpui-base`'s handle
    /// appearance): a grip, drawn again as the handle's state changes
    /// (hovered, pressed, dragged), which it is told with the handle's
    /// index and axis.
    pub render_handle: Prop<Option<Renderer<ResizeHandleContext>>>,
    /// The panels: `ResizablePanel`s, its direct children. Made where
    /// the group places them, so they find it.
    #[prop(lazy)]
    pub children: Prop<Children>,
}

/// The events of a [`ResizablePanelGroup`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum ResizablePanelGroupEvent {
    /// A drag, double-click reset, keyboard step or accessibility action moved
    /// a handle. Reports every visible panel's size along the axis in layout
    /// order (left to right, top to bottom). Pass the sizes back to keep the
    /// layout (when the app makes the group again, saved with its settings).
    /// A main-axis resize of the group also ends an active drag and reports
    /// its last applied sizes, so the app retains the user's preference.
    #[args(sizes)]
    Resize(Vec<Points>),
}

/// Panels in a row (or a column) that the user resizes by dragging the
/// handles between them (`gpui-base`'s `ResizablePanelGroup`): the group
/// lays its `ResizablePanel` children out along its `axis`, puts a handle
/// on each boundary between two visible panels, and while one is dragged
/// moves the space between the panels in the core, frame by frame, with
/// no round trip to JS, as far as the panels' `minSize` / `maxSize` let it
/// (growing a panel takes from the panels after the handle, nearest first;
/// shrinking it gives to them, nearest first, up to their `maxSize`, and
/// below its minimum takes from the panels before it), then
/// reports the new sizes with `onResize`. The group's own size never
/// changes what a panel wants: while the group is too small for the
/// panels' sizes they shrink (`fixed` ones do not), and they come back to
/// them when there is room again; the panels without a size share the
/// rest, or, when every panel has one, the panels share it in proportion.
///
/// It looks like nothing: the panels are the app's to style, and each
/// handle is a band as thick as its hit area (a little more on touch
/// screens) with the resize cursor, whose indicator `handleClass` /
/// `handleStyle` draw. The group fills its parent (`size-full`) unless
/// its `class` says otherwise.
#[component]
pub fn ResizablePanelGroup(
    props: ResizablePanelGroupProps,
    cx: Scope<ResizablePanelGroupEvent>,
) -> impl IntoElement {
    let owner = Owner::current();
    let group = GroupContext::new(props.axis.get_untracked());
    provide_context(group.clone());
    let shows_handles = use_context::<ShowHandles>().is_none_or(|show| show.0);
    if !shows_handles {
        // What its panels hold is the app's: a group in there has handles.
        provide_context(ShowHandles(true));
    }
    {
        let group = group.clone();
        effect(move || {
            let axis = props.axis.get();
            // The initial axis is set in `GroupContext::new`; only later
            // axis changes mutate the shared model and notify its readers.
            if group.model.borrow().axis == axis {
                return;
            }
            group.edit_untracked(|m| {
                // Handles are keyed by `(axis, index)` and drag/reset
                // snapshots belong to the old axis, so drop them when
                // switching axes.
                m.axis = axis;
                m.drag = None;
                m.expected = None;
                m.pending_reset = None;
                m.sync();
            });
        });
    }
    let handles = {
        let group = group.clone();
        computed(move || match shows_handles {
            true => {
                group.tick.get();
                group.model.borrow().handles()
            }
            false => Vec::new(),
        })
    };
    // The handle's line takes its own room between the panes, as a split
    // view's divider does, so it never covers a pane's edge: a point
    // (`HANDLE_SIZE`) on a desktop; in a terminal a Cell, a column (8
    // points) beside each other, a row (24 points, the least a terminal
    // gives a row of) one above the other. Without handles they touch.
    let terminal = terminal_cell().is_some();
    let desktop_keys = is_desktop() && os() != Os::MacOs && !terminal;
    let (column, row) = match (shows_handles, terminal) {
        (false, _) => (px(0.0), px(0.0)),
        (true, false) => (HANDLE_SIZE, HANDLE_SIZE),
        (true, true) => (px(8.0), px(24.0)),
    };
    view()
        .size_full()
        .style_with(move |s| match (props.axis.get(), terminal) {
            (Axis::Horizontal, false) => s.flex_row().gap(column),
            (Axis::Vertical, false) => s.flex_col().gap(row),
            // A terminal keeps no percentage height for a box of content:
            // the group grows to fill its parent instead.
            (Axis::Horizontal, true) => s.flex_row().flex_grow(1.0).gap(column),
            (Axis::Vertical, true) => s.flex_col().flex_grow(1.0).gap(row),
        })
        .on_layout({
            let group = group.clone();
            move |frame: &Bounds<Points>| {
                if let Some(ended) = group.edit(|m| m.set_container(*frame)) {
                    if let Some(handle) = ended.handle {
                        handle.set(ResizeHandleState::Idle);
                    }
                    if let Some((sizes, panels)) = ended.report {
                        for (emit, size) in panels {
                            emit(size);
                        }
                        cx.emit(ResizablePanelGroupEvent::Resize(sizes));
                    }
                }
            }
        })
        .child(props.children)
        .child(each(
            move || handles.get(),
            |spot: &HandleSpot| (spot.axis, spot.index),
            move |spot, _| {
                let HandleSpot { axis, index, .. } = spot.get_untracked();
                let state = signal(ResizeHandleState::Idle);
                let report = move |ended: Option<Report>| {
                    if let Some((sizes, panels)) = ended {
                        for (emit, size) in panels {
                            emit(size);
                        }
                        cx.emit(ResizablePanelGroupEvent::Resize(sizes));
                    }
                };
                let (dragged, stepped, read) = (group.clone(), group.clone(), group.clone());
                let reset = group.clone();
                let step = move |by| {
                    if !props.disabled.get_untracked() {
                        report(stepped.edit(|m| m.step(index, by)));
                    }
                };
                band(axis, None, props.disabled, state, move |drag| match drag {
                    Drag::Start => dragged.edit(|m| m.start_drag(index, Some(state))),
                    Drag::Move(by) => {
                        let over = dragged.edit(|m| {
                            m.drag(by);
                            m.overdrag(by)
                        });
                        if let Some((emit, over)) = over {
                            emit(over);
                        }
                    }
                    Drag::End(_) => {
                        // Also after a drag the group itself ended (it was
                        // resized under the hand): the give is taken back.
                        let over = dragged.edit(|m| m.over.take());
                        if let Some((emit, _)) = over {
                            emit(Points::ZERO);
                        }
                        report(dragged.edit(Model::end_drag));
                    }
                })
                // A press listener would otherwise add a Tab stop on macOS.
                // The terminal band and desktop key bindings set their own.
                .when(!terminal && !desktop_keys, |band| band.focusable(false))
                .on_press(move |press: &PressEvent| {
                    if press.clicks == 2
                        && !props.disabled.get_untracked()
                        && reset.edit(|model| model.reset_at(index))
                    {
                        // Wait for this commit's flex layout to update the
                        // panels' frames, then report the restored sizes.
                        let finish = reset.clone();
                        nsh_core::element::after_render(move || {
                            if finish.tick.try_get().is_some() {
                                owner.run(|| {
                                    after_answer(move || {
                                        let ended = finish.model.borrow_mut().finish_reset();
                                        report(ended);
                                    });
                                });
                            }
                        });
                    }
                })
                .when(desktop_keys, |band| {
                    let focused = signal(false);
                    let handle_ref = element_ref();
                    let keys = match axis {
                        Axis::Horizontal => HORIZONTAL_KEYS,
                        Axis::Vertical => VERTICAL_KEYS,
                    };
                    effect(move || {
                        if props.disabled.get() {
                            untracked(|| {
                                if focused.get_untracked() {
                                    focused.set(false);
                                    handle_ref.blur();
                                }
                            });
                        }
                    });
                    crate::keys::bind_while(
                        move || focused.get() && !props.disabled.get() && !state.get().is_active(),
                        keys,
                        step.clone(),
                    );
                    band.element_ref(&handle_ref)
                        .focusable(move || !props.disabled.get())
                        .on_focus(move || {
                            if props.disabled.get_untracked() {
                                handle_ref.blur();
                                return;
                            }
                            focused.set(true);
                        })
                        .on_blur(move || focused.set(false))
                })
                .optional_label(props.handle_accessibility_label)
                // Screen readers adjust it a step at a time, and read the
                // size of the panel before it in its range.
                .accessibility_value(move || {
                    read.tick.get();
                    read.model.borrow().handle_value(index)
                })
                .accessibility_actions(vec![
                    AccessibilityActionDef {
                        name: "increment".into(),
                        label: None,
                    },
                    AccessibilityActionDef {
                        name: "decrement".into(),
                        label: None,
                    },
                ])
                .on_accessibility_action(move |action: &str| {
                    let by = match action {
                        "increment" => px(RESIZE_STEP),
                        "decrement" => px(-RESIZE_STEP),
                        _ => return,
                    };
                    step(by);
                })
                .absolute()
                .style_with(move |s| {
                    // The spot is where a band of `HANDLE_PADDING` either
                    // side of the gap's middle starts; a terminal's reaches
                    // half a Cell. The line is centered on that middle, so
                    // in a gap of its own size it fills the gap exactly.
                    let line = match terminal {
                        true => px(0.0),
                        false => HANDLE_SIZE / 2.0,
                    };
                    let at = spot.get().at + HANDLE_PADDING - straddle(axis) - line;
                    match axis {
                        Axis::Horizontal => s.top(px(0.0)).bottom(px(0.0)).left(at),
                        Axis::Vertical => s.left(px(0.0)).right(px(0.0)).top(at),
                    }
                })
                // A terminal draws the band as its own line
                // (`terminal_band`), the app's line and thumb aside.
                .when(!terminal, |v| {
                    v.child(
                        // The line by default, so one class draws it on either
                        // axis (`bg-border`); the app's classes win.
                        view()
                            .map(|v| match axis {
                                Axis::Horizontal => v.w(HANDLE_SIZE),
                                Axis::Vertical => v.h(HANDLE_SIZE),
                            })
                            .app_class(props.handle_class)
                            .inline_style(props.handle_style)
                            .child(dynamic(move || {
                                props.render_handle.get().map(|render| {
                                    let handle = ResizeHandleContext {
                                        index: index as u32,
                                        axis,
                                        state: state.get(),
                                    };
                                    render.render(index.to_string(), handle)
                                })
                            }))
                            .child(handle_thumb(
                                axis,
                                props.handle_thumb_class,
                                props.handle_thumb_style,
                            )),
                    )
                })
            },
        ))
}

/// The props of [`ResizablePanel`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct ResizablePanelProps {
    /// The size it wants along the group's axis, within its range: it
    /// shrinks while the group is too small, and comes back to it when
    /// there is room. Without one, it takes its share of the space the
    /// panels with a size leave. A drag gives it the size the user chose
    /// until a double-click on its handle or a new value from the app.
    /// Pass back what `onResize` reports to keep it when the group is
    /// made again.
    pub size: Prop<Option<Points>>,
    /// The smallest it gets (default 100). In a group too short for its
    /// panels' minimums together, they share it in proportion to them.
    #[prop(default = PANEL_MIN_SIZE)]
    pub min_size: Prop<Points>,
    /// The largest it gets (default: no limit).
    pub max_size: Prop<Option<Points>>,
    /// It keeps its size when the group grows or shrinks (a sidebar, an
    /// inspector); the other panels share the difference. Dragging its own
    /// handle still resizes it. It takes a `size`, and at least one panel
    /// of the group should not be fixed.
    #[prop(default)]
    pub fixed: Prop<bool>,
    /// Shown (default true). A hidden panel takes no space: the others
    /// share its space, and give it back when it shows again.
    #[prop(default = true)]
    pub visible: Prop<bool>,
    /// The content.
    pub children: Prop<Children>,
}

/// The events of a [`ResizablePanel`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum ResizablePanelEvent {
    /// A drag, double-click reset, keyboard step or accessibility action
    /// changed this panel's size. Pass the new size back as `size` to keep it.
    #[args(size)]
    Resize(Points),
    /// A drag of the handle after this panel went `by` points past where the
    /// panel stops (negative: below its least size), and 0 once the hand is
    /// back or lets go. The panel keeps its limit; an app can draw the give.
    #[args(by)]
    Overdrag(Points),
}

/// A panel of a [`ResizablePanelGroup`], one of its direct children
/// (`gpui-base`'s `ResizablePanel`): the group sizes it along its axis
/// from its `size`, within `minSize` and `maxSize`, and stretches it
/// across. Its look and its content are the app's (`class`, `style`,
/// children); its flex basis, grow and shrink and its minimum and
/// maximum along the axis are the group's. Outside a group it is a plain
/// view.
#[component]
pub fn ResizablePanel(
    props: ResizablePanelProps,
    cx: Scope<ResizablePanelEvent>,
) -> impl IntoElement {
    let Some(group) = use_context::<GroupContext>() else {
        return view()
            .style_when(move || !props.visible.get(), |s| s.hidden())
            .child(props.children)
            .into_element();
    };
    let id = group.next_id();
    let read = move || PanelProps {
        size: props.size.get(),
        min: props.min_size.get(),
        max: props.max_size.get(),
        fixed: props.fixed.get(),
        visible: props.visible.get(),
    };
    let emit: Rc<dyn Fn(Points)> = Rc::new(move |size| cx.emit(ResizablePanelEvent::Resize(size)));
    let overdrag: Overdrag = Rc::new(move |by| cx.emit(ResizablePanelEvent::Overdrag(by)));
    {
        let first = untracked(read);
        let mut model = group.model.borrow_mut();
        model.register(id, first, emit);
        if let Some(entry) = model.entry_mut(id) {
            entry.overdrag = Some(overdrag);
        }
    }
    {
        let group = group.clone();
        let notified = Cell::new(false);
        effect(move || {
            let panel = read();
            let changed = group.model.borrow_mut().set_props(id, panel);
            // The group hears of the panel once its body has run (and on
            // later prop changes): writing the group's signal from the
            // body or inside a tracked effect would run the graph again
            // from inside a run.
            if !notified.replace(true) || changed {
                group.notify();
            }
        });
    }
    {
        // The group may go first: then there is nothing to tell.
        let group = group.clone();
        cleanup(move || group.edit_if_live(|m| m.unregister(id)));
    }
    let flex = {
        let group = group.clone();
        computed(move || {
            group.tick.get();
            group.model.borrow().flex(id)
        })
    };
    view()
        .style_with(move |s| flex.get().apply(s))
        .on_layout(move |frame: &Bounds<Points>| group.edit(|m| m.set_frame(id, *frame)))
        .child(props.children)
        .into_element()
}

/// Whether a group places handles between its panels, read as it is made
/// (none provided: it does). A dock area whose sizes its owner keeps
/// (`SplitView`'s columns) provides `ShowHandles(false)` where it makes a
/// split: that group has no handles at all, nothing a pointer drags, a
/// screen reader adjusts or Tab stops on, rather than handles that do
/// nothing (`disabled`). The group provides `ShowHandles(true)` to what
/// it holds, so a group in its panels' content has its handles.
#[derive(Clone, Copy)]
pub(crate) struct ShowHandles(pub(crate) bool);

/// What a group's panels and handles share: its model and the signal
/// that tells them it changed.
#[derive(Clone)]
struct GroupContext {
    model: Rc<RefCell<Model>>,
    tick: Signal<u64>,
    next: Rc<std::cell::Cell<u64>>,
}

impl GroupContext {
    fn new(axis: Axis) -> Self {
        Self {
            model: Rc::new(RefCell::new(Model {
                axis,
                ..Model::default()
            })),
            tick: signal(0),
            next: Rc::default(),
        }
    }

    /// A new panel's id.
    fn next_id(&self) -> u64 {
        let id = self.next.get();
        self.next.set(id + 1);
        id
    }

    /// `f` of the model; then what reads it is told (never while it is
    /// borrowed: a binding reading it may run at once).
    fn edit<R>(&self, f: impl FnOnce(&mut Model) -> R) -> R {
        let out = f(&mut self.model.borrow_mut());
        self.tick.update(|t| *t = t.wrapping_add(1));
        out
    }

    /// Like [`Self::edit`], with the version signal written untracked:
    /// bookkeeping from an effect notifies the group's readers without
    /// writing a signal inside a tracked run.
    fn edit_untracked<R>(&self, f: impl FnOnce(&mut Model) -> R) -> R {
        let out = f(&mut self.model.borrow_mut());
        self.notify();
        out
    }

    /// Tells readers of the model that it changed, untracked.
    fn notify(&self) {
        untracked(|| self.tick.update(|t| *t = t.wrapping_add(1)));
    }

    /// [`Self::edit`], unless the group is gone.
    fn edit_if_live(&self, f: impl FnOnce(&mut Model)) {
        f(&mut self.model.borrow_mut());
        untracked(|| {
            if let Some(t) = self.tick.try_get() {
                self.tick.try_set(t.wrapping_add(1));
            }
        });
    }
}

/// A panel as the app describes it.
#[derive(Debug, Clone, PartialEq)]
struct PanelProps {
    size: Option<Points>,
    min: Points,
    max: Option<Points>,
    fixed: bool,
    visible: bool,
}

impl PanelProps {
    fn range(&self) -> std::ops::Range<Points> {
        normalize_range(self.min..self.max.unwrap_or(PANEL_MAX_SIZE))
    }

    fn max(&self) -> Option<Points> {
        self.max
            .filter(|max| max.is_finite())
            .map(|max| max.max(Points::ZERO))
    }
}

/// A panel of the group.
struct Entry {
    id: u64,
    props: PanelProps,
    /// Its frame in the group, as last laid out.
    frame: Option<Bounds<Points>>,
    /// The size the user gave it (a drag, a screen reader's step), until
    /// the app gives it another `size`.
    dragged: Option<Points>,
    emit: Rc<dyn Fn(Points)>,
    overdrag: Option<Overdrag>,
}

/// Tells a panel how far the hand is past where it stops.
type Overdrag = Rc<dyn Fn(Points)>;

impl Entry {
    /// The size it wants: the user's, else the app's; `None`: it takes
    /// its share of the rest.
    fn wanted(&self) -> Option<Points> {
        self.dragged.or(self.props.size)
    }

    /// It keeps its size whatever the group's: a fixed panel needs a size
    /// to keep.
    fn fixed(&self) -> bool {
        self.props.fixed && self.wanted().is_some()
    }
}

/// What a drag's end (or a step) changed: every visible panel's size,
/// and each panel it resized with its report and its new size.
type Report = (Vec<Points>, Vec<(Rc<dyn Fn(Points)>, Points)>);

/// What ending an active drag produces: the handle's state signal to reset
/// (when the drag was interrupted externally) and any changed sizes to report.
struct EndedDrag {
    handle: Option<Signal<ResizeHandleState>>,
    report: Option<Report>,
}

/// A drag of a handle going on.
struct DragState {
    /// The panel before the handle.
    ix: usize,
    /// The handle's visual/interaction state signal, if started from a handle band.
    handle: Option<Signal<ResizeHandleState>>,
    /// Its size when the drag started.
    from: Points,
    /// Every panel's then.
    before: Vec<Points>,
    /// Every panel's user size then, given back to a panel the drag
    /// brings back to its size at the press.
    held: Vec<Option<Points>>,
    /// Drag-start snapshot of panel sizes and bounds; each move evaluates from
    /// this immutable snapshot so cumulative pointer offsets never compound
    /// and reversing direction unwinds cleanly.
    state: ResizableState,
    /// The one panel without a size, when there was one: it stays without
    /// one, taking the rest, which is the size the drag gives it.
    flexible: Option<u64>,
}

/// Cached visible-set metrics refreshed after mutations to `Model`.
struct LayoutSummary {
    visible: usize,
    min_scale: Option<f32>,
    all_sized: bool,
    frames_ready: bool,
}

impl Default for LayoutSummary {
    fn default() -> Self {
        Self {
            visible: 0,
            min_scale: None,
            all_sized: true,
            frames_ready: true,
        }
    }
}

impl LayoutSummary {
    /// Walks visible panels in layout order once, preserving the exact float
    /// accumulation order of the uncached formulas.
    fn compute(entries: &[Entry], axis: Axis, container: Option<Bounds<Points>>) -> Self {
        let mut total = Points::ZERO;
        let mut gaps = Points::ZERO;
        let mut prev_frame: Option<Bounds<Points>> = None;
        let mut summary = Self::default();
        for entry in entries.iter().take_while(|e| e.props.visible) {
            summary.visible += 1;
            total += entry.props.range().start;
            // The app's gaps between the panels are not theirs to share.
            if let (Some(a), Some(b)) = (prev_frame, entry.frame) {
                let end = a.origin.along(axis) + a.size.along(axis);
                gaps += (b.origin.along(axis) - end).max(Points::ZERO);
            }
            prev_frame = entry.frame;
            summary.all_sized &= entry.wanted().is_some();
            summary.frames_ready &= entry
                .frame
                .is_some_and(|frame| frame.size.along(axis) > Points::ZERO);
        }
        summary.min_scale = container.and_then(|container| {
            let room = (container.size.along(axis) - gaps).max(Points::ZERO);
            (total.is_finite() && total > room && total > Points::ZERO).then(|| room / total)
        });
        summary
    }
}

/// Snapshot captured before a handle double-click reset clears overrides,
/// compared against the laid-out frames once that reset's layout settles.
struct PendingReset {
    before_ids: Vec<u64>,
    before_sizes: Vec<Points>,
}

/// The group's panels, the sizes a drag decided and the drag going on.
///
/// The layout is flexbox's: a panel's size is what it wants (its basis),
/// shrinking while the group is too small for it and back to it once
/// there is room again; the group's own size never changes what a panel
/// wants, and only the user's drags and steps (or the app's `size`) do.
struct Model {
    axis: Axis,
    /// Visible panels in layout order, followed by the hidden panels.
    entries: Vec<Entry>,
    /// The sizes a drag or a step decided, until the panels are laid out
    /// at them (their frames come back a frame later).
    expected: Option<Vec<Points>>,
    /// The group's frame, once laid out.
    container: Option<Bounds<Points>>,
    drag: Option<DragState>,
    /// How far the hand is past where the dragged panel stops, as last told.
    over: Option<(Overdrag, Points)>,
    pending_reset: Option<PendingReset>,
    summary: LayoutSummary,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            axis: Axis::Horizontal,
            entries: Vec::new(),
            expected: None,
            container: None,
            drag: None,
            over: None,
            pending_reset: None,
            summary: LayoutSummary::default(),
        }
    }
}

impl Model {
    fn entry(&self, id: u64) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    fn entry_mut(&mut self, id: u64) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.id == id)
    }

    fn register(&mut self, id: u64, props: PanelProps, emit: Rc<dyn Fn(Points)>) {
        self.entries.push(Entry {
            id,
            props,
            frame: None,
            dragged: None,
            emit,
            overdrag: None,
        });
        self.sync();
    }

    fn unregister(&mut self, id: u64) {
        self.entries.retain(|e| e.id != id);
        self.sync();
    }

    /// The app's props of panel `id`: a new `size` is what it wants from
    /// then on, over the size the user gave it. Returns whether anything
    /// changed.
    fn set_props(&mut self, id: u64, props: PanelProps) -> bool {
        let Some(entry) = self.entry_mut(id) else {
            return false;
        };
        if entry.props == props {
            return false;
        }
        if entry.props.size != props.size {
            entry.dragged = None;
        }
        entry.props = props;
        self.pending_reset = None;
        self.sync();
        true
    }

    fn set_container(&mut self, frame: Bounds<Points>) -> Option<EndedDrag> {
        let prev = self.container;
        self.container = Some(frame);
        self.refresh_layout_summary();
        let main_axis_changed =
            prev.is_some_and(|old| old.size.along(self.axis) != frame.size.along(self.axis));
        if !main_axis_changed {
            return None;
        }
        let ended = self.end_drag_with_handle();
        // The captured offsets and expected sizes belong to the old main-axis extent.
        self.expected = None;
        self.pending_reset = None;
        ended
    }

    fn refresh_layout_summary(&mut self) {
        self.summary = LayoutSummary::compute(&self.entries, self.axis, self.container);
    }

    fn visible(&self) -> &[Entry] {
        &self.entries[..self.summary.visible]
    }

    /// The smallest `entry` gets: its `minSize`, unless the group is too
    /// short for the visible panels' minimums together; then they share
    /// its length in proportion to them, so the panels never overflow it.
    fn min_of(&self, entry: &Entry) -> Points {
        let min = entry.props.range().start;
        match self.summary.min_scale {
            Some(scale) => min * scale,
            None => min,
        }
    }

    /// `size` within `entry`'s range (its minimum as [`Self::min_of`]
    /// gives it).
    fn clamp(&self, entry: &Entry, size: Points) -> Points {
        let size = size.max(self.min_of(entry));
        entry.props.max().map_or(size, |max| size.min(max))
    }

    fn set_frame(&mut self, id: u64, frame: Bounds<Points>) {
        if let Some(entry) = self.entry_mut(id) {
            entry.frame = Some(frame);
            // Laid out at what the last drag or step decided.
            if self.drag.is_none() {
                self.expected = None;
            }
            self.sync();
        }
    }

    /// Keep the visible panels together in layout order. GroupContext assigns
    /// increasing ids, so ties and unmeasured panels retain creation order.
    fn sync(&mut self) {
        use std::cmp::Ordering;

        let axis = self.axis;
        let start = |e: &Entry| {
            e.frame
                .filter(|f| f.size.along(axis) > Points::ZERO)
                .map(|f| f.origin.along(axis))
        };
        let compare = |a: &Entry, b: &Entry| match (a.props.visible, b.props.visible) {
            (true, true) => match (start(a), start(b)) {
                (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            }
            .then_with(|| a.id.cmp(&b.id)),
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => Ordering::Equal,
        };
        let reordered = !self.entries.is_sorted_by(|a, b| compare(a, b).is_le());
        if reordered {
            crate::sort::sort_by(&mut self.entries, compare);
        }
        let previous = self.summary.visible;
        self.refresh_layout_summary();
        // Each edit changes at most one panel's membership. A drag's
        // snapshots are valid only while the same panels keep their order.
        if reordered || self.summary.visible != previous {
            self.expected = None;
            self.drag = None;
            self.pending_reset = None;
        }
    }

    /// The visible panel at `ix`'s size now, matching
    /// `self.current_sizes()?.get(ix).copied()` without cloning the vector.
    fn current_size(&self, ix: usize) -> Option<Points> {
        if let Some(expected) = &self.expected {
            return expected.get(ix).copied();
        }
        if !self.summary.frames_ready {
            return None;
        }
        Some(self.visible().get(ix)?.frame?.size.along(self.axis))
    }

    /// The visible panels' sizes now: what a drag or a step decided, else
    /// as laid out, once all of them are.
    fn current_sizes(&self) -> Option<Vec<Points>> {
        if let Some(expected) = &self.expected {
            return Some(expected.clone());
        }
        if !self.summary.frames_ready {
            return None;
        }
        self.visible()
            .iter()
            .map(|e| Some(e.frame?.size.along(self.axis)))
            .collect()
    }

    /// How panel `id` is laid out along the axis, flexbox's way: the size
    /// it wants is its basis, within its range, and it shrinks with the
    /// others when the group is too small for them (a fixed one does not);
    /// a panel without one takes its share of the rest (basis 0, so its
    /// content does not skew the shares). When every panel has a size, the
    /// room left over goes to them in proportion (each grows by its
    /// basis), as `gpui-base`'s panels share a group that grows.
    fn flex(&self, id: u64) -> PanelFlex {
        let Some(entry) = self.entry(id) else {
            return PanelFlex::default();
        };
        let props = &entry.props;
        let mut flex = PanelFlex {
            axis: self.axis,
            hidden: !props.visible,
            min: self.min_of(entry),
            max: props.max(),
            ..PanelFlex::default()
        };
        if flex.hidden {
            return flex;
        }
        if let Some(wanted) = entry.wanted() {
            let basis = self.clamp(entry, wanted);
            flex.basis = Some(basis);
            flex.grow = if self.summary.all_sized { basis.0 } else { 0.0 };
            flex.shrink = 1.0;
        }
        if entry.fixed() {
            (flex.grow, flex.shrink) = (0.0, 0.0);
        }
        flex
    }

    /// The handles: one on each boundary between two visible panels, once
    /// they are laid out. They follow what a drag decided, which the
    /// frames show a frame later, and keep the gaps the app put between
    /// the panels.
    fn handles(&self) -> Vec<HandleSpot> {
        let axis = self.axis;
        let panels = self.visible();
        let expected = self.expected.as_deref();
        if panels.len() < 2 || (expected.is_none() && !self.summary.frames_ready) {
            return Vec::new();
        }
        let Some(mut prev) = panels[0].frame else {
            return Vec::new();
        };
        let start = |f: Bounds<Points>| f.origin.along(axis);
        let end = |f: Bounds<Points>| f.origin.along(axis) + f.size.along(axis);
        let mut at = start(prev);
        let mut spots = Vec::with_capacity(panels.len() - 1);
        for (index, panel) in panels[1..].iter().enumerate() {
            let Some(next) = panel.frame else {
                return Vec::new();
            };
            let gap = start(next) - end(prev);
            at += expected.map_or_else(|| prev.size.along(axis), |sizes| sizes[index]);
            let boundary = at + gap / 2.0;
            at += gap;
            spots.push(HandleSpot {
                axis,
                index,
                at: boundary - HANDLE_PADDING,
            });
            prev = next;
        }
        spots
    }

    /// Where the handle after panel `ix` is, for screen readers: that
    /// panel's size in its range.
    fn handle_value(&self, ix: usize) -> Option<AccessibilityValue> {
        let entry = self.visible().get(ix)?;
        let size = self.current_size(ix)?;
        Some(AccessibilityValue {
            min: Some(self.min_of(entry).0),
            max: entry.props.max().map(|max| max.0),
            now: Some(size.0.round()),
            text: None,
            ..Default::default()
        })
    }

    /// Forget the two neighboring panels' overrides. Flex lays them out
    /// from their declared sizes, including the case where both share space.
    /// Returns whether a deferred post-layout resize report was armed.
    ///
    /// The double-click's own press went down on the handle, which began a
    /// drag there, and its release may come after the reset has been laid
    /// out (the platform reports the press before the finger lifts). The
    /// press is a click, not a drag: the reset ends that drag, so nothing
    /// of it outlives the reset (its sizes are from before), and the
    /// release finds no drag to end.
    fn reset_at(&mut self, ix: usize) -> bool {
        let Some([before, after]) = self.visible().get(ix..=ix + 1) else {
            return false;
        };
        if before.dragged.is_none() && after.dragged.is_none() {
            return false;
        }
        if self.drag.as_ref().is_some_and(|drag| drag.ix == ix) {
            self.drag = None;
        }
        let armed = if self.pending_reset.is_none()
            && let Some(before_sizes) = self.current_sizes()
        {
            let before_ids = self.visible().iter().map(|e| e.id).collect();
            self.pending_reset = Some(PendingReset {
                before_ids,
                before_sizes,
            });
            true
        } else {
            false
        };
        let [before, after] = &mut self.entries[ix..=ix + 1] else {
            unreachable!();
        };
        before.dragged = None;
        after.dragged = None;
        self.expected = None;
        self.refresh_layout_summary();
        armed
    }

    /// Completes a double-click reset once the reset's layout pass has updated
    /// the panels' frames: every visible panel's size, and each panel whose
    /// size changed with its new one; nothing when no panel changed size.
    /// A drag begun since has dropped it ([`Self::start_drag`]); one of
    /// another handle, begun before, decides the sizes until it ends.
    fn finish_reset(&mut self) -> Option<Report> {
        let pending = self.pending_reset.take()?;
        if self.drag.is_some() {
            return None;
        }
        let visible = self.visible();
        if visible.len() != pending.before_ids.len()
            || visible
                .iter()
                .zip(&pending.before_ids)
                .any(|(entry, &id)| entry.id != id)
        {
            return None;
        }
        let sizes = self.current_sizes()?;
        let changed = visible
            .iter()
            .zip(&sizes)
            .zip(&pending.before_sizes)
            .filter(|((_, now), before)| now != before)
            .map(|((entry, &now), _)| (entry.emit.clone(), now))
            .collect::<Vec<_>>();
        (!changed.is_empty()).then_some((sizes, changed))
    }

    /// The handle after panel `ix` moved by `by` at once, as a whole drag
    /// (a screen reader's increment or decrement): what it changed.
    fn step(&mut self, ix: usize, by: Points) -> Option<Report> {
        self.start_drag(ix, None);
        self.drag(by);
        self.end_drag()
    }

    /// A drag of the handle after panel `ix` begins, from the sizes now.
    fn start_drag(&mut self, ix: usize, handle: Option<Signal<ResizeHandleState>>) {
        self.pending_reset = None;
        if ix + 1 >= self.summary.visible {
            return;
        }
        let Some(sizes) = self.current_sizes() else {
            return;
        };
        let mut state = ResizableState::new(self.axis);
        state.sync_panels_count(self.axis, sizes.len());
        state.set_container_size(sizes.iter().fold(Points::ZERO, |sum, &s| sum + s));
        let mut flexible = None;
        let mut flexible_count = 0usize;
        let mut held = Vec::with_capacity(sizes.len());
        for (i, (entry, &size)) in self.visible().iter().zip(&sizes).enumerate() {
            let range = self.min_of(entry)..entry.props.range().end;
            state.update_panel(i, Some(size), range, entry.fixed());
            if entry.wanted().is_none() {
                flexible_count += 1;
                flexible = Some(entry.id);
            }
            held.push(entry.dragged);
        }
        state.start_resizing(ix);
        self.drag = Some(DragState {
            ix,
            handle,
            from: sizes[ix],
            before: sizes,
            held,
            state,
            flexible: (flexible_count == 1).then_some(flexible).flatten(),
        });
    }

    /// The drag moved by `by`: the panels it resizes want their new
    /// sizes, evaluated from the drag-start snapshot.
    fn drag(&mut self, by: Points) {
        if !by.is_finite() {
            return;
        }
        let Some(drag) = &self.drag else {
            return;
        };
        let expected = self.expected.get_or_insert_default();
        drag.state
            .sizes_at_handle(drag.ix, drag.from + by, expected);
        let mut all_sized = true;
        for (((entry, &now), &was), &held) in self.entries[..self.summary.visible]
            .iter_mut()
            .zip(expected.iter())
            .zip(&drag.before)
            .zip(&drag.held)
        {
            if Some(entry.id) != drag.flexible {
                // Back at its size at the press: it wants what it wanted
                // then, not the size an earlier move of this drag gave it.
                entry.dragged = if now == was { held } else { Some(now) };
            }
            all_sized &= entry.wanted().is_some();
        }
        self.summary.all_sized = all_sized;
    }

    /// How far the hand is past where the dragged panel stops, when that
    /// changed.
    fn overdrag(&mut self, by: Points) -> Option<(Overdrag, Points)> {
        let drag = self.drag.as_ref()?;
        let over = drag.from + by - *self.expected.as_ref()?.get(drag.ix)?;
        let was = self.over.as_ref().map_or(Points::ZERO, |(_, over)| *over);
        if !over.is_finite() || over == was {
            return None;
        }
        let emit = self.entries.get(drag.ix)?.overdrag.clone()?;
        self.over = Some((emit.clone(), over));
        Some((emit, over))
    }

    /// The drag ended: every visible panel's size, and the panels whose
    /// size it changed with their new one; nothing when it changed none.
    fn end_drag(&mut self) -> Option<Report> {
        self.end_drag_with_handle().and_then(|ended| ended.report)
    }

    fn end_drag_with_handle(&mut self) -> Option<EndedDrag> {
        let drag = self.drag.take()?;
        let sizes = self.expected.clone().unwrap_or_else(|| drag.before.clone());
        let changed = self
            .visible()
            .iter()
            .zip(&sizes)
            .zip(&drag.before)
            .filter(|((_, now), before)| now != before)
            .map(|((entry, &now), _)| (entry.emit.clone(), now))
            .collect::<Vec<_>>();
        // A press that moved nothing reports nothing, though an active handle
        // still returns to Idle if the drag was interrupted externally.
        let report = (!changed.is_empty()).then_some((sizes, changed));
        Some(EndedDrag {
            handle: drag.handle,
            report,
        })
    }
}

/// How far a keyboard or screen reader step moves a handle.
const RESIZE_STEP: f32 = 10.0;
const HORIZONTAL_KEYS: &[(&str, bool, Points)] = &[
    ("left", true, px(-RESIZE_STEP)),
    ("right", true, px(RESIZE_STEP)),
];
const VERTICAL_KEYS: &[(&str, bool, Points)] = &[
    ("up", true, px(-RESIZE_STEP)),
    ("down", true, px(RESIZE_STEP)),
];

/// Where a handle goes: the boundary after panel `index`, its band
/// starting `at` along the axis.
#[derive(Debug, Clone, Copy, PartialEq)]
struct HandleSpot {
    axis: Axis,
    index: usize,
    at: Points,
}

/// How a panel is laid out along the group's axis.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PanelFlex {
    axis: Axis,
    hidden: bool,
    /// `None`: none of its own, so 0: the panels without a size share
    /// the space evenly whatever their content (`flex: 1`), as
    /// `gpui-base`'s unconstrained slots do.
    basis: Option<Points>,
    grow: f32,
    shrink: f32,
    min: Points,
    max: Option<Points>,
}

impl Default for PanelFlex {
    fn default() -> Self {
        Self {
            axis: Axis::Horizontal,
            hidden: false,
            basis: None,
            grow: 1.0,
            shrink: 1.0,
            min: PANEL_MIN_SIZE,
            max: None,
        }
    }
}

impl PanelFlex {
    fn apply(self, s: StyleRefinement) -> StyleRefinement {
        if self.hidden {
            return s.hidden();
        }
        let s = s.flex_grow(self.grow).flex_shrink(self.shrink);
        let s = s.basis(self.basis.unwrap_or(Points::ZERO));
        match (self.axis, self.max) {
            (Axis::Horizontal, max) => {
                let s = s.min_w(self.min);
                match max {
                    Some(max) => s.max_w(max),
                    None => s,
                }
            }
            (Axis::Vertical, max) => {
                let s = s.min_h(self.min);
                match max {
                    Some(max) => s.max_h(max),
                    None => s,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A group 600 wide: a panel of 200 (200 to 400) and one taking the rest.
    fn model() -> Model {
        let mut m = Model {
            axis: Axis::Horizontal,
            ..Model::default()
        };
        let props = |size, min, max| PanelProps {
            size,
            min,
            max,
            fixed: false,
            visible: true,
        };
        m.set_container(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(600.0), px(100.0)),
        ));
        m.register(
            0,
            props(Some(px(200.0)), px(200.0), Some(px(400.0))),
            Rc::new(|_| {}),
        );
        m.register(1, props(None, Points::ZERO, None), Rc::new(|_| {}));
        m.set_frame(
            0,
            Bounds::new(point(px(0.0), px(0.0)), size(px(200.0), px(100.0))),
        );
        m.set_frame(
            1,
            Bounds::new(point(px(200.0), px(0.0)), size(px(400.0), px(100.0))),
        );
        m
    }

    /// A group 900 wide: a panel taking the rest, then a fixed one of 300
    /// (220 to 480), as an inspector on the right.
    fn inspector() -> Model {
        let mut m = Model {
            axis: Axis::Horizontal,
            ..Model::default()
        };
        m.set_container(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(900.0), px(100.0)),
        ));
        let props = |size, min, max, fixed| PanelProps {
            size,
            min,
            max,
            fixed,
            visible: true,
        };
        m.register(0, props(None, px(320.0), None, false), Rc::new(|_| {}));
        m.register(
            1,
            props(Some(px(300.0)), px(220.0), Some(px(480.0)), true),
            Rc::new(|_| {}),
        );
        m.set_frame(
            0,
            Bounds::new(point(px(0.0), px(0.0)), size(px(600.0), px(100.0))),
        );
        m.set_frame(
            1,
            Bounds::new(point(px(600.0), px(0.0)), size(px(300.0), px(100.0))),
        );
        m
    }

    #[test]
    fn the_line_fills_the_point_between_the_panels_and_covers_neither() {
        // A desktop group lays its panels a line (`HANDLE_SIZE`) apart:
        // the band starts `HANDLE_PADDING` before the line, centered on the
        // gap's middle, so the line is exactly the gap, 600..601.
        let mut m = inspector();
        m.set_frame(
            1,
            Bounds::new(point(px(601.0), px(0.0)), size(px(299.0), px(100.0))),
        );
        let line = m.handles()[0].at + HANDLE_PADDING - HANDLE_SIZE / 2.0;
        assert_eq!(line, px(600.0));
        assert_eq!(line + HANDLE_SIZE, px(601.0));
    }

    #[test]
    fn the_handle_stops_where_the_panel_after_it_reaches_its_maximum() {
        let mut m = inspector();
        let at = |m: &Model| m.handles()[0].at + HANDLE_PADDING;
        assert_eq!(at(&m), px(600.0));
        m.start_drag(0, None);
        // 400 to the left: the inspector stops at 480, and so does the
        // handle, at 900 - 480, not under the pointer at 200.
        m.drag(px(-400.0));
        assert_eq!(m.flex(1).basis, Some(px(480.0)));
        assert_eq!(at(&m), px(420.0));
        let (sizes, _) = m.end_drag().expect("the drag resized");
        assert_eq!(sizes, [px(420.0), px(480.0)]);
    }

    #[test]
    fn a_drag_past_the_limit_tells_how_far_until_the_hand_is_back() {
        let mut m = inspector();
        m.entry_mut(0).unwrap().overdrag = Some(Rc::new(|_| {}));
        let over = |m: &mut Model, by: f32| {
            m.drag(px(by));
            m.overdrag(px(by)).map(|(_, over)| over)
        };
        m.start_drag(0, None);
        assert_eq!(over(&mut m, -100.0), None);
        assert_eq!(over(&mut m, -400.0), Some(px(-220.0)));
        assert_eq!(over(&mut m, -400.0), None);
        assert_eq!(over(&mut m, -100.0), Some(px(0.0)));
        assert_eq!(over(&mut m, -400.0), Some(px(-220.0)));
        m.drag = None;
        assert!(m.over.take().is_some());
    }

    #[test]
    fn a_drag_back_to_the_size_at_the_press_lays_the_panel_out_there() {
        let mut m = model();
        m.start_drag(0, None);
        m.drag(px(50.0));
        assert_eq!(m.flex(0).basis, Some(px(250.0)));
        // Back past its minimum: clamped to 200, its size at the press.
        m.drag(px(-30.0));
        assert_eq!(m.flex(0).basis, Some(px(200.0)));
        assert!(m.end_drag().is_none());
        assert_eq!(m.entry(0).unwrap().dragged, None);
    }

    #[test]
    fn a_drag_back_keeps_the_size_an_earlier_drag_gave() {
        let mut m = model();
        m.step(0, px(100.0)).expect("the step resized");
        m.set_frame(
            0,
            Bounds::new(point(px(0.0), px(0.0)), size(px(300.0), px(100.0))),
        );
        m.set_frame(
            1,
            Bounds::new(point(px(300.0), px(0.0)), size(px(300.0), px(100.0))),
        );
        m.start_drag(0, None);
        m.drag(px(50.0));
        m.drag(px(0.0));
        assert_eq!(m.flex(0).basis, Some(px(300.0)));
        assert!(m.end_drag().is_none());
    }

    #[test]
    fn resizing_the_container_ends_an_active_drag_and_reports_sizes() {
        let mut m = model();
        m.start_drag(0, None);
        m.drag(px(60.0));
        // Identical bounds and cross-axis-only resizes leave the drag active.
        let same = m.container.unwrap();
        assert!(m.set_container(same).is_none());
        assert!(
            m.set_container(Bounds::new(
                point(px(12.0), px(24.0)),
                size(px(600.0), px(220.0))
            ))
            .is_none()
        );
        assert!(m.expected.is_some());
        // A main-axis resize ends the drag and returns the last applied sizes.
        let ended = m
            .set_container(Bounds::new(
                point(px(12.0), px(24.0)),
                size(px(800.0), px(220.0)),
            ))
            .expect("main-axis container resize should end active drag");
        let (sizes, _) = ended
            .report
            .expect("drag moved panels before resize interrupted it");
        assert_eq!(sizes, [px(260.0), px(340.0)]);
        assert!(m.end_drag().is_none());
        assert!(m.expected.is_none());
    }

    #[test]
    fn inverted_or_non_finite_panel_bounds_are_normalized() {
        let props = |size, min, max| PanelProps {
            size,
            min,
            max,
            fixed: false,
            visible: true,
        };
        let mut m = Model {
            axis: Axis::Horizontal,
            ..Model::default()
        };
        m.set_container(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(400.0), px(100.0)),
        ));
        // Default min (100) with max (80): layout, accessibility, and drags
        // all see 80..80 instead of panicking or expanding to 100.
        m.register(
            0,
            props(None, PANEL_MIN_SIZE, Some(px(80.0))),
            Rc::new(|_| {}),
        );
        m.register(1, props(None, PANEL_MIN_SIZE, None), Rc::new(|_| {}));
        m.set_frame(
            0,
            Bounds::new(point(px(0.0), px(0.0)), size(px(80.0), px(100.0))),
        );
        m.set_frame(
            1,
            Bounds::new(point(px(80.0), px(0.0)), size(px(320.0), px(100.0))),
        );

        let flex = m.flex(0);
        assert_eq!(flex.min, px(80.0));
        assert_eq!(flex.max, Some(px(80.0)));
        let value = m.handle_value(0).expect("handle value");
        assert_eq!(
            (value.min, value.max, value.now),
            (Some(80.0), Some(80.0), Some(80.0))
        );

        m.start_drag(0, None);
        m.drag(px(40.0));
        m.drag(px(-40.0));
        assert!(m.end_drag().is_none());
        assert!(m.step(0, px(10.0)).is_none());
        assert!(m.step(0, px(-10.0)).is_none());

        // NaN and negative bounds normalize cleanly without poisoning totals.
        m.set_props(0, props(Some(px(150.0)), px(f32::NAN), Some(px(80.0))));
        assert_eq!(m.flex(0).min, px(80.0));
        assert_eq!(m.flex(0).basis, Some(px(80.0)));

        m.set_props(0, props(Some(px(150.0)), px(-20.0), Some(px(f32::NAN))));
        assert_eq!(m.flex(0).min, Points::ZERO);
        assert_eq!(m.flex(0).max, None);
        assert_eq!(m.flex(0).basis, Some(px(150.0)));

        m.set_props(0, props(Some(px(150.0)), PANEL_MIN_SIZE, Some(px(-10.0))));
        assert_eq!(m.flex(0).min, Points::ZERO);
        assert_eq!(m.flex(0).max, Some(Points::ZERO));
        assert_eq!(m.flex(0).basis, Some(Points::ZERO));
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Points> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    fn panel(size: Option<f32>, min: f32, max: Option<f32>, visible: bool) -> PanelProps {
        PanelProps {
            size: size.map(px),
            min: px(min),
            max: max.map(px),
            fixed: false,
            visible,
        }
    }

    fn add(m: &mut Model, id: u64, size: Option<f32>, min: f32, max: Option<f32>) {
        m.register(id, panel(size, min, max, true), Rc::new(|_| {}));
    }

    fn set_frames(m: &mut Model, specs: &[(u64, f32, f32)]) {
        for &(id, x, w) in specs {
            m.set_frame(id, rect(x, 0.0, w, 100.0));
        }
    }

    #[test]
    fn min_scale_cache_tracks_every_mutator() {
        let mut m = Model::default();
        for (id, min) in [(0, 100.0), (1, 200.0), (2, 100.0)] {
            add(&mut m, id, None, min, None);
        }
        assert_eq!(m.flex(0).min, px(100.0));

        // Gaps: 10 + 15 = 25; first container set (None -> Some) scales 400 into 200.
        set_frames(&mut m, &[(0, 0.0, 60.0), (1, 70.0, 60.0), (2, 145.0, 60.0)]);
        assert!(m.set_container(rect(0.0, 0.0, 225.0, 100.0)).is_none());
        assert_eq!(
            (m.flex(0).min, m.flex(1).min, m.flex(2).min),
            (px(50.0), px(100.0), px(50.0))
        );

        // Cross-axis change keeps horizontal scale; frame shift widens gap to 85 (room = 140).
        assert!(m.set_container(rect(0.0, 0.0, 225.0, 40.0)).is_none());
        assert_eq!(m.flex(0).min, px(50.0));
        m.set_frame(2, rect(205.0, 0.0, 60.0, 100.0));
        assert_eq!(m.flex(1).min, px(200.0) * (px(140.0) / px(400.0)));

        // Hiding panel 1 leaves [0, 2]: total = 200, gap = 145, room = 80 (hidden 1 uses same scale).
        m.set_props(1, panel(None, 200.0, None, false));
        assert_eq!(m.flex(0).min, px(100.0) * (px(80.0) / px(200.0)));
        assert_eq!(m.flex(1).min, px(200.0) * (px(80.0) / px(200.0)));

        // NaN min + inverted max normalizes to 50 (total = 150); axis flip uses height = 40, gaps = 0.
        m.set_props(0, panel(None, f32::NAN, Some(50.0), true));
        assert_eq!(m.flex(0).min, px(50.0) * (px(80.0) / px(150.0)));
        (m.axis, m.drag, m.expected) = (Axis::Vertical, None, None);
        m.sync();
        assert_eq!(m.flex(0).min, px(50.0) * (px(40.0) / px(150.0)));
        assert_eq!(m.flex(2).min, px(100.0) * (px(40.0) / px(150.0)));
    }

    #[test]
    fn handle_value_and_current_sizes_preserve_all_or_nothing_frames() {
        let mut m = Model::default();
        m.set_container(rect(0.0, 0.0, 300.0, 100.0));
        for id in 0..3 {
            add(&mut m, id, None, 50.0, None);
        }
        set_frames(&mut m, &[(0, 0.0, 100.0), (1, 100.0, 100.0)]);
        assert!(
            m.current_sizes().is_none() && m.handle_value(0).is_none() && m.handles().is_empty()
        );

        // Zero-length frame blocks frame-based sizes, while matching `expected` overrides.
        m.set_frame(2, rect(200.0, 0.0, 0.0, 100.0));
        assert!(m.current_sizes().is_none() && m.handle_value(0).is_none());
        m.expected = Some(vec![px(90.4), px(109.6), px(100.0)]);
        assert_eq!(m.handle_value(0).unwrap().now, Some(90.0));
        assert_eq!(m.handle_value(1).unwrap().now, Some(110.0));
        assert_eq!(m.handles().len(), 2);

        // Valid frames restore frame-based values once `expected` clears.
        m.set_frame(2, rect(200.0, 0.0, 100.0, 100.0));
        assert_eq!(m.current_sizes(), Some(vec![px(100.0); 3]));
        assert_eq!(m.handle_value(0).unwrap().now, Some(100.0));
        assert_eq!(m.handle_value(2).unwrap().now, Some(100.0));
        assert!(m.handle_value(3).is_none());
    }

    #[test]
    fn drag_follows_layout_after_middle_unregister_and_reorder() {
        let mut m = Model::default();
        m.set_container(rect(0.0, 0.0, 500.0, 100.0));
        add(&mut m, 0, Some(150.0), 50.0, None);
        add(&mut m, 1, Some(100.0), 50.0, None);
        add(&mut m, 2, None, 50.0, None);
        add(&mut m, 3, Some(150.0), 50.0, Some(250.0));
        m.unregister(1);
        m.unregister(99);
        assert!(m.entry(1).is_none());

        // Reorder frames to [3, 0, 2]; panel 2 is the sole flexible panel.
        set_frames(
            &mut m,
            &[(3, 0.0, 150.0), (0, 150.0, 150.0), (2, 300.0, 200.0)],
        );
        assert!(m.visible().iter().map(|e| e.id).eq([3, 0, 2]));
        let (stepped, _) = m.step(0, px(20.0)).expect("step resized");
        assert_eq!(stepped, [px(170.0), px(130.0), px(200.0)]);
        set_frames(
            &mut m,
            &[(3, 0.0, 170.0), (0, 170.0, 130.0), (2, 300.0, 200.0)],
        );

        // Drag handle 1 forward then back to press: restores `held` on 0, keeps 2 flexible.
        m.start_drag(1, None);
        m.drag(px(30.0));
        assert_eq!((m.flex(0).basis, m.flex(2).basis), (Some(px(160.0)), None));
        m.drag(px(0.0));
        assert_eq!(m.entry(0).unwrap().dragged, Some(px(130.0)));
        assert_eq!(m.entry(3).unwrap().dragged, Some(px(170.0)));
        assert_eq!(m.entry(2).unwrap().dragged, None);
        assert!(m.end_drag().is_none());
    }

    #[test]
    fn tied_and_collapsed_panels_return_to_creation_order() {
        let mut m = model();
        m.set_frame(0, rect(300.0, 0.0, 200.0, 100.0));
        assert_eq!(m.current_sizes().unwrap(), [px(400.0), px(200.0)]);
        m.set_frame(0, rect(200.0, 0.0, 200.0, 100.0));
        assert_eq!(m.current_sizes().unwrap(), [px(200.0), px(400.0)]);

        m.set_frame(0, rect(0.0, 0.0, 0.0, 100.0));
        assert!(m.visible().iter().map(|e| e.id).eq([1, 0]));
        m.set_frame(1, rect(0.0, 0.0, 0.0, 100.0));
        assert!(m.visible().iter().map(|e| e.id).eq([0, 1]));
        assert!(m.handles().is_empty());
    }

    #[test]
    fn only_visible_membership_changes_interrupt_a_drag() {
        let mut m = model();
        m.start_drag(0, None);
        m.drag(px(40.0));
        m.register(2, panel(None, 0.0, None, false), Rc::new(|_| {}));
        m.set_frame(2, rect(0.0, 0.0, 100.0, 100.0));
        m.unregister(2);
        assert!(m.drag.is_some());
        assert_eq!(m.current_sizes().unwrap(), [px(240.0), px(360.0)]);

        // The last panel disappears without changing the order of the rest.
        m.set_props(1, panel(None, 0.0, None, false));
        assert!(m.drag.is_none() && m.expected.is_none());
        assert!(m.handle_value(1).is_none());
        assert!(m.handles().is_empty());
    }

    #[test]
    fn drag_survives_frame_changes_until_panels_reorder() {
        let mut m = model();
        m.start_drag(0, None);
        m.drag(px(40.0));
        // Same-order frame during active drag keeps drag and expected; out-of-order clears both.
        m.set_frame(0, rect(0.0, 0.0, 210.0, 100.0));
        assert!(m.drag.is_some());
        assert_eq!(m.expected, Some(vec![px(240.0), px(360.0)]));
        m.set_frame(0, rect(250.0, 0.0, 210.0, 100.0));
        assert!(m.visible().iter().map(|e| e.id).eq([1, 0]));
        assert!(m.drag.is_none() && m.expected.is_none());
        // Non-drag frame clears expected after a step.
        m.set_frame(0, rect(0.0, 0.0, 200.0, 100.0));
        m.step(0, px(25.0)).expect("step resized");
        assert_eq!(m.expected, Some(vec![px(225.0), px(375.0)]));
        m.set_frame(0, rect(0.0, 0.0, 225.0, 100.0));
        assert!(m.expected.is_none());
    }

    #[test]
    fn all_sized_cache_updates_on_drag_reset_and_visibility() {
        let mut m = Model::default();
        m.set_container(rect(0.0, 0.0, 600.0, 100.0));
        add(&mut m, 0, Some(150.0), 100.0, None);
        add(&mut m, 1, None, 100.0, Some(225.0));
        add(&mut m, 2, None, 100.0, None);
        set_frames(
            &mut m,
            &[(0, 0.0, 150.0), (1, 150.0, 225.0), (2, 375.0, 225.0)],
        );
        assert_eq!(m.flex(0).grow, 0.0);

        // Hiding unsized panels flips `all_sized` on once none remain visible.
        m.set_props(2, panel(None, 100.0, None, false));
        assert_eq!(m.flex(0).grow, 0.0);
        m.set_props(1, panel(None, 100.0, Some(225.0), false));
        assert_eq!(m.flex(0).grow, 150.0);
        m.set_props(1, panel(None, 100.0, Some(225.0), true));
        m.set_props(2, panel(None, 100.0, None, true));
        assert_eq!(m.flex(0).grow, 0.0);

        // Dragging past panel 1's min gives 1 and 2 dragged sizes; drag(0) restores `held`.
        m.start_drag(0, None);
        m.drag(px(150.0));
        assert_eq!(m.flex(0).grow, 300.0);
        m.drag(px(0.0));
        assert_eq!(m.flex(0).grow, 0.0);
        m.drag(px(150.0));
        m.end_drag().expect("drag resized");
        assert_eq!(m.flex(0).grow, 300.0);

        // `reset_at`, `unregister`, and `register` keep `all_sized` in sync.
        assert!(m.reset_at(1));
        assert_eq!(m.flex(0).grow, 0.0);
        m.unregister(1);
        m.unregister(2);
        assert_eq!(m.flex(0).grow, 300.0);
        add(&mut m, 3, None, 100.0, None);
        assert_eq!(m.flex(0).grow, 0.0);
    }

    #[test]
    fn reset_at_arms_and_reports_only_changed_panels_after_layout() {
        let mut m = model();
        // No dragged override: reset does nothing and arms no report.
        assert!(!m.reset_at(0));
        assert!(m.finish_reset().is_none());

        // Drag panel 0 from 200 to 260, lay out, then reset.
        m.step(0, px(60.0)).expect("step resized");
        set_frames(&mut m, &[(0, 0.0, 260.0), (1, 260.0, 340.0)]);
        assert!(m.reset_at(0));
        assert_eq!(m.entry(0).unwrap().dragged, None);

        // If layout somehow kept the same frames, finish_reset reports nothing.
        assert!(m.finish_reset().is_none());

        // Drag again, lay out, reset, and apply the restored frames.
        m.step(0, px(60.0)).expect("step resized");
        set_frames(&mut m, &[(0, 0.0, 260.0), (1, 260.0, 340.0)]);
        assert!(m.reset_at(0));
        set_frames(&mut m, &[(0, 0.0, 200.0), (1, 200.0, 400.0)]);
        let (sizes, changed) = m.finish_reset().expect("reset changed both panels");
        assert_eq!(sizes, [px(200.0), px(400.0)]);
        assert_eq!(changed.len(), 2);
        assert!(m.finish_reset().is_none());
    }

    #[test]
    fn a_reset_laid_out_before_its_press_is_released_still_reports() {
        let mut m = model();
        m.step(0, px(60.0)).expect("step resized");
        set_frames(&mut m, &[(0, 0.0, 260.0), (1, 260.0, 340.0)]);
        // The double-click's press went down on the handle (a drag begins
        // there), is reported, and the reset is laid out before the finger
        // lifts.
        m.start_drag(0, None);
        assert!(m.reset_at(0));
        set_frames(&mut m, &[(0, 0.0, 200.0), (1, 200.0, 400.0)]);
        let (sizes, changed) = m.finish_reset().expect("reset changed both panels");
        assert_eq!(sizes, [px(200.0), px(400.0)]);
        assert_eq!(changed.len(), 2);
        // The release ends no drag and reports nothing again.
        assert!(m.end_drag().is_none());
        assert_eq!(m.entry(0).unwrap().dragged, None);

        // A drag of another handle, begun before the reset, still decides
        // the sizes: the reset does not end it and reports nothing.
        let mut m = Model::default();
        m.set_container(rect(0.0, 0.0, 600.0, 100.0));
        for id in 0..3 {
            add(&mut m, id, Some(200.0), 100.0, None);
        }
        set_frames(
            &mut m,
            &[(0, 0.0, 200.0), (1, 200.0, 200.0), (2, 400.0, 200.0)],
        );
        m.step(0, px(40.0)).expect("step resized");
        set_frames(
            &mut m,
            &[(0, 0.0, 240.0), (1, 240.0, 160.0), (2, 400.0, 200.0)],
        );
        m.start_drag(1, None);
        m.drag(px(20.0));
        assert!(m.reset_at(0));
        assert!(m.drag.is_some());
        assert!(m.finish_reset().is_none());
    }

    #[test]
    fn pending_reset_is_cleared_by_superseded_interactions() {
        // Container main-axis resize cancels a pending reset.
        let mut m = model();
        m.step(0, px(50.0)).expect("step resized");
        set_frames(&mut m, &[(0, 0.0, 250.0), (1, 250.0, 350.0)]);
        assert!(m.reset_at(0));
        let _ = m.set_container(rect(0.0, 0.0, 700.0, 100.0));
        set_frames(&mut m, &[(0, 0.0, 200.0), (1, 200.0, 500.0)]);
        assert!(m.finish_reset().is_none());

        // Starting a drag cancels a pending reset.
        let mut m = model();
        m.step(0, px(50.0)).expect("step resized");
        set_frames(&mut m, &[(0, 0.0, 250.0), (1, 250.0, 350.0)]);
        assert!(m.reset_at(0));
        m.start_drag(0, None);
        assert!(m.finish_reset().is_none());

        // App prop update cancels a pending reset.
        let mut m = model();
        m.step(0, px(50.0)).expect("step resized");
        set_frames(&mut m, &[(0, 0.0, 250.0), (1, 250.0, 350.0)]);
        assert!(m.reset_at(0));
        m.set_props(0, panel(Some(220.0), 200.0, Some(400.0), true));
        set_frames(&mut m, &[(0, 0.0, 220.0), (1, 220.0, 380.0)]);
        assert!(m.finish_reset().is_none());
    }

    #[test]
    fn multi_move_drag_past_neighbor_min_does_not_compound_and_reverses_cleanly() {
        let mut m = Model::default();
        m.set_container(rect(0.0, 0.0, 1182.0, 100.0));
        add(&mut m, 0, Some(394.0), 48.0, Some(774.0));
        add(&mut m, 1, Some(394.0), 360.0, Some(1086.0));
        add(&mut m, 2, Some(394.0), 48.0, Some(774.0));
        set_frames(
            &mut m,
            &[(0, 0.0, 394.0), (1, 394.0, 394.0), (2, 788.0, 394.0)],
        );

        // Dragging handle 1 left across multiple moves pushes past panel 1's
        // minimum into panel 0 without compounding, and moving back restores
        // panel 0 instead of shrinking it further.
        m.start_drag(1, None);
        for (by, expected) in [
            (-20.0, [394.0, 374.0, 414.0]),
            (-40.0, [388.0, 360.0, 434.0]),
            (-60.0, [368.0, 360.0, 454.0]),
            (-80.0, [348.0, 360.0, 474.0]),
            (-60.0, [368.0, 360.0, 454.0]),
            (-160.0, [268.0, 360.0, 554.0]),
        ] {
            m.drag(px(by));
            assert_eq!(
                m.current_sizes().unwrap(),
                expected.map(px),
                "handle 1 drag by {by}"
            );
        }
        // Non-finite offset is ignored without disturbing the active drag.
        m.drag(px(f32::NAN));
        assert_eq!(m.current_sizes().unwrap(), [268.0, 360.0, 554.0].map(px));
        m.drag(px(0.0));
        assert_eq!(m.current_sizes().unwrap(), [394.0, 394.0, 394.0].map(px));
        assert!(m.end_drag().is_none());

        // Dragging handle 0 right past panel 1's minimum into panel 2 and
        // returning to origin unwinds panel 2 first and restores all three.
        m.start_drag(0, None);
        for (by, expected) in [
            (400.0, [774.0, 360.0, 48.0]),
            (200.0, [594.0, 360.0, 228.0]),
            (20.0, [414.0, 374.0, 394.0]),
            (0.0, [394.0, 394.0, 394.0]),
        ] {
            m.drag(px(by));
            assert_eq!(
                m.current_sizes().unwrap(),
                expected.map(px),
                "handle 0 drag by {by}"
            );
        }
        assert!(m.end_drag().is_none());

        // Unsized panels with unbounded max restore `held = None` when a
        // multi-panel drag returns to the press position.
        let mut flex_model = Model::default();
        flex_model.set_container(rect(0.0, 0.0, 600.0, 100.0));
        add(&mut flex_model, 0, Some(150.0), 100.0, None);
        add(&mut flex_model, 1, None, 100.0, None);
        add(&mut flex_model, 2, None, 100.0, None);
        set_frames(
            &mut flex_model,
            &[(0, 0.0, 150.0), (1, 150.0, 225.0), (2, 375.0, 225.0)],
        );
        flex_model.start_drag(0, None);
        flex_model.drag(px(200.0));
        assert_eq!(
            flex_model.current_sizes().unwrap(),
            [350.0, 100.0, 150.0].map(px)
        );
        assert_eq!(flex_model.flex(0).grow, 350.0);
        flex_model.drag(px(0.0));
        assert_eq!(
            flex_model.current_sizes().unwrap(),
            [150.0, 225.0, 225.0].map(px)
        );
        assert_eq!(flex_model.flex(0).grow, 0.0);
        assert!(flex_model.end_drag().is_none());

        // A fixed panel stays skipped across repeated moves past a neighbor's min.
        let mut fixed = Model::default();
        fixed.set_container(rect(0.0, 0.0, 800.0, 100.0));
        add(&mut fixed, 0, Some(200.0), 100.0, None);
        fixed.register(
            1,
            PanelProps {
                size: Some(px(200.0)),
                min: px(100.0),
                max: None,
                fixed: true,
                visible: true,
            },
            Rc::new(|_| {}),
        );
        add(&mut fixed, 2, Some(200.0), 100.0, None);
        add(&mut fixed, 3, Some(200.0), 100.0, None);
        set_frames(
            &mut fixed,
            &[
                (0, 0.0, 200.0),
                (1, 200.0, 200.0),
                (2, 400.0, 200.0),
                (3, 600.0, 200.0),
            ],
        );
        fixed.start_drag(2, None);
        for (by, expected) in [
            (-150.0, [150.0, 200.0, 100.0, 350.0]),
            (-170.0, [130.0, 200.0, 100.0, 370.0]),
            (-150.0, [150.0, 200.0, 100.0, 350.0]),
        ] {
            fixed.drag(px(by));
            assert_eq!(
                fixed.current_sizes().unwrap(),
                expected.map(px),
                "fixed handle 2 drag by {by}"
            );
        }
        let (sizes, _) = fixed.end_drag().expect("fixed drag resized");
        assert_eq!(sizes, [150.0, 200.0, 100.0, 350.0].map(px));
    }
}
