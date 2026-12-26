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

use crate::{direct_listener::DirectAlpnListener, room_protocol::RoomGrantSource};
use futures_util::future::BoxFuture;
use maka_agent_facts::configuration::policy::ShareScope;
use maka_config::{
    ConfigurationStore,
    model_shares::{
        BeginConnectModelShareSource, ModelShareRecord, ModelShareSourceRecord,
        ModelShareSourceState, NewModelShare, RedeemOutcome, summarize_scope,
        validate_key_file_name,
    },
};
use maka_host_runtime::application::{
    Attachments, ModelShareExecutionGuard, ModelShareLease, PeerRootSummary, RootCallError,
    RootRouter, RootStream, RootStreamPeer, ShareTarget, host::Host,
};
use maka_remote_pairing::{
    DeviceIdentity, DevicePublicKey, FLEET_GRANT_ROTATE_LEAD_SECS, ROOM_INVITE_GRANT_MAX_TTL_SECS,
    default_host_name,
    model_share::{
        ModelShareGrant, ModelShareInvite, ModelShareScopeSummary, ScopeSelectionMode,
        validate_share_note,
    },
    parse_peer_id, parse_relay_grant_exp_unix_secs,
    room_invite::RoomRoutes,
};
use maka_remote_transport::{
    MODEL_SHARE_ALPN_V1, PeerEndpoint, Result, RoomConnection, RoomRecvStream, RoomSendStream,
    host::HostPeerTransport, room_recv, room_recv_limited, room_send,
};
use maka_settings_native::model_shares::{
    ConnectionStatus, CreateModelShareInput, ModelShareNetwork, ModelSharePreview,
    ModelShareSourceSummary, ModelShareSummary, ModelShareUriDelivery, ModelSharesSnapshot,
    ReissueModelShareInput, ScopeMode, ScopeSummary, ShareStatus, SourceStatus,
    UpdateModelShareInput,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    io,
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context as TaskContext, Poll},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf, join},
    sync::{Notify, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock, broadcast, watch},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const DEFAULT_INVITE_TTL_SECS: u64 = 24 * 3600;
const REVOKED_ACK_TIMEOUT: Duration = Duration::from_secs(2);
const ROUTE_ACK_TIMEOUT: Duration = Duration::from_secs(5);
const GRANT_REFRESH_CHECK_INTERVAL: Duration = Duration::from_secs(6 * 3600);
const MODEL_CHANNEL_NAME: &str = "agent.remote_model";
const MODEL_CATALOG_CHANNEL_NAME: &str = "agent.remote_model_catalog";
const EXTERNAL_CHANNEL_NAME: &str = "agent.remote_external";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock predates Unix epoch")
        .as_millis() as u64
}

fn to_ui_scope_summary(summary: &ModelShareScopeSummary) -> ScopeSummary {
    let map_mode = |m: ScopeSelectionMode| match m {
        ScopeSelectionMode::None => ScopeMode::None,
        ScopeSelectionMode::All => ScopeMode::All,
        ScopeSelectionMode::Selected => ScopeMode::Selected,
    };
    ScopeSummary {
        models_mode: map_mode(summary.models_mode),
        connection_count: summary.connection_count,
        model_count: summary.model_count,
        external_mode: map_mode(summary.external_mode),
        external_count: summary.external_count,
    }
}

fn scope_allows_target(scope: &ShareScope, target: &ShareTarget) -> bool {
    match target {
        ShareTarget::Model {
            connection_id,
            model_id,
        } => scope.allows_model(connection_id, model_id),
        ShareTarget::External { runtime } => scope.allows_external(runtime),
    }
}

fn routes_have_only_expired_relays(routes: &RoomRoutes, now_secs: u64) -> bool {
    if routes.relays.is_empty() {
        return false;
    }
    let mut saw_grant = false;
    for route in &routes.relays {
        match route.relay_grant.as_deref() {
            Some(grant) => {
                saw_grant = true;
                if parse_relay_grant_exp_unix_secs(grant).is_some_and(|exp| exp > now_secs) {
                    return false;
                }
            }
            None => return false,
        }
    }
    saw_grant
}

fn routes_grants_all_expired(routes: &RoomRoutes, now_secs: u64) -> bool {
    routes.direct_addrs.is_empty() && routes_have_only_expired_relays(routes, now_secs)
}

