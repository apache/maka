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

//! One writer FIFO shares FULL commits across independent, typed durable statements.
//! Domain SQL stays with its owner; no effect token or notification escapes before commit.
use crate::StoreError;
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::panic::{self, AssertUnwindSafe};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use tokio::sync::{oneshot, watch};

/// Synchronous domain SQL executed inside the Root writer's transaction.
/// Implementations must not start or finish transactions, perform external
/// effects, or publish effects before `committed` runs after a confirmed commit.
/// On this dedicated blocking lane, immutable input bytes may be streamed from
/// an already-owned prepared backing into SQL. This does not permit opening or
/// mutating user files, network/provider I/O, or re-entering the writer.
pub trait Statement: Send + Sized + 'static {
    type Value: Send + 'static;
    type Output: Send + 'static;
    const PREPARE_OFF_THREAD: bool = false;
    /// Return whether this instance should run `prepare` on the off-thread pool.
    fn needs_prepare(&self) -> bool {
        Self::PREPARE_OFF_THREAD
    }
    /// Drop-only owners of prepared inputs, retained through writer settlement.
    fn retain(&self) -> Vec<Arc<dyn Send + Sync>> {
        Vec::new()
    }
    fn prepare(self) -> Result<Self, StoreError> {
        Ok(self)
    }
    fn execute(&self, connection: &Connection) -> Result<Prepared<Self::Value>, StoreError>;
    /// Whether this statement can safely run in a no-SAVEPOINT optimistic multi-request
    /// batch (rolled back and re-executed once with SAVEPOINT isolation if a peer hits
    /// an isolated rejection). Override to false only for rare statements with
    /// unavoidable pre-COMMIT non-SQLite side effects.
    fn allows_optimistic_batch(&self) -> bool {
        true
    }
    /// Optional deterministic derived-index finalization executed inside the
    /// same outer SQLite transaction after all per-request savepoints release
    /// and before `COMMIT`. Any error aborts the entire transaction atomically.
    fn finalize_batch(
        _value: &mut Self::Value,
        _connection: &Connection,
    ) -> Result<(), StoreError> {
        Ok(())
    }
    // Pure domain conversion; sealed effect tokens are constructed only here.
    fn committed(value: Self::Value) -> Self::Output;
    fn isolated_rejection(error: &StoreError) -> bool;
}

/// Commit-time invalidations discovered by the statement, not a second ledger.
/// Session routes are data and are published only after the shared SQL commit.
#[derive(Default)]
pub struct Notification {
    metadata: bool,
    activation: bool,
    material_released: bool,
    sessions: BTreeSet<String>,
    metadata_scopes: BTreeSet<String>,
    topics: BTreeSet<crate::CommitTopic>,
}
impl Notification {
    pub const NONE: Self = Self {
        metadata: false,
        activation: false,
        material_released: false,
        sessions: BTreeSet::new(),
        metadata_scopes: BTreeSet::new(),
        topics: BTreeSet::new(),
    };
    pub const METADATA: Self = Self {
        metadata: true,
        activation: false,
        material_released: false,
        sessions: BTreeSet::new(),
        metadata_scopes: BTreeSet::new(),
        topics: BTreeSet::new(),
    };
    pub const MATERIAL_RELEASED: Self = Self {
        metadata: false,
        activation: false,
        material_released: true,
        sessions: BTreeSet::new(),
        metadata_scopes: BTreeSet::new(),
        topics: BTreeSet::new(),
    };
    pub fn metadata_scope(scope: String) -> Self {
        Self {
            metadata_scopes: BTreeSet::from([scope]),
            ..Self::NONE
        }
    }
    pub fn with_activation(mut self, activation: bool) -> Self {
        self.activation |= activation;
        self
    }
    pub fn with_sessions(mut self, sessions: impl IntoIterator<Item = String>) -> Self {
        self.sessions.extend(sessions);
        self
    }
    pub fn with_topic(mut self, topic: crate::CommitTopic) -> Self {
        self.topics.insert(topic);
        self
    }
    /// Union every invalidation channel when pure statements share one receipt.
    pub fn combine(mut self, other: Self) -> Self {
        self.metadata |= other.metadata;
        self.activation |= other.activation;
        self.material_released |= other.material_released;
        self.sessions.extend(other.sessions);
        self.metadata_scopes.extend(other.metadata_scopes);
        self.topics.extend(other.topics);
        self
    }
    fn publish(self, notice: &crate::commits::CommitNotice) {
        let has_sessions = !self.sessions.is_empty();
        let notice = notice.with_sessions(self.sessions);
        if self.metadata || has_sessions {
            notice.metadata();
        }
        for scope in self.metadata_scopes {
            notice.metadata_scope(&scope);
        }
        for topic in self.topics {
            notice.topic(topic);
        }
        if self.activation {
            notice.activations();
        }
        if self.material_released {
            notice.material_released();
        }
    }
}
pub struct Prepared<T> {
    pub value: T,
    /// True when this statement wrote new durable state. False is only for an
    /// already durable or read-only result; an unchanged group is rolled back.
    pub changed: bool,
    pub notification: Notification,
}

