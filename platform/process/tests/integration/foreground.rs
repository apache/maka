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

use maka_agent_facts::tools::ToolError;
use maka_plugin_core::shell_run::PipeStream;
use maka_process::{Command, PipeEvent, PipeResult, ProcessOutcome, ShellExecutor, Termination};
#[cfg(unix)]
use rustix::{
    fs::{Mode, OFlags, open},
    io::{Errno, write},
    process::{Pid, Signal, kill_process, test_kill_process},
};
use std::{path::Path, time::Duration};
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

fn shell(cwd: &Path, posix: &str, powershell: &str) -> Command {
    let source = if cfg!(windows) { powershell } else { posix };
    ShellExecutor::new(cwd, maka_sandbox::Sandbox::Disabled)
        .unwrap()
        .with_login_shell(false)
        .command_pipes(source)
        .unwrap()
}

#[tokio::test]
async fn foreground_shell_returns_only_the_tails_after_draining_large_output() {
    let cwd = tempfile::tempdir().unwrap();
    let output = shell(
        cwd.path(),
        r"head -c 1048576 /dev/zero | tr '\000' x; printf '界out'; head -c 1048576 /dev/zero | tr '\000' y >&2; printf '界err' >&2; exit 7",
        "[Console]::Write(('x' * 1048576) + '界out'); [Console]::Error.Write(('y' * 1048576) + '界err'); exit 7",
    )
    .run_shell(Some(30_000), CancellationToken::new())
    .await
    .unwrap();

    assert!(matches!(output.outcome, ProcessOutcome::Exited(status) if status.code() == Some(7)));
    assert_eq!(output.stdout, format!("{}界out", "x".repeat(65_536 - 6)));
    assert_eq!(output.stderr, format!("{}界err", "y".repeat(65_536 - 6)));
    assert!(output.stdout_truncated && output.stderr_truncated);
    assert!(output.stdout_eof);
}

#[tokio::test]
async fn observe_streams_both_pipes_while_the_shell_is_still_running() {
    let cwd = tempfile::tempdir().unwrap();
    let observed = shell(
        cwd.path(),
        "printf 'stdout'; printf 'stderr' >&2; while [ ! -f release ]; do sleep 0.01; done; exit 7",
        "[Console]::Write('stdout'); [Console]::Error.Write('stderr'); while (!(Test-Path -LiteralPath release)) { Start-Sleep -Milliseconds 10 }; exit 7",
    )
    .observe(None, CancellationToken::new())
    .unwrap();
    let mut events = observed.events;
    let (output, (stdout, stderr)) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(observed.completion, async {
            assert!(matches!(events.recv().await, Some(PipeEvent::Started)));
            let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
            while stdout.len() < b"stdout".len() || stderr.len() < b"stderr".len() {
                match events.recv().await.expect("pipe output before exit") {
                    PipeEvent::Output { stream, bytes } => match stream {
                        PipeStream::Stdout => stdout.extend(bytes),
                        PipeStream::Stderr => stderr.extend(bytes),
                    },
                    PipeEvent::Started => panic!("duplicate start event"),
                }
            }
            assert_eq!(stdout, b"stdout");
            assert_eq!(stderr, b"stderr");
            tokio::fs::write(cwd.path().join("release"), b"")
                .await
                .unwrap();
            assert!(events.recv().await.is_none());
            (stdout, stderr)
        })
    })
    .await
    .expect("observe must deliver both streams before the shell can exit");

    let output = output.unwrap();
    assert!(matches!(output.outcome, ProcessOutcome::Exited(status) if status.code() == Some(7)));
    assert_eq!(output.stdout.as_bytes(), stdout);
    assert_eq!(output.stderr.as_bytes(), stderr);
    assert!(!output.stdout_truncated && !output.stderr_truncated);
    assert!(output.stdout_eof);
}

#[tokio::test]
async fn foreground_shell_rejects_zero_timeout_like_observe() {
    let cwd = tempfile::tempdir().unwrap();
    let command = || shell(cwd.path(), ": > ready", "Set-Content ready started");
    let token = CancellationToken::new();
    let foreground = command().run_shell(Some(0), token.clone()).await;
    let observed = command().observe(Some(0), token);
    assert!(
        matches!(foreground, Err(ToolError::Failed(message)) if message == "invalid background shell command or timeout")
    );
    assert!(
        matches!(observed, Err(ToolError::Failed(message)) if message == "invalid background shell command or timeout")
    );
    assert!(!cwd.path().join("ready").exists());
}

