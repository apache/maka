/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */
use super::*;
use std::any::Any;
use std::collections::{BTreeMap, HashSet};
use std::sync::{
    Arc, Condvar, LazyLock, Mutex,
    atomic::{AtomicUsize, Ordering},
};

const MOBILE: bool = cfg!(any(target_os = "ios", target_os = "android"));
const LIMIT: usize = if MOBILE { 24 << 20 } else { 96 << 20 };
const LOADS: usize = if MOBILE { 1 } else { 4 };
const SCRATCH: usize = 5 << 20;
const DICT_ENTRIES: usize = if MOBILE { 2 } else { 8 };

#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq)]
pub(super) struct ArchiveIdentity {
    pub root_instance_id: u64,
    pub namespace_id: i64,
    pub generation: i64,
}

#[derive(Clone, Copy, Hash, Eq, PartialEq)]
pub(super) struct Key(pub ArchiveIdentity, pub usize, pub [u8; 16]);

pub(super) struct Frame {
    pub bytes: Vec<u8>,
}

pub(super) fn uncached(bytes: Vec<u8>) -> Arc<Frame> {
    Arc::new(Frame { bytes })
}

pub(super) struct CachedDict {
    pub dict: zstd::dict::DecoderDictionary<'static>,
}

pub(super) fn uncached_dict(bytes: &[u8]) -> Arc<CachedDict> {
    Arc::new(CachedDict {
        dict: zstd::dict::DecoderDictionary::copy(bytes),
    })
}

struct LoadingGuard(Option<Key>);
impl Drop for LoadingGuard {
    fn drop(&mut self) {
        if let Some(key) = self.0.take() {
            let mut s = CACHE.state.lock().unwrap_or_else(|e| e.into_inner());
            s.loading.remove(&key);
            CACHE.ready.notify_all();
        }
    }
}

struct WorkingGuard(usize);
impl Drop for WorkingGuard {
    fn drop(&mut self) {
        WORKING_BYTES.fetch_sub(self.0, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy)]
enum Evictable {
    Frame(Key),
    Parsed(Key),
}

#[derive(Default)]
struct State {
    entries: HashMap<Key, (u64, usize, Arc<Frame>)>,
    parsed: HashMap<Key, (u64, usize, Arc<dyn Any + Send + Sync>)>,
    lru: BTreeMap<u64, Evictable>,
    dicts: HashMap<Key, (u64, usize, Arc<CachedDict>)>,
    dict_lru: BTreeMap<u64, Key>,
    resident_bytes: usize,
    loading: HashSet<Key>,
    clock: u64,
    epoch: u64,
}

impl State {
    fn evict_one_entry(&mut self) -> bool {
        let Some((_, item)) = self.lru.pop_first() else {
            return false;
        };
        match item {
            Evictable::Frame(key) => {
                if let Some((_, cost, _)) = self.entries.remove(&key) {
                    self.resident_bytes = self.resident_bytes.saturating_sub(cost);
                }
            }
            Evictable::Parsed(key) => {
                if let Some((_, cost, _)) = self.parsed.remove(&key) {
                    self.resident_bytes = self.resident_bytes.saturating_sub(cost);
                }
            }
        }
        true
    }

    fn evict_one_dict(&mut self) -> bool {
        let Some((_, key)) = self.dict_lru.pop_first() else {
            return false;
        };
        if let Some((_, cost, _)) = self.dicts.remove(&key) {
            self.resident_bytes = self.resident_bytes.saturating_sub(cost);
        }
        true
    }

