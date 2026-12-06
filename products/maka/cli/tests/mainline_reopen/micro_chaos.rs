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

//! Protected Layer-2 seeded micro-chaos suite against the real `maka` Host binary.
//!
//! Distills high-signal chaos patterns (wire poisoning, 429/503 retries, bad tool arguments,
//! and SIGKILL reopen recovery) into a fast deterministic post-merge gate audited end-to-end
//! by `RuntimeAuditor` + `DiagnosticBundle`.

use super::chaos_soak::{
    audit_sqlite_quick_checks, chaos_seed, sample_rss_kib, save_credential, seed_connections,
    seed_workspace_files, wait_run_terminal,
};
use super::*;
use maka_mock_ai::{
    ControlPlaneConfig, FinishReason, HttpErrorSpec, MockAiBuilder, ModelEntry, NormalizedRequest,
    Protocol, RecorderMode, RuntimeAuditConfig, RuntimeAuditor, ToolCallSpec, TurnContext,
    TurnEvent, TurnPlan, Usage, ViolationKind, WatchdogConfig, WirePoisonConfig,
    assert_audit_clean,
};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

#[tokio::test]
async fn seeded_mixed_protocol_wire_poison_and_retry_audited() {
    let seed = chaos_seed();
    let sandbox = Sandbox::new().await.unwrap();
    seed_workspace_files(&sandbox.workspace).await;

    // Permute which protocol lane receives 429, 503, and malformed tool args from seed.
    const SLOT_PERMS: [[usize; 3]; 6] = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let [slot_429, slot_503, slot_bad_tool] = SLOT_PERMS[(seed as usize) % SLOT_PERMS.len()];
    let suffix_429 = format!("_{slot_429}");
    let suffix_503 = format!("_{slot_503}");
    let suffix_bad = format!("_{slot_bad_tool}");

    let injected_429 = Arc::new(AtomicU64::new(0));
    let injected_503 = Arc::new(AtomicU64::new(0));
    let injected_bad_tool = Arc::new(AtomicU64::new(0));
    let steps: Arc<Mutex<HashMap<String, u64>>> = Arc::new(Mutex::new(HashMap::new()));

    let server = {
        let c429 = injected_429.clone();
        let c503 = injected_503.clone();
        let cbad = injected_bad_tool.clone();
        let steps_map = steps.clone();
        MockAiBuilder::new()
            .recorder(RecorderMode::MetricsOnly)
            .control(ControlPlaneConfig {
                enable_admin_api: true,
                models: vec![
                    ModelEntry::simple("gpt-4.1"),
                    ModelEntry::simple("claude-sonnet-4-5"),
                    ModelEntry::simple("gpt-4.1-mini"),
                ],
                ..Default::default()
            })
            .watchdog(WatchdogConfig {
                enabled: true,
                max_session_prompt_bytes: Some(2 * 1024 * 1024),
                ..Default::default()
            })
            .handler_fn(move |req: &NormalizedRequest, _ctx: &TurnContext| {
                let all = req.all_text();
                let logical_key = all
                    .split_whitespace()
                    .find(|w| w.starts_with("MICRO_CHAOS_"))
                    .unwrap_or(&req.session_key)
                    .to_string();

                let poison = WirePoisonConfig {
                    split_utf8_boundaries: req.protocol != Protocol::OpenaiResponsesWs,
                    crlf_line_endings: req.protocol != Protocol::OpenaiResponsesWs,
                    inject_sse_comments: req.protocol != Protocol::OpenaiResponsesWs,
                };

                if req.tools.is_empty() {
                    return TurnPlan::text("Concise micro-chaos summary.")
                        .with_usage(Usage::new(req.estimated_input_tokens.max(32), 16))
                        .with_wire_poison(poison);
                }

                let step = {
                    let mut guard = steps_map.lock().unwrap();
                    let entry = guard.entry(logical_key.clone()).or_insert(0);
                    *entry += 1;
                    *entry
                };

                let usage = Usage::new(req.estimated_input_tokens.max(64), 32);

                // Deterministic fault injection permuted across protocols by seed.
                if step == 1 && logical_key.ends_with(&suffix_429) && c429.fetch_add(1, Ordering::Relaxed) == 0 {
                    return TurnPlan::http_error(
                        HttpErrorSpec::rate_limit(None, "micro-chaos synthetic 429")
                            .with_retry_after_ms(30),
                    );
                }
                if step == 1 && logical_key.ends_with(&suffix_503) && c503.fetch_add(1, Ordering::Relaxed) == 0 {
                    return TurnPlan::http_error(HttpErrorSpec::new(
                        503,
                        "overloaded_error",
                        "micro-chaos synthetic 503",
                    ));
                }

                // After any initial retry, exercise a malformed tool call once, then a valid Read, then Stop.
                let logical_step =
                    if logical_key.ends_with(&suffix_429) || logical_key.ends_with(&suffix_503) {
                        step.saturating_sub(1)
                    } else {
                        step
                    };

                match logical_step {
                    1 => {
                        let fidx = ((seed ^ req.sequence) as usize) % 5;
                        let call = ToolCallSpec::new(
                            format!("mc_call_{}_{}", req.sequence, logical_key),
                            "Read",
                            json!({ "path": format!("fixture_{fidx}.txt"), "offset": 0, "limit": 8 }),
                        )
                        .with_chunk_chars(9);
                        TurnPlan::new()
                            .push(TurnEvent::ToolCall(call))
                            .with_usage(usage)
                            .with_wire_poison(poison)
                            .finish(FinishReason::ToolCalls)
                    }
                    2 if logical_key.ends_with(&suffix_bad) && cbad.fetch_add(1, Ordering::Relaxed) == 0 => {
                        let bad = ToolCallSpec::new(
                            format!("mc_bad_{}_{}", req.sequence, logical_key),
                            "Read",
                            json!({ "offset": "invalid_integer" }),
                        );
                        TurnPlan::new()
                            .push(TurnEvent::ToolCall(bad))
                            .with_usage(usage)
                            .with_wire_poison(poison)
                            .finish(FinishReason::ToolCalls)
                    }
                    _ => TurnPlan::new()
                        .push_text_chunked(
                            format!("微混沌通过 {logical_key} 🚀 seed={seed:#x} proto={:?}", req.protocol),
                            7,
                        )
                        .with_usage(usage)
                        .with_wire_poison(poison)
                        .finish(FinishReason::Stop),
                }
            })
            .start()
            .await
            .unwrap()
    };

    let (conn_ws, conn_ant, conn_chat) = seed_connections(&sandbox.root, &server.base_url()).await;
    let mut host = Host::spawn(&sandbox).unwrap();
    let host_pid = host.pid().expect("host pid");
    let (mut client, socket_path) = host.ready().await.unwrap();

    save_credential(&client, &conn_ws).await;
    save_credential(&client, &conn_ant).await;
    save_credential(&client, &conn_chat).await;

    let session_configs = [
        (0usize, conn_ws.as_str(), "gpt-4.1", "responses"),
        (1usize, conn_ant.as_str(), "claude-sonnet-4-5", "anthropic"),
        (2usize, conn_chat.as_str(), "gpt-4.1-mini", "chat"),
    ];

    let mut sessions = Vec::new();
    for (idx, conn, model, label) in session_configs {
        let created = call(
            &client,
            "agent",
            "create",
            json!({
                "title": format!("MicroChaos-{label}-{idx}"),
                "automaticTitle": false,
                "labels": [],
                "tools": ["Read"],
                "workspace": { "kind": "directory", "path": sandbox.workspace },
                "backend": { "kind": "model", "connectionId": conn, "modelId": model, "thinkingLevel": null }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(created["kind"], "created", "{created}");
        sessions.push((idx, created["session"]["id"].as_str().unwrap().to_string()));
    }

    let mut tasks = JoinSet::new();
    for (idx, sid) in sessions {
        let sock = socket_path.clone();
        tasks.spawn(async move {
            let cli = Client::connect(&sock, None).await.unwrap();
            let sent = call(
                &cli,
                "agent",
                "send",
                json!({
                    "sessionId": sid,
                    "message": format!("MICRO_CHAOS_{idx} verify seeded fault recovery."),
                    "delivery": "queue"
                }),
                Attachments::new(),
            )
            .await;
            assert!(
                matches!(sent["kind"].as_str(), Some("started" | "queued")),
                "send failed for {sid}: {sent}"
            );
            let msg_id = sent["messageId"].as_str().unwrap().to_string();
            let terminal = wait_run_terminal(&cli, &sid, &msg_id, Duration::from_secs(60)).await;
            let state = terminal["execution"]["state"]["kind"]
                .as_str()
                .unwrap_or("unknown")
                .to_string();
            (idx, state, terminal)
        });
    }

    let mut results = Vec::new();
    while let Some(res) = tasks.join_next().await {
        results.push(res.unwrap());
    }

    let peak_rss = sample_rss_kib(host_pid).unwrap_or(0);
    let shutdown_t0 = Instant::now();
    host.quit(&mut client).await.unwrap();
    let shutdown_elapsed = shutdown_t0.elapsed();

    let watchdog_snapshot = server.watchdog_snapshot();
    server.shutdown().await;

    let mut auditor = RuntimeAuditor::new(RuntimeAuditConfig {
        require_zero_watchdog_violations: true,
        max_rss_kib: Some(2 * 1024 * 1024),
        max_shutdown_ms: Some(15_000),
        require_valid_sqlite_headers: true,
        require_clean_wal_checkpoint: false,
        ..Default::default()
    });
    auditor
        .audit_watchdog(watchdog_snapshot)
        .audit_rss_kib(peak_rss)
        .audit_shutdown_latency(shutdown_elapsed)
        .audit_no_lingering_pids(&[host_pid])
        .audit_state_root_dir(&sandbox.root);
    audit_sqlite_quick_checks(&sandbox.root, &mut auditor);

    for (idx, state, terminal) in &results {
        auditor.record_check(
            format!("session_{idx}_completed"),
            state == "completed",
            format!("session {idx} ended in state '{state}'"),
            terminal.clone(),
        );
    }
    auditor.record_check(
        "faults_exercised",
        injected_429.load(Ordering::Relaxed) >= 1
            && injected_503.load(Ordering::Relaxed) >= 1
            && injected_bad_tool.load(Ordering::Relaxed) >= 1,
        format!(
            "injected 429={}, 503={}, bad_tool={}",
            injected_429.load(Ordering::Relaxed),
            injected_503.load(Ordering::Relaxed),
            injected_bad_tool.load(Ordering::Relaxed),
        ),
        json!({
            "429": injected_429.load(Ordering::Relaxed),
            "503": injected_503.load(Ordering::Relaxed),
            "badTool": injected_bad_tool.load(Ordering::Relaxed),
        }),
    );

    assert_audit_clean("micro_chaos_mixed_protocol", Some(seed), auditor.finish());
}

#[tokio::test]
async fn seeded_sigkill_reopen_recovery_audited() {
    let seed = chaos_seed();
    let sandbox = Sandbox::new().await.unwrap();
    seed_workspace_files(&sandbox.workspace).await;

    let in_flight_notify = Arc::new(tokio::sync::Notify::new());
    let stalled_once = Arc::new(AtomicBool::new(false));
    let server = {
        let notify = in_flight_notify.clone();
        let stalled = stalled_once.clone();
        MockAiBuilder::new()
            .recorder(RecorderMode::MetricsOnly)
            .control(ControlPlaneConfig {
                enable_admin_api: true,
                models: vec![ModelEntry::simple("gpt-4.1-mini")],
                ..Default::default()
            })
            .watchdog(WatchdogConfig::default())
            .handler_fn(move |req: &NormalizedRequest, ctx: &TurnContext| {
                if req.all_text().contains("MID_FLIGHT_SIGKILL_TURN")
                    && !stalled.swap(true, Ordering::SeqCst)
                {
                    notify.notify_one();
                    return TurnPlan::new()
                        .push(TurnEvent::StreamStart)
                        .push(TurnEvent::Text {
                            text: "partial-stream-before-sigkill ".into(),
                            chunk_chars: 8,
                            citations: Vec::new(),
                        })
                        .push(TurnEvent::Stall);
                }
                TurnPlan::text(format!(
                    "SIGKILL reopen verified turn={} seed={seed:#x}",
                    ctx.session_turn
                ))
                .with_usage(Usage::new(req.estimated_input_tokens.max(32), 16))
            })
            .start()
            .await
            .unwrap()
    };

    let (_conn_ws, _conn_ant, conn_chat) =
        seed_connections(&sandbox.root, &server.base_url()).await;

    let mut host1 = Host::spawn(&sandbox).unwrap();
    let pid1 = host1.pid().expect("host1 pid");
    let (client1, _) = host1.ready().await.unwrap();
    save_credential(&client1, &conn_chat).await;

    let created = call(
        &client1,
        "agent",
        "create",
        json!({
            "title": "MicroChaos-SIGKILL",
            "automaticTitle": false,
            "labels": [],
            "tools": [],
            "workspace": { "kind": "directory", "path": sandbox.workspace },
            "backend": { "kind": "model", "connectionId": conn_chat, "modelId": "gpt-4.1-mini", "thinkingLevel": null }
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(created["kind"], "created", "{created}");
    let sid = created["session"]["id"].as_str().unwrap().to_string();

    let sent1 = call(
        &client1,
        "agent",
        "send",
        json!({ "sessionId": sid, "message": "MID_FLIGHT_SIGKILL_TURN stream then crash", "delivery": "queue" }),
        Attachments::new(),
    )
    .await;
    let msg1 = sent1["messageId"].as_str().unwrap().to_string();

    // Wait until Turn 1 is actively streaming from mock-ai, then SIGKILL Host 1 mid-flight.
    tokio::time::timeout(Duration::from_secs(20), in_flight_notify.notified())
        .await
        .expect("Turn 1 must reach model stream before mid-flight SIGKILL");
    tokio::time::sleep(Duration::from_millis(150)).await;
    host1.sigkill().await.unwrap();
    drop(client1);

    // Cold reopen Host 2 on the same state root: Turn 1 must settle cleanly and Turn 2 must succeed.
    let mut host2 = Host::spawn(&sandbox).unwrap();
    let pid2 = host2.pid().expect("host2 pid");
    let (mut client2, _) = host2.ready().await.unwrap();

    let term1 = wait_run_terminal(&client2, &sid, &msg1, Duration::from_secs(30)).await;

    let sent2 = call(
        &client2,
        "agent",
        "send",
        json!({ "sessionId": sid, "message": "Turn 2 after mid-flight SIGKILL reopen", "delivery": "queue" }),
        Attachments::new(),
    )
    .await;
    let msg2 = sent2["messageId"].as_str().unwrap().to_string();
    let term2 = wait_run_terminal(&client2, &sid, &msg2, Duration::from_secs(30)).await;

    let shutdown_t0 = Instant::now();
    host2.quit(&mut client2).await.unwrap();
    let shutdown_elapsed = shutdown_t0.elapsed();

    let watchdog_snapshot = server.watchdog_snapshot();
    server.shutdown().await;

    let mut auditor = RuntimeAuditor::new(RuntimeAuditConfig {
        require_zero_watchdog_violations: true,
        allowed_watchdog_kinds: vec![ViolationKind::AbandonedStream],
        max_shutdown_ms: Some(15_000),
        require_valid_sqlite_headers: true,
        ..Default::default()
    });
    auditor
        .audit_watchdog(watchdog_snapshot)
        .audit_shutdown_latency(shutdown_elapsed)
        .audit_no_lingering_pids(&[pid1, pid2])
        .audit_state_root_dir(&sandbox.root);
    audit_sqlite_quick_checks(&sandbox.root, &mut auditor);
    let turn1_state = term1["execution"]["state"]["kind"].as_str();
    let turn1_settled_cleanly = matches!(
        turn1_state,
        Some("completed" | "failed" | "aborted" | "cancelled")
    );
    auditor.record_check(
        "mid_flight_sigkill_occurred",
        stalled_once.load(Ordering::SeqCst) && turn1_settled_cleanly,
        format!(
            "turn1 stalled mid-flight={} settled_state={turn1_state:?}",
            stalled_once.load(Ordering::SeqCst),
        ),
        term1,
    );
    auditor.record_check(
        "post_sigkill_turn_completed",
        term2["execution"]["state"]["kind"] == "completed",
        format!("turn2 ended with {:?}", term2["execution"]["state"]["kind"]),
        term2,
    );

    assert_audit_clean("micro_chaos_sigkill_reopen", Some(seed), auditor.finish());
}
