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

#![cfg(unix)]

use maka_event_log::{
    ROOT_MIGRATIONS,
    root::{RootNamespaces, RootOwner, private_directory},
    root_store::RootStore,
};
use maka_host_runtime::shell::{ControlInput, PromptTiming, ShellHandle, ShellResources};
use maka_plugin_core::{
    shell_run::{
        AwaitingInput, ShellOutput, ShellPermissions, ShellRun, ShellState, ShellVisibility,
    },
    terminal::{TerminalSize, display::Display},
};
use maka_process::ShellExecutor;
use maka_sandbox::{
    Sandbox,
    workspace::{BindingStamp, PermissionBasis},
};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

struct TestHarness {
    _dir: tempfile::TempDir,
    workspace: std::path::PathBuf,
    store: Arc<RootStore>,
    resources: ShellResources,
    session_id: String,
    basis: PermissionBasis,
    shutdown: CancellationToken,
}

impl TestHarness {
    async fn new(timing: PromptTiming) -> Self {
        let dir = tempfile::tempdir().unwrap();
        private_directory(dir.path()).unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let workspace = workspace.canonicalize().unwrap();
        let root = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(RootStore::open(root, ROOT_MIGRATIONS).await.unwrap());
        let session_id = format!("sess_{}", uuid::Uuid::new_v4().simple());
        let binding = store
            .attach_workspace(
                "test-scope",
                &json!({ "path": workspace.to_string_lossy() }),
            )
            .await
            .unwrap();
        let basis = PermissionBasis {
            boundary_revision: 0,
            binding: BindingStamp {
                id: binding.id,
                permission_epoch: binding.permission_epoch_at_attach,
            },
        };
        store
            .create_session(
                &session_id,
                "fp-pty-test",
                &json!({ "workspace": binding, "boundary_revision": 0 }),
                1,
            )
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        let resources =
            ShellResources::new(store.clone(), shutdown.clone()).with_prompt_timing(timing);
        Self {
            _dir: dir,
            workspace,
            store,
            resources,
            session_id,
            basis,
            shutdown,
        }
    }

    async fn spawn_pty(&self, script: &str) -> (String, ShellHandle) {
        let size = TerminalSize::new(80, 24).unwrap();
        let dir_file = std::fs::File::open(&self.workspace).unwrap();
        let executor =
            ShellExecutor::from_directory(self.workspace.clone(), dir_file, Sandbox::Disabled)
                .unwrap()
                .with_login_shell(false);
        let command = executor.command_pty(script).unwrap();
        let id = format!("pty_{}", uuid::Uuid::new_v4().simple());
        let record = ShellRun {
            id: id.clone(),
            session_id: self.session_id.clone(),
            source_work_id: None,
            correlation: json!({}),
            visibility: ShellVisibility::Model,
            permissions: ShellPermissions {
                basis: self.basis,
                sandbox: Sandbox::Disabled,
            },
            cwd: self.workspace.to_string_lossy().into_owned(),
            command: script.to_owned(),
            started_at: 1,
            updated_at: 1,
            timeout_ms: Some(15_000),
            revision: 1,
            state: ShellState::Starting,
            output: ShellOutput::Pty {
                screen: Arc::new(Display::new(size)),
            },
        };
        let mut handle = self
            .resources
            .start_pty(record, command, size, None, None)
            .unwrap();
        handle.ready().await.unwrap();
        (id, handle)
    }

    async fn shutdown(self) {
        self.shutdown.cancel();
        self.resources.shutdown().await;
    }
}

