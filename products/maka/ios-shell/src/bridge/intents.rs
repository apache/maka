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
    time::Duration,
};

use maka_mobile_core::bridge::{Bridge, IntentHostInfo, IntentMutationError};
use maka_remote_client::RemoteCallHandle;
use serde_json::{Value, json};
use tokio::{task::JoinSet, time::Instant};

use crate::intents::{
    ASK_CONNECT_TIMEOUT, ASK_PREFLIGHT_RPC_TIMEOUT, AskBakaOutcome, AskBakaRequest, BotOutboxReply,
    CallbackHandle, DEFAULT_FAST_PATH_TIMEOUT, DefaultHostSelection, FastSlowDecision,
    HostCandidate, MakaIntentCallback, POLL_RPC_TIMEOUT, PollStep, ReplyPollTracker,
    SESSION_CONNECT_TIMEOUT, SESSION_HOST_RPC_TIMEOUT, SESSION_LIST_TOTAL_TIMEOUT, SendOutcome,
    SessionEntityDto, SessionEntityId, SessionListResponse, WaitReplyOutcome,
    extract_assistant_reply_from_history, extract_bot_reply_from_outbox, filter_and_rank_sessions,
    find_user_message_binding, parse_observation, parse_send_result, race_fast_path,
    sanitize_send_rejection, select_default_host,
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
    let connect_deadline = deadline.min(Instant::now() + SESSION_CONNECT_TIMEOUT);
    bridge.ensure_intent_connected(None, connect_deadline).await;

    let snapshot = bridge.intent_hosts_snapshot().await;
    let query_owned = query
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_owned);
    let mut set = JoinSet::new();

    for host in snapshot
        .hosts
        .into_iter()
        .filter(|h| h.connected && h.has_agent)
    {
        let Ok(root_parsed) = host.root_id.parse() else {
            continue;
        };
        let Ok(calls) = bridge.remote_calls_for_root(&root_parsed) else {
            continue;
        };
        let q = query_owned.clone();
        set.spawn(async move { fetch_host_sessions(host, calls, q.as_deref(), deadline).await });
    }

    let mut collected = Vec::new();
    let collect_all = async {
        while let Some(res) = set.join_next().await {
            if let Ok(mut host_sessions) = res {
                collected.append(&mut host_sessions);
            }
        }
    };
    let _ = tokio::time::timeout_at(deadline, collect_all).await;

    SessionListResponse {
        sessions: filter_and_rank_sessions(collected, query),
    }
}

async fn fetch_host_sessions(
    host: IntentHostInfo,
    calls: RemoteCallHandle,
    query: Option<&str>,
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
    .and_then(|outbox| outbox["activeSessionId"].as_str().map(str::to_owned));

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

    let fetch_page = |title_query: &str| {
        let input = json!({
            "kind": "agent",
            "filter": "all",
            "includeArchived": false,
            "rootsOnly": true,
            "scope": { "kind": "all" },
            "titleQuery": title_query,
            "position": { "kind": "start" }
        });
        bounded_rpc(
            deadline,
            SESSION_HOST_RPC_TIMEOUT,
            calls.query("agent", "list", input),
        )
    };

    let mut rows = Vec::new();
    if let Some(q) = query {
        if let Ok(page) = fetch_page(q).await
            && let Some(list) = page["sessions"].as_array()
        {
            rows.extend(list.iter().cloned());
        }
        // agent.list titleQuery is case-sensitive and matches titles only; fall back
        // to an unfiltered head page when nothing matched or when searching by host name.
        let host_matches = host.host_name.to_lowercase().contains(&q.to_lowercase());
        if (rows.is_empty() || host_matches)
            && let Ok(page) = fetch_page("").await
            && let Some(list) = page["sessions"].as_array()
        {
            for item in list {
                let id = item["id"].as_str();
                if !rows.iter().any(|existing| existing["id"].as_str() == id) {
                    rows.push(item.clone());
                }
            }
        }
    } else if let Ok(page) = fetch_page("").await
        && let Some(list) = page["sessions"].as_array()
    {
        rows.extend(list.iter().cloned());
    }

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

    sessions
}

