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
}
impl Request {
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

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::sync::{Arc, Mutex, atomic::AtomicU64};
    use tokio::sync::{oneshot, watch};

    struct BatchStep {
        id: &'static str,
        fail_prepare: bool,
        fail_finalize: bool,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Statement for BatchStep {
        type Value = (&'static str, bool, Arc<Mutex<Vec<String>>>);
        type Output = &'static str;

        fn allows_optimistic_batch(&self) -> bool {
            false
        }

        fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
            self.log.lock().unwrap().push(format!("exec:{}", self.id));
            c.execute("INSERT INTO items(name) VALUES(?)", [self.id])?;
            if self.fail_prepare {
                return Err(StoreError::EventConflict);
            }
            Ok(Prepared {
                value: (self.id, self.fail_finalize, self.log.clone()),
                changed: true,
                notification: Notification::NONE,
            })
        }

        fn finalize_batch(value: &mut Self::Value, c: &Connection) -> Result<(), StoreError> {
            value.2.lock().unwrap().push(format!("fin:{}", value.0));
            if value.1 {
                return Err(StoreError::InvalidTransition("finalize boom".into()));
            }
            c.execute("INSERT INTO fts_items(name) VALUES(?)", [value.0])?;
            Ok(())
        }

        fn committed(value: Self::Value) -> Self::Output {
            value.0
        }

        fn isolated_rejection(error: &StoreError) -> bool {
            matches!(error, StoreError::EventConflict)
        }
    }

    fn make_req(step: BatchStep) -> (Request, oneshot::Receiver<Result<&'static str, StoreError>>) {
        let (tx, rx) = oneshot::channel();
        let req = Pending::new(
            step,
            crate::commits::CommitHub::new().notice(),
            tx,
            Arc::new(AtomicU64::new(0)),
        )
        .prepare()
        .into_request();
        (req, rx)
    }

    #[test]
    fn finalize_batch_runs_after_all_savepoints_and_skips_isolated_rejections() {
        let mut c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE items(name TEXT); CREATE TABLE fts_items(name TEXT);")
            .unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let (r1, rx1) = make_req(BatchStep {
            id: "a",
            fail_prepare: false,
            fail_finalize: false,
            log: log.clone(),
        });
        let (r2, rx2) = make_req(BatchStep {
            id: "b",
            fail_prepare: true,
            fail_finalize: false,
            log: log.clone(),
        });
        let (r3, rx3) = make_req(BatchStep {
            id: "c",
            fail_prepare: false,
            fail_finalize: false,
            log: log.clone(),
        });
        let (changed, _) = watch::channel(());
        let (reusable, finish) = commit(&mut c, vec![r1, r2, r3], &|| Ok(()), &changed);
        finish();
        assert!(reusable);
        assert_eq!(rx1.blocking_recv().unwrap().unwrap(), "a");
        assert!(matches!(
            rx2.blocking_recv().unwrap(),
            Err(StoreError::EventConflict)
        ));
        assert_eq!(rx3.blocking_recv().unwrap().unwrap(), "c");
        assert_eq!(
            *log.lock().unwrap(),
            vec!["exec:a", "exec:b", "exec:c", "fin:a", "fin:c"]
        );
        let items: Vec<String> = c
            .prepare("SELECT name FROM items ORDER BY rowid")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let fts: Vec<String> = c
            .prepare("SELECT name FROM fts_items ORDER BY rowid")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(items, vec!["a", "c"]);
        assert_eq!(fts, vec!["a", "c"]);
    }

