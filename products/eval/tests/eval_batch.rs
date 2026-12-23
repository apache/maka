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

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Output, Stdio};
use std::time::{Duration, Instant};

struct TestEnv {
    _root: tempfile::TempDir,
    bundle: PathBuf,
    tasks_dir: PathBuf,
    tmp: PathBuf,
}

impl TestEnv {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        let base = std::fs::canonicalize(root.path()).unwrap_or_else(|_| root.path().to_path_buf());
        let (bundle, tasks_dir, tmp) = (base.join("bundle"), base.join("tasks"), base.join("t"));
        for dir in [&bundle, &tasks_dir, &tmp] {
            std::fs::create_dir_all(dir).unwrap();
        }
        for bin in ["maka", "maka-python-worker", "maka-eval"] {
            std::fs::write(bundle.join(bin), b"").unwrap();
        }
        Self {
            _root: root,
            bundle,
            tasks_dir,
            tmp,
        }
    }

    fn task(&self, parent: &Path, name: &str, timeout_sec: Option<f64>) -> PathBuf {
        let dir = parent.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let mut toml = format!("[task]\nname = \"{name}\"\n");
        if let Some(secs) = timeout_sec {
            toml.push_str(&format!("[agent]\ntimeout_sec = {secs}\n"));
        }
        std::fs::write(dir.join("task.toml"), toml).unwrap();
        dir
    }

    fn subjects(&self, subjects: Value) -> PathBuf {
        let path = self.tmp.join("subjects.json");
        std::fs::write(&path, subjects.to_string()).unwrap();
        path
    }

    fn harbor_batch(&self, out: &Path, harbor: &Path, args: &[&str]) -> Output {
        self.cmd(out, args)
            .arg("--harbor-bin")
            .arg(harbor)
            .output()
            .unwrap()
    }

    fn run_matrix(&self, out: &Path, harbor: &Path, subjects: &Path, extra: &[&str]) -> Output {
        let args = [
            "--subjects-file",
            subjects.to_str().unwrap(),
            "--tasks-dir",
            self.tasks_dir.to_str().unwrap(),
        ];
        self.harbor_batch(out, harbor, &[&args[..], extra].concat())
    }

    fn cmd(&self, out_dir: &Path, args: &[&str]) -> StdCommand {
        let bin = std::env::var_os("CARGO_BIN_EXE_maka-eval")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_maka-eval")));
        let mut cmd = StdCommand::new(bin);
        cmd.env("EVAL_API_KEY", "sk-secret-api-key")
            .env("JUDGE_KEY", "sk-judge-secret")
            .args(["batch", "--out", out_dir.to_str().unwrap()])
            .args(args);
        cmd
    }

    fn run(&self, out_dir: &Path, args: &[&str]) -> Output {
        self.cmd(out_dir, args)
            .output()
            .expect("execute maka-eval batch")
    }

    fn single_cmd(&self, out_dir: &Path, args: &[&str]) -> StdCommand {
        let mut full = vec![
            "--bundle-dir",
            self.bundle.to_str().unwrap(),
            "--provider",
            "deepseek",
            "--model",
            "deepseek-chat",
            "--api-key-env",
            "EVAL_API_KEY",
        ];
        full.extend_from_slice(args);
        self.cmd(out_dir, &full)
    }

    fn fake_harbor(&self, behavior: Value) -> (PathBuf, PathBuf, PathBuf) {
        let dir = self.tmp.join("hb");
        std::fs::create_dir_all(&dir).unwrap();
        let (behavior_path, log_path, mjs) = (
            dir.join("b.json"),
            dir.join("inv.jsonl"),
            dir.join("hb.mjs"),
        );
        std::fs::write(&behavior_path, serde_json::to_vec(&behavior).unwrap()).unwrap();
        let script = format!(
            r#"#!/usr/bin/env node
import {{ appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync }} from "node:fs";
import {{ basename, join }} from "node:path";
const args = process.argv.slice(2);
if (args[0] !== "run") process.exit(2);
let cfgPath, verifierEnv = [];
for (let i = 1; i < args.length; i++) {{
  if (args[i] === "-c" && i + 1 < args.length) cfgPath = args[++i];
  else if (args[i] === "--verifier-env" && i + 1 < args.length) verifierEnv.push(args[++i]);
  else process.exit(2);
}}
const cfg = JSON.parse(readFileSync(cfgPath, "utf8"));
const task = basename(cfg.tasks[0].path), agent = cfg.agents[0], kw = agent.kwargs;
const behavior = JSON.parse(readFileSync({}, "utf8"));
const rule = behavior[task]?.[agent.name] ?? behavior[agent.name] ?? behavior[`${{task}}|${{kw.thinking_level ?? "none"}}|${{kw.model_id}}`] ?? behavior["*"];
if (!rule) process.exit(3);
appendFileSync({}, JSON.stringify({{ task, agent: agent.name, thinkingLevel: kw.thinking_level ?? null, timeoutMs: kw.timeout_ms ?? null, verifierEnv }}) + "\n");
if (rule.concurrentPeers) {{
  const log = {};
  const buf = new Int32Array(new SharedArrayBuffer(4));
  for (let i = 0; readFileSync(log, "utf8").trim().split("\n").length < rule.concurrentPeers; i++) {{
    if (i === 500) process.exit(4);
    Atomics.wait(buf, 0, 0, 20);
  }}
}}
if (rule.startedFile) writeFileSync(rule.startedFile, String(process.pid));
if (rule.releaseFile) {{
  const buf = new Int32Array(new SharedArrayBuffer(4));
  for (let i = 0; i < 500 && !existsSync(rule.releaseFile); i++) Atomics.wait(buf, 0, 0, 20);
  if (!existsSync(rule.releaseFile)) process.exit(4);
}}
if (rule.trialResult) {{
  const tDir = join(cfg.jobs_dir, cfg.job_name, "trial-0"), mDir = join(tDir, "agent", "maka");
  mkdirSync(mDir, {{ recursive: true }});
  if (rule.guestResult) writeFileSync(join(mDir, "guest-result.json"), JSON.stringify(rule.guestResult));
  if (!rule.omitTranscript && !agent.name) writeFileSync(join(mDir, "transcript.json"), "{{}}\n");
  if (rule.trajectoryText !== undefined) writeFileSync(join(tDir, "agent", "trajectory.json"), rule.trajectoryText);
  else if (rule.trajectory) writeFileSync(join(tDir, "agent", "trajectory.json"), JSON.stringify(rule.trajectory));
  writeFileSync(join(tDir, "result.json"), JSON.stringify(rule.trialResult));
}}
process.exit(rule.exitCode ?? 0);
"#,
            serde_json::to_string(&behavior_path).unwrap(),
            serde_json::to_string(&log_path).unwrap(),
            serde_json::to_string(&log_path).unwrap(),
        );
        std::fs::write(&mjs, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&mjs, std::fs::Permissions::from_mode(0o755)).unwrap();
            (mjs, behavior_path, log_path)
        }
        #[cfg(windows)]
        {
            let cmd = dir.join("hb.cmd");
            std::fs::write(&cmd, "@node \"%~dp0hb.mjs\" %*\r\n").unwrap();
            (cmd, behavior_path, log_path)
        }
    }
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn read_invocations(path: &Path) -> Vec<Value> {
    if !path.is_file() {
        return Vec::new();
    }
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn harbor_subject(agent: &str) -> Value {
    json!({"id": "default", "kind": "harbor", "agent": agent,
        "provider": "deepseek", "modelId": "deepseek-flash"})
}

fn assert_success(output: Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn phase(second: u64, ms: u64) -> Value {
    json!({
        "started_at": format!("2026-12-20T00:00:{second:02}Z"),
        "finished_at": format!("2026-12-20T00:00:{second:02}.{ms:03}Z")
    })
}

fn tool_totals(calls: u64) -> Value {
    json!({"calls": calls, "success": calls, "error": 0, "unknown": 0, "rejected": 0,
        "durationMs": calls as f64 * 50.0, "meanLatencyMs": 50.0})
}

fn evidence(input: u64, output: u64, known_usd: f64, unvalued: u64, unpriced: u64) -> Value {
    json!({
        "stepsObserved": 2,
        "execution": { "sessionId": "s1", "turnId": "t1", "runId": "00000000-0000-0000-0000-000000000001", "highWater": 10, "state": { "kind": "completed" } },
        "hostUsage": {
            "through": { "schemaVersion": 1, "stateDomain": "usage", "sequence": 1, "auxiliarySequence": 0, "cellSequence": 0, "queryDigest": "d0" },
            "summary": {
                "models": {
                    "calls": 2, "success": 2, "error": 0, "aborted": 0, "unknown": 0, "durationMs": 200.0,
                    "input": { "known": input, "missing": 0 }, "output": { "known": output, "missing": 0 },
                    "cacheRead": { "known": 0, "missing": 0 }, "cacheWrite": { "known": 0, "missing": 0 }, "reasoning": { "known": 0, "missing": 0 },
                    "cost": { "knownUsd": known_usd, "unvalued": unvalued, "unpriced": unpriced }
                },
                "tools": tool_totals(1),
                "byProvider": [], "byModel": [], "byTool": [], "pending": { "models": 0, "tools": 0 }
            }
        }
    })
}

fn scored_rule(
    reward: f64,
    input: u64,
    output: u64,
    metering: Value,
    known_usd: f64,
    unvalued: u64,
    unpriced: u64,
) -> Value {
    json!({
        "guestResult": { "completed": { "evidence": evidence(input, output, known_usd, unvalued, unpriced), "settlement": { "metering": metering, "inputTokens": input, "cacheTokens": 0, "outputTokens": output } } },
        "trialResult": { "verifier_result": { "rewards": { "reward": reward } }, "exception_info": Value::Null }
    })
}

#[test]
fn batch_matrix_resume_retry_and_paired_report() {
    let env = TestEnv::new();
    env.task(&env.tasks_dir, "task-a", Some(12.0));
    env.task(&env.tasks_dir, "task-b", Some(25.0));
    let subjects = env.tmp.join("subjects.json");
    std::fs::write(
        &subjects,
        serde_json::to_vec(&json!([
            { "id": "base", "bundleDir": env.bundle, "provider": "deepseek", "model": "deepseek-chat", "apiKeyEnv": "EVAL_API_KEY", "thinkingLevel": "low" },
            { "id": "cand", "bundleDir": env.bundle, "provider": "deepseek", "modelId": "deepseek-chat", "apiKeyEnv": "EVAL_API_KEY", "thinkingLevel": "high" }
        ]))
        .unwrap(),
    )
    .unwrap();
    let mut legacy_stopped = evidence(100, 20, 0.01, 0, 0);
    legacy_stopped["hostUsage"]["summary"]["tools"] = tool_totals(4);
    let mut legacy_completed = scored_rule(1.0, 100, 20, json!({ "complete": {} }), 0.012, 1, 1);
    legacy_completed["guestResult"]["completed"]["evidence"]["hostUsage"]["summary"]["tools"] =
        tool_totals(4);
    let mut candidate = scored_rule(
        1.0,
        150,
        30,
        json!({ "complete": { "costUsd": 0.03 } }),
        0.03,
        0,
        0,
    );
    let add_candidate_tools = |rule: &mut Value| {
        let evidence = &mut rule["guestResult"]["completed"]["evidence"];
        evidence["cellTools"] = json!({"totals": tool_totals(3), "byTool": []});
        evidence["hostUsage"]["summary"]["byTool"] =
            json!([{"name": "exec", "totals": tool_totals(1)}]);
    };
    add_candidate_tools(&mut candidate);
    let (harbor_bin, behavior_path, log_path) = env.fake_harbor(json!({
        "task-a|low|deepseek-chat": {
            "guestResult": { "subjectStopped": { "stopReason": "max_steps", "evidence": legacy_stopped, "settlement": { "metering": { "complete": { "costUsd": 0.01 } }, "inputTokens": 100, "cacheTokens": 0, "outputTokens": 20 } } },
            "trialResult": { "verifier_result": { "rewards": { "reward": 0.0 } }, "exception_info": Value::Null }
        },
        "task-a|high|deepseek-chat": candidate,
        "task-b|low|deepseek-chat": legacy_completed,
        "task-b|high|deepseek-chat": {
            "guestResult": { "infraFailed": { "infraError": "container OOM", "evidence": evidence(999, 999, 9.99, 0, 0) } },
            "trialResult": { "verifier_result": Value::Null, "exception_info": { "exception_type": "MakaInfraError", "message": "oom" } },
            "omitTranscript": true, "exitCode": 1
        }
    }));

    let out_dir = env.tmp.join("matrix-out");
    let hb = harbor_bin.to_str().unwrap();
    let initial = env.run(
        &out_dir,
        &[
            "--tasks-dir",
            env.tasks_dir.to_str().unwrap(),
            "--subjects-file",
            subjects.to_str().unwrap(),
            "--verifier-env",
            "JUDGE_KEY",
            "--harbor-bin",
            hb,
            "--concurrency",
            "2",
        ],
    );
    assert!(!initial.status.success());
    let invs = read_invocations(&log_path);
    assert_eq!(invs.len(), 4);
    assert!(
        invs.iter()
            .all(|v| v["verifierEnv"] == json!(["JUDGE_KEY=${JUDGE_KEY}"])
                && ((v["task"] == "task-a" && v["timeoutMs"] == 12_000)
                    || (v["task"] == "task-b" && v["timeoutMs"] == 25_000)))
    );

    let stopped_cell = read_json(&out_dir.join("cells/task-a/base/r1/cell.json"));
    assert_eq!(stopped_cell["outcome"]["status"], "scored");
    assert_eq!(stopped_cell["outcome"]["guestStatus"], "subjectStopped");
    assert_eq!(stopped_cell["outcome"]["stopReason"], "max_steps");

    assert_eq!(stopped_cell["outcome"]["toolScope"], "all");
    assert_eq!(stopped_cell["outcome"]["tools"]["calls"], 4);
    assert!(stopped_cell["outcome"].get("cellTools").is_none());
    let candidate_cell = read_json(&out_dir.join("cells/task-a/cand/r1/cell.json"));
    assert_eq!(candidate_cell["outcome"]["toolScope"], "provider");
    assert_eq!(candidate_cell["outcome"]["tools"]["calls"], 1);
    assert_eq!(candidate_cell["outcome"]["cellTools"]["calls"], 3);

    let s1 = read_json(&out_dir.join("summary.json"));
    assert_eq!(s1["subjects"][0]["toolScope"], "all");
    assert_eq!(s1["subjects"][0]["totalToolCalls"], 8);
    let baseline = &s1["subjects"][0];
    assert_eq!(baseline.get("providerToolCalls"), Some(&Value::Null));
    assert_eq!(baseline.get("cellToolCalls"), Some(&Value::Null));
    assert_eq!(s1["subjects"][1]["toolScope"], "provider");
    assert_eq!(s1["subjects"][1]["providerToolCalls"], 1);
    assert_eq!(s1["subjects"][1]["cellToolCalls"], 3);
    assert_eq!(s1["subjects"][0]["meanReward"], 0.5);
    assert_eq!(s1["subjects"][0]["unpricedTrials"], 1);
    assert_eq!(s1["subjects"][0].get("completeCostUsd"), Some(&Value::Null));
    assert!((s1["subjects"][0]["knownCostUsd"].as_f64().unwrap() - 0.022).abs() < 1e-12);
    assert_eq!(s1["subjects"][1]["scoredTrials"], 1);
    assert_eq!(s1["subjects"][1]["infraFailedTrials"], 1);
    assert_eq!(s1["subjects"][1]["meanReward"], 1.0);
    assert!((s1["subjects"][1]["completeCostUsd"].as_f64().unwrap() - 0.03).abs() < 1e-12);
    assert!(
        std::fs::read_to_string(out_dir.join("paired.csv"))
            .unwrap()
            .contains("base,cand,task-b,1,uncomparable,scored,infra_failed,1,,")
    );

    let legacy_path = out_dir.join("cells/task-b/base/r1/cell.json");
    let mut legacy_cell = read_json(&legacy_path);
    legacy_cell["outcome"]
        .as_object_mut()
        .unwrap()
        .remove("toolScope")
        .unwrap();
    std::fs::write(legacy_path, serde_json::to_vec(&legacy_cell).unwrap()).unwrap();

    let mut updated = read_json(&behavior_path);
    let stopped_evidence =
        &mut updated["task-a|low|deepseek-chat"]["guestResult"]["subjectStopped"]["evidence"];
    stopped_evidence["hostUsage"]["summary"]["tools"] = tool_totals(1);
    stopped_evidence["cellTools"] = json!({"totals": tool_totals(3), "byTool": []});
    std::fs::write(&behavior_path, serde_json::to_vec(&updated).unwrap()).unwrap();
    let plan_path = out_dir.join("plan.json");
    let mut old_plan = read_json(&plan_path);
    for subject in old_plan["subjects"].as_array_mut().unwrap() {
        subject.as_object_mut().unwrap().remove("kind");
    }
    std::fs::write(plan_path, old_plan.to_string()).unwrap();
    std::fs::remove_file(&log_path).unwrap();
    std::fs::remove_file(out_dir.join("cells/task-a/base/r1/cell.json")).unwrap();
    assert!(
        !env.run(&out_dir, &["--harbor-bin", hb, "--resume"])
            .status
            .success()
    );
    let resumed_invs = read_invocations(&log_path);
    assert_eq!(resumed_invs.len(), 1);
    assert_eq!(resumed_invs[0]["task"], "task-a");
    assert_eq!(
        resumed_invs[0]["verifierEnv"],
        json!(["JUDGE_KEY=${JUDGE_KEY}"])
    );

    // Flip infra_failed cell to lower_bound scored and run --retry-infra.
    let mut recovered_candidate = scored_rule(1.0, 110, 25, json!("lower_bound"), 0.015, 0, 0);
    add_candidate_tools(&mut recovered_candidate);
    updated["task-b|high|deepseek-chat"] = recovered_candidate;
    std::fs::write(&behavior_path, serde_json::to_vec(&updated).unwrap()).unwrap();
    std::fs::remove_file(&log_path).unwrap();
    let retried = env.run(&out_dir, &["--harbor-bin", hb, "--retry-infra"]);
    assert!(
        retried.status.success(),
        "{}",
        String::from_utf8_lossy(&retried.stderr)
    );
    let retry_invs = read_invocations(&log_path);
    assert_eq!(retry_invs.len(), 1);
    assert_eq!(retry_invs[0]["task"], "task-b");
    assert_eq!(
        read_json(&out_dir.join("cells/task-b/cand/r1/cell.json"))["attempt"],
        2
    );

    let s2 = read_json(&out_dir.join("summary.json"));
    assert_eq!(s2["subjects"][0]["toolScope"], "mixed");
    assert_eq!(s2["subjects"][0]["totalToolCalls"], 5);
    let baseline = &s2["subjects"][0];
    assert_eq!(baseline.get("providerToolCalls"), Some(&Value::Null));
    assert_eq!(baseline.get("cellToolCalls"), Some(&Value::Null));
    assert_eq!(s2["subjects"][1]["toolScope"], "provider");
    assert_eq!(s2["subjects"][1]["providerToolCalls"], 2);
    assert_eq!(s2["subjects"][1]["cellToolCalls"], 6);
    assert_eq!(s2["subjects"][1]["lowerBoundTrials"], 1);
    assert_eq!(s2["subjects"][1].get("completeCostUsd"), Some(&Value::Null));
    assert!((s2["subjects"][1]["knownCostUsd"].as_f64().unwrap() - 0.045).abs() < 1e-12);
    let csv = std::fs::read_to_string(out_dir.join("paired.csv")).unwrap();
    assert!(csv.contains("base,cand,task-a,1,win,scored,scored,0,1,0.01,0.03,"));
    assert!(csv.contains("base,cand,task-b,1,tie,scored,scored,1,1,,,"));

    assert_eq!(s2["subjects"][1]["byTool"][0]["totals"]["calls"], 2);
    let path = out_dir.join("cells/task-a/cand/r1/cell.json");
    let mut legacy = read_json(&path);
    let outcome = legacy["outcome"].as_object_mut().unwrap();
    assert!(outcome.remove("byTool").is_some());
    std::fs::write(path, legacy.to_string()).unwrap();
    assert_success(env.harbor_batch(&out_dir, &harbor_bin, &["--resume"]));
    let summary = read_json(&out_dir.join("summary.json"));
    let candidate = &summary["subjects"][1];
    assert_eq!(candidate["toolScope"], "provider");
    assert_eq!(candidate["totalToolCalls"], 2);
    assert!(candidate.get("byTool").is_none());
    assert_eq!(read_invocations(&log_path).len(), 1);
}

#[test]
fn batch_single_subject_and_data_safety() {
    let env = TestEnv::new();
    let task_ok = env.task(&env.tasks_dir, "task-ok", None);
    env.task(&env.tasks_dir, "task-2", None);
    let ok_rule = scored_rule(
        1.0,
        50,
        10,
        json!({ "complete": { "costUsd": 0.005 } }),
        0.005,
        0,
        0,
    );
    let (harbor_bin, behavior_path, log_path) = env.fake_harbor(json!({ "*": ok_rule.clone() }));
    let hb = harbor_bin.to_str().unwrap();

    // Flat single-subject CLI sweep with --repeats 2 omits paired.csv.
    let single_out = env.tmp.join("single-out");
    let sweep = env
        .single_cmd(
            &single_out,
            &[
                "--tasks-dir",
                env.tasks_dir.to_str().unwrap(),
                "--harbor-bin",
                hb,
                "--repeats",
                "2",
                "--concurrency",
                "2",
            ],
        )
        .output()
        .expect("execute maka-eval batch");
    assert!(
        sweep.status.success(),
        "{}",
        String::from_utf8_lossy(&sweep.stderr)
    );
    assert_eq!(read_invocations(&log_path).len(), 4);
    assert_eq!(
        read_json(&single_out.join("summary.json"))["subjects"][0]["subject"],
        "default"
    );
    assert!(!single_out.join("paired.csv").exists());

    // Refuse overwriting an existing batch run and fail closed on corrupt cell.json.
    let overwrite = env
        .single_cmd(&single_out, &["--task", task_ok.to_str().unwrap()])
        .output()
        .expect("execute maka-eval batch");
    assert!(String::from_utf8_lossy(&overwrite.stderr).contains("already contains plan.json"));

    std::fs::write(
        single_out.join("cells/task-ok/default/r1/cell.json"),
        b"{corrupt",
    )
    .unwrap();
    assert!(
        String::from_utf8_lossy(&env.run(&single_out, &["--resume"]).stderr)
            .contains("corrupt cell record")
    );

    // Validate api_key_env without echoing literal secrets or accepting ALL_PROXY.
    let never_harbor = env.tmp.join("never-called");
    for (key, expected_err, leaked) in [
        (
            "sk-literal-leak-secret",
            "invalid api-key-env",
            Some("sk-literal-leak-secret"),
        ),
        ("ALL_PROXY", "stripped by maka-eval", None),
    ] {
        let out_dir = env.tmp.join(format!("bad-key-{key}"));
        let out = env
            .cmd(
                &out_dir,
                &[
                    "--bundle-dir",
                    env.bundle.to_str().unwrap(),
                    "--provider",
                    "deepseek",
                    "--model",
                    "deepseek-chat",
                    "--api-key-env",
                    key,
                    "--task",
                    task_ok.to_str().unwrap(),
                    "--harbor-bin",
                    never_harbor.to_str().unwrap(),
                ],
            )
            .env("ALL_PROXY", "http://127.0.0.1:8080")
            .output()
            .expect("execute maka-eval batch");
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(expected_err), "{stderr}");
        if let Some(secret) = leaked {
            assert!(!stderr.contains(secret), "{stderr}");
        }
        assert!(!out_dir.exists());
    }

    // Host spawn failure leaves cells pending (never infra_failed); post-spawn missing result.json becomes infra_failed.
    let spawn_out = env.tmp.join("spawn-out");
    let spawn_fail = env
        .single_cmd(
            &spawn_out,
            &[
                "--tasks-dir",
                env.tasks_dir.to_str().unwrap(),
                "--harbor-bin",
                env.tmp.join("missing-harbor").to_str().unwrap(),
            ],
        )
        .output()
        .expect("execute maka-eval batch");
    assert!(!spawn_fail.status.success());
    assert!(String::from_utf8_lossy(&spawn_fail.stderr).contains("failed to spawn"));
    let spawn_summary = read_json(&spawn_out.join("summary.json"));
    let pending_subject = &spawn_summary["subjects"][0];
    for field in ["toolScope", "providerToolCalls", "cellToolCalls"] {
        assert_eq!(pending_subject.get(field), Some(&Value::Null));
    }
    assert_eq!(spawn_summary["subjects"][0]["pendingTrials"], 2);
    assert_eq!(spawn_summary["subjects"][0]["infraFailedTrials"], 0);

    std::fs::write(
        &behavior_path,
        serde_json::to_vec(&json!({
            "task-2|none|deepseek-chat": { "exitCode": 1 },
            "*": ok_rule.clone()
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(
        !env.run(&spawn_out, &["--harbor-bin", hb, "--resume"])
            .status
            .success()
    );
    let ok_cell = read_json(&spawn_out.join("cells/task-ok/default/r1/cell.json"));
    assert_eq!(ok_cell["attempt"], 1);
    assert_eq!(ok_cell["outcome"]["status"], "scored");
    let missing_result_cell = read_json(&spawn_out.join("cells/task-2/default/r1/cell.json"));
    assert_eq!(missing_result_cell["attempt"], 1);
    assert_eq!(missing_result_cell["outcome"]["status"], "infra_failed");
    assert!(
        missing_result_cell["outcome"]["error"]
            .as_str()
            .unwrap()
            .contains("without producing a trial result.json")
    );

    // Reject unknown keys in --subjects-file before invoking Harbor or creating --out.
    let bad_subjects = env.tmp.join("bad-subjects.json");
    std::fs::write(
        &bad_subjects,
        serde_json::to_vec(&json!([{
            "id": "bad", "bundleDir": env.bundle, "provider": "deepseek",
            "model": "deepseek-chat", "apiKeyEnv": "EVAL_API_KEY", "sandbox_mode": "read-only"
        }]))
        .unwrap(),
    )
    .unwrap();
    let bad_out = env.tmp.join("bad-subjects-out");
    let bad = env.run(
        &bad_out,
        &[
            "--task",
            task_ok.to_str().unwrap(),
            "--subjects-file",
            bad_subjects.to_str().unwrap(),
            "--harbor-bin",
            never_harbor.to_str().unwrap(),
        ],
    );
    assert!(!bad.status.success());
    let bad_stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(
        bad_stderr.contains("unknown field") && bad_stderr.contains("sandbox_mode"),
        "{bad_stderr}"
    );
    assert!(!bad_out.exists());

    // Reject concurrent --resume while another batch writer holds the output directory lock.
    let (started, release) = (env.tmp.join("started"), env.tmp.join("release"));
    let mut gated = ok_rule;
    gated["startedFile"] = json!(started);
    gated["releaseFile"] = json!(release);
    std::fs::write(
        &behavior_path,
        serde_json::to_vec(&json!({ "*": gated })).unwrap(),
    )
    .unwrap();
    std::fs::remove_file(&log_path).unwrap();

    let locked_out = env.tmp.join("locked-out");
    let mut child = env
        .single_cmd(
            &locked_out,
            &["--task", task_ok.to_str().unwrap(), "--harbor-bin", hb],
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !started.exists() {
        if child.try_wait().unwrap().is_some() || Instant::now() >= deadline {
            let _ = child.kill();
            let out = child.wait_with_output().unwrap();
            panic!(
                "first batch did not reach harbor: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    std::fs::write(
        &behavior_path,
        serde_json::to_vec(&json!({
            "*": scored_rule(0.0, 50, 10, json!({ "complete": { "costUsd": 0.005 } }), 0.005, 0, 0)
        }))
        .unwrap(),
    )
    .unwrap();
    let concurrent = env.run(&locked_out, &["--harbor-bin", hb, "--resume"]);
    std::fs::write(&release, b"1").unwrap();
    let first = child.wait_with_output().unwrap();

    assert!(!concurrent.status.success());
    assert!(String::from_utf8_lossy(&concurrent.stderr).contains("locked"));
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(read_invocations(&log_path).len(), 1);
    assert_eq!(
        read_json(&locked_out.join("summary.json"))["subjects"][0]["meanReward"],
        1.0
    );
}

#[test]
fn batch_resume_rejects_drifted_inputs_and_sigterm_stops_harbor_before_unlock() {
    let env = TestEnv::new();
    let task = env.task(&env.tasks_dir, "task-drift", Some(12.0));
    let ok_rule = scored_rule(
        1.0,
        50,
        10,
        json!({ "complete": { "costUsd": 0.005 } }),
        0.005,
        0,
        0,
    );
    let (harbor_bin, _behavior_path, log_path) = env.fake_harbor(json!({ "*": ok_rule.clone() }));
    let hb = harbor_bin.to_str().unwrap();

    // Score r1 + r2, then remove r2's cell.json so --resume must schedule r2.
    let drift_out = env.tmp.join("drift-out");
    let initial = env
        .single_cmd(
            &drift_out,
            &[
                "--task",
                task.to_str().unwrap(),
                "--repeats",
                "2",
                "--harbor-bin",
                hb,
            ],
        )
        .output()
        .expect("execute initial batch");
    assert!(
        initial.status.success(),
        "{}",
        String::from_utf8_lossy(&initial.stderr)
    );
    std::fs::remove_file(drift_out.join("cells/task-drift/default/r2/cell.json")).unwrap();
    std::fs::remove_file(&log_path).unwrap();

    // Mutate task.toml: --resume must fail before spawning Harbor.
    let task_toml = task.join("task.toml");
    let orig_toml = std::fs::read(&task_toml).unwrap();
    std::fs::write(
        &task_toml,
        "[task]\nname = \"task-drift\"\n[agent]\ntimeout_sec = 25.0\n",
    )
    .unwrap();
    let drifted_task = env.run(&drift_out, &["--harbor-bin", hb, "--resume"]);
    assert!(!drifted_task.status.success());
    assert!(
        String::from_utf8_lossy(&drifted_task.stderr).contains("task.toml changed"),
        "{}",
        String::from_utf8_lossy(&drifted_task.stderr)
    );
    assert!(read_invocations(&log_path).is_empty());

    // Restore task.toml and mutate a bundle binary: --resume must reject the drift.
    std::fs::write(&task_toml, &orig_toml).unwrap();
    let maka_bin = env.bundle.join("maka");
    let orig_maka = std::fs::read(&maka_bin).unwrap();
    std::fs::write(&maka_bin, b"rebuilt-binary").unwrap();
    let drifted_bundle = env.run(&drift_out, &["--harbor-bin", hb, "--resume"]);
    assert!(!drifted_bundle.status.success());
    assert!(
        String::from_utf8_lossy(&drifted_bundle.stderr).contains("bundle binary 'maka' changed"),
        "{}",
        String::from_utf8_lossy(&drifted_bundle.stderr)
    );
    assert!(read_invocations(&log_path).is_empty());

    // Restoring original inputs lets --resume complete r2 cleanly.
    std::fs::write(&maka_bin, &orig_maka).unwrap();
    let resumed = env.run(&drift_out, &["--harbor-bin", hb, "--resume"]);
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    assert_eq!(read_invocations(&log_path).len(), 1);

    // Sending SIGTERM to the batch parent must stop and reap its Harbor child before exiting
    // (and releasing .batch.lock), leaving interrupted cells pending for an immediate --resume.
    #[cfg(unix)]
    {
        let (started, release) = (env.tmp.join("term-started"), env.tmp.join("term-release"));
        let mut gated = ok_rule.clone();
        gated["startedFile"] = json!(started);
        gated["releaseFile"] = json!(release);
        std::fs::write(
            &_behavior_path,
            serde_json::to_vec(&json!({ "*": gated })).unwrap(),
        )
        .unwrap();
        std::fs::remove_file(&log_path).unwrap();

        let term_out = env.tmp.join("term-out");
        let mut child = env
            .single_cmd(
                &term_out,
                &[
                    "--task",
                    task.to_str().unwrap(),
                    "--repeats",
                    "2",
                    "--harbor-bin",
                    hb,
                ],
            )
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(10);
        let harbor_pid: libc::pid_t = loop {
            if let Ok(raw) = std::fs::read_to_string(&started)
                && let Ok(pid) = raw.trim().parse::<libc::pid_t>()
            {
                break pid;
            }
            if child.try_wait().unwrap().is_some() || Instant::now() >= deadline {
                let _ = child.kill();
                let out = child.wait_with_output().unwrap();
                panic!(
                    "batch did not reach harbor before SIGTERM: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        };

        // SAFETY: `child` has not been waited yet so its PID is still valid.
        assert_eq!(
            unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) },
            0
        );
        let terminated = child.wait_with_output().unwrap();
        assert!(!terminated.status.success());
        let term_stderr = String::from_utf8_lossy(&terminated.stderr);
        assert!(
            term_stderr.contains("interrupted by signal"),
            "unexpected stderr after SIGTERM: {term_stderr}"
        );

        // Harbor child must already be dead by the time the batch parent exits.
        // SAFETY: signal 0 only checks process existence.
        assert_ne!(
            unsafe { libc::kill(harbor_pid, 0) },
            0,
            "harbor child {harbor_pid} outlived SIGTERM'd batch parent"
        );
        let term_summary = read_json(&term_out.join("summary.json"));
        assert_eq!(term_summary["subjects"][0]["pendingTrials"], 2);
        assert_eq!(term_summary["subjects"][0]["infraFailedTrials"], 0);

        // Immediate --resume succeeds cleanly with attempt=1.
        std::fs::write(
            &_behavior_path,
            serde_json::to_vec(&json!({ "*": ok_rule })).unwrap(),
        )
        .unwrap();
        let after_resume = env.run(&term_out, &["--harbor-bin", hb, "--resume"]);
        assert!(
            after_resume.status.success(),
            "{}",
            String::from_utf8_lossy(&after_resume.stderr)
        );
        assert_eq!(
            read_json(&term_out.join("cells/task-drift/default/r1/cell.json"))["attempt"],
            1
        );
        assert_eq!(
            read_json(&term_out.join("summary.json"))["subjects"][0]["scoredTrials"],
            2
        );
    }
}

#[test]
fn mixed_matrix_retries_only_infra_and_compares_normalized_usage() {
    let env = TestEnv::new();
    let task = env.task(&env.tasks_dir, "mixed", Some(30.0));
    let subjects = env.subjects(json!([
        {"id": "maka", "bundleDir": env.bundle, "provider": "deepseek", "modelId": "deepseek-flash", "apiKeyEnv": "EVAL_API_KEY"},
        {"id": "pi", "kind": "harbor", "agent": "pi", "provider": "deepseek",
         "modelId": "deepseek-flash", "apiKeyEnv": "EVAL_API_KEY", "thinkingLevel": "low",
         "maxTurns": 12, "version": "0.85.1", "setupTimeoutMs": 1500,
         "baseUrl": "https://example.com/v1", "modelApiFormat": "openai_chat_completions",
         "env": ["HTTP_PROXY=${CONTAINER_PROXY}"], "mounts": [{"source": env.tmp, "target": "/opt/pi"}]}
    ]));
    let trial = |offset: u64| {
        json!({
            "agent_setup": phase(1, 110 + offset), "agent_execution": phase(2, 210 + offset),
            "verifier": phase(3, 310 + offset), "verifier_result": {"rewards": {"reward": 1.0}},
            "exception_info": null, "reward_valid": true
        })
    };
    let metering = json!({"complete": {"costUsd": 0.002}});
    let mut maka = scored_rule(1.0, 100, 25, metering, 0.002, 0, 0);
    maka["trialResult"] = trial(0);
    maka["concurrentPeers"] = json!(2);
    let evidence = &mut maka["guestResult"]["completed"]["evidence"];
    evidence["cellTools"] = json!({"totals": tool_totals(3), "byTool": []});

    let mut failed = trial(10);
    failed["agent_execution"] = Value::Null;
    failed["exception_info"] =
        json!({"exception_type": "RuntimeError", "exception_message": "nvm install failed"});
    let (harbor, behavior, log) = env.fake_harbor(json!({
        "*": maka, "pi": {"trialResult": failed, "concurrentPeers": 2}
    }));
    let proxy = "http://secret-proxy-value@proxy:7890";
    let out = env.tmp.join("mixed-out");
    let run = |args: &[&str]| {
        env.cmd(&out, args)
            .env("CONTAINER_PROXY", proxy)
            .arg("--harbor-bin")
            .arg(&harbor)
            .output()
            .unwrap()
    };
    let task = task.to_str().unwrap();
    let subjects = subjects.to_str().unwrap();
    let first = run(&[
        "--task",
        task,
        "--subjects-file",
        subjects,
        "--concurrency=2",
    ]);
    assert!(!first.status.success());
    assert_eq!(read_invocations(&log).len(), 2);
    let maka_dir = out.join("cells/mixed/maka/r1");
    let pi_dir = out.join("cells/mixed/pi/r1");
    let cell = read_json(&pi_dir.join("cell.json"));
    let failed = &cell["outcome"];
    assert_eq!(failed["status"], "infra_failed");
    assert!(
        failed["error"]
            .as_str()
            .unwrap()
            .contains("nvm install failed")
    );

    let plan_path = out.join("plan.json");
    let pi_config = pi_dir.join("harbor-job-config.json");
    let check_config = || {
        let maka_config = maka_dir.join("harbor-job-config.json");
        for path in [&plan_path, &pi_config, &maka_config] {
            let text = std::fs::read_to_string(path).unwrap();
            assert!(!text.contains(proxy));
            assert!(!text.contains("sk-secret-api-key"));
        }
        assert_eq!(read_json(&plan_path)["subjects"][1]["maxTurns"], 12);
        let config = read_json(&pi_config);
        assert_eq!(config["override_error_policy"], json!({}));
        assert!(config["environment"].get("extra_docker_compose").is_none());
        assert!(!pi_dir.join("harbor-init-compose.yaml").exists());
        assert_eq!(config["agent_setup_timeout_multiplier"], 1.0);
        assert_eq!(config["n_attempts"], 1);
        assert_eq!(config["retry"]["max_retries"], 0);
        assert_eq!(
            config["agents"],
            json!([{
                "name": "pi", "base_url": "https://example.com/v1",
                "model_api_format": "openai_chat_completions", "override_setup_timeout_sec": 1.5,
                "model_name": "deepseek/deepseek-flash", "model_api_key_name": "EVAL_API_KEY",
                "env": {"HTTP_PROXY": "${CONTAINER_PROXY}"},
                "kwargs": {"max_turns": 12, "version": "0.85.1", "reasoning_effort": "low"}
            }])
        );
        assert_eq!(
            config["environment"]["mounts"],
            json!([
                {"type": "bind", "source": env.tmp, "target": "/opt/pi", "read_only": true}
            ])
        );
    };
    check_config();
    std::fs::write(
        behavior,
        json!({"pi": {
            "trialResult": trial(10),
            "trajectory": {
                "final_metrics": {"total_cost_usd": 0.25},
                "steps": [{
                    "source": "agent", "model_name": "harbor-endpoint/deepseek-flash",
                    "metrics": {"prompt_tokens": 100, "completion_tokens": 20, "cached_tokens": 0},
                    "tool_calls": [{"tool_call_id": "run", "function_name": "bash"}],
                    "observation": {"results": [{"source_call_id": "run"}]}
                }]
            }
        }})
        .to_string(),
    )
    .unwrap();
    assert_success(run(&["--retry-infra"]));
    let invocations = read_invocations(&log);
    assert_eq!(invocations.len(), 3);
    assert_eq!(invocations[2]["agent"], "pi");
    check_config();

    let cell = |dir: &Path, attempt| {
        let cell = read_json(&dir.join("cell.json"));
        assert_eq!(cell["attempt"], attempt);
        assert_eq!(cell["outcome"]["status"], "scored");
        cell
    };
    let maka = cell(&maka_dir, 1);
    let pi = cell(&pi_dir, 2);
    let path = |cell: &Value, key: &str| PathBuf::from(cell[key].as_str().unwrap());
    assert!(path(&maka, "transcriptPath").ends_with("agent/maka/transcript.json"));
    assert!(path(&pi, "trajectoryPath").ends_with("agent/trajectory.json"));
    assert!(maka.get("trajectoryPath").is_none());
    assert!(pi.get("transcriptPath").is_none());

    let summary_path = out.join("summary.json");
    let summary = read_json(&summary_path);
    let maka = &summary["subjects"][0];
    let pi = &summary["subjects"][1];
    assert_eq!(maka["cellToolCalls"], 3);
    assert_eq!(pi.get("cellToolCalls"), Some(&Value::Null));
    assert_eq!(pi["reportedCostUsd"], 0.25);
    assert!(maka.get("reportedCostUsd").is_none());

    let csv = std::fs::read_to_string(out.join("paired.csv")).unwrap();
    let mut rows = csv.lines();
    assert!(rows.next().unwrap().ends_with("baseline_agent_execution_ms,candidate_agent_execution_ms,baseline_agent_setup_ms,candidate_agent_setup_ms,baseline_verifier_ms,candidate_verifier_ms"));
    let fields: Vec<_> = rows.next().unwrap().split(',').collect();
    let paired = "maka,pi,mixed,1,tie,scored,scored,1,1,0.002";
    assert!(fields[..10].iter().copied().eq(paired.split(',')));
    assert!(rows.next().is_none());
    assert!((fields[10].parse::<f64>().unwrap() - 0.000_027).abs() < 1e-12);
    assert_eq!(&fields[13..], &["210", "220", "110", "120", "310", "320"]);

    let mut plan = read_json(&plan_path);
    plan["subjects"][1]["baseUrl"] = json!("https://example.com/v1?key=secret-token");
    std::fs::write(plan_path, plan.to_string()).unwrap();
    std::fs::remove_file(&summary_path).unwrap();
    let rejected = run(&["--resume"]);
    assert!(!rejected.status.success());
    let stderr = String::from_utf8_lossy(&rejected.stderr);
    assert!(stderr.contains("baseUrl"));
    assert!(!stderr.contains("secret-token"));
    assert!(!summary_path.exists());
    assert_eq!(read_invocations(&log).len(), 3);
}

#[test]
fn harbor_invalid_subjects_fail_before_creating_batch_artifacts() {
    let env = TestEnv::new();
    let task = env.task(&env.tasks_dir, "invalid", Some(30.0));
    let task = task.to_str().unwrap();
    let mount = |target| json!({"source": env.tmp, "target": target});
    let out = env.tmp.join("invalid-out");
    let secret = "secret-token";
    for (key, value) in [
        ("env", json!(["HTTP_PROXY=http://secret-token@proxy:7890"])),
        ("env", json!(["HTTP_PROXY=${ALL_PROXY}"])),
        ("mounts", json!([mount("relative")])),
        ("mounts", json!([mount("/opt/../pi")])),
        ("mounts", json!([mount("/logs/foo")])),
        ("mounts", json!([mount("/opt/pi"), mount("/opt/pi")])),
        ("baseUrl", json!("https://user:secret-token@example.com/v1")),
        ("baseUrl", json!("https://example.com/v1?key=secret-token")),
        ("baseUrl", json!("https://example.com/v1#secret-token")),
        ("kind", json!("unsupported")),
        ("kwargs", json!({"api_key": secret})),
        ("maxTurns", json!(0)),
    ] {
        let mut subject = harbor_subject("pi");
        subject[key] = value;
        let subjects = env.subjects(json!([subject]));
        let path = subjects.to_str().unwrap();
        let failure = env.run(&out, &["--task", task, "--subjects-file", path]);
        assert!(!failure.status.success(), "{key}");
        let stderr = String::from_utf8_lossy(&failure.stderr);
        assert!(!stderr.contains(secret), "{key}");
        assert!(!out.exists(), "{key}: {stderr}");
    }
}

#[test]
fn batch_preserves_unknown_tool_scope_for_agent_result_only() {
    let env = TestEnv::new();
    env.task(&env.tasks_dir, "aggregate", Some(30.0));
    let (harbor, _, log) = env.fake_harbor(json!({"pi": {"trialResult": {
        "exception_info": {"exception_type": "NonZeroAgentExitCodeError"},
        "agent_execution": {"started_at": "2026-12-20T00:00:02Z"},
        "verifier_result": {"rewards": {"reward": 1.0}},
        "agent_result": {"n_input_tokens": 100, "n_output_tokens": 20, "n_cache_tokens": 0}
    }}}));
    let out = env.tmp.join("aggregate-out");
    let subjects = env.subjects(json!([harbor_subject("pi")]));
    assert_success(env.run_matrix(&out, &harbor, &subjects, &["--repeats", "2"]));
    let path = out.join("cells/aggregate/default/r1/cell.json");
    let mut cell = read_json(&path);
    assert_eq!(cell["outcome"]["guestStatus"], "subjectStopped");
    assert_eq!(cell["outcome"]["models"]["input"]["known"], 100);
    assert_eq!(cell["outcome"].get("toolScope"), Some(&Value::Null));
    let summary = read_json(&out.join("summary.json"));
    let subject = &summary["subjects"][0];
    assert_eq!(subject["scoredTrials"], 2);
    assert_eq!(subject.get("toolScope"), Some(&Value::Null));
    assert_eq!(subject.get("providerToolCalls"), Some(&Value::Null));
    assert_eq!(subject["totalModelCalls"], 0);
    assert!(subject["completeCostUsd"].as_f64().unwrap() > 0.0);

    cell["outcome"].as_object_mut().unwrap().remove("toolScope");
    std::fs::write(path, cell.to_string()).unwrap();
    assert_success(env.harbor_batch(&out, &harbor, &["--resume"]));
    let summary = read_json(&out.join("summary.json"));
    let trials = &summary["trials"];
    let subject = &summary["subjects"][0];
    assert_eq!(trials[0]["outcome"]["toolScope"], "all");
    assert_eq!(trials[1]["outcome"].get("toolScope"), Some(&Value::Null));
    assert_eq!(subject["toolScope"], "mixed");
    assert_eq!(subject.get("providerToolCalls"), Some(&Value::Null));
    assert_eq!(read_invocations(&log).len(), 2);
}

#[test]
fn batch_saved_plans_and_subject_files_conflict_with_single_subject_flags() {
    let env = TestEnv::new();
    let out = env.tmp.join("cli-conflict-out");
    let cases: [(&[&str], &str); 3] = [
        (&["--resume", "--provider=deepseek"], "--provider"),
        (&["--retry-infra", "--max-steps=1"], "--max-steps"),
        (
            &[
                "--subjects-file=subjects.json",
                "--sandbox-mode=danger-full-access",
            ],
            "--sandbox-mode",
        ),
    ];
    for (args, flag) in cases {
        let run = env.run(&out, args);
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(!run.status.success());
        assert!(
            stderr.contains("cannot be used with") && stderr.contains(flag),
            "{stderr}"
        );
        assert!(!out.exists());
    }
}

#[test]
fn harbor_batch_separates_reward_from_metering() {
    let env = TestEnv::new();
    for task in ["nonzero", "corrupt", "missing"] {
        env.task(&env.tasks_dir, task, Some(30.0));
    }
    let reward = json!({"verifier_result": {"rewards": {"reward": 1.0}}, "reward_valid": true});
    let mut documented = reward.clone();
    documented["agent_result"] =
        json!({"n_input_tokens": 100, "n_output_tokens": 20, "n_cache_tokens": 0});
    let (harbor, _, _) = env.fake_harbor(json!({
        "nonzero": {"aider": {"trialResult": documented, "exitCode": 7}},
        "corrupt": {"aider": {"trialResult": documented, "trajectoryText": "{"}},
        "*": {"trialResult": reward}
    }));
    let subjects = env.subjects(json!([harbor_subject("aider")]));
    let out = env.tmp.join("invalid-trials");
    let result = env.run_matrix(&out, &harbor, &subjects, &[]);
    assert!(!result.status.success());
    let summary = read_json(&out.join("summary.json"));
    let subject = &summary["subjects"][0];
    assert_eq!(subject["infraFailedTrials"], 2);
    assert_eq!(subject["scoredTrials"], 1);
    assert_eq!(subject["lowerBoundTrials"], 1);
    assert_eq!(subject.get("completeCostUsd"), Some(&Value::Null));
    assert_eq!(subject.get("providerToolCalls"), Some(&Value::Null));
    let outcome =
        |task| read_json(&out.join(format!("cells/{task}/default/r1/cell.json")))["outcome"].take();
    assert_eq!(outcome("nonzero")["status"], "infra_failed");
    assert_eq!(outcome("corrupt")["status"], "infra_failed");
    let missing = outcome("missing");
    assert_eq!(missing["reward"], 1.0);
    assert_eq!(missing["metering"], "lower_bound");
    assert_eq!(missing.get("toolScope"), Some(&Value::Null));
}
