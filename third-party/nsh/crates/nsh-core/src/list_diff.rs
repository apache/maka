//! How a keyed list's rows changed: which rows stayed, which moved, which
//! came and which went, from the rows' keys before and after.
//!
//! With it a virtualized list keeps each row's measured size, and each
//! rendered row's cell and content, wherever the row goes: a row that
//! changes place keeps its cell (and the state inside it: a focus, an open
//! menu), and so do the rows it passes. Only rows whose key is new need a
//! cell, and only rows whose key is gone give theirs back.
//!
//! [`ListDiff::new`] pairs rows by key (repeated keys pair up in order, a
//! row without a key pairs with none); of the rows paired, those that kept
//! their order are [`DiffRun::Kept`] and the others [`DiffRun::Moved`].

use std::{
    cell::RefCell,
    hash::{BuildHasher, Hash},
    rc::Rc,
    sync::OnceLock,
};

use rustc_hash::FxHashMap;

const NONE: u32 = u32::MAX;

/// A stretch of a list's new rows ([`ListDiff::runs`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffRun {
    /// `len` rows that were at `from..from + len`, in the order the rows
    /// around them kept.
    Kept {
        /// The first row's index before.
        from: u32,
        /// How many rows.
        len: u32,
    },
    /// `len` rows that were at `from..from + len` and changed place among
    /// the kept rows.
    Moved {
        /// The first row's index before.
        from: u32,
        /// How many rows.
        len: u32,
    },
    /// `len` rows whose keys are new.
    Inserted {
        /// How many rows.
        len: u32,
    },
}

impl DiffRun {
    /// How many new rows the run covers.
    pub fn len(&self) -> u32 {
        match *self {
            Self::Kept { len, .. } | Self::Moved { len, .. } | Self::Inserted { len } => len,
        }
    }

    /// Whether the run covers no rows.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The old index of the run's first row, unless the rows are new.
    pub fn from(&self) -> Option<u32> {
        match *self {
            Self::Kept { from, .. } | Self::Moved { from, .. } => Some(from),
            Self::Inserted { .. } => None,
        }
    }
}

/// How a list's rows changed, by key: its new rows in order, as runs of
/// rows kept, moved or inserted. Old rows no run covers were removed.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct ListDiff {
    /// How many rows there were.
    pub old_len: u32,
    /// How many rows there are.
    pub new_len: u32,
    /// The rows paired by key, when the diff came of keys: the runs are
    /// worked out of them only when asked for (which rows kept their order
    /// takes a pass over every row), as moving a list's rows needs only
    /// where each went.
    matched: Option<Pairing>,
    /// The new rows in order ([`ListDiff::runs`]).
    runs: OnceLock<Vec<DiffRun>>,
}

/// How [`ListDiff`] represents a key-based pairing before runs are built.
#[derive(Debug, Clone)]
enum Pairing {
    /// Full (or lazy over key slices) pairing.
    Matched(Matched),
    /// Sparse pairing of only the live rows (`(old_index, new_index)`, sorted
    /// by `old_index`), produced by [`crate::element::List::key_at`] on large
    /// lists without allocating or hashing every row.
    Sparse(Vec<(u32, u32)>),
}

/// [`ListDiff::new`]'s pairing: the first `start` and the last `end` rows
/// stayed; each new row between came from old row `start + sources[j]`, or
/// is new ([`NONE`]).
#[derive(Debug, Clone)]
struct Matched {
    start: u32,
    end: u32,
    sources: OnceLock<Vec<u32>>,
    /// The rows' keys, old and new, when the pairing is worked out only
    /// when asked for ([`ListDiff::of_keys`]): where a few rows went is
    /// found without pairing every row.
    keys: Option<Keys>,
    /// Cached [`ListDiff::new_indices_of`] results for lazy key diffs so
    /// multiple callers (e.g. cell signal updates and `ListState::reorder`)
    /// reuse one sparse scan instead of repeating it.
    sparse_cache: RefCell<FxHashMap<u32, Option<u32>>>,
}

/// A list's keys, old and new.
type Keys = (Rc<[u64]>, Rc<[u64]>);

impl Matched {
    /// Each new row's old index past `start`, or [`NONE`].
    fn sources(&self) -> &[u32] {
        self.sources.get_or_init(|| {
            let (old, new) = self.keys.as_ref().expect("a pairing or its keys");
            let (start, end) = (self.start as usize, self.end as usize);
            match_keys(
                &old[start..old.len() - end],
                &new[start..new.len() - end],
                |k| Some(*k),
            )
        })
    }

    /// Whether the rows are not paired yet.
    fn lazy(&self) -> bool {
        self.sources.get().is_none()
    }
}

impl PartialEq for ListDiff {
    fn eq(&self, other: &Self) -> bool {
        self.old_len == other.old_len
            && self.new_len == other.new_len
            && self.runs() == other.runs()
    }
}

impl Eq for ListDiff {}

impl ListDiff {
    /// How the rows with keys `old` became the rows with keys `new`;
    /// `None` when they are the same.
    pub fn new<K: Copy + Eq + Hash>(old: &[K], new: &[K]) -> Option<Self> {
        Self::diff(old, new, |k| Some(*k))
    }

    /// [`ListDiff::new`] for rows that may have no key (`None`): such a row
    /// matches no other.
    pub fn new_partial<K: Copy + Eq + Hash>(old: &[Option<K>], new: &[Option<K>]) -> Option<Self> {
        Self::diff(old, new, |k| *k)
    }

    fn diff<T, K: Copy + Eq + Hash>(
        old: &[T],
        new: &[T],
        key: impl Fn(&T) -> Option<K> + Copy,
    ) -> Option<Self> {
        let same = |a: &T, b: &T| key(a).is_some_and(|a| Some(a) == key(b));
        let start = old.iter().zip(new).take_while(|(a, b)| same(a, b)).count();
        let end = old[start..]
            .iter()
            .rev()
            .zip(new[start..].iter().rev())
            .take_while(|(a, b)| same(a, b))
            .count();
        if start + end == old.len() && start + end == new.len() {
            return None;
        }
        let (middle_old, middle_new) = (&old[start..old.len() - end], &new[start..new.len() - end]);
        // The old row each new one is (by its key's occurrence).
        let sources = match_keys(middle_old, middle_new, key);
        Some(Self {
            old_len: old.len() as u32,
            new_len: new.len() as u32,
            matched: Some(Pairing::Matched(Matched {
                start: start as u32,
                end: end as u32,
                sources: OnceLock::from(sources),
                keys: None,
                sparse_cache: RefCell::default(),
            })),
            runs: OnceLock::new(),
        })
    }