enum State<S: Statement> {
    Waiting(S),
    Writing,
    Prepared {
        statement: S,
        prepared: Prepared<S::Value>,
    },
    Rejected {
        error: StoreError,
        isolated: bool,
    },
}
pub(crate) struct Pending<S: Statement> {
    state: State<S>,
    commits: crate::commits::CommitNotice,
    reply: oneshot::Sender<Result<S::Output, StoreError>>,
    failures: Arc<AtomicU64>,
    retained: Vec<Arc<dyn Send + Sync>>,
}
impl<S: Statement> Pending<S> {
    pub(crate) fn new(
        statement: S,
        commits: crate::commits::CommitNotice,
        reply: oneshot::Sender<Result<S::Output, StoreError>>,
        failures: Arc<AtomicU64>,
    ) -> Self {
        let retained = statement.retain();
        Self {
            state: State::Waiting(statement),
            commits,
            reply,
            failures,
            retained,
        }
    }
    pub(crate) fn prepare(mut self) -> Self {
        let State::Waiting(statement) = std::mem::replace(&mut self.state, State::Writing) else {
            unreachable!("durable input is prepared once")
        };
        let result = panic::catch_unwind(AssertUnwindSafe(|| statement.prepare()))
            .unwrap_or_else(|_| {
                Err(StoreError::InvalidTransition(
                    "statement input preparation panicked before SQL execution; see original panic diagnostic".into(),
                ))
            });
        self.state = match result {
            Ok(statement) => State::Waiting(statement),
            Err(error) => State::Rejected {
                error,
                isolated: true,
            },
        };
        self
    }
    pub(crate) fn into_request(self) -> Request {
        Request(Box::new(self))
    }
    pub(crate) fn fail_before_writer(self, error: StoreError) {
        drop(self.retained);
        let _ = self.reply.send(Err(error));
    }
}
impl<S: Statement> ErasedRequest for Pending<S> {
    fn allows_optimistic_batch(&self) -> bool {
        match &self.state {
            State::Waiting(statement) => statement.allows_optimistic_batch(),
            State::Rejected { .. } => true,
            _ => false,
        }
    }
    fn prepare(&mut self, connection: &Connection) -> Result<bool, StoreError> {
        if matches!(self.state, State::Rejected { .. }) {
            return Ok(false);
        }
        let State::Waiting(statement) = std::mem::replace(&mut self.state, State::Writing) else {
            unreachable!("durable statement is prepared once")
        };
        match statement.execute(connection) {
            Ok(prepared) => {
                let changed = prepared.changed;
                self.state = State::Prepared {
                    statement,
                    prepared,
                };
                Ok(changed)
            }
            Err(error) => {
                self.state = State::Waiting(statement);
                Err(error)
            }
        }
    }
    fn reset_optimistic(&mut self) {
        if matches!(self.state, State::Prepared { .. }) {
            let State::Prepared {
                statement,
                prepared,
            } = std::mem::replace(&mut self.state, State::Writing)
            else {
                unreachable!()
            };
            drop(prepared);
            self.state = State::Waiting(statement);
        }
    }
    fn isolated_rejection(&self, error: &StoreError) -> bool {
        S::isolated_rejection(error)
    }
    fn reject(&mut self, error: StoreError, isolated: bool) {
        self.state = State::Rejected { error, isolated };
    }
    fn finalize_batch(&mut self, connection: &Connection) -> Result<(), StoreError> {
        if let State::Prepared { prepared, .. } = &mut self.state {
            S::finalize_batch(&mut prepared.value, connection)?;
        }
        Ok(())
    }
    fn finish(self: Box<Self>, transaction: &Result<(), Aborted>) {
        let result = match self.state {
            State::Rejected { error, isolated }
                if isolated
                    || transaction.is_ok()
                    || transaction.as_ref().is_err_and(|failure| !failure.unknown) =>
            {
                Err(error)
            }
            State::Prepared {
                statement,
                prepared,
            } if transaction.is_ok() => {
                prepared.notification.publish(&self.commits);
                let output = S::committed(prepared.value);
                drop(statement);
                Ok(output)
            }
            State::Prepared {
                statement,
                prepared,
            } => {
                drop(prepared);
                drop(statement);
                Err(transaction
                    .as_ref()
                    .expect_err("unprepared durable receipt")
                    .error())
            }
            _ => Err(transaction
                .as_ref()
                .expect_err("unprepared durable receipt")
                .error()),
        };
        if result.is_err() {
            self.failures.fetch_add(1, Ordering::AcqRel);
        }
        drop(self.retained);
        let _ = self.reply.send(result);
    }
    fn fail_before_writer(self: Box<Self>, error: StoreError) {
        (*self).fail_before_writer(error);
    }
}

