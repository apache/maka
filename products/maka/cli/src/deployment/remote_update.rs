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

use super::{Deployment, directory, policy, query, service, store};
use maka_event_log::root::{self, FileLease};
use maka_host_runtime::{
    HostError,
    application::host::update::{Context, Handler, Phase, Policy, Request, Status, Target},
};
use maka_updater::{AvailableUpdate, BuildInfo, Channel, Installation};
use std::sync::Arc;

fn signed_channel(info: &BuildInfo) -> bool {
    info.channel != Channel::Dev && info.public_key.is_some()
}

pub(super) async fn check(info: &BuildInfo) -> Result<Option<AvailableUpdate>, HostError> {
    if !signed_channel(info) {
        return Err("this Host build has no signed update channel".into());
    }
    let update = maka_updater::check(info).await?;
    if update
        .as_ref()
        .is_some_and(|update| update.sha256.is_none())
    {
        return Err("signed update has no archive SHA-256".into());
    }
    Ok(update)
}

pub(super) async fn execute(update: &AvailableUpdate, args: &[String]) -> Result<(), HostError> {
    let temp = tokio::task::spawn_blocking(tempfile::tempdir).await??;
    let archive = maka_updater::download(update, temp.path(), |_| {}).await?;
    let (folder, binary) = if cfg!(windows) {
        ("Maka", "maka.exe")
    } else if cfg!(target_os = "macos") {
        ("Maka.app", "Contents/MacOS/maka")
    } else {
        ("maka", "maka")
    };
    let root = temp.path().join(folder);
    let installation =
        Installation::directory(&root, &root.join(binary)).ok_or("invalid Host archive layout")?;
    let staged = maka_updater::stage(installation, archive).await?;
    let executable = staged.scratch_dir().join(folder).join(binary);
    let result = policy::worker::execute(&executable, args).await;
    let cleanup = tokio::task::spawn_blocking(move || {
        drop(staged);
        temp.close()
    })
    .await;
    result?;
    cleanup??;
    Ok(())
}

fn target(current: &Deployment, record: &policy::Record) -> Target {
    Target {
        deployment_id: current.deployment_id,
        config_revision: current.config_revision,
        policy_revision: record.revision,
    }
}

pub(crate) fn handler(deployment: &Deployment) -> Option<Handler> {
    if deployment.mode != super::Mode::Supervised || !signed_channel(&BuildInfo::current()) {
        return None;
    }
    Some(|context, request| {
        Box::pin(async move {
            handle(context, request)
                .await
                .map_err(|error| error.to_string())
        })
    })
}

async fn handle(context: Context<'_>, request: Request) -> Result<Status, HostError> {
    let root = context.root().to_owned();
    let (root, directory) = tokio::task::spawn_blocking(move || {
        let root = root::resolve(&root)?;
        let path = directory(root.root_id())?;
        Ok::<_, HostError>((root, path))
    })
    .await??;
    let store::Installation::Installed(current) = store::read(&directory).await? else {
        return Err("Host is not a managed deployment".into());
    };
    current.validate(&root, &directory)?;
    current.require_active()?;
    if current.mode != super::Mode::Supervised
        || context.generation() != Some(current.generation().as_str())
    {
        return Err("Host is not the active supervised deployment".into());
    }
    let info = BuildInfo::current();
    let nightly_supported = info.channel == Channel::Nightly;
    let mut record = policy::read(&directory).await?;
    let require_target = |expected| -> Result<(), HostError> {
        if expected != target(&current, &record) {
            return Err("deployment or update policy changed; query again".into());
        }
        Ok(())
    };
    let mut available_version = None;
    let start = matches!(request, Request::Apply { .. });
    let next = match request {
        Request::Status => None,
        Request::Check => {
            available_version = check(&info).await?.map(|update| update.version);
            None
        }
        Request::Apply {
            target,
            version,
            when_idle,
        } => {
            require_target(target)?;
            if record.intent.is_some() {
                return Err("another Host update is requested".into());
            }
            let mut update = check(&info).await?.ok_or("no signed update available")?;
            if version != update.version {
                return Err("signed update changed; check again".into());
            }
            update.notes = None;
            update.highlights = None;
            update.release_url = None;
            Some(record.change(
                record.policy,
                Some(policy::Intent::Requested { update, when_idle }),
            )?)
        }
        Request::Cancel { target } => {
            require_target(target)?;
            if record.intent.is_none() {
                return Err("no requested Host update to cancel".into());
            }
            Some(record.change(record.policy, None)?)
        }
        Request::SetPolicy { target, policy } => {
            require_target(target)?;
            let mode = match policy {
                Policy::Manual => policy::Policy::Manual,
                Policy::Nightly => {
                    if !nightly_supported {
                        return Err("this Host does not support signed nightly updates".into());
                    }
                    policy::Policy::SignedNightly
                }
            };
            Some(record.change(mode, record.intent.clone())?)
        }
    };
    let lock = directory.join("executor.lock");
    if let Some(next) = next {
        let path = lock.clone();
        let lease =
            Arc::new(tokio::task::spawn_blocking(move || FileLease::acquire(&path)).await??);
        let grant = context.authorize().await?;
        policy::write(&directory, lease.clone(), &current, &record, &next).await?;
        drop(grant);
        let mut projection = service::schedule(current.clone(), next.enabled(), lease).await;
        if start && projection.is_ok() {
            projection = service::kick_update(current.clone()).await;
        }
        if let Err(error) = projection {
            let path = lock.clone();
            let lease =
                Arc::new(tokio::task::spawn_blocking(move || FileLease::acquire(&path)).await??);
            let mut failed = if start {
                next.change(next.policy, None)?
            } else {
                next.clone()
            };
            failed.last_error = Some(error.to_string().chars().take(2048).collect());
            policy::write(&directory, lease.clone(), &current, &next, &failed).await?;
            if start && !failed.enabled() {
                service::schedule(current.clone(), false, lease).await?;
            }
            record = failed;
        } else {
            record = next;
        }
    }
    let pending = query::pending(&directory, &current).await?.is_some();
    let can_cancel = !pending
        && record.intent.is_some()
        && !tokio::task::spawn_blocking(move || FileLease::is_held(&lock)).await??;
    let phase = if pending || matches!(record.intent, Some(policy::Intent::Waiting { .. })) {
        Phase::Waiting
    } else if record.intent.is_some() {
        Phase::Updating
    } else if record.last_error.is_some() {
        Phase::Failed
    } else {
        Phase::Idle
    };
    Ok(Status {
        target: target(&current, &record),
        policy: match record.policy {
            policy::Policy::Manual => Policy::Manual,
            policy::Policy::Nightly | policy::Policy::SignedNightly => Policy::Nightly,
        },
        current_version: info.version,
        available_version: record
            .intent
            .map(|intent| intent.version().to_owned())
            .or(available_version),
        phase,
        last_error: record.last_error,
        active_calls: 0,
        nightly_supported,
        can_cancel,
    })
}
