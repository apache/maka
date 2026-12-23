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

use maka_event_log::projects::ProjectRecord;
use maka_fs_tools::workspace::project::{ProjectKind, resolve_selected};
use maka_host_runtime::HostError;
use maka_remote_transport::maka_server::MirrorProject;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io, path::Path, time::Duration};
use tokio::process::Command;

pub(super) async fn collect(
    records: &[ProjectRecord],
    prefix: &str,
    groups: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, MirrorProject>, HostError> {
    let mut projects = BTreeMap::new();
    for record in records {
        let mut path = None;
        let mut repo_identity = groups
            .get(&record.id)
            .filter(|group| !group.is_empty())
            .map(|group| format!("group:{group}"));
        let mut locations: Vec<_> = record.locations.iter().collect();
        locations.sort_by(|a, b| {
            b.last_used_at
                .cmp(&a.last_used_at)
                .then_with(|| a.path.cmp(&b.path))
        });
        for location in locations {
            let resolved = match resolve_selected(Path::new(&location.path)).await {
                Ok(resolved) => resolved,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) =>
                {
                    continue;
                }
                Err(error) => {
                    log::debug!(
                        "could not resolve mirror checkout for {}: {error}",
                        record.id
                    );
                    continue;
                }
            };
            let digest = hex::encode(Sha256::digest(resolved.identity()?.as_bytes()));
            if record.identity != format!("{prefix}project:{digest}") {
                continue;
            }
            path = Some(location.path.clone());
            if repo_identity.is_none()
                && let ProjectKind::Git { common_dir, .. } = resolved.kind
            {
                match git_identity(&common_dir).await {
                    Ok(identity) => repo_identity = identity,
                    Err(error) => log::debug!(
                        "could not read mirror Git identity for {}: {error}",
                        record.id
                    ),
                }
            }
            break;
        }
        let project = MirrorProject {
            project_id: record.id.clone(),
            name: record.name.clone(),
            path,
            repo_identity,
            updated_at_ms: record
                .last_used_at
                .max(record.archived_at.unwrap_or_default()),
        };
        projects.insert(project.project_id.clone(), project);
    }
    Ok(projects)
}

async fn git_identity(common_dir: &Path) -> Result<Option<String>, HostError> {
    let config_path = common_dir.join("config");
    let git_config_path = maka_sandbox::policy_path_from_resolved(&config_path)
        .map(std::borrow::Cow::into_owned)
        .unwrap_or_else(|_| dunce::simplified(&config_path).to_path_buf());
    let mut command = Command::new("git");
    command
        .args(["config", "--no-includes", "--file"])
        .arg(&git_config_path)
        .args(["--get-regexp", "^remote\\..*\\.url$"])
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    let result = tokio::time::timeout(Duration::from_secs(3), command.output()).await??;
    match result.status.code() {
        Some(0) => {}
        Some(1) => return Ok(None),
        _ => return Err(format!("could not read Git remotes ({})", result.status).into()),
    }
    let text = std::str::from_utf8(&result.stdout)?;
    Ok(text
        .lines()
        .filter_map(|line| {
            let (key, url) = line.split_once(' ')?;
            let remote = key.strip_prefix("remote.")?.strip_suffix(".url")?;
            let rank = match remote {
                "origin" => 0,
                "upstream" => 1,
                _ => 2,
            };
            Some((rank, remote, normalize(url)?))
        })
        .min()
        .map(|(_, _, identity)| identity))
}

fn normalize(remote: &str) -> Option<String> {
    let remote = remote.trim();
    let url = if remote.contains("://") {
        reqwest::Url::parse(remote).ok()?
    } else {
        let (authority, path) = remote.split_once(':')?;
        if authority.len() <= 1 || authority.contains(['/', '\\']) {
            return None;
        }
        reqwest::Url::parse(&format!(
            "ssh://{authority}/{}",
            path.trim_start_matches('/')
        ))
        .ok()?
    };
    let default_port = match url.scheme() {
        "https" => 443,
        "http" => 80,
        "ssh" => 22,
        "git" => 9418,
        _ => return None,
    };
    let host = url.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    let path = url.path().trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    if path.is_empty() {
        return None;
    }
    let port = url.port().filter(|port| *port != default_port);
    Some(match port {
        Some(port) => format!("{host}:{port}/{path}"),
        None => format!("{host}/{path}"),
    })
}
