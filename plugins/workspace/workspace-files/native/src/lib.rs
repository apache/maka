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

//! Explicit selected-workspace file service. JSON paths never grant directory access.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::future::BoxFuture;
use maka_agent_api::contract::{Workspace, WorkspaceAccess};
use maka_agent_api::session::ResolvedConfiguration;
use maka_agent_authority::computer::{NativeCallAccess, NativeCallContext};
use maka_agent_facts::{
    model::prompt_source::source::{self as pull, ChargedBuffer, SourceBudget, TextSource},
    tools::{ToolError, ToolExecutor},
};
use maka_event_log::RootStore;
use maka_fs_tools::{MutationExecutor, ReadExecutor, ReadScope, WriteCoordinator, WriteScope};
use maka_host_runtime::application::{
    Context, Handler, HandlerError, HandlerResult, HandlerValue, NativeActivation, NativeOwner,
    NativeRegistry,
};
use maka_sandbox::{
    Network, Sandbox,
    filesystem::{Access, Rule},
    grant::Permissions,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

mod archive;
mod attachments;
mod permissions;
mod publication;
pub mod resource;

use maka_workspace_api::files::*;
pub fn provide(registry: &mut NativeRegistry) -> Result<(), String> {
    let writes = WriteCoordinator::shared();
    registry.insert(
        maka_workspace_api::files::IMPLEMENTATION.into(),
        Arc::new(move |context, _| {
            let writes = writes.clone();
            Box::pin(async move {
                let opened = (|| {
                    let persistence = context
                        .persistence()
                        .ok_or("workspace_files_require_persistence")?;
                    let root = persistence
                        .store()
                        .owned_root()
                        .map_err(|_| "workspace_files_root_unavailable")?;
                    let state_root =
                        maka_fs_tools::workspace::project::host_path(root.canonical_path())
                            .map_err(|_| "workspace_files_root_unavailable")?
                            .into();
                    Ok::<_, String>(Arc::new(Files {
                        store: persistence.store().clone(),
                        writes,
                        state_root,
                        root_id: root.root_id().to_owned(),
                        root_router: context.root_router(),
                        archives: Arc::default(),
                    }))
                })();
                match opened {
                    Ok(owner) => NativeActivation {
                        exports: Ok(BTreeMap::from([(
                            EXPORT.into(),
                            maka_plugin_core::runtime::Published {
                                contract: contract(),
                                value: owner.clone() as Arc<dyn Handler>,
                            },
                        )])),
                        owner,
                    },
                    Err(error) => NativeActivation {
                        exports: Err(error),
                        owner: Arc::new(()),
                    },
                }
            })
        }),
    )
}
struct Files {
    archives: Arc<archive::ArchiveStreams>,
    store: Arc<RootStore>,
    writes: Arc<WriteCoordinator>,
    state_root: PathBuf,
    root_id: String,
    root_router: Option<Arc<dyn maka_host_runtime::application::RootRouter>>,
}
impl Handler for Files {
    fn call(
        &self,
        name: String,
        input: Value,
        context: Context,
    ) -> BoxFuture<'static, HandlerResult> {
        let store = self.store.clone();
        let local_root = self.root_id.clone();
        let root_router = self.root_router.clone();
        let writes = self.writes.clone();
        let archives = self.archives.clone();
        let state_root = self.state_root.clone();
        let result = async move {
            if name == "publishChange" {
                return publication::call(&store, writes, state_root, input, &context).await;
            }
            let (_, mutation) = method(&name).ok_or("workspace_file_method_unavailable")?;
            let native = context
                .native_context::<NativeCallContext>()
                .ok_or("workspace_files_require_native_call")?;
            if mutation && context.operation().is_none() {
                return Err("workspace_file_mutation_required".into());
            }
            let mut ticket = context
                .scope()
                .resources
                .reserve()
                .map_err(|e| e.to_string())?;
            ticket.start();
            let result = execute(
                &archives,
                &store,
                writes,
                state_root,
                (&local_root, root_router.as_deref()),
                &name,
                input,
                native.access(),
                &context,
            )
            .await;
            let cleanup = match &result {
                Err(ToolError::CleanupUnconfirmed(message)) => Err(message.clone()),
                _ => Ok(()),
            };
            ticket.complete(cleanup);
            let result = match result {
                Ok(Output::MediaRef {
                    mime_type,
                    reference,
                    detail,
                }) => {
                    return serde_json::to_value(
                        maka_workspace_api::files::MediaRefFrame::MediaRef {
                            mime_type,
                            reference,
                            detail,
                        },
                    )
                    .map_err(|e| HandlerError::from(e.to_string()));
                }
                Ok(Output::Image { bytes, mime_type }) => {
                    for (index, chunk) in
                        bytes.chunks(maka_agent_api::IMAGE_CHUNK_BYTES).enumerate()
                    {
                        let frame = maka_agent_api::contract::ImageFrame::Chunk {
                            mime_type: mime_type.clone(),
                            total_bytes: bytes.len(),
                            offset: index * maka_agent_api::IMAGE_CHUNK_BYTES,
                            data: STANDARD.encode(chunk),
                        };
                        context
                            .emit(serde_json::to_value(frame).map_err(|e| e.to_string())?)
                            .await?;
                    }
                    return serde_json::to_value(maka_agent_api::contract::ImageFrame::Complete {
                        detail: None,
                    })
                    .map_err(|e| HandlerError::from(e.to_string()));
                }
                Ok(Output::Audio { bytes, mime_type }) => {
                    for (index, chunk) in
                        bytes.chunks(maka_agent_api::IMAGE_CHUNK_BYTES).enumerate()
                    {
                        let frame = maka_workspace_api::files::AudioFrame::AudioChunk {
                            mime_type: mime_type.clone(),
                            total_bytes: bytes.len(),
                            offset: index * maka_agent_api::IMAGE_CHUNK_BYTES,
                            data: STANDARD.encode(chunk),
                        };
                        context
                            .emit(serde_json::to_value(frame).map_err(|e| e.to_string())?)
                            .await?;
                    }
                    return serde_json::to_value(
                        maka_workspace_api::files::AudioFrame::AudioComplete {},
                    )
                    .map_err(|e| HandlerError::from(e.to_string()));
                }
                Ok(Output::Json(value)) => FileResult::Completed { value },
                Err(
                    error @ (ToolError::OutcomeUnknown(_)
                    | ToolError::CleanupUnconfirmed(_)
                    | ToolError::Persistence(_)),
                ) => {
                    return Err(HandlerError::Unknown {
                        diagnostic: error.to_string(),
                    });
                }
                Err(ToolError::Failed(message) | ToolError::Io { message, .. }) => {
                    FileResult::Failed { message }
                }
                Err(error) => return Err(HandlerError::from(error.to_string())),
            };
            serde_json::to_value(result)
                .map_err(|_| HandlerError::from("workspace_file_result_unavailable"))
        };
        Box::pin(async move {
            let result: std::result::Result<Value, HandlerError> = result.await;
            result.map(HandlerValue::Json)
        })
    }
}
impl NativeOwner for Files {
    fn execution_basis(&self) -> Option<Value> {
        // Package/configuration identify the implementation; these are its
        // captured targets. Comparison never restores a handle or grants access.
        // Calls still read the live Session boundary from this exact Root.
        let root = self.store.owned_root().ok()?;
        Some(serde_json::json!({
            "root": root.root_id(),
            "privateRoot": self.state_root,
        }))
    }
    fn prepare_retirement(
        &self,
    ) -> Option<Box<dyn maka_host_runtime::application::NativeRetirement>> {
        Some(Box::new(()))
    }
    fn close(&self) -> BoxFuture<'static, Result<(), String>> {
        // No detached workers. Provider retirement waits for admitted call Scopes.
        Box::pin(async { Ok(()) })
    }
}
struct Captured {
    path: PathBuf,
    directory: cap_std::fs::Dir,
    sandbox: Sandbox,
    ceiling: Sandbox,
    /// Workspace metadata and Host-private protections, before the caller's floor.
    protections: Sandbox,
}
fn capture(
    workspace: &Workspace,
    access: WorkspaceAccess,
    state_root: &Path,
    floor: &Sandbox,
) -> Result<Captured, ToolError> {
    let (path, directory, identity) =
        maka_workspace_support::capture_selected(workspace).map_err(failed)?;
    let (sandbox, ceiling) =
        maka_workspace_support::sandbox(workspace, access, state_root).map_err(failed)?;
    let sandbox = sandbox.intersect(floor).map_err(failed)?;
    let protections = ceiling;
    let ceiling = protections.intersect(floor).map_err(failed)?;
    // Policy resolution may inspect workspace metadata; never accept replacement
    // of the original directory during those reads.
    maka_fs_tools::directory::open(&path, &identity).map_err(failed)?;
    Ok(Captured {
        path,
        directory,
        sandbox,
        ceiling,
        protections,
    })
}
pub enum Output {
    Json(Value),
    Image {
        bytes: Vec<u8>,
        mime_type: String,
    },
    Audio {
        bytes: Vec<u8>,
        mime_type: String,
    },
    MediaRef {
        mime_type: String,
        reference: maka_agent_facts::attachment::StorageRef,
        detail: Option<maka_agent_facts::tool_output::ImageDetail>,
    },
}
#[expect(
    clippy::too_many_arguments,
    reason = "The file call uses the exact Root route, workspace, and work custody"
)]
async fn execute(
    archives: &archive::ArchiveStreams,
    root: &RootStore,
    writes: Arc<WriteCoordinator>,
    state_root: PathBuf,
    (root_id, router): (
        &str,
        Option<&dyn maka_host_runtime::application::RootRouter>,
    ),
    name: &str,
    input: Value,
    access: &dyn NativeCallAccess,
    context: &Context,
) -> Result<Output, ToolError> {
    let tool_context = access.call();
    if context.scope().identity.agent() != Some(&tool_context.execution)
        || context.scope().identity.operation_id() != Some(tool_context.operation_id.as_str())
    {
        return Err(failed("Workspace file call differs from its native source"));
    }
    let custody = context
        .work_custody()
        .ok_or_else(|| failed("Workspace file call lacks work custody"))?;
    if tool_context
        .custody
        .as_ref()
        .is_none_or(|original| !Arc::ptr_eq(original, custody))
    {
        return Err(failed(
            "Workspace file call changed its original work custody",
        ));
    }
    root.session_for_work(custody.as_ref(), &tool_context.execution.session_id)
        .map_err(failed)?;
    if context.operation().is_some() {
        access.bind_original(context).await?;
    }
    let (tool, _) = method(name).ok_or_else(|| failed("Workspace file method unavailable"))?;
    if access.resources_only() && tool != maka_fs_tools::READ_NAME {
        return Err(failed(
            "This session can only read Maka resources (maka://, attachment:, archive:, session:), not access workspace files",
        ));
    }
    let cancellation = &context.scope().cancellation;
    cancelled(cancellation)?;
    let configuration = access.current().await?;
    if tool == maka_fs_tools::READ_NAME {
        let read: maka_agent_facts::read::ReadInput =
            serde_json::from_value(input.clone()).map_err(failed)?;
        let mut request = read.resolve().map_err(failed)?;
        if let Some(address) =
            maka_agent_facts::read::parse_imported_tool_result_path(request.path())
                .map_err(failed)?
        {
            let result = async {
                let history = maka_agent_state::session_history::SessionHistory::new(
                    root.data_writer_for_work(custody.as_ref(), &tool_context.execution.session_id)
                        .map_err(failed)?,
                    access.run_owner().clone(),
                    tool_context.execution.session_id.clone(),
                );
                let cut = history.capture().await.map_err(failed)?;
                let tree =
                    maka_agent_state::session_history::source_tree::SourceTree::live(&history, &cut, Some(cancellation))
                        .await
                        .map_err(failed)?;
                let budget: Arc<dyn SourceBudget> = Arc::new(archive::Budget(Arc::new(
                    tokio::sync::Semaphore::new(2 * 1024 * 1024),
                )));
                let selected = tree
                    .imported_tool_result(&address, budget.clone(), cancellation)
                    .await
                    .map_err(failed)?;
                let maka_agent_state::session_history::tool_result_source::ToolResultSource::Returned(returned) =
                    selected.result else {
                    return Err(failed("Imported part lacks its original ToolReturn"));
                };
                let projection = returned.fields(budget.clone()).await.map_err(failed)?
                    .projection(budget.clone()).await.map_err(failed)?
                    .ok_or_else(|| failed("Original archived tool projection is missing"))?
                    .into_json(budget.clone()).await.map_err(failed)?;
                let (name, length) =
                    imported_tool_name(selected.name, budget.clone(), cancellation).await?;
                let name = std::str::from_utf8(&name.as_ref()[..length]).map_err(failed)?;
                if !request.is_continuation() {
                    request
                        .bind_imported_tool_result(&address)
                        .map_err(failed)?;
                }
                let page = maka_agent_facts::read::projection_page(
                    projection,
                    name,
                    &request,
                    read_page_budget(),
                    budget,
                    cancellation,
                )
                .await
                .map_err(failed)?;
                serde_json::to_value(page).map(Output::Json).map_err(failed)
            }
            .await;
            cancelled(cancellation)?;
            return result;
        }
        if let Some(address) =
            maka_agent_facts::read::ResourceAddress::parse(request.path()).map_err(failed)?
        {
            use maka_agent_facts::read::ResourceAddress;
            cancelled(cancellation)?;
            let address = match address {
                ResourceAddress::RootSession(address) if address.root_id() != root_id => {
                    if let Some(file) = access.read_joined_room(&address, context).await? {
                        let stop = cancellation.clone();
                        return tokio::task::spawn_blocking(move || {
                            let kind = maka_agent_facts::artifact::ArtifactKind::from_mime(
                                &file.mime_type,
                            );
                            attachments::decode(
                                kind,
                                Some(&file.mime_type),
                                file.bytes.len() as u64,
                                &mut file.bytes.as_slice(),
                                &request,
                                &stop,
                            )
                        })
                        .await
                        .map_err(failed)?;
                    }
                    return resource::routed_read(router, address.root_id(), read, cancellation)
                        .await;
                }
                ResourceAddress::RootSession(address) => address.into_parts().1,
                local => local,
            };
            match address {
                ResourceAddress::RootSession(_) => {
                    unreachable!("qualified address already resolved")
                }
                ResourceAddress::Task(id) => {
                    let canonical = ResourceAddress::Task(id)
                        .canonical_path()
                        .unwrap_or_else(|_| "maka://runtime/background-tasks/<id>".into());
                    let arg = serde_json::json!({ "ref": canonical });
                    return Err(failed(format!(
                        "Background shell task logs use ProcessRead({arg}), not Read"
                    )));
                }
                ResourceAddress::Attachment(mut id) => {
                    let scope = maka_agent_state::artifacts::SessionScope {
                        owner: access.run_owner().clone(),
                        session: tool_context.execution.session_id.clone(),
                    };
                    let artifacts = maka_agent_state::artifacts::ArtifactStore::new(
                        root.data_writer_for_work(custody.as_ref(), &scope.session)
                            .map_err(failed)?,
                    );
                    if !request.is_continuation() {
                        let record = artifacts
                            .resolve(scope.clone(), id)
                            .await
                            .map_err(failed)?
                            .ok_or_else(|| failed("Attachment was not found in this Session"))?;
                        id = record.id;
                        request
                            .bind_resource(&ResourceAddress::Attachment(id.clone()))
                            .map_err(failed)?;
                    }
                    return attachments::read(&artifacts, scope, id, request, true, cancellation)
                        .await;
                }
                ResourceAddress::SessionAttachment {
                    session_id,
                    attachment_id,
                } => {
                    access.authorize_session_read(&session_id, context).await?;
                    let allow_direct_ref = session_id == tool_context.execution.session_id;
                    let writer = root
                        .data_writer_for_work(custody.as_ref(), &tool_context.execution.session_id)
                        .map_err(failed)?;
                    return resource::read_attachment(
                        writer,
                        access.run_owner().clone(),
                        session_id,
                        attachment_id,
                        request,
                        allow_direct_ref,
                        cancellation,
                    )
                    .await;
                }
                ResourceAddress::ToolResult(id) => {
                    let history = maka_agent_state::session_history::SessionHistory::new(
                        root.data_writer_for_work(
                            custody.as_ref(),
                            &tool_context.execution.session_id,
                        )
                        .map_err(failed)?,
                        access.run_owner().clone(),
                        tool_context.execution.session_id.clone(),
                    );
                    let cut = history.capture().await.map_err(failed)?;
                    let source = history
                        .resolve_tool_result(&cut, &id)
                        .await
                        .map_err(failed)?
                        .ok_or_else(|| failed("Tool result was not found in this Session"))?;
                    if !request.is_continuation() {
                        request
                            .bind_resource(&ResourceAddress::ToolResult(
                                source.item.recorded.id.to_string(),
                            ))
                            .map_err(failed)?;
                    }
                    let page = archive::read(
                        archives,
                        &history,
                        &cut,
                        &source.item,
                        &source.tool_name,
                        &request,
                        cancellation,
                    )
                    .await?;
                    cancelled(cancellation)?;
                    return serde_json::to_value(page).map(Output::Json).map_err(failed);
                }
                ResourceAddress::Session {
                    session_id,
                    through,
                    before,
                } => {
                    let host = (access, context);
                    return read_session_resource_page(
                        session_id,
                        through,
                        before,
                        request,
                        read_page_budget(),
                        &host,
                        cancellation,
                    )
                    .await;
                }
                ResourceAddress::ExternalHistory(task_id) => {
                    if !request.is_continuation() {
                        request
                            .bind_resource(&ResourceAddress::ExternalHistory(task_id.clone()))
                            .map_err(failed)?;
                    }
                    let budget = workspace_file_read_page_budget(&tool_context.call.origin);
                    let page = access
                        .read_external_history(&task_id, &request, budget, context)
                        .await?;
                    cancelled(cancellation)?;
                    return serde_json::to_value(page).map(Output::Json).map_err(failed);
                }
                ResourceAddress::SessionImportedToolResult {
                    session_id,
                    address,
                } => {
                    access.authorize_session_read(&session_id, context).await?;
                    let writer = root
                        .data_writer_for_work(custody.as_ref(), &tool_context.execution.session_id)
                        .map_err(failed)?;
                    let history = maka_agent_state::session_history::SessionHistory::new(
                        writer,
                        access.run_owner().clone(),
                        session_id.clone(),
                    );
                    let cut = history.capture().await.map_err(failed)?;
                    let tree = maka_agent_state::session_history::source_tree::SourceTree::live(
                        &history,
                        &cut,
                        Some(cancellation),
                    )
                    .await
                    .map_err(failed)?;
                    let budget: Arc<dyn SourceBudget> = Arc::new(archive::Budget(Arc::new(
                        tokio::sync::Semaphore::new(2 * 1024 * 1024),
                    )));
                    let selected = tree
                        .imported_tool_result(&address, budget.clone(), cancellation)
                        .await
                        .map_err(failed)?;
                    let maka_agent_state::session_history::tool_result_source::ToolResultSource::Returned(returned) =
                        selected.result
                    else {
                        return Err(failed("Imported part lacks its original ToolReturn"));
                    };
                    let projection = returned
                        .fields(budget.clone())
                        .await
                        .map_err(failed)?
                        .projection(budget.clone())
                        .await
                        .map_err(failed)?
                        .ok_or_else(|| failed("Original archived tool projection is missing"))?
                        .into_json(budget.clone())
                        .await
                        .map_err(failed)?;
                    let (name, length) =
                        imported_tool_name(selected.name, budget.clone(), cancellation).await?;
                    let name = std::str::from_utf8(&name.as_ref()[..length]).map_err(failed)?;
                    if !request.is_continuation() {
                        request
                            .bind_resource(&ResourceAddress::SessionImportedToolResult {
                                session_id,
                                address,
                            })
                            .map_err(failed)?;
                    }
                    let page = maka_agent_facts::read::projection_page(
                        projection,
                        name,
                        &request,
                        read_page_budget(),
                        budget,
                        cancellation,
                    )
                    .await
                    .map_err(failed)?;
                    cancelled(cancellation)?;
                    return serde_json::to_value(page).map(Output::Json).map_err(failed);
                }
                ResourceAddress::SessionToolResult {
                    session_id,
                    event_id,
                } => {
                    access.authorize_session_read(&session_id, context).await?;
                    let writer = root
                        .data_writer_for_work(custody.as_ref(), &tool_context.execution.session_id)
                        .map_err(failed)?;
                    return resource::read_tool_result(
                        archives,
                        writer,
                        access.run_owner().clone(),
                        session_id,
                        event_id,
                        request,
                        cancellation,
                    )
                    .await;
                }
            }
        }
    }

    if access.resources_only() {
        return Err(failed(
            "This session can only read Maka resources (maka://, attachment:, archive:, session:), not local workspace files",
        ));
    }
    let workspace = configuration.workspace.clone();
    let workspace_access = configuration.permissions.access;
    let floor = context.scope().sandbox_floor().clone();
    let held = access.permission_ceiling().clone();
    let captured_root = state_root.clone();
    let mut captured = tokio::task::spawn_blocking(move || {
        let mut captured = capture(&workspace, workspace_access, &captured_root, &floor)?;
        // The floor bounds grants; without one the call holds no more than its Run.
        captured.sandbox = captured.sandbox.intersect(&held).map_err(failed)?;
        Ok::<_, ToolError>(captured)
    })
    .await
    .map_err(failed)??;
    if matches!(
        tool,
        maka_fs_tools::WRITE_NAME | maka_fs_tools::EDIT_NAME | maka_fs_tools::PATCH_NAME
    ) {
        captured = permissions::authorize(
            access,
            captured,
            &configuration,
            &state_root,
            tool,
            &input,
            context.scope(),
        )
        .await?;
    }
    let policy = match &captured.sandbox {
        Sandbox::Managed { filesystem, .. } => {
            Some(Arc::new(filesystem.compile().map_err(failed)?))
        }
        Sandbox::Disabled => None,
        _ => return Err(failed("Workspace filesystem policy unavailable")),
    };
    let current = access.current().await?;
    if current.permission_basis() != configuration.permission_basis()
        || current.workspace != configuration.workspace
    {
        return Err(failed(
            "Workspace permissions changed before file admission",
        ));
    }
    cancelled(cancellation)?;
    if matches!(
        tool,
        maka_fs_tools::WRITE_NAME | maka_fs_tools::EDIT_NAME | maka_fs_tools::PATCH_NAME
    ) {
        let executor = if let Some(policy) = policy {
            MutationExecutor::from_directory(
                captured.path,
                captured.directory,
                writes,
                Some(policy),
            )?
        } else {
            MutationExecutor::new(captured.path, WriteScope::Unrestricted, writes)?
        };
        executor
            .invoke(tool.into(), input, cancellation.clone())
            .await
            .map(Output::Json)
    } else {
        let executor = if let Some(policy) = policy {
            ReadExecutor::from_directory(captured.path, captured.directory, Some(policy))?
        } else {
            ReadExecutor::new(captured.path, ReadScope::Unrestricted)?
        };
        let input: maka_agent_facts::read::ReadInput =
            serde_json::from_value(input).map_err(failed)?;
        match executor
            .read_with_media(
                input.resolve().map_err(failed)?,
                workspace_file_read_page_budget(&tool_context.call.origin),
                |meta, reader| {
                    let prepared =
                        maka_event_log::content::prepare_stream_raw(None, meta.bytes, reader)
                            .map_err(failed)?;
                    Ok((meta, prepared))
                },
                cancellation.clone(),
            )
            .await?
        {
            maka_fs_tools::MediaReadOutput::Text(page) => {
                serde_json::to_value(page).map(Output::Json).map_err(failed)
            }
            maka_fs_tools::MediaReadOutput::Image { bytes, mime_type } => {
                Ok(Output::Image { bytes, mime_type })
            }
            maka_fs_tools::MediaReadOutput::Media((meta, prepared)) => {
                let session_id = tool_context.execution.session_id.clone();
                let operation = format!("read-media-{}", tool_context.operation_id);
                let id = maka_agent_facts::artifact::upload_artifact_id(&session_id, &operation);
                let created_at = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let artifact = maka_agent_facts::artifact::Artifact {
                    id: id.clone(),
                    session_id: session_id.clone(),
                    turn_id: tool_context.execution.turn_id.clone(),
                    created_at,
                    name: maka_agent_facts::artifact::normalize_name(&meta.name),
                    kind: maka_agent_facts::artifact::ArtifactKind::from_mime(&meta.mime_type),
                    size_bytes: prepared.logical_bytes(),
                    mime_type: Some(meta.mime_type.clone()),
                    source: maka_agent_facts::artifact::ArtifactSource::SessionEffect,
                    summary: None,
                };
                artifact.validate().map_err(failed)?;
                let provenance = maka_agent_state::ContentBlob::json(&serde_json::json!({
                    "kind": "workspace_read_media",
                    "execution": tool_context.execution,
                    "call": tool_context.call,
                    "operationId": tool_context.operation_id,
                    "name": meta.name,
                    "mimeType": meta.mime_type,
                }))
                .map_err(failed)?;
                let scope = maka_agent_state::artifacts::SessionScope {
                    owner: access.run_owner().clone(),
                    session: session_id.clone(),
                };
                let artifacts = maka_agent_state::artifacts::ArtifactStore::new(
                    root.data_writer_for_work(custody.as_ref(), &session_id)
                        .map_err(failed)?,
                );
                let write = maka_agent_state::artifacts::SessionArtifactWrite::from_prepared_stream(
                    scope, operation, artifact, prepared, provenance,
                );
                let published = artifacts.register(write).await.map_err(failed)?;
                Ok(Output::MediaRef {
                    mime_type: meta.mime_type,
                    reference: maka_agent_facts::attachment::StorageRef::SessionFile {
                        session_id,
                        relative_path: published.artifact.id,
                    },
                    detail: None,
                })
            }
        }
    }
}

