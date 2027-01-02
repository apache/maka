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

use maka_agent_facts::accounting::{ModelTotals, ToolTotals};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use super::support::{eval_bin_path, read_json, write_fake_harbor_cli, write_task_toml};

const API_KEY: &str = "sk-secret-api-key";
const JUDGE_KEY: &str = "sk-judge-secret";
const PROXY: &str = "http://secret-proxy-value@proxy:7890";
const SECRETS: [(&str, &str); 3] = [
    ("EVAL_API_KEY", API_KEY),
    ("JUDGE_KEY", JUDGE_KEY),
    ("CONTAINER_PROXY", PROXY),
];

struct TestEnv {
    _temp: tempfile::TempDir,
    base: PathBuf,
    harbor: PathBuf,
}

impl TestEnv {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temp.path()).unwrap();
        let bundle = base.join("bundle");
        fs::create_dir(&bundle).unwrap();
        for name in ["maka", "maka-python-worker", "maka-eval"] {
            fs::write(bundle.join(name), b"").unwrap();
        }
        let harbor = write_fake_harbor_cli(&base, &json!({}));
        Self {
            _temp: temp,
            base,
            harbor,
        }
    }

    fn cmd(&self, out: &str, args: &[&str], harbor: &Path) -> Command {
        let mut cmd = Command::new(eval_bin_path());
        cmd.current_dir(&self.base)
            .envs(SECRETS)
            .args(["batch", "--out", out])
            .arg("--harbor-bin")
            .arg(harbor)
            .args(args);
        cmd
    }

    fn batch(&self, out: &str, args: &[&str]) -> Command {
        self.cmd(out, args, &self.harbor)
    }

    fn run(&self, out: &str, args: &[&str]) -> Output {
        self.batch(out, args).output().unwrap()
    }

    fn behavior(&self, rules: Value) {
        let spec = json!({"logPath": self.base.join("invocations.jsonl"), "behavior": rules});
        write_json(&self.base.join("harbor-spec.json"), &spec);
    }

    fn invocations(&self) -> Vec<Value> {
        fs::read_to_string(self.base.join("invocations.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

fn write_json(path: &Path, value: &Value) {
    fs::write(path, value.to_string()).unwrap();
}

fn assert_success(output: Output) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
}

fn assert_failure(output: Output, expected: &str) -> String {
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        !output.status.success() && stderr.contains(expected),
        "{stderr}"
    );
    stderr
}

fn start_blocked(cmd: &mut Command, started: &Path) -> (Child, u32) {
    let mut child = cmd.stderr(Stdio::piped()).spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(raw) = fs::read_to_string(started)
            && let Ok(pid) = raw.parse()
        {
            return (child, pid);
        }
        if child.try_wait().unwrap().is_some() || Instant::now() >= deadline {
            let _ = child.kill();
            let out = child.wait_with_output().unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            panic!("batch did not reach Harbor: {stderr}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

const MAKA_ARGS: &[&str] = &[
    "--provider=deepseek",
    "--model=deepseek-chat",
    "--bundle-dir=bundle",
];
const API_ENV: &str = "--api-key-env=EVAL_API_KEY";

fn trial(offset: u64) -> Value {
    let phase = |second, ms| {
        json!({
            "started_at": format!("2026-12-20T00:00:{second:02}Z"),
            "finished_at": format!("2026-12-20T00:00:{second:02}.{ms:03}Z"),
        })
    };
    json!({
        "agent_setup": phase(1, 110 + offset), "agent_execution": phase(2, 210 + offset),
        "verifier": phase(3, 310 + offset), "verifier_result": {"rewards": {"reward": 1.0}},
        "exception_info": null, "reward_valid": true,
    })
}

fn scored_maka() -> Value {
    let tools = |calls| ToolTotals {
        calls,
        success: calls,
        ..ToolTotals::default()
    };
    let mut models = ModelTotals {
        calls: 1,
        success: 1,
        ..ModelTotals::default()
    };
    models.input.known = 100;
    models.output.known = 25;
    models.cost.known_usd = 0.002;
    json!({
        "guestResult": {"completed": {
            "evidence": {
                "stepsObserved": 2, "cellTools": {"totals": tools(3), "byTool": []},
                "execution": {"sessionId": "s1", "turnId": "t1", "highWater": 10,
                    "runId": "00000000-0000-0000-0000-000000000001", "state": {"kind": "completed"}},
                "hostUsage": {
                    "through": {"schemaVersion": 1, "stateDomain": "usage", "sequence": 1,
                        "auxiliarySequence": 0, "cellSequence": 0, "queryDigest": "d0"},
                    "summary": {"models": models, "tools": tools(1), "byProvider": [],
                        "byModel": [{"modelId": "deepseek-chat", "totals": models}],
                        "byTool": [{"name": "exec", "totals": tools(1)}], "pending": {"models": 0, "tools": 0}}
                }
            },
            "settlement": {"metering": {"complete": {"costUsd": 0.002}},
                "inputTokens": 100, "cacheTokens": 0, "outputTokens": 25}
        }},
        "trialResult": trial(0)
    })
}

fn assert_fields(actual: &Value, expected: Value) {
    for (key, value) in expected.as_object().unwrap() {
        assert_eq!(actual.get(key), Some(value), "field {key}");
    }
}

fn assert_secret_free(path: &Path) {
    let raw = fs::read_to_string(path).unwrap();
    let clean = SECRETS.iter().all(|(_, secret)| !raw.contains(secret));
    assert!(clean, "secret persisted in {}", path.display());
}

fn assert_cell(cell: &Value, attempt: u32, status: &str) {
    assert_eq!(cell["attempt"], attempt);
    assert_eq!(cell["outcome"]["status"], status);
}

#[test]
fn mixed_batch_persists_retries_and_resumes_legacy_artifacts() {
    let env = TestEnv::new();
    let out = env.base.join("mixed-out");
    let cell_dir = |subject| out.join(format!("cells/mixed/{subject}/r1"));
    let plan_path = out.join("plan.json");
    let summary_path = out.join("summary.json");
    let bundle = env.base.join("bundle");
    write_task_toml(&env.base.join("mixed"), "mixed", Some(10.5));
    let subjects = json!([
        {"id": "maka", "kind": "maka", "bundleDir": bundle, "provider": "deepseek",
         "model": "deepseek-flash", "apiKeyEnv": "EVAL_API_KEY", "thinkingLevel": "low"},
        {"id": "pi", "kind": "harbor", "agent": "pi", "provider": "deepseek",
         "modelId": "deepseek-flash", "apiKeyEnv": "EVAL_API_KEY", "thinkingLevel": "low",
         "maxTurns": 12, "version": "0.85.1", "setupTimeoutMs": 1500,
         "baseUrl": "https://example.com/v1", "modelApiFormat": "openai_chat_completions",
         "env": ["HTTP_PROXY=${CONTAINER_PROXY}"], "mounts": [{"source": env.base, "target": "/opt/pi"}]}
    ]);
    write_json(&env.base.join("subjects.json"), &subjects);
    let mut maka = scored_maka();
    maka["concurrentPeers"] = json!(2);
    maka["trajectory"] = json!({
        "schema_version": "ATIF-v1.8", "agent": {"name": "maka-host", "version": "0.4.0"},
        "steps": [{"step_id": 1, "source": "agent", "message": "done"}],
        "final_metrics": {"total_cost_usd": 0.75, "total_steps": 1}
    });
    let mut failed = trial(10);
    failed["agent_execution"] = Value::Null;
    failed["exception_info"] =
        json!({"exception_type": "RuntimeError", "exception_message": "nvm install failed"});
    env.behavior(json!({"*": maka, "pi": {"trialResult": failed, "concurrentPeers": 2}}));
    let args = [
        "--concurrency=2",
        "--verifier-env=JUDGE_KEY",
        "--task=mixed",
        "--subjects-file=subjects.json",
    ];
    let run = |args| env.run("mixed-out", args);
    assert_failure(run(&args), "1 infra-failed trial(s)");
    let failed = read_json(&cell_dir("pi").join("cell.json"));
    let outcome = &failed["outcome"];
    assert_eq!(outcome["status"], "infra_failed");
    let error = outcome["error"].as_str().unwrap();
    assert!(error.contains("nvm install failed"));

    let check_config = || {
        let no_grade =
            json!({"should_retry": false, "should_grade": false, "has_valid_reward": false});
        let policy = json!({"MakaInfraError": no_grade, "AgentTimeoutError": no_grade});
        let expected_agents = json!([{
            "name": "pi", "base_url": "https://example.com/v1",
            "model_api_format": "openai_chat_completions", "override_setup_timeout_sec": 1.5,
            "model_name": "deepseek/deepseek-flash", "model_api_key_name": "EVAL_API_KEY",
            "env": {"HTTP_PROXY": "${CONTAINER_PROXY}"},
            "kwargs": {"max_turns": 12, "version": "0.85.1", "reasoning_effort": "low"}
        }]);
        assert_secret_free(&plan_path);
        for (subject, source, target, policy) in [
            ("maka", &bundle, "/opt/maka-agent", policy),
            ("pi", &env.base, "/opt/pi", json!({})),
        ] {
            let path = cell_dir(subject).join("harbor-job-config.json");
            assert_secret_free(&path);
            let cfg = read_json(&path);
            assert_fields(
                &cfg,
                json!({
                    "n_attempts": 1, "retry": {"max_retries": 0}, "override_error_policy": policy,
                }),
            );
            assert_fields(
                &cfg["environment"],
                json!({
                    "mounts": [{"type": "bind", "source": source, "target": target, "read_only": true}]
                }),
            );
            if subject == "pi" {
                assert_eq!(cfg["agents"], expected_agents);
                assert_eq!(cfg["agent_setup_timeout_multiplier"], 1.0);
                assert!(cfg["environment"].get("extra_docker_compose").is_none());
                assert!(!cell_dir(subject).join("harbor-init-compose.yaml").exists());
            } else {
                let agent = &cfg["agents"][0];
                assert_eq!(agent["override_timeout_sec"], 40.5);
                assert_eq!(agent["kwargs"]["timeout_ms"], 10_500);
                assert_eq!(agent["kwargs"]["thinking_level"], "low");
                let compose = cell_dir(subject).join("harbor-init-compose.yaml");
                assert_eq!(cfg["environment"]["extra_docker_compose"], json!([compose]));
                assert_eq!(
                    fs::read_to_string(compose).unwrap(),
                    "services:\n  main:\n    init: true\n"
                );
            }
        }
    };
    check_config();
    assert_eq!(env.invocations().len(), 2);
    env.behavior(json!({"pi": {
        "trialResult": trial(10),
        "trajectory": {"final_metrics": {"total_cost_usd": 0.25}, "steps": [{
            "source": "agent", "model_name": "harbor-endpoint/deepseek-flash",
            "metrics": {"prompt_tokens": 100, "completion_tokens": 20, "cached_tokens": 0},
            "tool_calls": [{"tool_call_id": "run", "function_name": "bash"}],
            "observation": {"results": [{"source_call_id": "run"}]}
        }]}
    }}));
    assert_success(run(&["--retry-infra"]));
    check_config();
    let invocations = env.invocations();
    assert_eq!(invocations.len(), 3);
    assert_eq!(invocations[2]["agent"], "pi");
    for entry in &invocations {
        assert_eq!(entry["verifierEnv"], json!(["JUDGE_KEY=${JUDGE_KEY}"]));
    }
    for (subject, attempt) in [("maka", 1), ("pi", 2)] {
        let cell = read_json(&cell_dir(subject).join("cell.json"));
        assert_cell(&cell, attempt, "scored");
        let trajectory = Path::new(cell["trajectoryPath"].as_str().unwrap());
        assert!(trajectory.ends_with("agent/trajectory.json") && out.join(trajectory).is_file());
        if subject == "maka" {
            let transcript = Path::new(cell["transcriptPath"].as_str().unwrap());
            assert!(
                transcript.ends_with("agent/maka/transcript.json")
                    && out.join(transcript).is_file()
            );
        } else {
            assert!(cell.get("transcriptPath").is_none());
        }
    }
    let summary = read_json(&summary_path);
    assert_fields(
        &summary["subjects"][0],
        json!({
            "cellToolCalls": 3, "meanReward": 1.0, "unpricedTrials": 0,
            "lowerBoundTrials": 0, "completeCostUsd": 0.002
        }),
    );
    assert!(summary["subjects"][0].get("reportedCostUsd").is_none());
    assert_eq!(summary["subjects"][0]["byTool"][0]["totals"]["calls"], 1);
    assert_fields(
        &summary["subjects"][1],
        json!({"reportedCostUsd": 0.25, "cellToolCalls": null}),
    );
    let csv_path = out.join("paired.csv");
    let csv = fs::read_to_string(&csv_path).unwrap();
    let mut rows = csv.lines();
    assert!(rows.next().unwrap().ends_with("baseline_agent_execution_ms,candidate_agent_execution_ms,baseline_agent_setup_ms,candidate_agent_setup_ms,baseline_verifier_ms,candidate_verifier_ms"));
    let fields: Vec<_> = rows.next().unwrap().split(',').collect();
    let expected = "maka,pi,mixed,1,tie,scored,scored,1,1,0.002";
    assert_eq!(fields[..10].join(","), expected);
    assert!((fields[10].parse::<f64>().unwrap() - 0.000_027).abs() < 1e-12);
    assert_eq!(&fields[13..], &["210", "220", "110", "120", "310", "320"]);
    assert!(rows.next().is_none());

    let mut plan = read_json(&plan_path);
    plan["subjects"][0].as_object_mut().unwrap().remove("kind");
    let maka_path = cell_dir("maka").join("cell.json");
    let mut maka = read_json(&maka_path);
    let outcome = maka["outcome"].as_object_mut().unwrap();
    outcome.remove("toolScope");
    outcome.remove("byTool");
    write_json(&plan_path, &plan);
    write_json(&maka_path, &maka);
    fs::remove_file(&summary_path).unwrap();
    assert_success(run(&["--resume"]));
    assert_eq!(env.invocations(), invocations);
    let restored = read_json(&summary_path);
    assert_eq!(restored["plan"]["subjects"][0]["kind"], "maka");
    assert_eq!(restored["trials"][0]["outcome"]["toolScope"], "all");
    assert!(restored["subjects"][0].get("byTool").is_none());
    assert_eq!(fs::read_to_string(csv_path).unwrap(), csv);

    plan["subjects"][1]["baseUrl"] = json!("https://example.com/v1?key=secret-token");
    write_json(&plan_path, &plan);
    fs::remove_file(&summary_path).unwrap();
    let stderr = assert_failure(run(&["--resume"]), "baseUrl");
    assert!(!stderr.contains("secret-token"));
    assert!(!summary_path.exists());
    assert_eq!(env.invocations(), invocations);
}

#[test]
fn batch_preflight_and_failed_spawn_keep_data_safe_under_the_writer_lock() {
    let env = TestEnv::new();
    let tasks = env.base.join("tasks");
    write_task_toml(&tasks.join("ok"), "ok", None);
    let single = |out, key| {
        let mut cmd = env.batch(out, &["--task=tasks/ok", key]);
        cmd.args(MAKA_ARGS);
        cmd
    };
    let out = env.base.join("single");
    env.behavior(json!({"*": scored_maka()}));
    let sweep = single("single", API_ENV)
        .arg("--repeats=2")
        .output()
        .unwrap();
    assert_success(sweep);
    let summary = read_json(&out.join("summary.json"));
    assert_eq!(summary["subjects"][0]["scoredTrials"], 2);
    assert!(!out.join("paired.csv").exists());
    let overwrite = single("single", API_ENV).output().unwrap();
    assert_failure(overwrite, "already contains plan.json");
    fs::write(out.join("cells/ok/default/r1/cell.json"), b"{corrupt").unwrap();
    let resume = |out| env.batch(out, &["--resume"]);
    assert_failure(resume("single").output().unwrap(), "corrupt cell record");

    let invalid = single("bad-out", "--api-key-env=sk-literal-secret")
        .output()
        .unwrap();
    assert!(!assert_failure(invalid, "invalid api-key-env").contains("sk-literal-secret"));
    assert!(!env.base.join("bad-out").exists());
    let subject = json!({"id": "bad", "kind": "harbor", "agent": "pi",
        "provider": "deepseek", "modelId": "deepseek-flash", "sandbox_mode": "read-only"});
    write_json(&env.base.join("bad-subjects.json"), &json!([subject]));
    let args = ["--task=tasks/ok", "--subjects-file=bad-subjects.json"];
    assert_failure(env.run("bad-out", &args), "unknown field `sandbox_mode`");
    assert!(!env.base.join("bad-out").exists());
    assert_eq!(env.invocations().len(), 2);

    write_task_toml(&tasks.join("missing"), "missing", None);
    let args = ["--tasks-dir=tasks", API_ENV];
    let mut cmd = env.cmd("spawn", &args, Path::new("./missing-harbor"));
    let failed = cmd.args(MAKA_ARGS).output().unwrap();
    assert_failure(failed, "failed to spawn");
    let out = env.base.join("spawn");
    let summary = read_json(&out.join("summary.json"));
    let pending = json!({
        "pendingTrials": 2, "infraFailedTrials": 0,
        "toolScope": null, "providerToolCalls": null, "cellToolCalls": null
    });
    assert_fields(&summary["subjects"][0], pending);
    assert_eq!(summary["trials"], json!([]));

    let (started, release) = (env.base.join("started"), env.base.join("release"));
    let mut gated = scored_maka();
    gated["startedFile"] = json!(started);
    gated["releaseFile"] = json!(release);
    env.behavior(json!({"missing|none|deepseek-chat": {"exitCode": 1}, "*": gated}));
    let (writer, _) = start_blocked(&mut resume("spawn"), &started);
    let concurrent = resume("spawn").output().unwrap();
    fs::write(release, b"").unwrap();
    let finished = writer.wait_with_output().unwrap();
    assert_failure(concurrent, "locked by another running maka-eval");
    assert_failure(finished, "1 infra-failed trial(s)");
    assert_eq!(env.invocations().len(), 4);
    let cell = |task| read_json(&out.join(format!("cells/{task}/default/r1/cell.json")));
    assert_cell(&cell("ok"), 1, "scored");
    let missing = cell("missing");
    assert_cell(&missing, 1, "infra_failed");
    let error = missing["outcome"]["error"].as_str().unwrap();
    assert!(error.contains("without producing a trial result.json"));
}

#[test]
fn batch_rejects_drift_and_reaps_harbor_before_releasing_lock() {
    let env = TestEnv::new();
    let out = env.base.join("drift-out");
    let task = write_task_toml(&env.base.join("drift"), "drift", Some(12.0));
    let fresh = |out| {
        let mut cmd = env.batch(out, &["--repeats=2", "--task=drift", API_ENV]);
        cmd.args(MAKA_ARGS);
        cmd
    };
    env.behavior(json!({"*": scored_maka()}));
    assert_success(fresh("drift-out").output().unwrap());
    fs::remove_file(out.join("cells/drift/default/r2/cell.json")).unwrap();
    let resume = |out| env.run(out, &["--resume"]);
    for (path, error) in [
        (task.join("task.toml"), "task.toml changed"),
        (env.base.join("bundle/maka"), "bundle binary 'maka' changed"),
    ] {
        let original = fs::read(&path).unwrap();
        fs::write(&path, [original.as_slice(), b"\n"].concat()).unwrap();
        assert_failure(resume("drift-out"), error);
        assert_eq!(env.invocations().len(), 2);
        fs::write(path, original).unwrap();
    }
    assert_success(resume("drift-out"));
    assert_eq!(env.invocations().len(), 3);

    #[cfg(unix)]
    {
        let out = env.base.join("term-out");
        let started = env.base.join("term-started");
        let mut gated = scored_maka();
        gated["startedFile"] = json!(started);
        gated["releaseFile"] = json!(env.base.join("term-release"));
        env.behavior(json!({"*": gated}));
        let (child, harbor_pid) = start_blocked(&mut fresh("term-out"), &started);
        let path = out.join(".batch.lock");
        let lock = fs::File::options().write(true).open(path).unwrap();
        assert!(matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock)));
        // SAFETY: The unreaped batch child still owns its PID.
        let sent = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
        assert_eq!(sent, 0);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(err) => panic!("failed to acquire batch lock after SIGTERM: {err}"),
            }
        }
        // SAFETY: Signal zero only checks for process existence.
        assert_eq!(unsafe { libc::kill(harbor_pid as libc::pid_t, 0) }, -1);
        let errno = std::io::Error::last_os_error().raw_os_error();
        assert_eq!(errno, Some(libc::ESRCH));
        drop(lock);
        assert_failure(child.wait_with_output().unwrap(), "interrupted by signal");
        let summary = || read_json(&out.join("summary.json"));
        let pending = json!({"pendingTrials": 2, "infraFailedTrials": 0});
        assert_fields(&summary()["subjects"][0], pending);
        env.behavior(json!({"*": scored_maka()}));
        assert_success(resume("term-out"));
        let summary = summary();
        assert_eq!(summary["subjects"][0]["scoredTrials"], 2);
        for record in summary["trials"].as_array().unwrap() {
            assert_eq!(record["attempt"], 1);
        }
    }
}

