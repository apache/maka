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

use std::{
    collections::HashMap,
    ffi::{CStr, c_char, c_void},
    future::Future,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use maka_mobile_core::bridge::{Bridge, ConnectedHostInfo};
use maka_remote_client::RemoteCallHandle;
use serde_json::{Value, json};
use tokio::task::JoinSet;

use crate::intents::{
    ASK_PREFLIGHT_RPC_TIMEOUT, AskBakaOutcome, AskBakaRequest, BotOutboxReply, CallbackHandle,
    ConnectedHostCandidate, DEFAULT_FAST_PATH_TIMEOUT, FastSlowDecision, MakaIntentCallback,
    ObservationSnapshot, POLL_RPC_TIMEOUT, PollStep, ReplyPollTracker, SESSION_HOST_RPC_TIMEOUT,
    SESSION_LIST_TOTAL_TIMEOUT, SendOutcome, SessionEntityDto, SessionEntityId,
    SessionListResponse, WaitReplyOutcome, extract_assistant_reply_from_history,
    extract_bot_reply_from_outbox, filter_and_rank_sessions, parse_observation, parse_send_result,
    race_fast_path, sanitize_send_rejection, select_preferred_root,
};

static BRIDGE: OnceLock<Arc<Bridge>> = OnceLock::new();

const OBSERVE_POLL_INTERVAL: Duration = Duration::from_millis(350);
const EMPTY_REPLY_RETRIES: u8 = 3;

const ASK_FALLBACK_JSON: &str = r#"{"kind":"error","errorCode":"execution_failed","errorMessage":"Baka could not complete the request. Please try again."}"#;
const LIST_FALLBACK_JSON: &str = r#"{"sessions":[]}"#;

pub(crate) fn register(bridge: Arc<Bridge>) {
    let _ = BRIDGE.set(bridge);
}

async fn bounded_rpc<T, E, F>(deadline: Instant, cap: Duration, fut: F) -> Result<T, RpcAbort>
where
    F: Future<Output = Result<T, E>>,
    E: std::fmt::Display,
{
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(RpcAbort::TimedOut);
    }
    match tokio::time::timeout(remaining.min(cap), fut).await {
        Ok(Ok(val)) => Ok(val),
        Ok(Err(err)) => {
            log::warn!("iOS AppIntent RPC failed: {err}");
            Err(RpcAbort::Failed)
        }
        Err(_) => Err(RpcAbort::TimedOut),
    }
}

enum RpcAbort {
    TimedOut,
    Failed,
}

async fn list_intent_sessions(bridge: &Arc<Bridge>, query: Option<&str>) -> SessionListResponse {
    let deadline = Instant::now() + SESSION_LIST_TOTAL_TIMEOUT;
    let (_, connected) = bridge.intent_hosts_snapshot().await;
    let mut set = JoinSet::new();

    for host in connected.into_iter().filter(|h| h.has_agent) {
        let Ok(root_parsed) = host.root_id.parse() else {
            continue;
        };
        let Ok(calls) = bridge.remote_calls_for_root(&root_parsed) else {
            continue;
        };
        set.spawn(async move { fetch_host_sessions(host, calls, deadline).await });
    }

    let mut collected = Vec::new();
    let collect_all = async {
        while let Some(res) = set.join_next().await {
            if let Ok(mut host_sessions) = res {
                collected.append(&mut host_sessions);
            }
        }
    };
    let _ = tokio::time::timeout(
        deadline.saturating_duration_since(Instant::now()),
        collect_all,
    )
    .await;

    SessionListResponse {
        sessions: filter_and_rank_sessions(collected, query),
    }
}