fn cancelled(cancellation: &CancellationToken) -> Result<(), ToolError> {
    if cancellation.is_cancelled() {
        Err(failed("Workspace file operation cancelled"))
    } else {
        Ok(())
    }
}
async fn imported_tool_name(
    source: TextSource,
    budget: Arc<dyn SourceBudget>,
    stop: &CancellationToken,
) -> Result<(ChargedBuffer, usize), ToolError> {
    let capacity = usize::try_from(
        source
            .bytes()
            .len()
            .ok_or_else(|| failed("Imported tool name lacks its original bounded span"))?,
    )
    .map_err(failed)?;
    let mut name = budget.allocate(capacity).await.map_err(failed)?;
    let mut buffer = budget.allocate(32 * 1024).await.map_err(failed)?;
    let mut cursor = pull::text::cursor(source, budget);
    let mut length = 0usize;
    loop {
        cancelled(stop)?;
        let read = cursor.read_chunk(buffer).await.map_err(failed)?;
        let end = length
            .checked_add(read.bytes_read)
            .ok_or_else(|| failed("Imported tool name length overflow"))?;
        name.as_mut()
            .get_mut(length..end)
            .ok_or_else(|| failed("Imported tool name exceeds its original bounded span"))?
            .copy_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
        length = end;
        buffer = read.buffer;
        if read.eof {
            break;
        }
    }
    if length == 0 {
        return Err(failed("Imported tool name is empty"));
    }
    Ok((name, length))
}

