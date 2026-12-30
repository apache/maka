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

use crate::run::{format_rejection, mutate, query, resolve_workspace, write_stdout};
use maka_agent_api::contract::{BakaOpened, Created};
use maka_host_runtime::{HostError, application::host::Client};
use serde_json::{Value, json};
use std::{num::NonZeroU32, path::PathBuf};

#[derive(clap::Args)]
pub(super) struct Args {
    /// Business Host Root (default: ~/.maka/application/host).
    #[arg(long, global = true, value_name = "DIRECTORY")]
    root: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Create a private invitation and print its URI and invite ID as JSON.
    Invite {
        #[arg(value_name = "room-id")]
        room_id: String,
        #[arg(long, value_parser = ["collaborate", "chat_only"], default_value = "collaborate")]
        mode: String,
        #[arg(long, value_name = "N", default_value = "1")]
        max_uses: NonZeroU32,
        #[arg(long, value_name = "H", default_value = "24")]
        ttl_hours: NonZeroU32,
    },
    /// Join as yourself, optionally bringing one local Agent.
    Join {
        #[arg(value_name = "invite-uri")]
        uri: String,
        /// Public display name (defaults to the local hostname).
        #[arg(long, value_parser = |name: &str| maka_remote_pairing::validate_pairing_name(name).map(str::to_owned))]
        name: Option<String>,
        /// Let Room members wake your Baka with its existing conversation and tools.
        #[arg(long, group = "binding")]
        baka: bool,
        /// Bring an existing local Agent session.
        #[arg(long, group = "binding", value_name = "id")]
        session: Option<String>,
        /// Create a room agent in the current directory with full access unless the role restricts it.
        #[arg(long, group = "binding", value_name = "slug")]
        new_role: Option<String>,
    },
    /// Leave a joined Room using its session URI or membership ID.
    Leave {
        #[arg(value_name = "room-uri-or-membership")]
        target: String,
    },
}

impl Args {
    pub(super) async fn run(self) -> Result<(), HostError> {
        let root = crate::application::root_path(self.root)?;
        let mut host = crate::deployment::connect_local(root).await?;
        let result = match host.catalogue().startup_error() {
            Some(error) => Err(format!("Host startup failed: {error}").into()),
            None => self.command.execute(&host).await,
        };
        match (result, host.close().await) {
            (Ok(output), Ok(())) => write_stdout(output.to_string(), &Default::default()).await,
            (Err(error), Ok(())) => Err(error),
            (Ok(_), Err(error)) => Err(error.into()),
            (Err(error), Err(close)) => {
                Err(format!("{error}; Host cleanup failed: {close}").into())
            }
        }
    }
}

impl Command {
    async fn execute(self, host: &Client) -> Result<Value, HostError> {
        match self {
            Self::Invite {
                room_id,
                mode,
                max_uses,
                ttl_hours,
            } => {
                let ttl = jiff::SignedDuration::from_hours(ttl_hours.get().into());
                let expires = jiff::Timestamp::now().checked_add(ttl)?;
                mutate(
                    host,
                    "agent",
                    "createRoomInvite",
                    json!({
                        "sessionId": room_id, "mode": mode, "maxUses": max_uses,
                        "expiresAtMs": expires.as_millisecond(),
                    }),
                )
                .await
            }
            Self::Join {
                uri,
                name,
                baka,
                session,
                new_role,
            } => {
                if baka || session.is_some() || new_role.is_some() {
                    let preview: Value =
                        query(host, "agent", "previewRoomInvite", json!({"uri": uri})).await?;
                    if let Some(id) = preview.get("sessionId") {
                        if preview
                            .get("needsRouteRefresh")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                        {
                            let name = name.unwrap_or_else(maka_remote_pairing::default_host_name);
                            return mutate(
                                host,
                                "agent",
                                "joinRoom",
                                json!({"uri": uri, "name": name}),
                            )
                            .await;
                        }
                        return Ok(
                            json!({"sessionId": id, "membershipId": preview["membershipId"]}),
                        );
                    }
                    if preview["mode"] == "chat_only" {
                        return Err("chat_only invites do not allow an Agent or Baka".into());
                    }
                }
                let name = name.unwrap_or_else(maka_remote_pairing::default_host_name);
                let session = if baka {
                    match mutate(host, "agent", "openBaka", json!({})).await? {
                        BakaOpened::Opened { session_id, .. } => Some(session_id),
                        BakaOpened::Rejected { reason } => {
                            return Err(format!("Baka unavailable: {reason:?}").into());
                        }
                    }
                } else if let Some(role) = &new_role {
                    let path = resolve_workspace(None).await?;
                    eprintln!(
                        "This room agent will run with full access unless the role restricts it."
                    );
                    let input = json!({
                        "title": role, "role": role, "labels": [], "guestAgent": true,
                        "workspace": {"kind": "directory", "path": path}
                    });
                    match mutate(host, "agent", "create", input).await? {
                        Created::Created { session } => Some(session.id),
                        Created::Rejected { reason } => {
                            return Err(format!(
                                "session creation rejected: {}",
                                format_rejection(&reason)
                            )
                            .into());
                        }
                    }
                } else {
                    session
                };
                let mut input = json!({"uri": uri, "name": name, "newAgent": new_role.is_some()});
                if let Some(id) = session {
                    input["sessionId"] = Value::String(id);
                }
                mutate(host, "agent", "joinRoom", input).await
            }
            Self::Leave { target } => {
                let session = if target.starts_with("maka://") {
                    target
                } else {
                    let joined: Value = query(host, "agent", "joinedRooms", json!({})).await?;
                    joined["rooms"]
                        .as_array()
                        .ok_or("missing joined rooms")?
                        .iter()
                        .find(|room| room["membershipId"] == target)
                        .and_then(|room| room["sessionId"].as_str())
                        .ok_or("unknown Room membership")?
                        .to_owned()
                };
                mutate(host, "agent", "leaveRoom", json!({"sessionId": session})).await
            }
        }
    }
}
