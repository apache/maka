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

use crate::owner::{
    Owner,
    joined_rooms::{RoomReceiver, SpaceBridgeCommand, SpaceBridgeTx, WakeSource},
};
use crate::seat::AgentSeat;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use maka_agent_api::contract::{
    RoomSpaceActInput, RoomSpaceActOutput, RoomSpaceConnectFrame, RoomSpaceConnectInput,
    RoomSpaceObserveInput, RoomSpaceObserveOutput, RoomSpaceSendInput, RoomSpaceSendOutput,
};
use maka_agent_state::room::{
    RoomStore,
    core::{AgentRemoval, AgentTarget},
};
use maka_event_log::{CommitTopic, RootStore, root_store::RootSubscription};
use maka_host_runtime::application::Context;
use maka_js_runtime::plugin::{Limits, Module, Vm};
use maka_packages::Package;
use maka_plugin_core::{
    package::{RoomSpaceCapability, RoomSpaceSummary, RoomSpaceUiRuntime},
    space_web::{is_community_space_package, normalize_space_asset_path, split_web_entry_root},
};
use maka_room_runtime::{
    ActionResult, Authority, CHAT_PACKAGE, CapabilityLease, Observation, Principal, SeatAction,
    SeatEvent, SeatEventBatch, SeatId, SeatSession, SpaceBinding, SpaceId,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        Arc, Mutex, RwLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const MAX_DATAGRAM_QUEUE_LEN: usize = 64;

/// Bounded drop-oldest binary queue for 60Hz datagrams.
#[derive(Clone)]
pub struct DatagramTx(async_channel::Sender<Vec<u8>>);

pub struct DatagramRx(async_channel::Receiver<Vec<u8>>);

pub fn datagram_channel() -> (DatagramTx, DatagramRx) {
    let (tx, rx) = async_channel::bounded(MAX_DATAGRAM_QUEUE_LEN);
    (DatagramTx(tx), DatagramRx(rx))
}

impl DatagramTx {
    pub fn send(&self, bytes: Vec<u8>) -> bool {
        self.0.force_send(bytes).is_ok()
    }

    pub fn is_closed(&self) -> bool {
        self.0.is_closed()
    }

    pub fn close(&self) {
        self.0.close();
    }
}

impl DatagramRx {
    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        self.0.recv().await.ok()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceSeatDescriptor {
    pub seat_id: String,
    pub actor_id: String,
    pub member_id: String,
    pub display_name: String,
    pub kind: String,
}

/// Multiple of 3 bytes (1.5 MiB) so non-final base64 chunks contain no `=` padding
/// and can be concatenated directly without decode/re-encode memory amplification.
pub const SPACE_ASSET_CHUNK_BYTES: usize = 3 * 512 * 1024;

fn connected_ui_source(ui_runtime: RoomSpaceUiRuntime, ui_source: String) -> String {
    match ui_runtime {
        RoomSpaceUiRuntime::Nsh => ui_source,
        RoomSpaceUiRuntime::Webview => String::new(),
    }
}

pub fn build_asset_frames(
    path: &str,
    bytes: &[u8],
    sha256_hex: &str,
    chunk_size: usize,
) -> Vec<RoomSpaceConnectFrame> {
    let chunk_size = chunk_size.max(1);
    if bytes.is_empty() {
        return vec![RoomSpaceConnectFrame::Asset {
            path: path.to_owned(),
            sha256: sha256_hex.to_owned(),
            data: String::new(),
            chunk_index: 0,
            chunk_count: 1,
        }];
    }
    let chunk_count = bytes.len().div_ceil(chunk_size) as u32;
    bytes
        .chunks(chunk_size)
        .enumerate()
        .map(|(idx, chunk)| RoomSpaceConnectFrame::Asset {
            path: path.to_owned(),
            sha256: sha256_hex.to_owned(),
            data: BASE64.encode(chunk),
            chunk_index: idx as u32,
            chunk_count,
        })
        .collect()
}

#[derive(Clone, Debug)]
pub struct ResolvedSpaceAssets {
    pub package_revision: String,
    pub summary: RoomSpaceSummary,
    pub host_source: String,
    pub ui_bytes: Vec<u8>,
    pub ui_sha256: [u8; 32],
    pub ui_runtime: RoomSpaceUiRuntime,
    pub ui_entry: String,
    pub ui_assets: Arc<BTreeMap<String, Arc<[u8]>>>,
    pub ui_asset_hashes: Arc<BTreeMap<String, [u8; 32]>>,
    pub ui_assets_by_sha256: Arc<HashMap<[u8; 32], Arc<[u8]>>>,
    pub is_community: bool,
}

impl ResolvedSpaceAssets {
    pub fn content_hash_hex(&self) -> String {
        hex::encode(self.ui_sha256)
    }

    pub fn capabilities_strings(&self) -> Vec<String> {
        self.summary
            .capabilities
            .iter()
            .map(|cap| match cap {
                RoomSpaceCapability::Reliable => "reliable".into(),
                RoomSpaceCapability::Datagram => "datagram".into(),
                RoomSpaceCapability::Bulk => "bulk".into(),
                RoomSpaceCapability::Media => "media".into(),
            })
            .collect()
    }
}

#[derive(Clone, Debug)]
pub struct SpaceUiMetadata {
    pub ui_bytes: Vec<u8>,
    pub ui_sha256: [u8; 32],
    pub ui_runtime: RoomSpaceUiRuntime,
    pub ui_entry: String,
    pub ui_asset_hashes: BTreeMap<String, [u8; 32]>,
    pub is_community: bool,
    pub display_name: String,
    pub capabilities: Vec<String>,
}

struct Subscriber {
    id: u64,
    seat_id: String,
    owns_seat: bool,
    reliable: Option<mpsc::UnboundedSender<Value>>,
    datagram: Option<DatagramTx>,
}

impl Subscriber {
    fn is_dead(&self) -> bool {
        self.reliable.as_ref().is_none_or(|tx| tx.is_closed())
            && self.datagram.as_ref().is_none_or(|tx| tx.is_closed())
    }
}

pub struct SpaceSeatConnection {
    pub seat: SpaceSeatDescriptor,
    pub ui_bytes: Vec<u8>,
    pub ui_sha256: [u8; 32],
    pub ui_runtime: RoomSpaceUiRuntime,
    pub ui_entry: String,
    pub ui_assets: Arc<BTreeMap<String, Arc<[u8]>>>,
    pub ui_asset_hashes: Arc<BTreeMap<String, [u8; 32]>>,
    pub is_community: bool,
    pub display_name: String,
    pub capabilities: Vec<String>,
    pub reliable_rx: Option<mpsc::UnboundedReceiver<Value>>,
    pub datagram_rx: Option<DatagramRx>,
    instance: Arc<SpaceInstance>,
    sub_id: u64,
    owns_seat: bool,
    closed: bool,
}

impl SpaceSeatConnection {
    pub async fn retired(&self) {
        self.instance.retired.cancelled().await;
    }

    pub async fn send_message(&self, message: Value) -> Result<(), String> {
        let kind = message
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "ready" | "observe" => {
                if let Some(snap) = self.instance.observe_raw(&self.seat.seat_id).await? {
                    self.instance.push_reliable_to_sub(self.sub_id, snap);
                }
                Ok(())
            }
            "action" => {
                let request_id = message
                    .get("requestId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let action = message
                    .get("action")
                    .and_then(Value::as_str)
                    .ok_or("action name is required")?
                    .to_owned();
                let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
                let turn = message
                    .get("turn")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let reply = self
                    .instance
                    .act_raw(&self.seat, request_id, action, params, turn)
                    .await?;
                self.instance.push_reliable_to_sub(self.sub_id, reply);
                Ok(())
            }
            _ => Err(format!("Unsupported space message type: {kind}")),
        }
    }

    pub async fn send_datagram(&self, bytes: Vec<u8>) -> Result<(), String> {
        self.instance.datagram_raw(&self.seat.seat_id, bytes).await
    }

    pub async fn close(mut self) {
        let should_leave =
            self.instance
                .remove_subscriber(self.sub_id, &self.seat.seat_id, self.owns_seat);
        if should_leave {
            let _ = self.instance.leave_if_unowned(&self.seat.seat_id).await;
        }
        self.closed = true;
    }
}

impl Drop for SpaceSeatConnection {
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        let should_leave =
            self.instance
                .remove_subscriber(self.sub_id, &self.seat.seat_id, self.owns_seat);
        if should_leave
            && !self.instance.is_retired()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let instance = self.instance.clone();
            let seat_id = self.seat.seat_id.clone();
            handle.spawn(async move {
                let _ = instance.leave_if_unowned(&seat_id).await;
            });
        }
    }
}

pub struct AudienceCounter(Arc<SpaceInstance>);

impl AudienceCounter {
    pub fn report(&self, count: u64) {
        *self.0.audience.lock().unwrap() = Some(count);
    }
}

