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
use api::{ComputerStageSnapshot, StagePhase};
use api::{
    FrameNotice, FrameResult, ReadFrame, StageSnapshot, StageTarget, StageTargetKind, WatchFrames,
    WatchStage,
};
use base64::Engine as _;
use futures_util::StreamExt;
use maka_agent_authority::computer::ComputerPreviewAccess;
use maka_computer_use::{
    AuthorizationFuture, BrowserEffectScope, BrowserPreparationBinding,
    preview::{PreviewAuthority, PreviewKind, PreviewSubject},
};
use maka_plugin_core::runtime::Activation;
use maka_sandbox::workspace::PermissionBasis;
use std::sync::{Mutex, Weak};
use std::time::Duration;
use tokio::sync::watch;

mod foreground;

const MAX_FEEDS: usize = 16;
const FRAME_INTERVAL: Duration = Duration::from_millis(125);
const THUMBNAIL_INTERVAL: Duration = Duration::from_millis(750);

#[derive(Clone)]
pub(super) struct Authority {
    owner: Weak<Computer>,
    access: Arc<dyn ComputerPreviewAccess>,
    // Only the admitted preview worker can install its actual request lifetime.
    effect: Option<CancellationToken>,
    network: maka_sandbox::Network,
}
impl Authority {
    pub(super) async fn new(
        owner: &Arc<Computer>,
        call: &Call,
        basis: PermissionBasis,
    ) -> Result<Self, ToolError> {
        let access = call.authority.retain_preview(&basis).await?;

        Ok(Self {
            owner: Arc::downgrade(owner),
            access,
            effect: None,
            network: browser_access::ceiling(call.scope.sandbox_floor()),
        })
    }
    async fn current(&self, cancellation: &CancellationToken) -> Result<Arc<Computer>, ToolError> {
        if cancellation.is_cancelled()
            || self
                .effect
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(failed("Computer preview closed"));
        }
        let owner = self
            .owner
            .upgrade()
            .ok_or_else(|| failed("Computer preview owner closed"))?;
        if owner.stopping.is_cancelled() {
            return Err(failed("Computer preview owner closed"));
        }
        self.access.current().await?;
        Ok(owner)
    }
}
impl PreviewAuthority for Authority {
    fn authorize(
        &self,
        subject: PreviewSubject,
        cancellation: CancellationToken,
    ) -> AuthorizationFuture {
        let this = self.clone();
        Box::pin(async move {
            this.current(&cancellation).await?;
            match subject {
                PreviewSubject::Native => {
                    if !this.access.current().await?.host_capabilities.desktop {
                        return Err(failed("Desktop preview revoked"));
                    }
                }
                PreviewSubject::Browser { access: browser } => {
                    let configuration = this.access.current().await?;
                    if !configuration.host_capabilities.browser {
                        return Err(failed("Browser preview revoked"));
                    }
                    if let Some(origin) = browser.origin()? {
                        browser_access::network_allowed(&this.network, &origin)?;
                        this.access
                            .granted(&super::browser_access::target(origin))
                            .await?;
                    }
                }
            }
            this.current(&cancellation).await?;
            Ok(())
        })
    }
    fn browser_effect_scope(&self) -> Option<Arc<dyn BrowserEffectScope>> {
        self.effect
            .as_ref()
            .map(|_| Arc::new(self.clone()) as Arc<dyn BrowserEffectScope>)
    }
}
impl BrowserEffectScope for Authority {
    fn check_session_preparation(
        &self,
        binding: BrowserPreparationBinding,
        cancellation: CancellationToken,
    ) -> AuthorizationFuture {
        let this = self.clone();
        Box::pin(async move {
            if this.effect.is_none() {
                return Err(failed("Browser preview has no admitted effect"));
            }
            let invocation = this.access.execution();
            binding.check_scope(
                &invocation.turn_id,
                &maka_computer_use::ExecutionCorrelation::new(invocation.run_id.to_string())
                    .map_err(failed)?,
            )?;
            this.current(&cancellation).await?;
            if this.network != maka_sandbox::Network::Allowed {
                return Err(failed(
                    "Browser preview preparation exceeds the workspace network ceiling",
                ));
            }
            this.current(&cancellation).await?;
            Ok(())
        })
    }
}

#[derive(Default, Clone)]
pub(super) struct Feeds(Arc<Mutex<BTreeMap<String, Weak<Feed>>>>);
struct Feed {
    id: String,
    session: String,
    binding: String,
    requester: Activation,
    caller: Option<maka_host_runtime::application::Caller>,
    stop: CancellationToken,
    epoch: Arc<sessions::Epoch>,
    targets: Vec<String>,
}
struct Lease {
    feeds: Feeds,
    feed: Arc<Feed>,
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.feed.stop.cancel();