    fn evict_to_fit(&mut self, incoming_cost: usize, budget: usize) -> bool {
        if budget == 0 || incoming_cost > budget {
            return false;
        }
        while self.resident_bytes.saturating_add(incoming_cost) > budget {
            if !self.evict_one_entry() && !self.evict_one_dict() {
                break;
            }
        }
        self.resident_bytes.saturating_add(incoming_cost) <= budget
    }
}

struct ArchiveFrameCache {
    state: Mutex<State>,
    ready: Condvar,
}

static CACHE: LazyLock<ArchiveFrameCache> = LazyLock::new(|| ArchiveFrameCache {
    state: Mutex::default(),
    ready: Condvar::new(),
});
static WORKING_BYTES: AtomicUsize = AtomicUsize::new(0);
static BUDGET: AtomicUsize = AtomicUsize::new(LIMIT);

pub(super) fn budget() -> usize {
    BUDGET.load(Ordering::Relaxed)
}

#[cfg(test)]
pub(super) fn resident_bytes() -> usize {
    CACHE.state.lock().unwrap().resident_bytes
}

#[cfg(test)]
pub(super) fn working_bytes() -> usize {
    WORKING_BYTES.load(Ordering::Relaxed)
}

pub fn set_frame_cache_budget(bytes: usize) {
    let mut s = CACHE.state.lock().unwrap();
    BUDGET.store(bytes.min(LIMIT), Ordering::Relaxed);
    s.epoch += 1;
    s.entries.clear();
    s.parsed.clear();
    s.lru.clear();
    s.dicts.clear();
    s.dict_lru.clear();
    s.resident_bytes = 0;
}

pub(super) fn invalidate(id: ArchiveIdentity) {
    let mut s = CACHE.state.lock().unwrap();
    s.epoch += 1;
    let State {
        entries,
        parsed,
        lru,
        dicts,
        dict_lru,
        resident_bytes,
        ..
    } = &mut *s;
    let matches = |key: &Key| {
        key.0.root_instance_id == id.root_instance_id
            && key.0.namespace_id == id.namespace_id
            && key.0.generation <= id.generation
    };
    entries.retain(|key, (tick, cost, _)| {
        let old = matches(key);
        if old {
            lru.remove(tick);
            *resident_bytes = resident_bytes.saturating_sub(*cost);
        }
        !old
    });
    parsed.retain(|key, (tick, cost, _)| {
        let old = matches(key);
        if old {
            lru.remove(tick);
            *resident_bytes = resident_bytes.saturating_sub(*cost);
        }
        !old
    });
    dicts.retain(|key, (tick, cost, _)| {
        let old = matches(key);
        if old {
            dict_lru.remove(tick);
            *resident_bytes = resident_bytes.saturating_sub(*cost);
        }
        !old
    });
}

pub(super) fn load(
    key: Key,
    expected_len: Option<usize>,
    stored: usize,
    decode: impl FnOnce() -> Result<Vec<u8>, StoreError>,
) -> Result<Arc<Frame>, StoreError> {
    let mut s = CACHE.state.lock().unwrap();
    loop {
        s.clock += 1;
        let tick = s.clock;
        if let Some((old, _, frame)) = s.entries.get_mut(&key) {
            let hit = Arc::clone(frame);
            let prev = std::mem::replace(old, tick);
            s.lru.remove(&prev);
            s.lru.insert(tick, Evictable::Frame(key));
            drop(s);
            if expected_len.is_some_and(|raw| hit.bytes.len() != raw) {
                return Err(invalid("cached frame length mismatch"));
            }
            return Ok(hit);
        }
        if s.loading.len() < LOADS && s.loading.insert(key) {
            break;
        }
        s = CACHE.ready.wait(s).unwrap();
    }
    let epoch = s.epoch;
    // Track per-decode working memory separately from the resident cache budget so
    // temporary decompression scratch never evicts hot entries or wedges accounting.
    let working = expected_len
        .unwrap_or(stored)
        .saturating_add(stored)
        .saturating_add(if stored == 0 { 0 } else { SCRATCH });
    WORKING_BYTES.fetch_add(working, Ordering::Relaxed);
    let _working_guard = WorkingGuard(working);
    let mut loading = LoadingGuard(Some(key));
    drop(s);

    let result = decode();
    let mut s = CACHE.state.lock().unwrap();
    if let Some(k) = loading.0.take() {
        s.loading.remove(&k);
        CACHE.ready.notify_all();
    }
    let bytes = result?;
    if expected_len.is_some_and(|raw| bytes.len() != raw) {
        return Err(invalid("archive frame length mismatch"));
    }
    let final_cost = bytes.len().saturating_add(512);
    let budget = BUDGET.load(Ordering::Relaxed);
    let frame = Arc::new(Frame { bytes });
    if epoch == s.epoch && !s.entries.contains_key(&key) && s.evict_to_fit(final_cost, budget) {
        s.clock += 1;
        let tick = s.clock;
        s.entries
            .insert(key, (tick, final_cost, Arc::clone(&frame)));
        s.lru.insert(tick, Evictable::Frame(key));
        s.resident_bytes = s.resident_bytes.saturating_add(final_cost);
    }
    Ok(frame)
}

pub(super) fn load_parsed<T: Send + Sync + 'static>(
    key: Key,
    build: impl FnOnce() -> Result<(T, usize), StoreError>,
) -> Result<Arc<T>, StoreError> {
    let epoch = {
        let mut s = CACHE.state.lock().unwrap();
        s.clock += 1;
        let tick = s.clock;
        if let Some((old, _, value)) = s.parsed.get_mut(&key) {
            let hit = Arc::clone(value);
            let prev = std::mem::replace(old, tick);
            s.lru.remove(&prev);
            s.lru.insert(tick, Evictable::Parsed(key));
            if let Ok(typed) = Arc::downcast::<T>(hit) {
                return Ok(typed);
            }
        }
        s.epoch
    };

    let (value, cost) = build()?;
    let final_cost = cost.saturating_add(512);
    let typed = Arc::new(value);
    let budget = BUDGET.load(Ordering::Relaxed);
    if budget > 0 && final_cost <= budget {
        let mut s = CACHE.state.lock().unwrap();
        if epoch == s.epoch && !s.parsed.contains_key(&key) && s.evict_to_fit(final_cost, budget) {
            s.clock += 1;
            let tick = s.clock;
            let erased: Arc<dyn Any + Send + Sync> = typed.clone();
            s.parsed.insert(key, (tick, final_cost, erased));
            s.lru.insert(tick, Evictable::Parsed(key));
            s.resident_bytes = s.resident_bytes.saturating_add(final_cost);
        }
    }
    Ok(typed)
}

