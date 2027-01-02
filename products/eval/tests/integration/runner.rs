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

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use maka_host_runtime::application::host::Client as HostClient;
use maka_host_runtime::application::host::discovery;
use maka_mock_ai::{
    ControlPlaneConfig, FinishReason, HttpErrorSpec, MockAiBuilder, MockAiServer, ModelEntry,
    NormalizedRequest, TurnContext, TurnEvent, TurnPlan, Usage,
};
use serde_json::{Value, json};
use tokio::sync::watch;

use super::support::{eval_bin_path, read_json, write_fake_harbor_cli, write_task_toml};

struct IsolatedEnv {
    _root: tempfile::TempDir,
    home: PathBuf,
    tmp: PathBuf,
    workspace: PathBuf,
    bundle: PathBuf,
    empty_cwd: PathBuf,
    seq: AtomicUsize,
    observed_hosts: RefCell<BTreeMap<u64, discovery::Discovery>>,
    host_observed: watch::Sender<bool>,
}

impl IsolatedEnv {
    fn new(link_real_host: bool) -> Self {
        #[cfg(unix)]
        let root = tempfile::Builder::new()
            .prefix("mev-")
            .tempdir_in("/tmp")
            .or_else(|_| tempfile::tempdir())
            .expect("tempdir");
        #[cfg(not(unix))]
        let root = tempfile::Builder::new()
            .prefix("mev-")
            .tempdir()
            .expect("tempdir");

        let base = std::fs::canonicalize(root.path()).unwrap_or_else(|_| root.path().to_path_buf());
        let home = base.join("h");
        let tmp = base.join("t");
        let workspace = base.join("ws");
        let bundle = base.join("bundle");
        let empty_cwd = base.join("cwd");
        for dir in [&home, &tmp, &workspace, &bundle, &empty_cwd] {
            std::fs::create_dir_all(dir).expect("create isolated subdir");
        }
        std::fs::write(workspace.join("task.toml"), "[task]\nname = \"ws\"\n")
            .expect("write task.toml");

        let eval_bin = eval_bin_path();
        stage_executable(&eval_bin, &bundle, "maka-eval");
        if link_real_host {
            stage_executable(&find_helper_binary("maka"), &bundle, "maka");
            stage_executable(
                &find_helper_binary("maka-python-worker"),
                &bundle,
                "maka-python-worker",
            );
        } else {
            for stub in ["maka", "maka-python-worker"] {
                std::fs::write(bundle.join(stub), b"").expect("write bundle placeholder");
            }
        }

        Self {
            _root: root,
            home,
            tmp,
            workspace,
            bundle,
            empty_cwd,
            seq: AtomicUsize::new(0),
            observed_hosts: RefCell::default(),
            host_observed: watch::Sender::new(false),
        }
    }

    fn eval_command(&self) -> StdCommand {
        let bin = self
            .bundle
            .join(format!("maka-eval{}", std::env::consts::EXE_SUFFIX));
        let mut cmd = StdCommand::new(bin);
        cmd.current_dir(&self.empty_cwd)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join("config"))
            .env("XDG_DATA_HOME", self.home.join("data"))
            .env("XDG_STATE_HOME", self.home.join("state"))
            .env("XDG_CACHE_HOME", self.home.join("cache"))
            .env("TMPDIR", &self.tmp)
            .env("TMP", &self.tmp)
            .env("TEMP", &self.tmp)
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost");
        cmd
    }

    fn run_guest_raw(&self, raw_request: &[u8]) -> (Output, PathBuf, PathBuf, PathBuf) {
        let id = self.seq.fetch_add(1, Ordering::SeqCst);
        let artifacts = self.tmp.join(format!("artifacts-{id}"));
        let req_path = self.tmp.join(format!("req-{id}.json"));
        let res_path = artifacts.join("guest-result.json");
        std::fs::write(&req_path, raw_request).expect("write request");
        let out = self
            .eval_command()
            .args(["guest-run", "--request-file"])
            .arg(&req_path)
            .arg("--result-file")
            .arg(&res_path)
            .output()
            .expect("spawn guest-run");
        (out, req_path, res_path, artifacts)
    }

    async fn run_guest_live_status(
        &self,
        base_url: &str,
        max_steps: Option<u32>,
        timeout_ms: Option<u64>,
    ) -> (std::process::ExitStatus, String, Value, PathBuf, PathBuf) {
        self.run_guest_live_with_options(base_url, "deepseek-chat", None, max_steps, timeout_ms)
            .await
    }

    async fn run_guest_live_with_options(
        &self,
        base_url: &str,
        model_id: &str,
        thinking_level: Option<&str>,
        max_steps: Option<u32>,
        timeout_ms: Option<u64>,
    ) -> (std::process::ExitStatus, String, Value, PathBuf, PathBuf) {
        let id = self.seq.fetch_add(1, Ordering::SeqCst);
        let artifacts = self.tmp.join(format!("artifacts-live-{id}"));
        let req_path = self.tmp.join(format!("req-live-{id}.json"));
        let res_path = artifacts.join("guest-result.json");
        let mut req_obj = json!({
            "instruction": "Execute evaluation task.",
            "artifactsDir": artifacts,
            "baseUrl": base_url,
            "apiKey": "sk-eval-key",
            "provider": "deepseek",
            "modelId": model_id,
            "sandboxMode": "danger-full-access",
            "maxSteps": max_steps,
        });
        if let Some(level) = thinking_level {
            req_obj["thinkingLevel"] = json!(level);
        }
        let payload = serde_json::to_vec(&req_obj).unwrap();
        std::fs::write(&req_path, payload).unwrap();

        let mut cmd = self.eval_command();
        cmd.current_dir(&self.workspace);
        cmd.args(["guest-run", "--request-file"])
            .arg(&req_path)
            .arg("--result-file")
            .arg(&res_path);
        if let Some(ms) = timeout_ms {
            cmd.args(["--timeout-ms", &ms.to_string()]);
        }
        let out = self.output_observing_hosts(cmd).await;
        assert!(!req_path.exists());
        let parsed = read_json(&res_path);
        (
            out.status,
            String::from_utf8_lossy(&out.stderr).into_owned(),
            parsed,
            res_path,
            artifacts.join("transcript.json"),
        )
    }

    async fn run_guest_live(
        &self,
        base_url: &str,
        max_steps: Option<u32>,
        timeout_ms: Option<u64>,
    ) -> (Value, PathBuf, PathBuf) {
        let (status, stderr, parsed, res_path, transcript_path) = self
            .run_guest_live_status(base_url, max_steps, timeout_ms)
            .await;
        assert!(status.success(), "guest-run failed: {stderr}");
        (parsed, res_path, transcript_path)
    }

    fn run_harbor(
        &self,
        guest_result: Option<&Path>,
        transcript: Option<&Path>,
        trial_result_json: &Value,
        exit_code: i32,
    ) -> (Output, PathBuf) {
        self.run_harbor_with_args(
            None,
            guest_result,
            transcript,
            trial_result_json,
            exit_code,
            &[],
            &[],
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn run_harbor_with_args(
        &self,
        task_dir: Option<&Path>,
        guest_result: Option<&Path>,
        transcript: Option<&Path>,
        trial_result_json: &Value,
        exit_code: i32,
        extra_args: &[&str],
        extra_env: &[(&str, &str)],
    ) -> (Output, PathBuf) {
        let id = self.seq.fetch_add(1, Ordering::SeqCst);
        let stub_dir = self.tmp.join(format!("harbor-stub-{id}"));
        std::fs::create_dir_all(&stub_dir).unwrap();
        let fake_harbor = write_fake_harbor_cli(
            &stub_dir,
            &json!({
                "strictMaka": true,
                "behavior": {"*": {
                    "guestResultFile": guest_result,
                    "transcriptFile": transcript,
                    "omitTranscript": true,
                    "trialResult": trial_result_json,
                    "exitCode": exit_code,
                }},
            }),
        );
        let out_dir = self.tmp.join(format!("run-out-{id}"));
        let mut cmd = self.eval_command();
        cmd.env("EVAL_API_KEY", "sk-eval-key")
            .envs(extra_env.iter().copied())
            .args(["run", "--task"])
            .arg(task_dir.unwrap_or(&self.workspace))
            .arg("--bundle-dir")
            .arg(&self.bundle)
            .arg("--out")
            .arg(&out_dir)
            .arg("--harbor-bin")
            .arg(&fake_harbor)
            .args([
                "--api-key-env",
                "EVAL_API_KEY",
                "--provider",
                "deepseek",
                "--model",
                "deepseek-chat",
            ])
            .args(extra_args);
        let out = cmd.output().expect("run maka-eval run");
        (out, out_dir.join("run-summary.json"))
    }

    fn host_run_dirs(&self) -> Vec<PathBuf> {
        host_run_dirs(&self.tmp).expect("read guest Host run directories")
    }

    async fn output_observing_hosts(&self, cmd: StdCommand) -> Output {
        self.observed_hosts.borrow_mut().clear();
        self.host_observed.send_replace(false);
        let mut cmd = tokio::process::Command::from(cmd);
        cmd.kill_on_drop(true);
        let output = cmd.output();
        tokio::pin!(output);
        let mut poll = tokio::time::interval(Duration::from_millis(10));
        let mut seen_dirs = HashSet::new();
        loop {
            tokio::select! {
                out = &mut output => return out.expect("run guest-run"),
                _ = poll.tick() => {
                    let tmp = self.tmp.clone();
                    let seen = seen_dirs.clone();
                    let hosts = tokio::task::spawn_blocking(move || discover_hosts(&tmp, &seen))
                        .await
                        .expect("join Host observation")
                        .expect("discover guest Hosts");
                    if !hosts.is_empty() {
                        let mut observed = self.observed_hosts.borrow_mut();
                        for (dir, host) in hosts {
                            seen_dirs.insert(dir);
                            observed.insert(u64::from(host.pid.get()), host);
                        }
                        self.host_observed.send_replace(true);
                    }
                }
            }
        }
    }

    fn assert_host_retired(&self, require_observed: bool) {
        assert!(self.host_run_dirs().is_empty());
        let hosts = self.observed_hosts.borrow();
        assert!(
            !require_observed || !hosts.is_empty(),
            "no Host was observed while guest-run was active"
        );
        for host in hosts.values() {
            #[cfg(unix)]
            assert_pid_exited(libc::pid_t::try_from(host.pid.get()).unwrap());
            #[cfg(windows)]
            {
                use tokio::net::windows::named_pipe::ClientOptions;

                let result = ClientOptions::new().open(&host.endpoint);
                assert!(
                    matches!(result, Err(ref error) if error.kind() == io::ErrorKind::NotFound),
                    "Host pipe {} outlived guest-run: {result:?}",
                    host.endpoint.display()
                );
            }
        }
    }

    async fn retire_live_hosts(&self) -> usize {
        let mut retired = 0;
        for run_dir in self.host_run_dirs() {
            let Ok(disc) = discovery::read(&run_dir.join("root")) else {
                continue;
            };
            if HostClient::retire_with_options(&disc.endpoint, disc.host_epoch, true, true)
                .await
                .unwrap_or(false)
            {
                retired += 1;
            }
            let _ = std::fs::remove_dir_all(&run_dir);
        }
        if retired > 0 {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        retired
    }
}

fn host_run_dirs(tmp: &Path) -> io::Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    for entry in std::fs::read_dir(tmp)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("maka-eval-host-")
        {
            dirs.push(entry.path());
        }
    }
    Ok(dirs)
}

