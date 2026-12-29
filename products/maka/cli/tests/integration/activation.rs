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

//! Actual product CLI processes with an independent persistent repository.
#[path = "../support/activation_history.rs"]
mod activation_history;

use super::run::{TestEnv, start_mock_ai};
use maka_mock_ai::{FinishReason, TurnPlan, Usage};
use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Output, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::io::AsyncWriteExt;
use uuid::Uuid;
fn request() -> Value {
    json!({"schemaVersion":1,"activationId":Uuid::new_v4(),"agentId":Uuid::new_v4(),"start":{"kind":"new"},
        "stimulus":{"kind":"message","text":"first turn"},"timeoutMillis":30_000,"tokenBudget":10_000,
        "permissions":{"access":"danger_full_access","requestPermissions":false},
        "ceiling":{"sandbox":{"kind":"disabled"},"tools":[]},"tools":[],"acceptExternalWritersRisk":true})
}
fn command(
    env: &TestEnv,
    state: &Path,
    workspace: &Path,
    config: &Path,
    repository: &Path,
) -> tokio::process::Command {
    let mut cmd = env.maka_command();
    cmd.args(["activation", "run", "--state-root"])
        .arg(state)
        .arg("--workspace-root")
        .arg(workspace)
        .arg("--config-root")
        .arg(config)
        .arg("--repository")
        .arg(repository);
    let mut cmd = tokio::process::Command::from(cmd);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd
}
async fn run(mut cmd: tokio::process::Command, input: &Value) -> Output {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().expect("start activation process");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(input).unwrap())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(90), child.wait_with_output())
        .await
        .expect("activation bounded exit")
        .unwrap()
}
fn events(output: &Output) -> Vec<Value> {
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|e| panic!("invalid JSONL: {e}: {line}"))
        })
        .collect()
}
fn terminal(output: &Output) -> Value {
    let values = events(output);
    let terminals: Vec<_> = values
        .iter()
        .filter(|value| value["type"] == "terminal")
        .collect();
    assert_eq!(
        terminals.len(),
        1,
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    terminals[0]["outcome"].clone()
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activation_continues_after_tools_without_source_roots_or_repeating_work() {
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let mock = start_mock_ai(move |req, _| {
        let n = observed.fetch_add(1, Ordering::SeqCst);
        let turn = n / 2;
        let messages = req.raw_body["messages"].to_string();
        for prior in 0..turn {
            assert!(messages.contains(&format!("checkpoint reply {prior}")), "{messages}");
        }
        if n >= 5 {
            assert!(messages.contains("checkpoint-output-42"), "missing Shell result: {messages}");
        }
        if n.is_multiple_of(2) {
            let code = match turn {
                0 => r#"text(await tools.Write({path:"main.py",content:"print('checkpoint-output-' + str(6 * 6))\n"}));
                        await tools.Write({path:"draft.txt",content:"draft"});
                        await tools.Write({path:"unused.txt",content:"unused"});"#,
                1 => r#"text(await tools.Read({path:"main.py"}));
                        text(await tools.Edit({path:"main.py",old_string:"6 * 6",new_string:"6 * 7"}));"#,
                2 => r#"text(await tools.Shell({command:"grep -q 'checkpoint-output' main.py && mv draft.txt reviewed.txt && rm unused.txt && python3 main.py | tee -a run.log",login:false,title:"Run the edited script"}));"#,
                3 => r#"if (typeof tools.Write !== "undefined" || typeof tools.Shell !== "undefined") throw Error("stale tools");
                        text(await tools.Read({path:"run.log"}));
                        text("restricted-" + "catalog");"#,
                _ => panic!("unexpected activation"),
            };
            return TurnPlan::new()
                .push_tool_call(format!("work-{turn}"), "exec",
                    json!({"code":code,"yield_time_ms":15000,"max_output_tokens":2000}))
                .finish(FinishReason::ToolCalls);
        }
        if turn == 3 {
            assert!(messages.contains("restricted-catalog"), "{messages}");
        }
        TurnPlan::new()
            .push_text(format!("checkpoint reply {turn}"))
            .with_usage(Usage::new(100, 20))
            .finish(FinishReason::Stop)
    })
    .await;
    let mut env = TestEnv::new();
    let config = env.init_root("config", &mock.base_url(), "danger-full-access");
    let repository = env.base_dir().join("shared-repository");
    let mut input = request();
    input["tools"] = json!(["Write", "Read", "Edit", "Shell"]);
    input["ceiling"]["tools"] = input["tools"].clone();
    let mut previous: Option<(std::path::PathBuf, std::path::PathBuf)> = None;
    let mut identity = None;
    let mut old_revision = Value::Null;
    let mut receipts = Vec::new();
    for index in 0..4 {
        if let Some((state, workspace)) = previous.take() {
            std::fs::remove_dir_all(state).unwrap();
            std::fs::remove_dir_all(workspace).unwrap();
        }
        let state = env.base_dir().join(format!("state-{index}"));
        let workspace = env.base_dir().join(format!("workspace-{index}"));
        std::fs::create_dir(&workspace).unwrap();
        if index == 3 {
            input["tools"] = json!(["Read"]);
            input["ceiling"]["tools"] = input["tools"].clone();
            input["permissions"]["access"] = json!("read_only");
        }
        let output = run(
            command(&env, &state, &workspace, &config, &repository),
            &input,
        )
        .await;
        let result = terminal(&output);
        assert_eq!(
            result["status"],
            "completed",
            "worker {index}: {result}: stdout={} stderr={} journal={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
            std::fs::read_to_string(state.join("activation.json")).unwrap_or_default()
        );
        assert!(output.status.success());
        assert_eq!(
            result["checkpoint"]["continuation"],
            json!({"kind":"ordinary_native_v1"})
        );
        let ready = events(&output)
            .into_iter()
            .find(|v| v["type"] == "session_ready")
            .unwrap();
        if let Some(identity) = &identity {
            assert_eq!(identity, &ready["binding"]["identity"]);
        }
        identity = Some(ready["binding"]["identity"].clone());
        let query = events(&output)
            .into_iter()
            .find(|v| v["type"] == "publication_prepared")
            .unwrap()["query"]
            .clone();
        receipts.push((query, result["checkpoint"].clone()));
        let revision = result["checkpoint"]["revision"].clone();
        assert_ne!(revision, old_revision);
        let project = if index == 0 {
            workspace.clone()
        } else {
            let mut restored = std::fs::read_dir(&workspace).unwrap();
            let path = restored.next().unwrap().unwrap().path();
            assert!(restored.next().is_none());
            path
        };
        let script = project.join("main.py");
        let factor = if index == 0 { 6 } else { 7 };
        assert_eq!(
            std::fs::read_to_string(&script).unwrap(),
            format!("print('checkpoint-output-' + str(6 * {factor}))\n")
        );
        if index == 0 {
            std::fs::write(script, "later local edit").unwrap();
        }
        if index >= 2 {
            assert!(!project.join("draft.txt").exists());
            assert!(!project.join("unused.txt").exists());
            assert_eq!(
                std::fs::read_to_string(project.join("reviewed.txt")).unwrap(),
                "draft"
            );
            assert_eq!(
                std::fs::read_to_string(project.join("run.log")).unwrap(),
                "checkpoint-output-42\n"
            );
        }
        let expected: &[&str] = match index {
            0 => &["Write"],
            1 => &["Write", "Edit", "Read"],
            2 => &["Write", "Edit", "Read", "Shell"],
            _ => &["Read"],
        };
        assert_eq!(
            activation_history::discovery(&repository, &result["checkpoint"]).await,
            expected
        );
        let replay = run(
            command(&env, &state, &workspace, &config, &repository),
            &input,
        )
        .await;
        assert_eq!(terminal(&replay), result);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            (index + 1) * 2,
            "same activation must not send twice"
        );
        let journal = std::fs::read_to_string(state.join("activation.json")).unwrap();
        assert!(!journal.contains("sk-test-run-key"));
        let status = env
            .maka_command()
            .args(["activation", "status", "--state-root"])
            .arg(&state)
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        assert_eq!(events(&status)[0]["outcome"], result);
        // A different request with the same activation cannot create another turn.
        let mut changed = input.clone();
        changed["stimulus"]["text"] = json!("changed stimulus");
        let rejected = run(
            command(&env, &state, &workspace, &config, &repository),
            &changed,
        )
        .await;
        assert_eq!(terminal(&rejected)["status"], "fatal_failure");
        assert_eq!(calls.load(Ordering::SeqCst), (index + 1) * 2);
        input["activationId"] = json!(Uuid::new_v4());
        input["start"] = json!({"kind":"resume","identity":identity,"revision":revision});
        input["stimulus"]["text"] = json!(format!("turn {}", index + 1));
        old_revision = revision;
        previous = Some((state, workspace));
    }
    if let Some((state, workspace)) = previous.take() {
        std::fs::remove_dir_all(state).unwrap();
        std::fs::remove_dir_all(workspace).unwrap();
    }
    for (query, expected) in receipts {
        let mut cmd = env.maka_command();
        cmd.args(["activation", "receipt", "--repository"])
            .arg(&repository);
        let output = run(tokio::process::Command::from(cmd), &query).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(events(&output)[0]["publication"]["head"], expected);
    }
    let mut git_request = input.clone();
    git_request["activationId"] = json!(Uuid::new_v4());
    git_request["includeGit"] = json!(true);
    let parent = env.base_dir().join("git-required");
    std::fs::create_dir(&parent).unwrap();
    let rejected = run(
        command(
            &env,
            &env.base_dir().join("git-required-state"),
            &parent,
            &config,
            &repository,
        ),
        &git_request,
    )
    .await;
    assert_eq!(
        terminal(&rejected),
        json!({"status":"fatal_failure","reason":"checkpoint_does_not_include_git"})
    );
    assert_eq!(calls.load(Ordering::SeqCst), 8);
    assert!(std::fs::read_dir(&parent).unwrap().next().is_none());
    input["tools"] = json!(["MissingTool"]);
    input["ceiling"]["tools"] = input["tools"].clone();
    let workspace = env.base_dir().join("missing-tool-parent");
    std::fs::create_dir(&workspace).unwrap();
    let output = run(
        command(
            &env,
            &env.base_dir().join("missing-tool"),
            &workspace,
            &config,
            &repository,
        ),
        &input,
    )
    .await;
    assert_eq!(
        terminal(&output),
        json!({"status":"fatal_failure","reason":"tools_unavailable"})
    );
    assert_eq!(calls.load(Ordering::SeqCst), 8);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activation_with_saved_cell_values_still_requires_recovery() {
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let mock = start_mock_ai(move |_, _| {
        match observed.fetch_add(1, Ordering::SeqCst) {
            0 => TurnPlan::new()
                .push_tool_call("save","exec",json!({"code":"text(await tools.Read({path:'answer.txt'})); store('answer', 42);","yield_time_ms":15000}))
                .finish(FinishReason::ToolCalls),
            1 => TurnPlan::new().push_text("saved").finish(FinishReason::Stop),
            _ => panic!("unsupported checkpoint resumed"),
        }
    }).await;
    let mut env = TestEnv::new();
    let config = env.init_root("config", &mock.base_url(), "danger-full-access");
    let repository = env.base_dir().join("repository");
    std::fs::write(env.workspace.join("answer.txt"), "42").unwrap();
    let mut input = request();
    input["tools"] = json!(["Read"]);
    input["ceiling"]["tools"] = input["tools"].clone();
    let source = run(
        command(
            &env,
            &env.base_dir().join("source"),
            &env.workspace,
            &config,
            &repository,
        ),
        &input,
    )
    .await;
    let result = terminal(&source);
    assert_eq!(result["status"], "completed");
    assert_eq!(
        result["checkpoint"]["continuation"],
        json!({"kind":"unavailable","reason":"saved_cell_state"})
    );
    let identity = events(&source)
        .into_iter()
        .find(|e| e["type"] == "session_ready")
        .unwrap()["binding"]["identity"]
        .clone();
    input["activationId"] = json!(Uuid::new_v4());
    input["start"] =
        json!({"kind":"resume","identity":identity,"revision":result["checkpoint"]["revision"]});
    let rejected = run(
        command(
            &env,
            &env.base_dir().join("target"),
            &env.workspace,
            &config,
            &repository,
        ),
        &input,
    )
    .await;
    assert_eq!(terminal(&rejected)["status"], "blocked");
    assert_eq!(terminal(&rejected)["reason"], "recovery_required");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activation_rejects_invalid_and_overlapping_roots_without_model_calls() {
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let mock = start_mock_ai(move |_, _| {
        observed.fetch_add(1, Ordering::SeqCst);
        TurnPlan::new()
            .push_text("unexpected")
            .finish(FinishReason::Stop)
    })
    .await;
    let mut env = TestEnv::new();
    let config = env.init_root("config", &mock.base_url(), "danger-full-access");
    let state = env.base_dir().join("state");
    let repository = env.base_dir().join("repository");
    for patch in [
        json!({"schemaVersion":2}),
        json!({"timeoutMillis":0}),
        json!({"acceptExternalWritersRisk":false}),
        json!({"stimulus":{"kind":"message","text":""}}),
    ] {
        let mut input = request();
        for (key, value) in patch.as_object().unwrap() {
            input[key] = value.clone();
        }
        let output = run(
            command(&env, &state, &env.workspace, &config, &repository),
            &input,
        )
        .await;
        assert_eq!(terminal(&output)["status"], "fatal_failure");
        assert!(!state.exists());
    }
    let output = run(
        command(&env, &state, &config, &config, &repository),
        &request(),
    )
    .await;
    assert_eq!(terminal(&output)["status"], "fatal_failure");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(
        !state.exists(),
        "rejected preflight must not create an unusable Root"
    );
    let nested_repository = state.join("nested/repository");
    let output = run(
        command(&env, &state, &env.workspace, &config, &nested_repository),
        &request(),
    )
    .await;
    assert_eq!(terminal(&output)["status"], "fatal_failure");
    assert!(!state.exists());
    let config_owner = maka_event_log::root::RootOwner::open_existing(
        &config,
        &maka_event_log::root::RootNamespaces::for_current_account().unwrap(),
    )
    .unwrap();
    let busy = run(
        command(&env, &state, &env.workspace, &config, &repository),
        &request(),
    )
    .await;
    assert_eq!(terminal(&busy)["status"], "fatal_failure");
    assert!(
        !state.exists(),
        "busy configuration must not poison the worker Root"
    );
    drop(config_owner);
    let corrected = run(
        command(&env, &state, &env.workspace, &config, &repository),
        &request(),
    )
    .await;
    assert_eq!(
        terminal(&corrected)["status"],
        "completed",
        "{}",
        String::from_utf8_lossy(&corrected.stdout)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activation_timeout_stops_the_generation_without_publishing_or_leaking_credentials() {
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let mock = start_mock_ai(move |_, _| {
        observed.fetch_add(1, Ordering::SeqCst);
        TurnPlan::new()
            .with_delay(Duration::from_secs(60))
            .push_text("too late")
            .finish(FinishReason::Stop)
    })
    .await;
    let mut env = TestEnv::new();
    let config = env.init_root("config", &mock.base_url(), "danger-full-access");
    let state = env.base_dir().join("state-timeout");
    let repository = env.base_dir().join("repository");
    let mut input = request();
    input["timeoutMillis"] = json!(5_000);
    let output = run(
        command(&env, &state, &env.workspace, &config, &repository),
        &input,
    )
    .await;
    let result = terminal(&output);
    assert_eq!(result["status"], "retryable_failure", "{result}");
    assert!(
        result["reason"] == "timeout" || result["reason"] == "execution_failed",
        "{result}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let record: Value =
        serde_json::from_slice(&std::fs::read(state.join("activation.json")).unwrap()).unwrap();
    assert_eq!(record["cleanup_confirmed"], true);
    use maka_event_log::checkpoints::{
        execution::{ExecutionAuthority, Grant, Status},
        repository::{SessionRepository, files::FileRepository},
    };
    let grant: Grant = serde_json::from_value(record["grant"].clone()).unwrap();
    let store = FileRepository::open(&repository).unwrap();
    assert_eq!(
        store.observe(Arc::new(grant.clone())).await.unwrap(),
        Status::Stopped
    );
    assert!(
        store
            .read_head(grant.binding.identity)
            .await
            .unwrap()
            .is_none()
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("sk-test-run-key"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("sk-test-run-key"));
    fn no_credential(path: &Path) {
        for entry in std::fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                no_credential(&path);
            } else if path.is_file() {
                let bytes = std::fs::read(&path).unwrap();
                assert!(
                    !bytes
                        .windows(b"sk-test-run-key".len())
                        .any(|w| w == b"sk-test-run-key"),
                    "credential copied to {}",
                    path.display()
                );
            }
        }
    }
    no_credential(&state);
    let replay = run(
        command(&env, &state, &env.workspace, &config, &repository),
        &input,
    )
    .await;
    assert_eq!(terminal(&replay), result);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activation_rejects_excess_sandbox_permissions_before_sending() {
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let mock = start_mock_ai(move |_, _| {
        observed.fetch_add(1, Ordering::SeqCst);
        TurnPlan::new()
            .push_text("unexpected")
            .finish(FinishReason::Stop)
    })
    .await;
    let mut env = TestEnv::new();
    let config = env.init_root("config", &mock.base_url(), "danger-full-access");
    let state = env.base_dir().join("state-restricted");
    let repository = env.base_dir().join("repository");
    let mut input = request();
    input["ceiling"]["sandbox"] = json!({"kind":"managed","filesystem":{"default":"read","rules":[],"denyGlobs":[]},"network":"allowed"});
    let output = run(
        command(&env, &state, &env.workspace, &config, &repository),
        &input,
    )
    .await;
    assert_eq!(terminal(&output)["status"], "fatal_failure");
    assert_eq!(terminal(&output)["reason"], "permissions_exceed_grant");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let record: Value =
        serde_json::from_slice(&std::fs::read(state.join("activation.json")).unwrap()).unwrap();
    assert!(record["operations"]["send"].is_null());
    assert_eq!(record["cleanup_confirmed"], true);
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activation_pending_question_returns_blocked_without_publishing() {
    let mock = start_mock_ai(|_,_| TurnPlan::new().push_tool_call("ask","AskUserQuestion",json!({"questions":[{"question":"Choose","options":[{"label":"A"},{"label":"B"}]}]})).with_usage(Usage::new(100,20)).finish(FinishReason::ToolCalls)).await;
    let mut env = TestEnv::new();
    let config = env.init_root("config", &mock.base_url(), "danger-full-access");
    let state = env.base_dir().join("state-question");
    let repository = env.base_dir().join("repository");
    let mut input = request();
    input["tools"] = json!(["AskUserQuestion"]);
    input["ceiling"]["tools"] = input["tools"].clone();
    let output = run(
        command(&env, &state, &env.workspace, &config, &repository),
        &input,
    )
    .await;
    let result = terminal(&output);
    assert_eq!(
        result["status"],
        "blocked",
        "{result}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(result["reason"], "interaction_required");
    assert!(
        events(&output)
            .iter()
            .all(|v| v["type"] != "publication_prepared")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activation_killed_worker_never_advances_head_or_authorizes_a_competitor() {
    use maka_event_log::checkpoints::{
        execution::{ExecutionAuthority, Grant, Status},
        repository::{SessionIdentity, SessionRepository, files::FileRepository},
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let started = Arc::new(tokio::sync::Notify::new());
    let notified = started.clone();
    let mock = start_mock_ai(move |_, _| {
        if observed.fetch_add(1, Ordering::SeqCst) == 0 {
            TurnPlan::new()
                .push_text("committed first turn")
                .finish(FinishReason::Stop)
        } else {
            notified.notify_one();
            TurnPlan::new()
                .with_delay(Duration::from_secs(60))
                .push_text("uncommitted second turn")
                .finish(FinishReason::Stop)
        }
    })
    .await;
    let mut env = TestEnv::new();
    let config = env.init_root("config", &mock.base_url(), "danger-full-access");
    let repository = env.base_dir().join("repository");
    let first_state = env.base_dir().join("first");
    let mut input = request();
    let first = run(
        command(&env, &first_state, &env.workspace, &config, &repository),
        &input,
    )
    .await;
    assert_eq!(
        terminal(&first)["status"],
        "completed",
        "{}",
        String::from_utf8_lossy(&first.stdout)
    );
    let identity: SessionIdentity = serde_json::from_value(
        events(&first)
            .into_iter()
            .find(|v| v["type"] == "session_ready")
            .unwrap()["binding"]["identity"]
            .clone(),
    )
    .unwrap();
    let revision = terminal(&first)["checkpoint"]["revision"].clone();
    input["activationId"] = json!(Uuid::new_v4());
    input["start"] = json!({"kind":"resume","identity":identity,"revision":revision});
    let state = env.base_dir().join("interrupted");
    let mut child = command(&env, &state, &env.workspace, &config, &repository)
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&input).unwrap())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), started.notified())
        .await
        .expect("second worker running");
    // Status is a read-only observation even while the writer owns its Root.
    let status = env
        .maka_command()
        .args(["activation", "status", "--state-root"])
        .arg(&state)
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    let record: Value =
        serde_json::from_slice(&std::fs::read(state.join("activation.json")).unwrap()).unwrap();
    assert_ne!(record["cleanup_confirmed"], true);
    let grant: Grant = serde_json::from_value(record["grant"].clone()).unwrap();
    let store = FileRepository::open(&repository).unwrap();
    assert_ne!(
        store.observe(Arc::new(grant.clone())).await.unwrap(),
        Status::Stopped
    );
    assert_eq!(
        serde_json::to_value(
            store
                .read_head(identity.clone())
                .await
                .unwrap()
                .unwrap()
                .head
                .revision
        )
        .unwrap(),
        revision
    );
    // Revocation is not physical stop evidence, even after the process died.
    store.revoke(Arc::new(grant)).await.unwrap();
    input["activationId"] = json!(Uuid::new_v4());
    let competitor = run(
        command(
            &env,
            &env.base_dir().join("competitor"),
            &env.workspace,
            &config,
            &repository,
        ),
        &input,
    )
    .await;
    assert_eq!(terminal(&competitor)["status"], "blocked");
    assert_eq!(terminal(&competitor)["reason"], "execution_busy");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        serde_json::to_value(
            store
                .read_head(identity)
                .await
                .unwrap()
                .unwrap()
                .head
                .revision
        )
        .unwrap(),
        revision
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activation_lost_commit_response_is_queryable_after_worker_termination() {
    use maka_event_log::checkpoints::{
        execution::{ExecutionAuthority, Grant},
        repository::files::FileRepository,
    };
    use tokio::io::{AsyncBufReadExt, BufReader};
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let mock = start_mock_ai(move |_, _| {
        observed.fetch_add(1, Ordering::SeqCst);
        TurnPlan::new()
            .push_text("committed but response lost")
            .finish(FinishReason::Stop)
    })
    .await;
    let mut env = TestEnv::new();
    let config = env.init_root("config", &mock.base_url(), "danger-full-access");
    let state = env.base_dir().join("lost-response");
    let repository = env.base_dir().join("repository");
    let input = request();
    let mut child = command(&env, &state, &env.workspace, &config, &repository)
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&input).unwrap())
        .await
        .unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let query = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let line = output
                .next_line()
                .await
                .unwrap()
                .expect("publication query before terminal");
            let event: Value = serde_json::from_str(&line).unwrap();
            assert_ne!(event["type"], "terminal", "{event}");
            if event["type"] == "publication_prepared" {
                break event["query"].clone();
            }
        }
    })
    .await
    .unwrap();
    // Stop consuming the response. Observe only the authority's original receipt;
    // process termination must not turn an already committed result into a retry.
    let store = FileRepository::open(&repository).unwrap();
    let grant: Grant = serde_json::from_value(query["grant"].clone()).unwrap();
    let operation = serde_json::from_value(query["operation"].clone()).unwrap();
    let committed = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(receipt) = store
                .original_commit(Arc::new(grant.clone()), operation)
                .await
                .unwrap()
            {
                break receipt;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    std::fs::remove_dir_all(state).unwrap();
    let mut receipt = env.maka_command();
    receipt
        .args(["activation", "receipt", "--repository"])
        .arg(&repository);
    let result = run(tokio::process::Command::from(receipt), &query).await;
    assert!(result.status.success());
    let recovered = events(&result)[0]["publication"].clone();
    let mut expected = serde_json::to_value(committed).unwrap();
    expected["head"]["continuation"] = json!({"kind":"ordinary_native_v1"});
    assert_eq!(recovered, expected);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activation_managed_tools_protect_private_paths_on_create_and_resume() {
    use maka_sandbox::{
        Network, Sandbox,
        filesystem::{Access, Policy, Rule},
    };
    let paths = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = paths.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let mock = start_mock_ai(move |req, _| {
        let call = counted.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            return TurnPlan::new().push_text("ordinary checkpoint").finish(FinishReason::Stop);
        }
        if call % 2 == 1 {
            let paths = captured.lock().unwrap().clone();
            let code = format!("for (const path of {}) {{ const result = await tools.Read({{path}}); if (result.kind === 'completed') throw new Error('private path readable'); }} text('private paths protected'); text(await tools.Read({{path:'answer.txt'}}));",serde_json::to_string(&paths).unwrap());
            TurnPlan::new().push_tool_call(format!("private-read-{call}"),"exec",json!({"code":code,"yield_time_ms":15000,"max_output_tokens":2000})).finish(FinishReason::ToolCalls)
        } else {
            let messages = req.raw_body["messages"].to_string();
            assert!(messages.contains("private paths protected"),"{messages}");
            assert!(messages.contains("readable workspace proof"),"{messages}");
            assert!(!messages.contains("private-fixture-secret"));
            TurnPlan::new().push_text("protected").finish(FinishReason::Stop)
        }
    }).await;
    let mut env = TestEnv::new();
    let config = env.init_root("config", &mock.base_url(), "danger-full-access");
    let repository = env.base_dir().join("repository");
    std::fs::create_dir(&repository).unwrap();
    for directory in [&config, &repository] {
        let private = directory.join("private-fixture.txt");
        std::fs::write(&private, "private-fixture-secret").unwrap();
        paths.lock().unwrap().push(private);
    }
    std::fs::write(env.workspace.join("answer.txt"), "readable workspace proof").unwrap();
    let mut input = request();
    input["permissions"]["access"] = json!("read_only");
    input["ceiling"]["sandbox"] = serde_json::to_value(Sandbox::Managed {
        filesystem: Policy {
            default: Access::Read,
            rules: vec![],
            deny_globs: vec![],
        },
        network: Network::Allowed,
    })
    .unwrap();
    let source = run(
        command(
            &env,
            &env.base_dir().join("source"),
            &env.workspace,
            &config,
            &repository,
        ),
        &input,
    )
    .await;
    assert_eq!(terminal(&source)["status"], "completed");
    let identity = events(&source)
        .into_iter()
        .find(|e| e["type"] == "session_ready")
        .unwrap()["binding"]["identity"]
        .clone();
    input["tools"] = json!(["Read"]);
    input["ceiling"]["tools"] = input["tools"].clone();
    for index in 0..3 {
        input["activationId"] = json!(Uuid::new_v4());
        if index > 0 {
            input["ceiling"]["sandbox"] = serde_json::to_value(Sandbox::Managed {
                filesystem: Policy {
                    default: Access::Read,
                    rules: vec![
                        Rule::subtree(&config, Access::Deny),
                        Rule::subtree(&repository, Access::Deny),
                    ],
                    deny_globs: vec![],
                },
                network: Network::Allowed,
            })
            .unwrap();
        }
        if index == 2 {
            input["start"] = json!({"kind":"resume","identity":identity,"revision":terminal(&source)["checkpoint"]["revision"]});
        }
        let output = run(
            command(
                &env,
                &env.base_dir().join(format!("private-read-{index}")),
                &env.workspace,
                &config,
                &repository,
            ),
            &input,
        )
        .await;
        assert_eq!(
            terminal(&output)["status"],
            "completed",
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 7);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activation_failed_startup_stops_its_grant_and_allows_the_next_handoff() {
    use maka_event_log::checkpoints::{
        execution::{ExecutionAuthority, Grant, Status},
        repository::files::FileRepository,
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let mock = start_mock_ai(move |_, _| {
        counted.fetch_add(1, Ordering::SeqCst);
        TurnPlan::new()
            .push_text("saved turn")
            .finish(FinishReason::Stop)
    })
    .await;
    let mut env = TestEnv::new();
    let config = env.init_root("config", &mock.base_url(), "danger-full-access");
    let repository = env.base_dir().join("repository");
    let mut input = request();
    let first = run(
        command(
            &env,
            &env.base_dir().join("first"),
            &env.workspace,
            &config,
            &repository,
        ),
        &input,
    )
    .await;
    assert_eq!(terminal(&first)["status"], "completed");
    let identity = events(&first)
        .into_iter()
        .find(|e| e["type"] == "session_ready")
        .unwrap()["binding"]["identity"]
        .clone();
    input["start"] = json!({"kind":"resume","identity":identity,"revision":terminal(&first)["checkpoint"]["revision"]});
    input["activationId"] = json!(Uuid::new_v4());
    for index in 0..2 {
        let database = config.join("configuration-rust.sqlite");
        let original = std::fs::read(&database).unwrap();
        if index == 0 {
            std::fs::write(&database, "not a sqlite database").unwrap();
        } else {
            // The configuration connection opens, then catalog startup fails.
            rusqlite::Connection::open(&database)
                .unwrap()
                .execute_batch("DROP TABLE public_catalog")
                .unwrap();
        }
        let failed_root = env.base_dir().join(format!("startup-failed-{index}"));
        let failed = run(
            command(&env, &failed_root, &env.workspace, &config, &repository),
            &input,
        )
        .await;
        assert_eq!(
            terminal(&failed),
            json!({"status":"fatal_failure","reason":"activation_start_failed"})
        );
        let record: Value =
            serde_json::from_slice(&std::fs::read(failed_root.join("activation.json")).unwrap())
                .unwrap();
        assert_eq!(record["cleanup_confirmed"], true);
        let grant: Grant = serde_json::from_value(record["grant"].clone()).unwrap();
        let authority = FileRepository::open(&repository).unwrap();
        assert_eq!(
            authority.observe(Arc::new(grant)).await.unwrap(),
            Status::Stopped
        );
        assert_eq!(calls.load(Ordering::SeqCst), index + 1);
        std::fs::write(&database, original).unwrap();
        let replay = run(
            command(&env, &failed_root, &env.workspace, &config, &repository),
            &input,
        )
        .await;
        assert_eq!(terminal(&replay), terminal(&failed));
        input["activationId"] = json!(Uuid::new_v4());
        let successor = run(
            command(
                &env,
                &env.base_dir().join(format!("successor-{index}")),
                &env.workspace,
                &config,
                &repository,
            ),
            &input,
        )
        .await;
        assert_eq!(
            terminal(&successor)["status"],
            "completed",
            "{}",
            String::from_utf8_lossy(&successor.stdout)
        );
        assert_eq!(calls.load(Ordering::SeqCst), index + 2);
        input["start"]["revision"] = terminal(&successor)["checkpoint"]["revision"].clone();
        input["activationId"] = json!(Uuid::new_v4());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activation_retries_initial_journal_before_grant_on_create_and_resume() {
    use maka_event_log::root::{RootNamespaces, RootOwner};
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let mock = start_mock_ai(move |_, _| {
        counted.fetch_add(1, Ordering::SeqCst);
        TurnPlan::new()
            .push_text("continued preparation")
            .finish(FinishReason::Stop)
    })
    .await;
    let mut env = TestEnv::new();
    let config = env.init_root("config", &mock.base_url(), "danger-full-access");
    let repository = env.base_dir().join("repository");
    let mut input = request();
    for index in 0..2 {
        let state = env.base_dir().join(format!("preparing-{index}"));
        drop(RootOwner::create(&state, &RootNamespaces::for_current_account().unwrap()).unwrap());
        // Exact durable boundary after Journal::open and before the first claim.
        let preparing = json!({"request":input,"paths":{"workspace":env.workspace,"configuration":config,"repository":repository},
            "binding":null,"grant":null,"phase":"preparing","operations":{},"outcome":null,"cleanup_confirmed":false});
        std::fs::write(
            state.join("activation.json"),
            serde_json::to_vec(&preparing).unwrap(),
        )
        .unwrap();
        let output = run(
            command(&env, &state, &env.workspace, &config, &repository),
            &input,
        )
        .await;
        let result = terminal(&output);
        assert_eq!(
            result["status"],
            "completed",
            "{result}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let replay = run(
            command(&env, &state, &env.workspace, &config, &repository),
            &input,
        )
        .await;
        assert_eq!(terminal(&replay), result);
        assert_eq!(calls.load(Ordering::SeqCst), index + 1);
        let record: Value =
            serde_json::from_slice(&std::fs::read(state.join("activation.json")).unwrap()).unwrap();
        assert_eq!(record["cleanup_confirmed"], true);
        let identity = events(&output)
            .into_iter()
            .find(|e| e["type"] == "session_ready")
            .unwrap()["binding"]["identity"]
            .clone();
        input["activationId"] = json!(Uuid::new_v4());
        input["start"] = json!({"kind":"resume","identity":identity,"revision":result["checkpoint"]["revision"]});
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activation_publication_replay_never_certifies_an_unconfirmed_environment() {
    use maka_event_log::checkpoints::{
        execution::{ExecutionAuthority, Grant, Status},
        repository::files::FileRepository,
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let mock = start_mock_ai(move |_, _| {
        counted.fetch_add(1, Ordering::SeqCst);
        TurnPlan::new()
            .push_text("durable publication")
            .finish(FinishReason::Stop)
    })
    .await;
    let mut env = TestEnv::new();
    let config = env.init_root("config", &mock.base_url(), "danger-full-access");
    let repository = env.base_dir().join("repository");
    let state = env.base_dir().join("original-worker");
    let input = request();
    let output = run(
        command(&env, &state, &env.workspace, &config, &repository),
        &input,
    )
    .await;
    let result = terminal(&output);
    assert_eq!(result["status"], "completed");
    // Retain the real publication, but reconstruct the crash boundary before
    // stop acknowledgement / terminal journal persistence. No new Host owns it.
    let journal_path = state.join("activation.json");
    let mut record: Value = serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
    record["outcome"] = Value::Null;
    record["cleanup_confirmed"] = json!(false);
    record["operations"]["publishCheckpoint"]["result"] = Value::Null;
    record["phase"] = json!("publication_prepared");
    let journal = serde_json::to_vec(&record).unwrap();
    std::fs::write(&journal_path, &journal).unwrap();
    let grant: Grant = serde_json::from_value(record["grant"].clone()).unwrap();
    let database = rusqlite::Connection::open(repository.join("repository.sqlite")).unwrap();
    let authority = FileRepository::open(&repository).unwrap();
    for expires in [i64::MAX, 1] {
        database.execute("UPDATE checkpoint_executions SET state='active',expires_at=? WHERE activation_id=?", rusqlite::params![expires,grant.activation.to_string()]).unwrap();
        let replay = run(
            command(&env, &state, &env.workspace, &config, &repository),
            &input,
        )
        .await;
        assert_eq!(
            terminal(&replay),
            json!({"status":"blocked","reason":"cleanup_unconfirmed","checkpoint":result["checkpoint"]})
        );
        assert_ne!(
            authority.observe(Arc::new(grant.clone())).await.unwrap(),
            Status::Stopped
        );
        assert_eq!(std::fs::read(&journal_path).unwrap(), journal);
    }
    let identity = record["binding"]["identity"].clone();
    let mut successor = input.clone();
    successor["activationId"] = json!(Uuid::new_v4());
    successor["start"] =
        json!({"kind":"resume","identity":identity,"revision":result["checkpoint"]["revision"]});
    let competing = run(
        command(
            &env,
            &env.base_dir().join("successor"),
            &env.workspace,
            &config,
            &repository,
        ),
        &successor,
    )
    .await;
    assert_eq!(
        terminal(&competing),
        json!({"status":"blocked","reason":"execution_busy"})
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // Stop evidence from the original environment restores completed observation.
    database
        .execute(
            "UPDATE checkpoint_executions SET state='stopped' WHERE activation_id=?",
            [grant.activation.to_string()],
        )
        .unwrap();
    let stopped = run(
        command(&env, &state, &env.workspace, &config, &repository),
        &input,
    )
    .await;
    assert_eq!(terminal(&stopped), result);
}

fn git(dir: &Path, args: &[&str]) -> String {
    let result = std::process::Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "--no-optional-locks",
            "-c",
            "user.name=Source",
            "-c",
            "user.email=source@example.org",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "{args:?}: {result:?}");
    String::from_utf8(result.stdout).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activation_reports_local_git_attributes_as_a_permanent_rejection() {
    let mock = start_mock_ai(|_, _| {
        TurnPlan::new()
            .push_text("ready")
            .with_usage(Usage::new(100, 20))
            .finish(FinishReason::Stop)
    })
    .await;
    let mut env = TestEnv::new();
    let config = env.init_root("config", &mock.base_url(), "danger-full-access");
    let source = env.base_dir().join("project");
    std::fs::create_dir(&source).unwrap();
    git(&source, &["init", "--template=", "-b", "main"]);
    std::fs::write(source.join("proof"), "tracked").unwrap();
    git(&source, &["add", "proof"]);
    git(&source, &["commit", "-m", "base"]);
    std::fs::create_dir_all(source.join(".git/info")).unwrap();
    std::fs::write(source.join(".git/info/attributes"), "proof text").unwrap();
    let mut input = request();
    input["includeGit"] = json!(true);
    let output = run(
        command(
            &env,
            &env.base_dir().join("state"),
            &source,
            &config,
            &env.base_dir().join("repository"),
        ),
        &input,
    )
    .await;
    assert_eq!(
        terminal(&output),
        json!({"status":"fatal_failure","reason":"git_checkpoint_attributes_unsupported"})
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activation_preserves_git_staging_and_republishes_a_local_commit() {
    use std::fs;
    let calls = AtomicUsize::new(0);
    let mock = start_mock_ai(move |_, _| {
        if calls.fetch_add(1, Ordering::SeqCst) == 1 {
            let command = concat!(
                "set -e; git status --porcelain=v1 -uall >.git/status; ",
                "git diff --binary >.git/working; git diff --cached --binary >.git/staged; ",
                "git -c user.name=Target -c user.email=target@example.org commit -m continued",
            );
            let code = format!(
                "text(await tools.Shell({{command:{command:?},login:false,title:'Commit staged changes'}}));"
            );
            return TurnPlan::new()
                .push_tool_call("git-commit", "exec", json!({"code":code,"yield_time_ms":15000}))
                .finish(FinishReason::ToolCalls);
        }
        TurnPlan::new()
            .push_text("ready")
            .with_usage(Usage::new(100, 20))
            .finish(FinishReason::Stop)
    })
    .await;
    let mut env = TestEnv::new();
    let config = env.init_root("config", &mock.base_url(), "danger-full-access");
    let repository = env.base_dir().join("repository");
    let source = env.base_dir().join("project-0");
    fs::create_dir(&source).unwrap();
    git(&source, &["init", "--template=", "-b", "main"]);
    git(&source, &["config", "core.filemode", "false"]);
    git(&source, &["config", "core.autocrlf", "true"]);
    fs::write(source.join("clean-crlf"), b"unchanged\r\n").unwrap();
    git(&source, &["add", "clean-crlf"]);
    let file = "lib.rs";
    fs::write(source.join(file), "fn original() {}\n").unwrap();
    fs::write(source.join("deleted"), "remove me").unwrap();
    fs::write(source.join("renamed"), "move me").unwrap();
    fs::write(source.join("ignored"), "tracked despite ignore rules").unwrap();
    fs::write(source.join(".gitignore"), "ignored\n").unwrap();
    git(
        &source,
        &[
            "add",
            "-f",
            file,
            "deleted",
            "renamed",
            "ignored",
            ".gitignore",
        ],
    );
    git(&source, &["commit", "-m", "base"]);
    git(&source, &["checkout", "-b", "topic/local"]);
    git(&source, &["commit", "--allow-empty", "-m", "unpushed"]);
    git(&source, &["tag", "saved"]);
    git(
        &source,
        &[
            "config",
            "remote.origin.url",
            "https://user:fixture-password@example.org/team/project.git?token=fixture",
        ],
    );
    git(
        &source,
        &[
            "config",
            "remote.team/origin.url",
            "git@example.org:relative/project.git",
        ],
    );
    git(&source, &["config", "user.signingkey", "private-identity"]);
    fs::create_dir_all(source.join(".git/hooks")).unwrap();
    fs::write(source.join(".git/hooks/pre-commit"), "exit 1").unwrap();
    fs::write(source.join(file), "fn staged() {}\n").unwrap();
    git(&source, &["add", file]);
    git(&source, &["mv", "renamed", "moved"]);
    fs::write(source.join(file), "fn working() {}\n").unwrap();
    fs::remove_file(source.join("deleted")).unwrap();
    fs::write(source.join("notes.txt"), "untouched").unwrap();
    let saved = git(&source, &["rev-parse", "HEAD"]);
    let changes = [
        (
            "status",
            git(&source, &["status", "--porcelain=v1", "-uall"]),
        ),
        ("staged", git(&source, &["diff", "--cached", "--binary"])),
        ("working", git(&source, &["diff", "--binary"])),
    ];
    let mut input = request();
    input["includeGit"] = json!(true);
    input["tools"] = json!(["Shell"]);
    input["ceiling"]["tools"] = input["tools"].clone();
    let mut next = String::new();
    for n in 0..3 {
        let state = env.base_dir().join(format!("state-{n}"));
        let parent = env.base_dir().join(format!("project-{n}"));
        fs::create_dir_all(&parent).unwrap();
        let output = run(command(&env, &state, &parent, &config, &repository), &input).await;
        let outcome = terminal(&output);
        assert_eq!(
            outcome["status"],
            "completed",
            "worker {n}: {outcome} {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let identity = events(&output)
            .into_iter()
            .find(|e| e["type"] == "session_ready")
            .unwrap()["binding"]["identity"]
            .clone();
        input["activationId"] = json!(Uuid::new_v4());
        input["start"] = json!({"kind":"resume","identity":identity,"revision":outcome["checkpoint"]["revision"]});
        if n > 0 {
            let path = fs::read_dir(&parent)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            if n == 1 {
                for (name, expected) in &changes {
                    assert_eq!(
                        &fs::read_to_string(path.join(".git").join(name)).unwrap(),
                        expected
                    );
                }
                next = git(&path, &["rev-parse", "HEAD"]);
                assert_ne!(next, saved);
            }
            assert_eq!(git(&path, &["rev-parse", "HEAD"]), next);
            assert_eq!(git(&path, &["rev-parse", "HEAD^"]), saved);
            assert_eq!(git(&path, &["rev-parse", "saved"]), saved);
            assert_eq!(git(&path, &["branch", "--show-current"]), "topic/local\n");
            assert_eq!(
                git(&path, &["show", &format!("HEAD:{file}")]),
                "fn staged() {}\n"
            );
            assert_eq!(git(&path, &["diff", "--binary"]), changes[2].1);
            assert_eq!(git(&path, &["log", "-1", "--format=%an"]), "Target\n");
            assert_eq!(
                fs::read_to_string(path.join("notes.txt")).unwrap(),
                "untouched"
            );
            assert_eq!(
                git(&path, &["config", "--local", "core.filemode"]),
                "false\n"
            );
            assert_eq!(
                git(&path, &["config", "--local", "core.autocrlf"]),
                "true\n"
            );
            assert!(!path.join(".git/hooks/pre-commit").exists());
            let settings = fs::read_to_string(path.join(".git/config")).unwrap();
            assert!(settings.contains("https://example.org/team/project.git"));
            assert_eq!(
                git(&path, &["remote", "get-url", "team/origin"]),
                "git@example.org:relative/project.git\n"
            );
            assert!(!settings.contains("fixture") && !settings.contains("private-identity"));
        }
        fs::remove_dir_all(state).unwrap();
        fs::remove_dir_all(parent).unwrap();
    }
    input.as_object_mut().unwrap().remove("includeGit");
    let parent = env.base_dir().join("omitted");
    fs::create_dir(&parent).unwrap();
    let output = run(
        command(
            &env,
            &env.base_dir().join("state-omitted"),
            &parent,
            &config,
            &repository,
        ),
        &input,
    )
    .await;
    assert!(fs::read_dir(&parent).unwrap().next().is_none());
    assert_eq!(
        terminal(&output)["reason"],
        "git_checkpoint_requires_include_git"
    );
    assert!(
        !events(&output)
            .iter()
            .any(|event| event["type"] == "session_ready")
    );
}