    #[test]
    fn finalize_batch_error_rolls_back_entire_outer_transaction() {
        let mut c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE items(name TEXT); CREATE TABLE fts_items(name TEXT);")
            .unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let (r1, rx1) = make_req(BatchStep {
            id: "a",
            fail_prepare: false,
            fail_finalize: false,
            log: log.clone(),
        });
        let (r2, rx2) = make_req(BatchStep {
            id: "b",
            fail_prepare: false,
            fail_finalize: true,
            log: log.clone(),
        });
        let (changed, _) = watch::channel(());
        let (reusable, finish) = commit(&mut c, vec![r1, r2], &|| Ok(()), &changed);
        finish();
        assert!(reusable);
        assert!(rx1.blocking_recv().unwrap().is_err());
        assert!(rx2.blocking_recv().unwrap().is_err());
        let count: i64 = c
            .query_row("SELECT count(*) FROM items", [], |r| r.get(0))
            .unwrap();
        let fts_count: i64 = c
            .query_row("SELECT count(*) FROM fts_items", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
        assert_eq!(fts_count, 0);
    }

    struct OptimisticStep {
        id: &'static str,
        optimistic: bool,
        fail_kind: Option<&'static str>, // "isolated" | "fatal" | "prepare"
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Statement for OptimisticStep {
        type Value = (&'static str, Arc<Mutex<Vec<String>>>);
        type Output = &'static str;

        fn prepare(self) -> Result<Self, StoreError> {
            if self.fail_kind == Some("prepare") {
                return Err(StoreError::InvalidTransition("prepare fail".into()));
            }
            Ok(self)
        }

        fn allows_optimistic_batch(&self) -> bool {
            self.optimistic
        }

        fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
            self.log.lock().unwrap().push(format!("exec:{}", self.id));
            c.execute("INSERT INTO items(name) VALUES(?)", [self.id])?;
            match self.fail_kind {
                Some("isolated") => return Err(StoreError::EventConflict),
                Some("fatal") => return Err(StoreError::InvalidTransition("fatal boom".into())),
                _ => {}
            }
            Ok(Prepared {
                value: (self.id, self.log.clone()),
                changed: true,
                notification: Notification::NONE,
            })
        }

        fn finalize_batch(value: &mut Self::Value, c: &Connection) -> Result<(), StoreError> {
            value.1.lock().unwrap().push(format!("fin:{}", value.0));
            c.execute("INSERT INTO fts_items(name) VALUES(?)", [value.0])?;
            Ok(())
        }

        fn committed(value: Self::Value) -> Self::Output {
            value.0
        }

        fn isolated_rejection(error: &StoreError) -> bool {
            matches!(error, StoreError::EventConflict)
        }
    }

    fn make_opt_req(
        step: OptimisticStep,
    ) -> (Request, oneshot::Receiver<Result<&'static str, StoreError>>) {
        let (tx, rx) = oneshot::channel();
        let req = Pending::new(
            step,
            crate::commits::CommitHub::new().notice(),
            tx,
            Arc::new(AtomicU64::new(0)),
        )
        .prepare()
        .into_request();
        (req, rx)
    }

    fn install_savepoint_counter(c: &mut Connection) -> Arc<AtomicU64> {
        let savepoints = Arc::new(AtomicU64::new(0));
        let counter = savepoints.clone();
        c.authorizer(Some(move |ctx: rusqlite::hooks::AuthContext<'_>| {
            if matches!(ctx.action, rusqlite::hooks::AuthAction::Savepoint { .. }) {
                counter.fetch_add(1, Ordering::Relaxed);
            }
            rusqlite::hooks::Authorization::Allow
        }))
        .unwrap();
        savepoints
    }

    #[test]
    fn optimistic_batch_commits_without_savepoints_and_retries_isolated_rejections() {
        let mut c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE items(name TEXT); CREATE TABLE fts_items(name TEXT);")
            .unwrap();
        let savepoints = install_savepoint_counter(&mut c);
        let (changed, _) = watch::channel(());

        // 1. Conflict-free batch: runs purely optimistically with zero SAVEPOINTs.
        let log = Arc::new(Mutex::new(Vec::new()));
        let (r1, rx1) = make_opt_req(OptimisticStep {
            id: "a",
            optimistic: true,
            fail_kind: None,
            log: log.clone(),
        });
        let (r2, rx2) = make_opt_req(OptimisticStep {
            id: "b",
            optimistic: true,
            fail_kind: None,
            log: log.clone(),
        });
        let (reusable, finish) = commit(&mut c, vec![r1, r2], &|| Ok(()), &changed);
        finish();
        assert!(reusable);
        assert_eq!(rx1.blocking_recv().unwrap().unwrap(), "a");
        assert_eq!(rx2.blocking_recv().unwrap().unwrap(), "b");
        assert_eq!(
            *log.lock().unwrap(),
            vec!["exec:a", "exec:b", "fin:a", "fin:b"]
        );
        assert_eq!(savepoints.load(Ordering::Relaxed), 0);

        // 2. Batch with an isolated rejection: rolls back optimistic attempt, retries with
        //    SAVEPOINT isolation, commits healthy peers exactly once, and rejects only the bad one.
        c.execute_batch("DELETE FROM items; DELETE FROM fts_items;")
            .unwrap();
        savepoints.store(0, Ordering::Relaxed);
        let log = Arc::new(Mutex::new(Vec::new()));
        let (r1, rx1) = make_opt_req(OptimisticStep {
            id: "a",
            optimistic: true,
            fail_kind: None,
            log: log.clone(),
        });
        let (r2, rx2) = make_opt_req(OptimisticStep {
            id: "b",
            optimistic: true,
            fail_kind: Some("isolated"),
            log: log.clone(),
        });
        let (r3, rx3) = make_opt_req(OptimisticStep {
            id: "c",
            optimistic: true,
            fail_kind: None,
            log: log.clone(),
        });
        let (reusable, finish) = commit(&mut c, vec![r1, r2, r3], &|| Ok(()), &changed);
        finish();
        assert!(reusable);
        assert_eq!(rx1.blocking_recv().unwrap().unwrap(), "a");
        assert!(matches!(
            rx2.blocking_recv().unwrap(),
            Err(StoreError::EventConflict)
        ));
        assert_eq!(rx3.blocking_recv().unwrap().unwrap(), "c");
        assert_eq!(
            *log.lock().unwrap(),
            vec![
                "exec:a", "exec:b", "exec:a", "exec:b", "exec:c", "fin:a", "fin:c"
            ]
        );
        assert!(savepoints.load(Ordering::Relaxed) > 0);
        let items: Vec<String> = c
            .prepare("SELECT name FROM items ORDER BY rowid")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(items, vec!["a", "c"]);
        let fts: Vec<String> = c
            .prepare("SELECT name FROM fts_items ORDER BY rowid")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(fts, vec!["a", "c"]);
    }

    #[test]
    fn optimistic_batch_aborts_without_retry_on_fatal_error_and_handles_prepare_reject_and_mixed() {
        let mut c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE items(name TEXT); CREATE TABLE fts_items(name TEXT);")
            .unwrap();
        let savepoints = install_savepoint_counter(&mut c);
        let (changed, _) = watch::channel(());

        // 1. Fatal (non-isolated) error aborts outer transaction immediately without retrying.
        let log = Arc::new(Mutex::new(Vec::new()));
        let (r1, rx1) = make_opt_req(OptimisticStep {
            id: "a",
            optimistic: true,
            fail_kind: None,
            log: log.clone(),
        });
        let (r2, rx2) = make_opt_req(OptimisticStep {
            id: "b",
            optimistic: true,
            fail_kind: Some("fatal"),
            log: log.clone(),
        });
        let (reusable, finish) = commit(&mut c, vec![r1, r2], &|| Ok(()), &changed);
        finish();
        assert!(reusable);
        assert!(rx1.blocking_recv().unwrap().is_err());
        assert!(rx2.blocking_recv().unwrap().is_err());
        assert_eq!(*log.lock().unwrap(), vec!["exec:a", "exec:b"]);
        assert_eq!(savepoints.load(Ordering::Relaxed), 0);
        let count: i64 = c
            .query_row("SELECT count(*) FROM items", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);

        // 2. Pre-rejected prepare() failure does not disable optimistic execution for healthy peers.
        savepoints.store(0, Ordering::Relaxed);
        let log = Arc::new(Mutex::new(Vec::new()));
        let (r1, rx1) = make_opt_req(OptimisticStep {
            id: "bad-prep",
            optimistic: false,
            fail_kind: Some("prepare"),
            log: log.clone(),
        });
        let (r2, rx2) = make_opt_req(OptimisticStep {
            id: "ok",
            optimistic: true,
            fail_kind: None,
            log: log.clone(),
        });
        let (reusable, finish) = commit(&mut c, vec![r1, r2], &|| Ok(()), &changed);
        finish();
        assert!(reusable);
        assert!(rx1.blocking_recv().unwrap().is_err());
        assert_eq!(rx2.blocking_recv().unwrap().unwrap(), "ok");
        assert_eq!(*log.lock().unwrap(), vec!["exec:ok", "fin:ok"]);
        assert_eq!(savepoints.load(Ordering::Relaxed), 0);

        // 3. Mixed batch with a non-optimistic statement goes straight to SAVEPOINT path.
        savepoints.store(0, Ordering::Relaxed);
        let log = Arc::new(Mutex::new(Vec::new()));
        let (r1, rx1) = make_opt_req(OptimisticStep {
            id: "a",
            optimistic: true,
            fail_kind: None,
            log: log.clone(),
        });
        let (r2, rx2) = make_opt_req(OptimisticStep {
            id: "b",
            optimistic: false,
            fail_kind: None,
            log: log.clone(),
        });
        let (reusable, finish) = commit(&mut c, vec![r1, r2], &|| Ok(()), &changed);
        finish();
        assert!(reusable);
        assert_eq!(rx1.blocking_recv().unwrap().unwrap(), "a");
        assert_eq!(rx2.blocking_recv().unwrap().unwrap(), "b");
        assert_eq!(
            *log.lock().unwrap(),
            vec!["exec:a", "exec:b", "fin:a", "fin:b"]
        );
        assert!(savepoints.load(Ordering::Relaxed) > 0);
    }
}
