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

use super::{Deployment, query, store};
use maka_event_log::{
    StoreError,
    migration::Migration,
    root::{FileLease, RootOwner},
};
use maka_host_runtime::HostError;
use rusqlite::{Connection, params};
use std::{path::Path, sync::Arc};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Pending {
    pub deployment: Deployment,
}

/// Pending intent never authorizes startup. The unchanged Active row does.
pub(super) async fn read(
    directory: &Path,
    lease: Arc<FileLease>,
) -> Result<(Deployment, Option<Pending>), HostError> {
    read_with(directory, lease, store::MIGRATIONS).await
}

async fn read_with(
    directory: &Path,
    lease: Arc<FileLease>,
    migrations: &'static [Migration],
) -> Result<(Deployment, Option<Pending>), HostError> {
    lease.validate()?;
    let store::Installation::Installed(active) =
        store::read_for_update_with(directory, &lease, migrations).await?
    else {
        return Err("Host deployment is absent or incomplete".into());
    };
    let pending = query::pending(directory, &active).await?;
    lease.validate()?;
    Ok((active, pending))
}

pub(super) async fn prepare(
    directory: &Path,
    lease: Arc<FileLease>,
    expected: Deployment,
    target: Pending,
    intent_revision: Option<u64>,
) -> Result<(), HostError> {
    prepare_with(
        directory,
        lease,
        expected,
        target,
        intent_revision,
        store::MIGRATIONS,
    )
    .await
}

async fn prepare_with(
    directory: &Path,
    lease: Arc<FileLease>,
    expected: Deployment,
    target: Pending,
    intent_revision: Option<u64>,
    migrations: &'static [Migration],
) -> Result<(), HostError> {
    validate_target(&expected, &target)?;
    let connection = store::open_update_writer(directory, lease, migrations).await?;
    let result = connection.run(move |connection| {
        let transaction = connection.transaction()?;
        // Never strand the old executor on a newer schema without a durable
        // pointer to the executable which can recover it. SQLite migrations
        // use nested savepoints inside this same transaction.
        store::migrate_with(&transaction, migrations)?;
        let (active, pending) = load(&transaction)?;
        if active != expected || pending.as_ref().is_some_and(|pending| pending != &target) {
            return Err(conflict());
        }
        let requested: Option<u64> = transaction.query_row(
            "SELECT (SELECT json_extract(configuration, '$.revision') FROM deployment_update_policy
                     WHERE singleton = 1 AND json_type(configuration, '$.intent') IS NOT NULL)",
            [], |row| row.get(0),
        )?;
        if requested != intent_revision {
            return Err(StoreError::InvalidTransition("another Host update is requested; cancel it first".into()));
        }
        transaction.execute("INSERT INTO deployment_update(singleton, target) VALUES (1, ?) ON CONFLICT(singleton) DO NOTHING", params![serde_json::to_string(&target)?])?;
        transaction.commit().map_err(StoreError::CommitUnknown)?;
        Ok(())
    }).await;
    let closed = connection.close().await;
    result?;
    closed?;
    Ok(())
}

pub(super) async fn commit(
    directory: &Path,
    lease: Arc<FileLease>,
    owner: Arc<RootOwner>,
    expected: Deployment,
    target: Pending,
) -> Result<(), HostError> {
    validate_target(&expected, &target)?;
    if owner.root_id() != expected.root_id || owner.canonical_path() != expected.root_path {
        return Err("update does not own the expected State Root".into());
    }
    // Keep both authorities in the worker through actual database close, including
    // a dropped caller, a failed COMMIT or a queued transaction rollback.
    let connection =
        store::open_deferred_writer(directory, lease, Some(owner), store::MIGRATIONS).await?;
    let result = connection
        .run(move |connection| {
            let transaction = connection.transaction()?;
            // Migrate inside the commit transaction so a conflict never leaves
            // the prior deployment on a newer schema it cannot open.
            store::migrate_with(&transaction, store::MIGRATIONS)?;
            let (active, pending) = load(&transaction)?;
            if active != expected || pending.as_ref() != Some(&target) {
                return Err(conflict());
            }
            transaction.execute(
                "UPDATE deployment SET configuration = ? WHERE singleton = 1",
                params![serde_json::to_string(&target.deployment)?],
            )?;
            transaction.execute("DELETE FROM deployment_update WHERE singleton = 1", [])?;
            transaction.execute("UPDATE deployment_update_policy SET configuration = json_remove(configuration, '$.intent') WHERE singleton = 1 AND json_type(configuration, '$.intent') IS NOT NULL", [])?;
            transaction.commit().map_err(StoreError::CommitUnknown)?;
            Ok(())
        })
        .await;
    let closed = connection.close().await;
    result?;
    closed?;
    Ok(())
}