    /// [`ListDiff::new`] of shared keys, pairing the rows only when asked
    /// for: where a few rows went (the rows a list measured or shows,
    /// [`Self::new_indices_of`]) is found in two passes over the keys,
    /// without a table of every row.
    pub(crate) fn of_keys(old: Rc<[u64]>, new: Rc<[u64]>) -> Option<Self> {
        let start = old
            .iter()
            .zip(new.iter())
            .take_while(|(a, b)| a == b)
            .count();
        let end = old[start..]
            .iter()
            .rev()
            .zip(new[start..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        if start + end == old.len() && start + end == new.len() {
            return None;
        }
        Some(Self {
            old_len: old.len() as u32,
            new_len: new.len() as u32,
            matched: Some(Pairing::Matched(Matched {
                start: start as u32,
                end: end as u32,
                sources: OnceLock::new(),
                keys: Some((old, new)),
                sparse_cache: RefCell::default(),
            })),
            runs: OnceLock::new(),
        })
    }

    /// A sparse diff that pairs only the live old rows in `pairs`
    /// (`(old_index, new_index)`), without hashing or storing every row.
    pub(crate) fn from_sparse(old_len: u32, new_len: u32, mut pairs: Vec<(u32, u32)>) -> Self {
        pairs.sort_unstable_by_key(|&(old, _)| old);
        Self {
            old_len,
            new_len,
            matched: Some(Pairing::Sparse(pairs)),
            runs: OnceLock::new(),
        }
    }

    /// Whether the rows are not paired yet: where a few went is cheaper
    /// asked for alone ([`Self::new_indices_of`]) than from every row's.
    pub(crate) fn is_lazy(&self) -> bool {
        match &self.matched {
            Some(Pairing::Matched(m)) => m.lazy(),
            Some(Pairing::Sparse(_)) => true,
            None => false,
        }
    }

    /// The new rows in order, as runs of rows kept, moved or inserted.
    pub fn runs(&self) -> &[DiffRun] {
        self.runs.get_or_init(|| {
            let Some(pairing) = &self.matched else {
                return Vec::new();
            };
            match pairing {
                Pairing::Matched(m) => {
                    let mut diff = Self::of_runs(0, 0, Vec::new());
                    diff.push(DiffRun::Kept {
                        from: 0,
                        len: m.start,
                    });
                    // Which of the rows paired keep their order: the longest
                    // increasing run of old rows.
                    let sources = m.sources();
                    let mut kept = vec![false; sources.len()];
                    for j in longest_increasing(sources.iter().map(|&i| (i != NONE).then_some(i))) {
                        kept[j] = true;
                    }
                    for (j, &i) in sources.iter().enumerate() {
                        diff.push(if i == NONE {
                            DiffRun::Inserted { len: 1 }
                        } else if kept[j] {
                            DiffRun::Kept {
                                from: m.start + i,
                                len: 1,
                            }
                        } else {
                            DiffRun::Moved {
                                from: m.start + i,
                                len: 1,
                            }
                        });
                    }
                    diff.push(DiffRun::Kept {
                        from: self.old_len - m.end,
                        len: m.end,
                    });
                    diff.runs.take().unwrap_or_default()
                }
                Pairing::Sparse(pairs) => {
                    let mut sources = vec![NONE; self.new_len as usize];
                    for &(from, to) in pairs {
                        if let Some(slot) = sources.get_mut(to as usize) {
                            *slot = from;
                        }
                    }
                    let mut kept = vec![false; sources.len()];
                    for j in longest_increasing(sources.iter().map(|&i| (i != NONE).then_some(i))) {
                        kept[j] = true;
                    }
                    let mut diff = Self::of_runs(0, 0, Vec::new());
                    for (j, &i) in sources.iter().enumerate() {
                        diff.push(if i == NONE {
                            DiffRun::Inserted { len: 1 }
                        } else if kept[j] {
                            DiffRun::Kept { from: i, len: 1 }
                        } else {
                            DiffRun::Moved { from: i, len: 1 }
                        });
                    }
                    diff.runs.take().unwrap_or_default()
                }
            }
        })
    }

    /// A diff of these runs.
    fn of_runs(old_len: u32, new_len: u32, runs: Vec<DiffRun>) -> Self {
        Self {
            old_len,
            new_len,
            matched: None,
            runs: OnceLock::from(runs),
        }
    }

    /// Calls `f(from, len)` for each stretch of the new rows in order:
    /// `len` rows that were at `from..`, or are new (`None`). Without
    /// telling kept rows from moved ones, so without working out the runs.
    pub(crate) fn for_each_source(&self, mut f: impl FnMut(Option<u32>, u32)) {
        let Some(Pairing::Matched(m)) = &self.matched else {
            for run in self.runs() {
                f(run.from(), run.len());
            }
            return;
        };
        if m.start > 0 {
            f(Some(0), m.start);
        }
        let mut pending: Option<(Option<u32>, u32)> = None;
        for &i in m.sources() {
            let from = (i != NONE).then(|| m.start + i);
            match &mut pending {
                Some((Some(at), len)) if from == Some(*at + *len) => *len += 1,
                Some((None, len)) if from.is_none() => *len += 1,
                _ => {
                    if let Some((at, len)) = pending.take() {
                        f(at, len);
                    }
                    pending = Some((from, 1));
                }
            }
        }
        if let Some((at, len)) = pending {
            f(at, len);
        }
        if m.end > 0 {
            f(Some(self.old_len - m.end), m.end);
        }
    }

    /// Of old row `old`, given every old row's new index (`indices`, from
    /// [`Self::new_indices`]), the new index when it kept its place among
    /// the rows around it; `None` when it moved or went. For a diff of
    /// keys this asks only its neighbors (one of them still beside it on
    /// the same side), not which rows the whole list kept in order.
    pub(crate) fn stayed(&self, indices: impl Fn(u32) -> Option<u32>, old: u32) -> Option<u32> {
        let to = indices(old)?;
        match &self.matched {
            None => {
                return match self.new_index(old) {
                    Some((_, false)) => Some(to),
                    _ => None,
                };
            }
            Some(Pairing::Matched(m)) if old < m.start || old >= self.old_len - m.end => {
                return Some(to);
            }
            Some(Pairing::Matched(_) | Pairing::Sparse(_)) => {}
        }
        // A neighbor still beside it on its side, or one still in the list
        // at all (when none is, nothing says the row moved).
        let neighbor = |n: Option<u32>| n.and_then(&indices);
        let (before, after) = (neighbor(old.checked_sub(1)), neighbor(Some(old + 1)));
        let stays = (before.is_some() && before == to.checked_sub(1))
            || after == Some(to + 1)
            || (before.is_none() && after.is_none());
        stays.then_some(to)
    }

    /// A diff that removes `removed` rows at `at` of `old_len` and inserts
    /// `inserted` there.
    pub fn splice(old_len: u32, at: u32, removed: u32, inserted: u32) -> Self {
        let at = at.min(old_len);
        let removed = removed.min(old_len - at);
        let mut diff = Self::of_runs(old_len, old_len - removed + inserted, Vec::new());
        diff.push(DiffRun::Kept { from: 0, len: at });
        diff.push(DiffRun::Inserted { len: inserted });
        diff.push(DiffRun::Kept {
            from: at + removed,
            len: old_len - at - removed,
        });
        diff
    }

    /// The diff of rows inside a list: `before` rows before them and
    /// `after` rows after them stayed as they were.
    pub fn widened(self, before: u32, after: u32) -> Self {
        let (old_len, new_len) = (before + self.old_len + after, before + self.new_len + after);
        match self.matched {
            Some(Pairing::Matched(m)) => {
                // The rows around stayed as the first and last ones did.
                let sources = m.sources().to_vec();
                return Self {
                    old_len,
                    new_len,
                    matched: Some(Pairing::Matched(Matched {
                        start: before + m.start,
                        end: m.end + after,
                        sources: OnceLock::from(sources),
                        keys: None,
                        sparse_cache: RefCell::default(),
                    })),
                    runs: OnceLock::new(),
                };
            }
            Some(Pairing::Sparse(pairs)) => {
                let mut widened =
                    Vec::with_capacity(before as usize + pairs.len() + after as usize);
                widened.extend((0..before).map(|i| (i, i)));
                widened.extend(
                    pairs
                        .into_iter()
                        .map(|(from, to)| (from + before, to + before)),
                );
                widened.extend(
                    (0..after).map(|k| (before + self.old_len + k, before + self.new_len + k)),
                );
                return Self {
                    old_len,
                    new_len,
                    matched: Some(Pairing::Sparse(widened)),
                    runs: OnceLock::new(),
                };
            }
            None => {}
        }
        let runs = self.runs.into_inner().unwrap_or_default();
        let mut diff = Self::of_runs(old_len, new_len, Vec::with_capacity(runs.len() + 2));
        diff.push(DiffRun::Kept {
            from: 0,
            len: before,
        });
        for run in runs {
            diff.push(match run {
                DiffRun::Kept { from, len } => DiffRun::Kept {
                    from: from + before,
                    len,
                },
                DiffRun::Moved { from, len } => DiffRun::Moved {
                    from: from + before,
                    len,
                },
                DiffRun::Inserted { len } => DiffRun::Inserted { len },
            });
        }
        diff.push(DiffRun::Kept {
            from: before + self.old_len,
            len: after,
        });
        diff
    }

    /// Appends `run`, merged into the last one when it continues it.
    fn push(&mut self, run: DiffRun) {
        if run.is_empty() {
            return;
        }
        let runs = self.runs.get_mut().expect("pushing to a diff of runs");
        let merged = match (runs.last_mut(), run) {
            (Some(DiffRun::Inserted { len }), DiffRun::Inserted { len: more }) => {
                *len += more;
                true
            }
            (
                Some(DiffRun::Kept { from, len }),
                DiffRun::Kept {
                    from: next,
                    len: more,
                },
            )
            | (
                Some(DiffRun::Moved { from, len }),
                DiffRun::Moved {
                    from: next,
                    len: more,
                },
            ) if *from + *len == next => {
                *len += more;
                true
            }
            _ => false,
        };
        if !merged {
            runs.push(run);
        }
    }

    /// O(1) splice check when either side of the changed middle is empty
    /// (pure insert or pure delete), without touching keys or pairing rows.
    pub(crate) fn as_trivial_splice(&self) -> Option<(u32, u32, u32)> {
        let Some(Pairing::Matched(m)) = &self.matched else {
            return None;
        };
        let removed = self.old_len - m.start - m.end;
        let inserted = self.new_len - m.start - m.end;
        (removed == 0 || inserted == 0).then_some((m.start, removed, inserted))
    }

    /// Shorter side of the changed middle for a key-matched diff, or `0`.
    pub(crate) fn middle_min_len(&self) -> u32 {
        match &self.matched {
            Some(Pairing::Matched(m)) => {
                let removed = self.old_len - m.start - m.end;
                let inserted = self.new_len - m.start - m.end;
                removed.min(inserted)
            }
            Some(Pairing::Sparse(_)) | None => 0,
        }
    }

    /// The change as one splice, `(at, removed, inserted)`, when it is one
    /// (no row moved, and one stretch of rows changed).
    pub fn as_splice(&self) -> Option<(u32, u32, u32)> {
        match &self.matched {
            Some(Pairing::Sparse(_)) => return None,
            Some(Pairing::Matched(m)) => {
                // Past the rows that stayed at both ends, a splice pairs no
                // row: one paired there would be a row kept between two
                // changes, or a move.
                let removed = self.old_len - m.start - m.end;
                let inserted = self.new_len - m.start - m.end;
                if removed == 0 || inserted == 0 {
                    return Some((m.start, removed, inserted));
                }
                if m.lazy()
                    && let Some((old, new)) = &m.keys
                {
                    // One key on both sides past the rows that stayed is no
                    // splice: probe O(1) endpoints/midpoints first (catches
                    // reversals and rotations without a linear scan), then scan
                    // `middle_old` for the first/last new key without a table.
                    let (s, e) = (m.start as usize, m.end as usize);
                    let middle_old = &old[s..old.len() - e];
                    let middle_new = &new[s..new.len() - e];
                    let probes_new = [
                        middle_new.first(),
                        middle_new.last(),
                        middle_new.get(middle_new.len() / 2),
                    ];
                    let probes_old = [
                        middle_old.first(),
                        middle_old.last(),
                        middle_old.get(middle_old.len() / 2),
                    ];
                    if probes_new
                        .iter()
                        .flatten()
                        .any(|k| probes_old.iter().flatten().any(|o| o == k))
                    {
                        return None;
                    }
                    if [middle_new.first(), middle_new.last()]
                        .into_iter()
                        .flatten()
                        .any(|k| middle_old.contains(k))
                    {
                        return None;
                    }
                }
                return m
                    .sources()
                    .iter()
                    .all(|&i| i == NONE)
                    .then_some((m.start, removed, inserted));
            }
            None => {}
        }
        let mut runs = self.runs();
        let mut at = 0;
        if let [DiffRun::Kept { from: 0, len }, rest @ ..] = runs {
            at = *len;
            runs = rest;
        }
        let mut inserted = 0;
        if let [DiffRun::Inserted { len }, rest @ ..] = runs {
            inserted = *len;
            runs = rest;
        }
        let resume = match runs {
            [] => self.old_len,
            [DiffRun::Kept { from, len }] if from + len == self.old_len => *from,
            _ => return None,
        };
        (resume >= at).then_some((at, resume - at, inserted))
    }

    /// Each old row's new index, `None` for the rows removed.
    pub fn new_indices(&self) -> Vec<Option<u32>> {
        let mut out = vec![None; self.old_len as usize];
        match &self.matched {
            Some(Pairing::Matched(m)) => {
                for i in 0..m.start {
                    out[i as usize] = Some(i);
                }
                for (j, &i) in m.sources().iter().enumerate() {
                    if i != NONE {
                        out[(m.start + i) as usize] = Some(m.start + j as u32);
                    }
                }
                for k in 0..m.end {
                    out[(self.old_len - m.end + k) as usize] = Some(self.new_len - m.end + k);
                }
                return out;
            }
            Some(Pairing::Sparse(pairs)) => {
                for &(from, to) in pairs {
                    if let Some(slot) = out.get_mut(from as usize) {
                        *slot = Some(to);
                    }
                }
                return out;
            }
            None => {}
        }
        let mut at = 0;
        for run in self.runs() {
            if let Some(from) = run.from() {
                for k in 0..run.len() {
                    if let Some(slot) = out.get_mut((from + k) as usize) {
                        *slot = Some(at + k);
                    }
                }
            }
            at += run.len();
        }
        out
    }

    /// Old row `old`'s new index, and whether it moved; `None` when it was
    /// removed. O(runs): for a few rows (the cells), not every row.
    pub fn new_index(&self, old: u32) -> Option<(u32, bool)> {
        let mut at = 0;
        for run in self.runs() {
            if let Some(from) = run.from()
                && (from..from + run.len()).contains(&old)
            {
                return Some((at + old - from, matches!(run, DiffRun::Moved { .. })));
            }
            at += run.len();
        }
        None
    }

    /// [`Self::new_index`] of each of `olds`, without whether it moved:
    /// one pass over the rows' stretches for them all, O(stretches × log
    /// olds), without working out the runs. For lazy key diffs, resolves
    /// only the requested rows and caches the answers across calls.
    pub fn new_indices_of(&self, olds: &[u32]) -> Vec<Option<u32>> {
        let mut out = vec![None; olds.len()];
        if olds.is_empty() {
            return out;
        }
        match &self.matched {
            Some(Pairing::Sparse(pairs)) => {
                for (n, &old) in olds.iter().enumerate() {
                    if let Ok(idx) = pairs.binary_search_by_key(&old, |&(o, _)| o) {
                        out[n] = Some(pairs[idx].1);
                    }
                }
                return out;
            }
            Some(Pairing::Matched(m)) if m.lazy() => {
                if let Some((old, new)) = &m.keys {
                    let mut missing = Vec::new();
                    let mut missing_pos: Vec<(u32, usize)> = Vec::new();
                    {
                        let cache = m.sparse_cache.borrow();
                        for (n, &i) in olds.iter().enumerate() {
                            if i >= self.old_len {
                                continue;
                            }
                            if i < m.start {
                                out[n] = Some(i);
                            } else if i >= self.old_len - m.end {
                                out[n] = Some(i + self.new_len - self.old_len);
                            } else if let Some(&cached) = cache.get(&i) {
                                out[n] = cached;
                            } else {
                                missing.push(i);
                                missing_pos.push((i, n));
                            }
                        }
                    }
                    if missing.is_empty() {
                        return out;
                    }
                    missing.sort_unstable();
                    missing.dedup();
                    let mut resolved = vec![None; missing.len()];
                    sparse_new_indices(m.start, m.end, old, new, &missing, &mut resolved);
                    let mut cache = m.sparse_cache.borrow_mut();
                    for (&i, &to) in missing.iter().zip(&resolved) {
                        cache.insert(i, to);
                    }
                    for (i, n) in missing_pos {
                        out[n] = cache.get(&i).copied().flatten();
                    }
                    return out;
                }
            }
            _ => {}
        }
        let mut sorted: Vec<(u32, usize)> = olds.iter().copied().zip(0..).collect();
        sorted.sort_unstable();
        let mut at = 0;
        self.for_each_source(|from, len| {
            if let Some(from) = from {
                let start = sorted.partition_point(|&(old, _)| old < from);
                for &(old, n) in &sorted[start..] {
                    if old >= from + len {
                        break;
                    }
                    out[n] = Some(at + old - from);
                }
            }
            at += len;
        });
        out
    }
}

/// 1024-bit (128-byte, 2 cache lines) bloom pre-filter for sparse key scans:
/// rejects >99% of non-matching keys in L1 cache without probing `FxHashMap`.
const BLOOM_WORDS: usize = 16;
const BLOOM_BITS_MASK: usize = BLOOM_WORDS * 64 - 1;

#[inline]
fn bloom_bits(k: u64) -> (usize, usize) {
    let h = k.wrapping_mul(0x517c_c1b7_2722_0a95);
    let b1 = ((h >> 54) as usize) & BLOOM_BITS_MASK;
    let b2 = ((h >> 44) as usize) & BLOOM_BITS_MASK;
    (b1, b2)
}

fn bloom_of(keys: impl IntoIterator<Item = u64>) -> [u64; BLOOM_WORDS] {
    let mut bloom = [0u64; BLOOM_WORDS];
    for k in keys {
        let (b1, b2) = bloom_bits(k);
        bloom[b1 >> 6] |= 1u64 << (b1 & 63);
        bloom[b2 >> 6] |= 1u64 << (b2 & 63);
    }
    bloom
}

#[inline]
fn bloom_may_contain(bloom: &[u64; BLOOM_WORDS], k: u64) -> bool {
    let (b1, b2) = bloom_bits(k);
    (bloom[b1 >> 6] & (1u64 << (b1 & 63))) != 0 && (bloom[b2 >> 6] & (1u64 << (b2 & 63))) != 0
}

/// [`ListDiff::new_indices_of`] from the keys, for `olds` rows: for each of
/// them, which occurrence of its key it is in the old rows past the `start`
/// that stayed, then where that occurrence is in the new rows. Loop 1 stops
/// at the largest requested old index (and once every requested row is
/// resolved); Loop 2 uses an L1-resident bloom pre-filter and stops once
/// every occurrence is located.
fn sparse_new_indices(
    start: u32,
    end: u32,
    old: &[u64],
    new: &[u64],
    olds: &[u32],
    out: &mut [Option<u32>],
) {
    let (old_len, new_len) = (old.len() as u32, new.len() as u32);
    // Of each key asked for: the rows asked (`(old row, olds index)`,
    // sorted), and the occurrence each is.
    let mut asked: FxHashMap<u64, Vec<(u32, usize)>> = FxHashMap::default();
    let mut max_old = start;
    let mut remaining_old = 0usize;
    for (n, &i) in olds.iter().enumerate() {
        if i >= old_len {
            continue;
        }
        if i < start {
            out[n] = Some(i);
        } else if i >= old_len - end {
            out[n] = Some(i + new_len - old_len);
        } else {
            max_old = max_old.max(i);
            remaining_old += 1;
            asked.entry(old[i as usize]).or_default().push((i, n));
        }
    }
    if asked.is_empty() {
        return;
    }
    for rows in asked.values_mut() {
        rows.sort_unstable();
    }
    // (rows seen, rows asked passed) per key, then the occurrence wanted
    // of each asked row: `(key, occurrence, olds index)`. Rows after
    // `max_old` cannot change any asked row's occurrence count.
    let mut seen: FxHashMap<u64, (u32, usize)> = FxHashMap::default();
    let mut wanted: FxHashMap<u64, Vec<(u32, usize)>> = FxHashMap::default();
    let mut remaining_new = 0usize;
    let old_limit = (max_old + 1).min(old_len - end);
    let use_old_bloom = old_limit - start > 256 && asked.len() <= 256;
    let old_bloom = if use_old_bloom {
        bloom_of(asked.keys().copied())
    } else {
        [0u64; BLOOM_WORDS]
    };
    for i in start..old_limit {
        let k = old[i as usize];
        if use_old_bloom && !bloom_may_contain(&old_bloom, k) {
            continue;
        }
        let Some(rows) = asked.get(&k) else {
            continue;
        };
        let (count, passed) = seen.entry(k).or_default();
        // (A row asked for twice is in `rows` twice.)
        while let Some(&(row, n)) = rows.get(*passed)
            && row == i
        {
            wanted.entry(k).or_default().push((*count, n));
            *passed += 1;
            remaining_old -= 1;
            remaining_new += 1;
        }
        *count += 1;
        if remaining_old == 0 {
            break;
        }
    }
    if remaining_new == 0 {
        return;
    }
    // Each wanted occurrence among the new rows (in order, as found).
    let mut seen: FxHashMap<u64, (u32, usize)> = FxHashMap::default();
    let new_limit = new_len - end;
    let use_new_bloom = new_limit - start > 256 && wanted.len() <= 256;
    let new_bloom = if use_new_bloom {
        bloom_of(wanted.keys().copied())
    } else {
        [0u64; BLOOM_WORDS]
    };
    for j in start..new_limit {
        let k = new[j as usize];
        if use_new_bloom && !bloom_may_contain(&new_bloom, k) {
            continue;
        }
        let Some(occurrences) = wanted.get(&k) else {
            continue;
        };
        let (count, passed) = seen.entry(k).or_default();
        while let Some(&(occurrence, n)) = occurrences.get(*passed)
            && occurrence == *count
        {
            out[n] = Some(j);
            *passed += 1;
            remaining_new -= 1;
        }
        *count += 1;
        if remaining_new == 0 {
            break;
        }
    }
}

/// For each of `new`'s rows, the index in `old` of the row with its key
/// (the n-th occurrence of a key in `new` is its n-th in `old`), or
/// [`NONE`].
fn match_keys<T, K: Copy + Eq + Hash>(
    old: &[T],
    new: &[T],
    key: impl Fn(&T) -> Option<K>,
) -> Vec<u32> {
    if old.len().min(new.len()) < PARTITION_MIN {
        return match_keys_in(old, new, |i| i as u32, key);
    }
    match_keys_split(old, new, key)
}

/// [`match_keys`] for long lists.
fn match_keys_split<T, K: Copy + Eq + Hash>(
    old: &[T],
    new: &[T],
    key: impl Fn(&T) -> Option<K>,
) -> Vec<u32> {
    // One table of every old key is far bigger than the caches, and each
    // insert and lookup a miss. Rows split first by their key's hash into
    // groups whose tables fit, keeping each group's rows in order (so the
    // n-th occurrence of a key still meets its n-th).
    let hasher = rustc_hash::FxBuildHasher;
    // Middle bits: a table finds its slot by the low ones and tags it with
    // the top ones, which a group's keys would otherwise all share.
    // (A 32-bit target's hash is 32 bits.)
    let shift = usize::BITS / 2;
    let group = |k: &K| ((hasher.hash_one(k) >> shift) as usize) & ((1 << PARTITION_BITS) - 1);
    let split = |rows: &[T]| {
        let mut counts = vec![0u32; 1 << PARTITION_BITS];
        let groups: Vec<u32> = rows
            .iter()
            .map(|row| match key(row) {
                Some(k) => {
                    let g = group(&k);
                    counts[g] += 1;
                    g as u32
                }
                None => NONE,
            })
            .collect();
        let mut starts = Vec::with_capacity(counts.len() + 1);
        let mut at = 0u32;
        for &c in &counts {
            starts.push(at);
            at += c;
        }
        starts.push(at);
        let mut fill = starts.clone();
        let mut order = vec![0u32; at as usize];
        for (i, &g) in groups.iter().enumerate() {
            if g != NONE {
                let slot = &mut fill[g as usize];
                order[*slot as usize] = i as u32;
                *slot += 1;
            }
        }
        (starts, order)
    };
    let (old_starts, old_order) = split(old);
    let (new_starts, new_order) = split(new);
    let mut out = vec![NONE; new.len()];
    let mut old_rows = Vec::new();
    let mut new_rows = Vec::new();
    for g in 0..1 << PARTITION_BITS {
        let olds = &old_order[old_starts[g] as usize..old_starts[g + 1] as usize];
        let news = &new_order[new_starts[g] as usize..new_starts[g + 1] as usize];
        if olds.is_empty() || news.is_empty() {
            continue;
        }
        old_rows.clear();
        old_rows.extend(olds.iter().map(|&i| &old[i as usize]));
        new_rows.clear();
        new_rows.extend(news.iter().map(|&i| &new[i as usize]));
        let found = match_keys_in(&old_rows, &new_rows, |i| olds[i], |row: &&T| key(row));
        for (&j, i) in news.iter().zip(found) {
            out[j as usize] = i;
        }
    }
    out
}

/// Lists shorter than this match in one table.
const PARTITION_MIN: usize = 1 << 16;
/// Rows split into `1 << PARTITION_BITS` groups by key.
const PARTITION_BITS: u32 = 8;

/// [`match_keys`] in one table; `index` maps a position in `old` to the
/// index it reports.
fn match_keys_in<T, K: Copy + Eq + Hash>(
    old: &[T],
    new: &[T],
    index: impl Fn(usize) -> u32,
    key: impl Fn(&T) -> Option<K>,
) -> Vec<u32> {
    // The first unmatched old row of each key, and the next of the same
    // key after each row.
    let mut head: FxHashMap<K, u32> = FxHashMap::default();
    head.reserve(old.len());
    let mut next = vec![NONE; old.len()];
    for (i, row) in old.iter().enumerate().rev() {
        if let Some(k) = key(row) {
            next[i] = head.insert(k, i as u32).unwrap_or(NONE);
        }
    }
    new.iter()
        .map(|row| {
            let Some(first) = key(row).and_then(|k| head.get_mut(&k)) else {
                return NONE;
            };
            let i = *first;
            if i == NONE {
                return NONE;
            }
            *first = next[i as usize];
            index(i as usize)
        })
        .collect()
}

/// The indices of a longest strictly increasing subsequence of `values`
/// (`None` skipped), found by patience sorting in O(n log n).
///
/// Ties are deterministic: an equal value replaces a run's tail, and the
/// run returned ends at the last tail of the longest length. The indices
/// come last first, as the backtracking reaches them.
pub(crate) fn longest_increasing<V: Copy + Ord>(
    values: impl ExactSizeIterator<Item = Option<V>>,
) -> IncreasingRun {
    debug_assert!(values.len() < NONE as usize);
    // `tails[k]`: the position of the smallest last value of an increasing
    // run of length k + 1; `prev`: each position's predecessor in its run.
    // `lasts[k]`: that last value, kept beside `tails` so the search reads
    // one array.
    let mut tails: Vec<u32> = Vec::new();
    let mut lasts: Vec<V> = Vec::new();
    let mut prev = vec![NONE; values.len()];
    for (j, value) in values.enumerate() {
        let Some(value) = value else {
            continue;
        };
        let k = lasts.partition_point(|&v| v < value);
        if k > 0 {
            prev[j] = tails[k - 1];
        }
        if k == tails.len() {
            tails.push(j as u32);
            lasts.push(value);
        } else {
            tails[k] = j as u32;
            lasts[k] = value;
        }
    }
    IncreasingRun {
        prev,
        at: tails.last().copied().unwrap_or(NONE),
        len: tails.len(),
    }
}

/// The indices [`longest_increasing`] selects, last first.
pub(crate) struct IncreasingRun {
    prev: Vec<u32>,
    at: u32,
    len: usize,
}

impl Iterator for IncreasingRun {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        if self.at == NONE {
            return None;
        }
        let at = self.at as usize;
        self.at = self.prev[at];
        self.len -= 1;
        Some(at)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.len, Some(self.len))
    }
}

