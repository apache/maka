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

use super::{Api, ApiResult, Error, TimedJson, bearer, directory};
use crate::maka_server::{
    CallerRole, ServerMode, ServerUpdates, WebServerInfo, directory::TokenHash,
};
use axum::{Json, extract::State, http::HeaderMap};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(super) enum Request {
    Status,
    Check,
    Apply {
        version: String,
        instance_id: String,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Status {
    instance_id: Uuid,
    #[serde(flatten)]
    info: WebServerInfo,
    can_install: bool,
    available_version: Option<String>,
    phase: &'static str,
    last_error: Option<String>,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Updating,
    Failed(String),
}

#[derive(Default)]
struct Progress {
    available_version: Option<String>,
    phase: Phase,
}

pub(in crate::maka_server) struct Update {
    id: Uuid,
    version: String,
    backend: ServerUpdates,
    stop: tokio_util::sync::CancellationToken,
    checking: tokio::sync::Mutex<()>,
    progress: Mutex<Progress>,
}

impl Update {
    pub(in crate::maka_server) fn new(
        version: String,
        backend: ServerUpdates,
        stop: tokio_util::sync::CancellationToken,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            version,
            backend,
            stop,
            checking: tokio::sync::Mutex::new(()),
            progress: Mutex::default(),
        }
    }

    pub(super) fn info(&self) -> WebServerInfo {
        WebServerInfo {
            version: self.version.clone(),
            mode: match self.backend {
                ServerUpdates::Builtin => ServerMode::Builtin,
                ServerUpdates::Development => ServerMode::Development,
                ServerUpdates::Standalone { .. } => ServerMode::Standalone,
            },
        }
    }

    fn status(&self, control: bool) -> Status {
        let progress = self.progress.lock().expect("server update");
        let (can_install, disabled) = match &self.backend {
            ServerUpdates::Standalone { apply, .. } if control => {
                (apply.is_ok(), apply.as_ref().err().cloned())
            }
            _ => (false, None),
        };
        let (phase, last_error) = match &progress.phase {
            Phase::Idle => ("idle", disabled),
            Phase::Updating => ("updating", None),
            Phase::Failed(reason) => ("failed", Some(reason.clone())),
        };
        Status {
            instance_id: self.id,
            info: self.info(),
            can_install,
            available_version: progress.available_version.clone(),
            phase,
            last_error,
        }
    }
}

pub(super) async fn handle(
    State(api): State<Api>,
    headers: HeaderMap,
    TimedJson(request): TimedJson<Request>,
) -> ApiResult<Json<Status>> {
    let token = TokenHash::new(bearer(&headers)?);
    let (role, ..) = api
        .store
        .transaction(move |db, _| directory::web::whoami(db, token))
        .await?;
    let control = matches!(role, CallerRole::Admin | CallerRole::Control);
    let update = &api.public.update;
    let target = match request {
        Request::Status => return Ok(Json(update.status(control))),
        Request::Check => None,
        Request::Apply {
            version,
            instance_id,
        } => {
            if !control {
                return Err(Error::Forbidden);
            }
            if instance_id != update.id.to_string() {
                return Err(Error::Conflict("Server instance changed"));
            }
            Some(version)
        }
    };
    let ServerUpdates::Standalone { check, apply } = &update.backend else {
        return Err(Error::Unavailable("This server cannot check for updates"));
    };
    let _checking = update
        .checking
        .try_lock()
        .map_err(|_| Error::Conflict("Update check in progress"))?;
    if matches!(
        update.progress.lock().expect("server update").phase,
        Phase::Updating
    ) {
        return Err(Error::Conflict("Update in progress"));
    }
    if let Some(version) = target {
        let install = apply
            .as_ref()
            .map_err(|_| Error::Unavailable("This server cannot install updates"))?;
        {
            let mut progress = update.progress.lock().expect("server update");
            if progress.available_version.as_ref() != Some(&version) {
                return Err(Error::Conflict("Available version changed"));
            }
            progress.phase = Phase::Updating;
        }
        let status = update.status(control);
        let task = install(version);
        let public = api.public.clone();
        let store = api.store;
        tokio::spawn(async move {
            let run = async move {
                let commit = task.await?;
                store
                    .transaction(move |db, _| directory::require_control(db, token))
                    .await?;
                drop(store);
                commit.await
            };
            let result = tokio::select! {
                biased;
                _ = public.update.stop.cancelled() => return,
                result = run => result,
            };
            if let Err(error) = result {
                tracing::error!(%error, "Maka Server update failed");
                public.update.progress.lock().expect("server update").phase =
                    Phase::Failed(error.to_string());
            }
        });
        return Ok(Json(status));
    }
    let available = check().await;
    api.store
        .transaction(move |db, _| directory::web::whoami(db, token))
        .await?;
    match available {
        Ok(version) => {
            *update.progress.lock().expect("server update") = Progress {
                available_version: version,
                phase: Phase::Idle,
            };
        }
        Err(error) => {
            *update.progress.lock().expect("server update") = Progress {
                available_version: None,
                phase: Phase::Failed(error.to_string()),
            };
            return Err(Error::Internal(error));
        }
    }
    Ok(Json(update.status(control)))
}
