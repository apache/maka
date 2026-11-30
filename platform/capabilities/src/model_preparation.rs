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

//! Host-owned allocation admission for frozen directories and streaming codecs.

use maka_agent_facts::model::prompt_source::source::{Allocate, ChargedBuffer, SourceBudget};
use std::{
    any::Any,
    collections::BTreeMap,
    io,
    marker::PhantomData,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};

/// Deployment allocation allowances, shared by every Engine on one Host.
/// Preparation memory includes staging + resident + progress, plus fixed owner metadata.
#[derive(Clone, Copy, Debug)]
pub struct PreparationPolicy {
    /// Frozen sources awaiting their complete request admission.
    pub staging_bytes: usize,
    /// Complete active request envelopes, retained through the last allocation owner.
    pub resident_bytes: usize,
    pub progress_bytes: usize,
    pub work_bytes: usize,
}

impl Default for PreparationPolicy {
    /// Host allocation defaults, independent of per-session or input size limits.
    fn default() -> Self {
        Self {
            staging_bytes: 256 * 1024 * 1024,
            resident_bytes: 1024 * 1024 * 1024,
            progress_bytes: 128 * 1024 * 1024,
            work_bytes: 256 * 1024,
        }
    }
}

/// One Host's preparation admission; clones share all byte allowances.
#[derive(Clone, Debug)]
pub struct ModelPreparationResources {
    staging: Arc<Semaphore>,
    resident: Arc<Resident>,
    progress: Arc<Semaphore>,
    policy: PreparationPolicy,
}