fn discover_hosts(
    tmp: &Path,
    seen_dirs: &HashSet<PathBuf>,
) -> io::Result<Vec<(PathBuf, discovery::Discovery)>> {
    let mut hosts = Vec::new();
    for dir in host_run_dirs(tmp)? {
        if !seen_dirs.contains(&dir)
            && let Ok(host) = discovery::read(&dir.join("root"))
        {
            hosts.push((dir, host));
        }
    }
    Ok(hosts)
}

#[cfg(unix)]
fn assert_pid_exited(pid: libc::pid_t) {
    assert!(pid > 0);
    // SAFETY: signal 0 probes PID existence without sending a signal.
    assert_eq!(
        unsafe { libc::kill(pid, 0) },
        -1,
        "PID {pid} is still alive"
    );
    assert_eq!(
        io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH),
        "PID {pid}"
    );
}

impl Drop for IsolatedEnv {
    fn drop(&mut self) {
        let run_dirs = match host_run_dirs(&self.tmp) {
            Ok(dirs) => dirs,
            Err(error) => {
                eprintln!("failed to scan guest Host run directories during cleanup: {error}");
                return;
            }
        };
        if !run_dirs.is_empty() {
            let _ = std::thread::spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    for run_dir in run_dirs {
                        if let Ok(disc) = discovery::read(&run_dir.join("root")) {
                            let _ = rt.block_on(HostClient::retire_with_options(
                                &disc.endpoint,
                                disc.host_epoch,
                                true,
                                true,
                            ));
                        }
                    }
                }
            })
            .join();
        }
    }
}

fn stage_executable(src: &Path, bundle: &Path, stem: &str) {
    let with_ext = bundle.join(format!("{stem}{}", std::env::consts::EXE_SUFFIX));
    link_or_copy(src, &with_ext);
    #[cfg(windows)]
    link_or_copy(src, &bundle.join(stem));
}

fn link_or_copy(src: &Path, dst: &Path) {
    if dst.exists() {
        return;
    }
    if std::fs::hard_link(src, dst).is_ok() {
        return;
    }
    std::fs::copy(src, dst).expect("copy binary into test bundle");
}