async fn finish_observed(
    command: Command,
    timeout_ms: Option<u64>,
    cancellation: CancellationToken,
) -> PipeResult {
    let mut observed = command.observe(timeout_ms, cancellation).unwrap();
    tokio::join!(observed.completion, async {
        while observed.events.recv().await.is_some() {}
    })
    .0
    .unwrap()
}

#[cfg_attr(unix, tokio::test(start_paused = true))]
#[cfg_attr(windows, tokio::test)]
async fn foreground_shell_interrupts_started_processes_like_observe() {
    let probes: [_; 4] = std::array::from_fn(|_| Probe(tempfile::tempdir().unwrap()));
    let source = probe_source(QUIET, "", "exec sleep 15");
    let ready = probes.each_ref().map(|probe| probe.0.path().join("pid"));
    let powershell = "Set-Content pid started; Start-Sleep -Seconds 300";
    let [timed, observed_timed, cancelled, observed_cancelled] = probes
        .each_ref()
        .map(|probe| shell(probe.0.path(), &source, powershell));
    let token = CancellationToken::new();
    let (timed, observed_timed, cancelled, observed_cancelled, ()) = timeout(LIMIT, async {
        tokio::join!(
            timed.run_shell(Some(10), CancellationToken::new()),
            finish_observed(observed_timed, Some(10), CancellationToken::new()),
            cancelled.run_shell(None, token.clone()),
            finish_observed(observed_cancelled, None, token.clone()),
            async {
                let first = if cfg!(unix) { 0 } else { 2 };
                let start = std::time::Instant::now();
                while !ready[first..].iter().all(|path| path.exists()) {
                    assert!(start.elapsed() < LIMIT, "processes did not start");
                    #[cfg(unix)]
                    tokio::task::yield_now().await;
                    #[cfg(windows)]
                    sleep(Duration::from_millis(10)).await;
                }
                #[cfg(unix)]
                tokio::time::resume();
                token.cancel();
            },
        )
    })
    .await
    .expect("interruption and cleanup must be bounded");
    for (output, cancel) in [
        (timed.unwrap(), false),
        (observed_timed, false),
        (cancelled.unwrap(), true),
        (observed_cancelled, true),
    ] {
        let ProcessOutcome::Interrupted { reason, .. } = output.outcome else {
            panic!("expected interruption, got {:?}", output.outcome);
        };
        assert_eq!(matches!(reason, Termination::Cancelled), cancel);
    }
    #[cfg(unix)]
    for probe in &probes {
        probe.assert_stopped();
    }
}

#[tokio::test]
async fn foreground_shell_tool_result_includes_duration_ms() {
    use maka_agent_facts::tools::ToolExecutor;
    use maka_process::SHELL_NAME;
    use serde_json::json;

    let probe = Probe(tempfile::tempdir().unwrap());
    let executor = ShellExecutor::new(probe.0.path(), maka_sandbox::Sandbox::Disabled).unwrap();
    let command = if cfg!(unix) {
        probe_source(QUIET, ">/dev/null 2>&1", "printf 'ok'")
    } else {
        "[Console]::Write('ok')".into()
    };
    let run = executor.invoke(
        SHELL_NAME.into(),
        json!({ "command": command, "login": false }),
        CancellationToken::new(),
    );
    let result = timeout(LIMIT, run).await.unwrap().unwrap();
    assert_eq!(result["kind"], "terminal");
    assert_eq!(result["status"], "completed");
    assert_eq!(result["exitCode"], 0);
    assert!(result["durationMs"].as_u64().is_some(), "{result}");
    assert_eq!(result["output"]["stdout"], "ok");
    #[cfg(unix)]
    probe.release().await;
}

#[test]
fn shell_command_validation_matches_the_executor() {
    let cwd = tempfile::tempdir().unwrap();
    let executor = ShellExecutor::new(cwd.path(), maka_sandbox::Sandbox::Disabled).unwrap();
    for command in ["", "   ", "a\0b"] {
        for result in [
            maka_process::validate_command(command),
            executor.command_pipes(command).map(|_| ()),
        ] {
            let Err(ToolError::Failed(message)) = result else {
                panic!("expected an invalid shell command error for {command:?}, got {result:?}");
            };
            assert_eq!(message, "Shell requires a nonempty command without NUL");
        }
    }
    let long = "x".repeat(70 * 1024);
    maka_process::validate_command(&long).unwrap();
    executor.command_pipes(&long).unwrap();
}