impl ModelPreparationResources {
    /// Validate that at least one complete codec work envelope can progress.
    pub fn new(policy: PreparationPolicy) -> io::Result<Self> {
        if policy.staging_bytes == 0
            || policy.resident_bytes == 0
            || policy.work_bytes == 0
            || policy.work_bytes > policy.progress_bytes
            || policy.staging_bytes > u32::MAX as usize
            || policy.resident_bytes > u32::MAX as usize
            || policy.progress_bytes > u32::MAX as usize
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid preparation allocation policy",
            ));
        }
        Ok(Self {
            staging: Arc::new(Semaphore::new(policy.staging_bytes)),
            resident: Arc::new(Resident {
                permits: Arc::new(Semaphore::new(policy.resident_bytes)),
                idle: Mutex::new(Idle::default()),
                waiting: AtomicUsize::new(0),
            }),
            progress: Arc::new(Semaphore::new(policy.progress_bytes)),
            policy,
        })
    }

    pub fn policy(&self) -> PreparationPolicy {
        self.policy
    }

    /// Reserve the source envelope independently of active requests.
    pub async fn reserve_staging(&self, bytes: usize) -> io::Result<StagedPreparation> {
        check_envelope(bytes, self.policy.staging_bytes)?;
        let charge = self
            .staging
            .clone()
            .acquire_many_owned(bytes as u32)
            .await
            .map_err(closed)?;
        Ok(self.staged_preparation(charge, bytes))
    }

    /// Try to reserve the source envelope without blocking, so callers holding
    /// an optional resident cache permit can drop it instead of waiting across pools.
    pub fn try_reserve_staging(&self, bytes: usize) -> io::Result<Option<StagedPreparation>> {
        check_envelope(bytes, self.policy.staging_bytes)?;
        match self.staging.clone().try_acquire_many_owned(bytes as u32) {
            Ok(charge) => Ok(Some(self.staged_preparation(charge, bytes))),
            Err(TryAcquireError::NoPermits) => Ok(None),
            Err(error) => Err(closed(error)),
        }
    }

    fn staged_preparation(&self, charge: OwnedSemaphorePermit, bytes: usize) -> StagedPreparation {
        StagedPreparation {
            account: Arc::new(Account {
                state: Mutex::new(AccountState {
                    charge,
                    capacity: bytes,
                    claimed: 0,
                }),
            }),
            staging: self.staging.clone(),
            staging_capacity: self.policy.staging_bytes,
            full: self.resident.clone(),
            full_capacity: self.policy.resident_bytes,
        }
    }

    /// Claim resident bytes for optional retained data without joining admission.
    pub fn try_retain_resident(&self, bytes: usize) -> Option<OwnedSemaphorePermit> {
        self.resident.try_retain(bytes)
    }

    /// Allow blocking admission to discard this idle owner under pressure.
    pub fn retain_idle<T: Send + 'static>(
        &self,
        value: T,
        heap_bytes: usize,
    ) -> Option<ResidentCache<T>> {
        self.retain_idle_with_permit(value, heap_bytes, None)
    }

    /// Republish an updated idle owner while keeping its prior charge live until
    /// either the merged charge is published or `value` has been dropped.
    pub fn retain_idle_with_permit<T: Send + 'static>(
        &self,
        value: T,
        heap_bytes: usize,
        existing: Option<OwnedSemaphorePermit>,
    ) -> Option<ResidentCache<T>> {
        if let Some(permit) = &existing {
            assert!(
                Arc::ptr_eq(permit.semaphore(), &self.resident.permits),
                "idle cache permit belongs to a different resident pool"
            );
        }
        let Some(needed) = idle_charge_bytes::<T>(heap_bytes) else {
            drop(value);
            drop(existing);
            return None;
        };
        let mut idle = self.resident.idle.lock().unwrap();
        if self.resident.permits.is_closed() || self.resident.waiting.load(Ordering::Acquire) != 0 {
            drop(idle);
            drop(value);
            drop(existing);
            return None;
        }
        let have = existing
            .as_ref()
            .map_or(0, OwnedSemaphorePermit::num_permits);
        let permit = if needed <= have {
            let mut permit = existing.expect("non-zero existing permit");
            if let Some(surplus) = have.checked_sub(needed).filter(|&extra| extra > 0) {
                drop(permit.split(surplus));
            }
            permit
        } else {
            let delta = needed - have;
            let Ok(delta_u32) = u32::try_from(delta) else {
                drop(idle);
                drop(value);
                drop(existing);
                return None;
            };
            let Ok(extra) = self
                .resident
                .permits
                .clone()
                .try_acquire_many_owned(delta_u32)
            else {
                drop(idle);
                drop(value);
                drop(existing);
                return None;
            };
            match existing {
                Some(mut permit) => {
                    permit.merge(extra);
                    permit
                }
                None => extra,
            }
        };
        let key = idle.next;
        idle.next = key.checked_add(1).expect("resident cache key exhausted");
        idle.entries.insert(
            key,
            IdleEntry {
                value: Box::new(value),
                permit,
            },
        );
        drop(idle);
        Some(ResidentCache {
            resident: self.resident.clone(),
            key,
            kind: PhantomData,
        })
    }

    /// Reserve resident budget before allocating or copying a large idle cache payload.
    pub fn try_reserve_idle<T: Send + 'static>(
        &self,
        heap_bytes: usize,
    ) -> Option<IdleReservation<T>> {
        let bytes = idle_charge_bytes::<T>(heap_bytes)?;
        let _idle = self.resident.idle.lock().unwrap();
        if self.resident.permits.is_closed() || self.resident.waiting.load(Ordering::Acquire) != 0 {
            return None;
        }
        let permit = self
            .resident
            .permits
            .clone()
            .try_acquire_many_owned(u32::try_from(bytes).ok()?)
            .ok()?;
        Some(IdleReservation {
            resident: self.resident.clone(),
            permit,
            kind: PhantomData,
        })
    }

    pub fn try_acquire_work(&self) -> io::Result<Option<WorkLease>> {
        let capacity = self.policy.work_bytes;
        match self
            .progress
            .clone()
            .try_acquire_many_owned(capacity as u32)
        {
            Ok(permit) => Ok(Some(WorkLease::new(permit, capacity))),
            Err(TryAcquireError::NoPermits) => Ok(None),
            Err(error) => Err(closed(error)),
        }
    }

    /// Admit an entire read/transform/upload envelope before its first allocation.
    pub async fn acquire_work(&self) -> io::Result<WorkLease> {
        self.acquire_work_with_extra(0).await
    }

    /// Admit codec work and a caller's retained sink buffer in one reservation.
    pub async fn acquire_work_with_extra(&self, extra: usize) -> io::Result<WorkLease> {
        let capacity = self
            .policy
            .work_bytes
            .checked_add(extra)
            .filter(|capacity| *capacity <= self.policy.progress_bytes)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "work and sink buffer exceed progress allowance",
                )
            })?;
        let permit = self
            .progress
            .clone()
            .acquire_many_owned(capacity as u32)
            .await
            .map_err(closed)?;
        Ok(WorkLease::new(permit, capacity))
    }

    /// Stop new admission and wake waiting selectors; existing owners retain their charges.
    pub fn close(&self) {
        self.staging.close();
        self.resident.permits.close();
        let entries = std::mem::take(&mut self.resident.idle.lock().unwrap().entries);
        drop(entries);
        self.progress.close();
    }
}

#[derive(Debug)]
struct Resident {
    permits: Arc<Semaphore>,
    idle: Mutex<Idle>,
    waiting: AtomicUsize,
}

#[derive(Default)]
struct Idle {
    next: u64,
    entries: BTreeMap<u64, IdleEntry>,
}

impl std::fmt::Debug for Idle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Idle")
            .field("entries", &self.entries.len())
            .finish()
    }
}

struct IdleEntry {
    value: Box<dyn Any + Send>,
    permit: OwnedSemaphorePermit,
}

pub struct ResidentCache<T> {
    resident: Arc<Resident>,
    key: u64,
    kind: PhantomData<T>,
}

#[derive(Debug)]
pub struct IdleReservation<T> {
    resident: Arc<Resident>,
    permit: OwnedSemaphorePermit,
    kind: PhantomData<T>,
}

fn idle_charge_bytes<T>(heap_bytes: usize) -> Option<usize> {
    // An idle entry may occupy a sparse BTreeMap node on its own.
    const IDLE_NODE_BYTES: usize = 12
        * (size_of::<u64>() + size_of::<IdleEntry>() + size_of::<usize>())
        + 4 * size_of::<usize>();
    heap_bytes.checked_add(size_of::<T>() + IDLE_NODE_BYTES + size_of::<ResidentCache<T>>())
}