fn find_helper_binary(name: &str) -> PathBuf {
    let env_key = format!("CARGO_BIN_EXE_{name}");
    if let Some(path) = std::env::var_os(&env_key).map(PathBuf::from)
        && path.is_file()
    {
        return path;
    }
    let eval_bin = eval_bin_path();
    let exe_name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    if let Some(profile_dir) = eval_bin.parent() {
        let sibling = profile_dir.join(&exe_name);
        if sibling.is_file() {
            return sibling;
        }
        for dir in [
            profile_dir.parent().map(Path::to_path_buf),
            worktree_common_target_dir(),
        ]
        .into_iter()
        .flatten()
        {
            for profile in ["debug", "release", "ci"] {
                let candidate = dir.join(profile).join(&exe_name);
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
    }
    panic!(
        "missing runtime helper binary {exe_name}; build maka-cli and maka-python-runtime or set {env_key}"
    );
}

fn worktree_common_target_dir() -> Option<PathBuf> {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).parent()?.parent()?;
    let dot_git = std::fs::read_to_string(repo_root.join(".git")).ok()?;
    let gitdir = Path::new(dot_git.strip_prefix("gitdir:")?.trim());
    Some(gitdir.parent()?.parent()?.parent()?.join("target"))
}

enum MockMode {
    Retry429AndDelegateSubagent { workspace_path: String },
    MaxStepsSlowSecondTurn,
    SlowFirstTurn,
    SingleTurnRecord { recorded: Arc<Mutex<Vec<Value>>> },
    Unauthorized401,
}

fn usage_with_cache(input: u64, output: u64, cached: Option<u64>) -> Usage {
    let mut u = Usage::new(input, output);
    if let Some(c) = cached {
        u = u.with_cache_read(c);
    }
    u
}

async fn start_mock_provider(mode: MockMode) -> MockAiServer {
    start_mock_provider_with_host_sync(mode, None).await
}

async fn start_mock_provider_with_host_sync(
    mode: MockMode,
    wait_host: Option<watch::Receiver<bool>>,
) -> MockAiServer {
    let mode = Arc::new(mode);
    MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![
                ModelEntry::simple("deepseek-chat"),
                ModelEntry::simple("deepseek-flash"),
            ],
            ..Default::default()
        })
        .handler_async(move |req: NormalizedRequest, ctx: TurnContext| {
            let mode = Arc::clone(&mode);
            let wait_host = wait_host.clone();
            async move {
                if let Some(mut rx) = wait_host {
                    tokio::time::timeout(Duration::from_secs(10), rx.wait_for(|seen| *seen))
                        .await
                        .expect("observe live Host before mock provider responds")
                        .expect("Host observation channel");
                }
                let call_idx = ctx.global_turn;
                if matches!(mode.as_ref(), MockMode::Retry429AndDelegateSubagent { .. })
                    && call_idx == 1
                {
                    return Some(TurnPlan::http_error(HttpErrorSpec::rate_limit(
                        Some(0),
                        "rate limit",
                    )));
                }
                Some(match mode.as_ref() {
                MockMode::Retry429AndDelegateSubagent { workspace_path } => {
                    let msgs = req.raw_body["messages"].to_string();
                    if call_idx == 2 {
                        let code = format!(
                            r#"// @exec: {{"max_output_tokens": 300}}
                    const missing = await tools.Read({{ path: "missing-eval-fixture.txt" }});
                    if (missing.kind !== "failed") {{
                      throw new Error("Read unexpectedly succeeded");
                    }}
                    const ml = await tools.ModelList({{ request: {{ kind: "start" }} }});
                    const backend = ml.choices.find(c => c.selection.kind === "model").selection;
                    const created = await tools.SessionCreate({{
                      title: "Delegate worker check",
                      labels: [],
                      backend,
                      workspace: {{ kind: "directory", path: {} }}
                    }});
                    const cid = created.session.id;
                    await tools.SessionSend({{ sessionId: cid, message: "DELEGATED_CHILD_PROMPT", onComplete: "none" }});
                    let reads = 0;
                    let done = false;
                    for (let i = 0; i < 100; i++) {{
                      reads++;
                      const h = await tools.SessionRead({{ sessionId: cid, position: "start" }});
                      if (JSON.stringify(h).includes("CHILD_DONE_TOKEN")) {{
                        done = true;
                        break;
                      }}
                      await new Promise(r => setTimeout(r, 40));
                    }}
                    if (!done) throw new Error("CHILD_DONE_TOKEN not observed");
                    text("DELEGATION_COMPLETE:" + cid + ":" + reads + "\n" + "x".repeat(1500) + "\nTAIL_MARKER");
                    "#,
                            serde_json::to_string(workspace_path).unwrap()
                        );
                        TurnPlan::new()
                            .push_tool_call("call_1", "exec", json!({ "code": code }))
                            .with_usage(usage_with_cache(100, 20, Some(20)).with_reasoning(7).with_cache_creation(3))
                            .finish(FinishReason::ToolCalls)
                    } else if msgs.contains("DELEGATED_CHILD_PROMPT")
                        && !msgs.contains("DELEGATION_COMPLETE:")
                    {
                        TurnPlan::new()
                            .push_text("CHILD_DONE_TOKEN")
                            .with_usage(usage_with_cache(500, 100, Some(20)).with_reasoning(13).with_cache_creation(4))
                            .finish(FinishReason::Stop)
                    } else {
                        TurnPlan::new()
                            .push_text("Parent task completed.")
                            .with_usage(usage_with_cache(150, 30, Some(20)).with_reasoning(5).with_cache_creation(2))
                            .finish(FinishReason::Stop)
                    }
                }
                MockMode::MaxStepsSlowSecondTurn => {
                    if call_idx == 1 {
                        TurnPlan::new()
                            .push_tool_call(
                                "call_step1",
                                "exec",
                                json!({ "code": r#"// @exec: {"max_output_tokens": 200}
text("step-1-ok");
for (let i = 0; i < 8; i++) {
    image("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=");
}"# }),
                            )
                            .with_usage(usage_with_cache(80, 20, Some(20)))
                            .finish(FinishReason::ToolCalls)
                    } else {
                        TurnPlan::new()
                            .push_text("Continuing step 2...")
                            .push(TurnEvent::Delay { ms: 2000 })
                            .push(TurnEvent::TruncateEof)
                    }
                }
                MockMode::SlowFirstTurn => TurnPlan::new()
                    .push_text("Working...")
                    .push(TurnEvent::Delay { ms: 120_000 })
                    .push(TurnEvent::TruncateEof),
                MockMode::SingleTurnRecord { recorded } => {
                    recorded.lock().unwrap().push(req.raw_body.clone());
                    TurnPlan::new()
                        .push_text("Recorded completion.")
                        .with_usage(usage_with_cache(100, 20, Some(20)))
                        .finish(FinishReason::Stop)
                }
                MockMode::Unauthorized401 => TurnPlan::http_error(HttpErrorSpec::new(
                    401,
                    "authentication_error",
                    "invalid api key",
                )),
            })
            }
        })
        .start()
        .await
        .expect("start mock-ai server")
}
#[test]
fn guest_run_unlinks_secret_request_and_records_infra_failure() {
    let env = IsolatedEnv::new(false);

    let (out, req, res, _) = env.run_guest_raw(br#"{"apiKey":"sk-top-secret""#);
    assert!(!out.status.success());
    assert!(!req.exists(), "secret request file must be deleted");
    let parsed = read_json(&res);
    assert!(parsed["infraFailed"].is_object());
    assert!(
        parsed["infraFailed"]["infraError"]
            .as_str()
            .unwrap()
            .contains("invalid guest request JSON")
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        struct RestorePerms(PathBuf);
        impl Drop for RestorePerms {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
            }
        }

        let ro_dir = env.tmp.join("ro-req-dir");
        std::fs::create_dir_all(&ro_dir).unwrap();
        let ro_req = ro_dir.join("req.json");
        let sentinel = ro_dir.join("sentinel");
        let valid_req = serde_json::to_vec(&json!({
            "instruction": "noop",
            "artifactsDir": env.tmp.join("ro-artifacts"),
            "apiKey": "sk-top-secret-ro",
            "provider": "deepseek",
            "modelId": "deepseek-chat",
            "sandboxMode": "danger-full-access",
        }))
        .unwrap();
        std::fs::write(&ro_req, &valid_req).unwrap();
        std::fs::write(&sentinel, b"").unwrap();
        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let _restore = RestorePerms(ro_dir);

        if std::fs::remove_file(&sentinel).is_err() {
            let ro_res = env.tmp.join("ro-artifacts").join("guest-result.json");
            let ro_out = env
                .eval_command()
                .args(["guest-run", "--request-file"])
                .arg(&ro_req)
                .arg("--result-file")
                .arg(&ro_res)
                .output()
                .expect("spawn guest-run with unwritable request dir");
            assert!(!ro_out.status.success());
            assert!(ro_req.exists());
            let ro_parsed = read_json(&ro_res);
            assert!(ro_parsed["infraFailed"].is_object());
            assert!(
                ro_parsed["infraFailed"]["infraError"]
                    .as_str()
                    .unwrap()
                    .contains("failed to remove secret request file")
            );
            assert!(env.host_run_dirs().is_empty());
        }
    }
}

#[tokio::test]
async fn guest_run_completed_accounts_delegated_subagents_retries_429_and_keeps_host_alive() {
    let env = IsolatedEnv::new(true);
    let mock_server = start_mock_provider(MockMode::Retry429AndDelegateSubagent {
        workspace_path: env.workspace.to_string_lossy().into_owned(),
    })
    .await;

    let (guest_json, res_path, transcript_path) = env
        .run_guest_live(&mock_server.base_url(), Some(5), None)
        .await;
    let completed = &guest_json["completed"];
    assert!(completed.is_object());
    assert_eq!(completed["settlement"]["metering"], "lower_bound");
    assert!(completed["settlement"].get("inputTokens").is_none());
    assert!(completed["settlement"].get("cacheTokens").is_none());
    assert!(completed["settlement"].get("outputTokens").is_none());
    assert_eq!(completed["evidence"]["stepsObserved"], 2);

    let evidence = &completed["evidence"];
    let host_usage = &evidence["hostUsage"];
    let usage = &host_usage["summary"];
    assert_eq!(usage["pending"], json!({"models": 0, "tools": 0}));
    assert_eq!(usage["tools"]["calls"], 1);
    assert_eq!(usage["tools"]["success"], 1);
    assert_eq!(usage["tools"]["error"], 0);
    assert_eq!(
        usage["byTool"],
        json!([{"name": "exec", "totals": usage["tools"]}])
    );
    assert_eq!(
        usage["byModel"],
        json!([{"modelId": "deepseek-chat", "totals": usage["models"]}])
    );
    assert_eq!(host_usage["nextCursor"], Value::Null);

    let transcript = read_json(&transcript_path);
    assert_eq!(transcript.as_object().unwrap().len(), 3);
    assert!(transcript.get("through").is_some());
    let root_session_id = transcript["sessionId"].as_str().unwrap();
    let root_chunks: Vec<_> = transcript["pages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|page| page["chunks"].as_array().unwrap())
        .collect();
    let (cid, reads) = root_chunks
        .iter()
        .filter_map(|chunk| chunk["text"].as_str())
        .find_map(|text| {
            let (_, marker) = text.split_once("DELEGATION_COMPLETE:")?;
            let (cid, reads) = marker.split_once(':')?;
            let reads = reads.split(|ch: char| !ch.is_ascii_digit()).next()?;
            Some((cid, reads.parse::<u64>().ok()?))
        })
        .expect("delegation completed with an observed poll count");
    assert!(reads > 0);
    let cell = &evidence["cellTools"];
    assert_eq!(cell["totals"]["calls"], 4 + reads);
    assert_eq!(cell["totals"]["success"], 3 + reads);
    assert_eq!(cell["totals"]["error"], 1);
    let by_tool: Vec<_> = cell["byTool"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| {
            (
                tool["name"].as_str().unwrap(),
                tool["totals"]["calls"].as_u64().unwrap(),
                tool["totals"]["error"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        by_tool,
        [
            ("ModelList", 1, 0),
            ("Read", 1, 1),
            ("SessionCreate", 1, 0),
            ("SessionRead", reads, 0),
            ("SessionSend", 1, 0)
        ]
    );

    let models = &usage["models"];
    let calls = evidence["modelCalls"].as_array().unwrap();
    assert_eq!(calls.len(), 4);
    assert_eq!(models["calls"], 4);
    assert_eq!(models["success"], 3);
    assert_eq!(models["error"], 1);
    let run_id = &evidence["execution"]["runId"];
    let retry = &calls[0];
    assert_eq!(retry["outcome"], "error");
    assert_eq!(retry["sessionId"], root_session_id);
    assert_eq!(retry["inputTokens"], Value::Null);
    assert_eq!(retry["origin"]["link"]["run"], *run_id);
    assert_eq!(
        retry["origin"]["link"]["step"],
        calls[1]["origin"]["link"]["step"]
    );
    assert_ne!(
        retry["origin"]["link"]["attempt"],
        calls[1]["origin"]["link"]["attempt"]
    );

    for (call, (input, output, reasoning, cache_write)) in
        calls[1..]
            .iter()
            .zip([(100, 20, 7, 3), (500, 100, 13, 4), (150, 30, 5, 2)])
    {
        assert_eq!(call["outcome"], "success");
        assert_eq!(call["modelId"], "deepseek-chat");
        assert_eq!(call["inputTokens"], input);
        assert_eq!(call["cacheReadTokens"], 20);
        assert_eq!(call["cacheWriteTokens"], cache_write);
        assert_eq!(call["outputTokens"], output);
        assert_eq!(call["reasoningTokens"], reasoning);
        let cost = call["costUsd"].as_f64().unwrap();
        assert!(cost.is_finite() && cost > 0.0);
        let duration = call["durationMs"].as_f64().unwrap();
        assert!(duration.is_finite() && duration >= 0.0);
    }

    for call in [&calls[1], &calls[3]] {
        assert_eq!(call["sessionId"], root_session_id);
        let link = &call["origin"]["link"];
        assert_eq!(link["run"], *run_id);
        assert_eq!(
            root_chunks
                .iter()
                .filter(|chunk| {
                    chunk["runId"] == link["run"]
                        && chunk["modelPart"]["stepId"] == link["step"]
                        && chunk["modelPart"]["attemptId"] == link["attempt"]
                })
                .count(),
            1,
            "expected one transcript model part for {link}"
        );
    }

    let child = &calls[2];
    assert_eq!(child["sessionId"], cid);
    assert_ne!(child["origin"]["link"]["run"], *run_id);

    let trajectory = read_json(&transcript_path.with_file_name("trajectory.json"));
    assert_eq!(trajectory["schema_version"], "ATIF-v1.8");
    assert_eq!(trajectory["session_id"], root_session_id);
    let steps = trajectory["steps"].as_array().unwrap();
    for (index, step) in steps.iter().enumerate() {
        assert_eq!(step["step_id"], index + 1);
    }
    let agent_steps: Vec<_> = steps
        .iter()
        .filter(|step| step["source"] == "agent")
        .collect();
    assert_eq!(agent_steps.len(), 2);
    assert_eq!(agent_steps[0]["metrics"]["prompt_tokens"], 100);
    assert_eq!(agent_steps[1]["metrics"]["prompt_tokens"], 150);
    let [call] = agent_steps[0]["tool_calls"].as_array().unwrap().as_slice() else {
        panic!("expected one outer exec call");
    };
    let result = &agent_steps[0]["observation"]["results"][0];
    assert_eq!(result["source_call_id"], call["tool_call_id"]);
    assert_eq!(call["function_name"], "exec");
    assert!(call["arguments"].is_object());
    assert_eq!(result["extra"]["is_error"], false);
    assert_eq!(result["extra"]["archived"], true);
    let content: Value = serde_json::from_str(result["content"].as_str().unwrap()).unwrap();
    assert_eq!(content["cellStatus"]["state"], "completed");
    assert!(
        content["page"]["content"]
            .as_str()
            .unwrap()
            .contains("DELEGATION_COMPLETE:")
    );
    assert!(
        content["tailPreview"]
            .as_str()
            .unwrap()
            .contains("TAIL_MARKER")
    );
    let children = result["extra"]["children"].as_array().unwrap();
    assert!(
        children.contains(&json!({"name": "Read", "settlement": "returned", "is_error": true}))
    );
    assert!(trajectory["final_metrics"].get("total_cost_usd").is_none());

    for (field, counter) in [
        ("inputTokens", "input"),
        ("outputTokens", "output"),
        ("cacheReadTokens", "cacheRead"),
        ("cacheWriteTokens", "cacheWrite"),
        ("reasoningTokens", "reasoning"),
    ] {
        let known = calls
            .iter()
            .filter_map(|call| call[field].as_u64())
            .sum::<u64>();
        let missing = calls.iter().filter(|call| call[field].is_null()).count();
        assert_eq!(models[counter], json!({"known": known, "missing": missing}));
    }
    let duration_ms = calls
        .iter()
        .map(|call| call["durationMs"].as_f64().unwrap())
        .sum::<f64>();
    assert_eq!(models["durationMs"], duration_ms);
    let cost_usd = calls
        .iter()
        .filter_map(|call| call["costUsd"].as_f64())
        .sum::<f64>();
    assert!((cost_usd - models["cost"]["knownUsd"].as_f64().unwrap()).abs() < 1e-12);

    assert_eq!(env.host_run_dirs().len(), 1);
    assert_eq!(env.retire_live_hosts().await, 1);

    let (run_out, summary_path) = env.run_harbor(
        Some(&res_path),
        Some(&transcript_path),
        &json!({ "verifier_result": { "rewards": { "reward": 0.0 } }, "exception_info": Value::Null }),
        0,
    );
    assert!(
        run_out.status.success(),
        "{}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let summary = read_json(&summary_path);
    assert_eq!(summary["reward"], 0.0);
    assert_eq!(summary["guest"]["status"], "completed");
    assert_eq!(summary["guest"]["usage"]["models"]["input"]["known"], 750);
    assert_eq!(summary["guest"]["usage"]["byTool"], usage["byTool"]);
    assert_eq!(summary["guest"]["usage"]["byModel"], usage["byModel"]);
    assert_eq!(summary["guest"]["cellTools"], *cell);
    assert_eq!(summary["guest"]["modelCalls"], evidence["modelCalls"]);
    let known_usd = summary["guest"]["usage"]["models"]["cost"]["knownUsd"]
        .as_f64()
        .unwrap();
    assert!(known_usd.is_finite() && known_usd > 0.0);
    assert_eq!(summary["guest"]["metering"], "lower_bound");
    assert_eq!(summary["guest"]["costUsd"], Value::Null);
}

#[tokio::test]
async fn guest_run_max_steps_stops_in_flight_stream_retires_host_and_passes_validation() {
    let env = IsolatedEnv::new(true);
    let mock_server = start_mock_provider_with_host_sync(
        MockMode::MaxStepsSlowSecondTurn,
        Some(env.host_observed.subscribe()),
    )
    .await;

    let (guest_json, res_path, transcript_path) = env
        .run_guest_live(&mock_server.base_url(), Some(1), None)
        .await;
    let stopped = &guest_json["subjectStopped"];
    assert!(stopped.is_object());
    assert!(
        stopped["stopReason"]
            .as_str()
            .unwrap()
            .contains("exceeded maxSteps (1)")
    );
    assert_eq!(stopped["settlement"]["metering"], "lower_bound");
    assert!(stopped["settlement"].get("inputTokens").is_none());
    assert!(stopped["settlement"].get("cacheTokens").is_none());
    assert!(stopped["settlement"].get("outputTokens").is_none());
    assert_eq!(stopped["evidence"]["stepsObserved"], 1);
    assert_eq!(
        stopped["evidence"]["hostUsage"]["summary"]["models"]["input"]["known"],
        80
    );
    let trajectory = read_json(&transcript_path.with_file_name("trajectory.json"));
    let result = &trajectory["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step.get("observation").is_some())
        .unwrap()["observation"]["results"][0];
    let content = result["content"].as_str().unwrap();
    assert!(content.encode_utf16().count() > 800);
    assert_ne!(result["extra"]["archived"], true);
    let parts: Vec<Value> = serde_json::from_str(content).unwrap();
    assert!(parts.iter().any(|part| {
        part["text"]
            .as_str()
            .is_some_and(|text| text.contains("step-1-ok"))
    }));
    assert_eq!(
        parts
            .iter()
            .filter(|part| part["kind"] == "artifact")
            .count(),
        8
    );
    let stopped_summary_usage = &stopped["evidence"]["hostUsage"]["summary"];
    let calls = stopped["evidence"]["modelCalls"].as_array().unwrap();
    let settled_calls = stopped_summary_usage["models"]["calls"].as_u64().unwrap();
    let pending_models = stopped_summary_usage["pending"]["models"].as_u64().unwrap();
    assert_eq!(calls.len() as u64, settled_calls);
    assert_eq!(settled_calls + pending_models, 2);
    assert_eq!(calls[0]["outcome"], "success");
    assert_eq!(calls[0]["inputTokens"], 80);
    assert_eq!(calls[0]["cacheReadTokens"], 20);
    assert_eq!(calls[0]["outputTokens"], 20);
    match calls.as_slice() {
        [_] => assert_eq!(pending_models, 1),
        [_, aborted] => {
            assert_eq!(aborted["outcome"], "aborted");
            assert_eq!(aborted["inputTokens"], Value::Null);
            let duration_ms = aborted["durationMs"].as_f64().unwrap();
            assert!(duration_ms.is_finite() && duration_ms >= 0.0);
        }
        _ => panic!("expected one or two model calls"),
    }
    env.assert_host_retired(true);

    let (run_out, stopped_summary_path) = env.run_harbor(
        Some(&res_path),
        Some(&transcript_path),
        &json!({ "verifier_result": { "rewards": { "reward": 0.0 } }, "exception_info": Value::Null }),
        0,
    );
    assert!(
        run_out.status.success(),
        "{}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let stopped_summary = read_json(&stopped_summary_path);
    assert_eq!(stopped_summary["reward"], 0.0);
    assert_eq!(stopped_summary["guest"]["status"], "subjectStopped");
    assert_eq!(stopped_summary["guest"]["metering"], "lower_bound");
    assert_eq!(stopped_summary["guest"]["costUsd"], Value::Null);
    assert_eq!(
        stopped_summary["guest"]["modelCalls"],
        stopped["evidence"]["modelCalls"]
    );
}

#[test]
fn run_command_persists_summary_and_surfaces_root_cause_on_infra_failure() {
    let env = IsolatedEnv::new(false);
    let infra_guest_path = env.tmp.join("infra-guest-result.json");
    std::fs::write(
        &infra_guest_path,
        serde_json::to_vec(&json!({
            "infraFailed": {
                "infraError": "maka host serve exited before printing ready line",
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let (run_out, summary_path) = env.run_harbor(
        Some(&infra_guest_path),
        None,
        &json!({
            "verifier_result": Value::Null,
            "agent_setup": {"started_at": "2026-12-20T00:00:00Z", "finished_at": "2026-12-20T00:00:01.250Z"},
            "agent_execution": {"started_at": "2026-12-20T00:00:02Z", "finished_at": "2026-12-20T00:00:04.500Z"},
            "verifier": {"started_at": "2026-12-20T00:00:05Z", "finished_at": "2026-12-20T00:00:05.500Z"},
            "exception_info": { "exception_type": "MakaInfraError", "message": "guest-run exited with 1" },
        }),
        1,
    );
    assert!(!run_out.status.success());
    assert!(String::from_utf8_lossy(&run_out.stderr).contains(
        "guest infrastructure failed: maka host serve exited before printing ready line"
    ));
    assert!(summary_path.is_file());
    let summary = read_json(&summary_path);
    assert_eq!(summary["agentSetupMs"], 1250);
    assert_eq!(summary["agentExecutionMs"], 2500);
    assert_eq!(summary["verifierMs"], 500);
    assert_eq!(summary["guest"]["status"], "infraFailed");
    assert!(summary["guest"].get("usage").is_none());
    assert!(summary["guest"].get("metering").is_none());
    assert_eq!(
        summary["exceptionInfo"]["exception_type"],
        json!("MakaInfraError")
    );
}

#[test]
fn run_cli_config_contract_and_corrupt_guest_result() {
    let env = IsolatedEnv::new(false);
    let trial_ok = json!({ "verifier_result": { "rewards": { "reward": 1.0 } }, "exception_info": Value::Null });

    let task_frac = write_task_toml(&env.tmp.join("task-frac"), "ws-frac", Some(10.5));
    let (task_budget_out, task_budget_summary) =
        env.run_harbor_with_args(Some(&task_frac), None, None, &trial_ok, 0, &[], &[]);
    assert!(!task_budget_out.status.success());
    let task_budget_summary_json = read_json(&task_budget_summary);
    assert_eq!(task_budget_summary_json["reward"], Value::Null);
    let task_budget_cfg = read_json(
        &task_budget_summary
            .parent()
            .unwrap()
            .join("harbor-job-config.json"),
    );
    assert_eq!(task_budget_cfg["agents"][0]["override_timeout_sec"], 40.5);
    assert_eq!(task_budget_cfg["agents"][0]["kwargs"]["timeout_ms"], 10_500);
    let init_compose = task_budget_summary
        .parent()
        .unwrap()
        .join("harbor-init-compose.yaml");
    assert_eq!(
        task_budget_cfg["environment"]["extra_docker_compose"],
        json!([init_compose])
    );
    assert_eq!(
        std::fs::read_to_string(init_compose).unwrap(),
        "services:\n  main:\n    init: true\n"
    );

    let (explicit_out, explicit_summary_path) = env.run_harbor_with_args(
        Some(&task_frac),
        None,
        None,
        &trial_ok,
        0,
        &[
            "--max-steps",
            "3",
            "--timeout-ms",
            "15000",
            "--thinking-level",
            "low",
            "--verifier-env",
            "HOST_MARKER",
            "--verifier-env",
            "JUDGE_API_KEY=${SYNTH_JUDGE_KEY}",
        ],
        &[
            ("HOST_MARKER", "synth-marker-secret"),
            ("SYNTH_JUDGE_KEY", "sk-synth-judge-secret"),
        ],
    );
    assert!(!explicit_out.status.success());
    let explicit_cfg_raw = std::fs::read_to_string(
        explicit_summary_path
            .parent()
            .unwrap()
            .join("harbor-job-config.json"),
    )
    .unwrap();
    assert!(!explicit_cfg_raw.contains("synth-marker-secret"));
    assert!(!explicit_cfg_raw.contains("sk-synth-judge-secret"));
    let explicit_cfg: Value = serde_json::from_str(&explicit_cfg_raw).unwrap();
    assert!(explicit_cfg.get("verifier").is_none());
    assert_eq!(explicit_cfg["agents"][0]["override_timeout_sec"], 45.0);
    assert_eq!(explicit_cfg["agents"][0]["kwargs"]["max_steps"], 3);
    assert_eq!(explicit_cfg["agents"][0]["kwargs"]["timeout_ms"], 15_000);
    assert_eq!(explicit_cfg["agents"][0]["kwargs"]["thinking_level"], "low");
    let explicit_summary = read_json(&explicit_summary_path);
    let argv_verifier_path = Path::new(explicit_summary["harborResultPath"].as_str().unwrap())
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("argv-verifier-env.json");
    assert_eq!(
        read_json(&argv_verifier_path),
        json!([
            "HOST_MARKER=${HOST_MARKER}",
            "JUDGE_API_KEY=${SYNTH_JUDGE_KEY}"
        ])
    );

    let rejected_out_dir = env.tmp.join("rejected-verifier-env");
    let rejected = env
        .eval_command()
        .env("EVAL_API_KEY", "sk-eval-key")
        .args(["run", "--task"])
        .arg(&env.workspace)
        .arg("--bundle-dir")
        .arg(&env.bundle)
        .arg("--out")
        .arg(&rejected_out_dir)
        .args([
            "--api-key-env",
            "EVAL_API_KEY",
            "--provider",
            "deepseek",
            "--model",
            "deepseek-chat",
            "--verifier-env",
            "JUDGE_KEY=sk-synth-stderr-secret",
        ])
        .output()
        .expect("run invalid verifier-env");
    assert!(!rejected.status.success());
    let rejected_stderr = String::from_utf8_lossy(&rejected.stderr);
    assert!(rejected_stderr.contains("only host env references"));
    assert!(rejected_stderr.contains("JUDGE_KEY"));
    assert!(!rejected_stderr.contains("sk-synth-stderr-secret"));
    assert!(!rejected_out_dir.exists());

    let corrupt_guest = env.tmp.join("corrupt-guest.json");
    std::fs::write(&corrupt_guest, br"{corrupt").unwrap();
    let (corrupt_out, corrupt_summary_path) =
        env.run_harbor(Some(&corrupt_guest), None, &trial_ok, 0);
    assert!(!corrupt_out.status.success());
    assert!(String::from_utf8_lossy(&corrupt_out.stderr).contains("invalid guest-result.json"));
    let corrupt_summary = read_json(&corrupt_summary_path);
    assert_eq!(corrupt_summary["reward"], Value::Null);
    assert_eq!(corrupt_summary["guest"]["status"], "infraFailed");
    assert!(
        corrupt_summary["guest"]["infraError"]
            .as_str()
            .unwrap()
            .contains("invalid guest-result.json")
    );
}

#[tokio::test]
async fn guest_run_forwards_thinking_level_and_settles_complete_metering() {
    let env = IsolatedEnv::new(true);
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let mock_server = start_mock_provider(MockMode::SingleTurnRecord {
        recorded: Arc::clone(&recorded),
    })
    .await;

    let (ok_status, ok_stderr, ok_guest, ok_res_path, ok_transcript_path) = env
        .run_guest_live_with_options(
            &mock_server.base_url(),
            "deepseek-flash",
            Some("low"),
            None,
            None,
        )
        .await;
    assert!(ok_status.success(), "guest-run failed: {ok_stderr}");
    let completed = &ok_guest["completed"];
    assert!(completed.is_object());
    let settlement = &completed["settlement"];
    assert_eq!(settlement["inputTokens"], 100);
    assert_eq!(settlement["cacheTokens"], 20);
    assert_eq!(settlement["outputTokens"], 20);
    let known_usd = completed["evidence"]["hostUsage"]["summary"]["models"]["cost"]["knownUsd"]
        .as_f64()
        .unwrap();
    assert!(known_usd.is_finite() && known_usd > 0.0);
    assert_eq!(
        settlement["metering"]["complete"]["costUsd"]
            .as_f64()
            .unwrap(),
        known_usd
    );
    let trajectory = read_json(&ok_transcript_path.with_file_name("trajectory.json"));
    assert_eq!(trajectory["agent"]["model_name"], "deepseek-flash");
    let steps = trajectory["steps"].as_array().unwrap();
    let model = steps.iter().find(|step| step["source"] == "agent").unwrap();
    assert_eq!(
        model["metrics"],
        json!({"prompt_tokens": 100, "completion_tokens": 20, "cached_tokens": 20, "cost_usd": known_usd})
    );
    assert_eq!(
        trajectory["final_metrics"],
        json!({"total_prompt_tokens": 100, "total_completion_tokens": 20, "total_cached_tokens": 20,
               "total_cost_usd": known_usd, "total_steps": steps.len()})
    );
    assert!(
        model["timestamp"]
            .as_str()
            .unwrap()
            .parse::<jiff::Timestamp>()
            .is_ok()
    );
    let blocked_trajectory = env.tmp.join("artifacts-live-1/trajectory.json");
    std::fs::create_dir_all(&blocked_trajectory).unwrap();
    let (blocked_status, blocked_stderr, blocked_guest, _, blocked_transcript) = env
        .run_guest_live_with_options(
            &mock_server.base_url(),
            "deepseek-flash",
            Some("low"),
            None,
            None,
        )
        .await;
    assert!(blocked_status.success(), "{blocked_stderr}");
    assert!(blocked_stderr.contains("warning: failed to export ATIF trajectory"));
    assert_eq!(blocked_guest["completed"]["settlement"], *settlement);
    assert!(blocked_guest["completed"]["evidence"].is_object());
    assert!(blocked_trajectory.is_dir());
    let mut artifacts: Vec<_> = std::fs::read_dir(blocked_trajectory.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    artifacts.sort_unstable();
    assert_eq!(
        artifacts,
        [
            "guest-result.json",
            "host-serve.stderr.log",
            "trajectory.json",
            "transcript.json"
        ]
    );
    assert!(read_json(&blocked_transcript)["pages"].is_array());
    assert_eq!(env.retire_live_hosts().await, 2);
    {
        let bodies = recorded.lock().unwrap();
        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[0]["reasoning"]["effort"], "low");
    }

    let (clean_out, clean_summary_path) = env.run_harbor(
        Some(&ok_res_path),
        Some(&ok_transcript_path),
        &json!({ "verifier_result": { "rewards": { "reward": 1.0 } }, "exception_info": Value::Null }),
        0,
    );
    assert!(
        clean_out.status.success(),
        "{}",
        String::from_utf8_lossy(&clean_out.stderr)
    );
    let clean_summary = read_json(&clean_summary_path);
    assert!(clean_summary.get("trajectoryPath").is_none());
    assert_eq!(clean_summary["guest"]["toolScope"], "provider");
    assert_eq!(clean_summary["reward"], 1.0);
    assert_eq!(clean_summary["guest"]["metering"], "complete");
    assert_eq!(
        clean_summary["guest"]["costUsd"].as_f64().unwrap(),
        known_usd
    );

    let trial = json!({
        "verifier_result": {"rewards": {"reward": 1.0}}, "reward_valid": false, "exception_info": null
    });
    let (rejected, path) = env.run_harbor(Some(&ok_res_path), Some(&ok_transcript_path), &trial, 0);
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("reward_valid=false"));
    assert_eq!(read_json(&path).get("reward"), Some(&Value::Null));
}

#[tokio::test]
async fn guest_run_enforces_pre_start_timeout() {
    let env = IsolatedEnv::new(true);
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let mock_server = start_mock_provider(MockMode::SingleTurnRecord {
        recorded: Arc::clone(&recorded),
    })
    .await;

    let (t_status, _, t_guest, _, _) = env
        .run_guest_live_with_options(
            &mock_server.base_url(),
            "deepseek-chat",
            None,
            None,
            Some(1),
        )
        .await;
    assert!(!t_status.success());
    assert!(
        t_guest["infraFailed"]["infraError"]
            .as_str()
            .unwrap()
            .contains("agent timeout budget (1 ms) exhausted")
    );
    env.assert_host_retired(false);
    assert!(recorded.lock().unwrap().is_empty());
}

#[tokio::test]
async fn guest_run_mid_run_timeout_stops_execution_and_retires_host() {
    let env = IsolatedEnv::new(true);
    let slow_server = start_mock_provider_with_host_sync(
        MockMode::SlowFirstTurn,
        Some(env.host_observed.subscribe()),
    )
    .await;

    let (mid_status, mid_stderr, mid_guest, _, _) = env
        .run_guest_live_with_options(
            &slow_server.base_url(),
            "deepseek-chat",
            None,
            None,
            Some(30_000),
        )
        .await;
    assert!(mid_status.success(), "guest-run failed: {mid_stderr}");
    let mid_stopped = &mid_guest["subjectStopped"];
    assert!(mid_stopped.is_object());
    assert!(
        mid_stopped["stopReason"]
            .as_str()
            .unwrap()
            .contains("execution timed out after")
    );
    assert_eq!(mid_stopped["settlement"]["metering"], "lower_bound");
    assert!(mid_stopped["settlement"].get("inputTokens").is_none());
    env.assert_host_retired(true);
}

#[test]
fn maka_host_agent_python_unit_tests() {
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    let python = if cfg!(windows) { "python" } else { "python3" };
    let out = StdCommand::new(python)
        .current_dir(manifest_dir)
        .env("PYTHON_COLORS", "0")
        .env_remove("FORCE_COLOR")
        .args(["-B", "tests/test_maka_host_agent.py", "-v"])
        .output()
        .unwrap_or_else(|e| panic!("failed to spawn {python}: {e}"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "Python unit tests failed ({}):\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        stderr,
    );
    let count = stderr.lines().find_map(|line| {
        let mut fields = line.strip_prefix("Ran ")?.split_whitespace();
        let count = fields.next()?.parse::<usize>().ok()?;
        matches!(fields.next(), Some("test" | "tests")).then_some(count)
    });
    assert!(count.is_some_and(|count| count > 0), "{stderr}");
    assert_eq!(stderr.lines().last(), Some("OK"), "{stderr}");
    assert!(!stderr.contains("skipped="), "{stderr}");
}

#[tokio::test]
async fn guest_run_provider_401_fails_as_infra_and_retires_host() {
    let env = IsolatedEnv::new(true);
    let mock_server = start_mock_provider_with_host_sync(
        MockMode::Unauthorized401,
        Some(env.host_observed.subscribe()),
    )
    .await;

    let (status, stderr, guest_json, res_path, _) = env
        .run_guest_live_status(&mock_server.base_url(), None, None)
        .await;
    assert!(!status.success());
    assert!(stderr.contains("401"), "unexpected stderr: {stderr}");
    let infra = &guest_json["infraFailed"];
    assert!(infra.is_object());
    let infra_error = infra["infraError"].as_str().unwrap();
    assert!(infra_error.contains("401"));
    assert!(!infra_error.contains("Host startup ready"), "{infra_error}");
    assert_eq!(infra["evidence"]["execution"]["state"]["kind"], "failed");
    assert!(infra.get("settlement").is_none());
    let host_stderr = std::fs::read(res_path.parent().unwrap().join("host.stderr.log"))
        .expect("abnormal session exit must persist host.stderr.log");
    assert!(!host_stderr.is_empty());
    env.assert_host_retired(true);

    let blocked_artifacts = env.tmp.join("artifacts-transcript-dir");
    std::fs::create_dir_all(blocked_artifacts.join("transcript.json")).unwrap();
    let blocked_req = env.tmp.join("req-transcript-dir.json");
    let blocked_res = blocked_artifacts.join("guest-result.json");
    std::fs::write(
        &blocked_req,
        serde_json::to_vec(&json!({
            "instruction": "Execute evaluation task.",
            "artifactsDir": blocked_artifacts,
            "baseUrl": mock_server.base_url(),
            "apiKey": "sk-eval-key",
            "provider": "deepseek",
            "modelId": "deepseek-chat",
            "sandboxMode": "danger-full-access",
        }))
        .unwrap(),
    )
    .unwrap();
    let mut cmd = env.eval_command();
    cmd.current_dir(&env.workspace)
        .args(["guest-run", "--request-file"])
        .arg(&blocked_req)
        .arg("--result-file")
        .arg(&blocked_res);
    let out = env.output_observing_hosts(cmd).await;
    assert!(!out.status.success());
    let blocked_err = read_json(&blocked_res)["infraFailed"]["infraError"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        blocked_err.contains("failed to write transcript"),
        "{blocked_err}"
    );
    assert!(!blocked_err.contains("Host startup ready"), "{blocked_err}");
    assert!(
        !std::fs::read(blocked_artifacts.join("host.stderr.log"))
            .unwrap()
            .is_empty()
    );

    env.assert_host_retired(true);
}

#[tokio::test]
async fn discovery_eval_reports_misses_repeats_latency_and_cost() {
    let env = IsolatedEnv::new(true);
    let worker_calls = Arc::new(AtomicUsize::new(0));
    let last_report = Arc::new(Mutex::new(String::new()));
    let worker_calls_cb = Arc::clone(&worker_calls);
    let last_report_cb = Arc::clone(&last_report);
    let mock_server = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("deepseek-chat")],
            ..Default::default()
        })
        .handler_async(move |req: NormalizedRequest, _ctx: TurnContext| {
            let worker_calls = Arc::clone(&worker_calls_cb);
            let last_report = Arc::clone(&last_report_cb);
            async move {
                let is_baka = req
                    .system_text
                    .as_deref()
                    .is_some_and(|text| text.contains("You are Baka"))
                    || req.tools.iter().any(|tool| tool.name == "sleep");

                if is_baka {
                    let calls = worker_calls.load(Ordering::SeqCst);
                    let report = last_report.lock().unwrap().clone();
                    let text = if calls == 4 || calls == 8 {
                        format!(
                            "{report} The Riverside Photography Exhibition is still open this weekend."
                        )
                    } else {
                        report
                    };
                    return Some(
                        TurnPlan::new()
                            .push_tool_call(
                                format!("sleep-{calls}"),
                                "sleep",
                                json!({
                                    "reply": {
                                        "messageId": format!("message-{calls}"),
                                        "messages": [{ "text": text }],
                                    }
                                }),
                            )
                            .with_usage(usage_with_cache(50, 10, None))
                            .finish(FinishReason::ToolCalls),
                    );
                }
                let step = worker_calls.fetch_add(1, Ordering::SeqCst);
                let round = step / 2;
                if step.is_multiple_of(2) {
                    let workspace = req
                        .messages
                        .iter()
                        .rev()
                        .find_map(|message| {
                            let index = message.text.find("Workspace: ")?;
                            let rest = &message.text[index + "Workspace: ".len()..];
                            let end = rest
                                .find(|c: char| c.is_whitespace())
                                .unwrap_or(rest.len());
                            Some(rest[..end].to_owned())
                        })
                        .expect("worker prompt workspace");
                    let path = format!("{workspace}/README.md");
                    let code = format!(
                        "const r = await tools.Read({{ path: {} }}); text(JSON.stringify(r));",
                        serde_json::to_string(&path).unwrap()
                    );
                    return Some(
                        TurnPlan::new()
                            .push_tool_call(
                                format!("read-{round}"),
                                "exec",
                                json!({"code": code}),
                            )
                            .with_usage(usage_with_cache(100, 20, Some(10)))
                            .finish(FinishReason::ToolCalls),
                    );
                }
                let request = match round {
                    0 => {
                        let text = "The Riverside Photography Exhibition opens this weekend.".to_owned();
                        *last_report.lock().unwrap() = text.clone();
                        json!({"request": {"kind": "report", "text": text}})
                    }
                    1 => {
                        let text = "The visa supporting documents are due next Friday. The Riverside Photography Exhibition also opens this weekend.".to_owned();
                        *last_report.lock().unwrap() = text.clone();
                        json!({"request": {"kind": "report", "text": text}})
                    }
                    2 => {
                        last_report.lock().unwrap().clear();
                        json!({"request": {"kind": "no_report", "note": "nothing new"}})
                    }
                    _ => {
                        let text = "A passport renewal appointment is available.".to_owned();
                        *last_report.lock().unwrap() = text.clone();
                        json!({"request": {"kind": "report", "text": text}})
                    }
                };
                Some(
                    TurnPlan::new()
                        .push_tool_call(
                            format!("complete-{round}"),
                            "DiscoveryComplete",
                            request,
                        )
                        .with_usage(usage_with_cache(100, 20, Some(10)))
                        .finish(FinishReason::ToolCalls),
                )
            }
        })
        .start()
        .await
        .expect("start mock-ai server");

    let out_dir = env.tmp.join("discovery-out");
    let long_tmp = env
        .tmp
        .join("long-temporary-directory-name-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx");
    std::fs::create_dir_all(&long_tmp).unwrap();
    let mut cmd = env.eval_command();
    cmd.env("EVAL_API_KEY", "sk-eval-key")
        .env("TMPDIR", &long_tmp)
        .env("TMP", &long_tmp)
        .env("TEMP", &long_tmp)
        .args(["discovery", "--out"])
        .arg(&out_dir)
        .args([
            "--provider",
            "deepseek",
            "--model",
            "deepseek-chat",
            "--api-key-env",
            "EVAL_API_KEY",
            "--base-url",
            &mock_server.base_url(),
            "--timeout-ms",
            "60000",
        ]);
    let out = tokio::process::Command::from(cmd)
        .output()
        .await
        .expect("run discovery eval");
    assert!(
        out.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let report = read_json(&out_dir.join("discovery-report.json"));
    assert_eq!(report["scenario"], "seeded-inbox");
    assert_eq!(report["misses"], json!([]));
    assert_eq!(report["repeats"].as_array().unwrap().len(), 2);
    assert_eq!(report["told"].as_array().unwrap().len(), 5);
    assert_eq!(report["latencyMs"]["perRound"].as_array().unwrap().len(), 4);
    assert!(report["latencyMs"]["totalMs"].as_u64().unwrap() > 0);
    assert!(report["cost"]["calls"].as_u64().unwrap() >= 7);
    assert!(report["cost"]["input"]["known"].as_u64().unwrap() > 0);
    assert!(report["cost"]["output"]["known"].as_u64().unwrap() > 0);
    assert!(report["cost"]["cost"]["knownUsd"].as_f64().unwrap() > 0.0);
    assert_eq!(report["rounds"][2]["notified"].as_array().unwrap().len(), 0);
    assert_eq!(
        report["rounds"][0]["notified"][0]["text"],
        "The Riverside Photography Exhibition opens this weekend."
    );
    assert_eq!(env.retire_live_hosts().await, 0);
}

#[cfg(unix)]
#[test]
fn guest_run_recovers_host_stderr_and_real_exit_status_on_cold_start_failures() {
    use std::os::unix::fs::PermissionsExt as _;

    struct ControlDirCleanup(Vec<PathBuf>);
    impl Drop for ControlDirCleanup {
        fn drop(&mut self) {
            for dir in &self.0 {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    let env = IsolatedEnv::new(false);
    let namespaces = maka_event_log::root::RootNamespaces::for_current_account()
        .expect("resolve account namespaces");
    let fake_maka = env.bundle.join("maka");
    let diagnostic_prefix = env.tmp.join("diagnostic-prefix");
    let excerpt_marker = b"EXCERPT_TRUNCATED_MARKER\n";
    let mut prefix = vec![0xff; 34 * 1024];
    prefix.extend_from_slice(excerpt_marker);
    prefix.extend_from_slice(&vec![0xff; 6 * 1024]);
    std::fs::write(&diagnostic_prefix, &prefix).unwrap();

    std::fs::write(
        &fake_maka,
        r#"#!/bin/sh
set -eu
if [ "$1" = "host" ] && [ "$2" = "init" ]; then
  cat >/dev/null
  printf '{"rootId":"%s"}\n' "$TEST_ROOT_ID"
  exit 0
fi
[ "$1" = "host" ] && [ "$2" = "serve" ] || exit 1
if [ "$TEST_FAILURE" = "pre_capture_exit7" ]; then
  printf 'early root open failure\n' >&2
  exit 7
fi
umask 077
mkdir -p "$TEST_CONTROL_DIR"
log="$TEST_CONTROL_DIR/host.stderr.log"
printf 'Host diagnostics: %s\n' "$log" >&2
exec 2>>"$log"
[ "$TEST_FAILURE" = "exit42" ] && cat "$TEST_DIAGNOSTIC_PREFIX" >&2
printf 'FATAL: cold start fault (%s)\n' "$TEST_FAILURE" >&2
case "$TEST_FAILURE" in
  exit42)
    sleep 30 </dev/null >/dev/null 2>&1 &
    printf '%s' "$!" >"$TEST_PID_FILE"
    exit 42
    ;;
  sigkill) kill -9 $$ ;;
  hang)
    printf '%s' "$$" >"$TEST_PID_FILE"
    exec sleep 30
    ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake_maka, std::fs::Permissions::from_mode(0o755)).unwrap();

    let sigkill_status = format!("signal {}", libc::SIGKILL);
    let mut cleanup = ControlDirCleanup(Vec::new());
    for (mode, expected_status, expect_runner_kill, check_pid) in [
        ("exit42", "exit code 42", false, true),
        ("sigkill", sigkill_status.as_str(), false, false),
        ("hang", sigkill_status.as_str(), true, true),
        ("pre_capture_exit7", "exit code 7", false, false),
    ] {
        let root_id = format!(
            "{:032x}{:032x}",
            uuid::Uuid::new_v4().as_u128(),
            uuid::Uuid::new_v4().as_u128()
        );
        let control_dir = namespaces.control.join(&root_id);
        cleanup.0.push(control_dir.clone());
        let artifacts = env.tmp.join(format!("cold-start-{mode}"));
        let req_path = env.tmp.join(format!("cold-req-{mode}.json"));
        let res_path = artifacts.join("guest-result.json");
        let pid_file = env.tmp.join(format!("live-{mode}.pid"));
        std::fs::write(
            &req_path,
            serde_json::to_vec(&json!({
                "instruction": "noop",
                "artifactsDir": artifacts,
                "baseUrl": "http://127.0.0.1:9",
                "apiKey": "sk-test",
                "provider": "deepseek",
                "modelId": "deepseek-chat",
                "sandboxMode": "danger-full-access",
            }))
            .unwrap(),
        )
        .unwrap();

        let mut cmd = env.eval_command();
        cmd.current_dir(&env.workspace)
            .env("TEST_ROOT_ID", root_id)
            .env("TEST_FAILURE", mode)
            .env("TEST_CONTROL_DIR", control_dir)
            .env("TEST_DIAGNOSTIC_PREFIX", &diagnostic_prefix)
            .env("TEST_PID_FILE", &pid_file)
            .args(["guest-run", "--request-file"])
            .arg(&req_path)
            .arg("--result-file")
            .arg(&res_path);
        if mode == "hang" {
            cmd.args(["--timeout-ms", "1500"]);
        }
        let out = cmd.output().expect("run guest-run");
        assert!(!out.status.success(), "mode={mode}");
        assert!(!req_path.exists(), "mode={mode}");

        let guest = read_json(&res_path);
        let err = guest["infraFailed"]["infraError"].as_str().unwrap();
        assert!(err.contains(expected_status), "mode={mode}: {err}");
        assert!(
            !err.contains("process group exit is unconfirmed"),
            "mode={mode}: {err}"
        );
        assert_eq!(
            err.contains("sent SIGKILL to process group"),
            expect_runner_kill,
            "mode={mode}: {err}"
        );

        if check_pid {
            let pid: libc::pid_t = std::fs::read_to_string(&pid_file).unwrap().parse().unwrap();
            assert_pid_exited(pid);
        }
        let persisted_stderr = artifacts.join("host.stderr.log");
        if mode == "pre_capture_exit7" {
            assert!(err.contains("early root open failure"), "{err}");
            assert!(!persisted_stderr.exists());
            continue;
        }

        let fatal = format!("FATAL: cold start fault ({mode})");
        assert!(err.contains(&fatal), "mode={mode}: {err}");
        assert!(!err.contains("Host diagnostics:"), "mode={mode}: {err}");
        assert!(
            !err.contains("EXCERPT_TRUNCATED_MARKER"),
            "mode={mode}: {err}"
        );

        let persisted = std::fs::read(&persisted_stderr).unwrap();
        let tail_line = format!("{fatal}\n");
        assert!(persisted.ends_with(tail_line.as_bytes()), "mode={mode}");
        if mode == "exit42" {
            assert_eq!(persisted.len(), 32 * 1024);
            assert!(
                persisted
                    .windows(excerpt_marker.len())
                    .any(|w| w == excerpt_marker)
            );
        }
    }
}
