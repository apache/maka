use std::{cmp::Reverse, collections::BinaryHeap, time::Duration};

use nsh_core::time::Instant;
use rquickjs::{Function, Persistent, Value};
use rustc_hash::FxHashMap;

/// A timer's callback and the extra arguments `setTimeout` was given for it.
pub(crate) struct Callback {
    pub(crate) function: Persistent<Function<'static>>,
    pub(crate) args: Vec<Persistent<Value<'static>>>,
}

struct Timer {
    callback: Callback,
    interval: Option<Duration>,
}

/// `setTimeout` / `setInterval` state. Deadlines live in a min-heap;
/// cancelled timers leave stale heap entries that are skipped on pop, and
/// the heap is compacted once those outnumber the live timers well (an app
/// cancelling far-off timers would otherwise grow it without bound).
#[derive(Default)]
pub(crate) struct Timers {
    next_id: u32,
    heap: BinaryHeap<Reverse<(Instant, u32)>>,
    timers: FxHashMap<u32, Timer>,
}

/// Stale heap entries tolerated before a compaction is considered: below
/// this, skipping them on pop is cheaper than rebuilding the heap.
const MIN_STALE: usize = 64;

impl Timers {
    pub(crate) fn next_id(&mut self) -> u32 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }

    pub(crate) fn add(&mut self, callback: Callback, delay: Duration, repeat: bool) -> u32 {
        let id = self.next_id();
        let Some(at) = nsh_core::time::now().checked_add(delay) else {
            return id;
        };
        self.timers.insert(
            id,
            Timer {
                callback,
                interval: repeat.then_some(delay),
            },
        );
        self.heap.push(Reverse((at, id)));
        id
    }

    pub(crate) fn cancel(&mut self, id: u32) {
        if self.timers.remove(&id).is_none() {
            return;
        }
        // Each live timer has exactly one heap entry, so the rest are stale.
        let stale = self.heap.len().saturating_sub(self.timers.len());
        if stale > MIN_STALE && stale > 2 * self.timers.len() {
            // The order is the entries' own `(deadline, id)`, so a rebuilt
            // heap runs equal deadlines in the same order.
            let timers = &self.timers;
            self.heap.retain(|Reverse((_, id))| timers.contains_key(id));
        }
    }

    /// Earliest pending deadline.
    pub(crate) fn next_deadline(&mut self) -> Option<Instant> {
        while let Some(&Reverse((at, id))) = self.heap.peek() {
            if self.timers.contains_key(&id) {
                return Some(at);
            }
            self.heap.pop();
        }
        None
    }

    /// Pops one due timer, rescheduling intervals. Returns its callback.
    pub(crate) fn pop_due(&mut self, now: Instant) -> Option<Callback> {
        loop {
            let &Reverse((at, id)) = self.heap.peek()?;
            if at > now {
                return None;
            }
            self.heap.pop();
            let Some(timer) = self.timers.get(&id) else {
                continue;
            };
            let callback = Callback {
                function: timer.callback.function.clone(),
                args: timer.callback.args.clone(),
            };
            match timer.interval {
                // An interval after the run was due, so a late wake-up
                // does not slow the rate; a run later than a whole
                // interval waits a whole one from `now` (not at once, as
                // `set_interval` in Rust), so a slow callback cannot
                // cause a burst.
                Some(interval) => {
                    let interval = interval.max(Duration::from_millis(1));
                    let next = at
                        .checked_add(interval)
                        .filter(|&t| t > now)
                        .or_else(|| now.checked_add(interval));
                    if let Some(next) = next {
                        self.heap.push(Reverse((next, id)));
                    } else {
                        self.timers.remove(&id);
                    }
                }
                None => {
                    self.timers.remove(&id);
                }
            }
            return Some(callback);
        }
    }

    /// Drops all callbacks. Must run before the JS runtime is freed.
    pub(crate) fn clear(&mut self) {
        self.timers.clear();
        self.heap.clear();
    }
}

#[cfg(test)]
mod tests {
    use rquickjs::{Context, Runtime};

    use super::*;

    /// The ids `pop_due` runs at `now`, in order.
    fn run_order(t: &mut Timers, now: Instant) -> Vec<u32> {
        let mut order = Vec::new();
        while t.next_deadline().is_some_and(|at| at <= now) {
            let &Reverse((_, id)) = t.heap.peek().unwrap();
            assert!(t.pop_due(now).is_some());
            order.push(id);
        }
        order
    }

    #[test]
    fn cancelled_entries_are_compacted() {
        let rt = Runtime::new().unwrap();
        let cx = Context::full(&rt).unwrap();
        cx.with(|ctx| {
            let f = Function::new(ctx.clone(), || {}).unwrap();
            let mut t = Timers::default();
            let ids: Vec<u32> = (0..300)
                .map(|_| {
                    t.add(
                        Callback {
                            function: Persistent::save(&ctx, f.clone()),
                            args: Vec::new(),
                        },
                        Duration::from_secs(60),
                        false,
                    )
                })
                .collect();
            let interval = t.add(
                Callback {
                    function: Persistent::save(&ctx, f.clone()),
                    args: Vec::new(),
                },
                Duration::from_millis(10),
                true,
            );
            // All due at once, so their order is the ids'.
            let at = nsh_core::time::now();
            t.heap = t
                .heap
                .drain()
                .map(|Reverse((_, id))| Reverse((at, id)))
                .collect();

            let mut kept: Vec<u32> = Vec::new();
            for (i, &id) in ids.iter().enumerate() {
                if i % 10 == 0 {
                    kept.push(id);
                } else {
                    t.cancel(id);
                }
            }
            assert_eq!(t.timers.len(), kept.len() + 1);
            let stale = t.heap.len() - t.timers.len();
            assert!(
                stale <= MIN_STALE.max(2 * t.timers.len()),
                "{stale} stale entries for {} timers",
                t.timers.len()
            );

            kept.push(interval);
            assert_eq!(run_order(&mut t, at), kept);
            // The interval ran and is due again one interval later.
            assert!(t.timers.contains_key(&interval));
            assert_eq!(t.next_deadline(), Some(at + Duration::from_millis(10)));
            assert_eq!(t.heap.len(), 1);
            t.clear();
        });
    }

    #[test]
    fn a_deadline_no_instant_holds_is_skipped() {
        let rt = Runtime::new().unwrap();
        let cx = Context::full(&rt).unwrap();
        cx.with(|ctx| {
            let f = Function::new(ctx.clone(), || {}).unwrap();
            let mut t = Timers::default();
            // No clock holds an `Instant` this far from now. Which JS delays
            // get here depends on the platform: `setTimeout(f, 1e22)` does
            // on Linux and macOS, and is queued on Windows.
            let id = t.add(
                Callback {
                    function: Persistent::save(&ctx, f),
                    args: Vec::new(),
                },
                Duration::MAX,
                false,
            );
            assert!(id > 0);
            assert!(t.timers.is_empty());
            assert_eq!(t.next_deadline(), None);
        });
    }
}