fn failed(message: impl std::fmt::Display) -> ToolError {
    ToolError::Failed(message.to_string())
}

// Reserve the public service envelope so model pruning preserves the file continuation.
fn read_page_budget() -> usize {
    page_budget_for(maka_agent_facts::read::MAX_PAGE_CHARS)
}

fn workspace_file_read_page_budget(origin: &maka_agent_facts::tool_call::ToolOrigin) -> usize {
    let target = match origin {
        maka_agent_facts::tool_call::ToolOrigin::CodeCell { .. } => {
            maka_agent_facts::read::CELL_READ_PAGE_CHARS
        }
        _ => maka_agent_facts::read::MAX_PAGE_CHARS,
    };
    page_budget_for(target)
}

trait SessionResourceAccess: Sync {
    fn render<'a>(
        &'a self,
        session_id: &'a str,
        through: Option<u64>,
        before: Option<&'a str>,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<maka_agent_authority::computer::RenderedSessionResource, ToolError>,
    >;
    fn claim<'a>(
        &'a self,
        session_id: &'a str,
        run: maka_agent_facts::durable::RunId,
    ) -> futures_util::future::BoxFuture<'a, Result<(), ToolError>>;
}

impl SessionResourceAccess for (&dyn NativeCallAccess, &Context) {
    fn render<'a>(
        &'a self,
        session_id: &'a str,
        through: Option<u64>,
        before: Option<&'a str>,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<maka_agent_authority::computer::RenderedSessionResource, ToolError>,
    > {
        self.0
            .render_session_resource(session_id, through, before, self.1)
    }
    fn claim<'a>(
        &'a self,
        session_id: &'a str,
        run: maka_agent_facts::durable::RunId,
    ) -> futures_util::future::BoxFuture<'a, Result<(), ToolError>> {
        self.0
            .claim_session_read_completion(session_id, run, self.1)
    }
}