pub(super) fn load_dict(
    key: Key,
    raw: usize,
    build: impl FnOnce() -> Result<Vec<u8>, StoreError>,
) -> Result<Arc<CachedDict>, StoreError> {
    let mut s = CACHE.state.lock().unwrap();
    s.clock += 1;
    let tick = s.clock;
    if let Some((old, _, dict)) = s.dicts.get_mut(&key) {
        let hit = Arc::clone(dict);
        let prev = std::mem::replace(old, tick);
        s.dict_lru.remove(&prev);
        s.dict_lru.insert(tick, key);
        return Ok(hit);
    }
    let epoch = s.epoch;
    drop(s);

    let dict_bytes = build()?;
    let cost = dict_bytes.len().max(raw).saturating_add(4096);
    let prepared = zstd::dict::DecoderDictionary::copy(&dict_bytes);
    let cached = Arc::new(CachedDict { dict: prepared });

    let budget = BUDGET.load(Ordering::Relaxed);
    if budget > 0 && DICT_ENTRIES > 0 && cost <= budget {
        let mut s = CACHE.state.lock().unwrap();
        if epoch == s.epoch && !s.dicts.contains_key(&key) {
            while s.dicts.len() >= DICT_ENTRIES {
                if !s.evict_one_dict() {
                    break;
                }
            }
            if s.evict_to_fit(cost, budget) {
                s.clock += 1;
                let tick = s.clock;
                s.dicts.insert(key, (tick, cost, Arc::clone(&cached)));
                s.dict_lru.insert(tick, key);
                s.resident_bytes = s.resident_bytes.saturating_add(cost);
            }
        }
    }
    Ok(cached)
}

