//! What the browser bridge (`bindings.rs`) holds across the boundary by
//! number: the Rust class instances the page holds, by the id the page keeps
//! for each, and the page's values Rust holds as callbacks, by the identity
//! the page gives each. Both look up in O(1) and stay as large as what is
//! held, not as everything ever handed across. Nothing here calls the
//! browser: `tests/text` builds this module on the host.

use std::rc::{Rc, Weak};

use rustc_hash::FxHashMap;

/// The fewest entries [`Callbacks`] drops the let-go ones at.
pub(crate) const SWEEP_CALLBACKS_FROM: usize = 64;

/// The class instances the page holds (`JsHost::wrap`, `construct`), by id. An
/// instance keeps its id while it is held, so one given to the page twice is
/// one JS object (`values.wrap`), and the id of one let go (`release`, once
/// the page's object for it is collected) is given to the next. Ids start at
/// 1: 0 is the page's "no instance".
pub(crate) struct Instances<T: ?Sized> {
    slots: Vec<Option<Rc<T>>>,
    /// The id of each held instance, by its address.
    ids: FxHashMap<*const (), u32>,
    /// The indices of released slots, taken before the table grows.
    free: Vec<u32>,
}

impl<T: ?Sized> Default for Instances<T> {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            ids: FxHashMap::default(),
            free: Vec::new(),
        }
    }
}

impl<T: ?Sized> Instances<T> {
    /// The id of `instance`: its own while it is held, else a released one
    /// or a new one.
    pub(crate) fn keep(&mut self, instance: Rc<T>) -> u32 {
        let address = Rc::as_ptr(&instance).cast::<()>();
        if let Some(&id) = self.ids.get(&address) {
            return id;
        }
        let index = match self.free.pop() {
            Some(index) => {
                self.slots[index as usize] = Some(instance);
                index
            }
            None => {
                self.slots.push(Some(instance));
                (self.slots.len() - 1) as u32
            }
        };
        self.ids.insert(address, index + 1);
        index + 1
    }

    /// The instance `id` names, while it is held.
    pub(crate) fn get(&self, id: u32) -> Option<&Rc<T>> {
        self.slots.get(id.wrapping_sub(1) as usize)?.as_ref()
    }

    /// Lets `id` go and returns its instance, for the caller to drop once
    /// it no longer borrows the table (its drop may run app code). An id not
    /// held, released already or never given, is ignored: the page can
    /// release one twice (an object made for an instance whose first object
    /// was collected, both finalized), and no id may be free twice.
    pub(crate) fn release(&mut self, id: u32) -> Option<Rc<T>> {
        let index = id.wrapping_sub(1);
        let instance = self.slots.get_mut(index as usize)?.take()?;
        self.ids.remove(&Rc::as_ptr(&instance).cast::<()>());
        self.free.push(index);
        Some(instance)
    }

    /// The held instances, with their ids.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (u32, &Rc<T>)> {
        (1u32..)
            .zip(&self.slots)
            .filter_map(|(id, slot)| Some((id, slot.as_ref()?)))
    }
}

/// The page's values Rust holds as callbacks (`JsHost::callback`, `retain`), by the
/// identity the page gives each object, held weakly: one value is one handle
/// while Rust holds it. Every function has an identity of its own, closures
/// made on each render too, so the entries of handles let go are dropped
/// whenever the table has doubled since they last were (amortized O(1)).
pub(crate) struct Callbacks<T> {
    handles: FxHashMap<u32, Weak<T>>,
    /// The length at which `insert` next drops the let-go entries.
    sweep_at: usize,
}

impl<T> Default for Callbacks<T> {
    fn default() -> Self {
        Self {
            handles: FxHashMap::default(),
            sweep_at: SWEEP_CALLBACKS_FROM,
        }
    }
}

impl<T> Callbacks<T> {
    /// The handle held for `identity`, while one is.
    pub(crate) fn get(&self, identity: u32) -> Option<Rc<T>> {
        self.handles.get(&identity).and_then(Weak::upgrade)
    }

    /// Holds `handle` for `identity`, in place of one let go.
    pub(crate) fn insert(&mut self, identity: u32, handle: &Rc<T>) {
        if self.handles.len() >= self.sweep_at {
            // Only `Weak`s are dropped: no handle's drop runs here.
            self.handles.retain(|_, entry| entry.strong_count() != 0);
            self.sweep_at = (self.handles.len() * 2).max(SWEEP_CALLBACKS_FROM);
        }
        self.handles.insert(identity, Rc::downgrade(handle));
    }

    /// Every entry, held or let go (a stopped run's).
    pub(crate) fn into_weak(self) -> impl Iterator<Item = Weak<T>> {
        self.handles.into_values()
    }
}
