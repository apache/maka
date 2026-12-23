//! Thread-locals that share one OS key on Android ([`pooled_thread_local!`]).
//!
//! Rust has no native thread-locals on Android (no `target_thread_local`):
//! std's `thread_local!` makes one `pthread_key_create` key per static, the
//! first time any thread uses it, and never frees it. A process has 128
//! keys (`PTHREAD_KEYS_MAX`), shared with ART, the system's libraries and
//! the graphics drivers, and std aborts the process when it cannot make one
//! (`out of TLS keys`), at whichever static happens to be the one too many.
//! The statics NSH declares with [`pooled_thread_local!`] keep their values
//! in one table per thread under a single key there; on other targets the
//! macro is std's `thread_local!`.
//!
//! A value is made the first time its thread reads it, as std's are. When
//! the thread exits, its values drop last made first while the others stay
//! readable: one being dropped answers [`AccessError`] (std's key does the
//! same while its destructor runs), and one made again meanwhile drops in
//! the thread's next round of key destructors, as std's would.
//!
//! [`pooled_thread_local!`]: crate::pooled_thread_local

use std::{
    any::Any,
    cell::{Cell, RefCell},
    fmt,
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

/// A thread-local static declared with [`pooled_thread_local!`] on Android:
/// the methods of std's `LocalKey`, on a value kept in the thread's table.
///
/// [`pooled_thread_local!`]: crate::pooled_thread_local
pub struct LocalKey<T: 'static> {
    init: fn() -> T,
    /// Its slot in every thread's table, plus one (0: no slot yet).
    slot: AtomicUsize,
}

/// The error of [`LocalKey::try_with`]: the value is being dropped as its
/// thread exits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct AccessError;

impl fmt::Display for AccessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("already destroyed")
    }
}

impl std::error::Error for AccessError {}