impl Drop for AudienceCounter {
    fn drop(&mut self) {
        *self.0.audience.lock().unwrap() = None;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpaceWake {
    pub space_id: String,
    pub seat_id: String,
    pub session: String,
    pub event: Option<String>,
}

#[derive(Clone)]
struct AgentRouteBinding {
    principal: Principal,
    target: AgentTarget,
    removal: AgentRemoval,
}

impl AgentRouteBinding {
    fn removed(&self) -> Result<bool, String> {
        self.removal.has_changed().map_err(|e| e.to_string())
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct SeatJoinId(u64);

struct JoinedSeat {
    join_id: SeatJoinId,
    route: Option<AgentRouteBinding>,
    pending_events: SeatEventBatch,
}

#[derive(Clone)]
struct SpaceMonitor {
    rooms: RoomStore,
    room_deactivated: maka_event_log::SessionSubscription,
    space_changed: maka_event_log::SessionSubscription,
}

pub struct SpaceInstance {
    room_id: String,
    hub: Weak<RoomSpaceHub>,
    monitor: Option<SpaceMonitor>,
    pub media: Option<maka_room_media::MediaHub>,
    audience: Mutex<Option<u64>>,
    binding: SpaceBinding,
    assets: Arc<ResolvedSpaceAssets>,
    vm: Vm,
    module: Module,
    export_path: Vec<String>,
    policy: Option<tokio::sync::watch::Sender<Value>>,
    has_datagram: bool,
    retired: CancellationToken,
    call_lock: AsyncMutex<()>,
    next_sub_id: AtomicU64,
    next_join_id: AtomicU64,
    subscribers: Mutex<Vec<Subscriber>>,
    seats: Mutex<HashMap<String, JoinedSeat>>,
}

impl Drop for SpaceInstance {
    fn drop(&mut self) {
        self.retired.cancel();
        self.vm.terminate("space instance dropped");
    }
}

async fn run_policy(
    host: Module,
    source: String,
    namespace: String,
    mut params: tokio::sync::watch::Receiver<Value>,
) -> Result<(), maka_js_runtime::plugin::Error> {
    use std::time::Duration;
    let vm = Vm::pure(Limits::default())?;
    let policy = vm.load("space-policy.mjs".into(), source)?;
    policy.ready().await?;
    let sample = format!("{namespace}.__makaBinaryTick");
    let tick = format!("{namespace}.__makaPolicyTick");
    let mut clock = tokio::time::interval(Duration::from_secs_f64(1.0 / 60.0));
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut action = Vec::new();
    params.mark_changed();
    loop {
        clock.tick().await;
        if params.has_changed().unwrap_or(false) {
            let next = params.borrow_and_update().clone();
            policy
                .call(
                    vec![namespace.clone(), "__makaSetPolicyParams".into()],
                    vec![next],
                )
                .await?;
        }
        let slice = Duration::from_millis(4);
        let state = host.call_binary_with_slice(&sample, action, slice).await?;
        action = policy.call_binary_with_slice(&tick, state, slice).await?;
    }
}

impl SpaceInstance {
    async fn start(
        room_id: &str,
        binding: SpaceBinding,
        assets: Arc<ResolvedSpaceAssets>,
        hub: Weak<RoomSpaceHub>,
        monitor: Option<SpaceMonitor>,
    ) -> Result<Arc<Self>, String> {
        let vm = Vm::pure(Limits::default()).map_err(|e| format!("space VM failed: {e}"))?;
        let module_name = format!("{}:{}.js", binding.package.as_str(), binding.entry);
        let module = vm
            .load(module_name, assets.host_source.clone())
            .map_err(|e| format!("space module load failed: {e}"))?;
        module
            .ready()
            .await
            .map_err(|e| format!("space module init failed: {e}"))?;

        let init_payload = json!({
            "roomId": room_id,
            "spaceId": binding.id.as_str(),
            "config": binding.config,
        });
        let (export_path, init_result): (Vec<String>, _) = match module
            .call(
                vec!["default".into(), "__makaHostCall".into()],
                vec![json!("init"), init_payload.clone()],
            )
            .await
        {
            Ok(val) => (vec!["default".into(), "__makaHostCall".into()], val),
            Err(_) => {
                let val = module
                    .call(
                        vec!["space".into(), "__makaHostCall".into()],
                        vec![json!("init"), init_payload],
                    )
                    .await
                    .map_err(|e| {
                        format!(
                            "space module must export default or named 'space' via defineSpace(): {e}"
                        )
                    })?;
                (vec!["space".into(), "__makaHostCall".into()], val)
            }
        };

        let has_datagram = init_result
            .get("hasDatagram")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let retired = CancellationToken::new();
        let policy = init_result.get("policyParams").map(|params| {
            let (tx, rx) = tokio::sync::watch::channel(params.clone());
            let source = assets.host_source.clone();
            let namespace = export_path[0].clone();
            let host = module.clone();
            let stop = retired.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = stop.cancelled() => {},
                    result = run_policy(host, source, namespace, rx) => {
                        if let Err(error) = result {
                            tracing::warn!(%error, "Space policy disabled");
                        }
                    }
                }
            });
            tx
        });

        Ok(Arc::new(Self {
            binding,
            media: assets
                .summary
                .capabilities
                .contains(&RoomSpaceCapability::Media)
                .then(maka_room_media::MediaHub::default),
            assets,
            vm,
            module,
            export_path,
            has_datagram,
            retired,
            policy,
            call_lock: AsyncMutex::new(()),
            audience: Mutex::new(None),
            next_sub_id: AtomicU64::new(1),
            next_join_id: AtomicU64::new(1),
            subscribers: Mutex::new(Vec::new()),
            room_id: room_id.to_owned(),
            hub,
            monitor,
            seats: Mutex::new(HashMap::new()),
        }))
    }

    pub fn start_audience(self: &Arc<Self>) -> Result<AudienceCounter, &'static str> {
        let mut count = self.audience.lock().unwrap();
        if count.is_some() {
            return Err("Space is already publishing");
        }
        *count = Some(0);
        Ok(AudienceCounter(self.clone()))
    }

    pub fn audience_count(&self) -> Option<u64> {
        *self.audience.lock().unwrap()
    }

    fn with_audience(mut snapshot: Value, count: Option<u64>) -> Value {
        if let (Some(fields), Some(count)) = (snapshot.as_object_mut(), count) {
            fields.insert("audienceCount".into(), count.into());
        }
        snapshot
    }

    pub fn ui_metadata(&self) -> SpaceUiMetadata {
        SpaceUiMetadata {
            ui_bytes: self.assets.ui_bytes.clone(),
            ui_sha256: self.assets.ui_sha256,
            ui_runtime: self.assets.ui_runtime,
            ui_entry: self.assets.ui_entry.clone(),
            ui_asset_hashes: self.assets.ui_asset_hashes.as_ref().clone(),
            is_community: self.assets.is_community,
            display_name: self.assets.summary.display_name.clone(),
            capabilities: self.assets.capabilities_strings(),
        }
    }

    pub fn retire(&self) {
        self.retired.cancel();
        let mut subs = self.subscribers.lock().unwrap();
        for sub in subs.drain(..) {
            if let Some(dg) = sub.datagram {
                dg.close();
            }
        }
        self.vm.terminate("space instance retired");
    }

    pub fn is_retired(&self) -> bool {
        self.retired.is_cancelled() || self.vm.is_terminated()
    }

    pub async fn retired(&self) {
        self.retired.cancelled().await;
    }

    fn mount_changed(&self) -> Result<bool, String> {
        let Some(monitor) = &self.monitor else {
            return Ok(false);
        };
        Ok(monitor
            .room_deactivated
            .has_changed()
            .map_err(|e| e.to_string())?
            || monitor
                .space_changed
                .has_changed()
                .map_err(|e| e.to_string())?)
    }

    async fn host_call_locked(
        &self,
        _guard: &tokio::sync::MutexGuard<'_, ()>,
        op: &str,
        payload: Value,
    ) -> Result<Value, String> {
        if self.is_retired() || self.mount_changed()? {
            return Err("space instance retired".into());
        }
        let result = self
            .module
            .call(self.export_path.clone(), vec![json!(op), payload])
            .await
            .map_err(|e| format!("space host error ({op}): {e}"))?;
        if let (Some(policy), Some(params)) = (&self.policy, result.get("policyParams")) {
            policy.send_replace(params.clone());
        }
        Ok(result)
    }

    async fn host_call(&self, op: &str, payload: Value) -> Result<Value, String> {
        if self.is_retired() {
            return Err("space instance retired".into());
        }
        let guard = self.call_lock.lock().await;
        self.host_call_locked(&guard, op, payload).await
    }

    fn push_reliable_to_sub(&self, sub_id: u64, msg: Value) {
        let mut subs = self.subscribers.lock().unwrap();
        subs.retain(|s| {
            if s.id == sub_id
                && let Some(ref tx) = s.reliable
            {
                return tx.send(msg.clone()).is_ok();
            }
            !s.is_dead()
        });
    }