fn routes_need_rotation(routes: &RoomRoutes, now_secs: u64) -> bool {
    let threshold = now_secs.saturating_add(FLEET_GRANT_ROTATE_LEAD_SECS);
    routes.relays.iter().any(|route| {
        route
            .relay_grant
            .as_deref()
            .and_then(parse_relay_grant_exp_unix_secs)
            .is_some_and(|exp| exp <= threshold)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ShareChannel {
    Model,
    External,
}

impl ShareChannel {
    fn as_root_channel(self) -> &'static str {
        match self {
            Self::Model => MODEL_CHANNEL_NAME,
            Self::External => EXTERNAL_CHANNEL_NAME,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum ShareStreamReq {
    Redeem {
        share_id: String,
        redeem_secret: String,
        consumer_name: String,
    },
    Events {
        share_id: String,
    },
    Leave {
        share_id: String,
    },
    OpenChannel {
        share_id: String,
        channel: ShareChannel,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum RedeemWireResp {
    Ok {
        share_id: String,
        #[serde(flatten)]
        grant: ModelShareGrant,
        routes: RoomRoutes,
    },
    Denied {
        reason: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TerminalReason {
    Revoked,
    Expired,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum ShareEvent {
    Snapshot(ModelShareGrant),
    Routes { routes: RoomRoutes },
    Revoked { reason: TerminalReason },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum OpenChannelResp {
    Ok,
    Denied { reason: String },
}

struct ActiveExec {
    id: u64,
    target: ShareTarget,
    cancel: CancellationToken,
}

struct ShareRuntimeInner {
    scope: ShareScope,
    note: String,
    invite_expires_at_ms: u64,
    grant_expires_at_ms: Option<u64>,
    token_limit: Option<u64>,
    tokens_used: u64,
    invite_expired_notified: bool,
    grant_expired_notified: bool,
    revoked: bool,
    redeemed: bool,
    consumer_peer_id: Option<String>,
    next_id: u64,
    active_execs: Vec<ActiveExec>,
    active_channels: Vec<(u64, CancellationToken)>,
    active_events: usize,
    active_connections: Vec<(u64, RoomConnection)>,
}

impl ShareRuntimeInner {
    fn execution_scope(&self) -> std::result::Result<&ShareScope, &'static str> {
        if self.revoked {
            return Err("model share has been revoked");
        }
        if !self.redeemed {
            return Err("model share is not active");
        }
        match ModelShareSourceState::granted(
            self.grant_expires_at_ms,
            self.token_limit,
            self.tokens_used,
            now_ms(),
        ) {
            ModelShareSourceState::Expired => Err("model share has expired"),
            ModelShareSourceState::Exhausted => Err("model share token budget exhausted"),
            _ => Ok(&self.scope),
        }
    }
}

struct ConnectionGuard {
    state: Arc<ShareRuntimeState>,
    id: u64,
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.state.unregister_connection(self.id);
    }
}

struct ChannelGuard {
    state: Arc<ShareRuntimeState>,
    id: u64,
}

impl Drop for ChannelGuard {
    fn drop(&mut self) {
        self.state.unregister_channel(self.id);
    }
}

struct EventsGuard {
    state: Arc<ShareRuntimeState>,
    service: Weak<ModelShareService>,
}

impl Drop for EventsGuard {
    fn drop(&mut self) {
        self.state.dec_events();
        if let Some(service) = self.service.upgrade() {
            service.notify_ui();
        }
    }
}

pub struct TransportExecutionGate {
    in_flight: Arc<RwLock<()>>,
    draining: AtomicBool,
}

impl Default for TransportExecutionGate {
    fn default() -> Self {
        Self::new()
    }
}

impl TransportExecutionGate {
    pub fn new() -> Self {
        Self {
            in_flight: Arc::new(RwLock::new(())),
            draining: AtomicBool::new(false),
        }
    }

    pub fn try_begin_planned_stop(&self) -> Option<OwnedRwLockWriteGuard<()>> {
        let guard = self.in_flight.clone().try_write_owned().ok()?;
        self.draining.store(true, Ordering::Release);
        Some(guard)
    }

    pub fn enter_execution(&self) -> Option<OwnedRwLockReadGuard<()>> {
        if self.draining.load(Ordering::Acquire) {
            return None;
        }
        let guard = self.in_flight.clone().try_read_owned().ok()?;
        if self.draining.load(Ordering::Acquire) {
            return None;
        }
        Some(guard)
    }
}

enum ExpiryPollOutcome {
    None,
    Pending(u64),
    InviteExpired,
    GrantExpired {
        tokens: Vec<CancellationToken>,
        conns: Vec<RoomConnection>,
    },
}

enum RoutePushOutcome {
    Delivered,
    Unchanged,
    MintFailed,
    AckFailed,
}

fn pending_invite_deadline_ms(invite_expires_at_ms: u64, grant_expires_at_ms: Option<u64>) -> u64 {
    match grant_expires_at_ms {
        Some(grant_exp) => invite_expires_at_ms.min(grant_exp),
        None => invite_expires_at_ms,
    }
}

struct ShareRuntimeState {
    share_id: String,
    inner: Mutex<ShareRuntimeInner>,
    catalog_changes: watch::Sender<u64>,
    snapshots: watch::Sender<()>,
}

impl ShareRuntimeState {
    fn from_record(record: &ModelShareRecord) -> Arc<Self> {
        let now = now_ms();
        let pending_deadline =
            pending_invite_deadline_ms(record.invite_expires_at_ms, record.grant_expires_at_ms);
        Arc::new(Self {
            share_id: record.share_id.clone(),
            inner: Mutex::new(ShareRuntimeInner {
                scope: record.scope.clone(),
                note: record.note.clone(),
                invite_expires_at_ms: record.invite_expires_at_ms,
                grant_expires_at_ms: record.grant_expires_at_ms,
                token_limit: record.token_limit,
                tokens_used: record.tokens_used,
                invite_expired_notified: record.redeemed_at_ms.is_none() && pending_deadline <= now,
                grant_expired_notified: record.redeemed_at_ms.is_some()
                    && record.grant_expires_at_ms.is_some_and(|exp| exp <= now),
                revoked: record.revoked_at_ms.is_some(),
                redeemed: record.redeemed_at_ms.is_some(),
                consumer_peer_id: record.consumer_peer_id.clone(),
                next_id: 1,
                active_execs: Vec::new(),
                active_channels: Vec::new(),
                active_events: 0,
                active_connections: Vec::new(),
            }),
            catalog_changes: watch::channel(0).0,
            snapshots: watch::channel(()).0,
        })
    }

    fn notify_grant_changed(&self) {
        self.catalog_changes.send_modify(|v| *v = v.wrapping_add(1));
        self.snapshots.send_replace(());
    }

    fn sync_from_record(&self, record: &ModelShareRecord) {
        let now = now_ms();
        let to_cancel: Vec<CancellationToken> = {
            let mut inner = self.inner.lock().unwrap();
            inner.scope = record.scope.clone();
            inner.note = record.note.clone();
            inner.invite_expires_at_ms = record.invite_expires_at_ms;
            inner.grant_expires_at_ms = record.grant_expires_at_ms;
            inner.token_limit = record.token_limit;
            inner.tokens_used = record.tokens_used;
            inner.revoked = record.revoked_at_ms.is_some();
            inner.redeemed = record.redeemed_at_ms.is_some();
            inner.consumer_peer_id = record.consumer_peer_id.clone();

            let pending_deadline =
                pending_invite_deadline_ms(inner.invite_expires_at_ms, inner.grant_expires_at_ms);
            if !inner.redeemed && pending_deadline > now {
                inner.invite_expired_notified = false;
            }
            let expired = inner.grant_expires_at_ms.is_some_and(|exp| exp <= now);
            if inner.redeemed && !expired {
                inner.grant_expired_notified = false;
            }
            let mut cancelled = Vec::new();
            if inner.revoked || expired {
                for exec in &inner.active_execs {
                    cancelled.push(exec.cancel.clone());
                }
                for (_, token) in &inner.active_channels {
                    cancelled.push(token.clone());
                }
            } else {
                for exec in &inner.active_execs {
                    if !scope_allows_target(&inner.scope, &exec.target) {
                        cancelled.push(exec.cancel.clone());
                    }
                }
            }
            cancelled
        };
        for token in to_cancel {
            token.cancel();
        }
        self.notify_grant_changed();
    }

    fn cancel_all_and_mark_revoked(&self) -> Vec<RoomConnection> {
        let (tokens, conns) = {
            let mut inner = self.inner.lock().unwrap();
            inner.revoked = true;
            let mut tokens: Vec<CancellationToken> = inner
                .active_execs
                .iter()
                .map(|e| e.cancel.clone())
                .collect();
            tokens.extend(inner.active_channels.iter().map(|(_, t)| t.clone()));
            let conns: Vec<RoomConnection> = inner
                .active_connections
                .iter()
                .map(|(_, c)| c.clone())
                .collect();
            (tokens, conns)
        };
        for token in tokens {
            token.cancel();
        }
        self.notify_grant_changed();
        conns
    }

    fn cancel_for_shutdown(&self) -> Vec<RoomConnection> {
        let (tokens, conns) = {
            let inner = self.inner.lock().unwrap();
            let mut tokens: Vec<CancellationToken> = inner
                .active_execs
                .iter()
                .map(|e| e.cancel.clone())
                .collect();
            tokens.extend(inner.active_channels.iter().map(|(_, t)| t.clone()));
            let conns: Vec<RoomConnection> = inner
                .active_connections
                .iter()
                .map(|(_, c)| c.clone())
                .collect();
            (tokens, conns)
        };
        for token in tokens {
            token.cancel();
        }
        conns
    }

    fn register_connection(self: &Arc<Self>, conn: RoomConnection) -> ConnectionGuard {
        let mut inner = self.inner.lock().unwrap();
        let id = inner.next_id;
        inner.next_id = inner.next_id.wrapping_add(1);
        inner.active_connections.push((id, conn));
        ConnectionGuard {
            state: self.clone(),
            id,
        }
    }

    fn unregister_connection(&self, id: u64) {
        let mut inner = self.inner.lock().unwrap();
        inner.active_connections.retain(|(cid, _)| *cid != id);
    }

    fn register_channel(
        self: &Arc<Self>,
        parent: &CancellationToken,
    ) -> (ChannelGuard, CancellationToken) {
        let mut inner = self.inner.lock().unwrap();
        let id = inner.next_id;
        inner.next_id = inner.next_id.wrapping_add(1);
        let token = parent.child_token();
        let now = now_ms();
        if inner.revoked || inner.grant_expires_at_ms.is_some_and(|exp| exp <= now) {
            token.cancel();
        } else {
            inner.active_channels.push((id, token.clone()));
        }
        (
            ChannelGuard {
                state: self.clone(),
                id,
            },
            token,
        )
    }

    fn unregister_channel(&self, id: u64) {
        let mut inner = self.inner.lock().unwrap();
        inner.active_channels.retain(|(cid, _)| *cid != id);
    }

    fn register_events(self: &Arc<Self>, service: Weak<ModelShareService>) -> EventsGuard {
        self.inner.lock().unwrap().active_events += 1;
        EventsGuard {
            state: self.clone(),
            service,
        }
    }

    fn dec_events(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.active_events = inner.active_events.saturating_sub(1);
    }

    fn is_connected(&self) -> bool {
        self.inner.lock().unwrap().active_events > 0
    }

    fn grant(&self, provider_name: String) -> std::result::Result<ModelShareGrant, TerminalReason> {
        let inner = self.inner.lock().unwrap();
        if inner.revoked {
            return Err(TerminalReason::Revoked);
        }
        if inner.grant_expires_at_ms.is_some_and(|exp| exp <= now_ms()) {
            return Err(TerminalReason::Expired);
        }
        Ok(ModelShareGrant {
            provider_name,
            note: inner.note.clone(),
            scope_summary: summarize_scope(&inner.scope),
            grant_expires_at_ms: inner.grant_expires_at_ms,
            token_limit: inner.token_limit,
            tokens_used: inner.tokens_used,
        })
    }

    fn authorize_peer(&self, peer_id: &str) -> std::result::Result<(), TerminalReason> {
        let inner = self.inner.lock().unwrap();
        if inner.revoked {
            return Err(TerminalReason::Revoked);
        }
        if inner.grant_expires_at_ms.is_some_and(|exp| exp <= now_ms()) {
            return Err(TerminalReason::Expired);
        }
        if !inner.redeemed || inner.consumer_peer_id.as_deref() != Some(peer_id) {
            return Err(TerminalReason::Revoked);
        }
        Ok(())
    }

    fn snapshot_event(&self, provider_name: String) -> ShareEvent {
        match self.grant(provider_name) {
            Ok(grant) => ShareEvent::Snapshot(grant),
            Err(reason) => ShareEvent::Revoked { reason },
        }
    }

    fn poll_expiry(&self, now: u64) -> ExpiryPollOutcome {
        let mut inner = self.inner.lock().unwrap();
        if inner.revoked {
            return ExpiryPollOutcome::None;
        }
        if !inner.redeemed {
            if inner.invite_expired_notified {
                return ExpiryPollOutcome::None;
            }
            let deadline =
                pending_invite_deadline_ms(inner.invite_expires_at_ms, inner.grant_expires_at_ms);
            if deadline <= now {
                inner.invite_expired_notified = true;
                return ExpiryPollOutcome::InviteExpired;
            }
            return ExpiryPollOutcome::Pending(deadline);
        }
        if inner.grant_expired_notified {
            return ExpiryPollOutcome::None;
        }
        let Some(deadline) = inner.grant_expires_at_ms else {
            return ExpiryPollOutcome::None;
        };
        if deadline > now {
            return ExpiryPollOutcome::Pending(deadline);
        }
        inner.grant_expired_notified = true;
        let mut tokens: Vec<CancellationToken> = inner
            .active_execs
            .iter()
            .map(|e| e.cancel.clone())
            .collect();
        tokens.extend(inner.active_channels.iter().map(|(_, t)| t.clone()));
        let conns: Vec<RoomConnection> = inner
            .active_connections
            .iter()
            .map(|(_, c)| c.clone())
            .collect();
        ExpiryPollOutcome::GrantExpired { tokens, conns }
    }
}

/// Wrapper implementing ModelShareLease with Arc<ShareRuntimeState> so Drop can unregister cleanly.
struct ArcShareLease {
    service: Arc<ModelShareService>,
    state: Arc<ShareRuntimeState>,
    transport_gate: Option<Arc<TransportExecutionGate>>,
}

impl ModelShareLease for ArcShareLease {
    fn share_id(&self) -> &str {
        &self.state.share_id
    }

    fn current_scope(&self) -> std::result::Result<ShareScope, &'static str> {
        self.state.inner.lock().unwrap().execution_scope().cloned()
    }

    fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.state.catalog_changes.subscribe()
    }

    fn record_tokens(&self, delta: u64) -> BoxFuture<'_, std::result::Result<(), String>> {
        Box::pin(async move {
            if delta == 0 {
                return Ok(());
            }
            let mutation_lock = self.service.share_mutation_lock(self.share_id());
            let _commit = mutation_lock.lock().await;
            let (used, limit) = self
                .service
                .configuration
                .record_model_share_tokens(self.state.share_id.clone(), delta)
                .await
                .map_err(|e| format!("failed to record model share usage: {e}"))?;
            let exhausted = {
                let mut inner = self.state.inner.lock().unwrap();
                let previous = std::mem::replace(&mut inner.tokens_used, used);
                limit.is_some_and(|cap| previous < cap && used >= cap)
            };
            if exhausted {
                self.state.notify_grant_changed();
            } else {
                self.state.snapshots.send_replace(());
            }
            self.service.notify_ui();
            Ok(())
        })
    }

    fn register_execution(
        &self,
        target: ShareTarget,
        parent_cancel: CancellationToken,
    ) -> std::result::Result<ModelShareExecutionGuard, String> {
        let transport_permit = match &self.transport_gate {
            Some(gate) => Some(
                gate.enter_execution()
                    .ok_or_else(|| "model share provider transport is rotating".to_owned())?,
            ),
            None => None,
        };
        let mut inner = self.state.inner.lock().unwrap();
        if !scope_allows_target(inner.execution_scope()?, &target) {
            return Err("requested model or external agent is outside share scope".into());
        }
        let id = inner.next_id;
        inner.next_id = inner.next_id.wrapping_add(1);
        let token = parent_cancel.child_token();
        inner.active_execs.push(ActiveExec {
            id,
            target,
            cancel: token.clone(),
        });
        let state = Arc::downgrade(&self.state);
        Ok(ModelShareExecutionGuard::new(token, move || {
            drop(transport_permit);
            if let Some(state) = state.upgrade() {
                state
                    .inner
                    .lock()
                    .unwrap()
                    .active_execs
                    .retain(|exec| exec.id != id);
            }
        }))
    }
}

struct InFlightPermit {
    guard: Option<OwnedRwLockReadGuard<()>>,
    drained: Arc<Notify>,
}

impl Drop for InFlightPermit {
    fn drop(&mut self) {
        // Release the read guard before notifying waiters so try_write observes idle immediately.
        let _ = self.guard.take();
        self.drained.notify_waiters();
    }
}

struct ConsumerLink {
    generation: u64,
    routes: RoomRoutes,
    local_peer: DevicePublicKey,
    endpoint: PeerEndpoint,
    connection: RoomConnection,
    in_flight: Arc<RwLock<()>>,
    in_flight_drained: Arc<Notify>,
    catalog_cancels: Mutex<Vec<CancellationToken>>,
    closing: AtomicBool,
}

impl ConsumerLink {
    fn is_healthy(&self) -> bool {
        !self.closing.load(Ordering::Acquire) && self.connection.close_reason().is_none()
    }

    fn cancel_catalog_streams(&self) {
        let tokens = std::mem::take(&mut *self.catalog_cancels.lock().unwrap());
        for token in tokens {
            token.cancel();
        }
    }

    fn register_catalog_cancel(&self) -> CancellationToken {
        let token = CancellationToken::new();
        self.catalog_cancels.lock().unwrap().push(token.clone());
        token
    }
}

struct GuardedStream<S> {
    inner: S,
    _permit: Option<InFlightPermit>,
    cancel: Option<CancellationToken>,
}

impl<S: AsyncRead + Unpin> AsyncRead for GuardedStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if let Some(cancel) = &self.cancel
            && cancel.is_cancelled()
        {
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for GuardedStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if let Some(cancel) = &self.cancel
            && cancel.is_cancelled()
        {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "model share link rotated",
            )));
        }
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

struct ConsumerSourceRuntime {
    record: ModelShareSourceRecord,
    status: ConnectionStatus,
    link: Option<Arc<ConsumerLink>>,
    wake: Arc<Notify>,
    stop: CancellationToken,
}

pub struct ModelShareService {
    self_weak: OnceLock<Weak<Self>>,
    configuration: Arc<ConfigurationStore>,
    root: PathBuf,
    grants: RoomGrantSource,
    direct_listener: OnceLock<Weak<DirectAlpnListener>>,
    host: OnceLock<Weak<Host>>,
    directory_router: OnceLock<Arc<dyn RootRouter>>,
    stop: CancellationToken,
    ui_changes: watch::Sender<u64>,
    online_tx: broadcast::Sender<String>,
    provider_states: Mutex<HashMap<String, Arc<ShareRuntimeState>>>,
    provider_mutation_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    consumer_sources: Mutex<HashMap<String, Arc<Mutex<ConsumerSourceRuntime>>>>,
    consumer_rebind_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    consumer_tasks: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
    next_link_generation: std::sync::atomic::AtomicU64,
    expiry_wake: Arc<Notify>,
    expiry_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Drop for ModelShareService {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl ModelShareService {
    pub fn new(
        configuration: Arc<ConfigurationStore>,
        root: PathBuf,
        grants: RoomGrantSource,
    ) -> Arc<Self> {
        let (online_tx, _) = broadcast::channel(64);
        let service = Arc::new(Self {
            self_weak: OnceLock::new(),
            configuration,
            root,
            grants,
            direct_listener: OnceLock::new(),
            host: OnceLock::new(),
            directory_router: OnceLock::new(),
            stop: CancellationToken::new(),
            ui_changes: watch::channel(0).0,
            online_tx,
            provider_states: Mutex::new(HashMap::new()),
            provider_mutation_locks: Mutex::new(HashMap::new()),
            consumer_sources: Mutex::new(HashMap::new()),
            consumer_rebind_locks: Mutex::new(HashMap::new()),
            consumer_tasks: Mutex::new(HashMap::new()),
            next_link_generation: std::sync::atomic::AtomicU64::new(1),
            expiry_wake: Arc::new(Notify::new()),
            expiry_task: Mutex::new(None),
        });
        let _ = service.self_weak.set(Arc::downgrade(&service));
        service
    }

    pub fn set_directory_router(&self, router: Arc<dyn RootRouter>) {
        let _ = self.directory_router.set(router);
    }

    pub fn set_direct_listener(self: &Arc<Self>, listener: &Arc<DirectAlpnListener>) {
        let _ = self.direct_listener.set(Arc::downgrade(listener));
        let service_weak = Arc::downgrade(self);
        listener.register(MODEL_SHARE_ALPN_V1, move |conn| {
            let service_weak = service_weak.clone();
            async move {
                let Some(svc) = service_weak.upgrade() else {
                    conn.close(0u32.into(), b"shutting down");
                    return Ok(());
                };
                svc.serve(conn).await
            }
        });
    }

    pub fn attach(self: &Arc<Self>, transport: HostPeerTransport) -> Result<HostPeerTransport> {
        self.attach_internal(transport, None)
    }

    pub fn attach_with_gate(
        self: &Arc<Self>,
        transport: HostPeerTransport,
        gate: Arc<TransportExecutionGate>,
    ) -> Result<HostPeerTransport> {
        self.attach_internal(transport, Some(gate))
    }

    fn attach_internal(
        self: &Arc<Self>,
        transport: HostPeerTransport,
        gate: Option<Arc<TransportExecutionGate>>,
    ) -> Result<HostPeerTransport> {
        let service_weak = Arc::downgrade(self);
        transport.with_alpn(MODEL_SHARE_ALPN_V1, move |connection| {
            let service_weak = service_weak.clone();
            let gate = gate.clone();
            async move {
                let Some(svc) = service_weak.upgrade() else {
                    connection.close(0u32.into(), b"shutting down");
                    return Ok(());
                };
                svc.serve_with_gate(connection, gate).await
            }
        })
    }

    pub fn set_host(self: &Arc<Self>, host: &Arc<Host>) {
        let _ = self.host.set(Arc::downgrade(host));
        self.start_background();
    }

    pub fn consumer_link_generation(&self, source_id: &str) -> Option<u64> {
        let rt = self
            .consumer_sources
            .lock()
            .unwrap()
            .get(source_id)
            .cloned()?;
        let guard = rt.lock().unwrap();
        guard.link.as_ref().map(|link| link.generation)
    }

    fn share_mutation_lock(&self, share_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.provider_mutation_locks
            .lock()
            .unwrap()
            .entry(share_id.to_owned())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    fn consumer_rebind_lock(&self, source_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.consumer_rebind_locks
            .lock()
            .unwrap()
            .entry(source_id.to_owned())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    pub fn stop(&self) {
        self.stop.cancel();
        self.expiry_wake.notify_one();
    }

    pub async fn shutdown(&self) {
        self.stop.cancel();
        self.expiry_wake.notify_one();
        let states: Vec<_> = self
            .provider_states
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect();
        for state in states {
            for conn in state.cancel_for_shutdown() {
                conn.close(0u32.into(), b"host stopping");
            }
        }
        let expiry = self.expiry_task.lock().unwrap().take();
        if let Some(handle) = expiry {
            let _ = handle.await;
        }
        let tasks: Vec<_> = std::mem::take(&mut *self.consumer_tasks.lock().unwrap())
            .into_values()
            .collect();
        for handle in tasks {
            let _ = handle.await;
        }
        let sources: Vec<_> = std::mem::take(&mut *self.consumer_sources.lock().unwrap())
            .into_values()
            .collect();
        for rt in sources {
            Self::drop_consumer_link_now(&rt).await;
        }
        self.provider_states.lock().unwrap().clear();
    }

    pub async fn network_change(&self) {
        let sources: Vec<_> = self
            .consumer_sources
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect();
        for source in sources {
            let (link, wake) = {
                let guard = source.lock().unwrap();
                (guard.link.clone(), guard.wake.clone())
            };
            if let Some(link) = link {
                link.endpoint.network_change().await;
            }
            wake.notify_one();
        }
    }

    fn notify_ui(&self) {
        self.ui_changes.send_modify(|v| *v = v.wrapping_add(1));
    }

    fn host(&self) -> Result<Arc<Host>> {
        self.host
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| "Host is not bound to ModelShareService".into())
    }

    fn start_background(self: &Arc<Self>) {
        let service = self.clone();
        let expiry_handle = tokio::spawn(async move {
            let _ = tokio::join!(service.bootstrap_state(), service.expiry_loop(now_ms));
        });
        *self.expiry_task.lock().unwrap() = Some(expiry_handle);
    }

    async fn bootstrap_state(self: &Arc<Self>) -> bool {
        let config_shares = self.configuration.clone();
        let config_sources = self.configuration.clone();
        self.bootstrap_with_retry(
            move || {
                let config = config_shares.clone();
                async move { config.list_model_shares().await.map_err(|e| e.to_string()) }
            },
            move || {
                let config = config_sources.clone();
                async move {
                    config
                        .list_model_share_sources()
                        .await
                        .map_err(|e| e.to_string())
                }
            },
            Duration::from_millis(100),
        )
        .await
    }

    async fn bootstrap_with_retry<FShares, FutShares, FSources, FutSources>(
        self: &Arc<Self>,
        mut list_shares: FShares,
        mut list_sources: FSources,
        initial_backoff: Duration,
    ) -> bool
    where
        FShares: FnMut() -> FutShares,
        FutShares: std::future::Future<Output = std::result::Result<Vec<ModelShareRecord>, String>>,
        FSources: FnMut() -> FutSources,
        FutSources:
            std::future::Future<Output = std::result::Result<Vec<ModelShareSourceRecord>, String>>,
    {
        let mut shares_loaded = false;
        let mut sources_loaded = false;
        let mut backoff = initial_backoff;
        loop {
            if self.stop.is_cancelled() {
                return false;
            }
            if !shares_loaded {
                match list_shares().await {
                    Ok(shares) => {
                        {
                            let mut map = self.provider_states.lock().unwrap();
                            for share in &shares {
                                map.entry(share.share_id.clone())
                                    .or_insert_with(|| ShareRuntimeState::from_record(share));
                            }
                        }
                        shares_loaded = true;
                        self.expiry_wake.notify_one();
                    }
                    Err(error) => {
                        log::warn!(
                            "Failed to load persisted model shares during bootstrap: {error}"
                        );
                    }
                }
            }
            if !sources_loaded {
                match list_sources().await {
                    Ok(sources) => {
                        for source in sources {
                            self.register_consumer_source(source);
                        }
                        sources_loaded = true;
                    }
                    Err(error) => {
                        log::warn!(
                            "Failed to load persisted model share sources during bootstrap: {error}"
                        );
                    }
                }
            }
            if shares_loaded && sources_loaded {
                self.notify_ui();
                return true;
            }
            self.notify_ui();
            tokio::select! {
                biased;
                () = self.stop.cancelled() => return false,
                () = tokio::time::sleep(backoff) => {
                    backoff = (backoff * 2).min(Duration::from_secs(5));
                }
            }
        }
    }

    async fn expiry_loop(self: &Arc<Self>, clock: impl Fn() -> u64) {
        loop {
            let now = clock();
            let mut next_deadline: Option<u64> = None;
            let states: Vec<_> = self
                .provider_states
                .lock()
                .unwrap()
                .values()
                .cloned()
                .collect();
            for state in states {
                match state.poll_expiry(now) {
                    ExpiryPollOutcome::None => {}
                    ExpiryPollOutcome::Pending(exp) => {
                        next_deadline = Some(match next_deadline {
                            Some(cur) => cur.min(exp),
                            None => exp,
                        });
                    }
                    ExpiryPollOutcome::InviteExpired => {
                        self.notify_ui();
                    }
                    ExpiryPollOutcome::GrantExpired { tokens, conns } => {
                        for token in tokens {
                            token.cancel();
                        }
                        state.notify_grant_changed();
                        if !conns.is_empty() {
                            tokio::spawn(async move {
                                tokio::time::sleep(REVOKED_ACK_TIMEOUT).await;
                                for conn in conns {
                                    conn.close(0u32.into(), b"share expired");
                                }
                            });
                        }
                        self.notify_ui();
                    }
                }
            }
            match next_deadline {
                Some(deadline) => {
                    let wait_ms = deadline.saturating_sub(clock()).max(1);
                    tokio::select! {
                        biased;
                        () = self.stop.cancelled() => break,
                        () = self.expiry_wake.notified() => continue,
                        () = tokio::time::sleep(Duration::from_millis(wait_ms)) => continue,
                    }
                }
                None => {
                    tokio::select! {
                        biased;
                        () = self.stop.cancelled() => break,
                        () = self.expiry_wake.notified() => continue,
                    }
                }
            }
        }
    }

    async fn ensure_provider_state(
        &self,
        share_id: &str,
    ) -> Result<Option<Arc<ShareRuntimeState>>> {
        if let Some(existing) = self.provider_states.lock().unwrap().get(share_id).cloned() {
            return Ok(Some(existing));
        }
        let Some(record) = self
            .configuration
            .get_model_share(share_id.to_owned())
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(None);
        };
        let mut inserted = false;
        let state = {
            let mut map = self.provider_states.lock().unwrap();
            map.entry(record.share_id.clone())
                .or_insert_with(|| {
                    inserted = true;
                    ShareRuntimeState::from_record(&record)
                })
                .clone()
        };
        if inserted {
            self.expiry_wake.notify_one();
        }
        Ok(Some(state))
    }

    fn directory_root_ids(&self) -> BTreeSet<String> {
        self.directory_router
            .get()
            .map(|r| r.peers().into_iter().map(|p| p.root_id).collect())
            .unwrap_or_default()
    }

    async fn provider_invite_routes(
        &self,
        host: &Host,
        invite_expires_at_ms: u64,
    ) -> Result<(RoomRoutes, bool)> {
        let relays = self.grants.effective_room_relays(host);
        if relays.is_empty() {
            let listener = self
                .direct_listener
                .get()
                .and_then(Weak::upgrade)
                .ok_or("no active relay routes and no direct ALPN listener configured")?;
            let routes = listener.ensure_routes(host).await?;
            Ok((routes, true))
        } else {
            let direct_addrs = self
                .direct_listener
                .get()
                .and_then(Weak::upgrade)
                .and_then(|l| l.routes())
                .map(|r| r.direct_addrs)
                .unwrap_or_default();
            let routes = self
                .grants
                .mint_invite_routes(relays, direct_addrs, invite_expires_at_ms)
                .await?;
            Ok((routes, false))
        }
    }

    async fn provider_member_routes(
        &self,
        host: &Host,
        consumer_peer_id: &str,
    ) -> Result<RoomRoutes> {
        let relays = self.grants.effective_room_relays(host);
        if relays.is_empty() {
            let listener = self
                .direct_listener
                .get()
                .and_then(Weak::upgrade)
                .ok_or("no active relay routes and no direct ALPN listener configured")?;
            listener.ensure_routes(host).await
        } else {
            let direct_addrs = self
                .direct_listener
                .get()
                .and_then(Weak::upgrade)
                .and_then(|l| l.routes())
                .map(|r| r.direct_addrs)
                .unwrap_or_default();
            self.grants
                .mint_member_routes(relays, direct_addrs, consumer_peer_id)
                .await
        }
    }

    fn share_to_summary(&self, record: &ModelShareRecord, now: u64) -> ModelShareSummary {
        let status = match record.state_at(now) {
            ModelShareSourceState::Pending => ShareStatus::Pending,
            ModelShareSourceState::Active => ShareStatus::Active,
            ModelShareSourceState::Revoked => ShareStatus::Revoked,
            ModelShareSourceState::Expired => ShareStatus::Expired,
            ModelShareSourceState::Exhausted => ShareStatus::Exhausted,
        };
        let connected = self
            .provider_states
            .lock()
            .unwrap()
            .get(&record.share_id)
            .is_some_and(|s| s.is_connected());
        ModelShareSummary {
            share_id: record.share_id.clone(),
            status,
            scope_summary: to_ui_scope_summary(&summarize_scope(&record.scope)),
            scope: record.scope.clone(),
            note: record.note.clone(),
            invite_expires_at_ms: record.invite_expires_at_ms,
            grant_expires_at_ms: record.grant_expires_at_ms,
            token_limit: record.token_limit,
            tokens_used: record.tokens_used,
            created_at_ms: record.created_at_ms,
            updated_at_ms: record.updated_at_ms,
            redeemed_at_ms: record.redeemed_at_ms,
            consumer_peer_id: record.consumer_peer_id.clone(),
            consumer_name: record.consumer_name.clone(),
            last_seen_at_ms: record.last_seen_at_ms,
            revoked_at_ms: record.revoked_at_ms,
            connected,
        }
    }

    fn source_to_summary(
        &self,
        record: &ModelShareSourceRecord,
        status: ConnectionStatus,
        same_server_roots: &BTreeSet<String>,
    ) -> ModelShareSourceSummary {
        let state = match record.state {
            ModelShareSourceState::Pending => SourceStatus::Pending,
            ModelShareSourceState::Active => SourceStatus::Active,
            ModelShareSourceState::Revoked => SourceStatus::Revoked,
            ModelShareSourceState::Expired => SourceStatus::Expired,
            ModelShareSourceState::Exhausted => SourceStatus::Exhausted,
        };
        ModelShareSourceSummary {
            source_id: record.source_id.clone(),
            share_id: record.share_id.clone(),
            provider_root_id: record.provider_root_id.clone(),
            provider_peer_id: record.provider_peer_id.clone(),
            provider_name: record.provider_name.clone(),
            note: record.note.clone(),
            state,
            connection_status: status,
            needs_reconnect_ticket: status == ConnectionStatus::RouteExpired,
            also_in_same_server: same_server_roots.contains(&record.provider_root_id),
            scope_summary: to_ui_scope_summary(&record.scope_summary),
            expires_at_ms: record.expires_at_ms,
            token_limit: record.token_limit,
            tokens_used: record.tokens_used,
            created_at_ms: record.created_at_ms,
            updated_at_ms: record.updated_at_ms,
            last_connected_at_ms: record.last_connected_at_ms,
        }
    }

    /// Provider ALPN connection server. Every stream runs inside a JoinSet owned by this task.
    pub async fn serve(self: Arc<Self>, connection: RoomConnection) -> Result<()> {
        self.serve_with_gate(connection, None).await
    }

    pub async fn serve_with_gate(
        self: Arc<Self>,
        connection: RoomConnection,
        transport_gate: Option<Arc<TransportExecutionGate>>,
    ) -> Result<()> {
        const MAX_STREAMS: usize = 64;
        let peer_id = hex::encode(connection.remote_id().as_bytes());
        parse_peer_id(&peer_id)?;
        let conn_cancel = self.stop.child_token();
        let mut streams = JoinSet::new();
        let slots = Arc::new(tokio::sync::Semaphore::new(MAX_STREAMS));
        loop {
            tokio::select! {
                biased;
                () = conn_cancel.cancelled() => break,
                accepted = connection.accept_bi() => {
                    let (send, recv) = match accepted {
                        Ok(pair) => pair,
                        Err(_) => break,
                    };
                    let Ok(permit) = slots.clone().try_acquire_owned() else {
                        continue;
                    };
                    let service = self.clone();
                    let conn = connection.clone();
                    let peer_id = peer_id.clone();
                    let stream_cancel = conn_cancel.child_token();
                    let gate = transport_gate.clone();
                    streams.spawn(async move {
                        let _permit = permit;
                        if let Err(error) = service
                            .handle_stream(conn, peer_id, send, recv, stream_cancel, gate)
                            .await
                        {
                            log::debug!("Model share stream ended: {error}");
                        }
                    });
                }
                Some(res) = streams.join_next() => {
                    if let Err(err) = res {
                        log::debug!("Model share stream task failed: {err}");
                    }
                }
            }
        }
        conn_cancel.cancel();
        while let Some(res) = streams.join_next().await {
            if let Err(err) = res {
                log::debug!("Model share stream task failed during drain: {err}");
            }
        }
        Ok(())
    }

    async fn handle_stream(
        self: Arc<Self>,
        connection: RoomConnection,
        peer_id: String,
        mut send: RoomSendStream,
        mut recv: RoomRecvStream,
        cancel: CancellationToken,
        transport_gate: Option<Arc<TransportExecutionGate>>,
    ) -> Result<()> {
        let req: ShareStreamReq = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(()),
            req = room_recv_limited(&mut recv, 64 * 1024) => req?,
        };
        let host = self.host()?;
        match req {
            ShareStreamReq::Redeem {
                share_id,
                redeem_secret,
                consumer_name,
            } => {
                use sha2::{Digest, Sha256};
                let secret_hash: [u8; 32] = Sha256::digest(redeem_secret.as_bytes()).into();
                let mutation_lock = self.share_mutation_lock(&share_id);
                let committed = {
                    let _commit = mutation_lock.lock().await;
                    let outcome = self
                        .configuration
                        .redeem_model_share(
                            share_id.clone(),
                            secret_hash,
                            peer_id.clone(),
                            consumer_name.trim().to_owned(),
                            now_ms(),
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                    match outcome {
                        RedeemOutcome::Redeemed(record) => {
                            let state = {
                                let mut map = self.provider_states.lock().unwrap();
                                map.entry(record.share_id.clone())
                                    .or_insert_with(|| ShareRuntimeState::from_record(&record))
                                    .clone()
                            };
                            state.sync_from_record(&record);
                            self.expiry_wake.notify_one();
                            self.notify_ui();
                            Ok(state)
                        }
                        RedeemOutcome::Denied(reason) => Err(reason),
                    }
                };
                match committed {
                    Ok(state) => {
                        let routes = self.provider_member_routes(&host, &peer_id).await?;
                        let resp = match state.grant(default_host_name()) {
                            Ok(grant) => RedeemWireResp::Ok {
                                share_id,
                                grant,
                                routes,
                            },
                            Err(reason) => RedeemWireResp::Denied {
                                reason: match reason {
                                    TerminalReason::Revoked => "model share has been revoked",
                                    TerminalReason::Expired => "model share has expired",
                                }
                                .into(),
                            },
                        };
                        room_send(&mut send, &resp).await?;
                        let _ = send.finish();
                    }
                    Err(reason) => {
                        room_send(
                            &mut send,
                            &RedeemWireResp::Denied {
                                reason: reason.to_owned(),
                            },
                        )
                        .await?;
                        let _ = send.finish();
                    }
                }
                Ok(())
            }
            ShareStreamReq::Leave { share_id } => {
                if let Some(state) = self.ensure_provider_state(&share_id).await?
                    && state.authorize_peer(&peer_id).is_ok()
                {
                    let _ = self
                        .configuration
                        .touch_model_share_last_seen(share_id, now_ms())
                        .await;
                    self.notify_ui();
                }
                room_send(&mut send, &()).await?;
                let _ = send.finish();
                Ok(())
            }
            ShareStreamReq::Events { share_id } => {
                self.serve_events_stream(host, connection, peer_id, share_id, send, recv, cancel)
                    .await
            }
            ShareStreamReq::OpenChannel { share_id, channel } => {
                let Some(state) = self.ensure_provider_state(&share_id).await? else {
                    room_send(
                        &mut send,
                        &OpenChannelResp::Denied {
                            reason: "share not found".into(),
                        },
                    )
                    .await?;
                    let _ = send.finish();
                    return Ok(());
                };
                if let Err(reason) = state.authorize_peer(&peer_id) {
                    let msg = match reason {
                        TerminalReason::Revoked => "model share revoked",
                        TerminalReason::Expired => "model share expired",
                    };
                    room_send(&mut send, &OpenChannelResp::Denied { reason: msg.into() }).await?;
                    let _ = send.finish();
                    return Ok(());
                }
                let Some(handler) = host.root_stream_handler(channel.as_root_channel()) else {
                    room_send(
                        &mut send,
                        &OpenChannelResp::Denied {
                            reason: "inference handler unavailable".into(),
                        },
                    )
                    .await?;
                    let _ = send.finish();
                    return Ok(());
                };
                // Send Ok without send.finish() so the peer preserves bidirectional EOF cancel semantics.
                room_send(&mut send, &OpenChannelResp::Ok).await?;
                let _conn_guard = state.register_connection(connection);
                let (_channel_guard, stream_cancel) = state.register_channel(&cancel);
                let lease: Arc<dyn ModelShareLease> = Arc::new(ArcShareLease {
                    service: self,
                    state,
                    transport_gate,
                });
                let peer = RootStreamPeer::ModelShare {
                    share_id: share_id.clone(),
                    lease,
                };
                let stream: RootStream = Box::new(join(recv, send));
                handler(peer, stream, stream_cancel).await;
                Ok(())
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn push_member_routes(
        &self,
        host: &Host,
        peer_id: &str,
        send: &mut RoomSendStream,
        recv: &mut RoomRecvStream,
        stream_id: u64,
        announced_version: Option<u64>,
        force: bool,
        last_sent_routes: &mut Option<RoomRoutes>,
    ) -> Result<RoutePushOutcome> {
        let next_routes = match self.provider_member_routes(host, peer_id).await {
            Ok(routes) => routes,
            Err(error) => {
                log::warn!("Failed to mint member routes for model share peer {peer_id}: {error}");
                return Ok(RoutePushOutcome::MintFailed);
            }
        };
        if !force && last_sent_routes.as_ref() == Some(&next_routes) {
            if let Some(version) = announced_version {
                self.grants.record_routes_delivered(version, stream_id);
            }
            return Ok(RoutePushOutcome::Unchanged);
        }
        room_send(
            send,
            &ShareEvent::Routes {
                routes: next_routes.clone(),
            },
        )
        .await?;
        let ack =
            tokio::time::timeout(ROUTE_ACK_TIMEOUT, room_recv_limited::<_, ()>(recv, 16)).await;
        if ack.is_err() || matches!(ack, Ok(Err(_))) {
            return Ok(RoutePushOutcome::AckFailed);
        }
        if let Some(version) = announced_version {
            self.grants.record_routes_delivered(version, stream_id);
        }
        *last_sent_routes = Some(next_routes);
        Ok(RoutePushOutcome::Delivered)
    }

    #[allow(clippy::too_many_arguments)]
    async fn serve_events_stream(
        &self,
        host: Arc<Host>,
        connection: RoomConnection,
        peer_id: String,
        share_id: String,
        mut send: RoomSendStream,
        mut recv: RoomRecvStream,
        cancel: CancellationToken,
    ) -> Result<()> {
        let Some(state) = self.ensure_provider_state(&share_id).await? else {
            let _ = room_send(
                &mut send,
                &ShareEvent::Revoked {
                    reason: TerminalReason::Revoked,
                },
            )
            .await;
            let _ = tokio::time::timeout(
                REVOKED_ACK_TIMEOUT,
                room_recv_limited::<_, ()>(&mut recv, 16),
            )
            .await;
            let _ = send.finish();
            return Ok(());
        };

        // Subscribe before reading the initial snapshot so updates during handshake are never missed.
        let mut share_changes = state.snapshots.subscribe();
        let mut route_changes = self.grants.subscribe();
        let mut host_relays = host.subscribe_room_relays();
        share_changes.borrow_and_update();
        let initial_route_version = *route_changes.borrow_and_update();
        let _ = *host_relays.borrow_and_update();

        let initial = match state.authorize_peer(&peer_id) {
            Ok(()) => state.snapshot_event(default_host_name()),
            Err(reason) => ShareEvent::Revoked { reason },
        };
        room_send(&mut send, &initial).await?;
        let ack_timeout = if matches!(initial, ShareEvent::Revoked { .. }) {
            REVOKED_ACK_TIMEOUT
        } else {
            ROUTE_ACK_TIMEOUT
        };
        let initial_ack =
            tokio::time::timeout(ack_timeout, room_recv_limited::<_, ()>(&mut recv, 16)).await;
        if matches!(initial, ShareEvent::Revoked { .. }) {
            let _ = send.finish();
            connection.close(0u32.into(), b"share ended");
            return Ok(());
        }
        if initial_ack.is_err() || matches!(initial_ack, Ok(Err(_))) {
            return Ok(());
        }

        let _conn_guard = state.register_connection(connection.clone());
        let _events_guard =
            state.register_events(self.self_weak.get().cloned().unwrap_or_default());
        let stream_guard = self.grants.enter_v2_stream();
        let _ = self
            .configuration
            .touch_model_share_last_seen(share_id.clone(), now_ms())
            .await;
        self.notify_ui();

        let mut grant_tick = tokio::time::interval(GRANT_REFRESH_CHECK_INTERVAL);
        grant_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let _ = grant_tick.tick().await;
        let mut last_sent_routes: Option<RoomRoutes> = None;

        // Always sync current member routes on initial Events attach so reconnecting consumers
        // refresh stale relay grants immediately without waiting for the next route change.
        if matches!(
            self.push_member_routes(
                &host,
                &peer_id,
                &mut send,
                &mut recv,
                stream_guard.stream_id,
                Some(initial_route_version),
                true,
                &mut last_sent_routes,
            )
            .await?,
            RoutePushOutcome::AckFailed
        ) {
            let _ = self
                .configuration
                .touch_model_share_last_seen(share_id, now_ms())
                .await;
            return Ok(());
        }

        let result: Result<()> = async {
            loop {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => break,
                    changed = share_changes.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        share_changes.borrow_and_update();
                        let event = state.snapshot_event(default_host_name());
                        let is_terminal = matches!(event, ShareEvent::Revoked { .. });
                        room_send(&mut send, &event).await?;
                        let wait = if is_terminal { REVOKED_ACK_TIMEOUT } else { ROUTE_ACK_TIMEOUT };
                        let ack = tokio::time::timeout(wait, room_recv_limited::<_, ()>(&mut recv, 16)).await;
                        if is_terminal {
                            let _ = send.finish();
                            connection.close(0u32.into(), b"share revoked");
                            break;
                        }
                        if ack.is_err() || matches!(ack, Ok(Err(_))) {
                            break;
                        }
                    }
                    changed = route_changes.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let version = *route_changes.borrow_and_update();
                        if matches!(
                            self.push_member_routes(
                                &host,
                                &peer_id,
                                &mut send,
                                &mut recv,
                                stream_guard.stream_id,
                                Some(version),
                                true,
                                &mut last_sent_routes,
                            )
                            .await?,
                            RoutePushOutcome::AckFailed
                        ) {
                            break;
                        }
                    }
                    changed = host_relays.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let _ = *host_relays.borrow_and_update();
                        if matches!(
                            self.push_member_routes(
                                &host,
                                &peer_id,
                                &mut send,
                                &mut recv,
                                stream_guard.stream_id,
                                None,
                                false,
                                &mut last_sent_routes,
                            )
                            .await?,
                            RoutePushOutcome::AckFailed
                        ) {
                            break;
                        }
                    }
                    _ = grant_tick.tick() => {
                        if matches!(
                            self.push_member_routes(
                                &host,
                                &peer_id,
                                &mut send,
                                &mut recv,
                                stream_guard.stream_id,
                                None,
                                false,
                                &mut last_sent_routes,
                            )
                            .await?,
                            RoutePushOutcome::AckFailed
                        ) {
                            break;
                        }
                    }
                }
            }
            Ok(())
        }
        .await;

        let _ = self
            .configuration
            .touch_model_share_last_seen(share_id, now_ms())
            .await;
        result
    }

    // -------------------------------------------------------------------------
    // Consumer source lifecycle
    // -------------------------------------------------------------------------

    fn register_consumer_source(self: &Arc<Self>, record: ModelShareSourceRecord) {
        let source_id = record.source_id.clone();
        let initial_status = match record.state {
            ModelShareSourceState::Pending => ConnectionStatus::Connecting,
            ModelShareSourceState::Active | ModelShareSourceState::Exhausted => {
                if record.expires_at_ms.is_some_and(|exp| exp <= now_ms()) {
                    ConnectionStatus::Expired
                } else if routes_grants_all_expired(&record.routes, now_ms() / 1000) {
                    ConnectionStatus::RouteExpired
                } else {
                    ConnectionStatus::Connecting
                }
            }
            ModelShareSourceState::Revoked => ConnectionStatus::Revoked,
            ModelShareSourceState::Expired => ConnectionStatus::Expired,
        };
        let mut sources = self.consumer_sources.lock().unwrap();
        if let Some(existing) = sources.get(&source_id) {
            let wake = {
                let mut guard = existing.lock().unwrap();
                let had_healthy_link = guard.link.as_ref().is_some_and(|l| l.is_healthy());
                guard.record = record.clone();
                if record.state.follows_provider() && !had_healthy_link {
                    guard.status = initial_status;
                }
                guard.wake.clone()
            };
            drop(sources);
            wake.notify_one();
            if record.state.follows_provider() {
                self.ensure_consumer_task(&source_id);
            }
            return;
        }
        let runtime = Arc::new(Mutex::new(ConsumerSourceRuntime {
            record: record.clone(),
            status: initial_status,
            link: None,
            wake: Arc::new(Notify::new()),
            stop: self.stop.child_token(),
        }));
        sources.insert(source_id.clone(), runtime);
        drop(sources);
        if record.state.follows_provider() {
            self.ensure_consumer_task(&source_id);
        }
    }

    fn ensure_consumer_task(self: &Arc<Self>, source_id: &str) {
        let mut tasks = self.consumer_tasks.lock().unwrap();
        if let Some(handle) = tasks.get(source_id)
            && !handle.is_finished()
        {
            return;
        }
        let service = self.clone();
        let id = source_id.to_owned();
        let handle = tokio::spawn(async move {
            service.follow_consumer_source(id).await;
        });
        tasks.insert(source_id.to_owned(), handle);
    }

    async fn load_consumer_identity(&self, key_file: &str) -> Result<DeviceIdentity> {
        validate_key_file_name(key_file).map_err(|e| e.to_string())?;
        let path = self.root.join(key_file);
        tokio::task::spawn_blocking(move || DeviceIdentity::load_or_create(&path))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.into())
    }

    async fn drop_consumer_link_now(runtime: &Arc<Mutex<ConsumerSourceRuntime>>) {
        let old_link = {
            let mut guard = runtime.lock().unwrap();
            guard.link.take()
        };
        if let Some(link) = old_link {
            link.closing.store(true, Ordering::Release);
            link.cancel_catalog_streams();
            link.connection.close(0u32.into(), b"reconnecting");
            link.endpoint.close().await;
        }
    }

    async fn follow_consumer_source(self: Arc<Self>, source_id: String) {
        enum FollowStep {
            Run {
                record: Box<ModelShareSourceRecord>,
                link: Arc<ConsumerLink>,
            },
            WaitWake,
            WaitBackoff,
            Exit,
        }

        let Some(runtime) = self
            .consumer_sources
            .lock()
            .unwrap()
            .get(&source_id)
            .cloned()
        else {
            return;
        };
        let (stop, wake) = {
            let guard = runtime.lock().unwrap();
            (guard.stop.clone(), guard.wake.clone())
        };
        let rebind_lock = self.consumer_rebind_lock(&source_id);
        let mut backoff = Duration::from_secs(1);

        loop {
            if stop.is_cancelled() {
                break;
            }

            // Perform DB read, state checks, and link reuse/swap/dial inside rebind_lock,
            // then always release rebind_lock before sleeping or waiting on wake.
            let step = {
                let _rebind = tokio::select! {
                    biased;
                    () = stop.cancelled() => break,
                    guard = rebind_lock.lock() => guard,
                };
                if stop.is_cancelled() {
                    break;
                }
                match self
                    .configuration
                    .get_model_share_source(source_id.clone())
                    .await
                {
                    Ok(None) => {
                        Self::drop_consumer_link_now(&runtime).await;
                        FollowStep::Exit
                    }
                    Err(error) => {
                        log::warn!(
                            "Failed to read model share source {source_id} from SQLite: {error}"
                        );
                        FollowStep::WaitBackoff
                    }
                    Ok(Some(record)) => {
                        runtime.lock().unwrap().record = record.clone();
                        match record.state {
                            ModelShareSourceState::Revoked => {
                                Self::drop_consumer_link_now(&runtime).await;
                                runtime.lock().unwrap().status = ConnectionStatus::Revoked;
                                self.notify_ui();
                                FollowStep::Exit
                            }
                            ModelShareSourceState::Expired => {
                                Self::drop_consumer_link_now(&runtime).await;
                                runtime.lock().unwrap().status = ConnectionStatus::Expired;
                                self.notify_ui();
                                FollowStep::Exit
                            }
                            ModelShareSourceState::Pending => FollowStep::WaitWake,
                            ModelShareSourceState::Active | ModelShareSourceState::Exhausted => {
                                let now = now_ms();
                                if record.expires_at_ms.is_some_and(|exp| exp <= now) {
                                    // Cached expiry elapsed while offline; display Expired locally without writing
                                    // a terminal DB state so a provider-side extension can still sync on reconnect.
                                    runtime.lock().unwrap().status = ConnectionStatus::Expired;
                                    self.notify_ui();
                                }
                                if routes_grants_all_expired(&record.routes, now / 1000) {
                                    Self::drop_consumer_link_now(&runtime).await;
                                    runtime.lock().unwrap().status = ConnectionStatus::RouteExpired;
                                    self.notify_ui();
                                    FollowStep::WaitWake
                                } else {
                                    let existing = runtime.lock().unwrap().link.clone();
                                    let dialed = if let Some(link) = existing
                                        && link.is_healthy()
                                    {
                                        if !Self::link_needs_planned_rotation(&link, &record.routes)
                                        {
                                            Ok(link)
                                        } else if let Ok(_drain_guard) =
                                            link.in_flight.clone().try_write_owned()
                                        {
                                            link.closing.store(true, Ordering::Release);
                                            link.cancel_catalog_streams();
                                            runtime.lock().unwrap().link = None;
                                            link.connection.close(0u32.into(), b"planned rotation");
                                            link.endpoint.close().await;
                                            match self.dial_consumer_link(&record).await {
                                                Ok(new_link) => {
                                                    runtime.lock().unwrap().link =
                                                        Some(new_link.clone());
                                                    Ok(new_link)
                                                }
                                                Err(err) => Err(err),
                                            }
                                        } else {
                                            // A new execution arrived before the drain lock; keep
                                            // this healthy link live and re-enter Events so rotation
                                            // completes once streams drain.
                                            Ok(link)
                                        }
                                    } else {
                                        Self::drop_consumer_link_now(&runtime).await;
                                        match self.dial_consumer_link(&record).await {
                                            Ok(new_link) => {
                                                runtime.lock().unwrap().link =
                                                    Some(new_link.clone());
                                                Ok(new_link)
                                            }
                                            Err(err) => Err(err),
                                        }
                                    };
                                    match dialed {
                                        Ok(link) => FollowStep::Run {
                                            record: Box::new(record),
                                            link,
                                        },
                                        Err(error) => {
                                            log::debug!(
                                                "Model share source {} dial failed: {}",
                                                source_id,
                                                error
                                            );
                                            let next_status = if routes_have_only_expired_relays(
                                                &record.routes,
                                                now_ms() / 1000,
                                            ) {
                                                ConnectionStatus::RouteExpired
                                            } else if record
                                                .expires_at_ms
                                                .is_some_and(|exp| exp <= now_ms())
                                            {
                                                ConnectionStatus::Expired
                                            } else {
                                                ConnectionStatus::Offline
                                            };
                                            runtime.lock().unwrap().status = next_status;
                                            self.notify_ui();
                                            if next_status == ConnectionStatus::RouteExpired {
                                                FollowStep::WaitWake
                                            } else {
                                                FollowStep::WaitBackoff
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            };

            let (record, link) = match step {
                FollowStep::Exit => break,
                FollowStep::WaitWake => {
                    tokio::select! {
                        () = stop.cancelled() => break,
                        () = wake.notified() => {
                            backoff = Duration::from_secs(1);
                            continue;
                        }
                    }
                }
                FollowStep::WaitBackoff => {
                    tokio::select! {
                        () = stop.cancelled() => break,
                        () = wake.notified() => {
                            backoff = Duration::from_secs(1);
                            continue;
                        }
                        () = tokio::time::sleep(backoff) => {
                            backoff = (backoff * 2).min(Duration::from_secs(30));
                            continue;
                        }
                    }
                }
                FollowStep::Run { record, link } => (*record, link),
            };

            let event_outcome = self
                .run_consumer_events(&source_id, &record, &runtime, &link, &stop)
                .await;
            match event_outcome {
                ConsumerEventsOutcome::Terminal => break,
                ConsumerEventsOutcome::PlannedRotate => {
                    backoff = Duration::from_secs(1);
                    continue;
                }
                ConsumerEventsOutcome::Disconnected => {
                    {
                        let _rebind = tokio::select! {
                            biased;
                            () = stop.cancelled() => break,
                            guard = rebind_lock.lock() => guard,
                        };
                        let same_link = runtime
                            .lock()
                            .unwrap()
                            .link
                            .as_ref()
                            .is_some_and(|cur| Arc::ptr_eq(cur, &link));
                        if same_link {
                            Self::drop_consumer_link_now(&runtime).await;
                        }
                        {
                            let mut guard = runtime.lock().unwrap();
                            if guard.record.state.follows_provider() && guard.link.is_none() {
                                guard.status = if guard
                                    .record
                                    .expires_at_ms
                                    .is_some_and(|exp| exp <= now_ms())
                                {
                                    ConnectionStatus::Expired
                                } else {
                                    ConnectionStatus::Offline
                                };
                            }
                        }
                    }
                    self.notify_ui();
                    tokio::select! {
                        () = stop.cancelled() => break,
                        () = wake.notified() => {
                            backoff = Duration::from_secs(1);
                        }
                        () = tokio::time::sleep(backoff) => {
                            backoff = (backoff * 2).min(Duration::from_secs(30));
                        }
                    }
                }
            }
        }
        Self::drop_consumer_link_now(&runtime).await;
    }

    async fn dial_consumer_link(
        &self,
        record: &ModelShareSourceRecord,
    ) -> Result<Arc<ConsumerLink>> {
        let identity = self.load_consumer_identity(&record.key_file).await?;
        let local_peer = identity.public_key();
        let endpoint = PeerEndpoint::bind_room(&identity, &record.routes).await?;
        let connection = match endpoint
            .connect_routes_alpn(
                &record.provider_peer_id,
                &record.routes,
                MODEL_SHARE_ALPN_V1,
            )
            .await
        {
            Ok(conn) => conn,
            Err(err) => {
                endpoint.close().await;
                return Err(err);
            }
        };
        let generation = self.next_link_generation.fetch_add(1, Ordering::Relaxed);
        Ok(Arc::new(ConsumerLink {
            generation,
            routes: record.routes.clone(),
            local_peer,
            endpoint,
            connection,
            in_flight: Arc::new(RwLock::new(())),
            in_flight_drained: Arc::new(Notify::new()),
            catalog_cancels: Mutex::new(Vec::new()),
            closing: AtomicBool::new(false),
        }))
    }

    async fn run_consumer_events(
        &self,
        source_id: &str,
        record: &ModelShareSourceRecord,
        runtime: &Arc<Mutex<ConsumerSourceRuntime>>,
        link: &Arc<ConsumerLink>,
        stop: &CancellationToken,
    ) -> ConsumerEventsOutcome {
        let opened = tokio::select! {
            biased;
            () = stop.cancelled() => return ConsumerEventsOutcome::Terminal,
            res = link.connection.open_bi() => match res {
                Ok(pair) => pair,
                Err(_) => return ConsumerEventsOutcome::Disconnected,
            }
        };
        let (mut send, recv) = opened;
        if room_send(
            &mut send,
            &ShareStreamReq::Events {
                share_id: record.share_id.clone(),
            },
        )
        .await
        .is_err()
        {
            return ConsumerEventsOutcome::Disconnected;
        }

        let mut online_announced = false;
        let mut pending_rotate = {
            let latest_routes = runtime.lock().unwrap().record.routes.clone();
            Self::link_needs_planned_rotation(link, &latest_routes)
        };
        // Keep the in-flight frame reader pinned across drain wakeups: room_recv is not
        // cancel-safe because it reads a u32 length prefix before the frame body.
        let mut next_event = Box::pin(next_share_event(recv));
        loop {
            let drained_fut = link.in_flight_drained.notified();
            tokio::pin!(drained_fut);
            drained_fut.as_mut().enable();
            if pending_rotate && link.in_flight.try_write().is_ok() {
                return ConsumerEventsOutcome::PlannedRotate;
            }

            let event: ShareEvent = tokio::select! {
                biased;
                () = stop.cancelled() => return ConsumerEventsOutcome::Terminal,
                () = &mut drained_fut, if pending_rotate => {
                    if link.in_flight.try_write().is_ok() {
                        return ConsumerEventsOutcome::PlannedRotate;
                    }
                    continue;
                }
                (next_recv, ev) = &mut next_event => {
                    let ev = match ev {
                        Ok(ev) => ev,
                        Err(_) => return ConsumerEventsOutcome::Disconnected,
                    };
                    next_event = Box::pin(next_share_event(next_recv));
                    ev
                }
            };
            match event {
                ShareEvent::Snapshot(grant) => {
                    let updated = match self
                        .configuration
                        .sync_model_share_source(source_id.to_owned(), grant, None, now_ms())
                        .await
                    {
                        Ok(Some(updated)) => updated,
                        Ok(None) => return ConsumerEventsOutcome::Terminal,
                        Err(error) => {
                            log::warn!(
                                "Failed to persist model share snapshot for {source_id}: {error}"
                            );
                            return ConsumerEventsOutcome::Disconnected;
                        }
                    };
                    let active = updated.state == ModelShareSourceState::Active;
                    {
                        let mut guard = runtime.lock().unwrap();
                        guard.record = updated;
                        guard.status = ConnectionStatus::Online;
                    }
                    if room_send(&mut send, &()).await.is_err() {
                        return ConsumerEventsOutcome::Disconnected;
                    }
                    if active && !online_announced {
                        let _ = self.online_tx.send(format!("share:{source_id}"));
                    }
                    online_announced = active;
                    self.notify_ui();
                }
                ShareEvent::Routes { routes } => {
                    if let Err(error) = routes.validate_member(&link.local_peer) {
                        log::warn!("Rejected invalid member routes for {source_id}: {error}");
                        return ConsumerEventsOutcome::Disconnected;
                    }
                    if let Err(error) = self
                        .configuration
                        .update_model_share_source_routes(
                            source_id.to_owned(),
                            routes.clone(),
                            now_ms(),
                        )
                        .await
                    {
                        log::warn!("Failed to persist member routes for {source_id}: {error}");
                        return ConsumerEventsOutcome::Disconnected;
                    }
                    {
                        runtime.lock().unwrap().record.routes = routes.clone();
                    }
                    if room_send(&mut send, &()).await.is_err() {
                        return ConsumerEventsOutcome::Disconnected;
                    }
                    if Self::link_needs_planned_rotation(link, &routes) {
                        pending_rotate = true;
                    }
                }
                ShareEvent::Revoked { reason } => {
                    let terminal = match reason {
                        TerminalReason::Revoked => ModelShareSourceState::Revoked,
                        TerminalReason::Expired => ModelShareSourceState::Expired,
                    };
                    if let Err(error) = self
                        .configuration
                        .mark_model_share_source_terminal(source_id.to_owned(), terminal, now_ms())
                        .await
                    {
                        log::warn!("Failed to persist terminal state for {source_id}: {error}");
                        return ConsumerEventsOutcome::Disconnected;
                    }
                    let _ = room_send(&mut send, &()).await;
                    let _ = send.finish();
                    {
                        let mut guard = runtime.lock().unwrap();
                        guard.record.state = terminal;
                        guard.status = match reason {
                            TerminalReason::Revoked => ConnectionStatus::Revoked,
                            TerminalReason::Expired => ConnectionStatus::Expired,
                        };
                    }
                    self.notify_ui();
                    return ConsumerEventsOutcome::Terminal;
                }
            }
        }
    }

    fn link_needs_planned_rotation(link: &ConsumerLink, latest_routes: &RoomRoutes) -> bool {
        if !link.routes.same_route_endpoints(latest_routes) || !link.is_healthy() {
            return true;
        }
        let Ok(next_relays) = PeerEndpoint::room_relays(latest_routes) else {
            return false;
        };
        let now_secs = now_ms() / 1000;
        link.endpoint.grant_needs_rotation(now_secs, &next_relays)
            || (routes_need_rotation(&link.routes, now_secs)
                && !routes_need_rotation(latest_routes, now_secs))
    }

    async fn dial_and_redeem(
        identity: &DeviceIdentity,
        invite: &ModelShareInvite,
    ) -> Result<RedeemWireResp> {
        let bootstrap_ep = PeerEndpoint::bind_room(identity, &invite.routes).await?;
        let res: Result<RedeemWireResp> = async {
            let conn = bootstrap_ep
                .connect_routes_alpn(
                    &invite.provider_peer_id,
                    &invite.routes,
                    MODEL_SHARE_ALPN_V1,
                )
                .await?;
            let (mut send, mut recv) = conn.open_bi().await?;
            room_send(
                &mut send,
                &ShareStreamReq::Redeem {
                    share_id: invite.share_id.clone(),
                    redeem_secret: invite.redeem_secret.clone(),
                    consumer_name: default_host_name(),
                },
            )
            .await?;
            let _ = send.finish();
            let resp: RedeemWireResp = room_recv(&mut recv).await?;
            conn.close(0u32.into(), b"redeemed");
            Ok(resp)
        }
        .await;
        // Close bootstrap endpoint carrying short-lived invite grant before returning.
        bootstrap_ep.close().await;
        res
    }
}

async fn next_share_event(mut recv: RoomRecvStream) -> (RoomRecvStream, Result<ShareEvent>) {
    let event = room_recv::<_, ShareEvent>(&mut recv).await;
    (recv, event)
}

enum ConsumerEventsOutcome {
    Terminal,
    PlannedRotate,
    Disconnected,
}

impl RootRouter for ModelShareService {
    fn peers(&self) -> Vec<PeerRootSummary> {
        self.consumer_sources
            .lock()
            .unwrap()
            .values()
            .filter_map(|rt| {
                let guard = rt.lock().unwrap();
                if guard.record.state != ModelShareSourceState::Active {
                    return None;
                }
                Some(PeerRootSummary {
                    root_id: format!("share:{}", guard.record.source_id),
                    name: guard.record.provider_name.clone(),
                    online: guard.status == ConnectionStatus::Online,
                    underlying_root_id: Some(guard.record.provider_root_id.clone()),
                })
            })
            .collect()
    }

    fn subscribe_online(&self) -> Option<broadcast::Receiver<String>> {
        Some(self.online_tx.subscribe())
    }

    fn call<'a>(
        &'a self,
        _root: &'a str,
        _endpoint: &'a str,
        _method: &'a str,
        _input: Value,
        _attachments: Attachments,
        _mutation: Option<Uuid>,
    ) -> BoxFuture<'a, std::result::Result<Value, RootCallError>> {
        Box::pin(async {
            Err(RootCallError::Rejected(
                "cross-root RPC is not permitted on model share sources".into(),
            ))
        })
    }

    fn open_stream<'a>(
        &'a self,
        root: &'a str,
        channel: &'a str,
    ) -> BoxFuture<'a, std::result::Result<RootStream, RootCallError>> {
        Box::pin(async move {
            let Some(source_id) = root.strip_prefix("share:") else {
                return Err(RootCallError::Unavailable(format!(
                    "invalid model share route '{root}'"
                )));
            };
            let (wire_channel, is_catalog) = match channel {
                MODEL_CHANNEL_NAME => (ShareChannel::Model, false),
                MODEL_CATALOG_CHANNEL_NAME => (ShareChannel::Model, true),
                EXTERNAL_CHANNEL_NAME => (ShareChannel::External, false),
                other => {
                    return Err(RootCallError::Rejected(format!(
                        "channel '{other}' is not permitted on model share sources"
                    )));
                }
            };
            let runtime = self
                .consumer_sources
                .lock()
                .unwrap()
                .get(source_id)
                .cloned()
                .ok_or_else(|| {
                    RootCallError::Unavailable(format!(
                        "model share source '{source_id}' not found"
                    ))
                })?;
            let (share_id, link) = {
                let guard = runtime.lock().unwrap();
                if guard.record.state == ModelShareSourceState::Exhausted {
                    return Err(RootCallError::Rejected(
                        "model share token budget exhausted".into(),
                    ));
                }
                if guard.record.state != ModelShareSourceState::Active {
                    return Err(RootCallError::Rejected(
                        "model share source is no longer active".into(),
                    ));
                }
                if guard
                    .record
                    .expires_at_ms
                    .is_some_and(|exp| exp <= now_ms())
                {
                    return Err(RootCallError::Rejected("model share has expired".into()));
                }
                let link = guard.link.clone().ok_or_else(|| {
                    RootCallError::Unavailable("model share provider is offline".into())
                })?;
                (guard.record.share_id.clone(), link)
            };
            if link.closing.load(Ordering::Acquire) {
                return Err(RootCallError::Unavailable(
                    "model share connection is rotating".into(),
                ));
            }
            let permit = if is_catalog {
                None
            } else {
                Some(InFlightPermit {
                    guard: Some(link.in_flight.clone().read_owned().await),
                    drained: link.in_flight_drained.clone(),
                })
            };
            if link.closing.load(Ordering::Acquire) {
                return Err(RootCallError::Unavailable(
                    "model share connection is rotating".into(),
                ));
            }
            let (mut send, mut recv) = link
                .connection
                .open_bi()
                .await
                .map_err(|e| RootCallError::Unavailable(e.to_string()))?;
            room_send(
                &mut send,
                &ShareStreamReq::OpenChannel {
                    share_id,
                    channel: wire_channel,
                },
            )
            .await
            .map_err(|e| RootCallError::Unavailable(e.to_string()))?;
            match room_recv_limited::<_, OpenChannelResp>(&mut recv, 16 * 1024)
                .await
                .map_err(|e| RootCallError::Unavailable(e.to_string()))?
            {
                OpenChannelResp::Ok => {
                    let cancel = if is_catalog {
                        Some(link.register_catalog_cancel())
                    } else {
                        None
                    };
                    Ok(Box::new(GuardedStream {
                        inner: join(recv, send),
                        _permit: permit,
                        cancel,
                    }) as RootStream)
                }
                OpenChannelResp::Denied { reason } => Err(RootCallError::Rejected(reason)),
            }
        })
    }
}

impl ModelShareNetwork for ModelShareService {
    fn list(&self) -> BoxFuture<'_, std::result::Result<ModelSharesSnapshot, String>> {
        Box::pin(async move {
            let now = now_ms();
            let shares = self
                .configuration
                .list_model_shares()
                .await
                .map_err(|e| e.to_string())?
                .iter()
                .map(|r| self.share_to_summary(r, now))
                .collect();
            let same_server = self.directory_root_ids();
            let db_sources = self
                .configuration
                .list_model_share_sources()
                .await
                .map_err(|e| e.to_string())?;
            let runtime_statuses: HashMap<String, ConnectionStatus> = self
                .consumer_sources
                .lock()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.lock().unwrap().status))
                .collect();
            let sources = db_sources
                .iter()
                .map(|record| {
                    let status = runtime_statuses.get(&record.source_id).copied().unwrap_or(
                        match record.state {
                            ModelShareSourceState::Pending => ConnectionStatus::Connecting,
                            ModelShareSourceState::Active | ModelShareSourceState::Exhausted => {
                                ConnectionStatus::Offline
                            }
                            ModelShareSourceState::Revoked => ConnectionStatus::Revoked,
                            ModelShareSourceState::Expired => ConnectionStatus::Expired,
                        },
                    );
                    self.source_to_summary(record, status, &same_server)
                })
                .collect();
            Ok(ModelSharesSnapshot { shares, sources })
        })
    }

    fn subscribe(&self) -> watch::Receiver<u64> {
        self.ui_changes.subscribe()
    }

    fn create_invite(
        &self,
        mut input: CreateModelShareInput,
    ) -> BoxFuture<'_, std::result::Result<(ModelShareSummary, ModelShareUriDelivery), String>>
    {
        Box::pin(async move {
            let host = self.host().map_err(|e| e.to_string())?;
            input.scope.normalize();
            let now = now_ms();
            let ttl_secs = input
                .invite_ttl_secs
                .unwrap_or(DEFAULT_INVITE_TTL_SECS)
                .clamp(60, ROOM_INVITE_GRANT_MAX_TTL_SECS);
            let invite_expires_at_ms = now
                .checked_add(ttl_secs.saturating_mul(1000))
                .ok_or("invite expiry overflow")?;
            if input.grant_expires_at_ms.is_some_and(|exp| exp <= now) {
                return Err("grantExpiresAtMs must be in the future".into());
            }
            let note = match input.note {
                Some(raw) => validate_share_note(&raw)
                    .map_err(|e| e.to_string())?
                    .to_owned(),
                None => String::new(),
            };
            let (routes, direct_only) = self
                .provider_invite_routes(&host, invite_expires_at_ms)
                .await
                .map_err(|e| e.to_string())?;
            let summary = summarize_scope(&input.scope);
            let (ticket, uri) = ModelShareInvite::issue(
                host.device_identity(),
                None,
                default_host_name(),
                host.root_id().to_owned(),
                (!note.is_empty()).then(|| note.clone()),
                summary,
                routes,
                invite_expires_at_ms,
                input.grant_expires_at_ms,
                input.token_limit,
                0,
                now,
            )
            .map_err(|e| e.to_string())?;
            let mutation_lock = self.share_mutation_lock(&ticket.share_id);
            let record = {
                let _commit = mutation_lock.lock().await;
                let record = self
                    .configuration
                    .create_model_share(NewModelShare {
                        share_id: ticket.share_id.clone(),
                        secret_hash: ticket.secret_hash(),
                        scope: input.scope,
                        note,
                        invite_expires_at_ms,
                        grant_expires_at_ms: input.grant_expires_at_ms,
                        token_limit: input.token_limit,
                        created_at_ms: now,
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                self.provider_states.lock().unwrap().insert(
                    record.share_id.clone(),
                    ShareRuntimeState::from_record(&record),
                );
                self.expiry_wake.notify_one();
                self.notify_ui();
                record
            };
            let summary = self.share_to_summary(&record, now);
            let delivery = ModelShareUriDelivery {
                share_id: record.share_id,
                uri,
                invite_expires_at_ms,
                direct_only,
            };
            Ok((summary, delivery))
        })
    }

    fn reissue_invite(
        &self,
        input: ReissueModelShareInput,
    ) -> BoxFuture<'_, std::result::Result<(ModelShareSummary, ModelShareUriDelivery), String>>
    {
        Box::pin(async move {
            let host = self.host().map_err(|e| e.to_string())?;
            let existing = self
                .configuration
                .get_model_share(input.share_id.clone())
                .await
                .map_err(|e| e.to_string())?
                .ok_or("model share not found")?;
            let now = now_ms();
            if existing.is_revoked() {
                return Err("cannot reissue invite for a revoked model share".into());
            }
            if existing.grant_expires_at_ms.is_some_and(|exp| exp <= now) {
                return Err("cannot reissue invite for an expired model share".into());
            }
            let ttl_secs = input
                .invite_ttl_secs
                .unwrap_or(DEFAULT_INVITE_TTL_SECS)
                .clamp(60, ROOM_INVITE_GRANT_MAX_TTL_SECS);
            let invite_expires_at_ms = now
                .checked_add(ttl_secs.saturating_mul(1000))
                .ok_or("invite expiry overflow")?;
            let (routes, direct_only) = self
                .provider_invite_routes(&host, invite_expires_at_ms)
                .await
                .map_err(|e| e.to_string())?;
            let (ticket, uri) = ModelShareInvite::issue(
                host.device_identity(),
                Some(existing.share_id.clone()),
                default_host_name(),
                host.root_id().to_owned(),
                (!existing.note.is_empty()).then(|| existing.note.clone()),
                summarize_scope(&existing.scope),
                routes,
                invite_expires_at_ms,
                existing.grant_expires_at_ms,
                existing.token_limit,
                existing.tokens_used,
                now,
            )
            .map_err(|e| e.to_string())?;
            let mutation_lock = self.share_mutation_lock(&existing.share_id);
            let record = {
                let _commit = mutation_lock.lock().await;
                let record = self
                    .configuration
                    .reissue_model_share_invite(
                        existing.share_id.clone(),
                        ticket.secret_hash(),
                        invite_expires_at_ms,
                        now,
                    )
                    .await
                    .map_err(|e| e.to_string())?
                    .ok_or("model share not found")?;
                let state = {
                    let mut map = self.provider_states.lock().unwrap();
                    map.entry(record.share_id.clone())
                        .or_insert_with(|| ShareRuntimeState::from_record(&record))
                        .clone()
                };
                state.sync_from_record(&record);
                self.expiry_wake.notify_one();
                self.notify_ui();
                record
            };
            let summary = self.share_to_summary(&record, now);
            let delivery = ModelShareUriDelivery {
                share_id: record.share_id,
                uri,
                invite_expires_at_ms,
                direct_only,
            };
            Ok((summary, delivery))
        })
    }

    fn update_share(
        &self,
        input: UpdateModelShareInput,
    ) -> BoxFuture<'_, std::result::Result<ModelShareSummary, String>> {
        Box::pin(async move {
            let now = now_ms();
            if input.token_limit == Some(Some(0)) {
                return Err("tokenLimit must be positive".into());
            }
            if let Some(Some(exp)) = input.grant_expires_at_ms
                && exp <= now
            {
                return Err("grantExpiresAtMs must be in the future".into());
            }
            let note = match input.note {
                Some(raw) => Some(
                    validate_share_note(&raw)
                        .map_err(|e| e.to_string())?
                        .to_owned(),
                ),
                None => None,
            };
            let mutation_lock = self.share_mutation_lock(&input.share_id);
            let record = {
                let _commit = mutation_lock.lock().await;
                let record = self
                    .configuration
                    .update_model_share(
                        input.share_id.clone(),
                        input.scope,
                        note,
                        input.grant_expires_at_ms,
                        input.token_limit,
                        now,
                    )
                    .await
                    .map_err(|e| e.to_string())?
                    .ok_or("model share not found")?;
                let state = {
                    let mut map = self.provider_states.lock().unwrap();
                    map.entry(record.share_id.clone())
                        .or_insert_with(|| ShareRuntimeState::from_record(&record))
                        .clone()
                };
                state.sync_from_record(&record);
                self.expiry_wake.notify_one();
                self.notify_ui();
                record
            };
            Ok(self.share_to_summary(&record, now))
        })
    }

    fn revoke_share(&self, share_id: String) -> BoxFuture<'_, std::result::Result<bool, String>> {
        Box::pin(async move {
            let now = now_ms();
            let mutation_lock = self.share_mutation_lock(&share_id);
            let (revoked, conns) = {
                let _commit = mutation_lock.lock().await;
                let revoked = self
                    .configuration
                    .revoke_model_share(share_id.clone(), now)
                    .await
                    .map_err(|e| e.to_string())?;
                let conns = if let Some(state) = self
                    .ensure_provider_state(&share_id)
                    .await
                    .map_err(|e| e.to_string())?
                {
                    state.cancel_all_and_mark_revoked()
                } else {
                    Vec::new()
                };
                self.expiry_wake.notify_one();
                self.notify_ui();
                (revoked, conns)
            };
            if !conns.is_empty() {
                tokio::spawn(async move {
                    tokio::time::sleep(REVOKED_ACK_TIMEOUT).await;
                    for conn in conns {
                        conn.close(0u32.into(), b"share revoked");
                    }
                });
            }
            Ok(revoked)
        })
    }

    fn preview(
        &self,
        uri: String,
    ) -> BoxFuture<'_, std::result::Result<ModelSharePreview, String>> {
        Box::pin(async move {
            let invite = ModelShareInvite::parse_allow_expired(&uri).map_err(|e| e.to_string())?;
            let now = now_ms();
            let local_root_id = self.host().map(|h| h.root_id().to_owned()).ok();
            let is_self = local_root_id.as_deref() == Some(invite.provider_root_id.as_str());
            let existing = self
                .configuration
                .find_model_share_source_by_provider_share(
                    invite.provider_peer_id.clone(),
                    invite.share_id.clone(),
                )
                .await
                .map_err(|e| e.to_string())?;
            let same_server = self.directory_root_ids();
            Ok(ModelSharePreview {
                share_id: invite.share_id.clone(),
                provider_name: invite.provider_name.clone(),
                provider_root_id: invite.provider_root_id.clone(),
                provider_peer_id: invite.provider_peer_id.clone(),
                note: invite.note.clone(),
                scope_summary: to_ui_scope_summary(&invite.scope_summary),
                invite_expires_at_ms: invite.invite_expires_at_ms,
                grant_expires_at_ms: invite.grant_expires_at_ms,
                token_limit: invite.token_limit,
                tokens_used: invite.tokens_used,
                expired: invite.is_expired_at(now),
                is_self,
                existing_source_id: existing.map(|r| r.source_id),
                also_in_same_server: same_server.contains(&invite.provider_root_id),
            })
        })
    }

    fn connect(
        &self,
        uri: String,
        expected_share_id: Option<String>,
    ) -> BoxFuture<'_, std::result::Result<ModelShareSourceSummary, String>> {
        Box::pin(async move {
            let now = now_ms();
            let invite = ModelShareInvite::parse(&uri, now).map_err(|e| e.to_string())?;
            if let Some(expected) = expected_share_id.as_deref()
                && expected != invite.share_id
            {
                return Err("model share ticket does not match expected shareId".into());
            }
            if let Ok(host) = self.host()
                && host.root_id() == invite.provider_root_id
            {
                return Err("cannot connect a model share issued by this same Host".into());
            }

            // Persist pending source + stable key_file BEFORE touching the network so retries
            // after crashes or lost responses reuse the exact same Ed25519 identity.
            let pending = self
                .configuration
                .begin_connect_model_share_source(BeginConnectModelShareSource {
                    provider_peer_id: invite.provider_peer_id.clone(),
                    share_id: invite.share_id.clone(),
                    provider_root_id: invite.provider_root_id.clone(),
                    provider_name: invite.provider_name.clone(),
                    note: invite.note.clone().unwrap_or_default(),
                    routes: invite.routes.clone(),
                    scope_summary: invite.scope_summary.clone(),
                    expires_at_ms: invite.grant_expires_at_ms,
                    token_limit: invite.token_limit,
                    tokens_used: invite.tokens_used,
                    now_ms: now,
                })
                .await
                .map_err(|e| e.to_string())?;

            let rebind_lock = self.consumer_rebind_lock(&pending.source_id);
            let _rebind = rebind_lock.lock().await;

            let current = self
                .configuration
                .get_model_share_source(pending.source_id.clone())
                .await
                .map_err(|e| e.to_string())?
                .ok_or("model share source removed concurrently")?;
            if current.state == ModelShareSourceState::Revoked {
                return Err("model share source was revoked".into());
            }

            let identity = self
                .load_consumer_identity(&current.key_file)
                .await
                .map_err(|e| e.to_string())?;
            let local_pub = identity.public_key();

            let existing_rt = self
                .consumer_sources
                .lock()
                .unwrap()
                .get(&pending.source_id)
                .cloned();
            let existing_healthy_link = existing_rt.as_ref().and_then(|rt| {
                let guard = rt.lock().unwrap();
                guard.link.as_ref().filter(|l| l.is_healthy()).cloned()
            });

            let mut reused_link = false;
            let redeem_res: Result<RedeemWireResp> = if let Some(link) = existing_healthy_link {
                let via_existing: Result<RedeemWireResp> = async {
                    let (mut send, mut recv) = link.connection.open_bi().await?;
                    room_send(
                        &mut send,
                        &ShareStreamReq::Redeem {
                            share_id: invite.share_id.clone(),
                            redeem_secret: invite.redeem_secret.clone(),
                            consumer_name: default_host_name(),
                        },
                    )
                    .await?;
                    let _ = send.finish();
                    room_recv(&mut recv).await
                }
                .await;
                match via_existing {
                    Ok(resp) => {
                        reused_link = true;
                        Ok(resp)
                    }
                    Err(_) => {
                        if let Some(rt) = &existing_rt {
                            Self::drop_consumer_link_now(rt).await;
                        }
                        Self::dial_and_redeem(&identity, &invite).await
                    }
                }
            } else {
                if let Some(rt) = &existing_rt {
                    Self::drop_consumer_link_now(rt).await;
                }
                Self::dial_and_redeem(&identity, &invite).await
            };

            let (grant, routes) = match redeem_res.map_err(|e| e.to_string())? {
                RedeemWireResp::Ok {
                    share_id,
                    grant,
                    routes,
                } => {
                    if share_id != invite.share_id {
                        return Err("provider returned mismatched shareId".into());
                    }
                    routes
                        .validate_member(&local_pub)
                        .map_err(|e| format!("provider returned invalid member routes: {e}"))?;
                    (grant, routes)
                }
                RedeemWireResp::Denied { reason } => return Err(reason),
            };
            let active = self
                .configuration
                .sync_model_share_source(pending.source_id.clone(), grant, Some(routes), now_ms())
                .await
                .map_err(|e| e.to_string())?
                .ok_or("model share source removed concurrently")?;

            let service = self
                .self_weak
                .get()
                .and_then(Weak::upgrade)
                .ok_or("model share service shut down")?;
            service.register_consumer_source(active.clone());
            service.notify_ui();
            let same_server = service.directory_root_ids();
            let status = if reused_link {
                ConnectionStatus::Online
            } else {
                ConnectionStatus::Connecting
            };
            Ok(service.source_to_summary(&active, status, &same_server))
        })
    }

    fn remove_source(&self, source_id: String) -> BoxFuture<'_, std::result::Result<bool, String>> {
        Box::pin(async move {
            let rebind_lock = self.consumer_rebind_lock(&source_id);
            let _rebind = rebind_lock.lock().await;
            let runtime = self.consumer_sources.lock().unwrap().remove(&source_id);
            if let Some(rt) = &runtime {
                rt.lock().unwrap().stop.cancel();
            }
            let handle = self.consumer_tasks.lock().unwrap().remove(&source_id);
            if let Some(handle) = handle {
                let _ = handle.await;
            }
            if let Some(rt) = runtime {
                let (share_id, link) = {
                    let guard = rt.lock().unwrap();
                    (guard.record.share_id.clone(), guard.link.clone())
                };
                if let Some(link) = link {
                    let _ = tokio::time::timeout(Duration::from_secs(1), async {
                        if let Ok((mut send, mut recv)) = link.connection.open_bi().await {
                            let _ = room_send(&mut send, &ShareStreamReq::Leave { share_id }).await;
                            let _ = send.finish();
                            let _ = room_recv_limited::<_, ()>(&mut recv, 16).await;
                        }
                    })
                    .await;
                }
                Self::drop_consumer_link_now(&rt).await;
            }
            let removed_key = self
                .configuration
                .remove_model_share_source(source_id.clone())
                .await
                .map_err(|e| e.to_string())?;
            if let Some(key_file) = &removed_key
                && validate_key_file_name(key_file).is_ok()
            {
                let path = self.root.join(key_file);
                match tokio::task::spawn_blocking(move || std::fs::remove_file(&path)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) if err.kind() == io::ErrorKind::NotFound => {}
                    Ok(Err(err)) => {
                        log::warn!("Failed to remove model share key file {key_file}: {err}");
                    }
                    Err(err) => {
                        log::warn!("Key file cleanup task failed for {key_file}: {err}");
                    }
                }
            }
            self.consumer_rebind_locks
                .lock()
                .unwrap()
                .remove(&source_id);
            self.notify_ui();
            Ok(removed_key.is_some())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::configuration::policy::{ExternalAgentShareScope, ModelShareScope};
    use maka_event_log::root::{RootNamespaces, RootOwner};
    use std::sync::atomic::AtomicUsize;

    async fn test_config_store() -> (tempfile::TempDir, Arc<ConfigurationStore>, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let root_clone = root.clone();
        let owner = tokio::task::spawn_blocking(move || {
            let ns = RootNamespaces {
                ownership: root_clone.with_file_name("owners"),
                control: root_clone.with_file_name("control"),
            };
            RootOwner::create(&root_clone, &ns).unwrap()
        })
        .await
        .unwrap();
        let config = Arc::new(ConfigurationStore::for_root(Arc::new(owner)).await.unwrap());
        (dir, config, root)
    }

    #[tokio::test]
    async fn bootstrap_retries_transient_failures_until_both_tables_load() {
        let (_dir, config, root) = test_config_store().await;
        let now = now_ms();
        let scope = ShareScope {
            models: ModelShareScope::All,
            external_agents: ExternalAgentShareScope::None,
        };
        let share_id = Uuid::new_v4().to_string();
        config
            .create_model_share(NewModelShare {
                share_id: share_id.clone(),
                scope: scope.clone(),
                note: "retry-share".into(),
                secret_hash: [0x11u8; 32],
                invite_expires_at_ms: now + 60_000,
                grant_expires_at_ms: None,
                token_limit: None,
                created_at_ms: now,
            })
            .await
            .unwrap();
        let pending = config
            .begin_connect_model_share_source(BeginConnectModelShareSource {
                provider_peer_id: DeviceIdentity::generate().unwrap().public_key().to_string(),
                share_id: Uuid::new_v4().to_string(),
                provider_root_id: "bb".repeat(32),
                provider_name: "Peer".into(),
                note: "retry-source".into(),
                routes: RoomRoutes {
                    relays: Vec::new(),
                    direct_addrs: vec!["127.0.0.1:4242".parse().unwrap()],
                },
                scope_summary: summarize_scope(&scope),
                expires_at_ms: None,
                token_limit: None,
                tokens_used: 0,
                now_ms: now,
            })
            .await
            .unwrap();

        let service = ModelShareService::new(config.clone(), root, RoomGrantSource::default());
        let share_calls = Arc::new(AtomicUsize::new(0));
        let source_calls = Arc::new(AtomicUsize::new(0));
        let sc = share_calls.clone();
        let src_c = source_calls.clone();
        let cfg_shares = config.clone();
        let cfg_sources = config.clone();

        let loaded = service
            .bootstrap_with_retry(
                move || {
                    let attempt = sc.fetch_add(1, Ordering::SeqCst);
                    let cfg = cfg_shares.clone();
                    async move {
                        if attempt == 0 {
                            return Err("sqlite busy".into());
                        }
                        cfg.list_model_shares().await.map_err(|e| e.to_string())
                    }
                },
                move || {
                    let attempt = src_c.fetch_add(1, Ordering::SeqCst);
                    let cfg = cfg_sources.clone();
                    async move {
                        if attempt < 2 {
                            return Err("sqlite busy".into());
                        }
                        cfg.list_model_share_sources()
                            .await
                            .map_err(|e| e.to_string())
                    }
                },
                Duration::from_millis(5),
            )
            .await;

        assert!(loaded);
        assert_eq!(share_calls.load(Ordering::SeqCst), 2);
        assert_eq!(source_calls.load(Ordering::SeqCst), 3);
        assert!(
            service
                .provider_states
                .lock()
                .unwrap()
                .contains_key(&share_id)
        );
        assert!(
            service
                .consumer_sources
                .lock()
                .unwrap()
                .contains_key(&pending.source_id)
        );

        // Cancellation must abort bootstrap retries cleanly.
        service.stop();
        let aborted = service
            .bootstrap_with_retry(
                || async { Err("still busy".into()) },
                || async { Err("still busy".into()) },
                Duration::from_millis(5),
            )
            .await;
        assert!(!aborted);
        service.shutdown().await;
    }

    const EXPIRY_TTL: Duration = Duration::from_secs(DEFAULT_INVITE_TTL_SECS);

    fn expiry_clock(now: u64) -> impl Fn() -> u64 {
        let start = tokio::time::Instant::now();
        move || now + start.elapsed().as_millis() as u64
    }

    #[tokio::test]
    async fn ensure_provider_state_wakes_expiry_loop_on_demand_load() {
        let (_dir, config, root) = test_config_store().await;
        let now = now_ms();
        let share_id = Uuid::new_v4().to_string();
        config
            .create_model_share(NewModelShare {
                share_id: share_id.clone(),
                scope: ShareScope {
                    models: ModelShareScope::All,
                    external_agents: ExternalAgentShareScope::None,
                },
                note: "on-demand-expiry".into(),
                secret_hash: [0x22u8; 32],
                invite_expires_at_ms: now + EXPIRY_TTL.as_millis() as u64,
                grant_expires_at_ms: None,
                token_limit: None,
                created_at_ms: now,
            })
            .await
            .unwrap();

        let service = ModelShareService::new(config, root, RoomGrantSource::default());
        let mut ui_rx = service.ui_changes.subscribe();
        tokio::join!(
            biased;
            service.expiry_loop(expiry_clock(now)),
            async {
                let state = service
                    .ensure_provider_state(&share_id)
                    .await
                    .unwrap()
                    .expect("persisted share must load on demand");
                assert!(!state.inner.lock().unwrap().invite_expired_notified);

                tokio::time::pause();
                tokio::time::sleep(EXPIRY_TTL).await;
                tokio::time::timeout(Duration::from_secs(3), ui_rx.changed())
                    .await
                    .expect("expiry_loop must wake when ensure_provider_state loads a persisted share")
                    .unwrap();
                assert!(state.inner.lock().unwrap().invite_expired_notified);
                service.stop();
            }
        );
    }

    #[tokio::test]
    async fn provider_grant_expires_and_cancels_while_sources_bootstrap_is_retrying() {
        let (_dir, config, root) = test_config_store().await;
        let now = now_ms();
        let share_id = Uuid::new_v4().to_string();
        let secret_hash = [0x33u8; 32];
        config
            .create_model_share(NewModelShare {
                share_id: share_id.clone(),
                scope: ShareScope {
                    models: ModelShareScope::All,
                    external_agents: ExternalAgentShareScope::None,
                },
                note: "expiring-while-sources-retry".into(),
                secret_hash,
                invite_expires_at_ms: now + 60_000,
                grant_expires_at_ms: Some(now + EXPIRY_TTL.as_millis() as u64),
                token_limit: None,
                created_at_ms: now,
            })
            .await
            .unwrap();
        let consumer_peer = DeviceIdentity::generate().unwrap().public_key().to_string();
        let redeemed = config
            .redeem_model_share(
                share_id.clone(),
                secret_hash,
                consumer_peer,
                "Consumer".into(),
                now,
            )
            .await
            .unwrap();
        assert!(matches!(redeemed, RedeemOutcome::Redeemed(_)));

        let service = ModelShareService::new(config.clone(), root, RoomGrantSource::default());
        let (attempt, mut source_attempts) = watch::channel(());
        let bg = {
            let svc = service.clone();
            tokio::spawn(async move {
                let _ = tokio::join!(
                    svc.bootstrap_with_retry(
                        move || {
                            let cfg = config.clone();
                            async move { cfg.list_model_shares().await.map_err(|e| e.to_string()) }
                        },
                        move || {
                            attempt.send_replace(());
                            async move { Err("sources table still busy".into()) }
                        },
                        Duration::from_millis(20),
                    ),
                    svc.expiry_loop(expiry_clock(now)),
                );
            })
        };

        tokio::time::timeout(Duration::from_secs(2), source_attempts.changed())
            .await
            .expect("sources bootstrap must start")
            .unwrap();
        let state = service
            .provider_states
            .lock()
            .unwrap()
            .get(&share_id)
            .cloned()
            .expect("shares table must load even while sources table retries");

        let lease = ArcShareLease {
            service: service.clone(),
            state: state.clone(),
            transport_gate: None,
        };
        let exec_guard = lease
            .register_execution(
                ShareTarget::Model {
                    connection_id: "c1".into(),
                    model_id: "m1".into(),
                },
                CancellationToken::new(),
            )
            .expect("register active execution before expiry");

        tokio::time::pause();
        tokio::time::timeout(Duration::from_secs(3), source_attempts.changed())
            .await
            .expect("sources bootstrap must retry while the execution is active")
            .unwrap();
        assert!(!exec_guard.token().is_cancelled());
        tokio::time::advance(EXPIRY_TTL).await;
        tokio::time::timeout(Duration::from_secs(3), exec_guard.token().cancelled())
            .await
            .expect("expiry_loop must cancel active execution on time while sources retry");
        assert!(state.inner.lock().unwrap().grant_expired_notified);

        drop(exec_guard);
        service.stop();
        bg.await.unwrap();
    }
}
