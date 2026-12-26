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

use super::*;

// agy's detached --bg-updater spawns `agy --version` without CREATE_NO_WINDOW
// on Windows (flashing a terminal window) and races binary replacement when
// short-lived queries or ACP sessions reap the process tree mid-download.
pub(super) const DISABLE_AUTO_UPDATE_ENV: &str = "AGY_CLI_DISABLE_AUTO_UPDATE";

pub(super) fn auto_update_disabled(config: &NativeCommand) -> bool {
    runtime::configured_env(config, &[DISABLE_AUTO_UPDATE_ENV], |name| {
        std::env::var_os(name)
    })
    .is_some_and(|value| {
        ["1", "true", "yes", "on"]
            .iter()
            .any(|flag| value.eq_ignore_ascii_case(flag))
    })
}

#[derive(Default)]
pub(super) enum UpdateState {
    #[default]
    Ready,
    InFlight,
    Cooldown(Instant),
}

impl UpdateState {
    pub(super) fn try_start(&mut self, now: Instant) -> bool {
        match self {
            Self::InFlight => return false,
            Self::Cooldown(until) if now < *until => return false,
            _ => {}
        }
        *self = Self::InFlight;
        true
    }

    pub(super) fn finish(&mut self, now: Instant) {
        *self = Self::Cooldown(now + Duration::from_secs(60 * 60));
    }
}

pub(super) async fn background_update(
    config: &NativeCommand,
    cwd: &str,
    cancellation: CancellationToken,
) -> Result<(), Error> {
    let resolution = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Ok(()),
        resolution = runtime::resolve(config, cwd) => resolution,
    };
    let runtime::Resolution::Native(resolved) = resolution else {
        return Ok(());
    };
    if cancellation.is_cancelled() {
        return Ok(());
    }
    // pipe::spawn owns the updater's process group on Unix and its Job on Windows.
    // On Windows, CREATE_NO_WINDOW also keeps agy's `--version` probe hidden.
    let mut command = resolved.command(cwd);
    command.arg("update");
    let mut process = match maka_process::pipe::spawn(command).await {
        Ok(process) => process,
        Err(error) => {
            tracing::debug!(%error, "agy background update could not start");
            return Ok(());
        }
    };
    drop(process.stdin);
    let observed = async {
        let status = async {
            process
                .child
                .wait()
                .await
                .map_err(|_| Error::CleanupUnconfirmed)
        };
        let drain_out = async {
            let mut sink = tokio::io::sink();
            let _ = tokio::io::copy(&mut process.stdout, &mut sink).await;
            Ok::<(), Error>(())
        };
        let drain_err = async {
            let mut sink = tokio::io::sink();
            let _ = tokio::io::copy(&mut process.stderr, &mut sink).await;
            Ok::<(), Error>(())
        };
        tokio::try_join!(status, drain_out, drain_err).map(|(status, (), ())| status)
    };
    let observed = tokio::select! {
        biased;
        () = cancellation.cancelled() => Err(Error::Cancelled),
        result = observed => result,
    };
    match observed {
        Ok(status) => {
            if !status.success() {
                tracing::debug!(?status, "agy background update exited with non-zero status");
            }
            Ok(())
        }
        Err(error) => {
            process
                .child
                .terminate()
                .await
                .map_err(|_| Error::CleanupUnconfirmed)?;
            tokio::time::timeout(Duration::from_secs(3), process.child.wait())
                .await
                .map_err(|_| Error::CleanupUnconfirmed)?
                .map_err(|_| Error::CleanupUnconfirmed)?;
            let drain = async {
                let mut stdout_sink = tokio::io::sink();
                let mut stderr_sink = tokio::io::sink();
                let _ = tokio::join!(
                    tokio::io::copy(&mut process.stdout, &mut stdout_sink),
                    tokio::io::copy(&mut process.stderr, &mut stderr_sink),
                );
            };
            tokio::time::timeout(Duration::from_secs(1), drain)
                .await
                .map_err(|_| Error::CleanupUnconfirmed)?;
            tracing::debug!(%error, "agy background update stopped");
            Ok(())
        }
    }
}