impl<T: Send + 'static> IdleReservation<T> {
    /// Publish the reserved entry into the evictable idle pool unless the pool
    /// closed or blocking admission began waiting while the payload was prepared.
    pub fn commit(self, value: T) -> Option<ResidentCache<T>> {
        let mut idle = self.resident.idle.lock().unwrap();
        if self.resident.permits.is_closed() || self.resident.waiting.load(Ordering::Acquire) != 0 {
            drop(idle);
            drop(value);
            return None;
        }
        let key = idle.next;
        idle.next = key.checked_add(1).expect("resident cache key exhausted");
        idle.entries.insert(
            key,
            IdleEntry {
                value: Box::new(value),
                permit: self.permit,
            },
        );
        drop(idle);
        Some(ResidentCache {
            resident: self.resident,
            key,
            kind: PhantomData,
        })
    }
}

impl<T: Send + 'static> ResidentCache<T> {
    pub fn is_retained(&self) -> bool {
        self.resident
            .idle
            .lock()
            .unwrap()
            .entries
            .contains_key(&self.key)
    }

    /// Read the retained value while it remains idle without changing its charge.
    pub fn read<R>(&self, f: impl FnOnce(&T) -> R) -> Option<R> {
        let idle = self.resident.idle.lock().unwrap();
        let entry = idle.entries.get(&self.key)?;
        let value = entry
            .value
            .downcast_ref()
            .expect("typed resident cache owner");
        Some(f(value))
    }

    /// Transfer the cache value and its metadata charge to the active caller.
    pub fn take(self) -> Option<(T, OwnedSemaphorePermit)> {
        let entry = self.resident.remove(self.key)?;
        let value = *entry.value.downcast().expect("typed resident cache owner");
        Some((value, entry.permit))
    }
}

impl<T> Drop for ResidentCache<T> {
    fn drop(&mut self) {
        drop(self.resident.remove(self.key));
    }
}

impl Resident {
    fn remove(&self, key: u64) -> Option<IdleEntry> {
        self.idle.lock().unwrap().entries.remove(&key)
    }

    fn try_retain(&self, bytes: usize) -> Option<OwnedSemaphorePermit> {
        if self.waiting.load(Ordering::Acquire) != 0 {
            return None;
        }
        self.permits
            .clone()
            .try_acquire_many_owned(u32::try_from(bytes).ok()?)
            .ok()
    }

    async fn admit(&self, bytes: u32) -> io::Result<OwnedSemaphorePermit> {
        match self.permits.clone().try_acquire_many_owned(bytes) {
            Ok(permit) => return Ok(permit),
            Err(TryAcquireError::NoPermits) => {}
            Err(error) => return Err(closed(error)),
        }
        // Gate idle publication before starting eviction. Existing active
        // owners can finish while admission waits.
        let _waiting = {
            let _idle = self.idle.lock().unwrap();
            self.waiting.fetch_add(1, Ordering::AcqRel);
            ResidentWait(self)
        };
        loop {
            match self.permits.clone().try_acquire_many_owned(bytes) {
                Ok(permit) => return Ok(permit),
                Err(TryAcquireError::NoPermits) => {}
                Err(error) => return Err(closed(error)),
            }
            let entry = self.idle.lock().unwrap().entries.pop_first();
            let Some((_, entry)) = entry else { break };
            // Releasing a prefix can free shared allocations and wake waiters.
            drop(entry);
        }
        self.permits
            .clone()
            .acquire_many_owned(bytes)
            .await
            .map_err(closed)
    }
}

struct ResidentWait<'a>(&'a Resident);

impl Drop for ResidentWait<'_> {
    fn drop(&mut self) {
        self.0.waiting.fetch_sub(1, Ordering::AcqRel);
    }
}

pub enum TryPromotion {
    Active(ActivePreparation),
    Staged(StagedPreparation),
}

/// A frozen source waiting for its one complete active reservation.
#[derive(Debug)]
pub struct StagedPreparation {
    account: Arc<Account>,
    staging: Arc<Semaphore>,
    staging_capacity: usize,
    full: Arc<Resident>,
    full_capacity: usize,
}

impl StagedPreparation {
    pub fn directory(&self, bytes: usize) -> io::Result<DirectoryLease> {
        self.account.directory(bytes)
    }

    /// Reserve additional planning metadata before allocating it. An owner that
    /// already holds staged memory must not wait for another staged owner to free it.
    pub fn plan_directory(&self, bytes: usize) -> io::Result<DirectoryLease> {
        let mut state = self
            .account
            .state
            .lock()
            .expect("preparation account poisoned");
        let required = state
            .claimed
            .checked_add(bytes)
            .ok_or_else(|| io::Error::other("staging plan size overflows"))?;
        check_envelope(required, self.staging_capacity)?;
        if required > state.capacity {
            let extra = required - state.capacity;
            let charge = self
                .staging
                .clone()
                .try_acquire_many_owned(extra as u32)
                .map_err(|error| {
                    io::Error::new(
                        io::ErrorKind::WouldBlock,
                        format!("staging planning capacity unavailable: {error}"),
                    )
                })?;
            state.charge.merge(charge);
            state.capacity = required;
        }
        state.claimed = required;
        Ok(DirectoryLease {
            account: self.account.clone(),
            capacity: bytes,
        })
    }