impl ExactSizeIterator for IncreasingRun {}

#[cfg(test)]
mod tests {
    #[test]
    fn keys_diff_of_a_long_list_finds_rows_as_the_pairing_does() {
        // Long enough for the pairing to split the rows by hash.
        let len = super::PARTITION_MIN as u64 + 1000;
        let old: Vec<u64> = (0..len).map(|i| i % (len / 3)).collect();
        let mut new: Vec<u64> = old.iter().rev().copied().collect();
        new[10] = u64::MAX;
        let full = ListDiff::new(&old, &new).unwrap();
        let lazy = ListDiff::of_keys(old.clone().into(), new.into()).unwrap();
        let olds: Vec<u32> = (0..len as u32)
            .step_by(97)
            .chain([0, 1, len as u32 - 1])
            .collect();
        assert_eq!(lazy.new_indices_of(&olds), full.new_indices_of(&olds));
        assert_eq!(lazy.as_splice(), None);
        assert!(lazy.is_lazy());
    }

    #[test]
    fn keys_diff_finds_rows_as_the_pairing_does() {
        // Shuffles with repeated keys, rows gone and rows new.
        let mut seed = 7u64;
        let mut rand = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for round in 0..300 {
            let len = 1 + rand(40) as usize;
            let old: Vec<u64> = (0..len)
                .map(|_| rand(if round % 2 == 0 { 8 } else { 1000 }))
                .collect();
            let mut new = old.clone();
            for _ in 0..rand(6) {
                let (a, b) = (
                    rand(new.len() as u64) as usize,
                    rand(new.len() as u64) as usize,
                );
                new.swap(a, b);
            }
            if rand(3) == 0 && new.len() > 1 {
                new.remove(rand(new.len() as u64) as usize);
            }
            if rand(3) == 0 {
                new.insert(rand(new.len() as u64 + 1) as usize, 5000 + rand(5));
            }
            let full = ListDiff::new(&old, &new);
            let lazy = ListDiff::of_keys(old.clone().into(), new.clone().into());
            assert_eq!(full.is_none(), lazy.is_none(), "{old:?} {new:?}");
            let (Some(full), Some(lazy)) = (full, lazy) else {
                continue;
            };
            let olds: Vec<u32> = (0..old.len() as u32 + 2).collect();
            assert!(lazy.is_lazy());
            let sparse = lazy.new_indices_of(&olds);
            assert!(lazy.is_lazy());
            assert_eq!(sparse, full.new_indices_of(&olds), "{old:?} {new:?}");
            assert_eq!(lazy.as_splice(), full.as_splice(), "{old:?} {new:?}");
            assert_eq!(lazy.runs(), full.runs(), "{old:?} {new:?}");
        }
    }