        self.feeds.0.lock().unwrap().remove(&self.feed.id);
    }
}

pub(super) async fn call(
    owner: &Arc<Computer>,
    name: &str,
    input: Value,
    context: &Context,
) -> Result<HandlerValue, ToolError> {
    // Client presentation never acquires the original native input capability.
    if context.scope().identity.agent().is_some() {
        return Err(failed(
            "Computer Stage is a client capability, not an Agent tool",
        ));
    }
    let value = match name {
        "presentTarget" => {
            let input: api::PresentTarget = serde_json::from_value(input).map_err(failed)?;
            return foreground::present_target(owner, input, context).await;
        }
        "watchStage" => {
            let input: WatchStage = serde_json::from_value(input).map_err(failed)?;
            check_session(owner, &input.session_id).await?;
            watch_stage(owner, &input.session_id, context).await?
        }
        "watchFrames" => {
            let input: WatchFrames = serde_json::from_value(input).map_err(failed)?;
            check_session(owner, &input.session_id).await?;
            watch_frames(owner, input, context).await?
        }
        "readFrame" => {
            let input: ReadFrame = serde_json::from_value(input).map_err(failed)?;
            serde_json::to_value(read_frame(owner, input, context).await?).map_err(failed)?
        }
        _ => return Err(failed("Unknown Computer Stage method")),
    };
    Ok(HandlerValue::Json(value))
}

async fn check_session(owner: &Computer, session: &str) -> Result<(), ToolError> {
    owner.store.session(session).await.map_err(failed)?;
    Ok(())
}
fn epoch_authority(epoch: &sessions::Epoch, stop: &CancellationToken) -> Option<Arc<Authority>> {
    let mut authority = match &*epoch.state.lock().unwrap() {
        sessions::State::Live { authority, .. } => authority.as_ref().clone(),
        _ => return None,
    };
    authority.effect = Some(stop.clone());
    Some(Arc::new(authority))
}
fn current_epoch(
    owner: &Computer,
    session: &str,
    binding: &str,
) -> Result<Arc<sessions::Epoch>, ToolError> {
    owner
        .sessions
        .preview_epoch(session)
        .filter(|epoch| epoch.id == binding)
        .ok_or_else(|| failed("Computer preview binding retired"))
}

async fn stage(
    owner: &Arc<Computer>,
    session: &str,
    stop: &CancellationToken,
) -> Result<ComputerStageSnapshot, ToolError> {
    let mut stage = StageSnapshot {
        session_id: session.into(),
        binding_id: None,
        revision: 0,
        targets: vec![],
        active_target_id: None,
    };
    let Some(epoch) = owner.sessions.preview_epoch(session) else {
        return Ok(ComputerStageSnapshot {
            stage,
            phase: Some(StagePhase::Idle),
            mode: None,
        });
    };
    if epoch.phase() == StagePhase::Finished && !epoch.allowed(owner, session).await? {
        epoch.end(false)
    }
    let snapshot = epoch.snapshot();
    stage.binding_id = Some(epoch.id.clone());
    stage.revision = snapshot.revision;
    let authority = epoch_authority(&epoch, stop);
    for t in snapshot.targets {
        if let Some(a) = authority.as_ref() {
            match epoch
                .preview
                .authorize(&t.id, a.clone(), stop.clone())
                .await
            {
                Ok(()) => {}
                Err(ToolError::Failed(_)) => continue,
                Err(e) => return Err(e),
            }
        }
        stage.targets.push(StageTarget {
            id: t.id,
            title: t.label,
            revision: t.revision,
            kind: match t.kind {
                PreviewKind::App => StageTargetKind::App,
                PreviewKind::Tab(_) => StageTargetKind::Browser,
            },
        });
    }
    stage.active_target_id = snapshot
        .active_target
        .filter(|id| stage.targets.iter().any(|t| &t.id == id));
    Ok(ComputerStageSnapshot {
        stage,
        phase: Some(epoch.phase()),
        mode: epoch.preview.current_mode(),
    })
}

async fn watch_stage(
    owner: &Arc<Computer>,
    session: &str,
    context: &Context,
) -> Result<Value, ToolError> {
    let mut last = None;
    loop {
        let activity = owner.sessions.preview_changed.notified();
        tokio::pin!(activity);
        activity.as_mut().enable();
        let mut registry = owner
            .sessions
            .preview_epoch(session)
            .map(|epoch| epoch.preview.subscribe());
        let value = stage(owner, session, &context.scope().cancellation).await?;
        if last.as_ref() != Some(&value) {
            tokio::select! { biased;
                () = context.scope().cancellation.cancelled() => break,
                () = owner.stopping.cancelled() => break,
                result = context.emit(serde_json::to_value(&value).map_err(failed)?) => result.map_err(failed)?,
            }
            last = Some(value);
        }
        tokio::select! { biased;
            () = context.scope().cancellation.cancelled() => break,
            () = owner.stopping.cancelled() => break,
            () = &mut activity => {},
            _ = async {
                match registry.as_mut() {
                    Some(changes) => { let _ = changes.changed().await; },
                    None => std::future::pending::<()>().await,
                }
            } => {},

        }
    }
    serde_json::to_value(last.ok_or_else(|| failed("Stage closed"))?).map_err(failed)
}

