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

use super::{AGENT, Client, HostFilesystem, JsonValue, Owner, SubscriptionKind};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub(super) enum RoomVideo {
    Local(CancellationToken),
    Remote,
}

pub(super) async fn subscription_kind(
    owner: &Owner,
    client: &Client,
    endpoint: &str,
    method: &str,
) -> Result<SubscriptionKind, String> {
    if method != "roomSpaceConnect" {
        return Ok(SubscriptionKind::Events);
    }
    let bound = client.describe(endpoint).await?;
    if endpoint != AGENT && bound.contract.name != super::AGENT_CONTRACT.name {
        return Ok(SubscriptionKind::Events);
    }
    let mut video = RoomVideo::Remote;
    if cfg!(target_os = "macos")
        && owner.filesystem == HostFilesystem::Native
        && client.source().state_domain == owner.local_root_id
        && client.is_local_owner().await
    {
        let original = owner.client().describe(AGENT).await?;
        if bound.provider == original.provider && bound.export == original.export {
            super::require_contract(AGENT, method, &bound.contract)?;
            video = RoomVideo::Local(owner.stopping.child_token());
        }
    }
    Ok(SubscriptionKind::RoomSpace(video))
}

impl RoomVideo {
    pub(super) fn close(&self) {
        if let Self::Local(stop) = self {
            stop.cancel();
        }
    }

    pub(super) fn observe(&self, owner: &Owner, value: &mut JsonValue) -> Result<(), String> {
        let Some(frame) = value.as_object_mut() else {
            return Ok(());
        };
        let socket = frame.remove("mediaSocket");
        match frame.get("kind").and_then(JsonValue::as_str) {
            Some("closed") => self.close(),
            Some("connected") => {
                if let (Self::Local(stop), Some(JsonValue::String(path))) = (self, socket) {
                    let token = frame
                        .get("token")
                        .and_then(JsonValue::as_str)
                        .ok_or("Missing room space token")?;
                    let session =
                        owner
                            .media
                            .attach(token, &path, owner.video_frames.scoped(token));
                    let stop = stop.clone();
                    owner.spawn(async move {
                        if let Some(Err(error)) = stop.run_until_cancelled(session).await {
                            eprintln!("maka-workbench: room media failed: {error}");
                        }
                    })?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}