    use super::{DiffRun, ListDiff};

    fn diff(old: &[u32], new: &[u32]) -> Option<ListDiff> {
        ListDiff::new(old, new)
    }

    #[test]
    fn split_matching_pairs_rows_as_one_table_does() {
        // Repeated keys, keys only on one side and rows without a key.
        let key = |i: u32| (!i.is_multiple_of(7)).then_some(u64::from(i % 1500));
        let old: Vec<_> = (0..5000).map(key).collect();
        let new: Vec<_> = (0..6000).rev().map(|i| key(i * 3 + 1)).collect();
        assert_eq!(
            super::match_keys_split(&old, &new, |k| *k),
            super::match_keys_in(&old, &new, |i| i as u32, |k| *k),
        );
    }

    #[test]
    fn new_indices_of_matches_new_index() {
        let old = [1, 2, 3, 4, 5, 6, 7, 8];
        let new = [8, 3, 9, 1, 2, 6, 5];
        let d = diff(&old, &new).unwrap();
        let olds = [7, 0, 3, 2, 5, 4, 1, 6, 2, 100];
        let expected: Vec<_> = olds
            .iter()
            .map(|&i| d.new_index(i).map(|(to, _)| to))
            .collect();
        assert_eq!(d.new_indices_of(&olds), expected);
        assert!(d.new_indices_of(&[]).is_empty());
    }

