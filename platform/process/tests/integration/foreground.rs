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
use std::{path::Path, time::Duration};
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

#[tokio::test]
async fn foreground_shell_times_out_like_observe() {
    let cwd = tempfile::tempdir().unwrap();
    let command = || shell(cwd.path(), "exec sleep 300", "Start-Sleep -Seconds 300");
    let token = CancellationToken::new();
    let timeout_ms = Some(10);
    let (foreground, observed) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(
            command().run_shell(timeout_ms, token.clone()),
            finish_observed(command(), timeout_ms, token),
        )
    })
    .await
    .expect("shell timeout and cleanup must be bounded");
    for output in [foreground.unwrap(), observed] {
        assert!(matches!(
            output.outcome,
            ProcessOutcome::Interrupted {
                reason: Termination::Timeout,
                ..
            }
        ));
    }
}

#[tokio::test]
async fn foreground_shell_cancels_a_started_process_like_observe() {
    let foreground_dir = tempfile::tempdir().unwrap();
    let observed_dir = tempfile::tempdir().unwrap();
    let ready = [&foreground_dir, &observed_dir].map(|dir| dir.path().join("ready"));
    let cancellation = CancellationToken::new();
    let command = |cwd| {
        shell(
            cwd,
            ": > ready; exec sleep 300",
            "Set-Content ready started; Start-Sleep -Seconds 300",
        )
    };
    let (foreground, observed, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(
            command(foreground_dir.path()).run_shell(None, cancellation.clone()),
            finish_observed(command(observed_dir.path()), None, cancellation.clone()),
            async {
                while !ready.iter().all(|path| path.exists()) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                cancellation.cancel();
            },
        )
    })
    .await
    .expect("both shells must start and cancellation cleanup must be bounded");
    for output in [foreground.unwrap(), observed] {
        assert!(matches!(
            output.outcome,
            ProcessOutcome::Interrupted {
                reason: Termination::Cancelled,
                ..
            }
        ));
    }
}

#[tokio::test]
async fn foreground_shell_tool_result_includes_duration_ms() {
    use maka_agent_facts::tools::ToolExecutor;
    use maka_process::SHELL_NAME;
    use serde_json::json;

    let cwd = tempfile::tempdir().unwrap();
    let executor = ShellExecutor::new(cwd.path(), maka_sandbox::Sandbox::Disabled).unwrap();
    let command = if cfg!(windows) {
        "[Console]::Write('ok')"
    } else {
        "printf 'ok'"
    };
    let result = executor
        .invoke(
            SHELL_NAME.into(),
            json!({ "command": command, "login": false }),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result["kind"], "terminal");
    assert_eq!(result["status"], "completed");
    assert_eq!(result["exitCode"], 0);
    assert!(result["durationMs"].as_u64().is_some(), "{result}");
    assert_eq!(result["output"]["stdout"], "ok");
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
