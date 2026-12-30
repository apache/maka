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
use maka_agent_api::contract::cross_root::{ENDPOINT, READ, ReadOutput};
use maka_agent_facts::{
    durable::RunOwner,
    read::{ReadInput, ReadRequest, ResourceAddress},
};
use maka_agent_state::{
    artifacts::{ArtifactStore, SessionScope},
    session_history::SessionHistory,
};
use maka_event_log::root_store::DataWriter;
use maka_host_runtime::application::RootRouter;

pub use archive::ArchiveStreams;

pub fn page_budget() -> usize {
    read_page_budget()
}

pub(super) async fn routed_read(
    router: Option<&dyn RootRouter>,
    target_root: &str,
    input: ReadInput,
    stop: &CancellationToken,
) -> Result<Output, ToolError> {
    let router =
        router.ok_or_else(|| failed(format!("Read requires a route to Root '{target_root}'")))?;
    let input = serde_json::to_value(input).map_err(failed)?;
    let reply = tokio::select! {
        biased;
        () = stop.cancelled() => return Err(failed("Workspace file operation cancelled")),
        result = router.call(target_root, ENDPOINT, READ, input, Default::default(), None) => result.map_err(failed)?,
    };
    Ok(match serde_json::from_value(reply).map_err(failed)? {
        ReadOutput::Page { value } => Output::Json(value),
        ReadOutput::Image { mime_type, data } => Output::Image {
            bytes: STANDARD.decode(data).map_err(failed)?,
            mime_type,
        },
        ReadOutput::Audio { mime_type, data } => {
            let bytes = STANDARD.decode(data).map_err(failed)?;
            if bytes.len() > maka_workspace_api::files::MAX_CROSS_SESSION_AUDIO_READ_BYTES {
                return Err(failed("Cross-session audio exceeds the 20 MiB Read limit"));
            }
            Output::Audio { bytes, mime_type }
        }
    })
}

/// Read an attachment after the calling endpoint has authorized the Session.
pub async fn read_attachment(
    writer: DataWriter,
    owner: RunOwner,
    session_id: String,
    mut attachment_id: String,
    mut request: ReadRequest,
    allow_direct_ref: bool,
    stop: &CancellationToken,
) -> Result<Output, ToolError> {
    let scope = SessionScope {
        owner,
        session: session_id.clone(),
    };
    let artifacts = ArtifactStore::new(writer);
    if !request.is_continuation() {
        let record = artifacts
            .resolve(scope.clone(), attachment_id)
            .await
            .map_err(failed)?
            .ok_or_else(|| failed("Attachment was not found in the target Session"))?;
        attachment_id = record.id;
        request
            .bind_resource(&ResourceAddress::SessionAttachment {
                session_id,
                attachment_id: attachment_id.clone(),
            })
            .map_err(failed)?;
    }
    attachments::read(
        &artifacts,
        scope,
        attachment_id,
        request,
        allow_direct_ref,
        stop,
    )
    .await
}

/// Read a tool result after the calling endpoint has authorized the Session.
pub async fn read_tool_result(
    archives: &ArchiveStreams,
    writer: DataWriter,
    owner: RunOwner,
    session_id: String,
    event_id: String,
    mut request: ReadRequest,
    stop: &CancellationToken,
) -> Result<Output, ToolError> {
    let history = SessionHistory::new(writer, owner, session_id.clone());
    let cut = history.capture().await.map_err(failed)?;
    let source = history
        .resolve_tool_result(&cut, &event_id)
        .await
        .map_err(failed)?
        .ok_or_else(|| failed("Tool result was not found in the target Session"))?;
    if !request.is_continuation() {
        request
            .bind_resource(&ResourceAddress::SessionToolResult {
                session_id,
                event_id: source.item.recorded.id.to_string(),
            })
            .map_err(failed)?;
    }
    let page = archive::read(
        archives,
        &history,
        &cut,
        &source.item,
        &source.tool_name,
        &request,
        stop,
    )
    .await?;
    cancelled(stop)?;
    serde_json::to_value(page).map(Output::Json).map_err(failed)
}