    /// The new rows the diff makes of `old`, new rows taken from `new`.
    fn apply(old: &[u32], new: &[u32], diff: &ListDiff) -> Vec<u32> {
        let mut out = Vec::new();
        for run in diff.runs() {
            match run.from() {
                Some(from) => {
                    out.extend_from_slice(&old[from as usize..(from + run.len()) as usize])
                }
                None => out.extend_from_slice(&new[out.len()..out.len() + run.len() as usize]),
            }
        }
        out
    }

    fn moved(diff: &ListDiff) -> u32 {
        diff.runs()
            .iter()
            .filter(|r| matches!(r, DiffRun::Moved { .. }))
            .map(DiffRun::len)
            .sum()
    }

    #[test]
    fn the_same_rows_are_no_change() {
        assert_eq!(diff(&[1, 2, 3], &[1, 2, 3]), None);
        assert_eq!(diff(&[], &[]), None);
    }

    #[test]
    fn a_change_in_one_place_is_a_splice() {
        let splice = |old: &[u32], new: &[u32]| diff(old, new).and_then(|d| d.as_splice());
        assert_eq!(splice(&[1, 2, 3], &[0, 1, 2, 3]), Some((0, 0, 1)));
        assert_eq!(splice(&[1, 2, 3], &[1, 3]), Some((1, 1, 0)));
        assert_eq!(splice(&[1, 2, 3], &[1, 2, 3, 4]), Some((3, 0, 1)));
        assert_eq!(splice(&[1, 2, 3], &[1, 9, 3]), Some((1, 1, 1)));
        assert_eq!(splice(&[1, 2, 3], &[]), Some((0, 3, 0)));
        assert_eq!(splice(&[], &[1, 2]), Some((0, 0, 2)));
        // A sliding window is two changes.
        assert_eq!(splice(&[1, 2, 3], &[2, 3, 4]), None);
        for (at, removed, inserted) in [(0, 0, 1), (1, 1, 0), (3, 0, 2), (1, 2, 1)] {
            let d = ListDiff::splice(3, at, removed, inserted);
            assert_eq!(d.as_splice(), Some((at, removed, inserted)), "{d:?}");
        }
    }

