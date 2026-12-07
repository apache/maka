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

//! Unified real-Host chaos/soak harness and shared blackbox fixtures.
//!
//! Replaces four copy-pasted stress files (10k+ LOC) with a single parameterized,
//! `RuntimeAuditor`-backed soak entrypoint controlled via environment variables:
//! - `MAKA_CHAOS_SEED` (u64 decimal or `0x...` hex, default `0x5EED_CAFE_2026`)
//! - `MAKA_SOAK_SESSIONS` (usize, default `12`)
//! - `MAKA_SOAK_ROUNDS` (usize, default `2`)
//! - `MAKA_SOAK_MAX_RSS_KIB` (u64, default `1_500_000`)

use super::*;
use maka_mock_ai::{
    ControlPlaneConfig, FinishReason, HttpErrorSpec, LatencyProfile, MockAiBuilder, ModelEntry,
    NormalizedRequest, Protocol, RateLimitConfig, RateLimitScope, RecorderMode, RuntimeAuditConfig,
    RuntimeAuditor, ToolCallSpec, TurnContext, TurnEvent, TurnPlan, Usage, ViolationKind,
    WatchdogConfig, WirePoisonConfig, assert_audit_clean,
};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

pub(super) fn chaos_seed() -> u64 {
    let Ok(raw) = std::env::var("MAKA_CHAOS_SEED") else {
        return 0x5EED_CAFE_2026;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return 0x5EED_CAFE_2026;
    }
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16)
            .unwrap_or_else(|err| panic!("invalid hex MAKA_CHAOS_SEED={raw:?}: {err}"))
    } else {
        trimmed
            .parse::<u64>()
            .unwrap_or_else(|err| panic!("invalid decimal MAKA_CHAOS_SEED={raw:?}: {err}"))
    }
}