async fn read_session_resource_page(
    session_id: String,
    through: Option<u64>,
    before: Option<String>,
    mut request: maka_agent_facts::read::ReadRequest,
    budget: usize,
    access: &dyn SessionResourceAccess,
    cancellation: &CancellationToken,
) -> Result<Output, ToolError> {
    let rendered = access
        .render(&session_id, through, before.as_deref())
        .await?;
    let is_continuation = request.is_continuation();
    if !is_continuation {
        if through.is_some() || before.is_some() {
            request.mark_partial_slice();
        }
        request
            .bind_resource(&maka_agent_facts::read::ResourceAddress::Session {
                session_id: session_id.clone(),
                through: rendered.through,
                before: before.clone(),
            })
            .map_err(failed)?;
    }
    let page = request
        .page_with_budget(&rendered.markdown, budget)
        .map_err(failed)?;
    cancelled(cancellation)?;
    if before.is_none()
        && (through.is_none() || is_continuation)
        && page.reached_source_end(&request)
        && let Some(run) = rendered.terminal_run
    {
        access.claim(&session_id, run).await?;
    }
    serde_json::to_value(page).map(Output::Json).map_err(failed)
}

fn page_budget_for(target: usize) -> usize {
    let envelope = serde_json::to_string(&FileResult::Completed { value: Value::Null })
        .expect("file result envelope")
        .len()
        - "null".len();
    target - envelope
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::future::BoxFuture;
    use maka_agent_authority::computer::RenderedSessionResource;
    use maka_agent_facts::{
        durable::RunId,
        read::{ReadInput, ReadPage, ResourceAddress},
    };
    use std::num::NonZeroUsize;
    use std::sync::Mutex;

    struct StubSessionAccess {
        markdown: String,
        through: u64,
        terminal_run: RunId,
        claimed: Mutex<Vec<(String, RunId)>>,
    }

    impl SessionResourceAccess for StubSessionAccess {
        fn render<'a>(
            &'a self,
            _: &'a str,
            through: Option<u64>,
            before: Option<&'a str>,
        ) -> BoxFuture<'a, Result<RenderedSessionResource, ToolError>> {
            let markdown = self.markdown.clone();
            let pinned = through.unwrap_or(self.through);
            let terminal_run =
                (before.is_none() && pinned >= self.through).then_some(self.terminal_run);
            Box::pin(async move {
                Ok(RenderedSessionResource {
                    markdown,
                    through: Some(pinned),
                    terminal_run,
                })
            })
        }
        fn claim<'a>(
            &'a self,
            session_id: &'a str,
            run: RunId,
        ) -> BoxFuture<'a, Result<(), ToolError>> {
            self.claimed.lock().unwrap().push((session_id.into(), run));
            Box::pin(async { Ok(()) })
        }
    }

    fn make_stub(markdown: &str, run: RunId) -> StubSessionAccess {
        StubSessionAccess {
            markdown: markdown.into(),
            through: 50,
            terminal_run: run,
            claimed: Mutex::new(Vec::new()),
        }
    }

    async fn run_read(access: &StubSessionAccess, input: ReadInput, budget: usize) -> ReadPage {
        let request = input.resolve().unwrap();
        let Some(ResourceAddress::Session {
            session_id,
            through,
            before,
        }) = ResourceAddress::parse(request.path()).unwrap()
        else {
            panic!("expected session resource");
        };
        let cancel = CancellationToken::new();
        let Output::Json(value) = read_session_resource_page(
            session_id, through, before, request, budget, access, &cancel,
        )
        .await
        .unwrap() else {
            panic!("expected json page");
        };
        serde_json::from_value(value).unwrap()
    }

    #[tokio::test]
    async fn session_resource_read_claims_only_on_complete_tail_reads() {
        let run = RunId::new();
        let markdown = "# Conversation: Worker (maka://session/w1)\nWorkspace: /tmp\n\n### User\ncheck PR\n\n### Assistant\nfinal answer line 1\nfinal answer line 2\n";
        let access = make_stub(markdown, run);

        // limit: 1 finishes its slice (next == None) without reaching EOF -> must not claim.
        let p = run_read(
            &access,
            ReadInput {
                path: "maka://session/w1".into(),
                offset: None,
                limit: NonZeroUsize::new(1),
            },
            read_page_budget(),
        )
        .await;
        assert!(p.next.is_none());
        assert!(access.claimed.lock().unwrap().is_empty());

        // offset past EOF returns empty page (next == None) -> must not claim.
        let p = run_read(
            &access,
            ReadInput {
                path: "maka://session/w1".into(),
                offset: Some(999_999),
                limit: None,
            },
            read_page_budget(),
        )
        .await;
        assert!(p.next.is_none());
        assert_eq!(p.returned_lines, 0);
        assert!(access.claimed.lock().unwrap().is_empty());

        // Non-zero explicit offset skips earlier lines -> must not claim.
        let p = run_read(
            &access,
            ReadInput {
                path: "maka://session/w1".into(),
                offset: Some(2),
                limit: None,
            },
            read_page_budget(),
        )
        .await;
        assert!(p.next.is_none());
        assert!(access.claimed.lock().unwrap().is_empty());

        // Non-zero explicit offset across multiple continuation pages -> must not claim.
        let p1 = run_read(
            &access,
            ReadInput {
                path: "maka://session/w1".into(),
                offset: Some(2),
                limit: None,
            },
            80,
        )
        .await;
        let mut cursor = p1
            .next
            .expect("offset multi-page read should paginate under small budget");
        let mut offset_pages = 1usize;
        loop {
            let page = run_read(&access, cursor, 80).await;
            offset_pages += 1;
            if let Some(more) = page.next {
                cursor = more;
            } else {
                break;
            }
        }
        assert!(offset_pages >= 2);
        assert!(access.claimed.lock().unwrap().is_empty());

        // Explicit historical through parameter (single-page and multi-page) -> must not claim.
        let p = run_read(
            &access,
            ReadInput {
                path: "maka://session/w1?through=10".into(),
                offset: None,
                limit: None,
            },
            read_page_budget(),
        )
        .await;
        assert!(p.next.is_none());
        assert!(access.claimed.lock().unwrap().is_empty());

        let p1 = run_read(
            &access,
            ReadInput {
                path: "maka://session/w1?through=50".into(),
                offset: None,
                limit: None,
            },
            80,
        )
        .await;
        let mut cursor = p1
            .next
            .expect("explicit through read should paginate under small budget");
        loop {
            let page = run_read(&access, cursor, 80).await;
            if let Some(more) = page.next {
                cursor = more;
            } else {
                break;
            }
        }
        assert!(access.claimed.lock().unwrap().is_empty());

        // Multi-page read from head: page 1 (next.is_some) must not claim; final continuation page claims.
        let p1 = run_read(
            &access,
            ReadInput {
                path: "maka://session/w1".into(),
                offset: None,
                limit: None,
            },
            80,
        )
        .await;
        let next = p1
            .next
            .expect("first page should truncate under small budget");
        assert!(access.claimed.lock().unwrap().is_empty());

        let mut cursor = next;
        loop {
            let page = run_read(&access, cursor, 80).await;
            if let Some(more) = page.next {
                assert!(access.claimed.lock().unwrap().is_empty());
                cursor = more;
            } else {
                break;
            }
        }
        assert_eq!(*access.claimed.lock().unwrap(), vec![("w1".into(), run)]);

        // Single-page complete tail read claims immediately.
        access.claimed.lock().unwrap().clear();
        let full = run_read(
            &access,
            ReadInput {
                path: "maka://session/w1".into(),
                offset: None,
                limit: None,
            },
            read_page_budget(),
        )
        .await;
        assert!(full.next.is_none());
        assert_eq!(*access.claimed.lock().unwrap(), vec![("w1".into(), run)]);
    }
}