async fn watch_frames(
    owner: &Arc<Computer>,
    input: WatchFrames,
    context: &Context,
) -> Result<Value, ToolError> {
    if input.target_ids.is_empty()
        || input.target_ids.len() > maka_computer_use::preview::MAX_PREVIEW_TARGETS
        || input
            .target_ids
            .iter()
            .enumerate()
            .any(|(index, id)| input.target_ids[..index].contains(id))
        || input
            .selected_target_id
            .as_ref()
            .is_some_and(|id| !input.target_ids.contains(id))
    {
        return Err(failed(
            "Computer preview requires one to five distinct owned targets",
        ));
    }
    let epoch = current_epoch(owner, &input.session_id, &input.binding_id)?;
    if !epoch.allowed(owner, &input.session_id).await? {
        return Err(failed("Preview authority expired"));
    }
    let snapshot = epoch.snapshot();
    if input.target_ids.iter().any(|id| {
        !snapshot
            .targets
            .iter()
            .any(|target| &target.id == id && target.epoch == epoch.id)
    }) {
        return Err(failed(
            "Computer preview target does not belong to this binding",
        ));
    }
    let stop = context.scope().cancellation.child_token();
    let feed = Arc::new(Feed {
        id: uuid::Uuid::new_v4().to_string(),
        session: input.session_id,
        binding: input.binding_id,
        requester: context.requester().clone(),
        caller: context.caller().cloned(),
        stop: stop.clone(),
        epoch,
        targets: input.target_ids,
    });
    {
        let mut feeds = owner.previews.0.lock().unwrap();
        feeds.retain(|_, feed| feed.strong_count() > 0);
        if feeds.len() >= MAX_FEEDS {
            return Err(failed("Too many Computer preview subscriptions"));
        }
        feeds.insert(feed.id.clone(), Arc::downgrade(&feed));
    }
    let _lease = Lease {
        feeds: owner.previews.clone(),
        feed: feed.clone(),
    };

    let epoch = &feed.epoch;
    let mut changed = epoch.changed.subscribe();
    let mut registry = epoch.preview.subscribe();
    let mut subscriptions = vec![];
    if epoch.phase() == StagePhase::Live {
        for id in &feed.targets {
            let mut producers = epoch.producers.lock().unwrap();
            producers.retain(|_, tx| tx.receiver_count() != 0);
            let tx = producers
                .entry(id.clone())
                .or_insert_with(|| watch::channel(()).0);
            let start = tx.receiver_count() == 0;
            subscriptions.push(tx.subscribe());
            if start {
                let interval = if input.selected_target_id.as_ref() == Some(id) {
                    FRAME_INTERVAL
                } else {
                    THUMBNAIL_INTERVAL
                };
                owner.tasks.spawn(produce(
                    owner.clone(),
                    epoch.clone(),
                    feed.session.clone(),
                    id.clone(),
                    interval,
                    tx.clone(),
                ));
            }
        }
    }
    let mut emitted = BTreeMap::new();
    let mut last = None;
    loop {
        changed.borrow_and_update();
        let phase = epoch.phase();
        if phase == StagePhase::Stopped {
            break;
        }
        let snapshot = epoch.snapshot();
        for id in &feed.targets {
            let frame = epoch.frames.lock().unwrap().get(id).cloned();
            let Some(frame) = frame else { continue };
            if !snapshot
                .targets
                .iter()
                .any(|t| t.id == *id && t.revision == frame.revision)
                || emitted.get(id) == Some(&frame.sequence)
            {
                continue;
            }
            let notice = FrameNotice {
                session_id: feed.session.clone(),
                binding_id: feed.binding.clone(),
                feed_id: feed.id.clone(),
                target_id: id.clone(),
                sequence: frame.sequence,
            };
            tokio::select! {biased;_=stop.cancelled()=>break,_=owner.stopping.cancelled()=>break,result=context.emit(serde_json::to_value(&notice).map_err(failed)?)=>result.map_err(failed)?}
            emitted.insert(id, frame.sequence);
            last = Some(notice);
        }
        if phase == StagePhase::Finished && last.is_none() {
            break;
        }
        tokio::select! {biased;_=stop.cancelled()=>break,_=owner.stopping.cancelled()=>break,r=registry.changed()=>r.map_err(failed)?,r=changed.changed()=>r.map_err(failed)?}
    }
    serde_json::to_value(last.unwrap_or(FrameNotice {
        session_id: feed.session.clone(),
        binding_id: feed.binding.clone(),
        feed_id: feed.id.clone(),
        target_id: String::new(),
        sequence: 0,
    }))
    .map_err(failed)
}
async fn produce(
    owner: Arc<Computer>,
    epoch: Arc<sessions::Epoch>,
    session: String,
    id: String,
    interval: Duration,
    subscribers: watch::Sender<()>,
) {
    let stop = owner.stopping.child_token();
    let _guard = stop.drop_guard_ref();
    let mut registry = epoch.preview.subscribe();
    let Some(a) = epoch_authority(&epoch, &stop) else {
        return;
    };
    if let Err(error) = epoch.preview.authorize(&id, a.clone(), stop.clone()).await {
        tracing::warn!("Preview unavailable: {error}");
        return;
    }
    let mut updates = epoch.preview.updates(&id);
    let mut initial = true;
    loop {
        if epoch.phase() != StagePhase::Live || !epoch.preview.targets().iter().any(|t| t.id == id)
        {
            break;
        }
        let ready = async {
            if let Some(stream) = &mut updates {
                match stream.next().await {
                    Some(Ok(())) => {}
                    Some(Err(e)) => {
                        tracing::warn!("Stage stream stopped: {e}");
                        updates = None
                    }
                    None => return false,
                }
            } else if !initial {
                tokio::time::sleep(interval).await
            }
            true
        };
        tokio::select! {biased;_=stop.cancelled()=>break,_=subscribers.closed()=>break,_=registry.changed()=>continue,ok=ready=>if !ok{break}}
        initial = false;
        let frame = tokio::select! {biased;_=stop.cancelled()=>break,_=subscribers.closed()=>break,r=epoch.preview.capture(&id,a.clone(),stop.clone())=>r};
        match frame {
            Ok(f) => {
                let data = match tokio::task::spawn_blocking(move || {
                    base64::engine::general_purpose::STANDARD.encode(f.bytes)
                })
                .await
                {
                    Ok(data) => data,
                    Err(error) => {
                        tracing::error!(%error,"Frame encoding failed");
                        break;
                    }
                };
                epoch.publish(&session, &id, f.revision, data, f.width, f.height)
            }
            Err(error) => {
                tracing::warn!("Preview capture ended: {error}");
                break;
            }
        }
    }
}
async fn read_frame(
    owner: &Arc<Computer>,
    input: ReadFrame,
    context: &Context,
) -> Result<FrameResult, ToolError> {
    let feed = viewer_feed(
        owner,
        &input.session_id,
        &input.binding_id,
        &input.feed_id,
        context,
    )?;
    if !feed.targets.contains(&input.target_id) {
        return Err(failed("Target outside viewer subscription"));
    }
    let epoch = &feed.epoch;
    if let Some(authority) = epoch_authority(epoch, &feed.stop) {
        epoch
            .preview
            .authorize(&input.target_id, authority, feed.stop.clone())
            .await?;
    } else if epoch.phase() != StagePhase::Finished
        || !epoch.allowed(owner, &input.session_id).await?
    {
        return Err(failed("Preview retired"));
    }
    if feed.stop.is_cancelled()
        || context.scope().cancellation.is_cancelled()
        || owner.stopping.is_cancelled()
    {
        return Err(failed("Preview closed"));
    }
    let frame = epoch.frames.lock().unwrap().get(&input.target_id).cloned();
    if let Some(f) = frame
        && f.sequence > input.after
        && epoch
            .snapshot()
            .targets
            .iter()
            .any(|t| t.id == f.target_id && t.revision == f.revision)
    {
        return Ok(FrameResult::Frame {
            frame: f.as_ref().clone(),
        });
    }
    Ok(FrameResult::Pending)
}
fn viewer_feed(
    owner: &Arc<Computer>,
    session: &str,
    binding: &str,
    feed_id: &str,
    context: &Context,
) -> Result<Arc<Feed>, ToolError> {
    let feed = owner
        .previews
        .0
        .lock()
        .unwrap()
        .get(feed_id)
        .and_then(Weak::upgrade)
        .ok_or_else(|| failed("Computer preview subscription is closed"))?;
    if feed.session != session
        || feed.binding != binding
        || feed.requester != *context.requester()
        || feed.caller.as_ref() != context.caller()
        || feed.stop.is_cancelled()
    {
        return Err(failed(
            "Computer preview belongs to another viewer, Session or binding",
        ));
    }
    current_epoch(owner, session, binding)?;
    Ok(feed)
}