async fn resolve_intent_sessions(bridge: &Arc<Bridge>, ids: &[String]) -> SessionListResponse {
    let deadline = Instant::now() + SESSION_LIST_TOTAL_TIMEOUT;
    let connect_deadline = deadline.min(Instant::now() + SESSION_CONNECT_TIMEOUT);

    let parsed_ids: Vec<(String, SessionEntityId)> = ids
        .iter()
        .filter_map(|raw| SessionEntityId::parse(raw).map(|parsed| (raw.clone(), parsed)))
        .collect();
    if parsed_ids.is_empty() {
        return SessionListResponse {
            sessions: Vec::new(),
        };
    }

    let mut connect_roots = JoinSet::new();
    let mut seen_roots = HashMap::<String, ()>::new();
    for (_, parsed) in &parsed_ids {
        if seen_roots.insert(parsed.root_id().to_owned(), ()).is_some() {
            continue;
        }
        let bridge = bridge.clone();
        let root = parsed.root_id().to_owned();
        connect_roots.spawn(async move {
            bridge
                .ensure_intent_connected(Some(&root), connect_deadline)
                .await;
        });
    }
    let _ = tokio::time::timeout_at(connect_deadline, async {
        while connect_roots.join_next().await.is_some() {}
    })
    .await;

    let snapshot = bridge.intent_hosts_snapshot().await;
    let hosts_by_root: HashMap<String, IntentHostInfo> = snapshot
        .hosts
        .into_iter()
        .filter(|h| h.connected && h.has_agent)
        .map(|h| (h.root_id.clone(), h))
        .collect();

    let mut set = JoinSet::new();
    let mut seen = HashMap::<String, ()>::new();

    for (raw_id, parsed) in parsed_ids {
        if seen.insert(raw_id, ()).is_some() {
            continue;
        }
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
    let _ = tokio::time::timeout_at(deadline, collect_all).await;

    let sessions = ids
        .iter()
        .filter_map(|id| resolved.get(id).cloned())
        .collect();
    SessionListResponse { sessions }
}

async fn resolve_single_session(
    encoded_id: String,
    session_id: String,
    host: IntentHostInfo,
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
    generation: u64,
    session_id: String,
    label: String,
    is_bot: bool,
    calls: RemoteCallHandle,
    baseline_outbox_through: Option<u64>,
}

async fn resolve_ask_target(
    bridge: &Arc<Bridge>,
    explicit_entity_id: Option<&str>,
    deadline: Instant,
) -> Result<AskTarget, (&'static str, String)> {
    let parsed_explicit = match explicit_entity_id {
        Some(raw_id) => Some(SessionEntityId::parse(raw_id).ok_or((
            "execution_failed",
            "The selected chat is no longer available.".to_owned(),
        ))?),
        None => None,
    };

    let connect_deadline = deadline.min(Instant::now() + ASK_CONNECT_TIMEOUT);
    bridge
        .ensure_intent_connected(
            parsed_explicit.as_ref().map(SessionEntityId::root_id),
            connect_deadline,
        )
        .await;

    let snapshot = bridge.intent_hosts_snapshot().await;

    let (root_id, generation, session_id, explicit) = if let Some(parsed) = parsed_explicit {
        let host = snapshot
            .hosts
            .iter()
            .find(|h| h.root_id == parsed.root_id() && h.connected && h.has_agent);
        let Some(generation) = host.and_then(|h| h.generation) else {
            return Err((
                "host_offline",
                "The computer for this chat is currently offline.".to_owned(),
            ));
        };
        (
            parsed.root_id().to_owned(),
            generation,
            Some(parsed.session_id().to_owned()),
            true,
        )
    } else {
        let candidates: Vec<HostCandidate> = snapshot
            .hosts
            .iter()
            .map(|h| HostCandidate {
                root_id: h.root_id.clone(),
                host_name: h.host_name.clone(),
                connected: h.connected,
                has_agent: h.has_agent,
                generation: h.generation,
                paused: h.paused,
            })
            .collect();
        match select_default_host(snapshot.has_configured_hosts, &candidates) {
            DefaultHostSelection::NotPaired => {
                return Err((
                    "not_paired",
                    "No paired computer is available. Open Maka to pair a computer first."
                        .to_owned(),
                ));
            }
            DefaultHostSelection::Offline => {
                return Err((
                    "host_offline",
                    "No paired computer is currently connected.".to_owned(),
                ));
            }
            DefaultHostSelection::Ambiguous(names) => {
                return Err((
                    "ambiguous_host",
                    format!(
                        "Multiple Maka computers are available ({}). Choose a Session to pick which computer to ask.",
                        names.join(", ")
                    ),
                ));
            }
            DefaultHostSelection::Selected {
                root_id,
                generation,
            } => (root_id, generation, None, false),
        }
    };

    let root_parsed = root_id.parse().map_err(|_| {
        (
            "host_offline",
            "Your paired Maka computer could not be reached.".to_owned(),
        )
    })?;
    let calls = bridge.remote_calls_for_root(&root_parsed).map_err(|err| {
        log::warn!("iOS AppIntent remote_calls_for_root failed: {err}");
        (
            "host_offline",
            "Your paired Maka computer is currently offline.".to_owned(),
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
                "Your paired Maka computer took too long to respond. Please try again.".to_owned(),
            )
        })?;
        let is_bot = outbox["isBot"].as_bool().unwrap_or(false);
        let through = is_bot.then(|| outbox["through"].as_u64().unwrap_or(0));
        (explicit_session, is_bot, through)
    } else {
        // Read activeSessionId only so archived/replaced Bots trigger openBot instead.
        let outbox = bounded_rpc(
            deadline,
            ASK_PREFLIGHT_RPC_TIMEOUT,
            calls.query("agent", "botOutbox", json!({ "limit": 0 })),
        )
        .await
        .ok();
        if let Some(ref outbox) = outbox
            && let Some(active_id) = outbox["activeSessionId"].as_str()
        {
            (
                active_id.to_owned(),
                true,
                Some(outbox["through"].as_u64().unwrap_or(0)),
            )
        } else {
            let opened = bridge
                .intent_mutate(
                    &root_id,
                    generation,
                    "agent",
                    "openBot",
                    json!({}),
                    deadline.min(Instant::now() + ASK_PREFLIGHT_RPC_TIMEOUT),
                )
                .await
                .map_err(|err| {
                    log::warn!("iOS AppIntent openBot failed: {err:?}");
                    match err {
                        IntentMutationError::Unconfirmed(_) => (
                            "host_offline",
                            "Your paired Maka computer took too long to respond. Please try again."
                                .to_owned(),
                        ),
                        IntentMutationError::NotSubmitted(_) | IntentMutationError::Rejected(_) => {
                            (
                                "execution_failed",
                                "Could not open Baka on your computer. Open Maka and try again."
                                    .to_owned(),
                            )
                        }
                    }
                })?;
            if opened["kind"].as_str() != Some("opened") {
                log::warn!("iOS AppIntent openBot rejected: {opened}");
                return Err((
                    "execution_failed",
                    "Could not open Baka on your computer. Open Maka and try again.".to_owned(),
                ));
            }
            let opened_id = opened["sessionId"].as_str().ok_or((
                "execution_failed",
                "Could not open Baka on your computer. Open Maka and try again.".to_owned(),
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
                    "Your paired Maka computer took too long to respond. Please try again."
                        .to_owned(),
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
            "Your paired Maka computer took too long to respond. Please try again.".to_owned(),
        )
    })?;
    let baseline_obs = parse_observation(&obs_raw);
    let label = if is_bot {
        "Baka".to_owned()
    } else if explicit {
        baseline_obs
            .session_title
            .unwrap_or_else(|| "Your chat".to_owned())
    } else {
        "Baka".to_owned()
    };

    Ok(AskTarget {
        root_id,
        generation,
        session_id,
        label,
        is_bot,
        calls,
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
    let send_raw = match bridge
        .intent_mutate(
            &target.root_id,
            target.generation,
            "agent",
            "send",
            send_payload,
            deadline.min(Instant::now() + ASK_PREFLIGHT_RPC_TIMEOUT),
        )
        .await
    {
        Ok(result) => result,
        Err(IntentMutationError::Unconfirmed(err)) => {
            log::warn!("iOS AppIntent agent.send confirmation timed out or unconfirmed: {err}");
            return AskBakaOutcome::unconfirmed(target.root_id, target.session_id);
        }
        Err(IntentMutationError::NotSubmitted(err)) => {
            log::warn!("iOS AppIntent agent.send not submitted: {err}");
            return AskBakaOutcome::error(
                "host_offline",
                "Could not send your question. Open Maka to check your connection.",
            );
        }
        Err(IntentMutationError::Rejected(err)) => {
            log::warn!("iOS AppIntent agent.send rejected by Host: {err}");
            return AskBakaOutcome::error(
                "execution_failed",
                "Baka could not accept the request. Open Maka to check the session.",
            );
        }
    };

    let (expected_run_id, expected_message_id) = match parse_send_result(&send_raw) {
        SendOutcome::Started { run_id, message_id } => (run_id, message_id),
        SendOutcome::Queued { message_id } => (None, message_id),
        SendOutcome::Rejected { reason } => {
            log::warn!("iOS AppIntent agent.send rejected: {reason}");
            return AskBakaOutcome::error("execution_failed", sanitize_send_rejection(&reason));
        }
        SendOutcome::Other => {
            return AskBakaOutcome::deferred(target.root_id, target.session_id, &target.label);
        }
    };

    if expected_run_id.is_none() && expected_message_id.is_none() {
        return AskBakaOutcome::deferred(target.root_id, target.session_id, &target.label);
    }

    let remaining = deadline.saturating_duration_since(Instant::now());
    let decision = race_fast_path(
        target.root_id.clone(),
        target.session_id.clone(),
        remaining,
        wait_for_reply(&target, expected_run_id, expected_message_id, deadline),
    )
    .await;

    match decision {
        FastSlowDecision::Completed {
            root_id,
            session_id,
            reply,
        } => AskBakaOutcome::completed(root_id, session_id, &reply),
        FastSlowDecision::Deferred {
            root_id,
            session_id,
            waiting_for_user,
        } => {
            if waiting_for_user {
                AskBakaOutcome::waiting_for_user(root_id, session_id, &target.label)
            } else {
                AskBakaOutcome::deferred(root_id, session_id, &target.label)
            }
        }
        FastSlowDecision::Failed { code, message } => AskBakaOutcome::error(code, message),
    }
}

async fn lookup_message_binding(
    target: &AskTarget,
    message_id: &str,
    through: Option<u64>,
    deadline: Instant,
) -> Option<crate::intents::UserMessageBinding> {
    let page = bounded_rpc(
        deadline,
        POLL_RPC_TIMEOUT,
        target.calls.query(
            "agent",
            "history",
            json!({
                "sessionId": target.session_id,
                "through": through,
                "position": { "kind": "message", "messageId": message_id },
                "includeThinking": false,
                "view": "chat",
            }),
        ),
    )
    .await
    .ok()?;
    find_user_message_binding(&page, message_id)
}

async fn wait_for_reply(
    target: &AskTarget,
    expected_run_id: Option<String>,
    expected_message_id: Option<String>,
    deadline: Instant,
) -> WaitReplyOutcome {
    let mut tracker = ReplyPollTracker::new(expected_run_id, expected_message_id);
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
                // fast-path budget expires and defers cleanly.
                continue;
            }
        };

        let obs = parse_observation(&obs_raw);
        if tracker.needs_message_binding()
            && let Some(message_id) = tracker.expected_message_id().map(str::to_owned)
            && let Some(binding) =
                lookup_message_binding(target, &message_id, obs.through, deadline).await
        {
            tracker.bind_message(binding);
        }

        let (mut target_turn_id, target_run_id, through) = match tracker.observe(&obs) {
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
            if target_turn_id.is_none()
                && let Some(message_id) = tracker.expected_message_id().map(str::to_owned)
                && let Some(binding) =
                    lookup_message_binding(target, &message_id, through, deadline).await
            {
                target_turn_id = binding.turn_id.clone();
                tracker.bind_message(binding);
            }
            let Some(ref turn_id) = target_turn_id else {
                // Never read botOutbox without an exact turnId binding.
                continue;
            };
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

            match extract_bot_reply_from_outbox(&outbox, baseline_seq, turn_id) {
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
