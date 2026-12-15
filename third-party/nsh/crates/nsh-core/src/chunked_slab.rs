//! A slab stored in fixed-size chunks that releases empty chunks.
//!
//! The core keeps a record per node in a slab. A `Vec`-backed slab doubles
//! when it is full, so a tree of 33,000 nodes held 65,536 slots, half of
//! them empty, and each record is hundreds of bytes. This one grows a
//! chunk at a time so nothing moves when it grows, and releases chunks back
//! to the allocator once their last live entry is removed (retaining at
//! most one spare chunk buffer for hysteresis across chunk boundaries).
//!
//! Each chunk maintains its own local freelist and participates in an
//! intrusive doubly-linked list of either partial chunks or empty directory
//! holes, keeping `get`, `insert`, and `try_remove` O(1) with stable keys.

const SHIFT: usize = 8;
const CHUNK: usize = 1 << SHIFT;
const MASK: usize = CHUNK - 1;
const NONE: u16 = u16::MAX;
const NO_CHUNK: u32 = u32::MAX;

const _: () = assert!(CHUNK > 1 && CHUNK < NONE as usize);

enum Entry<T> {
    /// Next vacant local slot (`0..CHUNK`) in this chunk's freelist, or `NONE`.
    Vacant(u16),
    Occupied(T),
}

struct Chunk<T> {
    /// Allocated backing storage for this chunk, or `None` when released.
    entries: Option<Box<[Entry<T>; CHUNK]>>,
    /// Intrusive doubly-linked list links (used when the chunk is partial or
    /// an empty directory hole; both are `NO_CHUNK` when full).
    prev: u32,
    next: u32,
    /// Number of currently occupied entries (`0..=CHUNK`).
    live: u16,
    /// High-water bump index within `entries` (`0..=CHUNK`); slots in
    /// `used..CHUNK` are always `Entry::Vacant(_)`.
    used: u16,
    /// Head of this chunk's local freelist among slots `< used`, or `NONE`.
    free_head: u16,
}

#[inline]
fn list_push<T>(chunks: &mut [Chunk<T>], head: &mut u32, ci: u32) {
    let old_head = *head;
    chunks[ci as usize].prev = NO_CHUNK;
    chunks[ci as usize].next = old_head;
    if old_head != NO_CHUNK {
        chunks[old_head as usize].prev = ci;
    }
    *head = ci;
}

#[inline]
fn list_remove<T>(chunks: &mut [Chunk<T>], head: &mut u32, ci: u32) {
    let prev = chunks[ci as usize].prev;
    let next = chunks[ci as usize].next;
    if prev != NO_CHUNK {
        chunks[prev as usize].next = next;
    } else {
        debug_assert_eq!(*head, ci);
        *head = next;
    }
    if next != NO_CHUNK {
        chunks[next as usize].prev = prev;
    }
    chunks[ci as usize].prev = NO_CHUNK;
    chunks[ci as usize].next = NO_CHUNK;
}

pub(crate) struct Slab<T> {
    chunks: Vec<Chunk<T>>,
    /// One recently emptied chunk buffer kept for immediate reuse so 1-in/1-out
    /// churn across a chunk boundary does not allocate and free on every op.
    /// Every slot in `spare` is guaranteed to be `Entry::Vacant(_)`.
    spare: Option<Box<[Entry<T>; CHUNK]>>,
    /// Head of the intrusive list of allocated chunks with `1 <= live < CHUNK`.
    partial_head: u32,
    /// Head of the intrusive list of released chunk directory holes
    /// (`entries.is_none()` and index `< chunks.len()`).
    empty_head: u32,
    len: usize,
    #[cfg(test)]
    chunk_allocs: usize,
}

impl<T> Default for Slab<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Slab<T> {
    pub(crate) const fn new() -> Self {
        Slab {
            chunks: Vec::new(),
            spare: None,
            partial_head: NO_CHUNK,
            empty_head: NO_CHUNK,
            len: 0,
            #[cfg(test)]
            chunk_allocs: 0,
        }
    }