    /// Reserve optional staging capacity on top of any pre-reserved mandatory
    /// margin, succeeding only if at least `headroom_bytes` remain free in the
    /// Host staging pool afterward.
    pub fn try_plan_optional_directory(
        &self,
        bytes: usize,
        headroom_bytes: usize,
    ) -> io::Result<Option<DirectoryLease>> {
        if bytes == 0 {
            return Ok(Some(DirectoryLease {
                account: self.account.clone(),
                capacity: 0,
            }));
        }
        let mut state = self
            .account
            .state
            .lock()
            .expect("preparation account poisoned");
        let Some(new_capacity) = state.capacity.checked_add(bytes) else {
            return Ok(None);
        };
        let Some(new_claimed) = state.claimed.checked_add(bytes) else {
            return Ok(None);
        };
        let Some(needed) = bytes.checked_add(headroom_bytes) else {
            return Ok(None);
        };
        if new_capacity > self.staging_capacity || needed > self.staging_capacity {
            return Ok(None);
        }
        match self.staging.clone().try_acquire_many_owned(needed as u32) {
            Ok(mut charge) => {
                if headroom_bytes > 0 {
                    drop(charge.split(headroom_bytes));
                }
                state.charge.merge(charge);
                state.capacity = new_capacity;
                state.claimed = new_claimed;
                Ok(Some(DirectoryLease {
                    account: self.account.clone(),
                    capacity: bytes,
                }))
            }
            Err(TryAcquireError::NoPermits) => Ok(None),
            Err(error) => Err(closed(error)),
        }
    }

    /// Transfer every existing directory owner to one complete active charge.
    pub async fn promote(self, bytes: usize) -> io::Result<ActivePreparation> {
        check_envelope(bytes, self.full_capacity)?;
        {
            let mut state = self
                .account
                .state
                .lock()
                .expect("preparation account poisoned");
            if bytes < state.claimed {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "active envelope is smaller than existing directory allocations",
                ));
            }
            if bytes < state.capacity {
                let unused = state.capacity - bytes;
                drop(state.charge.split(unused));
                state.capacity = bytes;
            }
        }
        // No account lock is held while waiting for the only Full admission.
        let charge = self.full.admit(bytes as u32).await?;
        Ok(self.activate(bytes, charge))
    }

    /// A cache hit may hold resident bytes. If admission would wait, return the
    /// still-staged account so the caller can release its cached data first.
    pub fn try_promote(self, bytes: usize) -> io::Result<TryPromotion> {
        check_envelope(bytes, self.full_capacity)?;
        if bytes < self.account.state.lock().unwrap().claimed {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "active envelope is smaller than existing directory allocations",
            ));
        }
        if self.full.waiting.load(Ordering::Acquire) != 0 {
            return Ok(TryPromotion::Staged(self));
        }
        match self
            .full
            .permits
            .clone()
            .try_acquire_many_owned(bytes as u32)
        {
            Ok(charge) => Ok(TryPromotion::Active(self.activate(bytes, charge))),
            Err(TryAcquireError::NoPermits) => Ok(TryPromotion::Staged(self)),
            Err(error) => Err(closed(error)),
        }
    }

    fn activate(self, bytes: usize, charge: OwnedSemaphorePermit) -> ActivePreparation {
        let old_charge = {
            let mut state = self
                .account
                .state
                .lock()
                .expect("preparation account poisoned");
            state.capacity = bytes;
            std::mem::replace(&mut state.charge, charge)
        };
        drop(old_charge);
        ActivePreparation {
            account: self.account,
        }
    }
}

/// One complete request envelope; directory claims never wait for Host admission.
#[derive(Debug)]
pub struct ActivePreparation {
    account: Arc<Account>,
}

impl ActivePreparation {
    pub fn capacity(&self) -> usize {
        self.account
            .state
            .lock()
            .expect("preparation account poisoned")
            .capacity
    }

    pub fn directory(&self, bytes: usize) -> io::Result<DirectoryLease> {
        self.account.directory(bytes)
    }
}

#[derive(Debug)]
struct Account {
    state: Mutex<AccountState>,
}

#[derive(Debug)]
struct AccountState {
    charge: OwnedSemaphorePermit,
    capacity: usize,
    claimed: usize,
}

impl Account {
    fn directory(self: &Arc<Self>, bytes: usize) -> io::Result<DirectoryLease> {
        let mut state = self.state.lock().expect("preparation account poisoned");
        if bytes > state.capacity - state.claimed {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "directory allocation exceeds planned preparation envelope",
            ));
        }
        state.claimed += bytes;
        Ok(DirectoryLease {
            account: self.clone(),
            capacity: bytes,
        })
    }
}

/// Keep this owner with the directory allocation, including shared snapshots.
#[derive(Debug)]
pub struct DirectoryLease {
    account: Arc<Account>,
    capacity: usize,
}

