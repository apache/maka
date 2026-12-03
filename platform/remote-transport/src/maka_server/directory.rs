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

use super::{mirror, wire::*};
use crate::Result;
use maka_event_log::migration::{Migration, run};
use maka_remote_pairing::RelayEndpoint;
use rusqlite::{
    Connection, OptionalExtension, Row, Transaction, TransactionBehavior::Immediate, params,
    types::Type,
};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use std::{
    fmt,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};
use uuid::Uuid;

const ONLINE_FOR_MS: u64 = 90_000;
const MIGRATIONS: &[Migration] = &[
    Migration::sql(
        1,
        "create server directory",
        include_str!("../../migrations/0001_directory.sql"),
    ),
    Migration::sql(
        2,
        "create shared configuration",
        include_str!("../../migrations/0002_shared_config.sql"),
    ),
    Migration::sql(
        3,
        "create mirror storage policy",
        include_str!("../../migrations/0003_mirror_storage_policy.sql"),
    ),
    Migration::sql(
        4,
        "link companion devices to host root",
        include_str!("../../migrations/0004_companion_device_host_root.sql"),
    ),
    Migration::sql(
        5,
        "track published host liveness separately from last heartbeat",
        include_str!("../../migrations/0005_host_liveness.sql"),
    ),
];

pub(super) mod config;
pub(super) mod storage;
pub(super) mod web;

type TransactionWork = Box<dyn FnOnce(&mut Connection) + Send>;

#[derive(Clone)]
pub(super) struct Store {
    jobs: mpsc::Sender<TransactionWork>,
    pub(super) mirror: mirror::Store,
    db_path: std::sync::Arc<std::path::PathBuf>,
}