impl<T: 'static> LocalKey<T> {
    /// A key whose value on each thread is `init()`, made on first use.
    #[doc(hidden)]
    pub const fn new(init: fn() -> T) -> Self {
        Self {
            init,
            slot: AtomicUsize::new(0),
        }
    }

    /// Calls `f` with this thread's value.
    ///
    /// # Panics
    ///
    /// When the value is being dropped as the thread exits, as std's does.
    pub fn with<F, R>(&'static self, f: F) -> R
    where
        F: FnOnce(&T) -> R,
    {
        match self.try_with(f) {
            Ok(r) => r,
            Err(e) => panic!(
                "cannot access a Thread Local Storage value during or after destruction: {e:?}"
            ),
        }
    }

    /// Calls `f` with this thread's value, or fails while the value is
    /// being dropped as the thread exits.
    pub fn try_with<F, R>(&'static self, f: F) -> Result<R, AccessError>
    where
        F: FnOnce(&T) -> R,
    {
        let slot = self.slot();
        let value = match Pool::get(slot)? {
            Some(value) => value,
            // Made outside the table's borrow: `init` may read other keys.
            None => Pool::put(slot, Box::new((self.init)())),
        };
        // SAFETY: a value stays in its box until `drain` drops it as the
        // thread exits, never while a call of this thread uses it; the one
        // other replacement, a recursive initialization's (`Pool::put`),
        // happens before this call has the value.
        let value = unsafe { &*value };
        match value.downcast_ref() {
            Some(value) => Ok(f(value)),
            None => unreachable!("a slot holds its own key's type"),
        }
    }

    /// Makes this thread's value `value` without running `init`, unless it
    /// has one (std's `set` skips `init` the same way).
    fn init_with(&'static self, value: T) -> Result<(), T> {
        let slot = self.slot();
        match Pool::get(slot) {
            Ok(None) => {
                Pool::put(slot, Box::new(value));
                Ok(())
            }
            _ => Err(value),
        }
    }

    fn slot(&self) -> usize {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        // Relaxed: the number is all two threads have to agree on.
        let slot = match self.slot.load(Ordering::Relaxed) {
            0 => {
                let next = NEXT.fetch_add(1, Ordering::Relaxed);
                match self
                    .slot
                    .compare_exchange(0, next, Ordering::Relaxed, Ordering::Relaxed)
                {
                    Ok(_) => next,
                    Err(taken) => taken,
                }
            }
            slot => slot,
        };
        slot - 1
    }
}

impl<T: 'static> LocalKey<Cell<T>> {
    /// Sets this thread's value.
    pub fn set(&'static self, value: T) {
        if let Err(cell) = self.init_with(Cell::new(value)) {
            self.with(|c| c.set(cell.into_inner()));
        }
    }

    /// A copy of this thread's value.
    pub fn get(&'static self) -> T
    where
        T: Copy,
    {
        self.with(Cell::get)
    }

    /// Takes this thread's value, leaving `Default::default()`.
    pub fn take(&'static self) -> T
    where
        T: Default,
    {
        self.with(Cell::take)
    }

    /// Replaces this thread's value, returning the old one.
    pub fn replace(&'static self, value: T) -> T {
        self.with(|cell| cell.replace(value))
    }
}

impl<T: 'static> LocalKey<RefCell<T>> {
    /// Calls `f` with this thread's value borrowed.
    pub fn with_borrow<F, R>(&'static self, f: F) -> R
    where
        F: FnOnce(&T) -> R,
    {
        self.with(|cell| f(&cell.borrow()))
    }

    /// Calls `f` with this thread's value borrowed mutably.
    pub fn with_borrow_mut<F, R>(&'static self, f: F) -> R
    where
        F: FnOnce(&mut T) -> R,
    {
        self.with(|cell| f(&mut cell.borrow_mut()))
    }

    /// Sets this thread's value.
    pub fn set(&'static self, value: T) {
        if let Err(cell) = self.init_with(RefCell::new(value)) {
            self.with_borrow_mut(|v| *v = cell.into_inner());
        }
    }

    /// Takes this thread's value, leaving `Default::default()`.
    pub fn take(&'static self) -> T
    where
        T: Default,
    {
        self.with_borrow_mut(std::mem::take)
    }

    /// Replaces this thread's value, returning the old one.
    pub fn replace(&'static self, value: T) -> T {
        self.with_borrow_mut(|v| std::mem::replace(v, value))
    }
}

enum Slot {
    Empty,
    Live(Box<dyn Any>),
    /// Its value is dropping as the thread exits.
    Dropping,
}

/// A thread's values, by their key's slot.
#[derive(Default)]
struct Pool {
    slots: RefCell<Vec<Slot>>,
}

/// The one OS key: its value on a thread is that thread's `Pool`.
fn key() -> libc::pthread_key_t {
    static KEY: OnceLock<libc::pthread_key_t> = OnceLock::new();
    *KEY.get_or_init(|| {
        let mut key: libc::pthread_key_t = 0;
        // SAFETY: `key` is a valid place to write the key to, and `drain`
        // has the destructor's signature.
        let made = unsafe { libc::pthread_key_create(&mut key, Some(drain)) };
        assert_eq!(made, 0, "pthread_key_create failed: out of TLS keys");
        key
    })
}

impl Pool {
    /// Calls `f` with this thread's pool, made on first use.
    fn with<R>(f: impl FnOnce(&Pool) -> R) -> R {
        let key = key();
        // SAFETY: `key` is a live key.
        let mut pool = unsafe { libc::pthread_getspecific(key) }.cast::<Pool>();
        if pool.is_null() {
            pool = Box::into_raw(Box::<Pool>::default());
            // SAFETY: `key` is a live key.
            let set = unsafe { libc::pthread_setspecific(key, pool.cast()) };
            assert_eq!(set, 0, "pthread_setspecific failed");
        }
        // SAFETY: the key's value on this thread is a pool this module
        // leaked for it, freed only by `drain` as the thread exits, which
        // never runs while a call of this thread is inside `with`.
        f(unsafe { &*pool })
    }

    /// The value in `slot`: `None` when there is none yet.
    fn get(slot: usize) -> Result<Option<*const dyn Any>, AccessError> {
        Pool::with(|pool| match pool.slots.borrow().get(slot) {
            Some(Slot::Live(value)) => Ok(Some(&**value as *const dyn Any)),
            Some(Slot::Dropping) => Err(AccessError),
            Some(Slot::Empty) | None => Ok(None),
        })
    }

    /// Puts `value` in `slot`; where it lives until the thread exits.
    fn put(slot: usize, value: Box<dyn Any>) -> *const dyn Any {
        let at: *const dyn Any = &*value;
        let old = Pool::with(|pool| {
            let mut slots = pool.slots.borrow_mut();
            if slots.len() <= slot {
                slots.resize_with(slot + 1, || Slot::Empty);
            }
            std::mem::replace(&mut slots[slot], Slot::Live(value))
        });
        // A value its own `init` made already (a recursive initialization),
        // replaced as std replaces it; dropped outside the table's borrow.
        drop(old);
        at
    }
}

/// The key's destructor: drops the exiting thread's values, last made first.
unsafe extern "C" fn drain(pool: *mut libc::c_void) {
    // The system cleared the key before calling this; set it again so that
    // a value can read the others as it drops.
    // SAFETY: `key()` is the live key this destructor belongs to.
    unsafe { libc::pthread_setspecific(key(), pool) };
    // SAFETY: `pool` is the pool `Pool::with` leaked for this thread.
    let table = unsafe { &*pool.cast::<Pool>() };
    let mut slot = table.slots.borrow().len();
    while slot > 0 {
        slot -= 1;
        let value = match table.slots.borrow_mut().get_mut(slot) {
            Some(live @ Slot::Live(_)) => std::mem::replace(live, Slot::Dropping),
            _ => continue,
        };
        drop(value);
        table.slots.borrow_mut()[slot] = Slot::Empty;
    }
    if table
        .slots
        .borrow()
        .iter()
        .any(|s| matches!(s, Slot::Live(_)))
    {
        // Made again while the others dropped: the key keeps the pool, so
        // the thread's next round of destructors drops them.
        return;
    }
    // SAFETY: `key()` is a live key.
    unsafe { libc::pthread_setspecific(key(), std::ptr::null()) };
    // SAFETY: as above; the key no longer holds it and nothing else does.
    drop(unsafe { Box::from_raw(pool.cast::<Pool>()) });
}

#[cfg(test)]
#[path = "pooled_tls_tests.rs"]
mod tests;