pub(super) fn validate_target(current: &Deployment, pending: &Pending) -> Result<(), StoreError> {
    let target = &pending.deployment;
    let mut expected = target.clone();
    expected.executable = current.executable.clone();
    expected.sha256 = current.sha256.clone();
    expected.mode = current.mode;
    expected.websocket = current.websocket;
    expected.config_revision = current.config_revision;
    if &expected != current
        || current.config_revision >= 9_007_199_254_740_991
        || target.config_revision != current.config_revision + 1
        || (target.sha256 == current.sha256
            && target.mode == current.mode
            && target.websocket == current.websocket)
        || serde_json::to_vec(pending)?.len() > 65_536
    {
        return Err(conflict());
    }
    Ok(())
}

pub(super) fn load(connection: &Connection) -> Result<(Deployment, Option<Pending>), StoreError> {
    let (active, pending): (String, Option<String>) = connection.query_row(
        "SELECT CASE WHEN length(CAST(configuration AS BLOB)) <= 65536 THEN configuration END, \
         (SELECT CASE WHEN length(CAST(target AS BLOB)) <= 65536 THEN target ELSE '' END FROM deployment_update WHERE singleton = 1) \
         FROM deployment WHERE singleton = 1"
    , [], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let active = serde_json::from_str(&active)?;
    let pending = pending
        .map(|value| serde_json::from_str(&value))
        .transpose()?;
    if let Some(target) = &pending {
        validate_target(&active, target)?;
    }
    Ok((active, pending))
}

fn conflict() -> StoreError {
    StoreError::InvalidTransition("deployment or pending update changed".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deployment::{Mode, package, policy};
    use maka_event_log::root::{self, RootNamespaces};

    #[tokio::test]
    async fn busy_update_keeps_old_scheduler_until_cut_then_new_executor_records_start_failure() {
        let old = &store::MIGRATIONS[..1];
        for mode in [policy::Policy::Manual, policy::Policy::SignedNightly] {
            let temp = tempfile::tempdir().unwrap();
            let namespaces = RootNamespaces {
                ownership: temp.path().join("ownership"),
                control: temp.path().join("control"),
            };
            let root = temp.path().join("root");
            let owner = RootOwner::create(&root, &namespaces).unwrap();
            let directory = temp.path().join("deployment");
            root::private_directory(&directory).unwrap();
            let lease = Arc::new(FileLease::acquire(&directory.join("executor.lock")).unwrap());
            let current = Deployment {
                deployment_id: uuid::Uuid::new_v4(),
                config_revision: 1,
                root_id: owner.root_id().into(),
                root_path: owner.canonical_path().into(),
                executable: package::path(&directory, &"a".repeat(64)),
                sha256: "a".repeat(64),
                mode: Mode::Supervised,
                websocket: "127.0.0.1:0".parse().unwrap(),
                admission: super::super::Admission::Active,
            };
            store::install_with(
                &directory,
                lease.clone(),
                Arc::new(owner),
                current.clone(),
                old,
            )
            .await
            .unwrap();
            let target = Pending {
                deployment: Deployment {
                    config_revision: 2,
                    executable: package::path(&directory, &"b".repeat(64)),
                    sha256: "b".repeat(64),
                    ..current.clone()
                },
            };
            let initial = policy::read(&directory).await.unwrap();
            let waiting = initial
                .change(
                    mode,
                    Some(policy::Intent::Waiting {
                        version: "1.0.0-nightly.1".into(),
                        sha256: target.deployment.sha256.clone(),
                    }),
                )
                .unwrap();
            policy::write(&directory, lease.clone(), &current, &initial, &waiting)
                .await
                .unwrap();
            assert_eq!(
                policy::worker::resolve_dispatch_with(
                    &directory,
                    &current.root_id,
                    &current.executable,
                    old
                )
                .await
                .unwrap(),
                policy::worker::Dispatch::Local {
                    current: current.clone(),
                    pending: None
                },
            );
            let reopened = policy::read(&directory).await.unwrap();
            assert_eq!(reopened, waiting);
            let canceled = reopened.change(mode, None).unwrap();
            policy::write(&directory, lease.clone(), &current, &reopened, &canceled)
                .await
                .unwrap();
            let retry = canceled.change(mode, waiting.intent).unwrap();
            policy::write(&directory, lease.clone(), &current, &canceled, &retry)
                .await
                .unwrap();
            prepare(
                &directory,
                lease.clone(),
                current.clone(),
                target.clone(),
                Some(retry.revision),
            )
            .await
            .unwrap();
            let owner = Arc::new(RootOwner::open(&root, &namespaces).unwrap());
            commit(
                &directory,
                lease.clone(),
                owner,
                current.clone(),
                target.clone(),
            )
            .await
            .unwrap();
            let result = super::super::update::activation_result(
                &directory,
                lease,
                &target.deployment,
                Some(retry.revision),
                Err("Host startup failed".into()),
            )
            .await;
            assert_eq!(result.err().unwrap().to_string(), "Host startup failed");
            assert_eq!(
                policy::worker::resolve_dispatch_with(
                    &directory,
                    &current.root_id,
                    &current.executable,
                    old
                )
                .await
                .unwrap(),
                policy::worker::Dispatch::Handoff {
                    executable: target.deployment.executable,
                    root_id: current.root_id
                },
            );
            let failed = policy::read(&directory).await.unwrap();
            assert_eq!(failed.policy, mode);
            assert_eq!(failed.intent, None);
            assert_eq!(failed.last_error.as_deref(), Some("Host startup failed"));
        }
    }

    #[tokio::test]
    async fn pending_intent_survives_reopen_and_cut_is_atomic_under_the_real_root_owner() {
        let temporary = tempfile::tempdir().unwrap();
        let namespaces = RootNamespaces {
            ownership: temporary.path().join("ownership"),
            control: temporary.path().join("control"),
        };
        let root_path = temporary.path().join("root");
        let owner = RootOwner::create(&root_path, &namespaces).unwrap();
        let directory = temporary.path().join("deployment");
        root::private_directory(&directory).unwrap();
        let lease = Arc::new(FileLease::acquire(&directory.join("executor.lock")).unwrap());
        let current = Deployment {
            deployment_id: uuid::Uuid::new_v4(),
            config_revision: 1,
            root_id: owner.root_id().into(),
            root_path: owner.canonical_path().into(),
            executable: package::path(&directory, &"a".repeat(64)),
            sha256: "a".repeat(64),
            mode: Mode::OnDemand,
            websocket: "127.0.0.1:0".parse().unwrap(),
            admission: super::super::Admission::Active,
        };
        store::install(&directory, lease.clone(), Arc::new(owner), current.clone())
            .await
            .unwrap();
        let mut target = current.clone();
        target.config_revision += 1;
        target.mode = Mode::Supervised;
        let target = Pending { deployment: target };
        let writer = store::open_writer(&directory, lease.clone(), None)
            .await
            .unwrap();
        writer.run(|connection| {
            connection.execute_batch("CREATE TRIGGER reject_prepare BEFORE INSERT ON deployment_update BEGIN SELECT RAISE(ABORT, 'prepare failed'); END;")?;
            Ok(())
        }).await.unwrap();
        writer.close().await.unwrap();
        assert!(
            prepare(
                &directory,
                lease.clone(),
                current.clone(),
                target.clone(),
                None
            )
            .await
            .is_err()
        );
        let writer = store::open_update_writer(&directory, lease.clone(), store::MIGRATIONS)
            .await
            .unwrap();
        writer
            .run(|connection| {
                connection.execute_batch("DROP TRIGGER reject_prepare")?;
                Ok(())
            })
            .await
            .unwrap();
        writer.close().await.unwrap();
        assert_eq!(
            read(&directory, lease.clone()).await.unwrap(),
            (current.clone(), None)
        );
        let manual = policy::read(&directory).await.unwrap();
        assert_eq!(manual.policy, policy::Policy::Manual);
        let automatic = policy::Record {
            policy: policy::Policy::Nightly,
            revision: 1,
            ..manual.clone()
        };
        policy::write(&directory, lease.clone(), &current, &manual, &automatic)
            .await
            .unwrap();
        assert_eq!(policy::read(&directory).await.unwrap(), automatic);
        assert!(
            policy::write(&directory, lease.clone(), &current, &manual, &automatic)
                .await
                .is_err()
        );
        assert!(policy::require_revision(&directory, 0).await.is_err());
        policy::require_revision(&directory, 1).await.unwrap();
        prepare(
            &directory,
            lease.clone(),
            current.clone(),
            target.clone(),
            None,
        )
        .await
        .unwrap();
        let disabled = automatic.change(policy::Policy::Manual, None).unwrap();
        assert!(
            policy::write(&directory, lease.clone(), &current, &automatic, &disabled)
                .await
                .is_err()
        );
        assert_eq!(policy::read(&directory).await.unwrap(), automatic);
        // A configuration-only target has the same executable, but still
        // requires the exact pending receipt and writer-held atomic cut.
        prepare(
            &directory,
            lease.clone(),
            current.clone(),
            target.clone(),
            None,
        )
        .await
        .unwrap();
        // Startup readers still see the sole authorized version while an
        // updater is absent. A different target cannot overwrite its intent.
        let store::Installation::Installed(active) = store::read(&directory).await.unwrap() else {
            panic!("pending intent must not change the startup reader contract");
        };
        assert_eq!(active, current);
        let mut other = target.clone();
        other.deployment.sha256 = "c".repeat(64);
        other.deployment.executable = package::path(&directory, &other.deployment.sha256);
        assert!(
            prepare(&directory, lease.clone(), current.clone(), other, None)
                .await
                .is_err()
        );
        assert_eq!(
            read(&directory, lease.clone()).await.unwrap(),
            (current.clone(), Some(target.clone()))
        );

        let writer = store::open_writer(&directory, lease.clone(), None)
            .await
            .unwrap();
        writer.run(|connection| {
            connection.execute_batch("CREATE TRIGGER reject_cut BEFORE DELETE ON deployment_update BEGIN SELECT RAISE(ABORT, 'cut failed'); END;")?;
            Ok(())
        }).await.unwrap();
        writer.close().await.unwrap();
        let owner = RootOwner::open(&root_path, &namespaces).unwrap();
        assert!(
            commit(
                &directory,
                lease.clone(),
                Arc::new(owner),
                current.clone(),
                target.clone()
            )
            .await
            .is_err()
        );
        assert_eq!(
            read(&directory, lease.clone()).await.unwrap(),
            (current.clone(), Some(target.clone()))
        );
        // Failed cut closed the SQL connection before returning writer authority.
        let owner = RootOwner::open(&root_path, &namespaces).unwrap();
        let writer = store::open_writer(&directory, lease.clone(), None)
            .await
            .unwrap();
        writer
            .run(|connection| {
                connection.execute_batch("DROP TRIGGER reject_cut")?;
                Ok(())
            })
            .await
            .unwrap();
        writer.close().await.unwrap();
        commit(
            &directory,
            lease.clone(),
            Arc::new(owner),
            current,
            target.clone(),
        )
        .await
        .unwrap();
        // Uninstall cancels pending intent atomically, but retains a tombstone.
        // Only explicit reinstallation can grant a fresh deployment identity.
        let target = target.deployment;
        let mut pending = Pending {
            deployment: target.clone(),
        };
        pending.deployment.config_revision += 1;
        pending.deployment.sha256 = "d".repeat(64);
        pending.deployment.executable = package::path(&directory, &pending.deployment.sha256);
        let requested = automatic
            .change(
                policy::Policy::Manual,
                Some(policy::Intent::Requested {
                    update: maka_updater::AvailableUpdate {
                        version: "1.0.0-nightly.1".into(),
                        url: "https://example.org/maka.zip".into(),
                        sha256: Some("a".repeat(64)),
                        size: None,
                        notes: None,
                        highlights: None,
                        highlights_localized: None,
                        release_url: None,
                    },
                    when_idle: true,
                }),
            )
            .unwrap();
        policy::write(&directory, lease.clone(), &target, &automatic, &requested)
            .await
            .unwrap();
        let mut waiting = requested.clone();
        waiting.intent = Some(policy::Intent::Waiting {
            version: "1.0.0-nightly.1".into(),
            sha256: pending.deployment.sha256.clone(),
        });
        policy::write(&directory, lease.clone(), &target, &requested, &waiting)
            .await
            .unwrap();
        let reopened = policy::require_revision(&directory, requested.revision)
            .await
            .unwrap();
        assert_eq!(reopened, waiting);
        assert!(
            prepare(
                &directory,
                lease.clone(),
                target.clone(),
                pending.clone(),
                None
            )
            .await
            .is_err()
        );
        let canceled = reopened.change(policy::Policy::Manual, None).unwrap();
        policy::write(&directory, lease.clone(), &target, &reopened, &canceled)
            .await
            .unwrap();
        assert!(
            policy::require_revision(&directory, requested.revision)
                .await
                .is_err()
        );
        assert_eq!(
            read(&directory, lease.clone()).await.unwrap(),
            (target.clone(), None)
        );
        assert_eq!(policy::read(&directory).await.unwrap(), canceled);
        let reissued = canceled
            .change(policy::Policy::Nightly, requested.intent)
            .unwrap();
        policy::write(&directory, lease.clone(), &target, &canceled, &reissued)
            .await
            .unwrap();
        prepare(
            &directory,
            lease.clone(),
            target.clone(),
            pending.clone(),
            Some(reissued.revision),
        )
        .await
        .unwrap();
        let too_late = reissued.change(policy::Policy::Manual, None).unwrap();
        assert!(
            policy::write(&directory, lease.clone(), &target, &reissued, &too_late)
                .await
                .is_err()
        );
        assert_eq!(
            read(&directory, lease.clone()).await.unwrap(),
            (target.clone(), Some(pending))
        );
        let owner = Arc::new(RootOwner::open(&root_path, &namespaces).unwrap());
        let revoked = store::change(
            &directory,
            lease.clone(),
            owner.clone(),
            target.clone(),
            store::Change::Revoke,
        )
        .await
        .unwrap();
        assert_eq!(revoked.config_revision, 3);
        assert!(revoked.require_active().is_err());
        assert!(policy::read(&directory).await.unwrap().intent.is_none());
        assert_eq!(
            policy::read(&directory).await.unwrap().policy,
            policy::Policy::Manual
        );
        assert!(policy::require_revision(&directory, 1).await.is_err());
        assert_eq!(
            read(&directory, lease.clone()).await.unwrap(),
            (revoked.clone(), None)
        );
        // A stale operator cannot overwrite the tombstone after a lost response.
        assert!(
            store::change(
                &directory,
                lease.clone(),
                owner.clone(),
                target.clone(),
                store::Change::Revoke
            )
            .await
            .is_err()
        );
        let mut reinstalled = target;
        reinstalled.deployment_id = uuid::Uuid::new_v4();
        reinstalled.config_revision = 1;
        let active = store::change(
            &directory,
            lease.clone(),
            owner.clone(),
            revoked,
            store::Change::Reinstall(reinstalled.clone()),
        )
        .await
        .unwrap();
        assert_eq!(
            read(&directory, lease.clone()).await.unwrap(),
            (active, None)
        );
        let writer = store::open_writer(&directory, lease.clone(), None)
            .await
            .unwrap();
        writer
            .run(|connection| {
                connection.execute_batch(
                    "PRAGMA journal_mode=DELETE; UPDATE _sqlx_migrations SET checksum = X'00';",
                )?;
                Ok(())
            })
            .await
            .unwrap();
        writer.close().await.unwrap();
        let path = directory.join("deployment.sqlite");
        let before = std::fs::read(&path).unwrap();
        assert!(store::read(&directory).await.is_err());
        assert!(store::open_writer(&directory, lease, None).await.is_err());
        assert_eq!(
            std::fs::read(path).unwrap(),
            before,
            "unsupported stores must not be rewritten"
        );
        drop(owner);
        drop(RootOwner::open(&root_path, &namespaces).unwrap());
    }

    #[tokio::test]
    async fn update_prepare_migrates_installed_v1_deployment_atomically_and_v1_scheduler_hands_off()
    {
        const V1_MIGRATION: Migration = Migration {
            version: 1,
            description: "deployment",
            sql: include_str!("../../migrations/deployment/0001_deployment.sql"),
            configure: None,
            data: None,
        };
        static V1: &[Migration] = &[V1_MIGRATION];
        static UPGRADED: &[Migration] = &[
            V1_MIGRATION,
            // Intentionally omit PRAGMA user_version = 2; store::migrate_with must update it.
            Migration::sql(
                2,
                "add_note",
                "ALTER TABLE deployment ADD COLUMN note TEXT;",
            ),
        ];

        let temporary = tempfile::tempdir().unwrap();
        let namespaces = RootNamespaces {
            ownership: temporary.path().join("ownership"),
            control: temporary.path().join("control"),
        };
        let root_path = temporary.path().join("root");
        let owner = RootOwner::create(&root_path, &namespaces).unwrap();
        let directory = temporary.path().join("deployment");
        root::private_directory(&directory).unwrap();
        let lease = Arc::new(FileLease::acquire(&directory.join("executor.lock")).unwrap());
        let current = Deployment {
            deployment_id: uuid::Uuid::new_v4(),
            config_revision: 1,
            root_id: owner.root_id().into(),
            root_path: owner.canonical_path().into(),
            executable: package::path(&directory, &"a".repeat(64)),
            sha256: "a".repeat(64),
            mode: Mode::OnDemand,
            websocket: "127.0.0.1:0".parse().unwrap(),
            admission: super::super::Admission::Active,
        };
        store::install_with(
            &directory,
            lease.clone(),
            Arc::new(owner),
            current.clone(),
            V1,
        )
        .await
        .unwrap();

        let mut next = current.clone();
        next.config_revision += 1;
        next.sha256 = "b".repeat(64);
        next.executable = package::path(&directory, &next.sha256);
        let target = Pending { deployment: next };

        // Strict v2 reader rejects unmigrated v1; lease-held update readers accept it.
        assert!(store::read_with(&directory, UPGRADED, false).await.is_err());
        let store::Installation::Installed(before) =
            store::read_for_update_with(&directory, &lease, UPGRADED)
                .await
                .unwrap()
        else {
            panic!("update reader must accept verified v1 deployment");
        };
        assert_eq!(before, current);
        assert_eq!(
            read_with(&directory, lease.clone(), UPGRADED)
                .await
                .unwrap(),
            (current.clone(), None)
        );

        // If prepare fails while writing pending intent, both the v2 schema migration
        // and PRAGMA user_version must roll back so the v1 executor is not stranded.
        let writer = store::open_writer_with(&directory, lease.clone(), None, V1)
            .await
            .unwrap();
        writer
            .run(|connection| {
                connection.execute_batch(
                    "CREATE TRIGGER reject_prepare BEFORE INSERT ON deployment_update BEGIN SELECT RAISE(ABORT, 'prepare failed'); END;",
                )?;
                Ok(())
            })
            .await
            .unwrap();
        writer.close().await.unwrap();
        assert!(
            prepare_with(
                &directory,
                lease.clone(),
                current.clone(),
                target.clone(),
                None,
                UPGRADED,
            )
            .await
            .is_err()
        );
        let store::Installation::Installed(rolled_back) =
            store::read_with(&directory, V1, false).await.unwrap()
        else {
            panic!("failed prepare must leave the original v1 deployment readable");
        };
        assert_eq!(rolled_back, current);

        // Remove the trigger and run the real prepare path on v1 -> v2.
        let writer = store::open_writer_with(&directory, lease.clone(), None, V1)
            .await
            .unwrap();
        writer
            .run(|connection| {
                connection.execute_batch("DROP TRIGGER reject_prepare")?;
                Ok(())
            })
            .await
            .unwrap();
        writer.close().await.unwrap();

        prepare_with(
            &directory,
            lease.clone(),
            current.clone(),
            target.clone(),
            None,
            UPGRADED,
        )
        .await
        .unwrap();

        // After prepare commits, strict v2 store::read and updates::read both see active + pending.
        let store::Installation::Installed(after) =
            store::read_with(&directory, UPGRADED, false).await.unwrap()
        else {
            panic!("strict v2 reader must accept deployment migrated by prepare");
        };
        assert_eq!(after, current);
        assert_eq!(
            read_with(&directory, lease.clone(), UPGRADED)
                .await
                .unwrap(),
            (current.clone(), Some(target.clone()))
        );

        // If v2 returned ActiveTasks, the v1 scheduled auto-updater must still be able
        // to locate the validated v2 pending executable and hand off recovery instead of
        // failing on the newer schema, while v2 takes over strict local reconciliation.
        assert_eq!(
            policy::worker::resolve_dispatch_with(
                &directory,
                &current.root_id,
                &current.executable,
                V1,
            )
            .await
            .unwrap(),
            policy::worker::Dispatch::Handoff {
                executable: target.deployment.executable.clone(),
                root_id: current.root_id.clone(),
            }
        );
        assert_eq!(
            policy::worker::resolve_dispatch_with(
                &directory,
                &current.root_id,
                &target.deployment.executable,
                UPGRADED,
            )
            .await
            .unwrap(),
            policy::worker::Dispatch::Local {
                current: current.clone(),
                pending: Some(Box::new(target.clone())),
            }
        );

        // Handoff tolerates forward-added fields in v2+ pending JSON, but still rejects
        // stores whose known historical prefix checksum was tampered with.
        let writer = store::open_writer_with(&directory, lease.clone(), None, UPGRADED)
            .await
            .unwrap();
        writer
            .run(|connection| {
                connection.execute(
                    "UPDATE deployment_update SET target = json_set(target, '$.futureFlag', json('true')) WHERE singleton = 1",
                    [],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        writer.close().await.unwrap();
        assert_eq!(
            policy::worker::resolve_dispatch_with(
                &directory,
                &current.root_id,
                &current.executable,
                V1,
            )
            .await
            .unwrap(),
            policy::worker::Dispatch::Handoff {
                executable: target.deployment.executable,
                root_id: current.root_id.clone(),
            }
        );

        let writer = store::open_writer_with(&directory, lease, None, UPGRADED)
            .await
            .unwrap();
        writer
            .run(|connection| {
                connection.execute_batch(
                    "UPDATE _sqlx_migrations SET checksum = X'00' WHERE version = 1;",
                )?;
                Ok(())
            })
            .await
            .unwrap();
        writer.close().await.unwrap();
        assert!(
            policy::worker::resolve_dispatch_with(
                &directory,
                &current.root_id,
                &current.executable,
                V1,
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn v2_migration_resets_retired_rust_preview_policy_to_manual() {
        let v1: &'static [Migration] = &store::MIGRATIONS[..1];

        let temporary = tempfile::tempdir().unwrap();
        let namespaces = RootNamespaces {
            ownership: temporary.path().join("ownership"),
            control: temporary.path().join("control"),
        };
        let root_path = temporary.path().join("root");
        let owner = RootOwner::create(&root_path, &namespaces).unwrap();
        let directory = temporary.path().join("deployment");
        root::private_directory(&directory).unwrap();
        let lease = Arc::new(FileLease::acquire(&directory.join("executor.lock")).unwrap());
        let current = Deployment {
            deployment_id: uuid::Uuid::new_v4(),
            config_revision: 1,
            root_id: owner.root_id().into(),
            root_path: owner.canonical_path().into(),
            executable: package::path(&directory, &"a".repeat(64)),
            sha256: "a".repeat(64),
            mode: Mode::OnDemand,
            websocket: "127.0.0.1:0".parse().unwrap(),
            admission: super::super::Admission::Active,
        };
        store::install_with(
            &directory,
            lease.clone(),
            Arc::new(owner),
            current.clone(),
            v1,
        )
        .await
        .unwrap();

        // Seed a persisted v1 row carrying the retired rust_preview policy.
        let writer = store::open_writer_with(&directory, lease.clone(), None, v1)
            .await
            .unwrap();
        writer
            .run(|connection| {
                connection.execute(
                    "INSERT INTO deployment_update_policy(singleton, configuration) VALUES (1, ?)",
                    [r#"{"revision":3,"policy":"rust_preview","nextCheckMs":999999,"lastError":"stale"}"#],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        writer.close().await.unwrap();

        // Read-only compatible inspection sees v1 deployment without mutating schema version.
        assert!(store::read(&directory).await.is_err());
        let store::Installation::Installed(observed) =
            store::read_compatible(&directory).await.unwrap()
        else {
            panic!("expected v1 deployment via read_compatible");
        };
        assert_eq!(observed, current);
        let version_before: i64 = store::read_database(directory.join("deployment.sqlite"), |c| {
            Ok(c.query_row("PRAGMA user_version", [], |row| row.get(0))?)
        })
        .await
        .unwrap();
        assert_eq!(version_before, 1);

        // Real update preparation upgrades v1 -> v2 atomically and resets retired policy.
        let mut next = current.clone();
        next.config_revision = 2;
        next.sha256 = "b".repeat(64);
        next.executable = package::path(&directory, &next.sha256);
        prepare(
            &directory,
            lease.clone(),
            current,
            Pending { deployment: next },
            None,
        )
        .await
        .unwrap();

        let migrated = policy::read(&directory).await.unwrap();
        assert_eq!(
            migrated,
            policy::Record {
                revision: 3,
                policy: policy::Policy::Manual,
                next_check_ms: 0,
                last_error: None,
                intent: None,
            }
        );
    }

    #[tokio::test]
    async fn v1_revoked_reinstall_migrates_atomically_and_rolls_back_on_conflict() {
        let v1: &'static [Migration] = &store::MIGRATIONS[..1];

        let temporary = tempfile::tempdir().unwrap();
        let namespaces = RootNamespaces {
            ownership: temporary.path().join("ownership"),
            control: temporary.path().join("control"),
        };
        let root_path = temporary.path().join("root");
        let owner = Arc::new(RootOwner::create(&root_path, &namespaces).unwrap());
        let directory = temporary.path().join("deployment");
        root::private_directory(&directory).unwrap();
        let lease = Arc::new(FileLease::acquire(&directory.join("executor.lock")).unwrap());
        let revoked = Deployment {
            deployment_id: uuid::Uuid::new_v4(),
            config_revision: 2,
            root_id: owner.root_id().into(),
            root_path: owner.canonical_path().into(),
            executable: package::path(&directory, &"a".repeat(64)),
            sha256: "a".repeat(64),
            mode: Mode::OnDemand,
            websocket: "127.0.0.1:0".parse().unwrap(),
            admission: super::super::Admission::Revoked,
        };
        store::install_with(
            &directory,
            lease.clone(),
            owner.clone(),
            revoked.clone(),
            v1,
        )
        .await
        .unwrap();

        let writer = store::open_writer_with(&directory, lease.clone(), None, v1)
            .await
            .unwrap();
        writer
            .run(|connection| {
                connection.execute(
                    "INSERT INTO deployment_update_policy(singleton, configuration) VALUES (1, ?)",
                    [r#"{"revision":4,"policy":"rust_preview","nextCheckMs":999999,"lastError":"stale"}"#],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        writer.close().await.unwrap();

        // Lease-held install read sees the v1 Revoked tombstone without mutating schema version.
        let store::Installation::Installed(observed) =
            store::read_for_update(&directory, &lease).await.unwrap()
        else {
            panic!("expected v1 revoked deployment");
        };
        assert_eq!(observed, revoked);

        let requested = Deployment {
            deployment_id: uuid::Uuid::new_v4(),
            config_revision: 1,
            root_id: owner.root_id().into(),
            root_path: owner.canonical_path().into(),
            executable: package::path(&directory, &"b".repeat(64)),
            sha256: "b".repeat(64),
            mode: Mode::OnDemand,
            websocket: "127.0.0.1:0".parse().unwrap(),
            admission: super::super::Admission::Active,
        };

        // A stale expected revision rolls back both the change and the v1 -> v2 migration.
        let mut stale_expected = revoked.clone();
        stale_expected.config_revision = 99;
        assert!(
            store::change(
                &directory,
                lease.clone(),
                owner.clone(),
                stale_expected,
                store::Change::Reinstall(requested.clone()),
            )
            .await
            .is_err()
        );
        let version_after_conflict: i64 =
            store::read_database(directory.join("deployment.sqlite"), |c| {
                Ok(c.query_row("PRAGMA user_version", [], |row| row.get(0))?)
            })
            .await
            .unwrap();
        assert_eq!(version_after_conflict, 1);

        // Matching expected revision atomically migrates v1 -> v2 and installs the active deployment.
        let installed = store::change(
            &directory,
            lease.clone(),
            owner,
            revoked,
            store::Change::Reinstall(requested.clone()),
        )
        .await
        .unwrap();
        assert_eq!(installed, requested);
        let store::Installation::Installed(active) = store::read(&directory).await.unwrap() else {
            panic!("expected strict v2 store::read to succeed after reinstall");
        };
        assert_eq!(active, requested);
        assert_eq!(
            policy::read(&directory).await.unwrap(),
            policy::Record {
                revision: 4,
                policy: policy::Policy::Manual,
                next_check_ms: 0,
                last_error: None,
                intent: None,
            }
        );
    }

    #[tokio::test]
    async fn commit_rolls_back_migration_on_conflict() {
        let v1: &'static [Migration] = &store::MIGRATIONS[..1];

        let temporary = tempfile::tempdir().unwrap();
        let namespaces = RootNamespaces {
            ownership: temporary.path().join("ownership"),
            control: temporary.path().join("control"),
        };
        let root_path = temporary.path().join("root");
        let owner = Arc::new(RootOwner::create(&root_path, &namespaces).unwrap());
        let directory = temporary.path().join("deployment");
        root::private_directory(&directory).unwrap();
        let lease = Arc::new(FileLease::acquire(&directory.join("executor.lock")).unwrap());
        let current = Deployment {
            deployment_id: uuid::Uuid::new_v4(),
            config_revision: 1,
            root_id: owner.root_id().into(),
            root_path: owner.canonical_path().into(),
            executable: package::path(&directory, &"a".repeat(64)),
            sha256: "a".repeat(64),
            mode: Mode::OnDemand,
            websocket: "127.0.0.1:0".parse().unwrap(),
            admission: super::super::Admission::Active,
        };
        store::install_with(
            &directory,
            lease.clone(),
            owner.clone(),
            current.clone(),
            v1,
        )
        .await
        .unwrap();

        let mut target = current.clone();
        target.config_revision = 2;
        target.sha256 = "b".repeat(64);
        target.executable = package::path(&directory, &target.sha256);

        // No pending row exists in deployment_update, so commit conflicts and must
        // roll back the v1 -> v2 schema migration atomically.
        assert!(
            commit(
                &directory,
                lease,
                owner,
                current,
                Pending { deployment: target },
            )
            .await
            .is_err()
        );
        let version: i64 = store::read_database(directory.join("deployment.sqlite"), |c| {
            Ok(c.query_row("PRAGMA user_version", [], |row| row.get(0))?)
        })
        .await
        .unwrap();
        assert_eq!(version, 1);
    }

    #[tokio::test]
    async fn v2_deployment_with_project_directory_roots_and_roots_only_pending_reads_and_migrates_to_v3()
     {
        let v2: &'static [Migration] = &store::MIGRATIONS[..2];

        let temporary = tempfile::tempdir().unwrap();
        let namespaces = RootNamespaces {
            ownership: temporary.path().join("ownership"),
            control: temporary.path().join("control"),
        };
        let root_path = temporary.path().join("root");
        let owner = RootOwner::create(&root_path, &namespaces).unwrap();
        let directory = temporary.path().join("deployment");
        root::private_directory(&directory).unwrap();
        let lease = Arc::new(FileLease::acquire(&directory.join("executor.lock")).unwrap());
        let current = Deployment {
            deployment_id: uuid::Uuid::new_v4(),
            config_revision: 1,
            root_id: owner.root_id().into(),
            root_path: owner.canonical_path().into(),
            executable: package::path(&directory, &"a".repeat(64)),
            sha256: "a".repeat(64),
            mode: Mode::OnDemand,
            websocket: "127.0.0.1:0".parse().unwrap(),
            admission: super::super::Admission::Active,
        };
        store::install_with(
            &directory,
            lease.clone(),
            Arc::new(owner),
            current.clone(),
            v2,
        )
        .await
        .unwrap();

        let mut pending_deployment = serde_json::to_value(&current).unwrap();
        pending_deployment["configRevision"] = serde_json::json!(2);
        pending_deployment["projectDirectoryRoots"] = serde_json::json!(["/tmp", "/var"]);
        let pending_json = serde_json::json!({
            "deployment": pending_deployment,
            "roots": ["/tmp", "/var"],
        })
        .to_string();

        let writer = store::open_writer_with(&directory, lease.clone(), None, v2)
            .await
            .unwrap();
        writer
            .run(move |connection| {
                connection.execute(
                    r#"UPDATE deployment SET configuration = json_set(configuration, '$.projectDirectoryRoots', json('["/tmp"]')) WHERE singleton = 1"#,
                    [],
                )?;
                connection.execute(
                    "INSERT INTO deployment_update(singleton, target) VALUES (1, ?)",
                    [pending_json],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        writer.close().await.unwrap();

        // Pre-migration compatible reads accept v2 JSON without mutating schema version,
        // and filter out retired roots-only pending updates.
        assert!(store::read(&directory).await.is_err());
        let store::Installation::Installed(observed) =
            store::read_compatible(&directory).await.unwrap()
        else {
            panic!("expected v2 deployment via read_compatible");
        };
        assert_eq!(observed, current);
        assert_eq!(
            super::super::query::pending(&directory, &current)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            read(&directory, lease.clone()).await.unwrap(),
            (current.clone(), None)
        );
        let version_before: i64 = store::read_database(directory.join("deployment.sqlite"), |c| {
            Ok(c.query_row("PRAGMA user_version", [], |row| row.get(0))?)
        })
        .await
        .unwrap();
        assert_eq!(version_before, 2);

        // Opening a migrating writer upgrades v2 -> v3, strips projectDirectoryRoots,
        // and drops retired roots-only pending rows.
        let writer = store::open_writer(&directory, lease.clone(), None)
            .await
            .unwrap();
        writer
            .run(|connection| {
                let pending_count: i64 =
                    connection
                        .query_row("SELECT COUNT(*) FROM deployment_update", [], |r| r.get(0))?;
                assert_eq!(pending_count, 0);
                let raw: String = connection.query_row(
                    "SELECT configuration FROM deployment WHERE singleton = 1",
                    [],
                    |r| r.get(0),
                )?;
                let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
                assert!(parsed.get("projectDirectoryRoots").is_none());
                Ok(())
            })
            .await
            .unwrap();
        writer.close().await.unwrap();

        let store::Installation::Installed(migrated) = store::read(&directory).await.unwrap()
        else {
            panic!("expected strict v3 store::read to succeed after migration");
        };
        assert_eq!(migrated, current);
        assert_eq!(read(&directory, lease).await.unwrap(), (current, None));
    }
}