#[test]
fn failed_maka_evidence_does_not_contribute_to_batch_usage() {
    let env = TestEnv::new();
    for task in ["scored", "dirty"] {
        write_task_toml(&env.base.join("tasks").join(task), task, Some(10.5));
    }
    let mut dirty = scored_maka();
    let mut evidence = dirty["guestResult"]["completed"]["evidence"].take();
    let models = &mut evidence["hostUsage"]["summary"]["models"];
    models["input"]["known"] = json!(999);
    models["output"]["known"] = json!(999);
    models["cost"]["knownUsd"] = json!(9.99);
    dirty["guestResult"] = json!({"infraFailed": {
        "infraError": "fixture exhausted host startup", "evidence": evidence
    }});
    env.behavior(json!({"dirty|none|deepseek-chat": dirty, "*": scored_maka()}));
    let output = env
        .batch("usage", &["--tasks-dir=tasks", API_ENV])
        .args(MAKA_ARGS)
        .output()
        .unwrap();
    assert_failure(output, "1 infra-failed trial(s)");
    let summary = read_json(&env.base.join("usage/summary.json"));
    let dirty = read_json(&env.base.join("usage/cells/dirty/default/r1/cell.json"));
    assert_cell(&dirty, 1, "infra_failed");
    assert!(
        dirty["outcome"]["error"]
            .as_str()
            .unwrap()
            .contains("fixture exhausted host startup")
    );
    assert_fields(
        &summary["subjects"][0],
        json!({
            "infraFailedTrials": 1, "scoredTrials": 1, "knownInputTokens": 100,
            "knownOutputTokens": 25, "knownCostUsd": 0.002
        }),
    );
}

