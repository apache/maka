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
    Migration::sql(
        6,
        "repair legacy default host display names from active companion devices",
        include_str!("../../migrations/0006_repair_default_host_display_name.sql"),
    ),
    Migration::sql(
        7,
        "identify each Host authorization",
        include_str!("../../migrations/0007_host_authorization.sql"),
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
    Host(ServerPeerId),
    Device(ServerDeviceRole, ServerPeerId),
}

impl Principal {
    fn peer_id(&self) -> Option<&ServerPeerId> {
        match self {
            Self::Admin => None,
            Self::Host(peer) | Self::Device(_, peer) => Some(peer),
        }
    }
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
    if let Some(peer) = db
        .query_row(
            "SELECT peer_id FROM hosts WHERE token_hash = ?1 AND revoked_at_ms IS NULL",
            [token.bytes()],
            |row| peer_id(row, 0),
        )
        .optional()?
    {
        return Ok(Principal::Host(peer));
    }
    db.query_row(
        "SELECT role, peer_id FROM devices WHERE token_hash = ?1 AND revoked_at_ms IS NULL",
        [token.bytes()],
        |row| Ok(Principal::Device(device_role(row, 0)?, peer_id(row, 1)?)),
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

pub(super) enum HostJoinMode {
    Invited,
    BuiltinLocal,
}

pub(super) struct HostJoinParams<'a> {
    pub(super) request: HostJoinRequest,
    pub(super) invite: TokenHash,
    pub(super) member: TokenHash,
    pub(super) companion: Option<(DeviceJoinRequest, TokenHash)>,
    pub(super) relays: &'a [RelayEndpoint],
    pub(super) now: u64,
    pub(super) mode: HostJoinMode,
}

pub(super) fn join_host(db: &Connection, params: HostJoinParams<'_>) -> DbResult<()> {
    let HostJoinParams {
        request,
        invite,
        member,
        companion,
        relays,
        now,
        mode,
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
    let builtin_local = matches!(mode, HostJoinMode::BuiltinLocal);
    let mut host_idempotent = false;
    let mut preserve_authorization = false;
    if let Some((registered_root, registered_peer, token, revoked)) = existing {
        if registered_root != root || registered_peer != peer {
            return Err(Error::Conflict("Host identity is already registered"));
        }
        if revoked && !builtin_local {
            return Err(Error::Forbidden);
        }
        host_idempotent = !revoked && bool::from(token.ct_eq(member.bytes()));
        preserve_authorization = builtin_local && !revoked;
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
            if dev_revoked && !builtin_local {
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
        "INSERT INTO hosts (root_id, peer_id, token_hash, display_name, relay_urls_json, capabilities_json, joined_at_ms, revision, authorization_id)
         VALUES (?1, ?2, ?3, ?4, ?5, '[]', ?6, ?7, lower(hex(randomblob(16))))
         ON CONFLICT (root_id) DO UPDATE SET token_hash = excluded.token_hash,
         authorization_id = CASE WHEN ?8 THEN hosts.authorization_id ELSE excluded.authorization_id END,
         display_name = excluded.display_name, relay_urls_json = excluded.relay_urls_json,
         capabilities_json = '[]', last_heartbeat_at_ms = NULL, liveness_online = 0, revoked_at_ms = NULL,
         revision = excluded.revision",
        params![
            root, peer, member.bytes(), request.display_name, serde_json::to_string(relays)?,
            now, revision, preserve_authorization,
        ],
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
) -> DbResult<(Heartbeat, ServerPeerId, u64)> {
    let routes = serde_json::to_string(&request.relay_urls)?;
    let caps = serde_json::to_string(&request.capabilities)?;
    let (host_peer_id, routes_or_caps_changed, prev_heartbeat, was_liveness_online): (
        ServerPeerId,
        bool,
        Option<u64>,
        bool,
    ) = db
        .query_row(
            "SELECT peer_id, relay_urls_json != ?2 OR capabilities_json != ?3, last_heartbeat_at_ms, liveness_online != 0
             FROM hosts WHERE token_hash = ?1 AND revoked_at_ms IS NULL",
            params![token.bytes(), routes, caps],
            |row| Ok((peer_id(row, 0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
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
    Ok((
        Heartbeat {
            web_gateway: false,
            update_kind,
            directory_revision,
            authorized_devices,
            authorized_hosts,
            revoked_peers,
            revoked_hosts,
            relay_urls,
            server_urls: Vec::new(),
            relay_auth_token,
            relay_grants: std::collections::BTreeMap::new(),
        },
        host_peer_id,
        now,
    ))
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

pub(super) fn require_control(db: &Connection, token: TokenHash) -> DbResult<()> {
    if !matches!(
        authenticate(db, token)?,
        Principal::Admin | Principal::Device(ServerDeviceRole::Control, _)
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
) -> DbResult<(ServerDirectorySnapshot, Option<ServerPeerId>, u64)> {
    let caller_peer = match token {
        Some(token) => authenticate(db, token)?.peer_id().cloned(),
        None => None,
    };
    let hosts = db.prepare_cached(
        "SELECT root_id, peer_id, display_name, relay_urls_json, capabilities_json, last_heartbeat_at_ms, joined_at_ms, revision, liveness_online != 0, authorization_id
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
            authorization_id: Some(row.get(9)?),
            joined_at_ms: row.get(6)?,
            revoked_at_ms: None,
            revision: row.get(7)?,
            online: is_online(liveness_online, last_heartbeat_at_ms, now),
        })
    })?.collect::<rusqlite::Result<_>>()?;
    let (devices, revoked_peers) = devices(db, 0)?;
    Ok((
        ServerDirectorySnapshot {
            directory_revision: revision(db)?,
            hosts,
            devices,
            revoked_peers,
            revoked_hosts: revoked_hosts(db, 0)?,
            relay_auth_token,
            relay_grants: std::collections::BTreeMap::new(),
        },
        caller_peer,
        now,
    ))
}

pub(super) fn check_host_device(
    db: &Connection,
    token: TokenHash,
    request: CheckHostDeviceRequest,
) -> DbResult<bool> {
    let authorized = db
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM devices WHERE peer_id = ?4 AND revoked_at_ms IS NULL)
         FROM hosts WHERE token_hash = ?1 AND root_id = ?2 AND peer_id = ?3
           AND revoked_at_ms IS NULL",
        )?
        .query_row(
            params![
                token.bytes(),
                request.root_id.as_str(),
                request.host_peer_id.as_str(),
                request.device_peer_id.as_str(),
            ],
            |row| row.get(0),
        )
        .optional()?;
    authorized.ok_or(Error::Unauthorized)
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

    #[tokio::test]
    async fn builtin_local_restart_preserves_authorization_until_revocation_or_new_invite() {
        use crate::{
            TlsTrust,
            maka_server::{MakaServer, MakaServerClient, MakaServerConfig},
        };
        use maka_remote_pairing::DeviceIdentity;

        let dir = tempfile::tempdir().unwrap();
        let addr = Some(([127, 0, 0, 1], 0).into());
        let (server, ready) = MakaServer::bind(MakaServerConfig {
            version: env!("CARGO_PKG_VERSION").into(),
            updates: crate::maka_server::ServerUpdates::Development,
            state_dir: dir.path().to_owned(),
            relay_http: addr,
            relay_https: None,
            quic: None,
            api_http: addr,
            api_https: None,
            advertise_host: None,
            extra_advertise_hosts: vec![],
            credentials: None,
            publish_pin: false,
            relay_auth_token: None,
            admin_token: None,
            notify_webhook: None,
            limits: Default::default(),
            web_origins: vec![],
            web_limits: Default::default(),
            web_ui: None,
            allow_insecure_http: false,
        })
        .await
        .unwrap();
        let root: RegisteredRootId = "a".repeat(64).parse().unwrap();
        let host = DeviceIdentity::generate().unwrap();
        let join = async || {
            server
                .join_local_host(&host, root.clone(), "Desktop".into())
                .await
                .unwrap()
        };
        let authorization = |joined: &HostJoined| {
            let id = joined.directory.hosts[0]
                .authorization_id
                .as_deref()
                .unwrap();
            let id = Uuid::parse_str(id).unwrap();
            assert!(!id.is_nil());
            id
        };

        let first = join().await;
        let original = authorization(&first);
        let restarted = join().await;
        assert!(first.host_token != restarted.host_token);
        assert_eq!(authorization(&restarted), original);

        let client = MakaServerClient::new(&ready.server_url, TlsTrust::System).unwrap();
        let admin = ready.admin_token.as_deref().unwrap();
        assert!(
            client
                .revoke_host(admin, root.clone())
                .await
                .unwrap()
                .revoked
        );
        let rejoined = authorization(&join().await);
        assert_ne!(rejoined, original);

        let invite = client
            .invite(
                admin,
                &InviteRequest {
                    role: InviteRole::Host,
                    label: None,
                    ttl_secs: 60,
                    max_uses: 1,
                    control: false,
                },
            )
            .await
            .unwrap();
        let invited = client
            .join_host(&invite.token, &host, root, "Desktop".into())
            .await
            .unwrap();
        assert_ne!(authorization(&invited), rejoined);
        server.shutdown().await.unwrap();
    }

    #[test]
    fn migration_0006_repairs_legacy_default_host_name_from_companion_device() {
        let mut db = Connection::open_in_memory().unwrap();
        {
            let tx = db.transaction().unwrap();
            run(&tx, &MIGRATIONS[..5]).unwrap();
            tx.commit().unwrap();
        }
        db.execute(
            "INSERT INTO meta (singleton, directory_revision, admin_token_hash) VALUES (1, 10, X'01')",
            [],
        )
        .unwrap();
        let win_root = "a".repeat(64);
        let custom_root = "b".repeat(64);
        let revoked_root = "c".repeat(64);
        db.execute(
            "INSERT INTO hosts (root_id, peer_id, token_hash, display_name, relay_urls_json, capabilities_json, joined_at_ms, revision)
             VALUES (?1, ?2, X'11', 'host', '[]', '[]', 100, 5),
                    (?3, ?4, X'22', 'Build Box', '[]', '[]', 100, 6),
                    (?5, ?6, X'33', 'host', '[]', '[]', 100, 7)",
            params![
                win_root,
                "1".repeat(64),
                custom_root,
                "2".repeat(64),
                revoked_root,
                "3".repeat(64),
            ],
        )
        .unwrap();
        db.execute(
            "UPDATE hosts SET revoked_at_ms = 200 WHERE root_id = ?1",
            [&revoked_root],
        )
        .unwrap();
        db.execute(
            "INSERT INTO devices (peer_id, display_name, role, token_hash, joined_at_ms, revision, host_root_id)
             VALUES (?1, 'Workstation-Win', 'device', X'44', 150, 8, ?2),
                    (?3, 'Other-Name', 'device', X'55', 150, 9, ?4),
                    (?5, 'Revoked-Host-Dev', 'device', X'66', 150, 10, ?6)",
            params![
                "4".repeat(64),
                win_root,
                "5".repeat(64),
                custom_root,
                "6".repeat(64),
                revoked_root,
            ],
        )
        .unwrap();

        {
            let tx = db.transaction().unwrap();
            run(&tx, MIGRATIONS).unwrap();
            tx.commit().unwrap();
        }

        let dir_rev: u64 = db
            .query_row(
                "SELECT directory_revision FROM meta WHERE singleton = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(dir_rev, 11);

        let (win_name, win_rev): (String, u64) = db
            .query_row(
                "SELECT display_name, revision FROM hosts WHERE root_id = ?1",
                [&win_root],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(win_name, "Workstation-Win");
        assert_eq!(win_rev, 11);

        let custom_name: String = db
            .query_row(
                "SELECT display_name FROM hosts WHERE root_id = ?1",
                [&custom_root],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(custom_name, "Build Box");

        let revoked_name: String = db
            .query_row(
                "SELECT display_name FROM hosts WHERE root_id = ?1",
                [&revoked_root],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(revoked_name, "host");
    }
}
