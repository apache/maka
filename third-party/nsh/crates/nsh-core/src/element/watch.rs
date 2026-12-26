//! Views watching a scroll view they did not make ([`super::watch_scroll`]):
//! a scroll bar of the app's own following a scroll view or a list
//! elsewhere in the tree, as `gpui-base`'s `Scrollbar`
//! follows its scroll handle.
//!
//! The platforms report every scroll view's offset, whoever listens, and the
//! core lays the content out: a scroll watch costs nothing until the core,
//! at the end of a commit round, finds what it watches changed and runs its
//! handler (another round follows, so what the handler changes goes out in
//! the same batch). Targets are resolved again in every commit, so a
//! watch made before its target is mounted (a ref set later in the same
//! render) finds it when it is.
//!
//! Views also watch the order of elements they did not make
//! ([`super::watch_order`]): a toolbar's items, wherever they are in it.
//! Components render in the order the core makes them, not the tree's (an
//! item inside a group renders after the toolbar's later children), so a
//! group that moves the focus between its items asks the core for their
//! order. Such a watch costs nothing until it is invalidated (an item came)
//! or a node moves inside the subtree its elements share (their nearest
//! common ancestor when the core last looked); the core then puts its
//! elements in tree order at the end of the round. A move elsewhere (a
//! keyed list of rows reordered, each row with a group of its own) leaves
//! it alone: nothing outside that subtree orders its elements.
//!
//! Views also watch the keyboard focus come into an element and leave it
//! ([`super::ElementRef::on_focus_in`], `on_focus_out`, GPUI's
//! `on_focus_in` / `on_focus_out` of a focus handle): the core knows
//! which views are in `focus-within`, so such a watch costs nothing until
//! the focus moves, and its handler runs at the end of that commit round.
//!
//! Views also watch where an element is ([`super::watch_measure`]): what
//! `ref.measure()` answers, in the commit that moved it. A view whose look
//! depends on where it sits in its window (`nsh-base`'s `TitleBar`, which
//! keeps clear of the window controls) follows its ancestors' moves this
//! way: its own `on_layout` hears only a change of its frame in its
//! parent, and a `measure()` it starts from there answers after the batch
//! went out, so the platform would draw a frame of the old place first.
//! Such a watch costs a walk up its element's ancestors at the end of each
//! commit round.

use std::{cell::Cell, rc::Rc};

use crate::{
    Measurement, NodeId,
    element::{ElementRef, Signal, element_ref::RefTarget, events::ScrollEvent},
    geometry::{Points, Size},
};

/// A scroll watch's handler.
pub(crate) type ScrollHandler = Rc<dyn Fn(&ScrollEvent)>;

/// One view's watch of a node.
pub(crate) struct Watch {
    pub(crate) id: u32,
    /// The node watched, resolved again in every commit.
    pub(crate) target: Rc<dyn Fn() -> Option<NodeId>>,
    /// Hears the target's offset, content size or viewport change.
    pub(crate) handler: ScrollHandler,
    /// What it last reported.
    pub(crate) last: Option<ScrollEvent>,
}

/// An order watch's handler: the order of the elements, as indices into
/// the list it was given, and of each element of that list whether its node
/// is out of the tree. Returns whether it changed anything (another round
/// runs).
pub(crate) type OrderHandler = Rc<dyn Fn(&[usize], &[bool]) -> bool>;

/// What an order watch asks for its elements when the core looks.
pub(crate) type OrderElements = Rc<dyn Fn() -> Vec<ElementRef>>;

/// One view's watch of the order of elements.
pub(crate) struct Order {
    pub(crate) id: u32,
    /// The elements, asked when the core looks.
    pub(crate) elements: OrderElements,
    pub(crate) handler: OrderHandler,
    /// Whether it also follows its elements out of the tree and back
    /// ([`super::watch_placement`]).
    pub(crate) placement: bool,
    /// Whether an element it follows was out of the tree when the core last looked.
    pub(crate) away: Rc<Cell<bool>>,
    /// Whether the core looks at the end of the round.
    pub(crate) dirty: Rc<Cell<bool>>,
    /// The nearest common ancestor of the elements in the tree when the
    /// core last looked: only a move inside it can reorder them. `None`
    /// before the first look, while none of them is in the tree and while
    /// one whose placement it follows is away (any move makes the core look
    /// again).
    pub(crate) container: Rc<Cell<Option<NodeId>>>,
}

/// A focus watch's handler: whether the focus is within its element now.
pub(crate) type FocusHandler = Rc<dyn Fn(bool)>;

/// One view's watch of the focus coming into an element and leaving it.
pub(crate) struct FocusWatch {
    pub(crate) id: u32,
    /// The element watched, resolved again whenever the core looks.
    pub(crate) target: Rc<dyn Fn() -> Option<NodeId>>,
    /// Hears the focus come in (`true`) or leave (`false`).
    pub(crate) handler: FocusHandler,
    /// Whether the focus was within it when the core last looked; `None`
    /// before the core first found it, so a watch made while the focus is
    /// in its element hears it leave, not come. `false` once its element
    /// is gone, so the ref's next element hears the focus come in.
    pub(crate) last: Option<bool>,
}

/// A measure watch's handler: where its element is now, and the size of
/// the root view its page position is in.
pub(crate) type MeasureHandler = Rc<dyn Fn(&Measurement, Size<Points>)>;