#[cfg(test)]
static TEST_BUDGET_LOCK: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

#[cfg(test)]
pub(super) const DEFAULT_BUDGET: usize = LIMIT;

#[cfg(test)]
pub(super) async fn lock_budget_for_test_async() -> tokio::sync::MutexGuard<'static, ()> {
    TEST_BUDGET_LOCK.lock().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    struct BudgetReset;
    impl Drop for BudgetReset {
        fn drop(&mut self) {
            set_frame_cache_budget(LIMIT);
        }
    }

    #[test]
    fn small_budget_retains_hot_frames_and_oversized_load_never_evicts_or_exceeds_budget() {
        let _guard = TEST_BUDGET_LOCK.blocking_lock();
        let _reset = BudgetReset;
        let cap = 64 * 1024;
        set_frame_cache_budget(cap);
        assert_eq!(resident_bytes(), 0);
        assert_eq!(working_bytes(), 0);

        let id = ArchiveIdentity {
            root_instance_id: 9001,
            namespace_id: 42,
            generation: 1,
        };
        let k1 = Key(id, 1, [1; 16]);
        let k2 = Key(id, 2, [2; 16]);
        let k_big = Key(id, 3, [3; 16]);
        let decodes = AtomicUsize::new(0);

        // Even though budget (64 KiB) < SCRATCH (5 MiB), normal frames must cache and hit.
        let f1 = load(k1, Some(16 * 1024), 8 * 1024, || {
            decodes.fetch_add(1, AtomicOrdering::SeqCst);
            Ok(vec![0xAB; 16 * 1024])
        })
        .unwrap();
        assert_eq!(f1.bytes.len(), 16 * 1024);
        assert_eq!(working_bytes(), 0);
        assert!(resident_bytes() > 0 && resident_bytes() <= cap);

        let _f1_hit = load(k1, Some(16 * 1024), 8 * 1024, || {
            decodes.fetch_add(1, AtomicOrdering::SeqCst);
            Ok(vec![0xAB; 16 * 1024])
        })
        .unwrap();
        assert_eq!(decodes.load(AtomicOrdering::SeqCst), 1);

        // Loading a frame larger than the entire budget must not evict k1 or breach the cap.
        let res_before_big = resident_bytes();
        let f_big = load(k_big, Some(128 * 1024), 32 * 1024, || {
            Ok(vec![0xCD; 128 * 1024])
        })
        .unwrap();
        assert_eq!(f_big.bytes.len(), 128 * 1024);
        assert_eq!(resident_bytes(), res_before_big);
        assert!(resident_bytes() <= cap);
        assert_eq!(working_bytes(), 0);

        // k1 must still be resident (hit without re-decoding).
        let _f1_still_hit = load(k1, Some(16 * 1024), 8 * 1024, || {
            decodes.fetch_add(1, AtomicOrdering::SeqCst);
            Ok(vec![0xAB; 16 * 1024])
        })
        .unwrap();
        assert_eq!(decodes.load(AtomicOrdering::SeqCst), 1);

        // Parsed cache entries share the same resident budget and invalidate cleanly.
        let parsed_builds = AtomicUsize::new(0);
        let p1 = load_parsed::<Vec<u8>>(k2, || {
            parsed_builds.fetch_add(1, AtomicOrdering::SeqCst);
            Ok((vec![7u8; 8 * 1024], 8 * 1024))
        })
        .unwrap();
        assert_eq!(p1.len(), 8 * 1024);
        assert!(resident_bytes() <= cap);
        let _p1_hit = load_parsed::<Vec<u8>>(k2, || {
            parsed_builds.fetch_add(1, AtomicOrdering::SeqCst);
            Ok((vec![7u8; 8 * 1024], 8 * 1024))
        })
        .unwrap();
        assert_eq!(parsed_builds.load(AtomicOrdering::SeqCst), 1);

        invalidate(id);
        assert_eq!(resident_bytes(), 0);
        assert_eq!(working_bytes(), 0);
    }
}
