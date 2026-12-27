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
    _charge: Charge,
}
pub(super) fn uncached(bytes: Vec<u8>) -> Arc<Frame> {
    Arc::new(Frame {
        bytes,
        _charge: Charge(0),
    })
}
pub(super) struct CachedDict {
    pub dict: zstd::dict::DecoderDictionary<'static>,
    _charge: Charge,
}
pub(super) fn uncached_dict(bytes: &[u8]) -> Arc<CachedDict> {
    Arc::new(CachedDict {
        dict: zstd::dict::DecoderDictionary::copy(bytes),
        _charge: Charge(0),
    })
}
struct Charge(usize);
impl Drop for Charge {
    fn drop(&mut self) {
        CHARGED.fetch_sub(self.0, Ordering::Relaxed);
    }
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
#[derive(Default)]
struct State {
    entries: HashMap<Key, (u64, Arc<Frame>)>,
    lru: BTreeMap<u64, Key>,
    dicts: HashMap<Key, (u64, Arc<CachedDict>)>,
    dict_lru: BTreeMap<u64, Key>,
    loading: HashSet<Key>,
    clock: u64,
    epoch: u64,
}
struct ArchiveFrameCache {
    state: Mutex<State>,
    ready: Condvar,
}
static CACHE: LazyLock<ArchiveFrameCache> = LazyLock::new(|| ArchiveFrameCache {
    state: Mutex::default(),
    ready: Condvar::new(),
});
static CHARGED: AtomicUsize = AtomicUsize::new(0);
static BUDGET: AtomicUsize = AtomicUsize::new(LIMIT);

pub fn set_frame_cache_budget(bytes: usize) {
    let mut s = CACHE.state.lock().unwrap();
    BUDGET.store(bytes.min(LIMIT), Ordering::Relaxed);
    s.epoch += 1;
    s.entries.clear();
    s.lru.clear();
    s.dicts.clear();
    s.dict_lru.clear();
}

pub(super) fn invalidate(id: ArchiveIdentity) {
    let mut s = CACHE.state.lock().unwrap();
    s.epoch += 1;
    let State {
        entries,
        lru,
        dicts,
        dict_lru,
        ..
    } = &mut *s;
    let matches = |key: &Key| {
        key.0.root_instance_id == id.root_instance_id
            && key.0.namespace_id == id.namespace_id
            && key.0.generation <= id.generation
    };
    entries.retain(|key, (tick, _)| {
        let old = matches(key);
        if old {
            lru.remove(tick);
        }
        !old
    });
    dicts.retain(|key, (tick, _)| {
        let old = matches(key);
        if old {
            dict_lru.remove(tick);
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
        if let Some((old, frame)) = s.entries.get_mut(&key) {
            let hit = Arc::clone(frame);
            let prev = std::mem::replace(old, tick);
            s.lru.remove(&prev);
            s.lru.insert(tick, key);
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
    let budget = BUDGET.load(Ordering::Relaxed);
    let est_raw = expected_len.unwrap_or(stored);
    let est_cost = est_raw + 512;
    let reserve = est_cost + stored + if stored == 0 { 0 } else { SCRATCH };
    while CHARGED.load(Ordering::Relaxed) + reserve > budget {
        let Some((_, old)) = s.lru.pop_first() else {
            break;
        };
        s.entries.remove(&old);
    }
    CHARGED.fetch_add(reserve, Ordering::Relaxed);
    let mut charge = Charge(reserve);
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
    let final_cost = bytes.len() + 512;
    if reserve >= final_cost {
        CHARGED.fetch_sub(reserve - final_cost, Ordering::Relaxed);
    } else {
        CHARGED.fetch_add(final_cost - reserve, Ordering::Relaxed);
    }
    charge.0 = final_cost;
    let retain = budget > 0 && CHARGED.load(Ordering::Relaxed) <= budget;
    let frame = Arc::new(Frame {
        bytes,
        _charge: charge,
    });
    if retain && epoch == s.epoch {
        s.clock += 1;
        let tick = s.clock;
        s.entries.insert(key, (tick, Arc::clone(&frame)));
        s.lru.insert(tick, key);
    }
    Ok(frame)
}

pub(super) fn load_dict(
    key: Key,
    raw: usize,
    build: impl FnOnce() -> Result<Vec<u8>, StoreError>,
) -> Result<Arc<CachedDict>, StoreError> {
    let mut s = CACHE.state.lock().unwrap();
    s.clock += 1;
    let tick = s.clock;
    if let Some((old, dict)) = s.dicts.get_mut(&key) {
        let hit = Arc::clone(dict);
        let prev = std::mem::replace(old, tick);
        s.dict_lru.remove(&prev);
        s.dict_lru.insert(tick, key);
        return Ok(hit);
    }
    let epoch = s.epoch;
    let budget = BUDGET.load(Ordering::Relaxed);
    drop(s);

    let dict_bytes = build()?;
    let cost = dict_bytes.len().max(raw) + 4096;
    let prepared = zstd::dict::DecoderDictionary::copy(&dict_bytes);
    CHARGED.fetch_add(cost, Ordering::Relaxed);
    let cached = Arc::new(CachedDict {
        dict: prepared,
        _charge: Charge(cost),
    });

    if budget > 0 && DICT_ENTRIES > 0 {
        let mut s = CACHE.state.lock().unwrap();
        if epoch == s.epoch && !s.dicts.contains_key(&key) {
            while s.dicts.len() >= DICT_ENTRIES {
                let Some((_, old)) = s.dict_lru.pop_first() else {
                    break;
                };
                s.dicts.remove(&old);
            }
            while CHARGED.load(Ordering::Relaxed) > budget {
                let Some((_, old)) = s.lru.pop_first() else {
                    break;
                };
                s.entries.remove(&old);
            }
            if CHARGED.load(Ordering::Relaxed) <= budget {
                s.clock += 1;
                let tick = s.clock;
                s.dicts.insert(key, (tick, Arc::clone(&cached)));
                s.dict_lru.insert(tick, key);
            }
        }
    }
    Ok(cached)
}