const LIMIT: Duration = Duration::from_secs(30);
const QUIET: &str = "mv pid.tmp pid && read line <> gate && : > reply";
struct Probe(tempfile::TempDir);

fn probe_source(body: &str, redirect: &str, root: &str) -> String {
    format!(
        "mkfifo gate || exit 1; /usr/bin/perl -e 'alarm 15; exec @ARGV' /bin/sh -c \
         'trap \"\" TERM; echo $$ > pid.tmp && {body}' {redirect} &\n\
         while [ ! -s pid ]; do sleep 0.01; done; {root}"
    )
}

#[cfg(unix)]
impl Probe {
    fn pid(&self) -> Option<Pid> {
        let pid = std::fs::read_to_string(self.0.path().join("pid")).ok()?;
        Pid::from_raw(pid.trim().parse().unwrap())
    }

    fn assert_stopped(&self) {
        assert_eq!(test_kill_process(self.pid().unwrap()), Err(Errno::SRCH));
    }

    async fn release(&self) {
        let path = self.0.path().join("gate");
        let gate = open(path, OFlags::RDWR | OFlags::NONBLOCK, Mode::empty()).unwrap();
        assert_eq!(write(&gate, b"go\n").unwrap(), 3);
        let deadline = tokio::time::Instant::now() + LIMIT;
        while !self.0.path().join("reply").exists() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "descendant did not respond"
            );
            sleep(Duration::from_millis(10)).await;
        }
    }
}

#[cfg(unix)]
impl Drop for Probe {
    fn drop(&mut self) {
        if let Some(pid) = self.pid() {
            let _ = kill_process(pid, Signal::KILL);
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn root_exit_preserves_descendants_only_for_unmanaged_foreground() {
    use maka_sandbox::Sandbox;
    enum Wait {
        Foreground,
        Observed,
        Owned,
    }
    use Wait::*;

    #[cfg(target_os = "macos")]
    let seatbelt = Sandbox::Managed {
        filesystem: maka_sandbox::filesystem::Policy::uniform(
            maka_sandbox::filesystem::Access::Write,
        ),
        network: maka_sandbox::Network::Denied,
    };
    let flood = r#"exec /usr/bin/perl -e "syswrite(STDOUT, q{x} x 8192) && rename(q{pid.tmp}, q{pid}) or die \$!;
        while (syswrite STDOUT, q{x} x 8192) {}""#;
    for (body, sandbox, wait) in [
        (QUIET, Sandbox::Disabled, Foreground),
        (flood, Sandbox::Disabled, Foreground),
        (QUIET, Sandbox::Disabled, Observed),
        (QUIET, Sandbox::Disabled, Owned),
        #[cfg(target_os = "macos")]
        (QUIET, seatbelt, Foreground),
    ] {
        let probe = Probe(tempfile::tempdir().unwrap());
        let source = probe_source(body, "", "exit 7");
        let command = shell(probe.0.path(), &source, "")
            .sandbox(&sandbox)
            .unwrap();
        let token = CancellationToken::new();
        let output = timeout(LIMIT, async {
            match wait {
                Foreground => command.run_shell(None, token).await.unwrap(),
                Observed => finish_observed(command, Some(5000), token).await,
                Owned => command.run_owned_shell(None, token).await.unwrap(),
            }
        })
        .await
        .unwrap();
        assert!(
            matches!(output.outcome, ProcessOutcome::Exited(status) if status.code() == Some(7))
        );
        if matches!(wait, Foreground) && matches!(sandbox, Sandbox::Disabled) {
            let duration = if body == QUIET { 150..1900 } else { 2000..8000 };
            assert!(duration.contains(&output.duration_ms));
            assert!(!output.stdout_eof && output.stdout_truncated && output.stderr_truncated);
            if body == QUIET {
                probe.release().await;
            } else {
                assert_eq!(output.stdout.len(), 65_536);
            }
        } else {
            probe.assert_stopped();
        }
    }
}