    #[test]
    fn repeated_keys_pair_up_in_order() {
        assert_eq!(diff(&[1, 1], &[1]).unwrap().as_splice(), Some((1, 1, 0)));
        let d = diff(&[1, 2, 1], &[1, 1, 2]).unwrap();
        assert_eq!(apply(&[1, 2, 1], &[1, 1, 2], &d), [1, 1, 2]);
        assert_eq!(moved(&d), 1);
        // Rows without a key match nothing.
        let d = ListDiff::new_partial(&[None, Some(1)], &[None, Some(1)]).unwrap();
        assert_eq!(d.as_splice(), Some((0, 1, 1)));
    }

    #[test]
    fn a_row_moved_up_moves_alone() {
        let old: Vec<u32> = (0..12).collect();
        let mut new = old.clone();
        let row = new.remove(10);
        new.insert(2, row);
        let d = diff(&old, &new).unwrap();
        assert_eq!(
            d.runs(),
            [
                DiffRun::Kept { from: 0, len: 2 },
                DiffRun::Moved { from: 10, len: 1 },
                DiffRun::Kept { from: 2, len: 8 },
                DiffRun::Kept { from: 11, len: 1 },
            ]
        );
        assert_eq!(d.new_index(10), Some((2, true)));
        assert_eq!(d.new_index(2), Some((3, false)));
        assert_eq!(d.new_index(11), Some((11, false)));
        assert_eq!(d.as_splice(), None);
    }

