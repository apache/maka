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

use std::process::Command;

#[test]
fn terminal_shell_help_runs_from_the_cli_without_a_sibling_shell() {
    let directory = crate::executable_tempdir();
    let executable = directory
        .path()
        .join(if cfg!(windows) { "maka.exe" } else { "maka" });
    std::fs::hard_link(crate::maka_executable(), &executable).unwrap();
    for arguments in [vec!["--help"], vec!["terminal-shell", "--help"]] {
        let output = Command::new(&executable)
            .args(arguments)
            .current_dir(directory.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        let help = String::from_utf8(output.stdout).unwrap();
        assert!(help.contains("--root"), "{help}");
        assert!(help.contains("--session"), "{help}");
        assert!(!help.contains("<ARGS>"), "{help}");
    }
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[test]
fn default_and_explicit_terminal_entries_reject_redirected_stdio_before_host_startup() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("absent-host");
    for arguments in [
        vec![],
        vec!["--root", root.to_str().unwrap()],
        vec!["terminal-shell"],
        vec!["terminal-shell", "--root", root.to_str().unwrap()],
    ] {
        let output = Command::new(crate::maka_executable())
            .args(&arguments)
            .current_dir(directory.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}: {output:?}");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            "maka terminal-shell: the terminal shell requires a terminal on stdin and stdout\n",
            "{arguments:?}"
        );
        assert!(!root.exists(), "{arguments:?} must not initialize a Host");
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn build_ui_execs_the_matching_shell_in_each_macos_layout() {
    use std::{fs, os::unix::fs::PermissionsExt, process::Stdio};

    let directory = crate::executable_tempdir();
    let bin = directory.path().canonicalize().unwrap();
    let bundled = bin.join("Maka.app/Contents/MacOS");
    fs::create_dir_all(&bundled).unwrap();
    for folder in [&bin, &bundled] {
        fs::hard_link(crate::maka_executable(), folder.join("maka")).unwrap();
    }
    let sibling = bin.join("maka-desktop-shell");
    let staged = bundled.join("maka-desktop-shell");
    for shell in [&sibling, &staged] {
        fs::write(
            shell,
            "#!/bin/sh\nprintf '%s\\n' \"$$\" \"$0\" \"$MAKA_LAUNCHER\" \"$@\"\nexit 23\n",
        )
        .unwrap();
        fs::set_permissions(shell, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let check = |launcher: &std::path::Path, expected: &std::path::Path| {
        let child = Command::new(launcher)
            .args([
                "application",
                "build-ui",
                "--entry=-app.tsx",
                "--output",
                "build dir",
                "--asset-root",
                ".",
            ])
            .env("MAKA_LAUNCHER", "stale-launcher")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(23));
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!(
                "{pid}\n{}\n{}\n__maka-build-ui\n--entry=-app.tsx\n--output=build dir\n--asset-root=.\n",
                expected.display(),
                launcher.display()
            )
        );
    };
    check(&bin.join("maka"), &staged);
    check(&bundled.join("maka"), &staged);
    fs::remove_file(&staged).unwrap();
    check(&bin.join("maka"), &sibling);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn raw_terminal_control_is_bounded_and_replayed_once() -> Result<(), String> {
    use crate::host_support::{Host, Sandbox};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use maka_app_client::{Client, Journal, Mutation, SubscriptionEvent};
    use maka_host_runtime::application::host::Client as HostClient;
    use maka_plugin_core::operation::{
        OperationCleanup, OperationOutcome, OperationResult, Receipt,
    };
    use serde_json::{Value, json};
    use std::time::Duration;
    use uuid::Uuid;

    async fn confirm(call: Mutation) -> Result<Value, String> {
        call.prepare().await?;
        match call.confirm().await?.receipt {
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Success { value },
                    },
                cleanup: OperationCleanup::Confirmed,
            } => Ok(value),
            other => Err(format!("unexpected mutation receipt: {other:?}")),
        }
    }

    let sandbox = Sandbox::new().await?;
    let mut host = Host::spawn_with(
        &crate::maka_executable(),
        &sandbox.root,
        &sandbox.home,
        &sandbox.workspace,
    )?;
    let (mut owner, address) = host.ready().await?;
    let client = Client::new(
        HostClient::connect(&address, Some(owner.epoch())).await?,
        Journal::open(&sandbox.journal).await?,
        "receipts".into(),
    )?;
    let created = confirm(
        client
            .control(
                Uuid::new_v4(),
                "create",
                json!({
                    "title":"PTY input", "automaticTitle":false, "labels":[], "tools":[],
                    "workspace":{"kind":"directory","path":sandbox.workspace}
                }),
            )
            .await?,
    )
    .await?;
    let session = created["session"]["id"]
        .as_str()
        .ok_or_else(|| format!("create: {created}"))?;
    let terminal = async |method: &str, input: Value| {
        confirm(
            client
                .terminal_mutation(Uuid::new_v4(), method, input, session)
                .await?,
        )
        .await
    };
    let started = terminal("start", json!({"sessionId":session})).await?;
    assert_eq!(started["kind"], "completed", "{started}");
    let target = json!({"sessionId":session, "ref":started["value"]["result"]["ref"]});
    let lease = client
        .subscribe("terminal", "acquire", target.clone())
        .await?;
    let Some(SubscriptionEvent::Item(held)) = lease.next().await? else {
        return Err("no terminal lease".into());
    };
    assert_eq!(held["value"]["held"], true, "{held}");
    let controller = json!({"target":target,"controllerId":held["value"]["controllerId"]});
    let control = async |mut payload: Value| {
        payload["controller"] = controller.clone();
        client.query("terminal", "control", payload).await
    };
    let size = json!({"cols":81,"rows":25});
    let too_large = format!("{}界", "a".repeat(32 * 1024 - 2));
    for payload in [
        json!({"sequence":1,"input":"","size":size}),
        json!({"sequence":1,"input":"a","actions":[{"type":"text","text":"b"}],"size":size}),
        json!({"sequence":1,"input":too_large,"size":size}),
    ] {
        let rejected = control(payload).await?;
        assert_eq!(rejected["kind"], "failed", "{rejected}");
    }
    let raw = "maka_seen=${maka_seen}界\r";
    let first = json!({"sequence":1,"input":raw});
    let accepted = control(first.clone()).await?;
    assert_eq!(
        accepted["value"]["controllerId"],
        controller["controllerId"]
    );
    assert_eq!(accepted["value"]["sequence"], 1);
    assert_eq!(accepted["value"]["acceptedBytes"], raw.len(), "{accepted}");
    assert_eq!(control(first).await?, accepted);
    let changed = control(json!({"sequence":1,"input":"maka_seen=wrong\r"})).await?;
    assert_eq!(changed["kind"], "failed", "{changed}");
    let check = control(json!({"sequence":2,"input":"printf '<%s>' \"$maka_seen\"\r"})).await?;
    assert_eq!(check["kind"], "completed", "{check}");

    let output = client
        .subscribe("terminal", "watchOutput", json!({"target":target}))
        .await?;
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(15), async {
        while let Some(SubscriptionEvent::Item(item)) = output.next().await? {
            let event = &item["value"];
            match event["kind"].as_str() {
                Some("pending") => continue,
                Some("data") => {
                    bytes.extend(
                        STANDARD
                            .decode(event["dataBase64"].as_str().unwrap())
                            .unwrap(),
                    );
                    if String::from_utf8_lossy(&bytes).contains("<界>") {
                        return Ok(());
                    }
                }
                _ => return Err(format!("unexpected PTY event: {item}")),
            }
        }
        Err("PTY ended before command output".to_owned())
    })
    .await
    .map_err(|_| format!("unexpected PTY output: {}", String::from_utf8_lossy(&bytes)))??;
    output.close().await?;
    lease.close().await?;
    let stopped = terminal("stop", target).await?;
    assert_eq!(stopped["kind"], "completed", "{stopped}");
    client.close().await?;
    host.quit(&mut owner).await?;

    let host_db = rusqlite::Connection::open_with_flags(
        sandbox.root.join("runtime-rust.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(|e| e.to_string())?;
    let mut ops_stmt = host_db
        .prepare("SELECT request_json, request_encoding FROM application_operations")
        .map_err(|e| e.to_string())?;
    let decoded_ops: Vec<String> = ops_stmt
        .query_map([], |r| {
            let value = r.get_ref(0)?;
            let encoding: i64 = r.get(1)?;
            Ok(
                maka_event_log::content::decode_inline_text_with_conn(&host_db, value, encoding)
                    .expect("decode application_operations.request_json"),
            )
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    assert!(
        decoded_ops
            .iter()
            .any(|row| row.contains(r#""method":"start""#))
            && decoded_ops
                .iter()
                .any(|row| row.contains(r#""method":"stop""#)),
        "positive control: expected durable start/stop rows in decoded application_operations, got {decoded_ops:?}"
    );
    for row in &decoded_ops {
        assert!(
            !row.contains(r#""method":"control""#) && !row.contains("maka_seen"),
            "terminal control input must not persist to application_operations: {row}"
        );
    }

    let mut intents_stmt = host_db
        .prepare(
            "SELECT reference_json, reference_encoding, recovery_json, recovery_encoding FROM application_intents",
        )
        .map_err(|e| e.to_string())?;
    let intent_rows = intents_stmt
        .query_map([], |r| {
            let mut decoded = Vec::new();
            for (val_idx, enc_idx) in [(0, 1), (2, 3)] {
                let value = r.get_ref(val_idx)?;
                if !matches!(value, rusqlite::types::ValueRef::Null) {
                    let encoding: i64 = r.get(enc_idx)?;
                    decoded.push(
                        maka_event_log::content::decode_inline_text_with_conn(
                            &host_db, value, encoding,
                        )
                        .expect("decode application_intents column"),
                    );
                }
            }
            Ok(decoded)
        })
        .map_err(|e| e.to_string())?;
    for cols in intent_rows {
        for text in cols.map_err(|e| e.to_string())? {
            assert!(
                !text.contains(r#""method":"control""#) && !text.contains("maka_seen"),
                "terminal control input must not persist to application_intents: {text}"
            );
        }
    }

    let journal_db = rusqlite::Connection::open_with_flags(
        &sandbox.journal,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(|e| e.to_string())?;
    let journal_starts: i64 = journal_db
        .query_row(
            "SELECT COUNT(*) FROM operations WHERE json_extract(context, '$.endpoint') = 'terminal' AND json_extract(context, '$.method') = 'start'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert!(
        journal_starts >= 1,
        "positive control: expected durable terminal/start row in client journal"
    );
    let journal_controls: i64 = journal_db
        .query_row(
            "SELECT COUNT(*) FROM operations WHERE json_extract(context, '$.endpoint') = 'terminal' AND json_extract(context, '$.method') = 'control'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(
        journal_controls, 0,
        "terminal control input must not persist to client journal"
    );
    Ok(())
}