async fn wait_for(
    handle: &mut ShellHandle,
    timeout: Duration,
    mut predicate: impl FnMut(&maka_plugin_core::shell_run::ShellObservation) -> bool,
) -> Arc<maka_plugin_core::shell_run::ShellObservation> {
    tokio::time::timeout(timeout, async {
        loop {
            if let Some(Ok(obs)) = handle.latest()
                && predicate(&obs)
            {
                return obs;
            }
            let obs = handle.changed().await.unwrap();
            if predicate(&obs) {
                return obs;
            }
        }
    })
    .await
    .expect("timed out waiting for PTY observation")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unix_pty_stty_noecho_and_read_s_detect_secret_prompt_and_clear_on_recovery() {
    let harness = TestHarness::new(PromptTiming {
        layer1_idle: Duration::from_millis(50),
        layer1_idle_poll: Duration::from_millis(200),
        layer2_idle: Duration::from_millis(2500),
    })
    .await;

    // 1. stty -echo -> SecretPrompt -> write secret -> stty echo -> clears immediately
    let (id, mut handle) = harness
        .spawn_pty("stty -echo; printf 'Password: '; IFS= read -r pw; stty echo; printf '\nGOT_IT\n'; sleep 5")
        .await;
    let secret_obs = wait_for(&mut handle, Duration::from_secs(5), |obs| {
        obs.secret_input && obs.awaiting_input == Some(AwaitingInput::SecretPrompt {})
    })
    .await;
    assert!(secret_obs.secret_input);

    let secret = "TopSecret_98765";
    handle
        .enqueue_control(
            ControlInput::Raw(format!("{secret}\r")),
            None,
            CancellationToken::new(),
        )
        .unwrap()
        .await
        .unwrap();

    let recovered = wait_for(&mut handle, Duration::from_secs(5), |obs| {
        !obs.secret_input
            && obs.awaiting_input.is_none()
            && obs
                .preview
                .as_ref()
                .is_some_and(|p| p.screen.contains("GOT_IT"))
    })
    .await;
    assert!(!recovered.preview.as_ref().unwrap().screen.contains(secret));

    // Durable ShellRun in event-log must never contain the secret or ephemeral awaiting_input.
    let stored = harness
        .store
        .session(&harness.session_id)
        .await
        .unwrap()
        .read_shell_run(&harness.session_id, &id)
        .await
        .unwrap()
        .unwrap();
    let stored_json = serde_json::to_string(&stored).unwrap();
    assert!(!stored_json.contains(secret));
    assert!(!stored_json.contains("awaitingInput"));
    handle.stop();
    let _ = handle.drained().await;

    // 2. bash read -s (silent recovery without output after newline)
    let (_id2, mut handle2) = harness
        .spawn_pty(r#"bash -c 'read -s -p "Secret: " pw; sleep 5'"#)
        .await;
    wait_for(&mut handle2, Duration::from_secs(5), |obs| {
        obs.secret_input && obs.awaiting_input == Some(AwaitingInput::SecretPrompt {})
    })
    .await;
    handle2
        .enqueue_control(
            ControlInput::Raw("another-secret\r".into()),
            None,
            CancellationToken::new(),
        )
        .unwrap()
        .await
        .unwrap();
    wait_for(&mut handle2, Duration::from_secs(5), |obs| {
        !obs.secret_input && obs.awaiting_input.is_none()
    })
    .await;
    handle2.stop();
    let _ = handle2.drained().await;

    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unix_pty_raw_mode_and_alt_screen_do_not_false_positive() {
    let harness = TestHarness::new(PromptTiming {
        layer1_idle: Duration::from_millis(50),
        layer1_idle_poll: Duration::from_millis(200),
        layer2_idle: Duration::from_millis(200),
    })
    .await;

    // 1. Raw mode (!ICANON && !ECHO, like vim/less/zsh zle) must NOT trigger SecretPrompt.
    let (_id_raw, mut handle_raw) = harness
        .spawn_pty("stty -icanon -echo; printf 'RAW_MODE_READY\n'; sleep 5")
        .await;
    wait_for(&mut handle_raw, Duration::from_secs(5), |obs| {
        obs.preview
            .as_ref()
            .is_some_and(|p| p.screen.contains("RAW_MODE_READY"))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(350)).await;
    let obs_raw = handle_raw.latest().unwrap().unwrap();
    assert!(!obs_raw.secret_input, "raw mode must not set secret_input");
    assert_eq!(obs_raw.awaiting_input, None);
    handle_raw.stop();
    let _ = handle_raw.drained().await;

    // 2. Alternate screen (vim/htop/less) must NOT trigger SecretPrompt or SuspectedPrompt even with !ECHO and "Password:".
    let (_id_alt, mut handle_alt) = harness
        .spawn_pty("stty -echo; printf '\\033[?1049hPassword: '; sleep 5")
        .await;
    wait_for(&mut handle_alt, Duration::from_secs(5), |obs| {
        obs.preview
            .as_ref()
            .is_some_and(|p| p.alternate_screen && p.screen.contains("Password:"))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(350)).await;
    let obs_alt = handle_alt.latest().unwrap().unwrap();
    assert!(
        !obs_alt.secret_input,
        "ALT_SCREEN must not set secret_input"
    );
    assert_eq!(obs_alt.awaiting_input, None);
    handle_alt.stop();
    let _ = handle_alt.drained().await;

    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unix_pty_layer2_suspected_prompt_and_layer3_explicit_priority() {
    let harness = TestHarness::new(PromptTiming {
        layer1_idle: Duration::from_millis(50),
        layer1_idle_poll: Duration::from_millis(200),
        layer2_idle: Duration::from_millis(200),
    })
    .await;

    let (_id, mut handle) = harness
        .spawn_pty(
            r#"printf 'Continue deployment? [y/N] '; IFS= read -r ans; printf 'ANS=%s
' "$ans"; sleep 5"#,
        )
        .await;

    // Layer 2 fires after idle threshold on cursor-line confirmation prompt.
    let suspected = wait_for(&mut handle, Duration::from_secs(5), |obs| {
        matches!(
            obs.awaiting_input,
            Some(AwaitingInput::SuspectedPrompt { .. })
        )
    })
    .await;
    assert_eq!(
        suspected.awaiting_input,
        Some(AwaitingInput::SuspectedPrompt {
            prompt: Some("Continue deployment? [y/N]".into()),
        })
    );

    // Layer 3 ExplicitHandover takes highest priority over Layer 2.
    let token1 = handle
        .set_explicit_handover("Approve production deploy".into())
        .unwrap();
    let obs1 = wait_for(&mut handle, Duration::from_secs(5), |obs| {
        obs.awaiting_input
            == Some(AwaitingInput::ExplicitHandover {
                reason: "Approve production deploy".into(),
            })
            && obs.handover_generation >= 1
    })
    .await;

    // A stale token must never clobber a newer handover token.
    let token2 = handle
        .set_explicit_handover("Confirm second step".into())
        .unwrap();
    handle.clear_explicit_handover(token1);
    let obs2 = wait_for(&mut handle, Duration::from_secs(5), |obs| {
        obs.awaiting_input
            == Some(AwaitingInput::ExplicitHandover {
                reason: "Confirm second step".into(),
            })
            && obs.handover_generation > obs1.handover_generation
    })
    .await;

    // Synchronous token clear waits for the worker to publish the cleared generation.
    handle.clear_explicit_handover_and_sync(token2).await;
    let after_clear = handle.latest().unwrap().unwrap();
    assert!(after_clear.handover_generation > obs2.handover_generation);
    assert!(!matches!(
        after_clear.awaiting_input,
        Some(AwaitingInput::ExplicitHandover { .. })
    ));
    handle
        .enqueue_control(
            ControlInput::Raw("y\r".into()),
            None,
            CancellationToken::new(),
        )
        .unwrap()
        .await
        .unwrap();
    wait_for(&mut handle, Duration::from_secs(5), |obs| {
        obs.awaiting_input.is_none()
            && obs
                .preview
                .as_ref()
                .is_some_and(|p| p.screen.contains("ANS=y"))
    })
    .await;

    handle.stop();
    let _ = handle.drained().await;
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unix_pty_read_s_recovery_does_not_retrigger_suspected_prompt_after_idle() {
    let harness = TestHarness::new(PromptTiming {
        layer1_idle: Duration::from_millis(50),
        layer1_idle_poll: Duration::from_millis(100),
        layer2_idle: Duration::from_millis(200),
    })
    .await;

    let (_id, mut handle) = harness
        .spawn_pty(r#"bash -c 'read -s -p "Enter password: " pw; sleep 4'"#)
        .await;
    wait_for(&mut handle, Duration::from_secs(5), |obs| {
        obs.secret_input && obs.awaiting_input == Some(AwaitingInput::SecretPrompt {})
    })
    .await;

    handle
        .enqueue_control(
            ControlInput::Raw("secret-after-read\r".into()),
            None,
            CancellationToken::new(),
        )
        .unwrap()
        .await
        .unwrap();

    // First verify !ECHO -> ECHO recovery clears SecretPrompt.
    wait_for(&mut handle, Duration::from_secs(5), |obs| {
        !obs.secret_input && obs.awaiting_input.is_none()
    })
    .await;

    // Wait well past layer2_idle while screen still shows the old "Enter password:" text.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let obs = handle.latest().unwrap().unwrap();
    assert!(!obs.secret_input);
    assert_eq!(
        obs.awaiting_input, None,
        "stale prompt line must not re-trigger SuspectedPrompt after password submission"
    );

    handle.stop();
    let _ = handle.drained().await;
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unix_pty_read_s_followed_immediately_by_confirm_prompt_still_triggers_layer2() {
    let harness = TestHarness::new(PromptTiming {
        layer1_idle: Duration::from_millis(40),
        layer1_idle_poll: Duration::from_millis(80),
        layer2_idle: Duration::from_millis(160),
    })
    .await;

    let (_id, mut handle) = harness
        .spawn_pty(
            r#"bash -c 'read -s -p "Password: " pw; printf "\n"; read -p "Continue? [y/N] " ans; printf "DONE=%s\n" "$ans"'"#,
        )
        .await;
    wait_for(&mut handle, Duration::from_secs(5), |obs| {
        obs.secret_input && obs.awaiting_input == Some(AwaitingInput::SecretPrompt {})
    })
    .await;

    handle
        .enqueue_control(
            ControlInput::Raw("pw123\r".into()),
            None,
            CancellationToken::new(),
        )
        .unwrap()
        .await
        .unwrap();

    // Even if "Continue? [y/N] " arrives in the same read batch where ECHO recovers,
    // Layer 2 must not treat the new prompt as already consumed.
    let next_prompt = wait_for(&mut handle, Duration::from_secs(5), |obs| {
        !obs.secret_input
            && obs.awaiting_input
                == Some(AwaitingInput::SuspectedPrompt {
                    prompt: Some("Continue? [y/N]".into()),
                })
    })
    .await;
    assert_eq!(
        next_prompt.awaiting_input,
        Some(AwaitingInput::SuspectedPrompt {
            prompt: Some("Continue? [y/N]".into()),
        })
    );

    handle.stop();
    let _ = handle.drained().await;
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unix_pty_detects_late_stty_noecho_after_prolonged_idle() {
    let harness = TestHarness::new(PromptTiming {
        layer1_idle: Duration::from_millis(40),
        layer1_idle_poll: Duration::from_millis(80),
        layer2_idle: Duration::from_millis(120),
    })
    .await;

    // Process stays completely idle longer than layer2_idle, then silently enters !ECHO.
    let (_id, mut handle) = harness
        .spawn_pty("printf 'WORKING\n'; sleep 0.4; stty -echo; IFS= read -r pw; stty echo")
        .await;
    wait_for(&mut handle, Duration::from_secs(5), |obs| {
        obs.preview
            .as_ref()
            .is_some_and(|p| p.screen.contains("WORKING"))
    })
    .await;

    let late = wait_for(&mut handle, Duration::from_secs(5), |obs| {
        obs.secret_input && obs.awaiting_input == Some(AwaitingInput::SecretPrompt {})
    })
    .await;
    assert!(late.secret_input);

    handle.stop();
    let _ = handle.drained().await;
    harness.shutdown().await;
}