    #[test]
    fn moves_inserts_and_removes_mix() {
        let old = [1, 2, 3, 4, 5, 6, 7, 8];
        let new = [9, 6, 1, 2, 4, 5, 10, 8, 3];
        let d = diff(&old, &new).unwrap();
        assert_eq!(apply(&old, &new, &d), new);
        assert_eq!(d.new_len, 9);
        // 7 went; 6 and 3 moved; 1, 2, 4, 5, 8 kept their order.
        assert_eq!(moved(&d), 2);
        let indices = d.new_indices();
        assert_eq!(indices[6], None);
        assert_eq!(indices[5], Some(1));
        assert_eq!(indices[2], Some(8));
        for (i, n) in indices.iter().enumerate() {
            assert_eq!(*n, d.new_index(i as u32).map(|(n, _)| n));
        }
    }

    #[test]
    fn a_diff_inside_a_list_widens_to_it() {
        let d = diff(&[3, 4, 5], &[5, 3, 9]).unwrap().widened(2, 1);
        let (old, new) = ([1, 2, 3, 4, 5, 6], [1, 2, 5, 3, 9, 6]);
        assert_eq!(d, diff(&old, &new).unwrap());
        assert_eq!(apply(&old, &new, &d), new);
    }

    #[test]
    fn reversing_keeps_one_row_and_moves_the_rest() {
        let old: Vec<u32> = (0..6).collect();
        let new: Vec<u32> = (0..6).rev().collect();
        let d = diff(&old, &new).unwrap();
        assert_eq!(apply(&old, &new, &d), new);
        assert_eq!(moved(&d), 5);
    }

    #[test]
    fn large_lists_diff_quickly() {
        // 100 000 rows, every other one moved by a rotation of pairs: well
        // within a test's time only if the diff is not quadratic.
        let old: Vec<u32> = (0..100_000).collect();
        let mut new = old.clone();
        new.rotate_left(1);
        for pair in new.chunks_mut(2) {
            pair.swap(0, pair.len() - 1);
        }
        let start = std::time::Instant::now();
        let d = diff(&old, &new).unwrap();
        assert_eq!(apply(&old, &new, &d), new);
        assert!(start.elapsed().as_secs_f32() < 2.0, "{:?}", start.elapsed());
    }

    #[test]
    fn a_row_stays_beside_its_neighbors_or_alone() {
        let stayed = |old: &[u32], new: &[u32], row: u32| {
            let d = diff(old, new).unwrap();
            {
                let ix = d.new_indices();
                d.stayed(|i| ix.get(i as usize).copied().flatten(), row)
            }
        };
        // Its neighbors replaced: nothing says it moved.
        assert_eq!(stayed(&[1, 2, 3], &[9, 2, 8], 1), Some(1));
        // One neighbor still beside it.
        assert_eq!(stayed(&[1, 2, 3, 4, 5], &[5, 2, 3, 1, 4], 1), Some(1));
        // Both neighbors elsewhere.
        assert_eq!(stayed(&[1, 2, 3, 4, 5], &[4, 2, 5, 1, 3], 2), None);
        // Gone.
        assert_eq!(stayed(&[1, 2, 3], &[3, 1], 1), None);
    }