pub(super) async fn models(
    config: &runtime::ResolvedCommand<'_>,
    cwd: &str,
    cancellation: CancellationToken,
) -> Result<Value, Error> {
    let stdout = read_command(config, cwd, &["models"], cancellation).await?;
    let models = tokio::task::spawn_blocking(move || parse_models(&stdout))
        .await
        .map_err(|_| Error::Provider("agy model parser task failed".into()))??;
    Ok(serde_json::json!({
        "installation":{"kind":"available"},
        "authentication":{"kind":"unknown","source":"agy models"},
        "models":{"kind":"ok","models":models}
    }))
}

pub(super) async fn usage_limits(
    config: &runtime::ResolvedCommand<'_>,
    cwd: &str,
    cancellation: CancellationToken,
) -> Result<Value, Error> {
    // Use the dedicated `agy usage` subcommand rather than `-p /usage`:
    // print mode falls back to launching an interactive browser OAuth flow
    // when silent token refresh hits a transient network error during
    // background quota probes.
    let stdout = read_command(
        config,
        cwd,
        &["usage", "--output-format", "stream-json"],
        cancellation,
    )
    .await?;
    tokio::task::spawn_blocking(move || parse_usage(&stdout))
        .await
        .map_err(|_| Error::Provider("agy usage parser task failed".into()))?
}

fn parse_usage(stdout: &[u8]) -> Result<Value, Error> {
    use maka_agent_api::external::ExternalUsageLimits;
    use maka_agent_ports::provider::{UsageLimit, UsagePeriod};

    #[derive(Deserialize)]
    struct ResultEnvelope {
        status: String,
        num_turns: u64,
        command: UsageCommand,
    }
    #[derive(Deserialize)]
    struct UsageCommand {
        name: String,
        data: Groups,
    }
    #[derive(Deserialize)]
    struct Groups {
        groups: Vec<Group>,
    }
    #[derive(Deserialize)]
    struct Group {
        name: String,
        description: Option<String>,
        buckets: Vec<Bucket>,
    }
    #[derive(Deserialize)]
    struct Bucket {
        window: Window,
        remaining_fraction: f64,
        reset_time: Option<String>,
        #[serde(default)]
        disabled: bool,
    }
    #[derive(Deserialize)]
    enum Window {
        #[serde(rename = "weekly")]
        Weekly,
        #[serde(rename = "5h")]
        FiveHours,
    }
    let invalid = || Error::Invalid("agy returned invalid usage limits".into());
    let output = std::str::from_utf8(stdout).map_err(|_| invalid())?;
    let mut result = None;
    for line in output.lines() {
        let mut event: Value = serde_json::from_str(line).map_err(|_| invalid())?;
        if event["event"] == "result" {
            if result.is_some() {
                return Err(invalid());
            }
            result = Some(
                serde_json::from_value::<ResultEnvelope>(event["result"].take())
                    .map_err(|_| invalid())?,
            );
        }
    }
    let result = result.ok_or_else(invalid)?;
    if result.status != "SUCCESS" || result.num_turns != 0 || result.command.name != "usage" {
        return Err(invalid());
    }
    let mut limits = Vec::new();
    for group in result.command.data.groups {
        let label = group.name.trim();
        if label.is_empty() || label.chars().any(char::is_control) {
            return Err(invalid());
        }
        let models: Vec<String> = group
            .description
            .as_deref()
            .and_then(|text| text.strip_prefix("Models within this group:"))
            .into_iter()
            .flat_map(|names| names.split(','))
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(Into::into)
            .collect();
        for bucket in group.buckets {
            let period = UsagePeriod::Duration {
                seconds: match bucket.window {
                    Window::Weekly => 7 * 24 * 3600,
                    Window::FiveHours => 5 * 3600,
                },
            };
            if bucket.disabled {
                limits.push(UsageLimit::Disabled {
                    label: label.into(),
                    period,
                });
            } else {
                if !(0.0..=1.0).contains(&bucket.remaining_fraction) {
                    return Err(invalid());
                }
                let resets_at = bucket
                    .reset_time
                    .map(|reset| {
                        let timestamp: jiff::Timestamp = reset.parse().map_err(|_| invalid())?;
                        u64::try_from(timestamp.as_second()).map_err(|_| invalid())
                    })
                    .transpose()?;
                limits.push(UsageLimit::Window {
                    label: Some(label.into()),
                    period: Some(period),
                    resets_at,
                    used_percent: (1.0 - bucket.remaining_fraction) * 100.0,
                    quantity: None,
                    models: models.clone(),
                });
            }
        }
    }
    serde_json::to_value(ExternalUsageLimits::Ready {
        limits,
        refreshing: false,
    })
    .map_err(|_| invalid())
}