#[derive(Debug)]
pub(super) enum Error {
    Unauthorized,
    WebTicket,
    Forbidden,
    NotFound,
    TooLarge(&'static str),
    Conflict(&'static str),
    ConfigConflict { actual: u64 },
    Invalid(&'static str),
    Unavailable(&'static str),
    Internal(Box<dyn std::error::Error + Send + Sync>),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WebTicket => f.write_str("invalid, expired or consumed Web ticket"),
            Self::Unauthorized => f.write_str("invalid or expired Bearer token"),
            Self::Forbidden => f.write_str("credential does not grant this operation"),
            Self::ConfigConflict { .. } => f.write_str("shared configuration revision conflict"),
            Self::NotFound => f.write_str("mirror session not found"),
            Self::TooLarge(reason)
            | Self::Conflict(reason)
            | Self::Invalid(reason)
            | Self::Unavailable(reason) => f.write_str(reason),
            Self::Internal(_) => f.write_str("Maka Server operation failed"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Internal(error) => Some(error.as_ref()),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Internal(error.into())
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Internal(error.into())
    }
}

pub(super) type DbResult<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct TokenHash([u8; 32]);

impl TokenHash {
    pub(super) fn new(token: &str) -> Self {
        Self(Sha256::digest(token.as_bytes()).into())
    }

    fn bytes(&self) -> &[u8] {
        &self.0
    }
}

enum Principal {
    Admin,
    Host,
    Device(ServerDeviceRole),
}

fn random_token(prefix: &str) -> String {
    format!(
        "maka_{prefix}_{}{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    )
}

pub(super) fn now_ms() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

impl Store {
    pub(super) async fn open(
        state_dir: &Path,
        admin_token: Option<String>,
    ) -> Result<(Self, JoinHandle<Result<()>>, Option<String>)> {
        let (mirror, mirror_worker, directory_closed) = mirror::Store::open(state_dir).await?;
        let directory = state_dir.to_owned();
        let db_path = std::sync::Arc::new(state_dir.join("server.sqlite"));
        let (jobs, mut work) = mpsc::channel::<TransactionWork>(1);
        let (ready, started) = oneshot::channel();
        let worker = tokio::task::spawn_blocking(move || {
            let mut db = Connection::open(directory.join("server.sqlite"))?;
            db.pragma_update(None, "journal_mode", "WAL")?;
            let tx = db.transaction_with_behavior(Immediate)?;
            run(&tx, MIGRATIONS)?;
            let initialized = tx.query_row("SELECT EXISTS(SELECT 1 FROM meta)", [], |row| {
                row.get::<_, bool>(0)
            })?;
            let (token, generated) = match (admin_token, initialized) {
                (Some(token), _) => (Some(token), false),
                (None, false) => (Some(random_token("admin")), true),
                (None, true) => (None, false),
            };
            if let Some(token) = &token {
                tx.execute(
                    "INSERT INTO meta (singleton, admin_token_hash) VALUES (1, ?1)
                     ON CONFLICT (singleton) DO UPDATE SET admin_token_hash = excluded.admin_token_hash",
                    [TokenHash::new(token).bytes()],
                )?;
            }
            tx.commit()?;
            if ready.send(token.filter(|_| generated)).is_ok() {
                while let Some(job) = work.blocking_recv() {
                    job(&mut db);
                }
            }
            db.close().map_err(|(_, error)| error)?;
            Ok(())
        });
        let worker = tokio::spawn(async move {
            let directory = worker.await;
            drop(directory_closed);
            let mirror = mirror_worker.await?;
            directory?.and(mirror)
        });
        let token = match started.await {
            Ok(token) => token,
            Err(error) => {
                drop((jobs, mirror));
                worker.await??;
                return Err(error.into());
            }
        };
        Ok((
            Self {
                jobs,
                mirror,
                db_path,
            },
            worker,
            token,
        ))
    }

    pub(super) fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub(super) async fn transaction<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Transaction<'_>, u64) -> DbResult<T> + Send + 'static,
    ) -> DbResult<T> {
        let (reply, received) = oneshot::channel();
        self.jobs
            .send(Box::new(move |db| {
                let result = (|| {
                    let tx = db.transaction()?;
                    let now = now_ms().map_err(Error::Internal)?;
                    let output = work(&tx, now)?;
                    tx.commit()?;
                    Ok(output)
                })();
                let _ = reply.send(result);
            }))
            .await
            .map_err(|_| Error::Internal("directory worker stopped".into()))?;
        received
            .await
            .map_err(|error| Error::Internal(error.into()))?
    }
}

pub(super) fn revision(db: &Connection) -> rusqlite::Result<u64> {
    db.query_row("SELECT directory_revision FROM meta", [], |row| row.get(0))
}

fn advance(db: &Connection) -> rusqlite::Result<u64> {
    db.query_row(
        "UPDATE meta SET directory_revision = directory_revision + 1 RETURNING directory_revision",
        [],
        |row| row.get(0),
    )
}

fn authenticate(db: &Connection, token: TokenHash) -> DbResult<Principal> {
    let admin: Vec<u8> = db.query_row("SELECT admin_token_hash FROM meta", [], |row| row.get(0))?;
    if bool::from(admin.ct_eq(token.bytes())) {
        return Ok(Principal::Admin);
    }
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM hosts WHERE token_hash = ?1 AND revoked_at_ms IS NULL)",
        [token.bytes()],
        |row| row.get::<_, bool>(0),
    )? {
        return Ok(Principal::Host);
    }
    db.query_row(
        "SELECT role FROM devices WHERE token_hash = ?1 AND revoked_at_ms IS NULL",
        [token.bytes()],
        |row| device_role(row, 0).map(Principal::Device),
    )
    .optional()?
    .ok_or(Error::Unauthorized)
}

pub(super) fn host_root(db: &Connection, token: TokenHash) -> DbResult<RegisteredRootId> {
    db.query_row(
        "SELECT root_id FROM hosts WHERE token_hash = ?1 AND revoked_at_ms IS NULL",
        [token.bytes()],
        |row| root_id(row, 0),
    )
    .optional()?
    .ok_or(Error::Unauthorized)
}

pub(super) fn require_host(db: &Connection, token: TokenHash) -> DbResult<()> {
    host_root(db, token).map(|_| ())
}

pub(super) fn offline(db: &Connection, token: TokenHash) -> DbResult<()> {
    let was_online: Option<bool> = db
        .query_row(
            "SELECT liveness_online != 0 FROM hosts WHERE token_hash = ?1 AND revoked_at_ms IS NULL",
            [token.bytes()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(was_online) = was_online else {
        return Err(Error::Unauthorized);
    };
    if was_online {
        advance(db)?;
        db.execute(
            "UPDATE hosts SET liveness_online = 0 WHERE token_hash = ?1",
            [token.bytes()],
        )?;
    }
    Ok(())
}

pub(super) struct MirrorHost {
    pub(super) root_id: RegisteredRootId,
    pub(super) display_name: String,
    pub(super) online: bool,
}

pub(super) fn mirror_hosts(
    db: &Connection,
    token: TokenHash,
    now: u64,
) -> DbResult<Vec<MirrorHost>> {
    authenticate(db, token)?;
    Ok(db
        .prepare_cached(
            "SELECT root_id,display_name,
                    CASE WHEN revoked_at_ms IS NULL THEN liveness_online != 0 ELSE 0 END,
                    CASE WHEN revoked_at_ms IS NULL THEN last_heartbeat_at_ms END
             FROM hosts ORDER BY root_id",
        )?
        .query_map([], |row| {
            Ok(MirrorHost {
                root_id: root_id(row, 0)?,
                display_name: row.get(1)?,
                online: is_online(row.get(2)?, row.get(3)?, now),
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub(super) fn mirror_host_online(
    db: &Connection,
    token: TokenHash,
    root: &RegisteredRootId,
    now: u64,
) -> DbResult<bool> {
    authenticate(db, token)?;
    db.query_row(
        "SELECT CASE WHEN revoked_at_ms IS NULL THEN liveness_online != 0 ELSE 0 END,
                CASE WHEN revoked_at_ms IS NULL THEN last_heartbeat_at_ms END
         FROM hosts WHERE root_id=?1",
        [root.as_str()],
        |row| Ok(is_online(row.get(0)?, row.get(1)?, now)),
    )
    .optional()?
    .ok_or(Error::NotFound)
}

fn is_online(liveness_online: bool, last_heartbeat_at_ms: Option<u64>, now: u64) -> bool {
    liveness_online
        && last_heartbeat_at_ms.is_some_and(|last| now.saturating_sub(last) < ONLINE_FOR_MS)
}

pub(super) fn invite(
    db: &Connection,
    admin: Option<TokenHash>,
    request: InviteRequest,
    now: u64,
) -> DbResult<(String, u64)> {
    if let Some(admin) = admin
        && !matches!(authenticate(db, admin)?, Principal::Admin)
    {
        return Err(Error::Forbidden);
    }
    let expires = request
        .ttl_secs
        .checked_mul(1000)
        .and_then(|ttl| now.checked_add(ttl))
        .filter(|&expiry| expiry > now && expiry <= i64::MAX as u64)
        .ok_or(Error::Invalid("invalid invite lifetime"))?;
    if request.max_uses == 0 {
        return Err(Error::Invalid("invite maxUses must be positive"));
    }
    // InviteRole::Host with control=true authorizes only the optional companion
    // Desktop device in HostJoinRequest.device; the Host itself always remains PeerGrant::Root.
    let token = random_token("join");
    db.execute(
        "INSERT INTO join_tokens
         (token_hash, role, label, expires_at_ms, max_uses, created_at_ms, control)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            TokenHash::new(&token).bytes(),
            request.role.as_str(),
            request.label,
            expires,
            request.max_uses,
            now,
            request.control
        ],
    )?;
    Ok((token, expires))
}

fn consume_invite(
    db: &Connection,
    token: TokenHash,
    role: InviteRole,
    now: u64,
) -> DbResult<ServerDeviceRole> {
    let control: bool = db
        .query_row(
            "UPDATE join_tokens SET used_count = used_count + 1
         WHERE token_hash = ?1 AND (role = ?2 OR role = 'any')
         AND expires_at_ms > ?3 AND used_count < max_uses RETURNING control",
            params![token.bytes(), role.as_str(), now],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(Error::Unauthorized)?;
    Ok(if control {
        ServerDeviceRole::Control
    } else {
        ServerDeviceRole::Device
    })
}

pub(super) struct HostJoinParams<'a> {
    pub(super) request: HostJoinRequest,
    pub(super) invite: TokenHash,
    pub(super) member: TokenHash,
    pub(super) companion: Option<(DeviceJoinRequest, TokenHash)>,
    pub(super) relays: &'a [RelayEndpoint],
    pub(super) now: u64,
    pub(super) allow_rejoin_revoked: bool,
}

pub(super) fn join_host(db: &Connection, params: HostJoinParams<'_>) -> DbResult<()> {
    let HostJoinParams {
        request,
        invite,
        member,
        companion,
        relays,
        now,
        allow_rejoin_revoked,
    } = params;
    let root = request.root_id.as_str();
    let peer = request.peer_id.as_str();
    if let Some((dev, _)) = &companion
        && dev.peer_id.as_str() == peer
    {
        return Err(Error::Conflict(
            "companion device must use a distinct identity from the Host",
        ));
    }
    let existing = db
        .query_row(
            "SELECT root_id, peer_id, token_hash, revoked_at_ms IS NOT NULL FROM hosts WHERE root_id = ?1 OR peer_id = ?2",
            params![root, peer],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                    row.get::<_, bool>(3)?,
                ))
            },
        )
        .optional()?;
    let mut host_idempotent = false;
    if let Some((registered_root, registered_peer, token, revoked)) = existing {
        if registered_root != root || registered_peer != peer {
            return Err(Error::Conflict("Host identity is already registered"));
        }
        if revoked && !allow_rejoin_revoked {
            return Err(Error::Forbidden);
        }
        if !revoked && bool::from(token.ct_eq(member.bytes())) {
            host_idempotent = true;
        }
    }
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM devices WHERE peer_id = ?1)",
        [peer],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(Error::Conflict(
            "peer identity is already registered as a device",
        ));
    }

    let mut companion_idempotent = companion.is_none();
    if let Some((dev, dev_member)) = &companion {
        let dev_peer = dev.peer_id.as_str();
        if db.query_row(
            "SELECT EXISTS(SELECT 1 FROM hosts WHERE peer_id = ?1)",
            [dev_peer],
            |row| row.get::<_, bool>(0),
        )? {
            return Err(Error::Conflict(
                "companion device identity is already registered as a Host",
            ));
        }
        let existing_dev = db
            .query_row(
                "SELECT token_hash, revoked_at_ms IS NOT NULL, host_root_id FROM devices WHERE peer_id = ?1",
                [dev_peer],
                |row| {
                    Ok((
                        row.get::<_, Vec<u8>>(0)?,
                        row.get::<_, bool>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()?;
        if let Some((dev_token, dev_revoked, linked_root)) = existing_dev {
            if dev_revoked && !allow_rejoin_revoked {
                return Err(Error::Forbidden);
            }
            if let Some(other_root) = linked_root.as_deref()
                && other_root != root
            {
                return Err(Error::Conflict(
                    "companion device is already linked to another Host",
                ));
            }
            if !dev_revoked
                && linked_root.as_deref() == Some(root)
                && bool::from(dev_token.ct_eq(dev_member.bytes()))
            {
                companion_idempotent = true;
            }
        }
    }

    if host_idempotent && companion_idempotent {
        return Ok(());
    }

    let device_role = consume_invite(db, invite, InviteRole::Host, now)?;
    let revision = advance(db)?;
    db.execute(
        "INSERT INTO hosts (root_id, peer_id, token_hash, display_name, relay_urls_json, capabilities_json, joined_at_ms, revision)
         VALUES (?1, ?2, ?3, ?4, ?5, '[]', ?6, ?7)
         ON CONFLICT (root_id) DO UPDATE SET token_hash = excluded.token_hash,
         display_name = excluded.display_name, relay_urls_json = excluded.relay_urls_json,
         capabilities_json = '[]', last_heartbeat_at_ms = NULL, liveness_online = 0, revoked_at_ms = NULL,
         revision = excluded.revision",
        params![root, peer, member.bytes(), request.display_name, serde_json::to_string(relays)?, now, revision],
    )?;
    if let Some((dev, dev_member)) = companion {
        db.execute(
            "INSERT INTO devices (peer_id, display_name, role, token_hash, joined_at_ms, revision, host_root_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (peer_id) DO UPDATE SET display_name = excluded.display_name,
             role = excluded.role, token_hash = excluded.token_hash, revoked_at_ms = NULL,
             revision = excluded.revision, host_root_id = excluded.host_root_id",
            params![
                dev.peer_id.as_str(),
                dev.display_name,
                match device_role {
                    ServerDeviceRole::Device => "device",
                    ServerDeviceRole::Control => "control",
                },
                dev_member.bytes(),
                now,
                revision,
                root,
            ],
        )?;
    }
    storage::cancel_pending_delete_root(db, root)?;
    Ok(())
}

pub(super) fn heartbeat(
    db: &Connection,
    token: TokenHash,
    request: HeartbeatRequest,
    now: u64,
    relay_urls: Vec<RelayEndpoint>,
    relay_auth_token: Option<String>,
) -> DbResult<Heartbeat> {
    let routes = serde_json::to_string(&request.relay_urls)?;
    let caps = serde_json::to_string(&request.capabilities)?;
    let (routes_or_caps_changed, prev_heartbeat, was_liveness_online): (bool, Option<u64>, bool) =
        db.query_row(
            "SELECT relay_urls_json != ?2 OR capabilities_json != ?3, last_heartbeat_at_ms, liveness_online != 0
             FROM hosts WHERE token_hash = ?1 AND revoked_at_ms IS NULL",
            params![token.bytes(), routes, caps],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?
        .ok_or(Error::Unauthorized)?;
    let self_changed =
        routes_or_caps_changed || !is_online(was_liveness_online, prev_heartbeat, now);
    // Flip timed-out peers' published liveness flag once without erasing their last_heartbeat_at_ms
    // so steady-state heartbeats notify observers of the offline transition exactly once while
    // preserving Fleet's historical "Last seen" timestamp.
    let expired_others = if let Some(cutoff) = now.checked_sub(ONLINE_FOR_MS) {
        db.execute(
            "UPDATE hosts
             SET liveness_online = 0
             WHERE revoked_at_ms IS NULL
               AND liveness_online != 0
               AND last_heartbeat_at_ms IS NOT NULL
               AND last_heartbeat_at_ms <= ?1
               AND token_hash <> ?2",
            params![cutoff, token.bytes()],
        )? > 0
    } else {
        false
    };
    let previous_revision = revision(db)?;
    let directory_revision = if self_changed {
        let next = advance(db)?;
        db.execute(
            "UPDATE hosts SET last_heartbeat_at_ms = ?2, liveness_online = 1, relay_urls_json = ?3, capabilities_json = ?4, revision = ?5 WHERE token_hash = ?1",
            params![token.bytes(), now, routes, caps, next],
        )?;
        next
    } else if expired_others {
        let next = advance(db)?;
        db.execute(
            "UPDATE hosts SET last_heartbeat_at_ms = ?2, liveness_online = 1 WHERE token_hash = ?1",
            params![token.bytes(), now],
        )?;
        next
    } else {
        db.execute(
            "UPDATE hosts SET last_heartbeat_at_ms = ?2, liveness_online = 1 WHERE token_hash = ?1",
            params![token.bytes(), now],
        )?;
        previous_revision
    };
    // A cursor from a different database generation requests a complete snapshot.
    let cursor = request
        .since_revision
        .filter(|&since| since <= previous_revision);
    let (update_kind, since) = match cursor {
        Some(since) => (DirectoryUpdateKind::Delta, since),
        None => (DirectoryUpdateKind::Snapshot, 0),
    };
    let (authorized_devices, revoked_peers) = devices(db, since)?;
    let authorized_hosts = db.prepare_cached(
        "SELECT peer_id FROM hosts WHERE revision > ?1 AND revoked_at_ms IS NULL AND token_hash <> ?2 ORDER BY revision",
    )?.query_map(params![since, token.bytes()], |row| peer_id(row, 0))?
        .collect::<rusqlite::Result<_>>()?;
    let revoked_hosts = revoked_hosts(db, since)?;
    Ok(Heartbeat {
        web_gateway: false,
        update_kind,
        directory_revision,
        authorized_devices,
        authorized_hosts,
        revoked_peers,
        revoked_hosts,
        relay_urls,
        relay_auth_token,
    })
}

pub(super) fn join_device(
    db: &Connection,
    request: DeviceJoinRequest,
    invite: TokenHash,
    member: TokenHash,
    now: u64,
) -> DbResult<()> {
    let peer = request.peer_id.as_str();
    let existing = db
        .query_row(
            "SELECT token_hash, revoked_at_ms IS NOT NULL FROM devices WHERE peer_id = ?1",
            [peer],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, bool>(1)?)),
        )
        .optional()?;
    if let Some((token, revoked)) = existing {
        if revoked {
            return Err(Error::Forbidden);
        }
        if bool::from(token.ct_eq(member.bytes())) {
            return Ok(());
        }
    }
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM hosts WHERE peer_id = ?1)",
        [peer],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(Error::Conflict(
            "peer identity is already registered as a Host",
        ));
    }
    let role = consume_invite(db, invite, InviteRole::Device, now)?;
    let revision = advance(db)?;
    db.execute(
        "INSERT INTO devices (peer_id, display_name, role, token_hash, joined_at_ms, revision, host_root_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)
         ON CONFLICT (peer_id) DO UPDATE SET display_name = excluded.display_name,
         role = excluded.role, token_hash = excluded.token_hash, revision = excluded.revision,
         host_root_id = NULL",
        params![
            peer,
            request.display_name,
            match role {
                ServerDeviceRole::Device => "device",
                ServerDeviceRole::Control => "control",
            },
            member.bytes(),
            now,
            revision
        ],
    )?;
    Ok(())
}

fn require_control(db: &Connection, token: TokenHash) -> DbResult<()> {
    if !matches!(
        authenticate(db, token)?,
        Principal::Admin | Principal::Device(ServerDeviceRole::Control)
    ) {
        return Err(Error::Forbidden);
    }
    Ok(())
}

pub(super) fn revoke_host(
    db: &Connection,
    token: TokenHash,
    request: RevokeHostRequest,
    now: u64,
) -> DbResult<Revoked> {
    require_control(db, token)?;
    let root = request.root_id.as_str();
    let host_changed = db.execute(
        "UPDATE hosts SET revoked_at_ms = ?2, last_heartbeat_at_ms = NULL, liveness_online = 0
         WHERE root_id = ?1 AND revoked_at_ms IS NULL",
        params![root, now],
    )? != 0;
    // Cascade-revoke any companion Desktop client linked to this Host so revoking a lost
    // computer cuts off both its Host grant and its companion client in one transaction.
    let companion_changed = db.execute(
        "UPDATE devices SET revoked_at_ms = ?2
         WHERE host_root_id = ?1 AND revoked_at_ms IS NULL",
        params![root, now],
    )? != 0;
    let changed = host_changed || companion_changed;
    let directory_revision = if changed {
        let revision = advance(db)?;
        if host_changed {
            db.execute(
                "UPDATE hosts SET revision = ?2 WHERE root_id = ?1",
                params![root, revision],
            )?;
        }
        if companion_changed {
            db.execute(
                "UPDATE devices SET revision = ?2 WHERE host_root_id = ?1 AND revoked_at_ms = ?3",
                params![root, revision, now],
            )?;
        }
        revision
    } else {
        revision(db)?
    };
    Ok(Revoked {
        directory_revision,
        revoked: changed,
    })
}

pub(super) fn revoke_device(
    db: &Connection,
    token: TokenHash,
    request: RevokeDeviceRequest,
    now: u64,
) -> DbResult<Revoked> {
    require_control(db, token)?;
    let peer = request.peer_id.as_str();
    let changed = db.execute(
        "UPDATE devices SET revoked_at_ms = ?2 WHERE peer_id = ?1 AND revoked_at_ms IS NULL",
        params![peer, now],
    )? != 0;
    let directory_revision = if changed {
        let revision = advance(db)?;
        db.execute(
            "UPDATE devices SET revision = ?2 WHERE peer_id = ?1",
            params![peer, revision],
        )?;
        revision
    } else {
        revision(db)?
    };
    Ok(Revoked {
        directory_revision,
        revoked: changed,
    })
}

pub(super) fn snapshot(
    db: &Connection,
    token: Option<TokenHash>,
    now: u64,
    relay_auth_token: Option<String>,
) -> DbResult<ServerDirectorySnapshot> {
    if let Some(token) = token {
        authenticate(db, token)?;
    }
    let hosts = db.prepare_cached(
        "SELECT root_id, peer_id, display_name, relay_urls_json, capabilities_json, last_heartbeat_at_ms, joined_at_ms, revision, liveness_online != 0
         FROM hosts WHERE revoked_at_ms IS NULL ORDER BY root_id",
    )?.query_map([], |row| {
        let last_heartbeat_at_ms = row.get(5)?;
        let liveness_online: bool = row.get(8)?;
        Ok(ServerHostEntry {
            root_id: root_id(row, 0)?,
            peer_id: peer_id(row, 1)?,
            display_name: row.get(2)?,
            relay_urls: json_column(row, 3)?,
            capabilities: json_column(row, 4)?,
            last_heartbeat_at_ms,
            joined_at_ms: row.get(6)?,
            revoked_at_ms: None,
            revision: row.get(7)?,
            online: is_online(liveness_online, last_heartbeat_at_ms, now),
        })
    })?.collect::<rusqlite::Result<_>>()?;
    let (devices, revoked_peers) = devices(db, 0)?;
    Ok(ServerDirectorySnapshot {
        directory_revision: revision(db)?,
        hosts,
        devices,
        revoked_peers,
        revoked_hosts: revoked_hosts(db, 0)?,
        relay_auth_token,
    })
}

fn devices(
    db: &Connection,
    since: u64,
) -> rusqlite::Result<(Vec<ServerDeviceEntry>, Vec<RevokedPeer>)> {
    let mut query = db.prepare_cached(
        "SELECT peer_id, display_name, role, joined_at_ms, revision, revoked_at_ms IS NOT NULL, host_root_id
         FROM devices WHERE revision > ?1 ORDER BY revision",
    )?;
    let mut rows = query.query([since])?;
    let mut authorized = Vec::new();
    let mut revoked = Vec::new();
    while let Some(row) = rows.next()? {
        let peer_id = peer_id(row, 0)?;
        if row.get::<_, bool>(5)? {
            revoked.push(peer_id);
        } else {
            let host_root_id = row
                .get::<_, Option<String>>(6)?
                .map(|value| {
                    value.try_into().map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            6,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })
                })
                .transpose()?;
            authorized.push(ServerDeviceEntry {
                peer_id,
                display_name: row.get(1)?,
                role: device_role(row, 2)?,
                joined_at_ms: row.get(3)?,
                revoked_at_ms: None,
                revision: row.get(4)?,
                host_root_id,
            });
        }
    }
    Ok((authorized, revoked))
}

fn revoked_hosts(db: &Connection, since: u64) -> rusqlite::Result<Vec<RevokedHost>> {
    db.prepare_cached(
        "SELECT root_id, peer_id, revoked_at_ms, revision FROM hosts
         WHERE revision > ?1 AND revoked_at_ms IS NOT NULL ORDER BY revision",
    )?
    .query_map([since], |row| {
        Ok(RevokedHost {
            root_id: root_id(row, 0)?,
            peer_id: peer_id(row, 1)?,
            revoked_at_ms: row.get(2)?,
            revision: row.get(3)?,
        })
    })?
    .collect()
}

fn root_id(row: &Row<'_>, index: usize) -> rusqlite::Result<RegisteredRootId> {
    row.get::<_, String>(index)?.try_into().map_err(
        |error: maka_remote_pairing::directory::InvalidRegisteredRootId| {
            conversion(index, error.into())
        },
    )
}

fn peer_id(row: &Row<'_>, index: usize) -> rusqlite::Result<ServerPeerId> {
    row.get::<_, String>(index)?
        .try_into()
        .map_err(|error: maka_remote_pairing::PairingError| conversion(index, error.into()))
}

fn device_role(row: &Row<'_>, index: usize) -> rusqlite::Result<ServerDeviceRole> {
    match row.get_ref(index)?.as_str()? {
        "control" => Ok(ServerDeviceRole::Control),
        "device" => Ok(ServerDeviceRole::Device),
        _ => Err(conversion(index, "invalid device role".into())),
    }
}

fn json_column<T: DeserializeOwned>(row: &Row<'_>, index: usize) -> rusqlite::Result<T> {
    serde_json::from_str(row.get_ref(index)?.as_str()?)
        .map_err(|error| conversion(index, error.into()))
}

fn conversion(index: usize, error: Box<dyn std::error::Error + Send + Sync>) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(index, Type::Text, error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed_db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        run(&db, MIGRATIONS).unwrap();
        db.execute(
            "INSERT INTO meta (singleton, admin_token_hash) VALUES (1, ?1)",
            [TokenHash::new("admin").bytes()],
        )
        .unwrap();
        db
    }

    fn insert_host(db: &Connection, root: &str, peer: &str, token: TokenHash) {
        let rev = advance(db).unwrap();
        db.execute(
            "INSERT INTO hosts (root_id, peer_id, display_name, token_hash, relay_urls_json, capabilities_json, last_heartbeat_at_ms, joined_at_ms, revision)
             VALUES (?1, ?2, ?1, ?3, '[]', '[]', NULL, 1000, ?4)",
            params![root, peer, token.bytes(), rev],
        )
        .unwrap();
    }

    #[test]
    fn heartbeat_and_offline_advance_revision_only_on_liveness_transitions() {
        let db = seed_db();
        let tok_a = TokenHash::new("host-a");
        let tok_b = TokenHash::new("host-b");
        let root_a = "aa".repeat(32);
        let root_b = "bb".repeat(32);
        insert_host(&db, &root_a, &"a".repeat(64), tok_a);
        insert_host(&db, &root_b, &"b".repeat(64), tok_b);
        let initial = revision(&db).unwrap();

        let req = |since| HeartbeatRequest {
            relay_urls: vec![],
            capabilities: vec![],
            since_revision: since,
        };

        // First heartbeat transitions Host A from offline -> online, advancing directory_revision.
        let hb_a1 = heartbeat(&db, tok_a, req(Some(initial)), 1_000_000, vec![], None).unwrap();
        assert!(hb_a1.directory_revision > initial);

        // Steady-state heartbeat within ONLINE_FOR_MS does not advance directory_revision.
        let hb_a2 = heartbeat(
            &db,
            tok_a,
            req(Some(hb_a1.directory_revision)),
            1_020_000,
            vec![],
            None,
        )
        .unwrap();
        assert_eq!(hb_a2.directory_revision, hb_a1.directory_revision);

        // Host B coming online advances directory_revision so Host A observes the transition.
        let hb_b1 = heartbeat(&db, tok_b, req(None), 1_025_000, vec![], None).unwrap();
        assert!(hb_b1.directory_revision > hb_a2.directory_revision);

        // Explicit offline transitions Host B online -> offline and advances directory_revision once.
        offline(&db, tok_b).unwrap();
        let after_offline = revision(&db).unwrap();
        assert!(after_offline > hb_b1.directory_revision);
        offline(&db, tok_b).unwrap();
        assert_eq!(revision(&db).unwrap(), after_offline);

        // Host B comes back online (advancing both directory_revision and Host B's row revision),
        // then times out past ONLINE_FOR_MS without calling offline().
        let hb_b2 = heartbeat(&db, tok_b, req(None), 1_030_000, vec![], None).unwrap();
        assert!(hb_b2.directory_revision > after_offline);
        let snap_online = snapshot(&db, None, 1_030_000, None).unwrap();
        let b_online = snap_online
            .hosts
            .iter()
            .find(|h| h.root_id.as_str() == root_b)
            .unwrap();
        assert!(b_online.online);
        assert_eq!(b_online.revision, hb_b2.directory_revision);

        // Host A continues steady-state heartbeats every 30s while Host B stops heartbeating.
        // Before Host B's timeout expires, directory_revision stays unchanged.
        let hb_a_mid1 = heartbeat(
            &db,
            tok_a,
            req(Some(hb_b2.directory_revision)),
            1_060_000,
            vec![],
            None,
        )
        .unwrap();
        assert_eq!(hb_a_mid1.directory_revision, hb_b2.directory_revision);
        let hb_a_mid2 = heartbeat(
            &db,
            tok_a,
            req(Some(hb_a_mid1.directory_revision)),
            1_090_000,
            vec![],
            None,
        )
        .unwrap();
        assert_eq!(hb_a_mid2.directory_revision, hb_b2.directory_revision);

        // Once past Host B's ONLINE_FOR_MS deadline (1_030_000 + 90_000 = 1_120_000), Host A's next
        // normal heartbeat advances directory_revision ONCE so A refreshes its directory cache and
        // observes Host B offline, while Host B's last_heartbeat_at_ms ("Last seen") stays intact.
        let after_timeout = 1_030_000 + ONLINE_FOR_MS;
        let hb_a_expire = heartbeat(
            &db,
            tok_a,
            req(Some(hb_a_mid2.directory_revision)),
            after_timeout,
            vec![],
            None,
        )
        .unwrap();
        assert!(hb_a_expire.directory_revision > hb_a_mid2.directory_revision);
        let snap_timed_out = snapshot(&db, None, after_timeout, None).unwrap();
        let b_timed_out = snap_timed_out
            .hosts
            .iter()
            .find(|h| h.root_id.as_str() == root_b)
            .unwrap();
        assert!(!b_timed_out.online);
        assert_eq!(b_timed_out.last_heartbeat_at_ms, Some(1_030_000));

        // Subsequent steady-state heartbeats from Host A do not keep advancing directory_revision.
        let hb_a_steady = heartbeat(
            &db,
            tok_a,
            req(Some(hb_a_expire.directory_revision)),
            after_timeout + 15_000,
            vec![],
            None,
        )
        .unwrap();
        assert_eq!(
            hb_a_steady.directory_revision,
            hb_a_expire.directory_revision
        );

        // When Host B reconnects after timeout, directory_revision and Host B's row revision both advance
        // so peer DirectoryRouters detect the fresh online incarnation even if they missed offline.
        let hb_b3 = heartbeat(&db, tok_b, req(None), after_timeout + 20_000, vec![], None).unwrap();
        assert!(hb_b3.directory_revision > hb_a_steady.directory_revision);
        let snap_reconnected = snapshot(&db, None, after_timeout + 20_000, None).unwrap();
        let b_reconnected = snap_reconnected
            .hosts
            .iter()
            .find(|h| h.root_id.as_str() == root_b)
            .unwrap();
        assert!(b_reconnected.online);
        assert!(b_reconnected.revision > b_online.revision);
    }
}