// Only typed Pending values enter this erased queue; SQL and committed outputs
// remain owned by their original statement through the transaction boundary.
pub(crate) struct Request(Box<dyn ErasedRequest>);
trait ErasedRequest: Send {
    fn allows_optimistic_batch(&self) -> bool;
    fn prepare(&mut self, connection: &Connection) -> Result<bool, StoreError>;
    fn reset_optimistic(&mut self);
    fn isolated_rejection(&self, error: &StoreError) -> bool;
    fn reject(&mut self, error: StoreError, isolated: bool);
    fn finalize_batch(&mut self, connection: &Connection) -> Result<(), StoreError>;
    fn finish(self: Box<Self>, transaction: &Result<(), Aborted>);
    fn fail_before_writer(self: Box<Self>, error: StoreError);
}
impl Request {
    pub(crate) fn fail_before_writer(self, error: StoreError) {
        self.0.fail_before_writer(error);
    }
    fn allows_optimistic_batch(&self) -> bool {
        self.0.allows_optimistic_batch()
    }
    fn prepare(&mut self, connection: &Connection) -> Result<bool, StoreError> {
        self.0.prepare(connection)
    }
    fn reset_optimistic(&mut self) {
        self.0.reset_optimistic();
    }
    fn isolated_rejection(&self, error: &StoreError) -> bool {
        self.0.isolated_rejection(error)
    }
    fn reject(&mut self, error: StoreError, isolated: bool) {
        self.0.reject(error, isolated);
    }
    fn finalize_batch(&mut self, connection: &Connection) -> Result<(), StoreError> {
        self.0.finalize_batch(connection)
    }
    fn finish(self, transaction: &Result<(), Aborted>) {
        self.0.finish(transaction);
    }
}

struct Aborted {
    cause: Arc<StoreError>,
    unknown: bool,
    reusable: bool,
}
impl Aborted {
    fn rejected(cause: StoreError) -> Self {
        Self {
            cause: Arc::new(cause),
            unknown: false,
            reusable: false,
        }
    }
    fn error(&self) -> StoreError {
        StoreError::Shared(self.cause.clone())
    }
}
pub(crate) fn commit(
    connection: &mut Connection,
    mut requests: Vec<Request>,
    validate: &(impl Fn() -> Result<(), StoreError> + Sync),
    changed: &watch::Sender<()>,
) -> (bool, impl FnOnce() + Send + 'static) {
    let result = transaction(connection, &mut requests, validate);
    let reusable = result
        .as_ref()
        .map_or_else(|failure| failure.reusable, |_| true);
    if matches!(result, Ok(true)) {
        changed.send_replace(());
    }
    let result = result.map(|_| ());
    (reusable, move || {
        for request in requests {
            request.finish(&result);
        }
    })
}

fn exec_cached(connection: &Connection, sql: &str) -> Result<(), rusqlite::Error> {
    connection.prepare_cached(sql)?.execute([])?;
    Ok(())
}

enum OptimisticOutcome {
    Ready(bool),
    NeedsIsolatedRetry(StoreError),
}