async fn read_command(
    config: &runtime::ResolvedCommand<'_>,
    cwd: &str,
    args: &[&str],
    cancellation: CancellationToken,
) -> Result<Vec<u8>, Error> {
    use tokio::io::AsyncWriteExt;
    if cancellation.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let mut command = config.command(cwd);
    command.env(DISABLE_AUTO_UPDATE_ENV, "true");
    command.args(args);
    let mut process = maka_process::pipe::spawn(command)
        .await
        .map_err(runtime::process_error)?;
    let observed = async {
        process
            .stdin
            .shutdown()
            .await
            .map_err(|_| Error::Provider("Could not close agy query input".into()))?;
        let status = async {
            process
                .child
                .wait()
                .await
                .map_err(|_| Error::CleanupUnconfirmed)
        };
        tokio::try_join!(
            status,
            query_output(&mut process.stdout, true),
            query_output(&mut process.stderr, false),
        )
    };
    let observed = tokio::select! {
        biased;
        () = cancellation.cancelled() => Err(Error::Cancelled),
        result = tokio::time::timeout(runtime::SETUP_TIMEOUT, observed) => {
            result.unwrap_or_else(|_| Err(Error::Provider("agy query timed out".into())))
        }
    };
    let (status, stdout, _) = match observed {
        Ok(value) => value,
        Err(error) => {
            process
                .child
                .terminate()
                .await
                .map_err(|_| Error::CleanupUnconfirmed)?;
            tokio::time::timeout(std::time::Duration::from_secs(4), process.child.wait())
                .await
                .map_err(|_| Error::CleanupUnconfirmed)?
                .map_err(|_| Error::CleanupUnconfirmed)?;
            let drain = async {
                let mut stdout_sink = tokio::io::sink();
                let mut stderr_sink = tokio::io::sink();
                tokio::try_join!(
                    tokio::io::copy(&mut process.stdout, &mut stdout_sink),
                    tokio::io::copy(&mut process.stderr, &mut stderr_sink),
                )
            };
            tokio::time::timeout(std::time::Duration::from_secs(1), drain)
                .await
                .map_err(|_| Error::CleanupUnconfirmed)?
                .map_err(|_| Error::CleanupUnconfirmed)?;
            return Err(error);
        }
    };
    if !status.success() {
        // Native diagnostics may contain account information; they are never surfaced.
        return Err(Error::Provider("agy query failed".into()));
    }
    Ok(stdout)
}

async fn query_output(
    reader: &mut (impl tokio::io::AsyncRead + Unpin),
    retain: bool,
) -> Result<Vec<u8>, Error> {
    use tokio::io::AsyncReadExt;
    let mut result = Vec::new();
    let mut buffer = [0; 8192];
    let mut observed = 0usize;
    loop {
        let count = reader
            .read(&mut buffer)
            .await
            .map_err(|_| Error::Provider("Could not read agy query output".into()))?;
        if count == 0 {
            return Ok(result);
        }
        observed += count;
        if observed > runtime::MAX_MESSAGE_BYTES {
            return Err(Error::Invalid(
                "agy query output exceeds the 256 MiB observation budget".into(),
            ));
        }
        if retain {
            result.extend_from_slice(&buffer[..count]);
        }
    }
}