/// One view's watch of where an element is.
pub(crate) struct MeasureWatch {
    pub(crate) id: u32,
    /// The element watched, resolved again whenever the core looks.
    pub(crate) target: Rc<dyn Fn() -> Option<NodeId>>,
    /// Hears where the element is, when first found and on every change.
    pub(crate) handler: MeasureHandler,
    /// What it last reported; `None` before the core found the element
    /// and while it is not laid out, so the next element found is heard.
    pub(crate) last: Option<(Measurement, Size<Points>)>,
}

/// The resolved layout direction of the node carrying an element ref.
pub(crate) struct DirectionWatch {
    pub(crate) id: u32,
    pub(crate) target: RefTarget,
    pub(crate) rtl: Signal<Option<bool>>,
}

/// The views' watches, oldest first.
#[derive(Default)]
pub(crate) struct Watches {
    next: u32,
    pub(crate) list: Vec<Watch>,
    pub(crate) orders: Vec<Order>,
    /// How many of `orders` follow their elements' placement.
    pub(crate) placements: usize,
    /// Whether an element one of them follows is out of the tree.
    pub(crate) away: bool,
    pub(crate) focus: Vec<FocusWatch>,
    pub(crate) measures: Vec<MeasureWatch>,
    pub(crate) directions: Vec<DirectionWatch>,
    pub(crate) directions_dirty: bool,
}

impl Watches {
    /// Adds a watch; its id.
    pub(crate) fn add(
        &mut self,
        target: Rc<dyn Fn() -> Option<NodeId>>,
        handler: ScrollHandler,
    ) -> u32 {
        let id = self.next;
        self.next += 1;
        self.list.push(Watch {
            id,
            target,
            handler,
            last: None,
        });
        id
    }

    /// Removes watch `id`; returns it so it is dropped outside the borrow
    /// (its handler may own what removes others).
    pub(crate) fn remove(&mut self, id: u32) -> Option<Watch> {
        let i = self.list.iter().position(|w| w.id == id)?;
        Some(self.list.remove(i))
    }

    /// Adds an order watch, to look at in this round; its id and its flag.
    pub(crate) fn add_order(
        &mut self,
        elements: Rc<dyn Fn() -> Vec<ElementRef>>,
        handler: OrderHandler,
        placement: bool,
    ) -> (u32, Rc<Cell<bool>>) {
        let id = self.next;
        self.next += 1;
        let dirty = Rc::new(Cell::new(true));
        self.placements += usize::from(placement);
        self.orders.push(Order {
            id,
            elements,
            handler,
            placement,
            away: Rc::default(),
            dirty: dirty.clone(),
            container: Rc::new(Cell::new(None)),
        });
        (id, dirty)
    }

    /// Removes order watch `id`; returns it so it is dropped outside the
    /// borrow.
    pub(crate) fn remove_order(&mut self, id: u32) -> Option<Order> {
        let i = self.orders.iter().position(|w| w.id == id)?;
        let order = self.orders.remove(i);
        self.placements -= usize::from(order.placement);
        if order.away.get() {
            self.away = self.orders.iter().any(|o| o.away.get());
        }
        Some(order)
    }

    /// Whether an order watch waits to be looked at.
    pub(crate) fn orders_dirty(&self) -> bool {
        self.orders.iter().any(|o| o.dirty.get())
    }

    /// Adds a focus watch; its id.
    pub(crate) fn add_focus(
        &mut self,
        target: Rc<dyn Fn() -> Option<NodeId>>,
        handler: FocusHandler,
    ) -> u32 {
        let id = self.next;
        self.next += 1;
        self.focus.push(FocusWatch {
            id,
            target,
            handler,
            last: None,
        });
        id
    }

    /// Removes focus watch `id`; returns it so it is dropped outside the
    /// borrow.
    pub(crate) fn remove_focus(&mut self, id: u32) -> Option<FocusWatch> {
        let i = self.focus.iter().position(|w| w.id == id)?;
        Some(self.focus.remove(i))
    }

    /// Whether a focus watch has not found its element yet.
    pub(crate) fn focus_unresolved(&self) -> bool {
        self.focus.iter().any(|w| w.last.is_none())
    }

    /// Adds a measure watch; its id.
    pub(crate) fn add_measure(
        &mut self,
        target: Rc<dyn Fn() -> Option<NodeId>>,
        handler: MeasureHandler,
    ) -> u32 {
        let id = self.next;
        self.next += 1;
        self.measures.push(MeasureWatch {
            id,
            target,
            handler,
            last: None,
        });
        id
    }

    /// Removes measure watch `id`; returns it so it is dropped outside the
    /// borrow.
    pub(crate) fn remove_measure(&mut self, id: u32) -> Option<MeasureWatch> {
        let i = self.measures.iter().position(|w| w.id == id)?;
        Some(self.measures.remove(i))
    }

    pub(crate) fn add_direction(&mut self, target: RefTarget, rtl: Signal<Option<bool>>) -> u32 {
        let id = self.next;
        self.next += 1;
        self.directions.push(DirectionWatch { id, target, rtl });
        self.directions_dirty = true;
        id
    }
}

/// A watch of the order of elements ([`super::watch_order`]): tells the
/// core to look at it again.
#[doc(hidden)]
#[derive(Clone)]
pub struct OrderWatch {
    dirty: Rc<Cell<bool>>,
}

impl OrderWatch {
    pub(crate) fn new(dirty: Rc<Cell<bool>>) -> Self {
        Self { dirty }
    }

    /// The elements changed (one came): the core puts them in tree order at
    /// the end of this commit round, and the handler hears it in the same
    /// batch.
    pub fn invalidate(&self) {
        self.dirty.set(true);
    }
}

impl std::fmt::Debug for OrderWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OrderWatch")
            .field("dirty", &self.dirty.get())
            .finish()
    }
}