impl DirectoryLease {
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Partition an already admitted directory envelope without further admission.
    pub fn split(&mut self, bytes: usize) -> io::Result<Self> {
        if bytes > self.capacity {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "directory split exceeds reservation",
            ));
        }
        self.capacity -= bytes;
        Ok(Self {
            account: self.account.clone(),
            capacity: bytes,
        })
    }

    /// Transfer this allocation's actual charge out of the request envelope.
    pub fn detach(
        mut self,
        resources: &ModelPreparationResources,
    ) -> io::Result<DetachedDirectoryLease> {
        let mut state = self
            .account
            .state
            .lock()
            .expect("preparation account poisoned");
        if !Arc::ptr_eq(state.charge.semaphore(), &resources.resident.permits) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "only active preparation allocations can detach",
            ));
        }
        let charge = state
            .charge
            .split(self.capacity)
            .expect("directory charge covers its allocation");
        state.capacity -= self.capacity;
        state.claimed -= self.capacity;
        let capacity = std::mem::take(&mut self.capacity);
        Ok(DetachedDirectoryLease {
            charge: Some(charge),
            account: Arc::downgrade(&self.account),
            capacity,
        })
    }

    /// Recycle unused allocation locally; retain the request's global charge.
    pub fn shrink_to(&mut self, bytes: usize) {
        let unused = self
            .capacity
            .checked_sub(bytes)
            .expect("directory allocation exceeds reservation");
        self.account
            .state
            .lock()
            .expect("preparation account poisoned")
            .claimed -= unused;
        self.capacity = bytes;
    }
}

/// An independently charged allocation that cannot retain the request's larger reservation.
#[derive(Debug)]
pub struct DetachedDirectoryLease {
    charge: Option<OwnedSemaphorePermit>,
    account: Weak<Account>,
    capacity: usize,
}
impl DetachedDirectoryLease {
    pub fn capacity(&self) -> usize {
        self.capacity
    }
}

impl Drop for DetachedDirectoryLease {
    fn drop(&mut self) {
        if let Some(account) = self.account.upgrade() {
            let mut state = account.state.lock().expect("preparation account poisoned");
            let charge = self
                .charge
                .as_ref()
                .expect("detached directory owns its charge");
            if !Arc::ptr_eq(charge.semaphore(), state.charge.semaphore())
                || charge.semaphore().is_closed()
            {
                return;
            }
            state.charge.merge(
                self.charge
                    .take()
                    .expect("detached directory owns its charge"),
            );
            state.capacity += self.capacity;
        }
    }
}

impl Drop for DirectoryLease {
    fn drop(&mut self) {
        self.account
            .state
            .lock()
            .expect("preparation account poisoned")
            .claimed -= self.capacity;
    }
}

fn check_envelope(bytes: usize, capacity: usize) -> io::Result<()> {
    if bytes > capacity {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "preparation envelope requires request-local backing",
        ));
    }
    Ok(())
}

/// A prepaid progress envelope; buffer and Bytes owners can outlive this handle.
#[derive(Debug)]
pub struct WorkLease {
    inner: Arc<Work>,
}
impl WorkLease {
    fn new(permit: OwnedSemaphorePermit, capacity: usize) -> Self {
        Self {
            inner: Arc::new(Work {
                _permit: permit,
                allocations: Arc::new(Semaphore::new(capacity)),
                capacity,
            }),
        }
    }

    /// Allocation waits recycle only this envelope, never acquire more Host allowance.
    pub fn budget(&self) -> Arc<dyn SourceBudget> {
        Arc::new(WorkBudget(self.inner.clone()))
    }
}

#[derive(Debug)]
struct Work {
    _permit: OwnedSemaphorePermit,
    allocations: Arc<Semaphore>,
    capacity: usize,
}

#[derive(Debug)]
struct Allocation {
    _work: Arc<Work>,
    _permit: OwnedSemaphorePermit,
    _extra: Option<OwnedSemaphorePermit>,
}

struct WorkBudget(Arc<Work>);

impl SourceBudget for WorkBudget {
    fn allocate(&self, minimum: usize) -> Allocate<'_> {
        Box::pin(async move {
            let work = &self.0;
            if minimum > work.capacity {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "allocation exceeds prepaid work envelope",
                ));
            }
            let permit = work
                .allocations
                .clone()
                .acquire_many_owned(minimum as u32)
                .await
                .map_err(closed)?;
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(minimum).map_err(io::Error::other)?;
            let extra = bytes.capacity() - minimum;
            let extra = if extra == 0 {
                None
            } else {
                // Allocator rounding cannot introduce a second async acquisition while
                // an allocation is held. A failed exact-capacity admission frees it.
                Some(
                    work.allocations
                        .clone()
                        .try_acquire_many_owned(u32::try_from(extra).map_err(io::Error::other)?)
                        .map_err(io::Error::other)?,
                )
            };
            bytes.resize(minimum, 0);
            Ok(ChargedBuffer::new(
                bytes,
                Allocation {
                    _work: work.clone(),
                    _permit: permit,
                    _extra: extra,
                },
            ))
        })
    }
}