fn parse_models(bytes: &[u8]) -> Result<Vec<Value>, Error> {
    let catalog = std::str::from_utf8(bytes)
        .map_err(|_| Error::Invalid("agy models returned non-UTF-8 output".into()))?;
    let mut rows = Vec::new();
    let mut ids = std::collections::BTreeSet::new();
    for row in catalog.lines() {
        let (id, name) = row
            .split_once('\t')
            .filter(|(id, name)| !id.is_empty() && !name.is_empty() && !name.contains('\t'))
            .ok_or_else(|| Error::Invalid("agy models returned a malformed TSV row".into()))?;
        if !ids.insert(id) {
            return Err(Error::Invalid("agy models returned duplicate IDs".into()));
        }
        rows.push((id, name));
    }
    // ACP accepts the base model and thought_level separately. Only collapse a
    // family when the CLI actually lists multiple matching ID/name variants.
    // A lone suffix can be part of a model's identity (e.g. GPT-OSS Medium).
    let mut families: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for &(id, name) in &rows {
        if let Some((base, label, effort)) = model_variant(id, name) {
            families
                .entry((base, label))
                .or_default()
                .push((id, effort));
        }
    }
    families.retain(|(base, label), variants| {
        variants.len() > 1
            && !ids.contains(base)
            && rows.iter().all(|(id, name)| {
                let Some((prefix, effort)) = id.rsplit_once('-') else {
                    return true;
                };
                prefix != *base
                    || !EFFORTS.contains(&effort)
                    || model_variant(id, name).is_some_and(|(_, candidate, _)| candidate == *label)
            })
    });
    let mut emitted = std::collections::BTreeSet::new();
    let mut models = Vec::new();
    for (id, name) in rows {
        if let Some((base, label, _)) = model_variant(id, name)
            && let Some(variants) = families.get(&(base, label))
        {
            if !emitted.insert(base) {
                continue;
            }
            let mut variants = variants.clone();
            variants.sort_by_key(|(_, effort)| EFFORTS.iter().position(|level| level == effort));
            models.push(serde_json::json!({
                "id":base, "displayName":label,
                "effortLevels":variants.iter().map(|(_, effort)| effort).collect::<Vec<_>>(),
                "aliases":variants.iter().map(|(id, effort)| serde_json::json!({"id":id,"effort":effort})).collect::<Vec<_>>()
            }));
        } else {
            models.push(serde_json::json!({"id":id,"displayName":name}));
        }
    }
    Ok(models)
}

const EFFORTS: &[&str] = &[
    "off", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];

