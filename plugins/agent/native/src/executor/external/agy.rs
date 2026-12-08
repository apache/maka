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
pub(super) const DISABLE_AUTO_UPDATE_ENV: (&str, &str) = ("AGY_CLI_DISABLE_AUTO_UPDATE", "true");

#[cfg(windows)]
pub(super) const UPDATE_INTERVAL: Duration = Duration::from_secs(60 * 60);
#[cfg(windows)]
const UPDATE_TIMEOUT: Duration = Duration::from_secs(120);

#[cfg(windows)]
pub(super) fn auto_update_disabled(config: &NativeCommand) -> bool {
    if let Some((_, value)) = config
        .env
        .iter()
        .rfind(|(key, _)| key.eq_ignore_ascii_case(DISABLE_AUTO_UPDATE_ENV.0))
    {
        return value == DISABLE_AUTO_UPDATE_ENV.1;
    }
    std::env::var_os(DISABLE_AUTO_UPDATE_ENV.0)
        .is_some_and(|value| value == DISABLE_AUTO_UPDATE_ENV.1)
}

#[cfg(windows)]
pub(super) async fn background_update(
    config: &NativeCommand,
    cwd: &str,
    cancellation: CancellationToken,
) -> Result<(), Error> {
    if cancellation.is_cancelled() || auto_update_disabled(config) {
        return Ok(());
    }
    let runtime::Resolution::Native(resolved) = runtime::resolve(config, cwd).await else {
        return Ok(());
    };
    if cancellation.is_cancelled() {
        return Ok(());
    }
    // Maka disables agy's detached --bg-updater on Windows to avoid terminal flashes;
    // invoking `agy update` under pipe::spawn's CREATE_NO_WINDOW keeps its child
    // `--version` probe inside the hidden console without spawning WindowsTerminal.exe.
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
        result = tokio::time::timeout(UPDATE_TIMEOUT, observed) => {
            result.unwrap_or_else(|_| Err(Error::Provider("agy background update timed out".into())))
        }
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
            if matches!(error, Error::CleanupUnconfirmed) {
                Err(Error::CleanupUnconfirmed)
            } else {
                tracing::debug!(%error, "agy background update stopped");
                Ok(())
            }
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
    let stdout = read_command(
        config,
        cwd,
        &["-p", "/usage", "--output-format", "stream-json"],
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
    serde_json::to_value(ExternalUsageLimits::Ready { limits }).map_err(|_| invalid())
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
    let mut command = config.command_with_defaults(cwd, &[DISABLE_AUTO_UPDATE_ENV]);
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