    /// Like [`Slab::new`]: chunks are allocated as entries are inserted.
    pub(crate) fn with_capacity(_capacity: usize) -> Self {
        Self::new()
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Number of heap-allocated chunk buffers currently held (active chunks
    /// plus the optional spare chunk).
    #[cfg(test)]
    pub(crate) fn allocated_chunks(&self) -> usize {
        self.chunks.iter().filter(|c| c.entries.is_some()).count()
            + usize::from(self.spare.is_some())
    }

    /// Slots allocated: a multiple of the chunk size.
    #[cfg(test)]
    pub(crate) fn capacity(&self) -> usize {
        self.allocated_chunks() * CHUNK
    }

    #[inline]
    pub(crate) fn get(&self, key: usize) -> Option<&T> {
        let entries = self.chunks.get(key >> SHIFT)?.entries.as_deref()?;
        match &entries[key & MASK] {
            Entry::Occupied(value) => Some(value),
            Entry::Vacant(_) => None,
        }
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, key: usize) -> Option<&mut T> {
        let entries = self.chunks.get_mut(key >> SHIFT)?.entries.as_deref_mut()?;
        match &mut entries[key & MASK] {
            Entry::Occupied(value) => Some(value),
            Entry::Vacant(_) => None,
        }
    }

    #[inline]
    pub(crate) fn contains(&self, key: usize) -> bool {
        self.get(key).is_some()
    }

    /// The key the next [`Slab::insert`] returns.
    #[cfg(test)]
    pub(crate) fn vacant_key(&self) -> usize {
        if self.partial_head != NO_CHUNK {
            let ci = self.partial_head as usize;
            let chunk = &self.chunks[ci];
            let slot = if chunk.free_head != NONE {
                chunk.free_head as usize
            } else {
                chunk.used as usize
            };
            (ci << SHIFT) | slot
        } else if self.empty_head != NO_CHUNK {
            (self.empty_head as usize) << SHIFT
        } else {
            self.chunks.len() << SHIFT
        }
    }

    fn alloc_entries() -> Box<[Entry<T>; CHUNK]> {
        let mut chunk = Vec::with_capacity(CHUNK);
        chunk.resize_with(CHUNK, || Entry::Vacant(NONE));
        chunk
            .into_boxed_slice()
            .try_into()
            .unwrap_or_else(|_| unreachable!())
    }

    fn take_or_alloc_entries(&mut self) -> Box<[Entry<T>; CHUNK]> {
        if let Some(entries) = self.spare.take() {
            return entries;
        }
        #[cfg(test)]
        {
            self.chunk_allocs += 1;
        }
        Self::alloc_entries()
    }

    pub(crate) fn insert(&mut self, value: T) -> usize {
        let ci_u32 = self.partial_head;
        if ci_u32 != NO_CHUNK {
            let ci = ci_u32 as usize;
            let chunk = &mut self.chunks[ci];
            let entries = chunk
                .entries
                .as_deref_mut()
                .expect("partial chunk has allocated entries");
            let slot = if chunk.free_head != NONE {
                let slot = chunk.free_head as usize;
                let Entry::Vacant(next_free) = entries[slot] else {
                    unreachable!("a vacant slot");
                };
                chunk.free_head = next_free;
                slot
            } else {
                let slot = chunk.used as usize;
                debug_assert!(slot < CHUNK);
                chunk.used += 1;
                slot
            };
            entries[slot] = Entry::Occupied(value);
            chunk.live += 1;
            if chunk.live == CHUNK as u16 {
                list_remove(&mut self.chunks, &mut self.partial_head, ci_u32);
            }
            self.len += 1;
            return (ci << SHIFT) | slot;
        }
        self.insert_into_new_chunk(value)
    }

    #[cold]
    fn insert_into_new_chunk(&mut self, value: T) -> usize {
        let mut entries = self.take_or_alloc_entries();
        entries[0] = Entry::Occupied(value);
        let ci = if self.empty_head != NO_CHUNK {
            let ci_u32 = self.empty_head;
            list_remove(&mut self.chunks, &mut self.empty_head, ci_u32);
            let ci = ci_u32 as usize;
            let chunk = &mut self.chunks[ci];
            chunk.entries = Some(entries);
            chunk.live = 1;
            chunk.used = 1;
            chunk.free_head = NONE;
            list_push(&mut self.chunks, &mut self.partial_head, ci_u32);
            ci
        } else {
            let ci = self.chunks.len();
            let ci_u32 = u32::try_from(ci).expect("chunk index exceeds u32::MAX");
            assert!(ci_u32 != NO_CHUNK, "chunk index exceeds u32::MAX - 1");
            self.chunks.push(Chunk {
                entries: Some(entries),
                prev: NO_CHUNK,
                next: NO_CHUNK,
                live: 1,
                used: 1,
                free_head: NONE,
            });
            list_push(&mut self.chunks, &mut self.partial_head, ci_u32);
            ci
        };
        self.len += 1;
        ci << SHIFT
    }

    pub(crate) fn try_remove(&mut self, key: usize) -> Option<T> {
        let ci = key >> SHIFT;
        let slot = key & MASK;
        let chunk = self.chunks.get_mut(ci)?;
        let entries = chunk.entries.as_deref_mut()?;
        if !matches!(entries[slot], Entry::Occupied(_)) {
            return None;
        }
        let next_free = chunk.free_head;
        let Entry::Occupied(value) =
            std::mem::replace(&mut entries[slot], Entry::Vacant(next_free))
        else {
            unreachable!()
        };
        chunk.free_head = slot as u16;
        let was_full = chunk.live == CHUNK as u16;
        chunk.live -= 1;
        let live = chunk.live;
        self.len -= 1;

        if live == 0 {
            self.release_empty_chunk(ci);
        } else if was_full {
            list_push(&mut self.chunks, &mut self.partial_head, ci as u32);
        }
        Some(value)
    }

    #[cold]
    fn release_empty_chunk(&mut self, ci: usize) {
        // Because CHUNK > 1, a chunk whose live count just dropped to 0 was
        // partial (live == 1), never full.
        list_remove(&mut self.chunks, &mut self.partial_head, ci as u32);
        let chunk = &mut self.chunks[ci];
        let entries = chunk.entries.take();
        chunk.used = 0;
        chunk.free_head = NONE;
        if let Some(entries) = entries
            && self.spare.is_none()
        {
            self.spare = Some(entries);
        }

        if ci + 1 == self.chunks.len() {
            self.chunks.pop();
            while self.chunks.last().is_some_and(|c| c.entries.is_none()) {
                let last = (self.chunks.len() - 1) as u32;
                list_remove(&mut self.chunks, &mut self.empty_head, last);
                self.chunks.pop();
            }
            if self.chunks.capacity() > 16 && self.chunks.len() * 4 < self.chunks.capacity() {
                self.chunks.shrink_to_fit();
            }
        } else {
            list_push(&mut self.chunks, &mut self.empty_head, ci as u32);
        }
    }

    pub(crate) fn remove(&mut self, key: usize) -> T {
        self.try_remove(key).expect("invalid key")
    }

    /// Removes every entry and releases all allocated chunks.
    #[cfg(test)]
    pub(crate) fn clear(&mut self) {
        self.chunks = Vec::new();
        self.spare = None;
        self.partial_head = NO_CHUNK;
        self.empty_head = NO_CHUNK;
        self.len = 0;
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (usize, &T)> {
        self.chunks
            .iter()
            .enumerate()
            .filter_map(|(ci, chunk)| {
                let entries = chunk.entries.as_deref()?;
                Some((ci << SHIFT, &entries[..chunk.used as usize]))
            })
            .flat_map(|(base, entries)| {
                entries
                    .iter()
                    .enumerate()
                    .filter_map(move |(slot, entry)| match entry {
                        Entry::Occupied(value) => Some((base | slot, value)),
                        Entry::Vacant(_) => None,
                    })
            })
    }

    pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = (usize, &mut T)> {
        self.chunks
            .iter_mut()
            .enumerate()
            .filter_map(|(ci, chunk)| {
                let used = chunk.used as usize;
                let entries = chunk.entries.as_deref_mut()?;
                Some((ci << SHIFT, &mut entries[..used]))
            })
            .flat_map(|(base, entries)| {
                entries
                    .iter_mut()
                    .enumerate()
                    .filter_map(move |(slot, entry)| match entry {
                        Entry::Occupied(value) => Some((base | slot, value)),
                        Entry::Vacant(_) => None,
                    })
            })
    }
}

impl<T> std::ops::Index<usize> for Slab<T> {
    type Output = T;

    #[inline]
    fn index(&self, key: usize) -> &T {
        self.get(key).expect("invalid key")
    }
}

impl<T> std::ops::IndexMut<usize> for Slab<T> {
    #[inline]
    fn index_mut(&mut self, key: usize) -> &mut T {
        self.get_mut(key).expect("invalid key")
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{HashMap, HashSet},
        hint::black_box,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Instant,
    };

    use super::{CHUNK, Entry, NO_CHUNK, NONE, Slab};

    fn assert_invariants<T>(slab: &Slab<T>) {
        if let Some(last) = slab.chunks.last() {
            assert!(
                last.entries.is_some(),
                "trailing empty chunk was not trimmed"
            );
        }

        if let Some(spare) = &slab.spare {
            for entry in spare.iter() {
                assert!(
                    matches!(entry, Entry::Vacant(_)),
                    "spare chunk contains an occupied entry"
                );
            }
        }

        let mut total_live = 0usize;
        let mut expected_partial = HashSet::new();
        let mut expected_empty = HashSet::new();

        for (ci, chunk) in slab.chunks.iter().enumerate() {
            match &chunk.entries {
                None => {
                    assert_eq!(chunk.live, 0);
                    assert_eq!(chunk.used, 0);
                    assert_eq!(chunk.free_head, NONE);
                    expected_empty.insert(ci as u32);
                }
                Some(entries) => {
                    let live = chunk.live as usize;
                    let used = chunk.used as usize;
                    assert!((1..=CHUNK).contains(&live));
                    assert!(live <= used && used <= CHUNK);
                    total_live += live;

                    let occupied = entries[..used]
                        .iter()
                        .filter(|e| matches!(e, Entry::Occupied(_)))
                        .count();
                    assert_eq!(occupied, live);
                    for entry in &entries[used..] {
                        assert!(matches!(entry, Entry::Vacant(_)));
                    }

                    let mut seen_free = HashSet::new();
                    let mut cur = chunk.free_head;
                    while cur != NONE {
                        assert!((cur as usize) < used);
                        assert!(seen_free.insert(cur), "cycle in local freelist");
                        match entries[cur as usize] {
                            Entry::Vacant(next) => cur = next,
                            Entry::Occupied(_) => panic!("occupied slot in local freelist"),
                        }
                    }
                    assert_eq!(seen_free.len(), used - live);

                    if live < CHUNK {
                        expected_partial.insert(ci as u32);
                    } else {
                        assert_eq!(used, CHUNK);
                        assert_eq!(chunk.free_head, NONE);
                        assert_eq!(chunk.prev, NO_CHUNK);
                        assert_eq!(chunk.next, NO_CHUNK);
                    }
                }
            }
        }
        assert_eq!(total_live, slab.len);

        let verify_list = |head: u32, expected: &HashSet<u32>, name: &str| {
            let mut visited = HashSet::new();
            let mut prev = NO_CHUNK;
            let mut cur = head;
            while cur != NO_CHUNK {
                assert!(visited.insert(cur), "cycle in {name} list");
                let chunk = &slab.chunks[cur as usize];
                assert_eq!(chunk.prev, prev, "broken prev pointer in {name} list");
                prev = cur;
                cur = chunk.next;
            }
            assert_eq!(&visited, expected, "{name} list membership mismatch");
        };
        verify_list(slab.partial_head, &expected_partial, "partial");
        verify_list(slab.empty_head, &expected_empty, "empty");

        let mut iter_count = 0usize;
        let mut last_key = None;
        for (key, _) in slab.iter() {
            if let Some(prev) = last_key {
                assert!(key > prev, "iter keys must be strictly ascending");
            }
            last_key = Some(key);
            iter_count += 1;
        }
        assert_eq!(iter_count, slab.len);
    }

    #[test]
    fn reuses_keys_like_slab() {
        let mut ours = Slab::new();
        let mut theirs = slab::Slab::new();
        let mut keys = Vec::new();
        for i in 0..1000usize {
            let a = ours.insert(i);
            assert_eq!(a, theirs.insert(i));
            keys.push(a);
            if i % 3 == 0 {
                let k = keys.remove(keys.len() / 2);
                assert_eq!(ours.remove(k), theirs.remove(k));
            }
            assert_eq!(ours.len(), theirs.len());
            assert_eq!(ours.vacant_key(), theirs.vacant_key());
        }
        assert_invariants(&ours);
        let a: Vec<_> = ours.iter().map(|(k, v)| (k, *v)).collect();
        let b: Vec<_> = theirs.iter().map(|(k, v)| (k, *v)).collect();
        assert_eq!(a, b);
        assert!(ours.get(5000).is_none());
        assert!(ours.try_remove(keys[0]).is_some());
        assert!(ours.try_remove(keys[0]).is_none());
        assert_invariants(&ours);
    }

    #[test]
    fn peak_then_full_removal_releases_chunks() {
        const PEAK: usize = 10_000;
        let expected_peak_chunks = PEAK.div_ceil(CHUNK);

        for reverse in [false, true] {
            let mut slab = Slab::new();
            let mut keys = Vec::with_capacity(PEAK);
            for i in 0..PEAK {
                let k = slab.insert(i);
                assert_eq!(k, i);
                keys.push(k);
            }
            assert_eq!(slab.len(), PEAK);
            assert_eq!(slab.allocated_chunks(), expected_peak_chunks);
            assert_invariants(&slab);

            if reverse {
                keys.reverse();
            }
            for k in keys {
                assert_eq!(slab.remove(k), k);
            }

            assert!(slab.is_empty());
            assert_eq!(slab.len(), 0);
            assert!(
                slab.allocated_chunks() <= 1,
                "expected at most 1 spare chunk after full removal, got {}",
                slab.allocated_chunks()
            );
            assert!(slab.chunks.is_empty());
            assert!(slab.chunks.capacity() <= 16);
            assert_invariants(&slab);

            // Re-inserting after peak + drain reuses low keys starting at 0.
            let mut reused = Vec::with_capacity(500);
            for i in 0..500usize {
                let expected_key = slab.vacant_key();
                let k = slab.insert(i + 10_000);
                assert_eq!(k, expected_key);
                assert_eq!(k, i);
                reused.push(k);
            }
            assert_eq!(slab.allocated_chunks(), 500usize.div_ceil(CHUNK));
            for (i, &k) in reused.iter().enumerate() {
                assert_eq!(slab.get(k), Some(&(i + 10_000)));
            }
            assert_invariants(&slab);
        }
    }

    #[test]
    fn reinsert_after_peak_and_clear_reuses_low_indices() {
        const PEAK: usize = 10_000;
        let mut slab = Slab::new();
        for i in 0..PEAK {
            slab.insert(i);
        }
        assert_eq!(slab.allocated_chunks(), PEAK.div_ceil(CHUNK));
        assert_invariants(&slab);

        slab.clear();
        assert!(slab.is_empty());
        assert_eq!(slab.len(), 0);
        assert_eq!(slab.allocated_chunks(), 0);
        assert_eq!(slab.capacity(), 0);
        assert_eq!(slab.vacant_key(), 0);
        assert_invariants(&slab);

        let mut seen = HashSet::new();
        for i in 0..5_000usize {
            let expected = slab.vacant_key();
            let k = slab.insert(i * 3);
            assert_eq!(k, expected);
            assert!(k < 5_000, "expected low index reuse, got {k}");
            assert!(seen.insert(k), "key collision on {k}");
        }
        assert_eq!(slab.len(), 5_000);
        assert_eq!(slab.allocated_chunks(), 5_000usize.div_ceil(CHUNK));
        for i in 0..5_000usize {
            assert_eq!(slab[i], i * 3);
        }
        assert_invariants(&slab);
    }

    #[test]
    fn partial_removal_and_middle_chunk_release_and_refill() {
        let mut slab = Slab::new();
        let total = 4 * CHUNK;
        for i in 0..total {
            assert_eq!(slab.insert(i), i);
        }
        assert_eq!(slab.allocated_chunks(), 4);

        // Leave exactly 1 live entry in each of the 4 chunks at distinct slots.
        let keep = [0, CHUNK + 7, 2 * CHUNK + 128, 3 * CHUNK + (CHUNK - 1)];
        for i in 0..total {
            if !keep.contains(&i) {
                assert_eq!(slab.remove(i), i);
            }
        }
        assert_eq!(slab.len(), 4);
        assert_eq!(slab.allocated_chunks(), 4);
        for &k in &keep {
            assert_eq!(slab.get(k), Some(&k));
        }
        assert_invariants(&slab);

        // Remove the last live entries in middle chunks 1 and 2.
        assert_eq!(slab.remove(keep[1]), keep[1]);
        assert_eq!(slab.remove(keep[2]), keep[2]);
        assert_eq!(slab.len(), 2);
        // 2 active chunks (0 and 3) + 1 spare chunk = 3 (the 4th buffer was freed).
        assert_eq!(slab.allocated_chunks(), 3);
        assert!(slab.chunks[1].entries.is_none());
        assert!(slab.chunks[2].entries.is_none());
        // Surrounding chunks still work with exact keys/values.
        assert_eq!(slab.get(keep[0]), Some(&keep[0]));
        assert_eq!(slab.get(keep[3]), Some(&keep[3]));
        assert_eq!(slab.get(keep[1]), None);
        assert_eq!(slab.try_remove(keep[1]), None);
        assert_eq!(slab.get(keep[2]), None);
        assert_invariants(&slab);

        // Fill active chunks 0 and 3 to capacity (255 more entries each).
        for n in 0..(2 * (CHUNK - 1)) {
            let expected = slab.vacant_key();
            let k = slab.insert(10_000 + n);
            assert_eq!(k, expected);
            let ci = k >> 8;
            assert!(
                ci == 0 || ci == 3,
                "inserts should fill existing partial chunks first, got chunk {ci}"
            );
        }
        assert_eq!(slab.len(), 2 * CHUNK);
        assert_eq!(slab.allocated_chunks(), 3);
        assert_invariants(&slab);

        // Next insert must refill one of the released middle chunks using the spare buffer.
        let allocs_before_refill = slab.chunk_allocs;
        let expected = slab.vacant_key();
        let refilled = slab.insert(99_999);
        assert_eq!(refilled, expected);
        let refilled_ci = refilled >> 8;
        assert!(
            refilled_ci == 1 || refilled_ci == 2,
            "expected refill into middle chunk 1 or 2, got {refilled_ci}"
        );
        assert_eq!(refilled & (CHUNK - 1), 0);
        assert_eq!(
            slab.chunk_allocs, allocs_before_refill,
            "refilling the first middle chunk should reuse the spare buffer"
        );
        assert_eq!(slab.allocated_chunks(), 3);
        assert_eq!(slab.chunks.len(), 4);
        assert_eq!(slab.get(refilled), Some(&99_999));
        assert_invariants(&slab);

        // Fill that middle chunk, then insert 1 more to refill the other middle chunk
        // without extending chunks.len() beyond 4.
        for n in 0..(CHUNK - 1) {
            let k = slab.insert(20_000 + n);
            assert_eq!(k >> 8, refilled_ci);
        }
        let other_middle = slab.insert(88_888);
        let other_ci = other_middle >> 8;
        assert_eq!(other_ci, 3 - refilled_ci);
        assert_eq!(slab.chunks.len(), 4);
        assert_eq!(slab.allocated_chunks(), 4);
        assert_eq!(slab.get(keep[0]), Some(&keep[0]));
        assert_eq!(slab.get(keep[3]), Some(&keep[3]));
        assert_invariants(&slab);

        // Emptying chunks 1, 2, then tail chunk 3 must cascade-trim chunks 1..=3.
        for ci in [1, 2, 3] {
            for slot in 0..CHUNK {
                slab.try_remove((ci << 8) | slot);
            }
        }
        assert_eq!(slab.chunks.len(), 1);
        assert_eq!(slab.len(), CHUNK);
        assert_eq!(slab.allocated_chunks(), 2); // chunk 0 + 1 spare
        assert_invariants(&slab);
    }

    #[test]
    fn boundary_oscillation_avoids_chunk_thrashing() {
        for boundary in [CHUNK, 2 * CHUNK] {
            let mut slab = Slab::new();
            for i in 0..boundary {
                slab.insert(i);
            }
            let base_chunks = boundary / CHUNK;
            assert_eq!(slab.allocated_chunks(), base_chunks);

            // Cross the boundary once to prime the spare chunk.
            let extra = slab.insert(boundary);
            assert_eq!(slab.allocated_chunks(), base_chunks + 1);
            assert_eq!(slab.remove(extra), boundary);
            assert_eq!(slab.allocated_chunks(), base_chunks + 1);

            let allocs_before = slab.chunk_allocs;
            for step in 0..1_000usize {
                let expected = slab.vacant_key();
                let k = slab.insert(boundary + step);
                assert_eq!(k, expected);
                assert_eq!(k, boundary);
                assert_eq!(slab.len(), boundary + 1);
                assert_eq!(slab.allocated_chunks(), base_chunks + 1);

                assert_eq!(slab.remove(k), boundary + step);
                assert_eq!(slab.len(), boundary);
                assert_eq!(slab.allocated_chunks(), base_chunks + 1);
            }
            assert_eq!(
                slab.chunk_allocs, allocs_before,
                "boundary oscillation at {boundary} should perform zero chunk allocations"
            );
            assert_invariants(&slab);
        }
    }

    #[test]
    fn iter_iter_mut_get_get_mut_clear_across_holes() {
        let mut slab = Slab::new();
        for i in 0..(5 * CHUNK) {
            slab.insert(i as i64);
        }

        // Release middle chunks 1 and 3 completely.
        for i in CHUNK..(2 * CHUNK) {
            slab.remove(i);
        }
        for i in (3 * CHUNK)..(4 * CHUNK) {
            slab.remove(i);
        }
        // Punch holes at every even index in chunks 0, 2, 4.
        for ci in [0, 2, 4] {
            for slot in (0..CHUNK).step_by(2) {
                slab.remove((ci << 8) | slot);
            }
        }
        assert_invariants(&slab);

        let mut expected = Vec::new();
        for ci in [0, 2, 4] {
            for slot in (1..CHUNK).step_by(2) {
                let k = (ci << 8) | slot;
                expected.push((k, k as i64));
            }
        }

        // Verify get / contains / Index on live keys, holes, released chunks, and OOB keys.
        for &(k, v) in &expected {
            assert!(slab.contains(k));
            assert_eq!(slab.get(k), Some(&v));
            assert_eq!(slab[k], v);
        }
        for k in [0, 2, CHUNK, CHUNK + 1, 3 * CHUNK + 5, 10 * CHUNK] {
            assert!(!slab.contains(k));
            assert_eq!(slab.get(k), None);
            assert_eq!(slab.get_mut(k), None);
        }

        // Verify iter() yields exact live entries in ascending key order.
        let collected: Vec<_> = slab.iter().map(|(k, &v)| (k, v)).collect();
        assert_eq!(collected, expected);

        // Mutate through iter_mut() and get_mut().
        for (k, v) in slab.iter_mut() {
            *v = -(*v) - k as i64;
        }
        for &(k, orig) in &expected {
            assert_eq!(slab[k], -orig - k as i64);
            *slab.get_mut(k).unwrap() += 1;
            assert_eq!(slab[k], -orig - k as i64 + 1);
        }
        assert_invariants(&slab);

        // Verify clear() drops everything cleanly.
        slab.clear();
        assert!(slab.is_empty());
        assert_eq!(slab.allocated_chunks(), 0);
        assert_eq!(slab.iter().count(), 0);
        assert_eq!(slab.iter_mut().count(), 0);
        assert_eq!(slab.get(1), None);
        assert_invariants(&slab);
    }

    #[test]
    fn randomized_churn_and_drop_accounting() {
        struct Tracked {
            val: u64,
            drops: Arc<AtomicUsize>,
        }
        impl Drop for Tracked {
            fn drop(&mut self) {
                self.drops.fetch_add(1, Ordering::Relaxed);
            }
        }

        let drops = Arc::new(AtomicUsize::new(0));
        let mut created = 0usize;
        let mut slab = Slab::new();
        let mut oracle: HashMap<usize, u64> = HashMap::new();
        let mut live_keys: Vec<usize> = Vec::new();
        let mut rng: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next_rand = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };

        for step in 0..4_000usize {
            // Alternate between growth phases and drain phases so chunks allocate,
            // become holes, refill, and trim repeatedly.
            let grow = (step / 600) % 2 == 0;
            let r = next_rand();
            let do_insert = if live_keys.is_empty() {
                true
            } else if grow {
                r % 10 < 7
            } else {
                r % 10 < 2
            };

            if do_insert {
                let val = next_rand();
                let expected_key = slab.vacant_key();
                let k = slab.insert(Tracked {
                    val,
                    drops: Arc::clone(&drops),
                });
                created += 1;
                assert_eq!(k, expected_key);
                assert!(oracle.insert(k, val).is_none(), "duplicate live key {k}");
                live_keys.push(k);
            } else {
                let idx = (r as usize) % live_keys.len();
                let k = live_keys.swap_remove(idx);
                let expected = oracle.remove(&k).unwrap();
                let removed = slab.remove(k);
                assert_eq!(removed.val, expected);
                drop(removed);
                assert!(slab.try_remove(k).is_none());
            }

            if step % 100 == 0 {
                assert_eq!(slab.len(), oracle.len());
                assert_invariants(&slab);
            }
        }

        let mut expected_iter: Vec<_> = oracle.iter().map(|(&k, &v)| (k, v)).collect();
        expected_iter.sort_unstable_by_key(|&(k, _)| k);
        let actual_iter: Vec<_> = slab.iter().map(|(k, t)| (k, t.val)).collect();
        assert_eq!(actual_iter, expected_iter);
        assert_invariants(&slab);

        drop(slab);
        assert_eq!(
            drops.load(Ordering::Relaxed),
            created,
            "every inserted entry must be dropped exactly once"
        );
    }

    #[test]
    #[ignore]
    fn bench_slab_churn() {
        // Payload roughly matching a Core::Node record (~512 B).
        #[derive(Clone, Copy)]
        struct Payload([u64; 64]);

        let entry_bytes = std::mem::size_of::<Entry<Payload>>();
        let chunk_bytes = CHUNK * entry_bytes;

        // 1. Peak-and-reclaim report (50,000-node view opened and closed).
        const PEAK: usize = 50_000;
        const RETAINED: usize = 100;
        let mut slab = Slab::new();
        let t0 = Instant::now();
        let mut keys = Vec::with_capacity(PEAK);
        for i in 0..PEAK {
            keys.push(slab.insert(Payload([i as u64; 64])));
        }
        let peak_insert_ms = t0.elapsed().as_secs_f64() * 1e3;
        let peak_chunks = slab.allocated_chunks();
        let peak_bytes = peak_chunks * chunk_bytes;

        let t1 = Instant::now();
        for &k in &keys[RETAINED..] {
            black_box(slab.remove(k));
        }
        let peak_remove_ms = t1.elapsed().as_secs_f64() * 1e3;
        let after_chunks = slab.allocated_chunks();
        let after_bytes = after_chunks * chunk_bytes;
        let reclaimed_pct = 100.0 * (peak_bytes - after_bytes) as f64 / peak_bytes as f64;

        println!(
            "peak-and-reclaim ({PEAK} -> {RETAINED}, Entry {entry_bytes} B): \
             insert {peak_insert_ms:.2} ms, remove {peak_remove_ms:.2} ms, \
             chunks {peak_chunks} -> {after_chunks} ({:.2} MiB -> {:.2} MiB, {reclaimed_pct:.1}% reclaimed)",
            peak_bytes as f64 / (1024.0 * 1024.0),
            after_bytes as f64 / (1024.0 * 1024.0),
        );

        // 2. 10,000-item insert / get / remove / re-insert churn cycles.
        const BATCH: usize = 10_000;
        const CYCLES: usize = 50;
        let mut churn = Slab::new();
        let mut batch_keys = Vec::with_capacity(BATCH);
        let t2 = Instant::now();
        let mut checksum = 0u64;
        for cycle in 0..CYCLES {
            batch_keys.clear();
            for i in 0..BATCH {
                batch_keys.push(churn.insert(Payload([(cycle * BATCH + i) as u64; 64])));
            }
            for &k in &batch_keys {
                checksum = checksum.wrapping_add(black_box(churn[k].0[0]));
            }
            for &k in &batch_keys {
                let v = churn.remove(k);
                checksum = checksum.wrapping_add(v.0[0]);
            }
        }
        let churn_ms = t2.elapsed().as_secs_f64() * 1e3;
        let total_ops = CYCLES * BATCH * 3;
        println!(
            "churn ({CYCLES}x {BATCH} insert+get+remove): {churn_ms:.2} ms ({:.1} ns/op), \
             final chunks {}, checksum {checksum}",
            (churn_ms * 1e6) / total_ops as f64,
            churn.allocated_chunks(),
        );

        // 3. Boundary oscillation around 256 items.
        let mut osc = Slab::new();
        for i in 0..CHUNK {
            osc.insert(Payload([i as u64; 64]));
        }
        let seed = osc.insert(Payload([CHUNK as u64; 64]));
        osc.remove(seed);
        let allocs_before = osc.chunk_allocs;
        let t3 = Instant::now();
        for i in 0..100_000u64 {
            let k = osc.insert(Payload([i; 64]));
            black_box(osc.remove(k));
        }
        let osc_ms = t3.elapsed().as_secs_f64() * 1e3;
        println!(
            "boundary oscillation (100k x insert+remove @ {CHUNK}): {osc_ms:.2} ms, \
             extra chunk allocs {}",
            osc.chunk_allocs - allocs_before,
        );
    }
}
