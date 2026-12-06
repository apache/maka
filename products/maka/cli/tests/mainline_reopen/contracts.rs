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

//! Protected Layer-2 real-Host behavioral contracts audited end-to-end by `RuntimeAuditor`.
//!
//! Covers user-observable contracts previously buried in white-box driver unit tests:
//! 1. Workspace permission boundary enforcement (`read_only` denies writes without crashing or
//!    corrupting turn state; upgrading to `workspace_write` persists files and reads them back).
//! 2. Persistent Goal lifecycle (`CreateGoal` -> `GetGoal` -> `GoalStatus(achieved)`) surviving
//!    clean Host shutdown and cold reopen on the same state root.

use super::chaos_soak::{
    audit_sqlite_quick_checks, save_credential, seed_connections, seed_workspace_files,
    wait_run_terminal,
};
use super::*;
use maka_mock_ai::{
    ControlPlaneConfig, FinishReason, MockAiBuilder, ModelEntry, NormalizedRequest, RecorderMode,
    RuntimeAuditConfig, RuntimeAuditor, ToolCallSpec, TurnContext, TurnEvent, TurnPlan, Usage,
    WatchdogConfig, assert_audit_clean,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

#[tokio::test]
async fn contract_workspace_permissions_deny_then_allow_write_audited() {
    let sandbox = Sandbox::new().await.unwrap();
    seed_workspace_files(&sandbox.workspace).await;

    let phase1_steps = Arc::new(AtomicUsize::new(0));
    let phase2_steps = Arc::new(AtomicUsize::new(0));
    let observed_denied_error = Arc::new(AtomicBool::new(false));
    let observed_readback_ok = Arc::new(AtomicBool::new(false));

    let server = {
        let p1 = phase1_steps.clone();
        let p2 = phase2_steps.clone();
        let denied_flag = observed_denied_error.clone();
        let readback_flag = observed_readback_ok.clone();
        MockAiBuilder::new()
            .recorder(RecorderMode::MetricsOnly)
            .control(ControlPlaneConfig {
                enable_admin_api: true,
                models: vec![ModelEntry::simple("claude-sonnet-4-5")],
                ..Default::default()
            })
            .watchdog(WatchdogConfig::default())
            .handler_fn(move |req: &NormalizedRequest, _ctx: &TurnContext| {
                let text = req.all_text();
                let usage = Usage::new(req.estimated_input_tokens.max(48), 24);
                if text.contains("CONTRACT_PHASE_2") {
                    let step = p2.fetch_add(1, Ordering::Relaxed) + 1;
                    match step {
                        1 => TurnPlan::new()
                            .push(TurnEvent::ToolCall(ToolCallSpec::new(
                                format!("write_ok_{}", req.sequence),
                                "Write",
                                json!({ "path": "contract_output.txt", "content": "persisted-by-real-host\n" }),
                            )))
                            .with_usage(usage)
                            .finish(FinishReason::ToolCalls),
                        2 => TurnPlan::new()
                            .push(TurnEvent::ToolCall(ToolCallSpec::new(
                                format!("read_back_{}", req.sequence),
                                "Read",
                                json!({ "path": "contract_output.txt" }),
                            )))
                            .with_usage(usage)
                            .finish(FinishReason::ToolCalls),
                        _ => {
                            if req
                                .last_tool_result()
                                .is_some_and(|r| r.text.contains("persisted-by-real-host"))
                            {
                                readback_flag.store(true, Ordering::Relaxed);
                            }
                            TurnPlan::text("phase2 write+read verified").with_usage(usage)
                        }
                    }
                } else {
                    let step = p1.fetch_add(1, Ordering::Relaxed) + 1;
                    if step == 1 {
                        TurnPlan::new()
                            .push(TurnEvent::ToolCall(ToolCallSpec::new(
                                format!("write_denied_{}", req.sequence),
                                "Write",
                                json!({ "path": "forbidden.txt", "content": "must-not-exist" }),
                            )))
                            .with_usage(usage)
                            .finish(FinishReason::ToolCalls)
                    } else {
                        if req.last_tool_result().is_some_and(|r| {
                            let lower = r.text.to_lowercase();
                            lower.contains("denied")
                                || lower.contains("read")
                                || lower.contains("permission")
                                || lower.contains("error")
                                || lower.contains("failed")
                        }) {
                            denied_flag.store(true, Ordering::Relaxed);
                        }
                        TurnPlan::text("phase1 denial recovered cleanly").with_usage(usage)
                    }
                }
            })
            .start()
            .await
            .unwrap()
    };

    let (_conn_ws, conn_ant, _conn_chat) =
        seed_connections(&sandbox.root, &server.base_url()).await;
    let mut host = Host::spawn(&sandbox).unwrap();
    let pid = host.pid().expect("host pid");
    let (mut client, _) = host.ready().await.unwrap();
    save_credential(&client, &conn_ant).await;

    let created = call(
        &client,
        "agent",
        "create",
        json!({
            "title": "Contract-Permissions",
            "automaticTitle": false,
            "labels": [],
            "tools": ["Read", "Write"],
            "workspace": { "kind": "directory", "path": sandbox.workspace },
            "backend": { "kind": "model", "connectionId": conn_ant, "modelId": "claude-sonnet-4-5", "thinkingLevel": null }
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(created["kind"], "created", "{created}");
    let session = created["session"].clone();
    let sid = session["id"].as_str().unwrap().to_string();

    // Phase 1: lock session to read_only without prompting for escalation.
    let locked = call(
        &client,
        "agent",
        "metadata",
        json!({
            "sessionId": sid,
            "expectedRevision": session["revision"],
            "title": session["title"],
            "labels": [],
            "permissions": {
                "settings": { "access": "read_only", "requestPermissions": false },
                "revokeGrants": true
            }
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(locked["kind"], "committed", "{locked}");

    let sent1 = call(
        &client,
        "agent",
        "send",
        json!({ "sessionId": sid, "message": "CONTRACT_PHASE_1 try writing forbidden.txt", "delivery": "queue" }),
        Attachments::new(),
    )
    .await;
    let term1 = wait_run_terminal(
        &client,
        &sid,
        sent1["messageId"].as_str().unwrap(),
        Duration::from_secs(30),
    )
    .await;
    assert_eq!(term1["execution"]["state"]["kind"], "completed", "{term1}");
    assert!(
        !sandbox.workspace.join("forbidden.txt").exists(),
        "read_only session must never create forbidden.txt"
    );

    // Phase 2: upgrade session permissions to workspace_write and verify Write -> Read roundtrip.
    let unlocked = call(
        &client,
        "agent",
        "metadata",
        json!({
            "sessionId": sid,
            "expectedRevision": locked["session"]["revision"],
            "title": locked["session"]["title"],
            "labels": [],
            "permissions": {
                "settings": { "access": "workspace_write", "requestPermissions": false },
                "revokeGrants": false
            }
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(unlocked["kind"], "committed", "{unlocked}");

    let sent2 = call(
        &client,
        "agent",
        "send",
        json!({ "sessionId": sid, "message": "CONTRACT_PHASE_2 write and read contract_output.txt", "delivery": "queue" }),
        Attachments::new(),
    )
    .await;
    let term2 = wait_run_terminal(
        &client,
        &sid,
        sent2["messageId"].as_str().unwrap(),
        Duration::from_secs(30),
    )
    .await;

    let persisted = tokio::fs::read_to_string(sandbox.workspace.join("contract_output.txt"))
        .await
        .unwrap_or_default();

    let shutdown_t0 = Instant::now();
    host.quit(&mut client).await.unwrap();
    let shutdown_elapsed = shutdown_t0.elapsed();
    let watchdog = server.watchdog_snapshot();
    server.shutdown().await;

    let mut auditor = RuntimeAuditor::new(RuntimeAuditConfig {
        require_zero_watchdog_violations: true,
        max_shutdown_ms: Some(15_000),
        require_valid_sqlite_headers: true,
        ..Default::default()
    });
    auditor
        .audit_watchdog(watchdog)
        .audit_shutdown_latency(shutdown_elapsed)
        .audit_no_lingering_pids(&[pid])
        .audit_state_root_dir(&sandbox.root);
    audit_sqlite_quick_checks(&sandbox.root, &mut auditor);
    auditor.record_check(
        "read_only_write_denied_and_surfaced",
        observed_denied_error.load(Ordering::Relaxed)
            && !sandbox.workspace.join("forbidden.txt").exists(),
        "read_only Write attempt surfaced tool error and created no file",
        json!({ "deniedObserved": observed_denied_error.load(Ordering::Relaxed) }),
    );
    auditor.record_check(
        "workspace_write_persisted_and_read_back",
        term2["execution"]["state"]["kind"] == "completed"
            && persisted == "persisted-by-real-host\n"
            && observed_readback_ok.load(Ordering::Relaxed),
        format!("phase2 state={:?} persisted_len={}", term2["execution"]["state"]["kind"], persisted.len()),
        json!({ "persisted": persisted, "readbackOk": observed_readback_ok.load(Ordering::Relaxed) }),
    );
    assert_audit_clean("contract_workspace_permissions", None, auditor.finish());
}

#[tokio::test]
async fn contract_goal_lifecycle_persists_across_host_reopen_audited() {
    let sandbox = Sandbox::new().await.unwrap();
    seed_workspace_files(&sandbox.workspace).await;

    let turn_step = Arc::new(AtomicUsize::new(0));
    let reopen_step = Arc::new(AtomicUsize::new(0));
    let called_get_goal_after_reopen = Arc::new(AtomicBool::new(false));
    let reopen_saw_achieved = Arc::new(AtomicBool::new(false));

    let server = {
        let step_ctr = turn_step.clone();
        let reopen_ctr = reopen_step.clone();
        let called_get_goal = called_get_goal_after_reopen.clone();
        let saw_achieved = reopen_saw_achieved.clone();
        MockAiBuilder::new()
            .recorder(RecorderMode::MetricsOnly)
            .control(ControlPlaneConfig {
                enable_admin_api: true,
                models: vec![ModelEntry::simple("gpt-4.1-mini")],
                ..Default::default()
            })
            .watchdog(WatchdogConfig::default())
            .handler_fn(move |req: &NormalizedRequest, _ctx: &TurnContext| {
                let text = req.all_text();
                let usage = Usage::new(req.estimated_input_tokens.max(48), 24);
                if text.contains("GOAL_REOPEN_CHECK") {
                    let rstep = reopen_ctr.fetch_add(1, Ordering::Relaxed) + 1;
                    if rstep == 1 {
                        called_get_goal.store(true, Ordering::Relaxed);
                        return TurnPlan::new()
                            .push(TurnEvent::ToolCall(ToolCallSpec::new(
                                format!("get_goal_reopen_{}", req.sequence),
                                "GetGoal",
                                json!({}),
                            )))
                            .with_usage(usage)
                            .finish(FinishReason::ToolCalls);
                    }
                    if req.last_tool_result().is_some_and(|r| {
                        r.text.contains("achieved") && r.text.contains("Ship blackbox contracts")
                    }) {
                        saw_achieved.store(true, Ordering::Relaxed);
                    }
                    return TurnPlan::text("goal achieved state verified after reopen")
                        .with_usage(usage);
                }

                let step = step_ctr.fetch_add(1, Ordering::Relaxed) + 1;
                match step {
                    1 => TurnPlan::new()
                        .push(TurnEvent::ToolCall(ToolCallSpec::new(
                            format!("create_goal_{}", req.sequence),
                            "CreateGoal",
                            json!({ "objective": "Ship blackbox contracts", "token_budget": null }),
                        )))
                        .with_usage(usage)
                        .finish(FinishReason::ToolCalls),
                    2 => TurnPlan::new()
                        .push(TurnEvent::ToolCall(ToolCallSpec::new(
                            format!("finish_goal_{}", req.sequence),
                            "GoalStatus",
                            json!({ "status": "achieved", "note": "All blackbox contracts verified." }),
                        )))
                        .with_usage(usage)
                        .finish(FinishReason::ToolCalls),
                    _ => TurnPlan::text("goal created and achieved").with_usage(usage),
                }
            })
            .start()
            .await
            .unwrap()
    };

    let (_conn_ws, _conn_ant, conn_chat) =
        seed_connections(&sandbox.root, &server.base_url()).await;

    // Host 1: create Goal and transition it to achieved.
    let mut host1 = Host::spawn(&sandbox).unwrap();
    let pid1 = host1.pid().expect("host1 pid");
    let (mut client1, _) = host1.ready().await.unwrap();
    save_credential(&client1, &conn_chat).await;

    let created = call(
        &client1,
        "agent",
        "create",
        json!({
            "title": "Contract-Goal",
            "automaticTitle": false,
            "labels": [],
            "tools": ["CreateGoal", "GetGoal", "GoalStatus"],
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
        json!({ "sessionId": sid, "message": "Please create and complete a Goal.", "delivery": "queue" }),
        Attachments::new(),
    )
    .await;
    let term1 = wait_run_terminal(
        &client1,
        &sid,
        sent1["messageId"].as_str().unwrap(),
        Duration::from_secs(30),
    )
    .await;
    assert_eq!(term1["execution"]["state"]["kind"], "completed", "{term1}");
    host1.quit(&mut client1).await.unwrap();

    // Host 2: cold reopen on the same state root and verify persisted Goal via GetGoal.
    let mut host2 = Host::spawn(&sandbox).unwrap();
    let pid2 = host2.pid().expect("host2 pid");
    let (mut client2, _) = host2.ready().await.unwrap();

    let sent2 = call(
        &client2,
        "agent",
        "send",
        json!({ "sessionId": sid, "message": "GOAL_REOPEN_CHECK inspect goal state", "delivery": "queue" }),
        Attachments::new(),
    )
    .await;
    let term2 = wait_run_terminal(
        &client2,
        &sid,
        sent2["messageId"].as_str().unwrap(),
        Duration::from_secs(30),
    )
    .await;

    let shutdown_t0 = Instant::now();
    host2.quit(&mut client2).await.unwrap();
    let shutdown_elapsed = shutdown_t0.elapsed();
    let watchdog = server.watchdog_snapshot();
    server.shutdown().await;

    let mut auditor = RuntimeAuditor::new(RuntimeAuditConfig {
        require_zero_watchdog_violations: true,
        max_shutdown_ms: Some(15_000),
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
        "goal_achieved_persisted_across_reopen",
        term2["execution"]["state"]["kind"] == "completed"
            && called_get_goal_after_reopen.load(Ordering::Relaxed)
            && reopen_saw_achieved.load(Ordering::Relaxed),
        format!(
            "reopen state={:?} called_get_goal={} saw_achieved={}",
            term2["execution"]["state"]["kind"],
            called_get_goal_after_reopen.load(Ordering::Relaxed),
            reopen_saw_achieved.load(Ordering::Relaxed)
        ),
        json!({
            "calledGetGoal": called_get_goal_after_reopen.load(Ordering::Relaxed),
            "sawAchieved": reopen_saw_achieved.load(Ordering::Relaxed),
        }),
    );
    assert_audit_clean("contract_goal_lifecycle_reopen", None, auditor.finish());
}