pub(super) fn sample_rss_kib(pid: u32) -> Option<u64> {
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

pub(super) async fn seed_workspace_files(workspace: &Path) {
    for i in 0..5 {
        let mut content = format!("# Synthetic workspace fixture {i}\n");
        for line in 0..40 {
            content.push_str(&format!(
                "line_{line:02}: maka real-host fixture payload 中文测试🚀 block={i}\n"
            ));
        }
        tokio::fs::write(workspace.join(format!("fixture_{i}.txt")), content)
            .await
            .unwrap();
    }
}

pub(super) async fn seed_connections(root: &Path, base_url: &str) -> (String, String, String) {
    let root_owned = root.to_path_buf();
    let owner = tokio::task::spawn_blocking(move || {
        maka_event_log::root::RootOwner::create(
            &root_owned,
            &maka_event_log::root::RootNamespaces::for_current_account().unwrap(),
        )
        .unwrap()
    })
    .await
    .unwrap();
    let store = maka_config::ConfigurationStore::for_root(Arc::new(owner))
        .await
        .unwrap();

    let mut rev = 0u64;
    let create_conn = |slug: &str, provider: &str, model: &str, overrides: Value, r: u64| {
        json!({
            "expectedCatalogRevision": r,
            "connection": {
                "slug": slug,
                "name": format!("Stress {slug}"),
                "provider": {
                    "packageId": "maka.providers",
                    "entryId": "maka.providers",
                    "scope": "profile",
                    "name": provider
                },
                "configuration": { "baseUrl": base_url },
                "enabled": true,
                "enabledModelIds": [model],
                "modelOverrides": { (model): overrides }
            }
        })
    };

    let mut ids = Vec::new();
    let specs = [
        (
            "stress-responses",
            "openai",
            "gpt-4.1",
            json!({ "codeMode": false, "apiProtocol": "openai-responses", "contextWindow": 128_000, "inputLimit": 128_000 }),
        ),
        (
            "stress-anthropic",
            "anthropic",
            "claude-sonnet-4-5",
            json!({ "codeMode": false, "apiProtocol": "anthropic-messages", "contextWindow": 128_000, "inputLimit": 128_000 }),
        ),
        (
            "stress-chat",
            "openai-compatible",
            "gpt-4.1-mini",
            json!({ "codeMode": false, "apiProtocol": "openai-chat-completions", "contextWindow": 24_000, "inputLimit": 24_000 }),
        ),
    ];

    for (slug, provider, model, overrides) in specs {
        let created = store
            .create_connection(
                serde_json::from_value(create_conn(slug, provider, model, overrides, rev)).unwrap(),
            )
            .await
            .unwrap();
        let maka_agent_facts::configuration::CatalogMutationResult::Committed {
            connection: Some(conn),
            catalog_revision,
            ..
        } = created
        else {
            panic!("failed to create connection {slug}: {created:?}");
        };
        rev = catalog_revision;
        ids.push(conn.connection_id);
    }

    store.shutdown().await.unwrap();
    (ids[0].clone(), ids[1].clone(), ids[2].clone())
}

pub(super) async fn seed_codemode_connection(
    root: &Path,
    base_url: &str,
    language: &str,
) -> String {
    let root_owned = root.to_path_buf();
    let owner = tokio::task::spawn_blocking(move || {
        maka_event_log::root::RootOwner::create(
            &root_owned,
            &maka_event_log::root::RootNamespaces::for_current_account().unwrap(),
        )
        .unwrap()
    })
    .await
    .unwrap();
    let store = maka_config::ConfigurationStore::for_root(Arc::new(owner))
        .await
        .unwrap();
    let created = store
        .create_connection(
            serde_json::from_value(json!({
                "expectedCatalogRevision": 0,
                "connection": {
                    "slug": "stress-codemode",
                    "name": "Stress Code Mode",
                    "provider": {
                        "packageId": "maka.providers",
                        "entryId": "maka.providers",
                        "scope": "profile",
                        "name": "openai-compatible"
                    },
                    "configuration": { "baseUrl": base_url },
                    "enabled": true,
                    "enabledModelIds": ["gpt-4.1"],
                    "modelOverrides": {
                        "gpt-4.1": {
                            "codeMode": true,
                            "codeModeLanguage": language,
                            "apiProtocol": "openai-chat-completions",
                            "contextWindow": 128_000,
                            "inputLimit": 128_000
                        }
                    }
                }
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    store.shutdown().await.unwrap();
    let maka_agent_facts::configuration::CatalogMutationResult::Committed {
        connection: Some(conn),
        ..
    } = created
    else {
        panic!("failed to create codemode connection: {created:?}");
    };
    conn.connection_id
}

pub(super) async fn save_credential(client: &Client, connection_id: &str) {
    let detail = call(
        client,
        "settings",
        "connection",
        json!({ "connectionId": connection_id }),
        Attachments::new(),
    )
    .await;
    let secret: Arc<dyn ReadResource> = Arc::new(FixtureKey);
    let saved = call(
        client,
        "settings",
        "saveCredential",
        json!({ "expected": detail["target"], "expectedCredential": null }),
        Attachments::from([("secret".into(), secret)]),
    )
    .await;
    assert_eq!(saved["kind"], "saved", "{saved}");
}

pub(super) async fn wait_run_terminal(
    client: &Client,
    session: &str,
    message_id: &str,
    timeout: Duration,
) -> Value {
    tokio::time::timeout(timeout, async {
        loop {
            let w = call(
                client,
                "agent",
                "work",
                json!({ "sessionId": session, "target": { "kind": "message", "messageId": message_id } }),
                Attachments::new(),
            )
            .await;
            if w["kind"] == "delivered" {
                let state = w["execution"]["state"]["kind"].as_str().unwrap_or("");
                if !matches!(state, "admitted" | "running" | "waiting") {
                    return w;
                }
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for session={session} msg={message_id}"))
}

pub(super) fn audit_sqlite_quick_checks(root: &Path, auditor: &mut RuntimeAuditor) {
    let mut stack = vec![root.to_path_buf()];
    let mut checked = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if !path
                .extension()
                .is_some_and(|ext| ext == "sqlite" || ext == "db" || ext == "sqlite3")
            {
                continue;
            }
            checked += 1;
            let name = format!(
                "sqlite_quick_check:{}",
                path.file_name().unwrap_or_default().to_string_lossy()
            );
            match rusqlite::Connection::open_with_flags(
                &path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            ) {
                Ok(conn) => {
                    let result: Result<String, _> =
                        conn.query_row("PRAGMA quick_check", [], |r| r.get(0));
                    match result {
                        Ok(val) if val.eq_ignore_ascii_case("ok") => {
                            auditor.record_check(
                                name,
                                true,
                                "PRAGMA quick_check returned ok",
                                json!({ "path": path.display().to_string() }),
                            );
                        }
                        Ok(val) => {
                            auditor.record_check(
                                name,
                                false,
                                format!("PRAGMA quick_check failed: {val}"),
                                json!({ "path": path.display().to_string(), "result": val }),
                            );
                        }
                        Err(err) => {
                            auditor.record_check(
                                name,
                                false,
                                format!("PRAGMA quick_check error: {err}"),
                                json!({ "path": path.display().to_string() }),
                            );
                        }
                    }
                }
                Err(err) => {
                    auditor.record_check(
                        name,
                        false,
                        format!("Failed opening SQLite DB read-only: {err}"),
                        json!({ "path": path.display().to_string() }),
                    );
                }
            }
        }
    }
    auditor.record_check(
        "sqlite_files_discovered",
        checked > 0,
        format!("audited {checked} SQLite file(s) under state root"),
        json!({ "checked": checked }),
    );
}

#[tokio::test]
#[ignore = "parameterized nightly real-Host chaos soak; run with -- --ignored --nocapture"]
async fn real_host_parameterized_chaos_soak() {
    let seed = chaos_seed();
    let sessions: usize = std::env::var("MAKA_SOAK_SESSIONS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(12);
    let rounds: usize = std::env::var("MAKA_SOAK_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    let max_rss_kib: u64 = std::env::var("MAKA_SOAK_MAX_RSS_KIB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1_500_000);

    let sandbox = Sandbox::new().await.unwrap();
    seed_workspace_files(&sandbox.workspace).await;

    let steps: Arc<Mutex<HashMap<String, u64>>> = Arc::new(Mutex::new(HashMap::new()));
    let faults = Arc::new(AtomicU64::new(0));

    let server = {
        let steps_map = steps.clone();
        let faults_ctr = faults.clone();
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
            .latency_profile(LatencyProfile {
                base_ttft_ms: 8,
                ttft_jitter_cv: 0.25,
                concurrency_knee: 8,
                ttft_congestion_factor: 1.1,
                tps_congestion_factor: 0.3,
                tokens_per_sec: 1600.0,
                tps_jitter_cv: 0.15,
                micro_stall_prob: 0.01,
                micro_stall_ms_range: (10, 30),
                ..Default::default()
            })
            .rate_limit(RateLimitConfig {
                scope: RateLimitScope::Global,
                max_concurrent: Some(sessions.max(8)),
                ..Default::default()
            })
            .watchdog(WatchdogConfig {
                enabled: true,
                max_session_prompt_bytes: Some(4 * 1024 * 1024),
                ..Default::default()
            })
            .handler_fn(move |req: &NormalizedRequest, _ctx: &TurnContext| {
                let all = req.all_text();
                let key = all
                    .split_whitespace()
                    .find(|w| w.starts_with("SOAK_"))
                    .unwrap_or(&req.session_key)
                    .to_string();
                let poison = WirePoisonConfig {
                    split_utf8_boundaries: req.protocol != Protocol::OpenaiResponsesWs,
                    crlf_line_endings: req.protocol != Protocol::OpenaiResponsesWs,
                    inject_sse_comments: req.protocol != Protocol::OpenaiResponsesWs,
                };
                if req.tools.is_empty() {
                    return TurnPlan::text("soak summary")
                        .with_usage(Usage::new(req.estimated_input_tokens.max(32), 16))
                        .with_wire_poison(poison);
                }
                let step = {
                    let mut guard = steps_map.lock().unwrap();
                    let entry = guard.entry(key.clone()).or_insert(0);
                    *entry += 1;
                    *entry
                };
                let usage = Usage::new(req.estimated_input_tokens.max(64), 32);
                if step == 1 && seed.wrapping_add(req.sequence).is_multiple_of(7) {
                    faults_ctr.fetch_add(1, Ordering::Relaxed);
                    return TurnPlan::http_error(HttpErrorSpec::rate_limit(
                        None,
                        "parameterized soak synthetic 429",
                    ));
                }
                match step % 3 {
                    1 => TurnPlan::new()
                        .push(TurnEvent::ToolCall(ToolCallSpec::new(
                            format!("soak_read_{}_{}", req.sequence, key),
                            "Read",
                            json!({ "path": format!("fixture_{}.txt", req.sequence % 5), "limit": 8 }),
                        )))
                        .with_usage(usage)
                        .with_wire_poison(poison)
                        .finish(FinishReason::ToolCalls),
                    _ => TurnPlan::new()
                        .push_text_chunked(format!("soak ok {key} seed={seed:#x}"), 8)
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
    let pid = host.pid().expect("host pid");
    let (mut client, _) = host.ready().await.unwrap();
    for conn in [&conn_ws, &conn_ant, &conn_chat] {
        save_credential(&client, conn).await;
    }

    let backends = [
        (&conn_ws, "gpt-4.1"),
        (&conn_ant, "claude-sonnet-4-5"),
        (&conn_chat, "gpt-4.1-mini"),
    ];
    let mut session_ids = Vec::with_capacity(sessions);
    for idx in 0..sessions {
        let (conn_id, model_id) = backends[idx % backends.len()];
        let created = call(
            &client,
            "agent",
            "create",
            json!({
                "title": format!("Soak-{idx}"),
                "automaticTitle": false,
                "labels": ["soak"],
                "tools": ["Read"],
                "workspace": { "kind": "directory", "path": sandbox.workspace },
                "backend": { "kind": "model", "connectionId": conn_id, "modelId": model_id, "thinkingLevel": null }
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(created["kind"], "created", "{created}");
        session_ids.push(created["session"]["id"].as_str().unwrap().to_string());
    }

    let mut completed = 0usize;
    let mut peak_rss = sample_rss_kib(pid).unwrap_or(0);
    for round in 0..rounds {
        let futs = session_ids.iter().enumerate().map(|(idx, sid)| {
            let c = &client;
            let sid = sid.clone();
            async move {
                let sent = call(
                    c,
                    "agent",
                    "send",
                    json!({
                        "sessionId": sid,
                        "message": format!("SOAK_{idx}_R{round} verify tool roundtrip"),
                        "delivery": "queue"
                    }),
                    Attachments::new(),
                )
                .await;
                let msg_id = sent["messageId"].as_str().unwrap().to_string();
                let term = wait_run_terminal(c, &sid, &msg_id, Duration::from_secs(90)).await;
                term["execution"]["state"]["kind"] == "completed"
            }
        });
        for ok in futures_util::future::join_all(futs).await {
            if ok {
                completed += 1;
            }
        }
        if let Some(rss) = sample_rss_kib(pid) {
            peak_rss = peak_rss.max(rss);
        }
    }

    let shutdown_t0 = Instant::now();
    host.quit(&mut client).await.unwrap();
    let shutdown_elapsed = shutdown_t0.elapsed();
    let watchdog = server.watchdog_snapshot();
    server.shutdown().await;

    let mut auditor = RuntimeAuditor::new(RuntimeAuditConfig {
        require_zero_watchdog_violations: true,
        allowed_watchdog_kinds: vec![ViolationKind::AbandonedStream],
        max_rss_kib: Some(max_rss_kib),
        max_shutdown_ms: Some(30_000),
        require_valid_sqlite_headers: true,
        ..Default::default()
    });
    auditor
        .audit_watchdog(watchdog)
        .audit_rss_kib(peak_rss)
        .audit_shutdown_latency(shutdown_elapsed)
        .audit_no_lingering_pids(&[pid])
        .audit_state_root_dir(&sandbox.root);
    audit_sqlite_quick_checks(&sandbox.root, &mut auditor);
    let expected = sessions * rounds;
    auditor.record_check(
        "all_soak_turns_completed",
        completed == expected,
        format!("{completed}/{expected} turns completed (faults={})", faults.load(Ordering::Relaxed)),
        json!({ "completed": completed, "expected": expected, "sessions": sessions, "rounds": rounds }),
    );
    assert_audit_clean("parameterized_chaos_soak", Some(seed), auditor.finish());
}

#[tokio::test]
#[ignore = "opt-in Code Mode + mid-flight SIGKILL soak (set MAKA_CHAOS_SEED)"]
async fn real_host_codemode_and_sigkill_soak() {
    let seed = chaos_seed();
    let sandbox = Sandbox::new().await.unwrap();
    seed_workspace_files(&sandbox.workspace).await;

    let in_flight = Arc::new(tokio::sync::Notify::new());
    let killed_once = Arc::new(AtomicBool::new(false));
    let saw_codemode_result = Arc::new(AtomicBool::new(false));

    let server = {
        let notify = in_flight.clone();
        let killed = killed_once.clone();
        let saw_result = saw_codemode_result.clone();
        MockAiBuilder::new()
            .recorder(RecorderMode::MetricsOnly)
            .control(ControlPlaneConfig {
                enable_admin_api: true,
                models: vec![ModelEntry::simple("gpt-4.1")],
                ..Default::default()
            })
            .watchdog(WatchdogConfig::default())
            .handler_fn(move |req: &NormalizedRequest, _ctx: &TurnContext| {
                let usage = Usage::new(req.estimated_input_tokens.max(64), 32);
                if req.all_text().contains("CODEMODE_CRASH_TURN")
                    && !killed.swap(true, Ordering::SeqCst)
                {
                    notify.notify_one();
                    return TurnPlan::new()
                        .push(TurnEvent::StreamStart)
                        .push(TurnEvent::Text {
                            text: "codemode-mid-flight ".into(),
                            chunk_chars: 8,
                            citations: Vec::new(),
                        })
                        .push(TurnEvent::Stall);
                }
                if req
                    .last_tool_result()
                    .is_some_and(|r| r.text.contains("Synthetic workspace"))
                {
                    saw_result.store(true, Ordering::Relaxed);
                    return TurnPlan::text(format!("codemode soak ok seed={seed:#x}"))
                        .with_usage(usage);
                }
                if req.all_text().contains("CODEMODE_RUN_CELL") {
                    return TurnPlan::new()
                        .push(TurnEvent::ToolCall(ToolCallSpec::new(
                            format!("cm_exec_{}", req.sequence),
                            "exec",
                            json!({
                                "code": "const r = await tools.Read({ path: 'fixture_0.txt', limit: 4 }); text(JSON.stringify(r));"
                            }),
                        )))
                        .with_usage(usage)
                        .finish(FinishReason::ToolCalls);
                }
                TurnPlan::text("codemode post-crash recovery ok").with_usage(usage)
            })
            .start()
            .await
            .unwrap()
    };

    let conn_cm = seed_codemode_connection(&sandbox.root, &server.base_url(), "javascript").await;
    let mut host1 = Host::spawn(&sandbox).unwrap();
    let pid1 = host1.pid().expect("host1 pid");
    let (client1, _) = host1.ready().await.unwrap();
    save_credential(&client1, &conn_cm).await;

    let created = call(
        &client1,
        "agent",
        "create",
        json!({
            "title": "CodeMode-Soak",
            "automaticTitle": false,
            "labels": ["soak", "codemode"],
            "tools": ["Read"],
            "workspace": { "kind": "directory", "path": sandbox.workspace },
            "backend": { "kind": "model", "connectionId": conn_cm, "modelId": "gpt-4.1", "thinkingLevel": null }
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
        json!({ "sessionId": sid, "message": "CODEMODE_CRASH_TURN trigger mid-flight kill", "delivery": "queue" }),
        Attachments::new(),
    )
    .await;
    let msg1 = sent1["messageId"].as_str().unwrap().to_string();
    tokio::time::timeout(Duration::from_secs(20), in_flight.notified())
        .await
        .expect("Code Mode soak crash turn must reach model");
    tokio::time::sleep(Duration::from_millis(150)).await;
    host1.sigkill().await.unwrap();
    drop(client1);

    let mut host2 = Host::spawn(&sandbox).unwrap();
    let pid2 = host2.pid().expect("host2 pid");
    let (mut client2, _) = host2.ready().await.unwrap();
    let _term1 = wait_run_terminal(&client2, &sid, &msg1, Duration::from_secs(30)).await;

    let sent2 = call(
        &client2,
        "agent",
        "send",
        json!({ "sessionId": sid, "message": "CODEMODE_RUN_CELL read fixture via V8 cell", "delivery": "queue" }),
        Attachments::new(),
    )
    .await;
    let msg2 = sent2["messageId"].as_str().unwrap().to_string();
    let term2 = wait_run_terminal(&client2, &sid, &msg2, Duration::from_secs(60)).await;

    let shutdown_t0 = Instant::now();
    host2.quit(&mut client2).await.unwrap();
    let shutdown_elapsed = shutdown_t0.elapsed();
    let watchdog = server.watchdog_snapshot();
    server.shutdown().await;

    let mut auditor = RuntimeAuditor::new(RuntimeAuditConfig {
        require_zero_watchdog_violations: true,
        allowed_watchdog_kinds: vec![ViolationKind::AbandonedStream],
        max_shutdown_ms: Some(30_000),
        require_valid_sqlite_headers: true,
        ..Default::default()
    });
    auditor
        .audit_watchdog(watchdog)
        .audit_shutdown_latency(shutdown_elapsed)
        .audit_no_lingering_pids(&[pid1, pid2])
        .audit_state_root_dir(&sandbox.root);
    audit_sqlite_quick_checks(&sandbox.root, &mut auditor);
    auditor.record_check(
        "codemode_cell_completed_after_midflight_sigkill",
        term2["execution"]["state"]["kind"] == "completed"
            && saw_codemode_result.load(Ordering::Relaxed),
        format!(
            "turn2 state={:?} saw_codemode_result={}",
            term2["execution"]["state"]["kind"],
            saw_codemode_result.load(Ordering::Relaxed)
        ),
        term2,
    );
    assert_audit_clean("codemode_sigkill_soak", Some(seed), auditor.finish());
}