fn transaction(
    connection: &Connection,
    requests: &mut [Request],
    validate: &(impl Fn() -> Result<(), StoreError> + Sync),
) -> Result<bool, Aborted> {
    validate().map_err(Aborted::rejected)?;
    let optimistic = requests.len() > 1 && requests.iter().all(Request::allows_optimistic_batch);
    if optimistic {
        exec_cached(connection, "BEGIN IMMEDIATE").map_err(|error| Aborted {
            cause: Arc::new(error.into()),
            unknown: false,
            reusable: connection.is_autocommit() && validate().is_ok(),
        })?;
        let prepared = panic::catch_unwind(AssertUnwindSafe(|| {
            prepare_optimistic(connection, requests, validate)
        }));
        match prepared {
            Ok(Ok(OptimisticOutcome::Ready(true))) => {
                return match exec_cached(connection, "COMMIT") {
                    Ok(()) => Ok(true),
                    Err(error) => Err(abort(
                        connection,
                        StoreError::CommitUnknown(error),
                        true,
                        validate,
                    )),
                };
            }
            Ok(Ok(OptimisticOutcome::Ready(false))) => {
                return rollback(connection)
                    .map(|()| false)
                    .map_err(|error| Aborted {
                        cause: Arc::new(error.into()),
                        unknown: true,
                        reusable: false,
                    });
            }
            Ok(Ok(OptimisticOutcome::NeedsIsolatedRetry(cause))) => {
                rollback(connection).map_err(|cleanup| Aborted {
                    cause: Arc::new(StoreError::RollbackFailed {
                        cause: Arc::new(cause),
                        cleanup,
                    }),
                    unknown: true,
                    reusable: false,
                })?;
                for request in requests.iter_mut() {
                    request.reset_optimistic();
                }
                validate().map_err(Aborted::rejected)?;
            }
            Ok(Err(error)) => return Err(abort(connection, error, false, validate)),
            Err(_) => {
                return Err(abort(
                    connection,
                    StoreError::OperationUnknown,
                    true,
                    validate,
                ));
            }
        }
    }
    exec_cached(connection, "BEGIN IMMEDIATE").map_err(|error| Aborted {
        cause: Arc::new(error.into()),
        unknown: false,
        reusable: connection.is_autocommit() && validate().is_ok(),
    })?;
    let prepared =
        panic::catch_unwind(AssertUnwindSafe(|| prepare(connection, requests, validate)));
    match prepared {
        Ok(Ok(true)) => match exec_cached(connection, "COMMIT") {
            Ok(()) => Ok(true),
            Err(error) => Err(abort(
                connection,
                StoreError::CommitUnknown(error),
                true,
                validate,
            )),
        },
        Ok(Ok(false)) => {
            // Replay receipts refer to already durable results. A rejected single
            // statement may still have speculative SQL, so never commit this path.
            rollback(connection)
                .map(|()| false)
                .map_err(|error| Aborted {
                    cause: Arc::new(error.into()),
                    unknown: true,
                    reusable: false,
                })
        }
        Ok(Err(error)) => Err(abort(connection, error, false, validate)),
        Err(_) => Err(abort(
            connection,
            StoreError::OperationUnknown,
            true,
            validate,
        )),
    }
}

fn prepare_optimistic(
    connection: &Connection,
    requests: &mut [Request],
    validate: &(impl Fn() -> Result<(), StoreError> + Sync),
) -> Result<OptimisticOutcome, StoreError> {
    let mut changed = false;
    for request in requests.iter_mut() {
        match request.prepare(connection) {
            Ok(written) => changed |= written,
            Err(error) if request.isolated_rejection(&error) => {
                return Ok(OptimisticOutcome::NeedsIsolatedRetry(error));
            }
            Err(cause) => return Err(cause),
        }
    }
    if changed {
        for request in requests.iter_mut() {
            request.finalize_batch(connection)?;
        }
    }
    validate()?;
    Ok(OptimisticOutcome::Ready(changed))
}

fn rollback(connection: &Connection) -> Result<(), rusqlite::Error> {
    if !connection.is_autocommit() {
        exec_cached(connection, "ROLLBACK")?;
    }
    Ok(())
}

fn abort(
    connection: &Connection,
    cause: StoreError,
    unknown: bool,
    validate: &(impl Fn() -> Result<(), StoreError> + Sync),
) -> Aborted {
    match rollback(connection) {
        Ok(()) => Aborted {
            cause: Arc::new(cause),
            unknown,
            reusable: connection.is_autocommit() && validate().is_ok(),
        },
        Err(cleanup) => Aborted {
            cause: Arc::new(StoreError::RollbackFailed {
                cause: Arc::new(cause),
                cleanup,
            }),
            unknown: true,
            reusable: false,
        },
    }
}

fn prepare(
    connection: &Connection,
    requests: &mut [Request],
    validate: &(impl Fn() -> Result<(), StoreError> + Sync),
) -> Result<bool, StoreError> {
    let mut changed = false;
    let isolate = requests.len() > 1;
    for request in requests.iter_mut() {
        if isolate {
            exec_cached(connection, "SAVEPOINT durable_request")?;
        }
        match request.prepare(connection) {
            Ok(written) => {
                if isolate {
                    exec_cached(connection, "RELEASE durable_request")?;
                }
                changed |= written;
            }
            Err(error) if request.isolated_rejection(&error) => {
                if isolate {
                    exec_cached(connection, "ROLLBACK TO durable_request")?;
                    exec_cached(connection, "RELEASE durable_request")?;
                }
                request.reject(error, isolate);
            }
            Err(cause) => return Err(cause),
        }
    }
    if changed {
        for request in requests.iter_mut() {
            request.finalize_batch(connection)?;
        }
    }
    validate()?;
    Ok(changed)
}