fn closed(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::poll;
    use std::task::Poll;

    fn resources() -> ModelPreparationResources {
        ModelPreparationResources::new(PreparationPolicy {
            staging_bytes: 32,
            resident_bytes: 32,
            progress_bytes: 16,
            work_bytes: 16,
        })
        .unwrap()
    }

    #[tokio::test]
    async fn mandatory_resident_admission_evicts_idle_data_and_waits_only_for_pins() {
        let resources = ModelPreparationResources::new(PreparationPolicy {
            resident_bytes: 2048,
            ..Default::default()
        })
        .unwrap();
        let idle = resources
            .retain_idle(resources.try_retain_resident(768).unwrap(), 0)
            .unwrap();
        let pinned = resources.try_retain_resident(512).unwrap();
        let staged = resources.reserve_staging(0).await.unwrap();
        let TryPromotion::Staged(staged) = staged.try_promote(2048).unwrap() else {
            panic!("optional promotion must leave the caller staged");
        };
        let admission = staged.promote(2048);
        tokio::pin!(admission);
        assert!(matches!(poll!(&mut admission), Poll::Pending));
        assert!(idle.take().is_none());
        assert!(resources.retain_idle("new prefix", 0).is_none());
        assert!(resources.try_retain_resident(1).is_none());
        drop(pinned);
        let active = admission.await.unwrap();
        assert_eq!(active.capacity(), 2048);
        drop(active);
        assert!(
            resources
                .retain_idle("later prefix", 0)
                .unwrap()
                .is_retained()
        );
    }

    #[tokio::test]
    async fn resident_pressure_preserves_idle_entries_beyond_the_shortfall() {
        let resources = ModelPreparationResources::new(PreparationPolicy {
            resident_bytes: 4096,
            ..Default::default()
        })
        .unwrap();
        let oldest = resources.retain_idle("old", 512).unwrap();
        let newer = resources.retain_idle("new", 512).unwrap();
        let active = resources
            .reserve_staging(0)
            .await
            .unwrap()
            .promote(2560)
            .await
            .unwrap();
        assert!(oldest.take().is_none());
        assert!(newer.is_retained());
        drop(active);
    }

    #[tokio::test]
    async fn taking_an_idle_value_transfers_its_resident_charge() {
        let resources = ModelPreparationResources::new(PreparationPolicy {
            resident_bytes: 2048,
            ..Default::default()
        })
        .unwrap();
        let cached = resources.retain_idle(vec![0u8; 1024], 1024).unwrap();
        let (value, metadata) = cached.take().unwrap();
        let admission = resources.reserve_staging(0).await.unwrap().promote(2048);
        tokio::pin!(admission);
        assert!(poll!(&mut admission).is_pending());
        assert_eq!(value.len(), 1024);
        drop((value, metadata));
        assert_eq!(admission.await.unwrap().capacity(), 2048);
    }

    #[tokio::test]
    async fn try_reserve_staging_returns_none_without_blocking_when_pool_is_full() {
        let resources = ModelPreparationResources::new(PreparationPolicy {
            staging_bytes: 64,
            resident_bytes: 2048,
            ..Default::default()
        })
        .unwrap();
        let held = resources.reserve_staging(64).await.unwrap();
        assert!(resources.try_reserve_staging(1).unwrap().is_none());
        drop(held);
        assert!(resources.try_reserve_staging(64).unwrap().is_some());
    }

    #[tokio::test]
    async fn try_plan_optional_directory_preserves_headroom_and_reserved_margin() {
        let resources = ModelPreparationResources::new(PreparationPolicy {
            staging_bytes: 100,
            resident_bytes: 2048,
            ..Default::default()
        })
        .unwrap();
        let first = resources.reserve_staging(20).await.unwrap();
        // Acquires 50 on top of the 20 pre-reserved margin while keeping >= 25 free.
        let optional = first.try_plan_optional_directory(50, 25).unwrap().unwrap();
        assert_eq!(optional.capacity(), 50);
        // Only 30 remain free, so another 10-byte optional request with 25 headroom declines.
        let second = resources.reserve_staging(10).await.unwrap();
        assert!(
            second
                .try_plan_optional_directory(10, 25)
                .unwrap()
                .is_none()
        );
        // Mandatory planning inside the pre-reserved 20-byte margin succeeds without semaphore permits.
        let mandatory = first.plan_directory(20).unwrap();
        assert_eq!(mandatory.capacity(), 20);
        // Second owner's pre-reserved 10-byte mandatory margin also succeeds.
        let mandatory_second = second.plan_directory(10).unwrap();
        assert_eq!(mandatory_second.capacity(), 10);
        drop((optional, mandatory, mandatory_second, first, second));
    }

    #[tokio::test]
    async fn cancelled_resident_admission_reopens_idle_retention() {
        let resources = ModelPreparationResources::new(PreparationPolicy {
            resident_bytes: 2048,
            ..Default::default()
        })
        .unwrap();
        let pinned = resources.try_retain_resident(512).unwrap();
        {
            let admission = resources.reserve_staging(0).await.unwrap().promote(2048);
            tokio::pin!(admission);
            assert!(matches!(poll!(&mut admission), Poll::Pending));
            assert!(resources.retain_idle("denied", 0).is_none());
        }
        assert!(
            resources
                .retain_idle("after cancel", 0)
                .unwrap()
                .is_retained()
        );
        drop(pinned);
    }

    #[tokio::test]
    async fn extra_work_admits_sink_and_codec_without_a_second_global_wait() {
        let resources = ModelPreparationResources::new(PreparationPolicy {
            progress_bytes: 32,
            work_bytes: 16,
            ..Default::default()
        })
        .unwrap();
        assert!(resources.acquire_work_with_extra(17).await.is_err());
        assert!(resources.acquire_work_with_extra(usize::MAX).await.is_err());
        let work = resources.acquire_work_with_extra(16).await.unwrap();
        let budget = work.budget();
        let sink = budget.allocate(16).await.unwrap();
        let codec = budget.allocate(16).await.unwrap();
        drop(work);
        drop(budget);
        let pending = resources.acquire_work();
        tokio::pin!(pending);
        assert!(matches!(poll!(&mut pending), Poll::Pending));
        drop(sink);
        drop(codec);
        assert!(pending.await.is_ok());
    }

    #[tokio::test]
    async fn upload_slice_retains_work_after_cursor_release() {
        let resources = resources();
        let work = resources.acquire_work().await.unwrap();
        let budget = work.budget();
        let buffer = budget.allocate(16).await.unwrap();
        let bytes = buffer.into_bytes(16);
        let slice = bytes.slice(3..5);
        drop(bytes);
        drop(budget);
        drop(work);
        let pending = resources.acquire_work();
        tokio::pin!(pending);
        assert!(matches!(poll!(&mut pending), Poll::Pending));
        assert_eq!(&slice[..], &[0, 0]);
        drop(slice);
        assert!(pending.await.is_ok());
    }

    #[tokio::test]
    async fn downstream_release_recycles_only_the_prepaid_envelope() {
        let resources = resources();
        let work = resources.acquire_work().await.unwrap();
        let budget = work.budget();
        let input = budget.allocate(8).await.unwrap();
        let output = budget.allocate(8).await.unwrap().into_bytes(8);
        let next = budget.allocate(8);
        tokio::pin!(next);
        assert!(matches!(poll!(&mut next), Poll::Pending));
        drop(output);
        let output = next.await.unwrap();
        assert_eq!(output.capacity(), 8);
        assert_eq!(input.capacity(), 8);
    }

    #[tokio::test]
    async fn promotion_transfers_existing_owners_and_releases_staging() {
        let resources = resources();
        let staged = resources.reserve_staging(32).await.unwrap();
        let source = staged.directory(16).unwrap();
        let staging_waiter = resources.reserve_staging(32);
        tokio::pin!(staging_waiter);
        assert!(matches!(poll!(&mut staging_waiter), Poll::Pending));
        let active = staged.promote(32).await.unwrap();
        let second = staging_waiter.await.unwrap();
        let pending = second.promote(32);
        tokio::pin!(pending);
        assert!(matches!(poll!(&mut pending), Poll::Pending));
        drop(active);
        assert!(matches!(poll!(&mut pending), Poll::Pending));
        assert_eq!(source.capacity(), 16);
        drop(source);
        let second = pending.await.unwrap();
        assert_eq!(second.directory(32).unwrap().capacity(), 32);
    }

    #[tokio::test]
    async fn detached_directory_retains_only_its_own_active_charge() {
        let resources = resources();
        let active = resources
            .reserve_staging(0)
            .await
            .unwrap()
            .promote(32)
            .await
            .unwrap();
        let detached = active.directory(8).unwrap().detach(&resources).unwrap();
        assert_eq!(detached.capacity(), 8);
        assert_eq!(active.capacity(), 24);
        drop(active);
        let next = resources
            .reserve_staging(0)
            .await
            .unwrap()
            .promote(24)
            .await
            .unwrap();
        drop(next);
        let pending = resources.reserve_staging(0).await.unwrap().promote(32);
        tokio::pin!(pending);
        assert!(matches!(poll!(&mut pending), Poll::Pending));
        drop(detached);
        assert_eq!(pending.await.unwrap().capacity(), 32);
        let staged = resources.reserve_staging(8).await.unwrap();
        assert!(staged.directory(8).unwrap().detach(&resources).is_err());
    }

    #[tokio::test]
    async fn replaced_detached_directories_restore_the_live_request_envelope() {
        let resources = resources();
        let active = resources
            .reserve_staging(0)
            .await
            .unwrap()
            .promote(32)
            .await
            .unwrap();
        let retained = active.directory(24).unwrap();
        for _ in 0..8 {
            let directory = active.directory(8).unwrap().detach(&resources).unwrap();
            assert_eq!(active.capacity(), 24);
            drop(directory);
            assert_eq!(active.capacity(), 32);
        }
        drop(retained);
        assert_eq!(active.directory(32).unwrap().capacity(), 32);
    }

    #[tokio::test]
    async fn detached_directory_does_not_refund_a_closed_resident_account() {
        let resources = resources();
        let active = resources
            .reserve_staging(0)
            .await
            .unwrap()
            .promote(32)
            .await
            .unwrap();
        let directory = active.directory(8).unwrap().detach(&resources).unwrap();
        resources.close();
        drop(directory);
        assert_eq!(active.capacity(), 24);
    }

    #[tokio::test]
    async fn directory_split_shrink_and_drop_recycle_only_local_capacity() {
        let resources = resources();
        let active = resources
            .reserve_staging(16)
            .await
            .unwrap()
            .promote(32)
            .await
            .unwrap();
        let mut directory = active.directory(32).unwrap();
        let slice = directory.split(8).unwrap();
        directory.shrink_to(16);
        assert_eq!(
            active.directory(9).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        let reused = active.directory(8).unwrap();
        drop(directory);
        assert_eq!(active.directory(16).unwrap().capacity(), 16);
        drop(reused);
        drop(active);
        let pending = resources.reserve_staging(32).await.unwrap().promote(32);
        tokio::pin!(pending);
        assert!(matches!(poll!(&mut pending), Poll::Pending));
        assert_eq!(slice.capacity(), 8);
        drop(slice);
        assert_eq!(pending.await.unwrap().directory(32).unwrap().capacity(), 32);
    }

    #[tokio::test]
    async fn cancelled_promotion_retains_source_charge_until_last_owner() {
        let resources = resources();
        let active = resources
            .reserve_staging(32)
            .await
            .unwrap()
            .promote(32)
            .await
            .unwrap();
        let staged = resources.reserve_staging(32).await.unwrap();
        let source = staged.directory(16).unwrap();
        {
            let pending = staged.promote(32);
            tokio::pin!(pending);
            assert!(matches!(poll!(&mut pending), Poll::Pending));
        }
        let pending = resources.reserve_staging(32);
        tokio::pin!(pending);
        assert!(matches!(poll!(&mut pending), Poll::Pending));
        drop(source);
        assert_eq!(pending.await.unwrap().directory(32).unwrap().capacity(), 32);
        drop(active);
        assert_eq!(
            resources
                .reserve_staging(32)
                .await
                .unwrap()
                .promote(32)
                .await
                .unwrap()
                .directory(32)
                .unwrap()
                .capacity(),
            32
        );
    }

    #[tokio::test]
    async fn smaller_full_plan_shrinks_staging_but_rejects_uncovered_allocations() {
        let resources = resources();
        let active = resources
            .reserve_staging(32)
            .await
            .unwrap()
            .promote(32)
            .await
            .unwrap();
        let staged = resources.reserve_staging(32).await.unwrap();
        let source = staged.directory(8).unwrap();
        let promotion = staged.promote(16);
        tokio::pin!(promotion);
        assert!(matches!(poll!(&mut promotion), Poll::Pending));
        let remainder = resources.reserve_staging(16).await.unwrap();
        assert_eq!(remainder.directory(16).unwrap().capacity(), 16);
        drop(active);
        let promoted = promotion.await.unwrap();
        assert_eq!(promoted.directory(8).unwrap().capacity(), 8);
        assert_eq!(
            promoted.directory(9).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        drop(source);
        drop(promoted);
        drop(remainder);
        let staged = resources.reserve_staging(32).await.unwrap();
        let source = staged.directory(17).unwrap();
        assert_eq!(
            staged.promote(16).await.unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(source.capacity(), 17);
    }

    #[tokio::test]
    async fn closing_admission_wakes_waiters_without_revoking_active_bytes() {
        let resources = resources();
        let work = resources.acquire_work().await.unwrap();
        let budget = work.budget();
        let bytes = budget.allocate(8).await.unwrap().into_bytes(8);
        let pending = resources.acquire_work();
        tokio::pin!(pending);
        assert!(matches!(poll!(&mut pending), Poll::Pending));
        resources.close();
        assert_eq!(pending.await.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(bytes.len(), 8);
        assert!(budget.allocate(8).await.is_ok());
    }
    #[test]
    fn idle_reservation_commit_rejects_after_close() {
        let resources = ModelPreparationResources::new(PreparationPolicy {
            staging_bytes: 64 * 1024,
            resident_bytes: 64 * 1024,
            progress_bytes: 64 * 1024,
            work_bytes: 16 * 1024,
        })
        .unwrap();
        let reservation = resources.try_reserve_idle::<Vec<u8>>(4096).unwrap();
        resources.close();
        assert!(reservation.commit(vec![0u8; 4096]).is_none());
    }

    #[tokio::test]
    async fn retain_idle_with_permit_keeps_prior_charge_live_and_charges_only_delta() {
        let mib = 1024 * 1024;
        let resources = ModelPreparationResources::new(PreparationPolicy {
            staging_bytes: 8 * mib,
            resident_bytes: 8 * mib,
            progress_bytes: 64 * 1024,
            work_bytes: 16 * 1024,
        })
        .unwrap();
        let cached = resources.retain_idle(vec![1u8; 6 * mib], 6 * mib).unwrap();
        let (mut data, permit) = cached.take().unwrap();
        // While the taken value is live, its prior permit must prevent over-admission.
        let staged = resources.reserve_staging(0).await.unwrap();
        let staged = match staged.try_promote(8 * mib).unwrap() {
            TryPromotion::Staged(s) => s,
            TryPromotion::Active(_) => {
                panic!("resident pool over-admitted while old cache was live")
            }
        };
        drop(staged);

        // Growing from 6 MiB to 7 MiB requires only 1 MiB delta (fits in 8 MiB pool).
        data.resize(7 * mib, 2u8);
        let cached = resources
            .retain_idle_with_permit(data, 7 * mib, Some(permit))
            .expect("delta growth from 6 MiB to 7 MiB must fit inside 8 MiB pool");
        assert!(cached.is_retained());

        // Growing beyond the 8 MiB pool must reject, drop the value, and release all permits.
        let (mut data, permit) = cached.take().unwrap();
        data.resize(9 * mib, 3u8);
        assert!(
            resources
                .retain_idle_with_permit(data, 9 * mib, Some(permit))
                .is_none()
        );
        let active = resources
            .reserve_staging(0)
            .await
            .unwrap()
            .promote(8 * mib)
            .await
            .unwrap();
        drop(active);
    }
}