    #[test]
    fn a_diff_of_keys_reads_as_its_runs_do() {
        // Small random lists with repeats, removals and inserts: what the
        // diff answers without its runs matches the same diff of runs.
        let mut seed = 0x2545_f491_u32;
        let mut next = |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % n
        };
        for _ in 0..2000 {
            let old: Vec<u32> = (0..next(9)).map(|_| next(7)).collect();
            let new: Vec<u32> = (0..next(9)).map(|_| next(7)).collect();
            let Some(d) = diff(&old, &new) else { continue };
            let runs = ListDiff::of_runs(d.old_len, d.new_len, d.runs().to_vec());
            assert_eq!(d.as_splice(), runs.as_splice(), "{old:?} {new:?}");
            assert_eq!(d.new_indices(), runs.new_indices(), "{old:?} {new:?}");
            let (mut a, mut b) = (Vec::new(), Vec::new());
            d.for_each_source(|f, l| a.extend((0..l).map(|k| f.map(|f| f + k))));
            runs.for_each_source(|f, l| b.extend((0..l).map(|k| f.map(|f| f + k))));
            assert_eq!(a, b);
            let indices = d.new_indices();
            for i in 0..d.old_len {
                // A row that stayed is where the diff put it.
                if let Some(to) = d.stayed(|n| indices.get(n as usize).copied().flatten(), i) {
                    assert_eq!(Some(to), indices[i as usize]);
                }
            }
            assert_eq!(d.clone().widened(2, 3), runs.clone().widened(2, 3));
        }
    }

    #[test]
    fn lazy_new_indices_of_caches_and_handles_overlapping_queries() {
        let old: Vec<u64> = vec![10, 20, 30, 20, 40, 50, 60, 70, 80, 90];
        let new: Vec<u64> = vec![10, 80, 20, 999, 50, 20, 30, 70, 90];
        let full = ListDiff::new(&old, &new).unwrap();
        let lazy = ListDiff::of_keys(old.into(), new.into()).unwrap();
        // First query resolves a subset (simulating `move_rows`).
        let first = [0, 1, 2, 3, 4, 8, 9, 1, 99];
        assert_eq!(lazy.new_indices_of(&first), full.new_indices_of(&first));
        assert!(lazy.is_lazy());
        // Exact repeat is served entirely from `sparse_cache`.
        assert_eq!(lazy.new_indices_of(&first), full.new_indices_of(&first));
        // Overlapping query mixing cached, uncached, removed, prefix/suffix, and duplicate rows.
        let second = [3, 5, 6, 4, 7, 5, 0, 9, 100];
        assert_eq!(lazy.new_indices_of(&second), full.new_indices_of(&second));
        assert!(lazy.is_lazy());
    }

    #[test]
    fn lazy_trivial_splice_and_reversal_avoid_pairing_every_row() {
        let len = 50_000u64;
        let old: Vec<u64> = (0..len).collect();
        // Pure insert at middle stays lazy in `as_splice` and `as_trivial_splice`.
        let mut inserted = old.clone();
        inserted.splice(1000..1000, [u64::MAX - 1, u64::MAX]);
        let d = ListDiff::of_keys(old.clone().into(), inserted.into()).unwrap();
        assert_eq!(d.as_trivial_splice(), Some((1000, 0, 2)));
        assert_eq!(d.as_splice(), Some((1000, 0, 2)));
        assert!(d.is_lazy());

        // Full reversal returns `None` from `as_splice` via O(1) endpoint probe, staying lazy.
        let rev: Vec<u64> = old.iter().rev().copied().collect();
        let d = ListDiff::of_keys(old.into(), rev.into()).unwrap();
        assert_eq!(d.as_trivial_splice(), None);
        assert_eq!(d.middle_min_len(), len as u32);
        assert_eq!(d.as_splice(), None);
        assert!(d.is_lazy());
    }

    #[test]
    fn sparse_pairing_answers_lookup_stayed_and_widening() {
        let sparse = ListDiff::from_sparse(100, 105, vec![(22, 27), (20, 25), (21, 26)]);
        assert!(sparse.is_lazy());
        assert_eq!(sparse.as_trivial_splice(), None);
        assert_eq!(sparse.as_splice(), None);
        assert_eq!(
            sparse.new_indices_of(&[19, 20, 21, 22, 23]),
            vec![None, Some(25), Some(26), Some(27), None]
        );
        let at = |i: u32| sparse.new_indices_of(&[i])[0];
        assert_eq!(sparse.stayed(at, 20), Some(25));
        assert_eq!(sparse.stayed(at, 21), Some(26));
        assert_eq!(sparse.stayed(at, 19), None);
        let widened = sparse.widened(2, 1);
        assert_eq!(widened.old_len, 103);
        assert_eq!(widened.new_len, 108);
        assert_eq!(
            widened.new_indices_of(&[0, 1, 22, 23, 102]),
            vec![Some(0), Some(1), Some(27), Some(28), Some(107)]
        );
    }

    /// `cargo test -p nsh-core --release bench_sparse_new_indices_1m -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn bench_sparse_new_indices_1m() {
        use std::{hint::black_box, rc::Rc, time::Instant};

        const N: u32 = 1_000_000;
        let old: Rc<[u64]> = (0..N as u64)
            .map(|i| i.wrapping_mul(0x9e37_79b9_7f4a_7c15))
            .collect();
        let new: Rc<[u64]> = old.iter().rev().copied().collect();
        let live: Vec<u32> = (0..50).collect();

        let t0 = Instant::now();
        let diff = ListDiff::of_keys(old.clone(), new.clone()).unwrap();
        let first = diff.new_indices_of(&live);
        let t1 = t0.elapsed();
        let second = diff.new_indices_of(&live);
        let t2 = t0.elapsed() - t1;
        assert_eq!(first, second);
        assert!(diff.is_lazy());
        black_box((first, second));

        let t3 = Instant::now();
        let sparse = ListDiff::from_sparse(N, N, Vec::new());
        let res = sparse.new_indices_of(&live);
        let t4 = t3.elapsed();
        black_box(res);

        eprintln!(
            "1M sort sparse_new_indices: first={t1:?}, cached_second={t2:?}, from_sparse={t4:?}"
        );
    }
}