    async fn fan_out_envelope(&self, envelope: &Value, acting: Option<&str>) {
        self.publish_updates(envelope);
        let Some(wake) = envelope
            .get("wake")
            .and_then(Value::as_array)
            .filter(|ids| !ids.is_empty())
        else {
            return;
        };
        let (Some(monitor), Some(hub)) = (&self.monitor, self.hub.upgrade()) else {
            return;
        };
        let targets = {
            let seats = self.seats.lock().unwrap();
            let mut seen = HashSet::new();
            wake.iter()
                .filter_map(Value::as_str)
                .filter(|id| Some(*id) != acting && seen.insert(*id))
                .filter_map(|id| Some((id, seats.get(id)?.route.clone()?)))
                .collect::<Vec<_>>()
        };
        futures_util::future::join_all(targets.into_iter().map(|(id, route)| {
            let hub = &hub;
            async move {
                let binding = monitor
                    .rooms
                    .seat_target(
                        &self.room_id,
                        &self.binding.id,
                        &route.principal,
                        &route.target,
                    )
                    .await;
                match binding {
                    Ok(current) if current == self.binding && !self.is_retired() => {}
                    Ok(_) => return,
                    Err(error) => {
                        tracing::warn!(%error, seat = id, "Space wake target unavailable");
                        return;
                    }
                }
                let event = envelope
                    .get("events")
                    .and_then(|events| events.get(id))
                    .and_then(Value::as_array)
                    .and_then(|items| items.last())
                    .and_then(|item| item.get("kind"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let wake = |session| SpaceWake {
                    space_id: self.binding.id.as_str().to_owned(),
                    seat_id: id.to_owned(),
                    session,
                    event,
                };
                let result = match route.target {
                    AgentTarget::Local { session } => {
                        hub.receiver
                            .wake_space(self.room_id.clone(), WakeSource::Local, wake(session))
                            .await
                    }
                    AgentTarget::Guest { session, .. } => {
                        hub.wake_guest(route.principal.member.as_str(), wake(session))
                    }
                };
                if let Err(error) = result {
                    tracing::warn!(%error, seat = id, "Space wake delivery failed");
                }
            }
        }))
        .await;
    }

    fn enqueue_events(&self, _guard: &tokio::sync::MutexGuard<'_, ()>, envelope: &Value) {
        let Some(events) = envelope.get("events").and_then(Value::as_object) else {
            return;
        };
        let mut seats = self.seats.lock().unwrap();
        for (seat_id, list) in events {
            let (Some(seat), Some(items)) = (seats.get_mut(seat_id), list.as_array()) else {
                continue;
            };
            for item in items {
                let name = item
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("event")
                    .to_owned();
                let payload = item.get("payload").cloned().unwrap_or(Value::Null);
                seat.pending_events.push(SeatEvent { name, payload });
            }
        }
    }

    fn publish_updates(&self, envelope: &Value) {
        let mut subs = self.subscribers.lock().unwrap();
        if let Some(snapshots) = envelope.get("snapshots").and_then(Value::as_object) {
            let count = self.audience_count();
            for (seat_id, snap) in snapshots {
                for sub in subs.iter() {
                    if sub.seat_id == *seat_id
                        && let Some(ref tx) = sub.reliable
                    {
                        let _ = tx.send(Self::with_audience(snap.clone(), count));
                    }
                }
            }
        }
        if let Some(events) = envelope.get("events").and_then(Value::as_object) {
            for (seat_id, list) in events {
                if let Some(items) = list.as_array() {
                    for sub in subs.iter() {
                        if sub.seat_id == *seat_id
                            && let Some(ref tx) = sub.reliable
                        {
                            for item in items {
                                let _ = tx.send(item.clone());
                            }
                        }
                    }
                }
            }
        }
        if let Some(datagrams) = envelope.get("datagrams").and_then(Value::as_array) {
            for packet in datagrams {
                self.dispatch_datagram_packet(&subs, packet);
            }
        }
        subs.retain(|s| !s.is_dead());
    }

    fn dispatch_datagram_packet(&self, subs: &[Subscriber], packet: &Value) {
        let Some(bytes_arr) = packet.get("bytes").and_then(Value::as_array) else {
            return;
        };
        let bytes: Vec<u8> = bytes_arr
            .iter()
            .filter_map(|v| v.as_u64().map(|n| (n & 0xff) as u8))
            .collect();
        match packet.get("recipients") {
            Some(Value::String(all)) if all == "all" => {
                for sub in subs {
                    if let Some(ref tx) = sub.datagram {
                        tx.send(bytes.clone());
                    }
                }
            }
            Some(Value::Array(targets)) => {
                for target in targets.iter().filter_map(Value::as_str) {
                    for sub in subs {
                        if sub.seat_id == target
                            && let Some(ref tx) = sub.datagram
                        {
                            tx.send(bytes.clone());
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn remove_subscriber(&self, sub_id: u64, seat_id: &str, owns_seat: bool) -> bool {
        let mut subs = self.subscribers.lock().unwrap();
        subs.retain(|s| s.id != sub_id && !s.is_dead());
        owns_seat && !subs.iter().any(|s| s.owns_seat && s.seat_id == seat_id)
    }

    fn has_owning_subscriber(&self, seat_id: &str) -> bool {
        let mut subs = self.subscribers.lock().unwrap();
        subs.retain(|s| !s.is_dead());
        subs.iter().any(|s| s.owns_seat && s.seat_id == seat_id)
    }

    async fn connect_seat_channels(
        self: &Arc<Self>,
        seat: SpaceSeatDescriptor,
        want_reliable: bool,
        want_datagram: bool,
        join_seat: bool,
    ) -> Result<SpaceSeatConnection, String> {
        let (reliable_tx, reliable_rx) = if want_reliable {
            let (tx, rx) = mpsc::unbounded_channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let (datagram_tx, datagram_rx) = if want_datagram {
            let (tx, rx) = datagram_channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let sub_id = self.next_sub_id.fetch_add(1, Ordering::Relaxed);
        self.subscribers.lock().unwrap().push(Subscriber {
            id: sub_id,
            seat_id: seat.seat_id.clone(),
            owns_seat: join_seat,
            reliable: reliable_tx,
            datagram: datagram_tx,
        });

        let conn = SpaceSeatConnection {
            seat,
            ui_bytes: self.assets.ui_bytes.clone(),
            ui_sha256: self.assets.ui_sha256,
            ui_runtime: self.assets.ui_runtime,
            ui_entry: self.assets.ui_entry.clone(),
            ui_assets: Arc::clone(&self.assets.ui_assets),
            ui_asset_hashes: Arc::clone(&self.assets.ui_asset_hashes),
            is_community: self.assets.is_community,
            display_name: self.assets.summary.display_name.clone(),
            capabilities: self.assets.capabilities_strings(),
            reliable_rx,
            datagram_rx,
            instance: self.clone(),
            sub_id,
            owns_seat: join_seat,
            closed: false,
        };

        if join_seat {
            self.ensure_seat_joined(&conn.seat).await?;
        }

        Ok(conn)
    }

    pub async fn connect_seat(
        self: &Arc<Self>,
        seat: SpaceSeatDescriptor,
    ) -> Result<SpaceSeatConnection, String> {
        let wants_datagram = self
            .assets
            .summary
            .capabilities
            .contains(&RoomSpaceCapability::Datagram);
        self.connect_seat_channels(seat, true, wants_datagram, true)
            .await
    }

    pub async fn connect_reliable_seat(
        self: &Arc<Self>,
        seat: SpaceSeatDescriptor,
    ) -> Result<SpaceSeatConnection, String> {
        self.connect_seat_channels(seat, true, false, true).await
    }

    pub async fn connect_datagram_seat(
        self: &Arc<Self>,
        seat: SpaceSeatDescriptor,
    ) -> Result<SpaceSeatConnection, String> {
        self.connect_seat_channels(seat, false, true, false).await
    }

    pub async fn ensure_seat_joined(
        &self,
        seat: &SpaceSeatDescriptor,
    ) -> Result<SeatJoinId, String> {
        self.join_seat(seat, None).await
    }

    pub async fn ensure_agent_joined(
        &self,
        seat: &SpaceSeatDescriptor,
        target: AgentTarget,
        removal: AgentRemoval,
    ) -> Result<SeatJoinId, String> {
        let route = Self::agent_route(seat, target, removal)?;
        self.join_seat(seat, Some(route)).await
    }

    fn agent_route(
        seat: &SpaceSeatDescriptor,
        target: AgentTarget,
        removal: AgentRemoval,
    ) -> Result<AgentRouteBinding, String> {
        let principal = Principal {
            member: maka_room_runtime::MemberId::new(&seat.member_id)?,
            actor: maka_room_runtime::ActorId::new(&seat.actor_id)?,
        };
        Ok(AgentRouteBinding {
            principal,
            target,
            removal,
        })
    }

    async fn join_seat(
        &self,
        seat: &SpaceSeatDescriptor,
        route: Option<AgentRouteBinding>,
    ) -> Result<SeatJoinId, String> {
        let guard = self.call_lock.lock().await;
        if let Some(agent) = &route
            && agent.removed()?
        {
            return Err("Seat binding changed".into());
        }
        let envelope = self
            .host_call_locked(&guard, "join", json!({ "seat": seat }))
            .await?;
        let join_id = {
            let mut seats = self.seats.lock().unwrap();
            let next_join = || SeatJoinId(self.next_join_id.fetch_add(1, Ordering::Relaxed));
            let joined = seats
                .entry(seat.seat_id.clone())
                .or_insert_with(|| JoinedSeat {
                    join_id: next_join(),
                    route: None,
                    pending_events: SeatEventBatch::default(),
                });
            if let Some(previous) = &joined.route
                && previous.removed()?
            {
                if matches!(previous.target, AgentTarget::Guest { .. })
                    || previous
                        .removal
                        .binding_changed()
                        .map_err(|e| e.to_string())?
                {
                    joined.pending_events = SeatEventBatch::default();
                }
                joined.join_id = next_join();
            }
            joined.route = route;
            joined.join_id
        };
        self.enqueue_events(&guard, &envelope);
        drop(guard);
        self.fan_out_envelope(&envelope, None).await;
        Ok(join_id)
    }

    pub async fn observe_raw(&self, seat_id: &str) -> Result<Option<Value>, String> {
        let guard = self.call_lock.lock().await;
        self.observe_locked(&guard, seat_id).await
    }

    pub async fn observe_with_events(
        &self,
        seat_id: &str,
        join_id: SeatJoinId,
    ) -> Result<(Value, SeatEventBatch), String> {
        let guard = self.call_lock.lock().await;
        let snapshot = self
            .observe_locked(&guard, seat_id)
            .await?
            .ok_or("Seat snapshot unavailable")?;
        let events = self.take_events(seat_id, join_id)?;
        Ok((snapshot, events))
    }

    async fn observe_locked(
        &self,
        guard: &tokio::sync::MutexGuard<'_, ()>,
        seat_id: &str,
    ) -> Result<Option<Value>, String> {
        let value = self
            .host_call_locked(guard, "observe", json!({ "seatId": seat_id }))
            .await?;
        if value.is_null() {
            Ok(None)
        } else {
            Ok(Some(Self::with_audience(value, self.audience_count())))
        }
    }

    pub fn take_events(
        &self,
        seat_id: &str,
        join_id: SeatJoinId,
    ) -> Result<SeatEventBatch, String> {
        let mut seats = self.seats.lock().unwrap();
        if self.is_retired() || self.mount_changed()? {
            return Err("space instance retired".into());
        }
        let seat = seats.get_mut(seat_id).ok_or("Seat is not joined")?;
        if seat.join_id != join_id {
            return Err("Seat changed since joining".into());
        }
        if let Some(agent) = &seat.route
            && agent.removed()?
        {
            return Err("Seat binding changed".into());
        }
        Ok(std::mem::take(&mut seat.pending_events))
    }

    pub fn seated_ids(&self) -> Vec<String> {
        self.seats.lock().unwrap().keys().cloned().collect()
    }

    pub async fn act_raw(
        &self,
        seat: &SpaceSeatDescriptor,
        request_id: Option<String>,
        action: String,
        params: Value,
        turn: Option<String>,
    ) -> Result<Value, String> {
        let guard = self.call_lock.lock().await;
        let res = self
            .host_call_locked(
                &guard,
                "act",
                json!({
                    "seatId": seat.seat_id,
                    "requestId": request_id,
                    "action": action,
                    "params": params,
                    "turn": turn,
                }),
            )
            .await?;
        self.enqueue_events(&guard, &res);
        drop(guard);
        self.fan_out_envelope(&res, Some(&seat.seat_id)).await;
        Ok(res.get("reply").cloned().unwrap_or_else(|| {
            json!({
                "type": "action_result",
                "ok": false,
                "error": "missing action reply",
            })
        }))
    }

    async fn leave_locked(
        &self,
        guard: &tokio::sync::MutexGuard<'_, ()>,
        seat_id: &str,
    ) -> Result<Value, String> {
        self.seats.lock().unwrap().remove(seat_id);
        let envelope = self
            .host_call_locked(guard, "leave", json!({ "seatId": seat_id }))
            .await?;
        self.enqueue_events(guard, &envelope);
        Ok(envelope)
    }

    pub async fn leave_raw(&self, seat_id: &str) -> Result<(), String> {
        let guard = self.call_lock.lock().await;
        if self.is_retired() {
            self.seats.lock().unwrap().remove(seat_id);
            return Ok(());
        }
        let envelope = self.leave_locked(&guard, seat_id).await?;
        drop(guard);
        self.fan_out_envelope(&envelope, None).await;
        Ok(())
    }

    async fn leave_if_unowned(&self, seat_id: &str) -> Result<(), String> {
        let guard = self.call_lock.lock().await;
        if self.is_retired() || self.has_owning_subscriber(seat_id) {
            return Ok(());
        }
        let envelope = self.leave_locked(&guard, seat_id).await?;
        drop(guard);
        self.fan_out_envelope(&envelope, None).await;
        Ok(())
    }

    async fn reconcile_seats(
        &self,
        guard: tokio::sync::MutexGuard<'_, ()>,
        active_seats: &HashSet<String>,
        preserve_joins_from: Option<SeatJoinId>,
    ) {
        if self.is_retired() {
            return;
        }
        let stale: Vec<String> = {
            let seated = self.seats.lock().unwrap();
            seated
                .iter()
                .filter(|(id, seat)| {
                    !active_seats.contains(*id)
                        && preserve_joins_from.is_none_or(|first| seat.join_id < first)
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        let mut envelopes = Vec::with_capacity(stale.len());
        for seat_id in stale {
            match self.leave_locked(&guard, &seat_id).await {
                Ok(envelope) => envelopes.push(envelope),
                Err(error) => tracing::warn!(%error, seat = seat_id, "Space seat cleanup failed"),
            }
        }
        drop(guard);
        for envelope in envelopes {
            self.fan_out_envelope(&envelope, None).await;
        }
    }

    pub async fn datagram_raw(&self, seat_id: &str, bytes: Vec<u8>) -> Result<(), String> {
        // Raw binary fan-out skips V8 and JSON when the plugin omits onDatagram.
        if !self.has_datagram {
            let mut subs = self.subscribers.lock().unwrap();
            for sub in subs.iter() {
                if sub.seat_id != seat_id
                    && let Some(ref tx) = sub.datagram
                {
                    tx.send(bytes.clone());
                }
            }
            subs.retain(|s| !s.is_dead());
            return Ok(());
        }
        let payload = json!({
            "seatId": seat_id,
            "bytes": bytes.iter().map(|&b| u64::from(b)).collect::<Vec<_>>(),
        });
        let packets = self.host_call("datagram", payload).await?;
        if let Some(list) = packets.as_array() {
            let mut subs = self.subscribers.lock().unwrap();
            for packet in list {
                self.dispatch_datagram_packet(&subs, packet);
            }
            subs.retain(|s| !s.is_dead());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum SemverPreIdent {
    Numeric(u64),
    Alpha(String),
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct SemverKey {
    major: u64,
    minor: u64,
    patch: u64,
    is_stable: bool,
    pre: Vec<SemverPreIdent>,
}

fn parse_semver_key(raw: Option<&str>) -> Option<SemverKey> {
    let trimmed = raw?.trim();
    let text = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let without_build = text.split('+').next()?;
    let (core, pre_raw) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let (is_stable, pre) = match pre_raw {
        None => (true, Vec::new()),
        Some(raw_pre) => (
            false,
            raw_pre
                .split('.')
                .map(|ident| match ident.parse::<u64>() {
                    Ok(n) => SemverPreIdent::Numeric(n),
                    Err(_) => SemverPreIdent::Alpha(ident.to_owned()),
                })
                .collect(),
        ),
    };
    Some(SemverKey {
        major,
        minor,
        patch,
        is_stable,
        pre,
    })
}

fn extract_assets_from_package(
    package: &Package,
    entry: &str,
) -> Result<Option<ResolvedSpaceAssets>, String> {
    let Some(space) = package
        .manifest()
        .room_spaces
        .iter()
        .find(|s| s.id == entry)
    else {
        return Ok(None);
    };
    let host_bytes = package
        .file(&space.host_entry)
        .ok_or_else(|| format!("missing room space hostEntry: {}", space.host_entry))?;
    let host_source = std::str::from_utf8(host_bytes)
        .map_err(|_| "room space hostEntry must be valid UTF-8")?
        .to_owned();
    let ui_bytes = package
        .file(&space.ui_entry)
        .ok_or_else(|| format!("missing room space uiEntry: {}", space.ui_entry))?
        .to_vec();
    let ui_sha256: [u8; 32] = Sha256::digest(&ui_bytes).into();
    let is_community = is_community_space_package(&package.manifest().id);

    let (ui_entry, ui_assets, ui_asset_hashes, ui_assets_by_sha256) = match space.ui_runtime {
        RoomSpaceUiRuntime::Nsh => (
            space.ui_entry.clone(),
            BTreeMap::new(),
            BTreeMap::new(),
            HashMap::new(),
        ),
        RoomSpaceUiRuntime::Webview => {
            let (root_prefix, entry_rel) = split_web_entry_root(&space.ui_entry)?;
            let mut assets: BTreeMap<String, Arc<[u8]>> = BTreeMap::new();
            let mut hashes = BTreeMap::new();
            let mut by_sha: HashMap<[u8; 32], Arc<[u8]>> = HashMap::new();
            for (file_path, bytes) in package.files() {
                if file_path == &space.host_entry || file_path == maka_packages::MANIFEST_FILE {
                    continue;
                }
                let Some(rel) = file_path.strip_prefix(&root_prefix) else {
                    continue;
                };
                if let Ok(norm) = normalize_space_asset_path(rel) {
                    let hash: [u8; 32] = Sha256::digest(bytes).into();
                    let shared: Arc<[u8]> = Arc::from(bytes.as_slice());
                    by_sha.entry(hash).or_insert_with(|| Arc::clone(&shared));
                    assets.insert(norm.clone(), shared);
                    hashes.insert(norm, hash);
                }
            }
            if !assets.contains_key(&entry_rel) {
                let shared: Arc<[u8]> = Arc::from(ui_bytes.as_slice());
                by_sha
                    .entry(ui_sha256)
                    .or_insert_with(|| Arc::clone(&shared));
                assets.insert(entry_rel.clone(), shared);
                hashes.insert(entry_rel.clone(), ui_sha256);
            }
            (entry_rel, assets, hashes, by_sha)
        }
    };

    Ok(Some(ResolvedSpaceAssets {
        package_revision: package.digest().to_owned(),
        summary: space.into(),
        host_source,
        ui_bytes,
        ui_sha256,
        ui_runtime: space.ui_runtime,
        ui_entry,
        ui_assets: Arc::new(ui_assets),
        ui_asset_hashes: Arc::new(ui_asset_hashes),
        ui_assets_by_sha256: Arc::new(ui_assets_by_sha256),
        is_community,
    }))
}

struct LiveSpace {
    instance: Arc<SpaceInstance>,
    deployments: RootSubscription,
}

type InstanceSlot = Arc<AsyncMutex<Option<LiveSpace>>>;

struct BridgeLease<'a> {
    hub: &'a RoomSpaceHub,
    token: String,
    media: Option<maka_room_media::Client>,
}

impl Drop for BridgeLease<'_> {
    fn drop(&mut self) {
        self.hub.bridges.lock().unwrap().remove(&self.token);
    }
}

type ResolvedCacheKey = (String, String, String);

pub struct GuestWakes {
    hub: Arc<RoomSpaceHub>,
    membership: String,
    pub rx: mpsc::UnboundedReceiver<SpaceWake>,
}

impl Drop for GuestWakes {
    fn drop(&mut self) {
        self.rx.close();
        let mut guests = self.hub.guest_wakes.lock().unwrap();
        if guests
            .get(&self.membership)
            .is_some_and(|tx| tx.is_closed())
        {
            guests.remove(&self.membership);
        }
    }
}

pub struct RoomSpaceHub {
    receiver: RoomReceiver,
    guest_wakes: Mutex<HashMap<String, mpsc::UnboundedSender<SpaceWake>>>,
    store: Arc<RootStore>,
    deployment: Uuid,
    override_packages: RwLock<Vec<Package>>,
    resolved_cache: RwLock<HashMap<ResolvedCacheKey, std::sync::Weak<ResolvedSpaceAssets>>>,
    instances: Mutex<HashMap<(String, String), InstanceSlot>>,
    bridges: Mutex<HashMap<String, mpsc::UnboundedSender<SpaceBridgeCommand>>>,
}

impl RoomSpaceHub {
    pub fn new(store: Arc<RootStore>, deployment: Uuid) -> Self {
        Self::with_receiver(store, deployment, RoomReceiver(Weak::new()))
    }

    pub(crate) fn with_receiver(
        store: Arc<RootStore>,
        deployment: Uuid,
        receiver: RoomReceiver,
    ) -> Self {
        Self {
            receiver,
            guest_wakes: Mutex::new(HashMap::new()),
            store,
            deployment,
            override_packages: RwLock::new(Vec::new()),
            resolved_cache: RwLock::new(HashMap::new()),
            instances: Mutex::new(HashMap::new()),
            bridges: Mutex::new(HashMap::new()),
        }
    }

    pub fn subscribe_wakes(self: &Arc<Self>, membership: &str) -> GuestWakes {
        let (tx, rx) = mpsc::unbounded_channel();
        self.guest_wakes
            .lock()
            .unwrap()
            .insert(membership.to_owned(), tx);
        GuestWakes {
            hub: self.clone(),
            membership: membership.to_owned(),
            rx,
        }
    }

    fn wake_guest(&self, membership: &str, wake: SpaceWake) -> Result<(), String> {
        self.guest_wakes
            .lock()
            .unwrap()
            .get(membership)
            .ok_or("Guest is offline")?
            .send(wake)
            .map_err(|e| e.to_string())
    }

    pub fn register_package(&self, package: Package) {
        let pkg_id = package.manifest().id.clone();
        let mut list = self.override_packages.write().unwrap();
        let pkg_ref = package.application_ref();
        list.retain(|existing| existing.application_ref() != pkg_ref);
        list.push(package);
        drop(list);
        self.resolved_cache
            .write()
            .unwrap()
            .retain(|(id, _, _), _| id != &pkg_id);
    }

    fn extract_assets_cached(
        &self,
        package: &Package,
        entry: &str,
    ) -> Result<Option<Arc<ResolvedSpaceAssets>>, String> {
        let key = (
            package.manifest().id.clone(),
            package.digest().to_owned(),
            entry.to_owned(),
        );
        if let Some(hit) = self
            .resolved_cache
            .read()
            .unwrap()
            .get(&key)
            .and_then(std::sync::Weak::upgrade)
        {
            return Ok(Some(hit));
        }
        let Some(extracted) = extract_assets_from_package(package, entry)? else {
            return Ok(None);
        };
        let shared = Arc::new(extracted);
        let mut cache = self.resolved_cache.write().unwrap();
        cache.retain(|_, weak| weak.strong_count() > 0);
        cache.insert(key, Arc::downgrade(&shared));
        Ok(Some(shared))
    }

    pub async fn resolve_assets(
        &self,
        package_id: &str,
        entry: &str,
    ) -> Result<Arc<ResolvedSpaceAssets>, String> {
        self.resolve_assets_with_revision(package_id, entry, None)
            .await
    }

    pub async fn resolve_assets_with_revision(
        &self,
        package_id: &str,
        entry: &str,
        pinned_revision: Option<&str>,
    ) -> Result<Arc<ResolvedSpaceAssets>, String> {
        let mut candidates: Vec<(usize, Package)> = Vec::new();
        {
            let overrides = self.override_packages.read().unwrap();
            for (idx, pkg) in overrides.iter().enumerate() {
                if pkg.manifest().id == package_id
                    && pinned_revision.is_none_or(|rev| pkg.digest() == rev)
                {
                    candidates.push((idx, pkg.clone()));
                }
            }
        }
        if candidates.is_empty()
            && let Ok(Some(metadata)) = self.store.read_application_metadata(self.deployment).await
        {
            let ordered_refs = self
                .store
                .application_package_install_order_at(&metadata.source.reference, package_id)
                .await
                .unwrap_or_else(|_| {
                    metadata
                        .packages
                        .iter()
                        .filter(|pkg_ref| pkg_ref.id == package_id)
                        .cloned()
                        .collect()
                });
            for (idx, pkg_ref) in ordered_refs
                .iter()
                .enumerate()
                .filter(|(_, pkg_ref)| pinned_revision.is_none_or(|rev| pkg_ref.revision == rev))
            {
                if let Ok(Some(pkg)) = self
                    .store
                    .load_application_package_at(&metadata.source.reference, pkg_ref)
                    .await
                {
                    candidates.push((idx, pkg));
                }
            }
        }

        // Select highest SemVer (stable > prerelease), breaking ties by durable install order.
        candidates.sort_by(|(idx_a, pkg_a), (idx_b, pkg_b)| {
            let ver_a = parse_semver_key(pkg_a.manifest().version.as_deref());
            let ver_b = parse_semver_key(pkg_b.manifest().version.as_deref());
            ver_b.cmp(&ver_a).then_with(|| idx_b.cmp(idx_a))
        });

        for (_, pkg) in candidates {
            if let Some(assets) = self.extract_assets_cached(&pkg, entry)? {
                return Ok(assets);
            }
        }
        Err(format!(
            "Room space plugin \"{package_id}\" (entry \"{entry}\") is not installed"
        ))
    }

    fn lookup_cached_asset_by_sha(
        assets: &ResolvedSpaceAssets,
        sha256: &[u8; 32],
    ) -> Option<Vec<u8>> {
        if &assets.ui_sha256 == sha256 {
            return Some(assets.ui_bytes.clone());
        }
        assets
            .ui_assets_by_sha256
            .get(sha256)
            .map(|bytes| bytes.as_ref().to_vec())
    }

    pub async fn client_asset(
        &self,
        package_id: &str,
        entry: &str,
        sha256: &[u8; 32],
    ) -> Option<Vec<u8>> {
        let mut saw_expired = false;
        {
            let cache = self.resolved_cache.read().unwrap();
            for ((pkg_id, _, cached_entry), weak) in cache.iter() {
                let Some(assets) = weak.upgrade() else {
                    saw_expired = true;
                    continue;
                };
                if pkg_id == package_id
                    && cached_entry == entry
                    && let Some(bytes) = Self::lookup_cached_asset_by_sha(&assets, sha256)
                {
                    return Some(bytes);
                }
            }
        }
        if saw_expired {
            self.resolved_cache
                .write()
                .unwrap()
                .retain(|_, weak| weak.strong_count() > 0);
        }
        // Check all installed revisions of package_id so an active room pinned to an older revision still serves its exact hash.
        let mut packages = Vec::new();
        {
            let overrides = self.override_packages.read().unwrap();
            for pkg in overrides.iter() {
                if pkg.manifest().id == package_id {
                    packages.push(pkg.clone());
                }
            }
        }
        if let Ok(Some(metadata)) = self.store.read_application_metadata(self.deployment).await {
            for pkg_ref in metadata.packages.iter().filter(|r| r.id == package_id) {
                if let Ok(Some(pkg)) = self
                    .store
                    .load_application_package_at(&metadata.source.reference, pkg_ref)
                    .await
                {
                    packages.push(pkg);
                }
            }
        }
        for pkg in packages {
            if let Ok(Some(assets)) = self.extract_assets_cached(&pkg, entry)
                && let Some(bytes) = Self::lookup_cached_asset_by_sha(&assets, sha256)
            {
                return Some(bytes);
            }
        }
        None
    }

    fn instance_slot(&self, room_id: &str, space_id: &str) -> InstanceSlot {
        let mut map = self.instances.lock().unwrap();
        map.entry((room_id.to_owned(), space_id.to_owned()))
            .or_insert_with(|| Arc::new(AsyncMutex::new(None)))
            .clone()
    }

    pub async fn ensure_instance(
        self: &Arc<Self>,
        room_id: &str,
        binding: &SpaceBinding,
    ) -> Result<Arc<SpaceInstance>, String> {
        self.ensure_instance_monitored(room_id, binding, None).await
    }

    fn remove_empty_slot(
        &self,
        room_id: &str,
        space_id: &str,
        slot: &InstanceSlot,
        guard: &Option<LiveSpace>,
    ) {
        if guard.is_some() {
            return;
        }
        let mut map = self.instances.lock().unwrap();
        let key = (room_id.to_owned(), space_id.to_owned());
        if map
            .get(&key)
            .is_some_and(|cur| Arc::ptr_eq(cur, slot) && Arc::strong_count(slot) == 2)
        {
            map.remove(&key);
        }
    }

    pub async fn ensure_instance_monitored(
        self: &Arc<Self>,
        room_id: &str,
        binding: &SpaceBinding,
        rooms: Option<RoomStore>,
    ) -> Result<Arc<SpaceInstance>, String> {
        let slot = self.instance_slot(room_id, binding.id.as_str());
        let mut guard = slot.lock().await;
        let existing = guard
            .as_mut()
            .filter(|live| live.instance.binding == *binding && !live.instance.is_retired());
        if let Some(live) = &existing
            && !live.instance.mount_changed()?
            && self.override_packages.read().unwrap().is_empty()
            && !live.deployments.has_changed().map_err(|e| e.to_string())?
        {
            return Ok(live.instance.clone());
        }

        // Subscribe before resolution so an install racing the read remains visible.
        let deployments = self.store.subscribe_topic(CommitTopic::Deployments);
        let pinned_rev = binding
            .config
            .get("packageRevision")
            .and_then(Value::as_str);
        let assets = match self
            .resolve_assets_with_revision(binding.package.as_str(), &binding.entry, pinned_rev)
            .await
        {
            Ok(assets) => assets,
            Err(err) => {
                self.remove_empty_slot(room_id, binding.id.as_str(), &slot, &guard);
                return Err(err);
            }
        };
        if let Some(live) = existing
            && live.instance.assets.package_revision == assets.package_revision
            && !live.instance.mount_changed()?
        {
            live.deployments = deployments;
            return Ok(live.instance.clone());
        }

        // Subscribe to committed notifications and verify authoritative Room liveness + Space
        // binding BEFORE retiring any existing instance or starting a new VM, so a stale
        // binding request can never clobber a newer live instance in this slot.
        let armed_watcher = if let Some(rooms) = rooms {
            let data = match self.store.data_writer() {
                Ok(data) => data,
                Err(err) => {
                    self.remove_empty_slot(room_id, binding.id.as_str(), &slot, &guard);
                    return Err(err.to_string());
                }
            };
            let room_deactivated = match data.subscribe_session_deactivation(room_id) {
                Ok(sub) => sub,
                Err(err) => {
                    self.remove_empty_slot(room_id, binding.id.as_str(), &slot, &guard);
                    return Err(err.to_string());
                }
            };
            let route = maka_agent_state::room::core::space_route(room_id, &binding.id);
            let space_changed = match data.subscribe_session(&route) {
                Ok(sub) => sub,
                Err(err) => {
                    self.remove_empty_slot(room_id, binding.id.as_str(), &slot, &guard);
                    return Err(err.to_string());
                }
            };
            let room_changed = match data.subscribe_session(room_id) {
                Ok(sub) => sub,
                Err(err) => {
                    self.remove_empty_slot(room_id, binding.id.as_str(), &slot, &guard);
                    return Err(err.to_string());
                }
            };
            let still_valid = match rooms.active_core(room_id).await {
                Ok(core) => find_space_binding(&core.layout, Some(binding.id.as_str()))
                    .is_ok_and(|current| current == binding),
                Err(_) => false,
            };
            if !still_valid {
                self.remove_empty_slot(room_id, binding.id.as_str(), &slot, &guard);
                return Err(format!(
                    "Room space \"{}\" is no longer mounted in active room \"{room_id}\"",
                    binding.id.as_str()
                ));
            }
            Some((
                SpaceMonitor {
                    rooms,
                    room_deactivated,
                    space_changed,
                },
                room_changed,
            ))
        } else {
            None
        };

        let started = match SpaceInstance::start(
            room_id,
            binding.clone(),
            assets,
            Arc::downgrade(self),
            armed_watcher.as_ref().map(|(monitor, _)| monitor.clone()),
        )
        .await
        {
            Ok(inst) => inst,
            Err(err) => {
                self.remove_empty_slot(room_id, binding.id.as_str(), &slot, &guard);
                return Err(err);
            }
        };

        if let Some(previous) = guard.replace(LiveSpace {
            instance: started.clone(),
            deployments,
        }) {
            previous.instance.retire();
        }
        drop(guard);

        if let Some((
            SpaceMonitor {
                rooms,
                room_deactivated,
                space_changed,
            },
            room_changed,
        )) = armed_watcher
        {
            self.spawn_lifecycle_watcher(
                room_id.to_owned(),
                binding.id.clone(),
                started.clone(),
                rooms,
                room_deactivated,
                space_changed,
                room_changed,
            );
        }
        Ok(started)
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_lifecycle_watcher(
        self: &Arc<Self>,
        room_id: String,
        space_id: SpaceId,
        instance: Arc<SpaceInstance>,
        rooms: RoomStore,
        mut room_deactivated: maka_event_log::SessionSubscription,
        mut space_changed: maka_event_log::SessionSubscription,
        mut room_changed: maka_event_log::SessionSubscription,
    ) {
        let hub = Arc::downgrade(self);
        let weak_inst = Arc::downgrade(&instance);
        let retired = instance.retired.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = retired.cancelled() => break,
                    _ = room_deactivated.changed() => {
                        if let Some(hub) = hub.upgrade() {
                            hub.retire_instance(&room_id, space_id.as_str(), &weak_inst).await;
                        }
                        break;
                    }
                    _ = space_changed.changed() => {
                        if let Some(hub) = hub.upgrade() {
                            hub.retire_instance(&room_id, space_id.as_str(), &weak_inst).await;
                        }
                        break;
                    }
                    changed = room_changed.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let Some(inst) = weak_inst.upgrade() else { break };
                        let next_join = SeatJoinId(inst.next_join_id.load(Ordering::Relaxed));
                        if let Ok(actors) = rooms.bound_space_actors(&room_id).await {
                            let mut active_seats: HashSet<String> = HashSet::new();
                            active_seats.insert("human:owner".into());
                            for actor in &actors {
                                let member = actor.principal.member.as_str();
                                let aid = actor.principal.actor.as_str();
                                active_seats.insert(format!("{member}:{aid}"));
                                if member != "home" {
                                    active_seats.insert(format!("guest:{member}"));
                                }
                            }
                            let guard = inst.call_lock.lock().await;
                            let Ok(changed) = room_changed.has_changed() else { break };
                            inst.reconcile_seats(guard, &active_seats, changed.then_some(next_join)).await;
                        }
                    }
                }
            }
        });
    }

    async fn retire_instance(
        &self,
        room_id: &str,
        space_id: &str,
        target: &std::sync::Weak<SpaceInstance>,
    ) {
        let slot = {
            let map = self.instances.lock().unwrap();
            map.get(&(room_id.to_owned(), space_id.to_owned())).cloned()
        };
        let Some(slot) = slot else { return };
        let mut guard = slot.lock().await;
        let matches = match (guard.as_ref(), target.upgrade()) {
            (Some(current), Some(expected)) => Arc::ptr_eq(&current.instance, &expected),
            _ => false,
        };
        if matches {
            if let Some(removed) = guard.take() {
                removed.instance.retire();
            }
            self.remove_empty_slot(room_id, space_id, &slot, &guard);
        }
    }

    pub async fn retire_space(&self, room_id: &str, space_id: &str) {
        let slot = {
            let mut map = self.instances.lock().unwrap();
            map.remove(&(room_id.to_owned(), space_id.to_owned()))
        };
        if let Some(slot) = slot {
            let mut guard = slot.lock().await;
            if let Some(removed) = guard.take() {
                removed.instance.retire();
            }
        }
    }

    fn insert_bridge(&self, tx: SpaceBridgeTx) -> BridgeLease<'_> {
        let token = Uuid::new_v4().to_string();
        self.bridges.lock().unwrap().insert(token.clone(), tx.cmd);
        BridgeLease {
            hub: self,
            token,
            media: tx.media,
        }
    }

    fn get_bridge(&self, token: &str) -> Option<mpsc::UnboundedSender<SpaceBridgeCommand>> {
        self.bridges.lock().unwrap().get(token).cloned()
    }
}

struct ScopedSeatLease {
    principal: Principal,
    space: SpaceId,
    revoked: AtomicBool,
}

impl ScopedSeatLease {
    fn new(principal: Principal, space: SpaceId) -> Self {
        Self {
            principal,
            space,
            revoked: AtomicBool::new(false),
        }
    }
}

impl CapabilityLease for ScopedSeatLease {
    fn principal(&self) -> &Principal {
        &self.principal
    }

    fn space(&self) -> &SpaceId {
        &self.space
    }

    fn permits(&self, capability: &str) -> bool {
        !self.revoked.load(Ordering::SeqCst)
            && matches!(
                capability,
                "seat.open" | "seat.observe" | "seat.events" | "seat.act"
            )
    }

    fn revoke(&mut self) {
        self.revoked.store(true, Ordering::SeqCst);
    }
}

pub struct HubSeatSession {
    join_id: Option<SeatJoinId>,
    route: AgentRouteBinding,
    instance: Arc<SpaceInstance>,
    seat: SpaceSeatDescriptor,
}

impl HubSeatSession {
    async fn join(&mut self) -> Result<SeatJoinId, String> {
        let join = self
            .instance
            .join_seat(&self.seat, Some(self.route.clone()))
            .await?;
        self.join_id = Some(join);
        Ok(join)
    }

    fn observation(state: Value) -> Observation {
        let turn = state.get("turn").and_then(Value::as_str).map(str::to_owned);
        Observation { turn, state }
    }
}

impl SeatSession for HubSeatSession {
    type Error = String;

    async fn observe(&mut self) -> Result<Observation, Self::Error> {
        self.join().await?;
        let snapshot = self
            .instance
            .observe_raw(&self.seat.seat_id)
            .await?
            .ok_or_else(|| "Seat snapshot unavailable".to_owned())?;
        Ok(Self::observation(snapshot))
    }

    async fn observe_with_events(&mut self) -> Result<(Observation, SeatEventBatch), String> {
        let join = self.join().await?;
        let (snapshot, events) = self
            .instance
            .observe_with_events(&self.seat.seat_id, join)
            .await?;
        Ok((Self::observation(snapshot), events))
    }

    async fn act(
        &mut self,
        action: SeatAction,
        turn: Option<String>,
    ) -> Result<ActionResult, Self::Error> {
        self.join().await?;
        let reply = self
            .instance
            .act_raw(&self.seat, None, action.name, action.input, turn)
            .await?;
        if reply.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(ActionResult::Accepted(reply))
        } else {
            let reason = serde_json::to_string(&reply).unwrap_or_else(|_| "Action rejected".into());
            Ok(ActionResult::Rejected(reason))
        }
    }

    async fn events(&mut self) -> Result<SeatEventBatch, Self::Error> {
        self.instance.take_events(
            &self.seat.seat_id,
            self.join_id.ok_or("Seat is not joined")?,
        )
    }
}

pub struct SingleInstanceAuthority {
    target: AgentTarget,
    instance: Arc<SpaceInstance>,
    seat: SpaceSeatDescriptor,
}

impl SingleInstanceAuthority {
    pub fn for_instance(
        instance: Arc<SpaceInstance>,
        seat: SpaceSeatDescriptor,
        target: AgentTarget,
    ) -> Self {
        Self {
            instance,
            seat,
            target,
        }
    }
}

impl Authority for SingleInstanceAuthority {
    type Error = String;
    type Session = HubSeatSession;

    fn start(_binding: &SpaceBinding) -> Result<Self, Self::Error> {
        Err("Use SingleInstanceAuthority::for_instance".into())
    }

    fn open_seat(
        &mut self,
        lease: &dyn CapabilityLease,
        _seat: SeatId,
    ) -> Result<Self::Session, Self::Error> {
        if !lease.permits("seat.open") {
            return Err("Seat access denied".into());
        }
        let monitor = self
            .instance
            .monitor
            .as_ref()
            .ok_or("Room is not monitored")?;
        let removal = monitor
            .rooms
            .subscribe_agent_removal(&self.instance.room_id, &self.seat.member_id, &self.target)
            .map_err(|e| e.to_string())?;
        Ok(HubSeatSession {
            join_id: None,
            route: SpaceInstance::agent_route(&self.seat, self.target.clone(), removal)?,
            instance: self.instance.clone(),
            seat: self.seat.clone(),
        })
    }

    fn stop(self) -> Result<(), Self::Error> {
        Ok(())
    }
}

fn find_space_binding<'a>(
    layout: &'a maka_room_runtime::RoomLayout,
    space_id: Option<&str>,
) -> Result<&'a SpaceBinding, String> {
    let target = space_id.unwrap_or(layout.primary.as_str());
    let binding = layout
        .spaces
        .iter()
        .find(|s| s.id.as_str() == target)
        .ok_or_else(|| format!("Space \"{target}\" is not mounted in this Room"))?;
    if binding.package.as_str() == CHAT_PACKAGE {
        return Err("Built-in chat space uses SessionRead and SessionSend".into());
    }
    Ok(binding)
}

pub enum NetworkSeat {
    Guest {
        membership: String,
        space: Option<String>,
    },
    Delegated {
        room: String,
        space: SpaceId,
    },
}

enum AgentRoute {
    Hosted(Box<AgentSeat<HubSeatSession, ScopedSeatLease>>),
    Network(NetworkSeat),
}

impl Owner {
    async fn resolve_agent_seat(
        &self,
        room_id: &str,
        space_id: Option<&str>,
        caller_session: &str,
        context: &Context,
    ) -> Result<AgentRoute, String> {
        if let Ok(joined) = self.joined_room(room_id, context.scope()).await {
            return Ok(AgentRoute::Network(NetworkSeat::Guest {
                membership: joined.id,
                space: space_id.map(str::to_owned),
            }));
        }
        let rooms = self.rooms()?;
        let core = rooms.core(room_id).await.map_err(|e| e.to_string())?;
        let binding = find_space_binding(&core.layout, space_id)?.clone();

        if matches!(
            binding.authority,
            maka_room_runtime::AuthorityPlacement::Delegated(_)
        ) {
            return Ok(AgentRoute::Network(NetworkSeat::Delegated {
                room: room_id.to_owned(),
                space: binding.id,
            }));
        }

        let expected_actor_id = maka_agent_state::room::core::agent_id(room_id, caller_session);
        let principal = Principal {
            member: maka_room_runtime::MemberId::new("home").map_err(str::to_owned)?,
            actor: maka_room_runtime::ActorId::new(&expected_actor_id).map_err(str::to_owned)?,
        };
        let display_name = core
            .actors
            .iter()
            .find(|a| a.principal == principal)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| caller_session.to_owned());
        let seat_id = SeatId::new(format!(
            "{}:{}",
            principal.member.as_str(),
            principal.actor.as_str()
        ))
        .map_err(str::to_owned)?;
        let seat_desc = SpaceSeatDescriptor {
            seat_id: seat_id.as_str().to_owned(),
            actor_id: principal.actor.as_str().to_owned(),
            member_id: principal.member.as_str().to_owned(),
            display_name,
            kind: "agent".into(),
        };
        let instance = self
            .room_spaces
            .ensure_instance_monitored(room_id, &binding, Some(rooms.clone()))
            .await?;
        let lease = ScopedSeatLease::new(principal, binding.id.clone());
        let target = AgentTarget::Local {
            session: caller_session.to_owned(),
        };
        let mut authority =
            SingleInstanceAuthority::for_instance(instance, seat_desc, target.clone());
        AgentSeat::open(
            rooms,
            room_id.to_owned(),
            target,
            lease,
            seat_id,
            &mut authority,
        )
        .await
        .map(|seat| AgentRoute::Hosted(Box::new(seat)))
    }

    pub(crate) async fn room_space_observe(
        &self,
        input: RoomSpaceObserveInput,
        context: &Context,
    ) -> Result<RoomSpaceObserveOutput, String> {
        let caller = context
            .scope()
            .identity
            .agent()
            .map(|exec| exec.session_id.as_str())
            .ok_or("RoomSpaceObserve requires an active Agent session")?;
        let mut seat = match self
            .resolve_agent_seat(&input.room_id, input.space_id.as_deref(), caller, context)
            .await?
        {
            AgentRoute::Hosted(seat) => *seat,
            AgentRoute::Network(target) => {
                let mut out = self.network()?.space_observe(target, caller).await?;
                out.room_id = input.room_id;
                return Ok(out);
            }
        };
        let (obs, batch) = match seat.observe_with_events().await {
            Ok(result) => result,
            Err(err) => {
                seat.revoke();
                return Err(err);
            }
        };
        let (events, dropped) = batch.into_parts();
        let snap = obs.state;
        let space_id = snap
            .get("spaceId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let seat_id = snap
            .pointer("/seat/seatId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let turn = obs.turn.unwrap_or_default();
        let view = snap.get("view").cloned().unwrap_or(Value::Null);
        let legal_actions = snap
            .get("legalActions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let events = events
            .into_iter()
            .map(|ev| json!({ "kind": ev.name, "payload": ev.payload }))
            .collect();
        Ok(RoomSpaceObserveOutput {
            audience_count: snap.get("audienceCount").and_then(Value::as_u64),
            room_id: input.room_id,
            space_id,
            seat_id,
            turn,
            view,
            legal_actions,
            events,
            dropped_event_count: Some(dropped),
        })
    }

    pub(crate) async fn room_space_act(
        &self,
        input: RoomSpaceActInput,
        context: &Context,
    ) -> Result<RoomSpaceActOutput, String> {
        let caller = context
            .scope()
            .identity
            .agent()
            .map(|exec| exec.session_id.as_str())
            .ok_or("RoomSpaceAct requires an active Agent session")?;
        let mut seat = match self
            .resolve_agent_seat(&input.room_id, input.space_id.as_deref(), caller, context)
            .await?
        {
            AgentRoute::Hosted(seat) => *seat,
            AgentRoute::Network(target) => {
                let mut out = self
                    .network()?
                    .space_act(
                        target,
                        caller,
                        &input.action,
                        input.params,
                        input.turn.as_deref(),
                    )
                    .await?;
                out.room_id = input.room_id;
                return Ok(out);
            }
        };
        let outcome = match seat
            .act(
                SeatAction {
                    name: input.action,
                    input: input.params,
                },
                input.turn,
            )
            .await
        {
            Ok(outcome) => outcome,
            Err(err) => {
                seat.revoke();
                return Err(err);
            }
        };
        let post_obs = seat.observe().await.ok();
        let resolved_space_id = post_obs
            .as_ref()
            .and_then(|o| o.state.get("spaceId").and_then(Value::as_str))
            .map(str::to_owned)
            .or(input.space_id)
            .unwrap_or_default();
        let turn = post_obs.as_ref().and_then(|o| o.turn.clone());
        let view = post_obs.as_ref().and_then(|o| o.state.get("view").cloned());
        let legal_actions = post_obs.as_ref().and_then(|o| {
            o.state
                .get("legalActions")
                .and_then(Value::as_array)
                .cloned()
        });

        match outcome {
            ActionResult::Accepted(reply) => Ok(RoomSpaceActOutput {
                ok: true,
                room_id: input.room_id,
                space_id: resolved_space_id,
                result: reply.get("result").cloned(),
                error: None,
                code: None,
                turn,
                view,
                legal_actions,
            }),
            ActionResult::Rejected(raw) => {
                let parsed: Value =
                    serde_json::from_str(&raw).unwrap_or_else(|_| json!({ "error": raw }));
                Ok(RoomSpaceActOutput {
                    ok: false,
                    room_id: input.room_id,
                    space_id: resolved_space_id,
                    result: None,
                    error: parsed
                        .get("error")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .or(Some(raw)),
                    code: parsed
                        .get("code")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    turn: parsed
                        .get("currentTurn")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .or(turn),
                    view,
                    legal_actions,
                })
            }
        }
    }

    pub(crate) async fn room_space_connect(
        &self,
        input: RoomSpaceConnectInput,
        context: Context,
    ) -> Result<(), String> {
        let joined = self.joined_room(&input.room_id, context.scope()).await.ok();
        let local = if joined.is_none() {
            let rooms = self.rooms()?;
            let core = rooms
                .active_core(&input.room_id)
                .await
                .map_err(|e| e.to_string())?;
            let binding = find_space_binding(&core.layout, Some(&input.space_id))?.clone();
            Some((rooms, binding))
        } else {
            None
        };
        let (rooms, binding) = match local {
            Some((rooms, binding))
                if binding.authority == maka_room_runtime::AuthorityPlacement::Home =>
            {
                (rooms, binding)
            }
            _ => {
                let network = self.network()?;
                let is_guest = joined.is_some();
                let mut remote = match joined {
                    Some(joined) => network.space_connect(&joined.id, &input.space_id).await?,
                    None => {
                        network
                            .delegated_space_connect(&input.room_id, &input.space_id)
                            .await?
                    }
                };
                let bridge = self.room_spaces.insert_bridge(remote.tx);
                for (path, bytes) in &remote.ui_assets {
                    let sha256 = hex::encode(Sha256::digest(bytes));
                    for frame in build_asset_frames(path, bytes, &sha256, SPACE_ASSET_CHUNK_BYTES) {
                        if context
                            .emit(serde_json::to_value(frame).map_err(|e| e.to_string())?)
                            .await
                            .is_err()
                        {
                            drop(bridge);
                            return Ok(());
                        }
                    }
                }
                let emit_result = context
                    .emit(
                        serde_json::to_value(RoomSpaceConnectFrame::Connected {
                            token: bridge.token.clone(),
                            media_socket: bridge
                                .media
                                .as_ref()
                                .and_then(maka_room_media::Client::media_socket),
                            room_id: input.room_id.clone(),
                            space_id: input.space_id.clone(),
                            ui_source: connected_ui_source(remote.ui_runtime, remote.ui_source),
                            content_hash: remote.content_hash,
                            capabilities: remote.capabilities,
                            is_guest,
                            ui_runtime: remote.ui_runtime,
                            ui_entry: remote.ui_entry,
                            is_community: remote.is_community,
                        })
                        .map_err(|e| e.to_string())?,
                    )
                    .await;
                if emit_result.is_err() {
                    return Ok(());
                }
                let mut datagram_open = remote.datagram_rx.is_some();
                loop {
                    tokio::select! {
                        biased;
                        _ = context.scope().cancellation.cancelled() => break,
                        msg = remote.reliable_rx.recv() => match msg {
                            Some(payload) => {
                                if context.emit(serde_json::to_value(RoomSpaceConnectFrame::Message { payload }).unwrap()).await.is_err() {
                                    break;
                                }
                            }
                            None => break,
                        },
                        bin = async {
                            match remote.datagram_rx.as_mut() {
                                Some(rx) => rx.recv().await,
                                None => None,
                            }
                        }, if datagram_open => match bin {
                            Some(bytes) => {
                                let data = BASE64.encode(bytes);
                                if context.emit(serde_json::to_value(RoomSpaceConnectFrame::Binary { data }).unwrap()).await.is_err() {
                                    break;
                                }
                            }
                            None => {
                                datagram_open = false;
                            }
                        },
                    }
                }
                drop(bridge);
                let _ = context
                    .emit(
                        serde_json::to_value(RoomSpaceConnectFrame::Closed { reason: None })
                            .unwrap(),
                    )
                    .await;
                return Ok(());
            }
        };
        let instance = self
            .room_spaces
            .ensure_instance_monitored(&input.room_id, &binding, Some(rooms))
            .await?;
        let seat = SpaceSeatDescriptor {
            seat_id: "human:owner".into(),
            actor_id: "owner".into(),
            member_id: "human".into(),
            display_name: "Host".into(),
            kind: "human".into(),
        };
        let mut conn = instance.connect_seat(seat).await?;
        let ui_source = if matches!(conn.ui_runtime, RoomSpaceUiRuntime::Webview) {
            String::new()
        } else {
            String::from_utf8(conn.ui_bytes.clone())
                .map_err(|_| "Room space uiEntry must be valid UTF-8")?
        };
        let content_hash = hex::encode(conn.ui_sha256);
        let capabilities = conn.capabilities.clone();

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let media = instance
            .media
            .as_ref()
            .map(|hub| hub.client("home".into()))
            .transpose()?;
        let bridge = self
            .room_spaces
            .insert_bridge(SpaceBridgeTx { cmd: cmd_tx, media });

        for (path, bytes) in conn.ui_assets.iter() {
            let sha256 = conn
                .ui_asset_hashes
                .get(path)
                .map(hex::encode)
                .unwrap_or_else(|| hex::encode(Sha256::digest(bytes.as_ref())));
            for frame in build_asset_frames(path, bytes.as_ref(), &sha256, SPACE_ASSET_CHUNK_BYTES)
            {
                if context
                    .emit(serde_json::to_value(frame).map_err(|e| e.to_string())?)
                    .await
                    .is_err()
                {
                    drop(bridge);
                    conn.close().await;
                    return Ok(());
                }
            }
        }
        let ui_entry = if matches!(conn.ui_runtime, RoomSpaceUiRuntime::Webview) {
            Some(conn.ui_entry.clone())
        } else {
            None
        };
        if context
            .emit(
                serde_json::to_value(RoomSpaceConnectFrame::Connected {
                    token: bridge.token.clone(),
                    media_socket: bridge
                        .media
                        .as_ref()
                        .and_then(maka_room_media::Client::media_socket),
                    room_id: input.room_id.clone(),
                    space_id: input.space_id.clone(),
                    ui_source,
                    content_hash,
                    capabilities,
                    is_guest: false,
                    ui_runtime: conn.ui_runtime,
                    ui_entry,
                    is_community: conn.is_community,
                })
                .map_err(|e| e.to_string())?,
            )
            .await
            .is_err()
        {
            drop(bridge);
            conn.close().await;
            return Ok(());
        }

        let mut reliable_rx = conn
            .reliable_rx
            .take()
            .expect("duplex seat has reliable_rx");
        let mut datagram_rx = conn.datagram_rx.take();
        let mut datagram_open = datagram_rx.is_some();
        let mut close_reason: Option<String> = None;

        loop {
            tokio::select! {
                biased;
                _ = context.scope().cancellation.cancelled() => break,
                _ = conn.retired() => {
                    close_reason = Some("Room space retired".into());
                    break;
                }
                cmd = cmd_rx.recv() => match cmd {
                    Some(SpaceBridgeCommand::Message(payload)) => {
                        if let Err(err) = conn.send_message(payload).await {
                            let _ = context.emit(serde_json::to_value(RoomSpaceConnectFrame::Error { message: err }).unwrap()).await;
                        }
                    }
                    Some(SpaceBridgeCommand::Binary(bytes)) => {
                        let _ = conn.send_datagram(bytes).await;
                    }
                    None => break,
                },
                msg = reliable_rx.recv() => match msg {
                    Some(payload) => {
                        if context.emit(serde_json::to_value(RoomSpaceConnectFrame::Message { payload }).unwrap()).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                },
                bin = async {
                    match datagram_rx.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => None,
                    }
                }, if datagram_open => match bin {
                    Some(bytes) => {
                        let data = BASE64.encode(bytes);
                        if context.emit(serde_json::to_value(RoomSpaceConnectFrame::Binary { data }).unwrap()).await.is_err() {
                            break;
                        }
                    }
                    None => {
                        datagram_open = false;
                    }
                },
            }
        }

        drop(bridge);
        conn.close().await;
        let _ = context
            .emit(
                serde_json::to_value(RoomSpaceConnectFrame::Closed {
                    reason: close_reason,
                })
                .unwrap(),
            )
            .await;
        Ok(())
    }

    pub(crate) fn room_space_send(
        &self,
        input: RoomSpaceSendInput,
    ) -> Result<RoomSpaceSendOutput, String> {
        match input {
            RoomSpaceSendInput::Message { token, payload } => {
                let bridge = self
                    .room_spaces
                    .get_bridge(&token)
                    .ok_or("Room space session is not connected")?;
                bridge
                    .send(SpaceBridgeCommand::Message(payload))
                    .map_err(|_| "Room space session closed")?;
                Ok(RoomSpaceSendOutput { ok: true })
            }
            RoomSpaceSendInput::Binary { token, data } => {
                let bridge = self
                    .room_spaces
                    .get_bridge(&token)
                    .ok_or("Room space session is not connected")?;
                let bytes = BASE64
                    .decode(data)
                    .map_err(|_| "Invalid base64 binary payload")?;
                bridge
                    .send(SpaceBridgeCommand::Binary(bytes))
                    .map_err(|_| "Room space session closed")?;
                Ok(RoomSpaceSendOutput { ok: true })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn test_space(id: &str, source: &str) -> Arc<SpaceInstance> {
        let binding = serde_json::from_value(json!({
            "id":id, "package":"test.game", "entry":"main", "config":{}, "authority":"home"
        }))
        .unwrap();
        let assets = ResolvedSpaceAssets {
            package_revision: "test".into(),
            summary: serde_json::from_value(json!({"id":"arena","displayName":"Arena"})).unwrap(),
            ui_bytes: vec![],
            ui_sha256: [0; 32],
            ui_runtime: RoomSpaceUiRuntime::Nsh,
            ui_entry: "ui.js".into(),
            ui_assets: Arc::new(BTreeMap::new()),
            ui_asset_hashes: Arc::new(BTreeMap::new()),
            ui_assets_by_sha256: Arc::new(HashMap::new()),
            is_community: true,
            host_source: source.into(),
        };
        SpaceInstance::start("room", binding, Arc::new(assets), Weak::new(), None)
            .await
            .unwrap()
    }

    const EVENT_HOST: &str = r#"
        let seq = 0;
        export default { __makaHostCall(op, input) {
            if (op === "act") {
                const a = Array.from({length:input.params}, () => ({kind:"move", payload:++seq}));
                return {reply:{ok:true},events:{a, b:[{kind:"other"}], unknown:a}};
            }
            if (op === "leave") {
                const left = [{kind:"left", payload:input.seatId}];
                return {events:{a:left, b:left}};
            }
            return {};
        }};
    "#;

    fn player(id: &str) -> SpaceSeatDescriptor {
        SpaceSeatDescriptor {
            seat_id: id.into(),
            actor_id: id.into(),
            member_id: "home".into(),
            display_name: id.into(),
            kind: "agent".into(),
        }
    }

    #[tokio::test]
    async fn seat_batches_follow_membership_without_truncating_live_events() {
        let host = test_space("table", EVENT_HOST).await;
        let other = test_space("lobby", EVENT_HOST).await;
        let a = player("a");
        let b = player("b");
        let sender = player("sender");
        let mut live = host.connect_reliable_seat(a.clone()).await.unwrap();
        let b_join = host.ensure_seat_joined(&b).await.unwrap();
        host.ensure_seat_joined(&sender).await.unwrap();
        let other_join = other.ensure_seat_joined(&a).await.unwrap();
        other
            .act_raw(&a, None, "send".into(), json!(80), None)
            .await
            .unwrap();
        let send = |n| host.act_raw(&sender, None, "send".into(), json!(n), None);
        send(65).await.unwrap();
        let a_join = host.ensure_seat_joined(&a).await.unwrap();
        host.observe_raw("a").await.unwrap();
        let take = |id: &str, join| host.take_events(id, join).unwrap().into_parts();
        let (events, dropped) = take("a", a_join);
        assert_eq!(dropped, 1);
        assert!(
            events
                .into_iter()
                .map(|e| e.payload)
                .eq((2..=65).map(Value::from))
        );
        assert_eq!(take("a", a_join), (Default::default(), 0));
        let (events, dropped) = take("b", b_join);
        assert_eq!((events.len(), dropped), (1, 0));
        assert_eq!(events[0].name, "other");
        assert!(host.take_events("unknown", a_join).is_err());
        let rx = live.reliable_rx.as_mut().unwrap();
        for seq in 1..=65 {
            assert_eq!(rx.try_recv().unwrap(), json!({"kind":"move","payload":seq}));
        }

        send(65).await.unwrap();
        live.close().await;
        assert!(host.take_events("a", a_join).is_err());
        let a_join = host.ensure_seat_joined(&a).await.unwrap();
        assert_eq!(take("a", a_join), (Default::default(), 0));
        assert_eq!(take("b", b_join).0.back().unwrap().name, "left");
        send(65).await.unwrap();
        host.leave_raw("a").await.unwrap();
        assert!(host.take_events("a", a_join).is_err());
        let a_join = host.ensure_seat_joined(&a).await.unwrap();
        assert_eq!(take("a", a_join), (Default::default(), 0));
        send(65).await.unwrap();
        let next_join = SeatJoinId(host.next_join_id.load(Ordering::Relaxed));
        let newcomer = player("new");
        let new_join = host.ensure_seat_joined(&newcomer).await.unwrap();
        assert_eq!(host.ensure_seat_joined(&a).await.unwrap(), a_join);
        host.reconcile_seats(
            host.call_lock.lock().await,
            &HashSet::from(["sender".into()]),
            Some(next_join),
        )
        .await;
        assert_eq!(take("new", new_join), (Default::default(), 0));
        for (seat, old) in [(&a, a_join), (&b, b_join)] {
            assert!(host.take_events(&seat.seat_id, old).is_err());
            let current = host.ensure_seat_joined(seat).await.unwrap();
            assert_eq!(take(&seat.seat_id, current), (Default::default(), 0));
        }
        let (events, dropped) = other.take_events("a", other_join).unwrap().into_parts();
        assert_eq!((events.len(), dropped), (64, 16));
        assert_eq!(events.front().unwrap().payload, 17);
        let current = host.ensure_seat_joined(&a).await.unwrap();
        send(65).await.unwrap();
        assert!(host.take_events("a", a_join).is_err());
        let (events, dropped) = take("a", current);
        assert_eq!((events.len(), dropped), (64, 1));
        send(65).await.unwrap();
        host.retire();
        assert!(host.take_events("a", current).is_err());
        let replacement = test_space("table", EVENT_HOST).await;
        let replacement_join = replacement.ensure_seat_joined(&a).await.unwrap();
        assert_eq!(
            replacement
                .take_events("a", replacement_join)
                .unwrap()
                .into_parts(),
            (Default::default(), 0)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn seat_batch_concurrent_readers_take_the_count_with_its_events() {
        let host = test_space("table", EVENT_HOST).await;
        let a = player("a");
        let a_join = host.ensure_seat_joined(&a).await.unwrap();
        let send = |n| host.act_raw(&a, None, "send".into(), json!(n), None);
        send(65).await.unwrap();
        let start = Arc::new(tokio::sync::Barrier::new(3));
        let read = || {
            let start = start.clone();
            let host = host.clone();
            tokio::spawn(async move {
                start.wait().await;
                host.take_events("a", a_join).unwrap().into_parts()
            })
        };
        let (one, two) = (read(), read());
        start.wait().await;
        let mut batches = [one.await.unwrap(), two.await.unwrap()];
        batches.sort_by_key(|(events, _)| events.len());
        let [empty, (events, dropped)] = batches;
        assert_eq!(empty, (Default::default(), 0));
        assert_eq!(dropped, 1);
        assert!(
            events
                .into_iter()
                .map(|e| e.payload)
                .eq((2..=65).map(Value::from))
        );

        send(80).await.unwrap();
        let reader = read();
        let (batch, result, _) = tokio::join!(
            reader,
            async {
                start.wait().await;
                send(3).await
            },
            start.wait()
        );
        result.unwrap();
        let mut through = 65;
        for (events, dropped) in [
            batch.unwrap(),
            host.take_events("a", a_join).unwrap().into_parts(),
        ] {
            let count = events.len() as u64 + dropped;
            assert_eq!(events.len() as u64, count.min(64));
            assert!(
                events
                    .into_iter()
                    .map(|e| e.payload)
                    .eq((through + dropped + 1..=through + count).map(Value::from))
            );
            through += count;
        }
        assert_eq!(through, 148);
    }

    #[tokio::test]
    async fn policy_uses_commander_updates_and_runaway_leaves_host_responsive() {
        let host = test_space(
            "arena",
            r#"
                let target = 1, position = 0, samples = 0;
                export default {
                    __makaHostCall(op, input) {
                        if (op === "init") return {policyParams:{target}};
                        if (op === "observe") return {target, position, samples};
                        if (op === "act") {
                            target = input.params.target;
                            return {reply:{ok:true}, policyParams:{target}};
                        }
                    },
                    __makaBinaryTick(action) {
                        samples++;
                        if (action.length) position = action[0];
                        return new Uint8Array([position]);
                    },
                    __makaSetPolicyParams(params) { target = params.target; return null; },
                    __makaPolicyTick(state) {
                        if (target === 99) while (true) {}
                        return new Uint8Array([target + 1]);
                    }
                };
            "#,
        )
        .await;
        let seat = SpaceSeatDescriptor {
            seat_id: "baka".into(),
            actor_id: "baka".into(),
            member_id: "home".into(),
            display_name: "Commander".into(),
            kind: "agent".into(),
        };
        let command =
            |target| host.act_raw(&seat, None, "aim".into(), json!({"target":target}), None);
        let observe = || async { host.observe_raw("baka").await.unwrap().unwrap() };
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            for target in [1, 6] {
                assert_eq!(command(target).await.unwrap()["ok"], true);
                while observe().await["position"] != target + 1 {
                    tokio::task::yield_now().await;
                }
            }
            assert_eq!(command(99).await.unwrap()["ok"], true);
            host.policy.as_ref().unwrap().closed().await;
            assert_eq!(command(4).await.unwrap()["ok"], true);
            let snapshot = observe().await;
            assert_eq!(snapshot["target"], 4);
            assert_eq!(snapshot["position"], 7);
        })
        .await
        .unwrap();
    }

    #[test]
    fn extracts_multi_file_webview_space_assets_and_excludes_host_entry() {
        let manifest = serde_json::json!({
            "id": "community.three-arena",
            "version": "1.0.0",
            "roomSpaces": [{
                "id": "arena",
                "displayName": "3D Arena",
                "hostEntry": "dist/host.js",
                "uiEntry": "web/index.html",
                "uiRuntime": "webview",
                "capabilities": ["reliable", "datagram", "bulk"]
            }]
        });
        let files = BTreeMap::from([
            (
                maka_packages::MANIFEST_FILE.to_owned(),
                serde_json::to_vec(&manifest).unwrap(),
            ),
            ("dist/host.js".to_owned(), b"export default {};".to_vec()),
            (
                "web/index.html".to_owned(),
                b"<!doctype html><script type=module src='./main.mjs'></script>".to_vec(),
            ),
            ("web/main.mjs".to_owned(), b"console.log('ready');".to_vec()),
            (
                "web/assets/hero.glb".to_owned(),
                b"glTF\x02\x00\x00\x00".to_vec(),
            ),
            (
                "web/assets/game.wasm".to_owned(),
                vec![0x00, 0x61, 0x73, 0x6d],
            ),
            ("outside/secret.txt".to_owned(), b"secret".to_vec()),
        ]);
        let package = Package::new(files).unwrap();
        let assets = extract_assets_from_package(&package, "arena")
            .unwrap()
            .expect("arena space present");

        assert_eq!(assets.ui_runtime, RoomSpaceUiRuntime::Webview);
        assert_eq!(assets.ui_entry, "index.html");
        assert!(assets.is_community);
        assert!(assets.ui_assets.contains_key("index.html"));
        assert!(assets.ui_assets.contains_key("main.mjs"));
        assert!(assets.ui_assets.contains_key("assets/hero.glb"));
        assert!(assets.ui_assets.contains_key("assets/game.wasm"));
        assert!(!assets.ui_assets.contains_key("dist/host.js"));
        assert!(!assets.ui_assets.contains_key("outside/secret.txt"));
        assert_eq!(
            assets.ui_asset_hashes.get("assets/game.wasm"),
            Some(&Sha256::digest([0x00, 0x61, 0x73, 0x6d]).into())
        );
        let wasm_sha: [u8; 32] = Sha256::digest([0x00, 0x61, 0x73, 0x6d]).into();
        assert_eq!(
            assets
                .ui_assets_by_sha256
                .get(&wasm_sha)
                .map(|b| b.as_ref()),
            Some([0x00, 0x61, 0x73, 0x6d].as_slice())
        );
    }

    #[test]
    fn large_webview_asset_chunks_under_transport_frame_limit_and_reassembles() {
        assert_eq!(SPACE_ASSET_CHUNK_BYTES % 3, 0);
        let total_len: usize = 13 * 1024 * 1024 + 137;
        let payload: Vec<u8> = (0..total_len)
            .map(|i| ((i * 31 + 7) & 0xff) as u8)
            .collect();
        let expected_sha = hex::encode(Sha256::digest(&payload));

        let frames = build_asset_frames(
            "assets/world.wasm",
            &payload,
            &expected_sha,
            SPACE_ASSET_CHUNK_BYTES,
        );
        let expected_chunks = total_len.div_ceil(SPACE_ASSET_CHUNK_BYTES) as u32;
        assert_eq!(frames.len(), expected_chunks as usize);

        let mut concat_b64 = String::new();
        for (idx, frame) in frames.iter().enumerate() {
            let wire = serde_json::to_vec(frame).unwrap();
            assert!(
                wire.len() < 4 * 1024 * 1024,
                "chunk {idx} wire frame too large: {} bytes",
                wire.len()
            );
            match frame {
                RoomSpaceConnectFrame::Asset {
                    path,
                    sha256,
                    data,
                    chunk_index,
                    chunk_count,
                } => {
                    assert_eq!(path, "assets/world.wasm");
                    assert_eq!(sha256, &expected_sha);
                    assert_eq!(*chunk_index, idx as u32);
                    assert_eq!(*chunk_count, expected_chunks);
                    if idx + 1 < frames.len() {
                        assert!(
                            !data.ends_with('='),
                            "non-final chunk must not carry base64 padding"
                        );
                        assert_eq!(data.len() % 4, 0);
                    }
                    concat_b64.push_str(data);
                }
                other => panic!("unexpected frame: {other:?}"),
            }
        }
        let reassembled = BASE64.decode(&concat_b64).unwrap();
        assert_eq!(reassembled, payload);
        assert_eq!(hex::encode(Sha256::digest(&reassembled)), expected_sha);
    }

    #[test]
    fn webview_connected_frame_omits_ui_source_to_avoid_frame_limit() {
        let huge_html = "<html>".to_owned() + &"a".repeat(16 * 1024 * 1024) + "</html>";
        assert_eq!(
            connected_ui_source(RoomSpaceUiRuntime::Webview, huge_html),
            ""
        );
        assert_eq!(
            connected_ui_source(RoomSpaceUiRuntime::Nsh, "export default 1;".into()),
            "export default 1;"
        );
    }

    #[tokio::test]
    async fn resolved_cache_weak_entries_reclaim_after_strong_arc_drop() {
        let manifest = serde_json::json!({
            "id": "community.weak-cache-test",
            "version": "1.0.0",
            "roomSpaces": [{
                "id": "arena",
                "displayName": "Arena",
                "hostEntry": "host.js",
                "uiEntry": "web/index.html",
                "uiRuntime": "webview"
            }]
        });
        let package = Package::new(BTreeMap::from([
            (
                maka_packages::MANIFEST_FILE.to_owned(),
                serde_json::to_vec(&manifest).unwrap(),
            ),
            ("host.js".to_owned(), b"export default {};".to_vec()),
            ("web/index.html".to_owned(), b"<!doctype html>".to_vec()),
        ]))
        .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let owner_root = Arc::new(
            maka_event_log::root::RootOwner::create(
                &dir.path().join("root"),
                &maka_event_log::root::RootNamespaces {
                    ownership: dir.path().join("owners"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(
            RootStore::open(owner_root, maka_event_log::ROOT_MIGRATIONS)
                .await
                .unwrap(),
        );
        let hub = RoomSpaceHub::new(store, Uuid::new_v4());
        let first = hub
            .extract_assets_cached(&package, "arena")
            .unwrap()
            .unwrap();
        let second = hub
            .extract_assets_cached(&package, "arena")
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(hub.resolved_cache.read().unwrap().len(), 1);

        drop(first);
        drop(second);
        assert!(
            hub.resolved_cache
                .read()
                .unwrap()
                .values()
                .all(|w| w.upgrade().is_none())
        );
    }
}