async fn fetch_host_sessions(
    host: ConnectedHostInfo,
    calls: RemoteCallHandle,
    deadline: Instant,
) -> Vec<SessionEntityDto> {
    let mut sessions = Vec::new();
    let bot_session_id = bounded_rpc(
        deadline,
        SESSION_HOST_RPC_TIMEOUT,
        calls.query("agent", "botOutbox", json!({ "limit": 0 })),
    )
    .await
    .ok()
    .and_then(|outbox| {
        outbox["activeSessionId"]
            .as_str()
            .or_else(|| outbox["sessionId"].as_str())
            .map(str::to_owned)
    });

    if let Some(ref bot_id) = bot_session_id
        && let Some(entity_id) = SessionEntityId::new(&host.root_id, bot_id)
    {
        sessions.push(SessionEntityDto {
            id: entity_id.encode(),
            title: "Baka".to_owned(),
            host_name: host.host_name.clone(),
            is_baka: true,
        });
    }

    let list_input = json!({
        "kind": "agent",
        "filter": "all",
        "includeArchived": false,
        "rootsOnly": true,
        "scope": { "kind": "all" },
        "titleQuery": "",
        "position": { "kind": "start" }
    });
    if let Ok(page) = bounded_rpc(
        deadline,
        SESSION_HOST_RPC_TIMEOUT,
        calls.query("agent", "list", list_input),
    )
    .await
        && let Some(rows) = page["sessions"].as_array()
    {
        for row in rows.iter().take(24) {
            let Some(session_id) = row["id"].as_str() else {
                continue;
            };
            if bot_session_id.as_deref() == Some(session_id) {
                continue;
            }
            let Some(entity_id) = SessionEntityId::new(&host.root_id, session_id) else {
                continue;
            };
            let title = row["title"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Untitled Chat")
                .to_owned();
            sessions.push(SessionEntityDto {
                id: entity_id.encode(),
                title,
                host_name: host.host_name.clone(),
                is_baka: false,
            });
        }
    }

    sessions
}

async fn resolve_intent_sessions(bridge: &Arc<Bridge>, ids: &[String]) -> SessionListResponse {
    let deadline = Instant::now() + SESSION_LIST_TOTAL_TIMEOUT;
    let (_, connected) = bridge.intent_hosts_snapshot().await;
    let hosts_by_root: HashMap<String, ConnectedHostInfo> = connected
        .into_iter()
        .filter(|h| h.has_agent)
        .map(|h| (h.root_id.clone(), h))
        .collect();

    let mut set = JoinSet::new();
    let mut seen = HashMap::<String, ()>::new();

    for raw_id in ids {
        if seen.insert(raw_id.clone(), ()).is_some() {
            continue;
        }
        let Some(parsed) = SessionEntityId::parse(raw_id) else {
            continue;
        };
        let Some(host) = hosts_by_root.get(parsed.root_id()).cloned() else {
            continue;
        };
        let Ok(root_parsed) = host.root_id.parse() else {
            continue;
        };
        let Ok(calls) = bridge.remote_calls_for_root(&root_parsed) else {
            continue;
        };
        let encoded_id = parsed.encode();
        let session_id = parsed.session_id().to_owned();
        set.spawn(async move {
            resolve_single_session(encoded_id, session_id, host, calls, deadline).await
        });
    }

    let mut resolved = HashMap::<String, SessionEntityDto>::new();
    let collect_all = async {
        while let Some(res) = set.join_next().await {
            if let Ok(Some(dto)) = res {
                resolved.insert(dto.id.clone(), dto);
            }
        }
    };
    let _ = tokio::time::timeout(
        deadline.saturating_duration_since(Instant::now()),
        collect_all,
    )
    .await;

    let sessions = ids
        .iter()
        .filter_map(|id| resolved.get(id).cloned())
        .collect();
    SessionListResponse { sessions }
}

async fn resolve_single_session(
    encoded_id: String,
    session_id: String,
    host: ConnectedHostInfo,
    calls: RemoteCallHandle,
    deadline: Instant,
) -> Option<SessionEntityDto> {
    let obs_raw = bounded_rpc(
        deadline,
        SESSION_HOST_RPC_TIMEOUT,
        calls.query("agent", "observe", json!({ "sessionId": session_id })),
    )
    .await
    .ok()?;
    if obs_raw["session"]["kind"].as_str() != Some("agent") {
        return None;
    }
    let outbox = bounded_rpc(
        deadline,
        SESSION_HOST_RPC_TIMEOUT,
        calls.query(
            "agent",
            "botOutbox",
            json!({ "sessionId": session_id, "limit": 0 }),
        ),
    )
    .await
    .ok();
    let is_baka = outbox
        .as_ref()
        .and_then(|v| v["isBot"].as_bool())
        .unwrap_or(false);
    let title = if is_baka {
        "Baka".to_owned()
    } else {
        obs_raw["session"]["title"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Untitled Chat")
            .to_owned()
    };
    Some(SessionEntityDto {
        id: encoded_id,
        title,
        host_name: host.host_name,
        is_baka,
    })
}

struct AskTarget {
    root_id: String,
    session_id: String,
    label: String,
    is_bot: bool,
    calls: RemoteCallHandle,
    baseline_obs: ObservationSnapshot,
    baseline_outbox_through: Option<u64>,
}

async fn resolve_ask_target(
    bridge: &Arc<Bridge>,
    explicit_entity_id: Option<&str>,
    deadline: Instant,
) -> Result<AskTarget, (&'static str, &'static str)> {
    let (has_profiles, connected) = bridge.intent_hosts_snapshot().await;

    let (root_id, session_id, explicit) = if let Some(raw_id) = explicit_entity_id {
        let parsed = SessionEntityId::parse(raw_id).ok_or((
            "execution_failed",
            "The selected chat is no longer available.",
        ))?;
        let online = connected
            .iter()
            .any(|h| h.root_id == parsed.root_id() && h.has_agent);
        if !online {
            return Err((
                "host_offline",
                "The computer for this chat is currently offline.",
            ));
        }
        (
            parsed.root_id().to_owned(),
            Some(parsed.session_id().to_owned()),
            true,
        )
    } else {
        if !has_profiles {
            return Err((
                "not_paired",
                "No paired computer is available. Open Maka to pair a computer first.",
            ));
        }
        let candidates: Vec<ConnectedHostCandidate> = connected
            .iter()
            .map(|h| ConnectedHostCandidate {
                root_id: h.root_id.clone(),
                connection_id: h.connection_id,
                has_agent: h.has_agent,
            })
            .collect();
        let Some(root_id) = select_preferred_root(&candidates) else {
            return Err(("host_offline", "No paired computer is currently connected."));
        };
        (root_id, None, false)
    };

    let root_parsed = root_id.parse().map_err(|_| {
        (
            "host_offline",
            "Your paired Maka computer could not be reached.",
        )
    })?;
    let calls = bridge.remote_calls_for_root(&root_parsed).map_err(|err| {
        log::warn!("iOS AppIntent remote_calls_for_root failed: {err}");
        (
            "host_offline",
            "Your paired Maka computer is currently offline.",
        )
    })?;

    let (session_id, is_bot, baseline_outbox_through) = if let Some(explicit_session) = session_id {
        let outbox = bounded_rpc(
            deadline,
            ASK_PREFLIGHT_RPC_TIMEOUT,
            calls.query(
                "agent",
                "botOutbox",
                json!({ "sessionId": explicit_session, "limit": 0 }),
            ),
        )
        .await
        .map_err(|_| {
            (
                "host_offline",
                "Your paired Maka computer took too long to respond. Please try again.",
            )
        })?;
        let is_bot = outbox["isBot"].as_bool().unwrap_or(false);
        let through = is_bot.then(|| outbox["through"].as_u64().unwrap_or(0));
        (explicit_session, is_bot, through)
    } else {
        let outbox = bounded_rpc(
            deadline,
            ASK_PREFLIGHT_RPC_TIMEOUT,
            calls.query("agent", "botOutbox", json!({ "limit": 0 })),
        )
        .await
        .ok();
        if let Some(ref outbox) = outbox
            && let Some(active_id) = outbox["activeSessionId"]
                .as_str()
                .or_else(|| outbox["sessionId"].as_str())
        {
            (
                active_id.to_owned(),
                true,
                Some(outbox["through"].as_u64().unwrap_or(0)),
            )
        } else {
            let opened = bounded_rpc(
                deadline,
                ASK_PREFLIGHT_RPC_TIMEOUT,
                calls.mutate("agent", "openBot", json!({})),
            )
            .await
            .map_err(|abort| match abort {
                RpcAbort::TimedOut => (
                    "host_offline",
                    "Your paired Maka computer took too long to respond. Please try again.",
                ),
                RpcAbort::Failed => (
                    "execution_failed",
                    "Could not open Baka on your computer. Open Maka and try again.",
                ),
            })?;
            if opened["kind"].as_str() != Some("opened") {
                log::warn!("iOS AppIntent openBot rejected: {opened}");
                return Err((
                    "execution_failed",
                    "Could not open Baka on your computer. Open Maka and try again.",
                ));
            }
            let opened_id = opened["sessionId"].as_str().ok_or((
                "execution_failed",
                "Could not open Baka on your computer. Open Maka and try again.",
            ))?;
            let head = bounded_rpc(
                deadline,
                ASK_PREFLIGHT_RPC_TIMEOUT,
                calls.query(
                    "agent",
                    "botOutbox",
                    json!({ "sessionId": opened_id, "limit": 0 }),
                ),
            )
            .await
            .map_err(|_| {
                (
                    "host_offline",
                    "Your paired Maka computer took too long to respond. Please try again.",
                )
            })?;
            (
                opened_id.to_owned(),
                true,
                Some(head["through"].as_u64().unwrap_or(0)),
            )
        }
    };

    let obs_raw = bounded_rpc(
        deadline,
        ASK_PREFLIGHT_RPC_TIMEOUT,
        calls.query("agent", "observe", json!({ "sessionId": session_id })),
    )
    .await
    .map_err(|_| {
        (
            "host_offline",
            "Your paired Maka computer took too long to respond. Please try again.",
        )
    })?;
    let baseline_obs = parse_observation(&obs_raw);
    let label = if is_bot {
        "Baka".to_owned()
    } else if explicit {
        baseline_obs
            .session_title
            .clone()
            .unwrap_or_else(|| "Your chat".to_owned())
    } else {
        "Baka".to_owned()
    };

    Ok(AskTarget {
        root_id,
        session_id,
        label,
        is_bot,
        calls,
        baseline_obs,
        baseline_outbox_through,
    })
}

async fn ask_baka_intent(
    bridge: &Arc<Bridge>,
    request: AskBakaRequest,
    fast_timeout: Duration,
) -> AskBakaOutcome {
    let question = request.question.trim();
    if question.is_empty() {
        return AskBakaOutcome::error("empty_question", "Please say or enter a question for Baka.");
    }

    let deadline = Instant::now() + fast_timeout;
    let target =
        match resolve_ask_target(bridge, request.session_entity_id.as_deref(), deadline).await {
            Ok(target) => target,
            Err((code, msg)) => return AskBakaOutcome::error(code, msg),
        };

    let send_payload = json!({
        "mentions": [],
        "replyTo": null,
        "onComplete": null,
        "quotes": [],
        "backend": null,
        "expectedRunId": null,
        "delivery": "steer",
        "attachments": [],
        "sessionId": target.session_id,
        "message": question,
    });
    let send_raw = match bounded_rpc(
        deadline,
        ASK_PREFLIGHT_RPC_TIMEOUT,
        target.calls.mutate("agent", "send", send_payload),
    )
    .await
    {
        Ok(result) => result,
        Err(RpcAbort::TimedOut) => {
            return AskBakaOutcome::error(
                "host_offline",
                "Your paired Maka computer took too long to respond. Please try again.",
            );
        }
        Err(RpcAbort::Failed) => {
            return AskBakaOutcome::error(
                "execution_failed",
                "Could not send your question. Open Maka to check your connection.",
            );
        }
    };

    let expected_run_id = match parse_send_result(&send_raw) {
        SendOutcome::Started { run_id } => run_id,
        SendOutcome::Queued | SendOutcome::Other => None,
        SendOutcome::Rejected { reason } => {
            log::warn!("iOS AppIntent agent.send rejected: {reason}");
            return AskBakaOutcome::error("execution_failed", sanitize_send_rejection(&reason));
        }
    };

    let remaining = deadline.saturating_duration_since(Instant::now());
    let decision = race_fast_path(
        target.root_id.clone(),
        target.session_id.clone(),
        remaining,
        wait_for_reply(&target, expected_run_id, deadline),
    )
    .await;

    match decision {
        FastSlowDecision::Completed {
            root_id,
            session_id,
            reply,
        } => AskBakaOutcome::completed(root_id, session_id, &reply),
        FastSlowDecision::DeferredToLiveActivity {
            root_id,
            session_id,
            waiting_for_user,
        } => {
            crate::merge_deferred_live_activity(waiting_for_user);
            if waiting_for_user {
                AskBakaOutcome::waiting_for_user(root_id, session_id, &target.label)
            } else {
                AskBakaOutcome::deferred(root_id, session_id, &target.label)
            }
        }
        FastSlowDecision::Failed { code, message } => AskBakaOutcome::error(code, message),
    }
}

async fn wait_for_reply(
    target: &AskTarget,
    expected_run_id: Option<String>,
    deadline: Instant,
) -> WaitReplyOutcome {
    let mut tracker = ReplyPollTracker::new(&target.baseline_obs, expected_run_id);
    let mut empty_after_completion: u8 = 0;

    loop {
        tokio::time::sleep(OBSERVE_POLL_INTERVAL).await;
        let obs_raw = match bounded_rpc(
            deadline,
            POLL_RPC_TIMEOUT,
            target.calls.query(
                "agent",
                "observe",
                json!({ "sessionId": target.session_id }),
            ),
        )
        .await
        {
            Ok(raw) => raw,
            Err(_) => {
                // Message was already accepted; retry transient errors until the
                // fast-path budget expires and hands off to Live Activity.
                continue;
            }
        };

        let obs = parse_observation(&obs_raw);
        let (target_turn_id, target_run_id, through) = match tracker.observe(&obs) {
            PollStep::KeepPolling => {
                empty_after_completion = 0;
                continue;
            }
            PollStep::WaitingForUser => return WaitReplyOutcome::WaitingForUser,
            PollStep::ReadyToRead {
                target_turn_id,
                target_run_id,
                through,
            } => (target_turn_id, target_run_id, through),
        };

        if target.is_bot {
            let baseline_seq = target.baseline_outbox_through.unwrap_or(0);
            let outbox = match bounded_rpc(
                deadline,
                POLL_RPC_TIMEOUT,
                target.calls.query(
                    "agent",
                    "botOutbox",
                    json!({
                        "sessionId": target.session_id,
                        "after": baseline_seq,
                        "limit": 50,
                    }),
                ),
            )
            .await
            {
                Ok(page) => page,
                Err(_) => continue,
            };

            match extract_bot_reply_from_outbox(&outbox, baseline_seq, target_turn_id.as_deref()) {
                BotOutboxReply::Text(reply) => return WaitReplyOutcome::Completed(reply),
                BotOutboxReply::NonTextUpdate => {
                    return WaitReplyOutcome::Completed(
                        "Baka sent an update. Open Maka to view it.".to_owned(),
                    );
                }
                BotOutboxReply::Empty => {
                    empty_after_completion = empty_after_completion.saturating_add(1);
                    if empty_after_completion >= EMPTY_REPLY_RETRIES {
                        return WaitReplyOutcome::Failed(
                            "Baka finished without a spoken reply. Open Maka to view the session.",
                        );
                    }
                }
            }
        } else {
            let history: Value = match bounded_rpc(
                deadline,
                POLL_RPC_TIMEOUT,
                target.calls.query(
                    "agent",
                    "history",
                    json!({
                        "sessionId": target.session_id,
                        "through": through,
                        "position": { "kind": "tail" },
                        "includeThinking": false,
                        "view": "chat",
                    }),
                ),
            )
            .await
            {
                Ok(page) => page,
                Err(_) => continue,
            };

            if let Some(reply) = extract_assistant_reply_from_history(
                &history,
                target_turn_id.as_deref(),
                target_run_id.as_deref(),
            ) {
                return WaitReplyOutcome::Completed(reply);
            }

            empty_after_completion = empty_after_completion.saturating_add(1);
            if empty_after_completion >= EMPTY_REPLY_RETRIES {
                return WaitReplyOutcome::Failed(
                    "Your chat finished without a spoken reply. Open Maka to view the session.",
                );
            }
        }
    }
}

// SAFETY: Swift passes a valid NUL-terminated UTF-8 pointer (when non-null)
// for the synchronous FFI entry duration, and owns context until callback fires once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maka_intents_ask_baka(
    request_json_utf8: *const c_char,
    fast_timeout_ms: u32,
    context: *mut c_void,
    callback: Option<MakaIntentCallback>,
) {
    let handle = CallbackHandle::new(context, callback, ASK_FALLBACK_JSON);
    let Some(bridge) = BRIDGE.get() else {
        handle.invoke(&AskBakaOutcome::error(
            "bridge_unavailable",
            "Maka is still starting up. Open Maka once and try again.",
        ));
        return;
    };
    if request_json_utf8.is_null() {
        handle.invoke(&AskBakaOutcome::error(
            "execution_failed",
            "Missing question payload.",
        ));
        return;
    }
    let raw = unsafe { CStr::from_ptr(request_json_utf8) }.to_string_lossy();
    let request: AskBakaRequest = match serde_json::from_str(&raw) {
        Ok(req) => req,
        Err(err) => {
            log::warn!("iOS AppIntent invalid AskBakaRequest JSON: {err}");
            handle.invoke(&AskBakaOutcome::error(
                "execution_failed",
                "Could not read the request. Please try again.",
            ));
            return;
        }
    };
    let timeout = if fast_timeout_ms == 0 {
        DEFAULT_FAST_PATH_TIMEOUT
    } else {
        Duration::from_millis(u64::from(fast_timeout_ms))
    };
    let task_bridge = bridge.clone();
    bridge.runtime().spawn(async move {
        let outcome = ask_baka_intent(&task_bridge, request, timeout).await;
        handle.invoke(&outcome);
    });
}

// SAFETY: Swift passes a valid NUL-terminated UTF-8 pointer (when non-null)
// for the synchronous FFI entry duration, and owns context until callback fires once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maka_intents_list_sessions(
    query_utf8: *const c_char,
    context: *mut c_void,
    callback: Option<MakaIntentCallback>,
) {
    let handle = CallbackHandle::new(context, callback, LIST_FALLBACK_JSON);
    let Some(bridge) = BRIDGE.get() else {
        handle.invoke(&SessionListResponse {
            sessions: Vec::new(),
        });
        return;
    };
    let query = if query_utf8.is_null() {
        None
    } else {
        Some(
            unsafe { CStr::from_ptr(query_utf8) }
                .to_string_lossy()
                .into_owned(),
        )
    };
    let task_bridge = bridge.clone();
    bridge.runtime().spawn(async move {
        let response = list_intent_sessions(&task_bridge, query.as_deref()).await;
        handle.invoke(&response);
    });
}

// SAFETY: Swift passes a valid NUL-terminated UTF-8 pointer (when non-null)
// for the synchronous FFI entry duration, and owns context until callback fires once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maka_intents_resolve_sessions(
    ids_json_utf8: *const c_char,
    context: *mut c_void,
    callback: Option<MakaIntentCallback>,
) {
    let handle = CallbackHandle::new(context, callback, LIST_FALLBACK_JSON);
    let Some(bridge) = BRIDGE.get() else {
        handle.invoke(&SessionListResponse {
            sessions: Vec::new(),
        });
        return;
    };
    let ids: Vec<String> = if ids_json_utf8.is_null() {
        Vec::new()
    } else {
        let raw = unsafe { CStr::from_ptr(ids_json_utf8) }.to_string_lossy();
        serde_json::from_str(&raw).unwrap_or_default()
    };
    let task_bridge = bridge.clone();
    bridge.runtime().spawn(async move {
        let response = resolve_intent_sessions(&task_bridge, &ids).await;
        handle.invoke(&response);
    });
}