fn model_variant<'a>(id: &'a str, name: &'a str) -> Option<(&'a str, &'a str, &'a str)> {
    let (base, effort) = id.rsplit_once('-')?;
    let (label, suffix) = name.strip_suffix(')')?.rsplit_once(" (")?;
    (!base.is_empty()
        && !label.is_empty()
        && EFFORTS.contains(&effort)
        && suffix.eq_ignore_ascii_case(effort))
    .then_some((base, label, effort))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_update_disabled_respects_explicit_cli_values() {
        for (value, disabled) in [
            ("1", true),
            ("true", true),
            ("TRUE", true),
            ("yes", true),
            ("YeS", true),
            ("on", true),
            ("ON", true),
            ("0", false),
            ("false", false),
            ("", false),
        ] {
            let config = NativeCommand {
                executable: "agy".into(),
                args: vec![],
                env: BTreeMap::from([(DISABLE_AUTO_UPDATE_ENV.into(), value.into())]),
            };
            assert_eq!(auto_update_disabled(&config), disabled, "{value:?}");
        }
    }

    #[test]
    fn update_is_single_flight_and_cools_down_for_an_hour_after_exit() {
        let mut state = UpdateState::default();
        let start = Instant::now();
        assert!(state.try_start(start));
        let exit = start + Duration::from_secs(7200);
        assert!(!state.try_start(exit));
        state.finish(exit);
        assert!(!state.try_start(exit + Duration::from_secs(3599)));
        assert!(state.try_start(exit + Duration::from_secs(3600)));
    }

    #[tokio::test]
    async fn usage_limits_invokes_usage_subcommand_and_parses_stream_json() {
        let dir = tempfile::tempdir().expect("temp dir");
        let script = dir.path().join("mock_agy.cjs");
        std::fs::write(
            &script,
            r#"
const args = process.argv.slice(2);
if (JSON.stringify(args) !== JSON.stringify(['usage', '--output-format', 'stream-json'])) {
  process.stderr.write('unexpected args: ' + JSON.stringify(args) + '\n');
  process.exit(2);
}
if (process.env.AGY_CLI_DISABLE_AUTO_UPDATE !== 'true') {
  process.stderr.write('expected AGY_CLI_DISABLE_AUTO_UPDATE=true\n');
  process.exit(3);
}
const payload = {
  description: 'Quota summary',
  groups: [
    {
      name: 'Gemini Models',
      description: 'Models within this group: Gemini 4 Neon, Gemini 4 Carbon',
      buckets: [
        {
          id: 'gemini-weekly',
          name: 'Weekly Limit Remaining',
          window: 'weekly',
          remaining_fraction: 0.9,
          reset_time: '2026-12-24T18:00:58Z'
        },
        {
          id: 'gemini-5h',
          name: 'Five Hour Limit Remaining',
          window: '5h',
          remaining_fraction: 0.75,
          reset_time: '2026-12-18T12:28:40Z'
        }
      ]
    },
    {
      name: 'Claude and GPT models',
      description: 'Models within this group: Claude Opus 5.5',
      buckets: [
        {
          id: '3p-weekly',
          name: 'Weekly Limit Remaining',
          window: 'weekly',
          remaining_fraction: 1
        },
        {
          id: '3p-5h',
          name: 'Five Hour Limit Remaining',
          window: '5h',
          remaining_fraction: 0,
          disabled: true
        }
      ]
    }
  ]
};
process.stdout.write(JSON.stringify({ event: 'command_result', command: { name: 'usage', data: payload } }) + '\n');
process.stdout.write(JSON.stringify({
  event: 'result',
  result: {
    conversation_id: '',
    status: 'SUCCESS',
    response: '',
    duration_seconds: 0,
    num_turns: 0,
    command: { name: 'usage', data: payload }
  }
}) + '\n');
"#,
        )
        .expect("write mock agy script");

        let config = NativeCommand {
            executable: "node".into(),
            args: vec![script.to_string_lossy().into_owned()],
            env: BTreeMap::new(),
        };
        let cwd = dir.path().to_string_lossy().into_owned();
        let resolved = runtime::resolve(&config, &cwd)
            .await
            .require()
            .expect("resolve node command");

        let limits = usage_limits(&resolved, &cwd, CancellationToken::new())
            .await
            .expect("agy usage query succeeds");

        assert_eq!(limits["kind"], "ready");
        let list = limits["limits"].as_array().expect("limits array");
        assert_eq!(list.len(), 4);
        assert_eq!(list[0]["kind"], "window");
        assert_eq!(list[0]["label"], "Gemini Models");
        assert_eq!(list[0]["period"]["seconds"], 7 * 24 * 3600);
        assert_eq!(list[0]["resetsAt"], 1_798_135_258u64);
        assert!((list[0]["usedPercent"].as_f64().unwrap() - 10.0).abs() < 1e-9);
        assert_eq!(
            list[0]["models"],
            serde_json::json!(["Gemini 4 Neon", "Gemini 4 Carbon"])
        );
        assert_eq!(list[1]["period"]["seconds"], 5 * 3600);
        assert!((list[1]["usedPercent"].as_f64().unwrap() - 25.0).abs() < 1e-9);
        assert_eq!(list[2]["kind"], "window");
        assert_eq!(list[2]["usedPercent"], 0.0);
        assert!(list[2].get("resetsAt").is_none());
        assert_eq!(list[3]["kind"], "disabled");
        assert_eq!(list[3]["label"], "Claude and GPT models");
    }

    #[test]
    fn parse_usage_rejects_missing_result_event() {
        let output =
            br#"{"event":"command_result","command":{"name":"usage","data":{"groups":[]}}}"#;
        assert!(matches!(parse_usage(output), Err(Error::Invalid(_))));
    }
}