#[test]
fn native_artifacts_distinguish_failed_unmetered_and_reported_trials() {
    let env = TestEnv::new();
    let root = env.base.join("tasks");
    for task in ["nonzero", "corrupt", "missing", "agent-result", "unpriced"] {
        write_task_toml(&root.join(task), task, Some(30.0));
    }
    let reward = trial(0);
    let mut documented = reward.clone();
    documented["agent_result"] =
        json!({"n_input_tokens": 100, "n_output_tokens": 20, "n_cache_tokens": 0});
    let mut aggregate = documented.clone();
    aggregate["exception_info"] = json!({"exception_type": "NonZeroAgentExitCodeError"});
    aggregate["agent_execution"] = json!({"started_at": "2026-12-20T00:00:02Z"});
    env.behavior(json!({
        "nonzero": {"pi": {"trialResult": documented, "exitCode": 7}},
        "corrupt": {"pi": {"trialResult": documented, "trajectoryText": "{"}},
        "missing": {"pi": {"trialResult": reward}},
        "agent-result": {"pi": {"trialResult": aggregate}},
        "unpriced": {"pi": {"trialResult": reward, "trajectory": {
            "steps": [],
            "agent": {"model_name": "harbor-endpoint/unlisted-model"},
            "final_metrics": {"total_prompt_tokens": 100, "total_completion_tokens": 20, "total_cached_tokens": 0}
        }}}
    }));
    let subjects = json!([{"id": "pi", "kind": "harbor", "agent": "pi", "provider": "deepseek",
        "modelId": "deepseek-flash"}]);
    write_json(&env.base.join("subjects.json"), &subjects);
    let output = env.run(
        "artifacts",
        &["--tasks-dir=tasks", "--subjects-file=subjects.json"],
    );
    assert_failure(output, "2 infra-failed trial(s)");
    let invocations = env.invocations();
    assert_eq!(invocations.len(), 5);
    let out = env.base.join("artifacts");
    let cell_path = |task| out.join(format!("cells/{task}/pi/r1/cell.json"));
    let cell = |task| read_json(&cell_path(task));
    for (task, fragment) in [
        ("nonzero", "without recording exception_info"),
        ("corrupt", "invalid ATIF trajectory"),
    ] {
        let record = cell(task);
        assert_cell(&record, 1, "infra_failed");
        assert!(
            record["outcome"]["error"]
                .as_str()
                .unwrap()
                .contains(fragment)
        );
        if task == "corrupt" {
            let trajectory = out.join(record["trajectoryPath"].as_str().unwrap());
            assert_eq!(fs::read_to_string(trajectory).unwrap(), "{");
        }
    }
    for task in ["missing", "agent-result"] {
        let record = cell(task);
        assert_cell(&record, 1, "scored");
        assert!(record.get("trajectoryPath").is_none());
        assert_eq!(record["outcome"]["reward"], 1.0);
        assert_eq!(record["outcome"].get("toolScope"), Some(&Value::Null));
        let metering = &record["outcome"]["metering"];
        if task == "missing" {
            assert_eq!(metering, "lower_bound");
        } else {
            assert_eq!(record["outcome"]["guestStatus"], "subjectStopped");
            assert_eq!(record["outcome"]["models"]["input"]["known"], 100);
            let cost = metering["complete"]["costUsd"].as_f64().unwrap();
            assert!(cost > 0.0 && (cost - 0.000_027).abs() < 1e-12);
        }
    }
    let record = cell("unpriced");
    assert_cell(&record, 1, "scored");
    assert_eq!(record["outcome"]["metering"], json!({"complete": {}}));
    let summary_path = out.join("summary.json");
    let summary = read_json(&summary_path);
    assert_fields(
        &summary["subjects"][0],
        json!({
            "meanReward": 1.0, "unpricedTrials": 1, "lowerBoundTrials": 1, "completeCostUsd": null,
            "knownInputTokens": 200, "toolScope": null, "infraFailedTrials": 2
        }),
    );
    let known_cost = summary["subjects"][0]["knownCostUsd"].as_f64().unwrap();
    assert!((known_cost - 0.000_027).abs() < 1e-12);

    let mut aggregate = cell("agent-result");
    aggregate["outcome"]
        .as_object_mut()
        .unwrap()
        .remove("toolScope")
        .unwrap();
    write_json(&cell_path("agent-result"), &aggregate);
    assert_failure(
        env.run("artifacts", &["--resume"]),
        "2 infra-failed trial(s)",
    );
    assert_eq!(env.invocations(), invocations);
    let resumed = read_json(&summary_path);
    for (task, scope) in [("agent-result", json!("all")), ("missing", Value::Null)] {
        let trial = resumed["trials"]
            .as_array()
            .unwrap()
            .iter()
            .find(|trial| trial["task"] == task)
            .unwrap();
        assert_eq!(trial["outcome"].get("toolScope"), Some(&scope));
    }
    assert_fields(
        &resumed["subjects"][0],
        json!({"toolScope": "mixed", "providerToolCalls": null}),
    );

    assert_success(env.run(
        "aggregate-only",
        &[
            "--task=tasks/agent-result",
            "--subjects-file=subjects.json",
            "--repeats=2",
        ],
    ));
    let aggregate = read_json(&env.base.join("aggregate-only/summary.json"));
    let subject = &aggregate["subjects"][0];
    assert_fields(
        subject,
        json!({
            "scoredTrials": 2, "totalModelCalls": 0, "toolScope": null, "providerToolCalls": null,
        }),
    );
    let cost = subject["completeCostUsd"].as_f64().unwrap();
    assert!(cost > 0.0 && (cost - 0.000_054).abs() < 1e-12);
}
