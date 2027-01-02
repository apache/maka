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
use crate::model::AcceptedModel;
// FrozenInput JSON fixtures deserialize through driver_model::FrozenInput.
use maka_agent_engine::preparation::{PreparationIo, PromptBuilder, snapshot_prompt};
use maka_agent_facts::{
    accounting::{ModelEvidence, Outcome},
    artifact::ToolReturn,
    composition::{CompositionSurface, RequestComposition, SourceKind, SourceRevision},
    context::{
        ContextBucket, ContextCounts, ModelOperation, ModelPurpose, ModelRequestContext,
        PreparedContextBreakdown,
    },
    durable::{
        AcceptedResult, BackendSpec, Budget, Fact, ModelAttemptId, RunId, RunOrigin, RunOwner,
        RunSpec, SCHEMA_VERSION, StepId, Terminal, ToolKey, Trigger, UnixMillis,
    },
    execution::{CollaborationMode, ModelBinding, ThinkingLevel},
    history_snapshot::{
        Entry, ImportedArtifactScope, ImportedMessage, ImportedTurnOrdinal, OriginalRecordsPage,
        OriginalSource, RequestSource, SnapshotId,
    },
    input::{DeliveredMessage, MessageInput, RunInput},
    language::Language,
    message::{MessageDisposition, Placement, RootSourceMessage},
    model::{
        ModelPart, ModelToolCall, ModelUsage, TextKind, ToolInput,
        prompt::{AssistantPart, ContentPart, FileData, Message, ToolOutput},
    },
    tool_call::ToolSettlement,
    tool_output::{
        AcceptedToolResult, DurableToolProjection, ReturnedToolResult, StoredToolResult,
    },
    tools::{ToolDefinition, ToolSemantics},
};
use maka_agent_ports::session::history::HistoryRowAddress;
use maka_agent_state::{
    Admission, Change, ContentBlob, DriverClaim, DriverDomain, Head, Store,
    session_history::{
        SessionHistory,
        snapshot::CaptureRequest,
        source_tree::{SourceItem, SourceTree},
    },
};
use maka_event_log::{
    ROOT_MIGRATIONS, RootStore,
    root::{RootNamespaces, RootOwner},
    root_store::SessionStore,
};
use maka_model::{ModelPreparationResources, prompt::WireFormat};
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

struct TestHarness {
    _dir: tempfile::TempDir,
    root: Arc<RootStore>,
    store: Store,
    owner: RunOwner,
    dummy: ContentBlob,
    resources: ModelPreparationResources,
    tool_discovery: bool,
    ts: i64,
}

impl TestHarness {
    async fn open() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let ns = RootNamespaces {
            ownership: dir.path().join("owners"),
            control: dir.path().join("control"),
        };
        let owner_root = Arc::new(RootOwner::create(&dir.path().join("root"), &ns).unwrap());
        let mut catalog = ROOT_MIGRATIONS.to_vec();
        catalog.extend_from_slice(maka_agent_state::MIGRATIONS);
        let root = Arc::new(RootStore::open(owner_root, &catalog).await.unwrap());
        let data = root.data_writer().unwrap();
        let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
        let owner = RunOwner {
            deployment: uuid::Uuid::new_v4(),
            namespace: maka_plugin_core::composition::InstanceId(vec![uuid::Uuid::new_v4()]),
        };
        let dummy = ContentBlob::json(&json!({})).unwrap();
        let resources = ModelPreparationResources::new(
            maka_capabilities::model_preparation::PreparationPolicy::default(),
        )
        .expect("preparation resources");
        Self {
            _dir: dir,
            root,
            store,
            owner,
            dummy,
            resources,
            tool_discovery: false,
            ts: 100,
        }
    }

    fn history(&self, session: &str) -> SessionHistory {
        self.store
            .session_history(self.owner.clone(), session.to_owned())
    }

    async fn session_store(&self, session: &str) -> SessionStore {
        self.root
            .create_session(session, "test-fp", &json!({}), 100)
            .await
            .unwrap()
    }

    async fn live_position(
        &self,
        session: &str,
        cut: &HistoryCut,
        sequence: u64,
    ) -> HistoryRowAddress {
        let item = self
            .history(session)
            .item(cut, sequence)
            .await
            .unwrap()
            .expect("item at sequence");
        HistoryRowAddress::Live {
            sequence,
            fact: item.recorded.id,
            item_index: 0,
        }
    }

    async fn admit_message(&mut self, session: &str, text: &str) -> (RunId, Head) {
        self.admit_message_with_options(
            session,
            text,
            None,
            maka_agent_facts::memory::MemoryAdmission::default(),
        )
        .await
    }

    async fn admit_message_with_options(
        &mut self,
        session: &str,
        text: &str,
        custom_source_messages: Option<Vec<RootSourceMessage>>,
        memory_admission: maka_agent_facts::memory::MemoryAdmission,
    ) -> (RunId, Head) {
        self.admit_message_with_tool_selection(
            session,
            text,
            custom_source_messages,
            memory_admission,
            None,
            None,
        )
        .await
    }

    async fn admit_message_with_tool_selection(
        &mut self,
        session: &str,
        text: &str,
        custom_source_messages: Option<Vec<RootSourceMessage>>,
        memory_admission: maka_agent_facts::memory::MemoryAdmission,
        tool_selection_blob: Option<ContentBlob>,
        delta: Option<ContentBlob>,
    ) -> (RunId, Head) {
        let content: MessageInput = text.into();
        let tool_selection = tool_selection_blob.unwrap_or_else(|| {
            ContentBlob::json(&crate::tools::SelectionSnapshot {
                definitions: Vec::new(),
                direct_only: Default::default(),
                services: Vec::new(),
                internal_bindings: Default::default(),
            })
            .unwrap()
        });
        let msg_id = format!("msg-{}", self.ts);
        let source_messages = custom_source_messages.unwrap_or_else(|| {
            vec![RootSourceMessage {
                message: DeliveredMessage {
                    message_id: msg_id.clone(),
                    content: content.clone(),
                    submitted_content_digest: ContentBlob::json(&content)
                        .unwrap()
                        .reference()
                        .digest
                        .clone(),
                    origin: None,
                },
                unprepared_content: content.clone(),
                submitted_placement: Placement::CurrentTurn,
                disposition: MessageDisposition::TurnStarted,
                submitted_intent: None,
                from_channel: false,
            }]
        });
        let input = ContentBlob::json(&RunInput::Message {
            content,
            request_fingerprint: None,
            source_messages,
        })
        .unwrap();
        let dummy_ref = self.dummy.reference().clone();
        let spec = RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session.to_owned(),
            owner: self.owner.clone(),
            turn_id: format!("turn-{}", self.ts),
            origin: RunOrigin::Local,
            trigger: Trigger::Message { message_id: msg_id },
            workspace: "/tmp/workspace".into(),
            permission_basis: maka_sandbox::workspace::PermissionBasis {
                boundary_revision: 1,
                binding: maka_sandbox::workspace::BindingStamp {
                    id: uuid::Uuid::new_v4(),
                    permission_epoch: 1,
                },
            },
            permission_ceiling: maka_sandbox::Permissions {
                sandbox: maka_sandbox::Sandbox::Disabled,
                approval: maka_sandbox::Approval::Never,
            },
            host_capabilities: Default::default(),
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: BackendSpec::Model {
                binding: ModelBinding {
                    host_root_id: None,
                    connection_id: "conn-1".into(),
                    connection_slug: "openai-main".into(),
                    model: "gpt-5.4".into(),
                },
                descriptor: dummy_ref.clone(),
            },
            collaboration: CollaborationMode::Agent,
            language: Language::EN,
            tool_discovery: self.tool_discovery,
            allowed_tools: None,
            mcp_revision: None,
            compaction_prompt: None,
            memory_projection: None,
            work_facts_delta: delta.as_ref().map(|blob| blob.reference().clone()),
            memory_admission,
            automatic_memory_epoch: None,
            system_prompt: dummy_ref,
            tool_selection: tool_selection.reference().clone(),
            input: input.reference().clone(),
            budget: Budget {
                tokens: None,
                retries: 0,
                deadline: None,
            },
            budget_basis: None,
        };
        let run = RunId::new();
        self.ts += 10;
        let mut blobs = vec![self.dummy.clone(), input, tool_selection];
        blobs.extend(delta);
        let head = self
            .store
            .admit(Admission::with_identity(
                run,
                spec,
                UnixMillis(self.ts),
                blobs,
            ))
            .await
            .unwrap()
            .head;
        (run, head)
    }

    async fn append(
        &mut self,
        claim: &DriverClaim,
        head: Head,
        facts: Vec<Fact>,
        blobs: Vec<ContentBlob>,
    ) -> Head {
        self.ts += 10;
        let ts = self.ts;
        let changes = facts
            .into_iter()
            .map(|fact| Change::new(fact, UnixMillis(ts)))
            .collect();
        self.store
            .append(claim, head, changes, blobs)
            .await
            .unwrap()
            .head
    }

    async fn query_context(
        &self,
        session: &str,
        through: u64,
        position: HistoryRowAddress,
        attempt_id: ModelAttemptId,
        section: ui::HistoryRequestContextSection,
        cursor: Option<String>,
    ) -> Result<ui::HistoryRequestContext, String> {
        self.query_context_with_baka(
            session, through, position, attempt_id, section, cursor, false,
        )
        .await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Test helper mirrors query parameters plus baka session flag"
    )]
    async fn query_context_with_baka(
        &self,
        session: &str,
        through: u64,
        position: HistoryRowAddress,
        attempt_id: ModelAttemptId,
        section: ui::HistoryRequestContextSection,
        cursor: Option<String>,
        is_baka_memory_session: bool,
    ) -> Result<ui::HistoryRequestContext, String> {
        let history = self.history(session);
        let cut = history
            .capture_at(through)
            .await
            .map_err(|error| error.to_string())?;
        let tree = SourceTree::live(&history, &cut, None)
            .await
            .map_err(|error| error.to_string())?;
        let item = tree
            .item(&position)
            .await
            .map_err(|error| error.to_string())?;
        let SourceItem::Canonical(item) = item else {
            return Err("agent_history_source_missing".into());
        };
        let data = tree
            .source_for_path(position.path(), source::snapshot_id(&position))
            .await
            .map_err(|error| error.to_string())?;
        let snapshot_path = position.path().to_vec();
        let input = ui::HistoryRequestContextRead {
            session_id: session.to_owned(),
            through,
            position,
            attempt_id,
            section,
            cursor,
        };
        read_from_source(
            &self.store,
            &data,
            &cut,
            item.recorded.run,
            &snapshot_path,
            is_baka_memory_session,
            input,
            &self.resources,
            &CancellationToken::new(),
        )
        .await
    }
}

fn sample_accepted_model() -> AcceptedModel {
    // Include secret-like values in body_overlay and base_url to verify redaction.
    serde_json::from_value(json!({
        "binding": {
            "host_root_id": null,
            "connection_id": "conn-secret-id",
            "connection_slug": "openai-main",
            "model": "gpt-5.4"
        },
        "input_limit": 200000,
        "service_tier": "priority",
        "thinking_level": "high",
        "tool_mode": "code_mode",
        "code_language": "javascript",
        "editing_tools": null,
        "public_model": null,
        "provider": {
            "packageId": "maka.providers",
            "entryId": "openai",
            "scope": "profile",
            "name": "openai"
        },
        "route": {
            "adapter": "openai-responses",
            "protocol": "openai_responses",
            "base_url": "https://secret.internal.example/v1/responses"
        },
        "model_override": null,
        "body_overlay": {
            "authorization": "Bearer SECRET_API_KEY_DO_NOT_LEAK",
            "x-api-key": "SECRET_HEADER_TOKEN_999"
        }
    }))
    .expect("valid AcceptedModel JSON")
}

fn sample_source_revision(kind: SourceKind, name: &str) -> SourceRevision {
    SourceRevision {
        kind,
        name: name.into(),
        package_id: "maka.agent".into(),
        entry_id: "agent".into(),
        activation: "1".into(),
        revision: "rev-1".into(),
    }
}

async fn build_frozen_prompt_blobs(
    session_store: &SessionStore,
    resources: &ModelPreparationResources,
    messages: Vec<Message>,
) -> (
    ContentRef,
    Vec<ContentRef>,
    Vec<ContentRef>,
    preparation::FrozenPromptLayout,
    Vec<ContentBlob>,
    maka_agent_engine::prepared_prompt::PreparedPrompt,
    impl std::future::Future<Output = Result<(), maka_agent_engine::RunError>> + use<>,
    Box<dyn std::any::Any + Send>,
) {
    build_frozen_prompt_blobs_with_pinned(session_store, resources, None, messages).await
}

async fn build_frozen_prompt_blobs_with_pinned(
    session_store: &SessionStore,
    resources: &ModelPreparationResources,
    pinned_memory: Option<String>,
    messages: Vec<Message>,
) -> (
    ContentRef,
    Vec<ContentRef>,
    Vec<ContentRef>,
    preparation::FrozenPromptLayout,
    Vec<ContentBlob>,
    maka_agent_engine::prepared_prompt::PreparedPrompt,
    impl std::future::Future<Output = Result<(), maka_agent_engine::RunError>> + use<>,
    Box<dyn std::any::Any + Send>,
) {
    let cancel = CancellationToken::new();
    let (work_lease, effects) = session_store
        .work_scope(None)
        .await
        .unwrap()
        .accept(CancellationToken::new());
    let io = PreparationIo::new(&work_lease.store()).unwrap();
    let mut builder = PromptBuilder::new(io.clone(), resources.clone(), &cancel)
        .await
        .unwrap();
    for (idx, msg) in messages.into_iter().enumerate() {
        builder.append(msg).await.unwrap();
        if idx == 0
            && let Some(pinned) = pinned_memory.clone()
        {
            builder.append_pinned_memory(pinned).await.unwrap();
        }
    }
    let prompt = builder.finish().await.unwrap();
    let frozen = snapshot_prompt(io, resources.clone(), &prompt.model(), &cancel)
        .await
        .unwrap();
    let (reference, chunks, media, layout, cleanup) = frozen.into_parts();
    let chunk_refs: Vec<ContentRef> = chunks.iter().map(|blob| blob.reference().clone()).collect();
    let media_refs: Vec<ContentRef> = media.iter().map(|blob| blob.reference().clone()).collect();
    let mut blobs = Vec::new();
    blobs.extend(chunks);
    blobs.extend(media);
    (
        reference,
        chunk_refs,
        media_refs,
        layout,
        blobs,
        prompt,
        cleanup,
        Box::new((work_lease, effects)),
    )
}

#[tokio::test]
async fn exact_path_paginates_chunks_returns_descriptors_and_redacts_secrets() {
    let mut h = TestHarness::open().await;
    let session = "ctx-exact-session";
    let (run, head) = h.admit_message(session, "inspect exact prompt").await;
    let claim = h.store.claim(run).await.unwrap();
    let cut_before = h.history(session).capture().await.unwrap();

    // Construct a prompt spanning multiple 32 KiB chunks with >24 messages,
    // external media, opaque reasoning signature, and codex compaction item.
    let system_base =
        "You are Maka.\n\n<available_skills>\n- deep-code-review\n</available_skills>";
    let dynamic_ctx = format!("Context data:\n{}", json!({"cwd": "/tmp/workspace"}));
    let full_system = format!("{system_base}\n\n{dynamic_ctx}");
    let fake_png_bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]
        .into_iter()
        .chain(std::iter::repeat_n(0x42u8, 2048))
        .collect::<Vec<_>>();
    let fake_png_b64 =
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &fake_png_bytes);
    let mut prompt_messages = vec![
        Message::System {
            content: full_system.clone(),
            provider_options: None,
        },
        Message::User {
            content: vec![
                ContentPart::text("Here is a screenshot"),
                ContentPart::File {
                    data: FileData::Data(fake_png_b64.clone()),
                    media_type: "image/png".into(),
                    provider_options: Some(json!({"openai": {"imageDetail": "high"}})),
                },
            ],
            provider_options: None,
        },
        Message::Assistant {
            content: vec![
                AssistantPart::Reasoning {
                    text: "Visible chain of thought".into(),
                    provider_options: Some(json!({
                        "anthropic": { "signature": "SECRET_THINKING_SIGNATURE_XYZ" }
                    })),
                },
                AssistantPart::CodexCompaction {
                    item: json!({
                        "type": "compaction",
                        "encrypted_content": "SECRET_CODEX_CIPHERTEXT_999"
                    }),
                },
                AssistantPart::ToolCall {
                    tool_call_id: "call-1".into(),
                    tool_name: "Read".into(),
                    input: ToolInput::Json(json!({"path": "README.md"})),
                    provider_executed: Some(false),
                    provider_options: None,
                },
            ],
            provider_options: None,
        },
        Message::tool("call-1", "Read", ToolOutput::Text("README contents".into())),
    ];
    // Pad to 30 total messages and > 64 KiB so the frozen prompt spans >= 3 chunks.
    let pad_text = "x".repeat(3200);
    for idx in 0..26 {
        prompt_messages.push(Message::user(format!("turn-pad-{idx:02}: {pad_text}")));
    }
    assert_eq!(prompt_messages.len(), 30);

    let session_store = h.session_store(session).await;
    let (
        prompt_ref,
        chunk_refs,
        media_refs,
        layout,
        prompt_blobs,
        prompt_handle,
        prompt_cleanup,
        _work_lease,
    ) = build_frozen_prompt_blobs(&session_store, &h.resources, prompt_messages).await;
    assert!(
        chunk_refs.len() >= 3,
        "expected multi-chunk frozen prompt, got {} chunks",
        chunk_refs.len()
    );

    let surface_blob = ContentBlob::json(&CompositionSurface {
        system_prompt: Some(system_base.to_owned()),
        tools: vec![
            Arc::new(ToolDefinition {
                name: "Read".into(),
                description: "Read a file".into(),
                input_schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
                output_schema: None,
                freeform: None,
                provider: None,
            }),
            Arc::new(ToolDefinition {
                name: "Shell".into(),
                description: "Run shell command".into(),
                input_schema: json!({"type": "object", "properties": {"command": {"type": "string"}}}),
                output_schema: None,
                freeform: None,
                provider: None,
            }),
        ],
        sources: vec![sample_source_revision(SourceKind::PromptSection, "assistant")],
    })
    .unwrap();
    let tool_contracts_blob = ContentBlob::json(&BTreeMap::from([(
        "Read".to_owned(),
        "sha256:read-contract".to_owned(),
    )]))
    .unwrap();
    let breakdown = PreparedContextBreakdown {
        system: ContextBucket {
            content_bytes: full_system.len() as u64,
            estimated_tokens: 120,
        },
        user: ContextBucket {
            content_bytes: 5000,
            estimated_tokens: 1800,
        },
        assistant: ContextBucket {
            content_bytes: 400,
            estimated_tokens: 150,
        },
        tool: ContextBucket {
            content_bytes: 200,
            estimated_tokens: 70,
        },
        tool_schemas: ContextBucket {
            content_bytes: 300,
            estimated_tokens: 100,
        },
        counts: ContextCounts {
            messages: 30,
            media: 1,
            tool_calls: 1,
            tool_results: 1,
            tools: 2,
        },
    };
    let provenance_blob = ContentBlob::json(&json!({
        "routeIdentity": "openai-responses:gpt-5.4",
        "requestCompression": "zstd",
        "modelInputPolicy": {
            "modalities": { "image": true, "pdf": false, "audio": false, "video": false }
        },
        "breakdown": breakdown,
        "estimatedInputTokens": 2240,
        "modelContext": ModelRequestContext {
            operation: ModelOperation::Inference,
            provider_id: "openai".into(),
            codex: None,
            context_window: Some(200_000),
            model_context_window: Some(256_000),
            declared_window: Some(170_000),
        },
        "previousCheckpointId": "ckpt-prev-1",
    }))
    .unwrap();
    let source_capture_blob = ContentBlob::json(&RequestSource {
        cut: cut_before.clone(),
        current: cut_before.clone(),
        current_revision: 1,
    })
    .unwrap();
    let frozen_input_blob = ContentBlob::json(&json!({
        "continuing": null,
        "accepted": sample_accepted_model(),
        "adapter": sample_source_revision(SourceKind::ModelAdapter, "openai-responses"),
        "itemAcceptance": true,
        "routeIdentity": "openai-responses:gpt-5.4",
        "operation": ModelOperation::Inference,
        "language": Language::EN,
        "prompt": prompt_ref,
        "promptChunks": chunk_refs.clone(),
        "promptMedia": media_refs.clone(),
        "layout": layout.clone(),
        "coveredPrefix": null,
        "normalization": null,
        "wire": {
            "format": WireFormat::Responses,
            "codec": "responses-v1",
            "identity": "wire-id",
        },
        "notifications": [],
        "recoveredCells": [],
        "toolChoice": ToolChoiceMode::Auto,
    }))
    .unwrap();
    let step = StepId::new();
    let attempt = ModelAttemptId::new();
    let mut ephemeral_refs = chunk_refs.clone();
    ephemeral_refs.extend(media_refs.clone());
    let spec_blob = ContentBlob::json(&RequestSpec {
        schema_version: SCHEMA_VERSION,
        step,
        composition: RequestComposition {
            surface: surface_blob.reference().clone(),
            dynamic_context: vec![dynamic_ctx.clone()],
            tool_catalog_digest: surface_blob.reference().digest.clone(),
            provider_options: Some(json!({"secretOption": "SHOULD_NOT_APPEAR"})),
            max_output_tokens: Some(8192),
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: source_capture_blob.reference().clone(),
        source_digest: cut_before.digest.clone(),
        effective_source_digest: cut_before.digest.clone(),
        provenance: provenance_blob.reference().clone(),
        tool_contracts: Some(tool_contracts_blob.reference().clone()),
        projection: None,
        adjudications: Vec::new(),
        steering: Vec::new(),
        request: frozen_input_blob.reference().clone(),
        protocol: "maka.native-model-input".into(),
        protocol_version: 2,
        recovery_contract: h.dummy.reference().clone(),
        request_contents: ephemeral_refs,
        accounting: ModelEvidence {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "conn-secret-id".into(),
                connection_slug: "openai-main".into(),
                model: "gpt-5.4".into(),
            },
            model_id: "gpt-5.4".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    })
    .unwrap();
    let mut blobs = vec![
        surface_blob,
        tool_contracts_blob,
        provenance_blob,
        source_capture_blob,
        frozen_input_blob,
        spec_blob.clone(),
    ];
    blobs.extend(prompt_blobs);
    let _head = h
        .append(
            &claim,
            head,
            vec![
                Fact::StepPrepared {
                    step,
                    request: spec_blob.reference().clone(),
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared { step, attempt },
                Fact::ModelAttemptAdmitted {
                    attempt,
                    upstream: json!({}),
                },
                Fact::ModelClosed {
                    attempt,
                    outcome: Outcome::Success,
                    usage: ModelUsage {
                        input_tokens: Some(2200),
                        output_tokens: Some(120),
                        cache_read_tokens: None,
                        cache_write_tokens: None,
                        reasoning_tokens: Some(40),
                    },
                    protocol: json!({}),
                    diagnostic: None,
                },
            ],
            blobs,
        )
        .await;

    prompt_handle.close().await.unwrap();
    prompt_cleanup.await.unwrap();
    let cut = h.history(session).capture().await.unwrap();
    let position = h
        .live_position(session, &cut, cut_before.through_sequence)
        .await;

    // Directly verify partial chunk reading from SQLite via inspect_frozen_messages:
    // reading 2 messages must load strictly fewer chunks than total chunk count.
    let load_counter = Arc::new(AtomicUsize::new(0));
    let cancel = CancellationToken::new();
    let hist_for_loader = h.history(session);
    let cut_for_loader = cut.clone();
    let chunk_refs_for_loader = chunk_refs.clone();
    let counter_for_loader = load_counter.clone();
    let loader = move |idx: usize| -> preparation::prompt_inspect::ChunkFuture<'_> {
        counter_for_loader.fetch_add(1, Ordering::SeqCst);
        let reference = chunk_refs_for_loader[idx].clone();
        let hist = hist_for_loader.clone();
        let cut = cut_for_loader.clone();
        Box::pin(async move {
            let expected = reference.bytes as usize;
            hist.with_content(&cut, run, &reference, move |reader| {
                let mut bytes = Vec::with_capacity(expected);
                reader.read_to_end(&mut bytes)?;
                Ok(bytes)
            })
            .await
            .map_err(|error| std::io::Error::other(error.to_string()))
        })
    };
    let small_page = inspect_frozen_messages(
        &layout,
        FrozenInspectOptions {
            chunk_count: chunk_refs.len(),
            chunk_size: DEFAULT_CHUNK_BYTES,
            start: 0,
            limit: 2,
            target_origin: None,
        },
        &cancel,
        &loader,
    )
    .await
    .unwrap();
    assert_eq!(small_page.messages.len(), 2);
    assert!(
        load_counter.load(Ordering::SeqCst) < chunk_refs.len(),
        "expected partial chunk read (< {}), loaded {}",
        chunk_refs.len(),
        load_counter.load(Ordering::SeqCst)
    );

    // 1. Overview section
    let overview = h
        .query_context(
            session,
            cut.through_sequence,
            position.clone(),
            attempt,
            ui::HistoryRequestContextSection::Overview,
            None,
        )
        .await
        .unwrap();
    let overview_json = serde_json::to_string(&overview).unwrap();
    assert!(!overview_json.contains("SECRET_API_KEY_DO_NOT_LEAK"));
    assert!(!overview_json.contains("SECRET_HEADER_TOKEN_999"));
    assert!(!overview_json.contains("secret.internal.example"));
    assert!(!overview_json.contains("SHOULD_NOT_APPEAR"));
    assert!(!overview_json.contains("conn-secret-id"));

    let ui::HistoryRequestContext::Overview {
        fidelity,
        parameters,
        message_count,
        tool_count,
        system_estimated_tokens,
        system_prompt,
        compaction,
        context_window,
        input_limit,
        declared_window,
        ..
    } = overview
    else {
        panic!("expected Overview variant");
    };
    assert_eq!(fidelity, ui::HistoryRequestContextFidelity::Exact);
    assert_eq!(parameters.model_id, "gpt-5.4");
    assert_eq!(parameters.provider_id.as_deref(), Some("openai"));
    assert_eq!(parameters.thinking_level, Some(ThinkingLevel::High));
    assert_eq!(parameters.tool_mode.as_deref(), Some("code_mode"));
    assert_eq!(parameters.tool_choice.as_deref(), Some("auto"));
    assert_eq!(parameters.max_output_tokens, Some(8192));
    assert_eq!(parameters.wire_format.as_deref(), Some("responses"));
    assert_eq!(parameters.request_compression.as_deref(), Some("zstd"));
    assert_eq!(message_count, 30);
    assert_eq!(tool_count, 2);
    assert_eq!(system_estimated_tokens, 120);
    assert_eq!(context_window, Some(256_000));
    assert_eq!(input_limit, Some(200_000));
    assert_eq!(declared_window, Some(170_000));
    assert_eq!(
        compaction
            .as_ref()
            .and_then(|c| c.previous_checkpoint_id.as_deref()),
        Some("ckpt-prev-1")
    );
    let sys = system_prompt.expect("system prompt present");
    assert_eq!(sys.rendered, full_system);
    assert!(
        sys.blocks
            .iter()
            .any(|b| b.kind == ui::HistoryRequestSystemBlockKind::BaseInstructions)
    );
    assert!(
        sys.blocks
            .iter()
            .any(|b| b.kind == ui::HistoryRequestSystemBlockKind::Skills)
    );
    assert!(
        sys.blocks
            .iter()
            .any(|b| b.kind == ui::HistoryRequestSystemBlockKind::DynamicContext)
    );

    // 2. Tools section
    let tools_page = h
        .query_context(
            session,
            cut.through_sequence,
            position.clone(),
            attempt,
            ui::HistoryRequestContextSection::Tools,
            None,
        )
        .await
        .unwrap();
    let ui::HistoryRequestContext::Tools {
        fidelity,
        total_count,
        tools,
        next_cursor,
        ..
    } = tools_page
    else {
        panic!("expected Tools variant");
    };
    assert_eq!(fidelity, ui::HistoryRequestContextFidelity::Exact);
    assert_eq!(total_count, 2);
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0].name, "Read");
    assert_eq!(
        tools[0].contract_digest.as_deref(),
        Some("sha256:read-contract")
    );
    assert!(next_cursor.is_none());

    // 3. Messages section (paginated across 2 pages: 24 + 6)
    let page1 = h
        .query_context(
            session,
            cut.through_sequence,
            position.clone(),
            attempt,
            ui::HistoryRequestContextSection::Messages,
            None,
        )
        .await
        .unwrap();
    let page1_json = serde_json::to_string(&page1).unwrap();
    assert!(!page1_json.contains("SECRET_THINKING_SIGNATURE_XYZ"));
    assert!(!page1_json.contains("SECRET_CODEX_CIPHERTEXT_999"));
    assert!(!page1_json.contains(&fake_png_b64[..64]));

    let ui::HistoryRequestContext::Messages {
        fidelity,
        total_count,
        messages,
        next_cursor,
    } = page1
    else {
        panic!("expected Messages variant");
    };
    assert_eq!(fidelity, ui::HistoryRequestContextFidelity::Exact);
    assert_eq!(total_count, 30);
    assert_eq!(messages.len(), 24);
    assert_eq!(next_cursor.as_deref(), Some("24"));

    // Verify media descriptor on message 1
    assert_eq!(messages[1].role, ui::HistoryRequestContextRole::User);
    let media_part = messages[1]
        .parts
        .iter()
        .find_map(|part| match part {
            ui::HistoryRequestContextPart::Media { media } => Some(media),
            _ => None,
        })
        .expect("media descriptor present");
    assert_eq!(media_part.media_type, "image/png");
    assert_eq!(media_part.bytes, Some(fake_png_bytes.len() as u64));
    assert_eq!(media_part.detail.as_deref(), Some("high"));
    assert_eq!(media_part.handling, "external_media");
    assert!(matches!(
        media_part.media_ref,
        Some(ui::HistoryRequestMediaRef::Content { .. })
    ));

    // Verify sanitized opaque reasoning + compaction on message 2
    assert_eq!(messages[2].role, ui::HistoryRequestContextRole::Assistant);
    let reasoning_part = messages[2]
        .parts
        .iter()
        .find_map(|part| match part {
            ui::HistoryRequestContextPart::Reasoning { text, opaque, .. } => Some((text, opaque)),
            _ => None,
        })
        .expect("reasoning part present");
    assert_eq!(
        reasoning_part.0.as_deref(),
        Some("Visible chain of thought")
    );
    let opaque_reasoning = reasoning_part.1.as_ref().expect("opaque metadata present");
    assert_eq!(opaque_reasoning.opaque_type, "anthropic_thinking_signature");
    assert!(opaque_reasoning.digest.starts_with("sha256:"));
    assert!(opaque_reasoning.bytes > 0);

    let compaction_part = messages[2]
        .parts
        .iter()
        .find_map(|part| match part {
            ui::HistoryRequestContextPart::OpaqueCompaction { metadata } => Some(metadata),
            _ => None,
        })
        .expect("opaque compaction present");
    assert_eq!(compaction_part.opaque_type, "codex_compaction");
    assert!(compaction_part.digest.starts_with("sha256:"));

    // Fetch page 2
    let page2 = h
        .query_context(
            session,
            cut.through_sequence,
            position,
            attempt,
            ui::HistoryRequestContextSection::Messages,
            next_cursor,
        )
        .await
        .unwrap();
    let ui::HistoryRequestContext::Messages {
        messages: p2_msgs,
        next_cursor: p2_next,
        ..
    } = page2
    else {
        panic!("expected Messages page 2");
    };
    assert_eq!(p2_msgs.len(), 6);
    assert_eq!(p2_msgs[0].index, 24);
    assert_eq!(p2_msgs[5].index, 29);
    assert!(p2_next.is_none());
}

#[tokio::test]
async fn reconstructed_path_recovers_after_ephemeral_prompt_reclamation() {
    let mut h = TestHarness::open().await;
    let session = "ctx-reconstructed-session";

    // Run 1: user message + assistant text/reasoning/tool call + durable tool result + terminated
    let (run1, head1) = h.admit_message(session, "first turn question").await;
    let claim1 = h.store.claim(run1).await.unwrap();
    let step1 = StepId::new();
    let attempt1 = ModelAttemptId::new();
    let cut1_init = h.history(session).capture().await.unwrap();

    let r1_surface = ContentBlob::json(&CompositionSurface {
        system_prompt: Some("Base prompt".into()),
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let r1_prov = ContentBlob::json(&json!({
        "breakdown": PreparedContextBreakdown::default(),
        "estimatedInputTokens": 50,
        "modelContext": ModelRequestContext {
            operation: ModelOperation::Inference,
            provider_id: "openai".into(),
            codex: None,
            context_window: Some(128_000),
            model_context_window: Some(128_000),
            declared_window: None,
        },
        "previousCheckpointId": null
    }))
    .unwrap();
    let r1_source = ContentBlob::json(&RequestSource {
        cut: cut1_init.clone(),
        current: cut1_init.clone(),
        current_revision: 1,
    })
    .unwrap();
    let r1_spec = ContentBlob::json(&RequestSpec {
        schema_version: SCHEMA_VERSION,
        step: step1,
        composition: RequestComposition {
            surface: r1_surface.reference().clone(),
            dynamic_context: Vec::new(),
            tool_catalog_digest: r1_surface.reference().digest.clone(),
            provider_options: None,
            max_output_tokens: Some(4096),
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: r1_source.reference().clone(),
        source_digest: cut1_init.digest.clone(),
        effective_source_digest: cut1_init.digest.clone(),
        provenance: r1_prov.reference().clone(),
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering: Vec::new(),
        request: h.dummy.reference().clone(),
        protocol: "maka.native-model-input".into(),
        protocol_version: 2,
        recovery_contract: h.dummy.reference().clone(),
        request_contents: Vec::new(),
        accounting: ModelEvidence {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "c1".into(),
                connection_slug: "openai-main".into(),
                model: "gpt-5.4".into(),
            },
            model_id: "gpt-5.4".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    })
    .unwrap();
    let returned_tool_blob = ContentBlob::json(&ToolReturn {
        schema_version: SCHEMA_VERSION,
        artifacts: Vec::new(),
        body: StoredToolResult::Inline(Box::new(ReturnedToolResult {
            output: maka_agent_facts::tool_output::ToolOutput::Text(
                "tool-result-payload-from-run1".into(),
            ),
            projection: DurableToolProjection::Text {
                text: "tool-result-payload-from-run1".into(),
            },
            is_error: false,
            loaded_tools: BTreeSet::new(),
            display_budget_chars: None,
        })),
    })
    .unwrap();
    let accepted_tool_blob = ContentBlob::json(&AcceptedToolResult::Local {
        result: returned_tool_blob.reference().clone(),
    })
    .unwrap();
    let call_key = ToolKey {
        attempt: attempt1,
        call: "call-run1".into(),
    };
    let _head1 = h
        .append(
            &claim1,
            head1,
            vec![
                Fact::StepPrepared {
                    step: step1,
                    request: r1_spec.reference().clone(),
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared {
                    step: step1,
                    attempt: attempt1,
                },
                Fact::ModelAttemptAdmitted {
                    attempt: attempt1,
                    upstream: json!({}),
                },
                Fact::ModelObserved {
                    attempt: attempt1,
                    index: 0,
                    continuation: None,
                    part: ModelPart::Text {
                        text_kind: TextKind::Thinking,
                        text: "run1 visible thought".into(),
                        provider_options: Some(
                            json!({
                                "anthropic": { "signature": "SECRET_RUN1_SIG" }
                            })
                            .into(),
                        ),
                    },
                },
                Fact::ModelObserved {
                    attempt: attempt1,
                    index: 1,
                    continuation: None,
                    part: ModelPart::ToolCall {
                        call: ModelToolCall {
                            id: "call-run1".into(),
                            name: "Read".into(),
                            input: ToolInput::Json(json!({"path": "Cargo.toml"})),
                            provider_executed: false,
                            provider_options: None,
                        },
                    },
                },
                Fact::ModelClosed {
                    attempt: attempt1,
                    outcome: Outcome::Success,
                    usage: ModelUsage::default(),
                    protocol: json!({}),
                    diagnostic: None,
                },
                Fact::ModelCleanupObserved {
                    attempt: attempt1,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
                Fact::ToolDecided {
                    tool: call_key.clone(),
                    decision: ToolDecision::Approved {
                        input: h.dummy.reference().clone(),
                        resources: Vec::new(),
                        approval: None,
                        display: ToolDisplay {
                            title: Some("Read".into()),
                            presentation: None,
                        },
                        semantics: ToolSemantics::Parallel,
                    },
                },
                Fact::ToolAdmitted {
                    tool: call_key.clone(),
                },
                Fact::LocalToolReturned {
                    tool: call_key.clone(),
                    result: returned_tool_blob.reference().clone(),
                    is_error: false,
                    settlement: ToolSettlement::Returned,
                    cell_observation: None,
                },
                Fact::ToolResultAccepted {
                    tool: call_key,
                    outcome: AcceptedResult::Succeeded,
                    result: accepted_tool_blob.reference().clone(),
                },
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
            ],
            vec![
                r1_surface,
                r1_prov,
                r1_source,
                r1_spec,
                returned_tool_blob,
                accepted_tool_blob,
            ],
        )
        .await;

    // Run 2: user message + step A (with frozen prompt) + later fact AFTER step A's current_revision + step B + RunTerminated.
    // RunTerminated reclaims step A's ephemeral prompt chunks while keeping step A's FrozenInput manifest!
    let cut_before_run2 = h.history(session).capture().await.unwrap();
    let (run2, head2) = h.admit_message(session, "second turn question").await;
    let claim2 = h.store.claim(run2).await.unwrap();
    let cut_run2_start = h.history(session).capture().await.unwrap();
    let run2_start_rev = h
        .history(session)
        .view_at(&cut_run2_start, run2)
        .await
        .unwrap()
        .revision;

    let system_text = "System instructions for run2";
    let dynamic_ctx = format!("Context data:\n{}", json!({"cwd": "/tmp/workspace"}));
    let session_store = h.session_store(session).await;
    let (
        prompt_ref,
        chunk_refs,
        media_refs,
        layout,
        prompt_blobs,
        prompt_handle,
        prompt_cleanup,
        _work_lease,
    ) = build_frozen_prompt_blobs(
        &session_store,
        &h.resources,
        vec![
            Message::System {
                content: format!("{system_text}\n\n{dynamic_ctx}"),
                provider_options: None,
            },
            Message::user("exact-only-sentinel-before-gc"),
        ],
    )
    .await;

    let step2a = StepId::new();
    let attempt2a = ModelAttemptId::new();
    let step2b = StepId::new();
    let attempt2b = ModelAttemptId::new();

    let r2_surface = ContentBlob::json(&CompositionSurface {
        system_prompt: Some(system_text.into()),
        tools: vec![Arc::new(ToolDefinition {
            name: "Read".into(),
            description: "Read file".into(),
            input_schema: json!({"type": "object"}),
            output_schema: None,
            freeform: None,
            provider: None,
        })],
        sources: vec![sample_source_revision(SourceKind::PromptSection, "base")],
    })
    .unwrap();
    let r2_prov = ContentBlob::json(&json!({
        "modelInputPolicy": {
            "modalities": { "image": false, "pdf": false, "audio": false, "video": false }
        },
        "breakdown": PreparedContextBreakdown {
            system: ContextBucket { content_bytes: 60, estimated_tokens: 20 },
            user: ContextBucket { content_bytes: 100, estimated_tokens: 34 },
            assistant: ContextBucket { content_bytes: 80, estimated_tokens: 27 },
            tool: ContextBucket { content_bytes: 40, estimated_tokens: 14 },
            tool_schemas: ContextBucket { content_bytes: 50, estimated_tokens: 17 },
            counts: ContextCounts { messages: 5, media: 0, tool_calls: 1, tool_results: 1, tools: 1 },
        },
        "estimatedInputTokens": 112,
        "modelContext": ModelRequestContext {
            operation: ModelOperation::Inference,
            provider_id: "openai".into(),
            codex: None,
            context_window: Some(200_000),
            model_context_window: Some(256_000),
            declared_window: Some(170_000),
        },
        "previousCheckpointId": null
    }))
    .unwrap();
    let r2_source = ContentBlob::json(&RequestSource {
        cut: cut_before_run2.clone(),
        current: cut_run2_start.clone(),
        current_revision: run2_start_rev,
    })
    .unwrap();
    let r2_frozen = ContentBlob::json(&json!({
        "continuing": null,
        "accepted": sample_accepted_model(),
        "adapter": sample_source_revision(SourceKind::ModelAdapter, "openai-responses"),
        "itemAcceptance": true,
        "routeIdentity": "openai-responses:gpt-5.4",
        "operation": ModelOperation::Inference,
        "language": Language::EN,
        "prompt": prompt_ref,
        "promptChunks": chunk_refs.clone(),
        "promptMedia": media_refs,
        "layout": layout,
        "coveredPrefix": null,
        "normalization": null,
        "wire": {
            "format": WireFormat::Responses,
            "codec": "responses-v1",
            "identity": "wire-id",
        },
        "notifications": [],
        "recoveredCells": [],
        "toolChoice": ToolChoiceMode::Auto,
    }))
    .unwrap();
    let r2a_spec = ContentBlob::json(&RequestSpec {
        schema_version: SCHEMA_VERSION,
        step: step2a,
        composition: RequestComposition {
            surface: r2_surface.reference().clone(),
            dynamic_context: vec![dynamic_ctx.clone()],
            tool_catalog_digest: r2_surface.reference().digest.clone(),
            provider_options: None,
            max_output_tokens: Some(4096),
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: r2_source.reference().clone(),
        source_digest: cut_before_run2.digest.clone(),
        effective_source_digest: cut_run2_start.digest.clone(),
        provenance: r2_prov.reference().clone(),
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering: Vec::new(),
        request: r2_frozen.reference().clone(),
        protocol: "maka.native-model-input".into(),
        protocol_version: 2,
        recovery_contract: h.dummy.reference().clone(),
        request_contents: chunk_refs.clone(),
        accounting: ModelEvidence {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "c1".into(),
                connection_slug: "openai-main".into(),
                model: "gpt-5.4".into(),
            },
            model_id: "gpt-5.4".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    })
    .unwrap();
    let r2b_spec = ContentBlob::json(&RequestSpec {
        schema_version: SCHEMA_VERSION,
        step: step2b,
        composition: RequestComposition {
            surface: r2_surface.reference().clone(),
            dynamic_context: vec![dynamic_ctx],
            tool_catalog_digest: r2_surface.reference().digest.clone(),
            provider_options: None,
            max_output_tokens: Some(4096),
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: r2_source.reference().clone(),
        source_digest: cut_before_run2.digest.clone(),
        effective_source_digest: cut_run2_start.digest.clone(),
        provenance: r2_prov.reference().clone(),
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering: Vec::new(),
        request: h.dummy.reference().clone(),
        protocol: "maka.native-model-input".into(),
        protocol_version: 2,
        recovery_contract: h.dummy.reference().clone(),
        request_contents: Vec::new(),
        accounting: ModelEvidence {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "c1".into(),
                connection_slug: "openai-main".into(),
                model: "gpt-5.4".into(),
            },
            model_id: "gpt-5.4".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    })
    .unwrap();

    let mut blobs = vec![
        r2_surface,
        r2_prov,
        r2_source,
        r2_frozen.clone(),
        r2a_spec.clone(),
        r2b_spec.clone(),
    ];
    blobs.extend(prompt_blobs);
    let head2 = h
        .append(
            &claim2,
            head2,
            vec![
                Fact::StepPrepared {
                    step: step2a,
                    request: r2a_spec.reference().clone(),
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared {
                    step: step2a,
                    attempt: attempt2a,
                },
                Fact::ModelAttemptAdmitted {
                    attempt: attempt2a,
                    upstream: json!({}),
                },
                Fact::ModelObserved {
                    attempt: attempt2a,
                    index: 0,
                    continuation: None,
                    part: ModelPart::Text {
                        text_kind: TextKind::Text,
                        text: "FUTURE_OUTPUT_AFTER_STEP2A_CUT".into(),
                        provider_options: None,
                    },
                },
                Fact::ModelClosed {
                    attempt: attempt2a,
                    outcome: Outcome::Success,
                    usage: ModelUsage::default(),
                    protocol: json!({}),
                    diagnostic: None,
                },
                Fact::ModelCleanupObserved {
                    attempt: attempt2a,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
            ],
            blobs,
        )
        .await;

    prompt_handle.close().await.unwrap();
    prompt_cleanup.await.unwrap();
    let cut_live_before_gc = h.history(session).capture().await.unwrap();
    let pos_run2 = h
        .live_position(
            session,
            &cut_live_before_gc,
            cut_run2_start.through_sequence,
        )
        .await;

    // Before termination/GC, step2a chunks are present => Exact!
    let before_gc = h
        .query_context(
            session,
            cut_live_before_gc.through_sequence,
            pos_run2.clone(),
            attempt2a,
            ui::HistoryRequestContextSection::Messages,
            None,
        )
        .await
        .unwrap();
    let ui::HistoryRequestContext::Messages {
        fidelity: before_fidelity,
        messages: before_msgs,
        ..
    } = before_gc
    else {
        panic!("expected Messages before GC");
    };
    assert_eq!(before_fidelity, ui::HistoryRequestContextFidelity::Exact);
    assert!(
        serde_json::to_string(&before_msgs)
            .unwrap()
            .contains("exact-only-sentinel-before-gc")
    );

    // Append step2b + RunTerminated so ephemeral_prompts::reclaim_on_termination reclaims step2a's chunks!
    let _head2 = h
        .append(
            &claim2,
            head2,
            vec![
                Fact::StepPrepared {
                    step: step2b,
                    request: r2b_spec.reference().clone(),
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared {
                    step: step2b,
                    attempt: attempt2b,
                },
                Fact::ModelAttemptAdmitted {
                    attempt: attempt2b,
                    upstream: json!({}),
                },
                Fact::ModelClosed {
                    attempt: attempt2b,
                    outcome: Outcome::Success,
                    usage: ModelUsage::default(),
                    protocol: json!({}),
                    diagnostic: None,
                },
                Fact::ModelCleanupObserved {
                    attempt: attempt2b,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
            ],
            Vec::new(),
        )
        .await;

    let cut_after_gc = h.history(session).capture().await.unwrap();

    // Confirm FrozenInput manifest is STILL durable in SQLite, while chunks were GC'd.
    let manifest_still_present = h
        .history(session)
        .with_content(&cut_after_gc, run2, r2_frozen.reference(), |r| {
            let mut buf = Vec::new();
            r.read_to_end(&mut buf)?;
            Ok(buf.len())
        })
        .await
        .is_ok();
    assert!(
        manifest_still_present,
        "FrozenInput manifest must remain durable after GC"
    );

    // Overview after GC must report Reconstructed while preserving exact system/tools/params/breakdown!
    let overview_after = h
        .query_context(
            session,
            cut_after_gc.through_sequence,
            pos_run2.clone(),
            attempt2a,
            ui::HistoryRequestContextSection::Overview,
            None,
        )
        .await
        .unwrap();
    let ui::HistoryRequestContext::Overview {
        fidelity,
        parameters,
        tool_count,
        system_prompt,
        breakdown,
        ..
    } = overview_after
    else {
        panic!("expected Overview after GC");
    };
    assert_eq!(fidelity, ui::HistoryRequestContextFidelity::Reconstructed);
    assert_eq!(parameters.model_id, "gpt-5.4");
    assert_eq!(parameters.thinking_level, Some(ThinkingLevel::High));
    assert_eq!(tool_count, 1);
    assert_eq!(breakdown.system.estimated_tokens, 20);
    assert!(system_prompt.unwrap().rendered.contains(system_text));

    // Tools after GC remain 100% exact
    let tools_after = h
        .query_context(
            session,
            cut_after_gc.through_sequence,
            pos_run2.clone(),
            attempt2a,
            ui::HistoryRequestContextSection::Tools,
            None,
        )
        .await
        .unwrap();
    let ui::HistoryRequestContext::Tools {
        fidelity, tools, ..
    } = tools_after
    else {
        panic!("expected Tools after GC");
    };
    assert_eq!(fidelity, ui::HistoryRequestContextFidelity::Reconstructed);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "Read");

    // Messages after GC reconstruct from canonical facts at RequestSource's cut/current/current_revision
    let messages_after = h
        .query_context(
            session,
            cut_after_gc.through_sequence,
            pos_run2,
            attempt2a,
            ui::HistoryRequestContextSection::Messages,
            None,
        )
        .await
        .unwrap();
    let messages_json = serde_json::to_string(&messages_after).unwrap();
    assert!(!messages_json.contains("SECRET_RUN1_SIG"));
    assert!(
        !messages_json.contains("FUTURE_OUTPUT_AFTER_STEP2A_CUT"),
        "reconstructed messages must stop at RequestSource.current_revision"
    );

    let ui::HistoryRequestContext::Messages {
        fidelity, messages, ..
    } = messages_after
    else {
        panic!("expected Messages after GC");
    };
    assert_eq!(fidelity, ui::HistoryRequestContextFidelity::Reconstructed);
    // Expected order: System, Run1 User, Run1 Assistant (reasoning+tool_call), Run1 ToolResult, Run2 User
    assert_eq!(messages.len(), 5);
    assert_eq!(messages[0].role, ui::HistoryRequestContextRole::System);
    assert_eq!(messages[1].role, ui::HistoryRequestContextRole::User);
    assert!(
        serde_json::to_string(&messages[1])
            .unwrap()
            .contains("first turn question")
    );
    assert_eq!(messages[2].role, ui::HistoryRequestContextRole::Assistant);
    assert!(
        serde_json::to_string(&messages[2])
            .unwrap()
            .contains("run1 visible thought")
    );
    assert!(
        serde_json::to_string(&messages[2])
            .unwrap()
            .contains("Cargo.toml")
    );
    assert_eq!(messages[3].role, ui::HistoryRequestContextRole::Tool);
    assert!(
        serde_json::to_string(&messages[3])
            .unwrap()
            .contains("tool-result-payload-from-run1")
    );
    assert_eq!(messages[4].role, ui::HistoryRequestContextRole::User);
    assert!(
        serde_json::to_string(&messages[4])
            .unwrap()
            .contains("second turn question")
    );
}

#[tokio::test]
async fn enforces_through_fence_cross_session_boundary_and_snapshot_access() {
    let mut h = TestHarness::open().await;
    let session_a = "ctx-session-a";
    let session_b = "ctx-session-b";

    let (run_a, head_a) = h.admit_message(session_a, "session A prompt").await;
    let claim_a = h.store.claim(run_a).await.unwrap();
    let cut_a_start = h.history(session_a).capture().await.unwrap();

    let (run_b, head_b) = h.admit_message(session_b, "session B secret").await;
    let claim_b = h.store.claim(run_b).await.unwrap();
    let cut_b_start = h.history(session_b).capture().await.unwrap();

    let dummy_ref = h.dummy.reference().clone();
    let make_minimal_step = |step: StepId, cut: &HistoryCut| {
        let surface = ContentBlob::json(&CompositionSurface {
            system_prompt: Some("Scoped system".into()),
            tools: Vec::new(),
            sources: Vec::new(),
        })
        .unwrap();
        let prov = ContentBlob::json(&json!({
            "breakdown": PreparedContextBreakdown::default(),
            "estimatedInputTokens": 42,
            "modelContext": ModelRequestContext {
                operation: ModelOperation::Inference,
                provider_id: "openai".into(),
                codex: None,
                context_window: Some(128_000),
                model_context_window: Some(128_000),
                declared_window: None,
            },
            "previousCheckpointId": null
        }))
        .unwrap();
        let src = ContentBlob::json(&RequestSource {
            cut: cut.clone(),
            current: cut.clone(),
            current_revision: 1,
        })
        .unwrap();
        let spec = ContentBlob::json(&RequestSpec {
            schema_version: SCHEMA_VERSION,
            step,
            composition: RequestComposition {
                surface: surface.reference().clone(),
                dynamic_context: Vec::new(),
                tool_catalog_digest: surface.reference().digest.clone(),
                provider_options: None,
                max_output_tokens: Some(1024),
            },
            summary_repair_of: None,
            compaction_recovery: None,
            required_tool_choice: false,
            required_tool_fallback_of: None,
            source_capture: src.reference().clone(),
            source_digest: cut.digest.clone(),
            effective_source_digest: cut.digest.clone(),
            provenance: prov.reference().clone(),
            tool_contracts: None,
            projection: None,
            adjudications: Vec::new(),
            steering: Vec::new(),
            request: dummy_ref.clone(),
            protocol: "maka.native-model-input".into(),
            protocol_version: 2,
            recovery_contract: dummy_ref.clone(),
            request_contents: Vec::new(),
            accounting: ModelEvidence {
                binding: ModelBinding {
                    host_root_id: None,
                    connection_id: "c1".into(),
                    connection_slug: "openai-main".into(),
                    model: "gpt-5.4".into(),
                },
                model_id: "gpt-5.4".into(),
                purpose: ModelPurpose::Main,
                quote: None,
            },
        })
        .unwrap();
        (spec.reference().clone(), vec![surface, prov, src, spec])
    };

    let step_a1 = StepId::new();
    let attempt_a1 = ModelAttemptId::new();
    let (spec_a1_ref, blobs_a1) = make_minimal_step(step_a1, &cut_a_start);
    let head_a = h
        .append(
            &claim_a,
            head_a,
            vec![
                Fact::StepPrepared {
                    step: step_a1,
                    request: spec_a1_ref,
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared {
                    step: step_a1,
                    attempt: attempt_a1,
                },
                Fact::ModelAttemptAdmitted {
                    attempt: attempt_a1,
                    upstream: json!({}),
                },
                Fact::ModelClosed {
                    attempt: attempt_a1,
                    outcome: Outcome::Success,
                    usage: ModelUsage::default(),
                    protocol: json!({}),
                    diagnostic: None,
                },
                Fact::ModelCleanupObserved {
                    attempt: attempt_a1,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
            ],
            blobs_a1,
        )
        .await;
    let cut_after_a1 = h.history(session_a).capture().await.unwrap();

    let step_a2 = StepId::new();
    let attempt_a2 = ModelAttemptId::new();
    let (spec_a2_ref, blobs_a2) = make_minimal_step(step_a2, &cut_after_a1);
    let _head_a = h
        .append(
            &claim_a,
            head_a,
            vec![
                Fact::StepPrepared {
                    step: step_a2,
                    request: spec_a2_ref,
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared {
                    step: step_a2,
                    attempt: attempt_a2,
                },
                Fact::ModelAttemptAdmitted {
                    attempt: attempt_a2,
                    upstream: json!({}),
                },
                Fact::ModelClosed {
                    attempt: attempt_a2,
                    outcome: Outcome::Success,
                    usage: ModelUsage::default(),
                    protocol: json!({}),
                    diagnostic: None,
                },
            ],
            blobs_a2,
        )
        .await;
    let cut_after_a2 = h.history(session_a).capture().await.unwrap();

    // Session B attempt
    let step_b1 = StepId::new();
    let attempt_b1 = ModelAttemptId::new();
    let (spec_b1_ref, blobs_b1) = make_minimal_step(step_b1, &cut_b_start);
    let _head_b = h
        .append(
            &claim_b,
            head_b,
            vec![
                Fact::StepPrepared {
                    step: step_b1,
                    request: spec_b1_ref,
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared {
                    step: step_b1,
                    attempt: attempt_b1,
                },
            ],
            blobs_b1,
        )
        .await;

    let pos_a = h
        .live_position(session_a, &cut_after_a2, cut_a_start.through_sequence)
        .await;

    // 1. through fence: attempt_a1 visible at cut_after_a1, attempt_a2 MUST be denied at cut_after_a1!
    assert!(
        h.query_context(
            session_a,
            cut_after_a1.through_sequence,
            pos_a.clone(),
            attempt_a1,
            ui::HistoryRequestContextSection::Overview,
            None,
        )
        .await
        .is_ok()
    );
    let future_err = h
        .query_context(
            session_a,
            cut_after_a1.through_sequence,
            pos_a.clone(),
            attempt_a2,
            ui::HistoryRequestContextSection::Overview,
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(future_err, "agent_history_source_missing");

    // 2. Cross-session attemptId lookup via session A MUST fail!
    let cross_err = h
        .query_context(
            session_a,
            cut_after_a2.through_sequence,
            pos_a.clone(),
            attempt_b1,
            ui::HistoryRequestContextSection::Overview,
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(cross_err, "agent_history_source_missing");

    // 3. Invalid cursor rejected cleanly
    let bad_cursor_err = h
        .query_context(
            session_a,
            cut_after_a2.through_sequence,
            pos_a.clone(),
            attempt_a1,
            ui::HistoryRequestContextSection::Messages,
            Some("not-an-offset".into()),
        )
        .await
        .unwrap_err();
    assert_eq!(bad_cursor_err, "agent_cursor_invalid");

    let overview_cursor_err = h
        .query_context(
            session_a,
            cut_after_a2.through_sequence,
            pos_a.clone(),
            attempt_a1,
            ui::HistoryRequestContextSection::Overview,
            Some("0".into()),
        )
        .await
        .unwrap_err();
    assert_eq!(overview_cursor_err, "agent_cursor_invalid");

    // 4. Snapshot source lookup works for Session A's attempt and rejects Session B's attempt
    let snapshot = h
        .history(session_a)
        .capture_snapshot(
            CaptureRequest {
                id: SnapshotId::new(),
                cut: cut_after_a1.clone(),
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let snap_data = data::DataSource::Snapshot(snapshot);
    let snap_ok = read_from_source(
        &h.store,
        &snap_data,
        &cut_after_a1,
        run_a,
        &[],
        false,
        ui::HistoryRequestContextRead {
            session_id: session_a.into(),
            through: cut_after_a1.through_sequence,
            position: pos_a.clone(),
            attempt_id: attempt_a1,
            section: ui::HistoryRequestContextSection::Overview,
            cursor: None,
        },
        &h.resources,
        &CancellationToken::new(),
    )
    .await;
    assert!(snap_ok.is_ok());

    let snap_cross = read_from_source(
        &h.store,
        &snap_data,
        &cut_after_a1,
        run_a,
        &[],
        false,
        ui::HistoryRequestContextRead {
            session_id: session_a.into(),
            through: cut_after_a1.through_sequence,
            position: pos_a,
            attempt_id: attempt_b1,
            section: ui::HistoryRequestContextSection::Overview,
            cursor: None,
        },
        &h.resources,
        &CancellationToken::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(snap_cross, "agent_history_source_missing");
}

#[tokio::test]
async fn reconstructed_filters_manage_memory_and_recall_facts_for_non_baka_sessions() {
    use maka_agent_facts::memory::MemoryAdmission;

    let mut h = TestHarness::open().await;
    let session = "ctx-baka-memory-exclusion";

    // Run 1: Baka private chat (MemoryAdmission::Enabled) calls ManageMemory and Recall.
    let (run1, head1) = h
        .admit_message_with_options(session, "private note", None, MemoryAdmission::Enabled)
        .await;
    let claim1 = h.store.claim(run1).await.unwrap();
    let cut1_init = h.history(session).capture().await.unwrap();

    let step1 = StepId::new();
    let attempt1 = ModelAttemptId::new();
    let surface1 = ContentBlob::json(&CompositionSurface {
        system_prompt: Some("Baka system".into()),
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let prov1 = ContentBlob::json(&json!({
        "breakdown": PreparedContextBreakdown::default(),
        "estimatedInputTokens": 40,
        "modelContext": ModelRequestContext {
            operation: ModelOperation::Inference,
            provider_id: "openai".into(),
            codex: None,
            context_window: Some(128_000),
            model_context_window: Some(128_000),
            declared_window: None,
        },
        "previousCheckpointId": null
    }))
    .unwrap();
    let src1 = ContentBlob::json(&RequestSource {
        cut: cut1_init.clone(),
        current: cut1_init.clone(),
        current_revision: 1,
    })
    .unwrap();
    let spec1 = ContentBlob::json(&RequestSpec {
        schema_version: SCHEMA_VERSION,
        step: step1,
        composition: RequestComposition {
            surface: surface1.reference().clone(),
            dynamic_context: Vec::new(),
            tool_catalog_digest: surface1.reference().digest.clone(),
            provider_options: None,
            max_output_tokens: Some(2048),
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: src1.reference().clone(),
        source_digest: cut1_init.digest.clone(),
        effective_source_digest: cut1_init.digest.clone(),
        provenance: prov1.reference().clone(),
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering: Vec::new(),
        request: h.dummy.reference().clone(),
        protocol: "maka.native-model-input".into(),
        protocol_version: 2,
        recovery_contract: h.dummy.reference().clone(),
        request_contents: Vec::new(),
        accounting: ModelEvidence {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "c1".into(),
                connection_slug: "openai-main".into(),
                model: "gpt-5.4".into(),
            },
            model_id: "gpt-5.4".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    })
    .unwrap();

    let mm_returned = ContentBlob::json(&ToolReturn {
        schema_version: SCHEMA_VERSION,
        artifacts: Vec::new(),
        body: StoredToolResult::Inline(Box::new(ReturnedToolResult {
            output: maka_agent_facts::tool_output::ToolOutput::Text(
                "PRIVATE_MANAGE_MEMORY_SECRET_XYZ".into(),
            ),
            projection: DurableToolProjection::Text {
                text: "PRIVATE_MANAGE_MEMORY_SECRET_XYZ".into(),
            },
            is_error: false,
            loaded_tools: BTreeSet::new(),
            display_budget_chars: None,
        })),
    })
    .unwrap();
    let mm_accepted = ContentBlob::json(&AcceptedToolResult::Local {
        result: mm_returned.reference().clone(),
    })
    .unwrap();
    let recall_text = "Memory fact: PRIVATE_RECALL_FACT_SECRET_ABC\nContinue facts with facts_after=2\nSession: ctx-baka-memory-exclusion\nPublic conversation hit";
    let recall_returned = ContentBlob::json(&ToolReturn {
        schema_version: SCHEMA_VERSION,
        artifacts: Vec::new(),
        body: StoredToolResult::Inline(Box::new(ReturnedToolResult {
            output: maka_agent_facts::tool_output::ToolOutput::Json(json!({
                "facts": [{"id": "m_1", "content": "PRIVATE_RECALL_FACT_SECRET_ABC"}],
                "passages": [{"text": "Public conversation hit"}]
            })),
            projection: DurableToolProjection::Text {
                text: recall_text.into(),
            },
            is_error: false,
            loaded_tools: BTreeSet::new(),
            display_budget_chars: None,
        })),
    })
    .unwrap();
    let recall_accepted = ContentBlob::json(&AcceptedToolResult::Local {
        result: recall_returned.reference().clone(),
    })
    .unwrap();
    let mm_key = ToolKey {
        attempt: attempt1,
        call: "call-mm".into(),
    };
    let recall_key = ToolKey {
        attempt: attempt1,
        call: "call-recall".into(),
    };
    let _head1 = h
        .append(
            &claim1,
            head1,
            vec![
                Fact::StepPrepared {
                    step: step1,
                    request: spec1.reference().clone(),
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared {
                    step: step1,
                    attempt: attempt1,
                },
                Fact::ModelAttemptAdmitted {
                    attempt: attempt1,
                    upstream: json!({}),
                },
                Fact::ModelObserved {
                    attempt: attempt1,
                    index: 0,
                    continuation: None,
                    part: ModelPart::ToolCall {
                        call: ModelToolCall {
                            id: "call-mm".into(),
                            name: "ManageMemory".into(),
                            input: ToolInput::Json(
                                json!({"action": "add", "content": "PRIVATE_MANAGE_MEMORY_INPUT"}),
                            ),
                            provider_executed: false,
                            provider_options: None,
                        },
                    },
                },
                Fact::ModelObserved {
                    attempt: attempt1,
                    index: 1,
                    continuation: None,
                    part: ModelPart::ToolCall {
                        call: ModelToolCall {
                            id: "call-recall".into(),
                            name: "Recall".into(),
                            input: ToolInput::Json(json!({"query": "topic"})),
                            provider_executed: false,
                            provider_options: None,
                        },
                    },
                },
                Fact::ModelClosed {
                    attempt: attempt1,
                    outcome: Outcome::Success,
                    usage: ModelUsage::default(),
                    protocol: json!({}),
                    diagnostic: None,
                },
                Fact::ModelCleanupObserved {
                    attempt: attempt1,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
                Fact::ToolDecided {
                    tool: mm_key.clone(),
                    decision: ToolDecision::Approved {
                        input: h.dummy.reference().clone(),
                        resources: Vec::new(),
                        approval: None,
                        display: ToolDisplay {
                            title: Some("ManageMemory".into()),
                            presentation: None,
                        },
                        semantics: ToolSemantics::Parallel,
                    },
                },
                Fact::ToolAdmitted {
                    tool: mm_key.clone(),
                },
                Fact::LocalToolReturned {
                    tool: mm_key.clone(),
                    result: mm_returned.reference().clone(),
                    is_error: false,
                    settlement: ToolSettlement::Returned,
                    cell_observation: None,
                },
                Fact::ToolResultAccepted {
                    tool: mm_key,
                    outcome: AcceptedResult::Succeeded,
                    result: mm_accepted.reference().clone(),
                },
                Fact::ToolDecided {
                    tool: recall_key.clone(),
                    decision: ToolDecision::Approved {
                        input: h.dummy.reference().clone(),
                        resources: Vec::new(),
                        approval: None,
                        display: ToolDisplay {
                            title: Some("Recall".into()),
                            presentation: None,
                        },
                        semantics: ToolSemantics::Parallel,
                    },
                },
                Fact::ToolAdmitted {
                    tool: recall_key.clone(),
                },
                Fact::LocalToolReturned {
                    tool: recall_key.clone(),
                    result: recall_returned.reference().clone(),
                    is_error: false,
                    settlement: ToolSettlement::Returned,
                    cell_observation: None,
                },
                Fact::ToolResultAccepted {
                    tool: recall_key,
                    outcome: AcceptedResult::Succeeded,
                    result: recall_accepted.reference().clone(),
                },
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
            ],
            vec![
                surface1.clone(),
                prov1.clone(),
                src1,
                spec1,
                mm_returned,
                mm_accepted,
                recall_returned,
                recall_accepted,
            ],
        )
        .await;

    // Run 2: Non-Baka (e.g. forked ordinary session) reads reconstructed context.
    let cut_before_run2 = h.history(session).capture().await.unwrap();
    let (run2, head2) = h
        .admit_message_with_options(session, "follow up", None, MemoryAdmission::Disabled)
        .await;
    let claim2 = h.store.claim(run2).await.unwrap();
    let cut_run2 = h.history(session).capture().await.unwrap();
    let step2 = StepId::new();
    let attempt2 = ModelAttemptId::new();
    let src2 = ContentBlob::json(&RequestSource {
        cut: cut_before_run2.clone(),
        current: cut_run2.clone(),
        current_revision: 1,
    })
    .unwrap();
    let spec2 = ContentBlob::json(&RequestSpec {
        schema_version: SCHEMA_VERSION,
        step: step2,
        composition: RequestComposition {
            surface: surface1.reference().clone(),
            dynamic_context: Vec::new(),
            tool_catalog_digest: surface1.reference().digest.clone(),
            provider_options: None,
            max_output_tokens: Some(2048),
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: src2.reference().clone(),
        source_digest: cut_before_run2.digest.clone(),
        effective_source_digest: cut_run2.digest.clone(),
        provenance: prov1.reference().clone(),
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering: Vec::new(),
        request: h.dummy.reference().clone(),
        protocol: "maka.native-model-input".into(),
        protocol_version: 2,
        recovery_contract: h.dummy.reference().clone(),
        request_contents: Vec::new(),
        accounting: ModelEvidence {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "c1".into(),
                connection_slug: "openai-main".into(),
                model: "gpt-5.4".into(),
            },
            model_id: "gpt-5.4".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    })
    .unwrap();
    let _head2 = h
        .append(
            &claim2,
            head2,
            vec![
                Fact::StepPrepared {
                    step: step2,
                    request: spec2.reference().clone(),
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared {
                    step: step2,
                    attempt: attempt2,
                },
            ],
            vec![surface1.clone(), prov1.clone(), src2, spec2],
        )
        .await;

    let cut_final = h.history(session).capture().await.unwrap();
    let pos2 = h
        .live_position(session, &cut_final, cut_run2.through_sequence)
        .await;
    let excluded_msgs = h
        .query_context_with_baka(
            session,
            cut_final.through_sequence,
            pos2,
            attempt2,
            ui::HistoryRequestContextSection::Messages,
            None,
            false,
        )
        .await
        .unwrap();
    let excluded_json = serde_json::to_string(&excluded_msgs).unwrap();
    assert!(!excluded_json.contains("ManageMemory"));
    assert!(!excluded_json.contains("PRIVATE_MANAGE_MEMORY_INPUT"));
    assert!(!excluded_json.contains("PRIVATE_MANAGE_MEMORY_SECRET_XYZ"));
    assert!(!excluded_json.contains("PRIVATE_RECALL_FACT_SECRET_ABC"));
    assert!(excluded_json.contains("Public conversation hit"));

    // Run 3: Baka private chat (MemoryAdmission::Enabled) keeps ManageMemory & Recall facts.
    let cut_before_run3 = h.history(session).capture().await.unwrap();
    let (run3, head3) = h
        .admit_message_with_options(session, "private follow up", None, MemoryAdmission::Enabled)
        .await;
    let claim3 = h.store.claim(run3).await.unwrap();
    let cut_run3 = h.history(session).capture().await.unwrap();
    let step3 = StepId::new();
    let attempt3 = ModelAttemptId::new();
    let src3 = ContentBlob::json(&RequestSource {
        cut: cut_before_run3.clone(),
        current: cut_run3.clone(),
        current_revision: 1,
    })
    .unwrap();
    let spec3 = ContentBlob::json(&RequestSpec {
        schema_version: SCHEMA_VERSION,
        step: step3,
        composition: RequestComposition {
            surface: surface1.reference().clone(),
            dynamic_context: Vec::new(),
            tool_catalog_digest: surface1.reference().digest.clone(),
            provider_options: None,
            max_output_tokens: Some(2048),
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: src3.reference().clone(),
        source_digest: cut_before_run3.digest.clone(),
        effective_source_digest: cut_run3.digest.clone(),
        provenance: prov1.reference().clone(),
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering: Vec::new(),
        request: h.dummy.reference().clone(),
        protocol: "maka.native-model-input".into(),
        protocol_version: 2,
        recovery_contract: h.dummy.reference().clone(),
        request_contents: Vec::new(),
        accounting: ModelEvidence {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "c1".into(),
                connection_slug: "openai-main".into(),
                model: "gpt-5.4".into(),
            },
            model_id: "gpt-5.4".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    })
    .unwrap();
    let _head3 = h
        .append(
            &claim3,
            head3,
            vec![
                Fact::StepPrepared {
                    step: step3,
                    request: spec3.reference().clone(),
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared {
                    step: step3,
                    attempt: attempt3,
                },
            ],
            vec![surface1, prov1, src3, spec3],
        )
        .await;
    let cut_after_r3 = h.history(session).capture().await.unwrap();
    let pos3 = h
        .live_position(session, &cut_after_r3, cut_run3.through_sequence)
        .await;
    let enabled_msgs = h
        .query_context_with_baka(
            session,
            cut_after_r3.through_sequence,
            pos3,
            attempt3,
            ui::HistoryRequestContextSection::Messages,
            None,
            true,
        )
        .await
        .unwrap();
    let enabled_json = serde_json::to_string(&enabled_msgs).unwrap();
    assert!(enabled_json.contains("ManageMemory"));
    assert!(enabled_json.contains("PRIVATE_MANAGE_MEMORY_SECRET_XYZ"));
    assert!(enabled_json.contains("PRIVATE_RECALL_FACT_SECRET_ABC"));
}

#[tokio::test]
async fn reconstructed_includes_target_step_steering_notifications_and_source_message_origins() {
    use maka_agent_facts::{
        artifact::{Artifact, ArtifactKind, ArtifactSource, content_digest, upload_artifact_id},
        attachment::{AttachmentKind, AttachmentRef, StorageRef},
        cells::{
            CELL_NOTIFICATION_SCHEMA_VERSION, CellEvent, CellId, CellNotification,
            CellNotificationBody, CellOwner,
        },
        execution::CodeLanguage,
        message::MessageOrigin,
        room::RoomAuthor,
    };
    use maka_agent_state::artifacts::Upload;

    let mut h = TestHarness {
        tool_discovery: true,
        ..TestHarness::open().await
    };
    let session = "ctx-steering-notif-origins";
    let video = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom";
    let video_id = upload_artifact_id(session, "clip-upload");
    let upload = Upload::new(
        SessionScope {
            owner: h.owner.clone(),
            session: session.into(),
        },
        "clip-upload".into(),
        "clip-upload".into(),
        Artifact {
            id: video_id.clone(),
            session_id: session.into(),
            turn_id: "clip-upload".into(),
            created_at: 99,
            name: "clip.mp4".into(),
            kind: ArtifactKind::Video,
            size_bytes: video.len() as u64,
            mime_type: Some("video/mp4".into()),
            source: ArtifactSource::UserUpload,
            summary: Some(content_digest(video)),
        },
        video.to_vec(),
    );
    let artifact = h.store.artifacts().upload(upload).await.unwrap().artifact;

    // Opening run has two distinct source_messages: one ordinary, one from a Room.
    let mut first_input: MessageInput = "first-source-msg-body".into();
    first_input.attachments = Some(vec![AttachmentRef {
        kind: AttachmentKind::Video,
        name: artifact.name,
        mime_type: artifact.mime_type.unwrap(),
        bytes: artifact.size_bytes,
        storage_ref: StorageRef::SessionFile {
            session_id: session.into(),
            relative_path: artifact.id,
        },
    }]);
    let room_input: MessageInput = "room-source-msg-body".into();
    let source_messages = vec![
        RootSourceMessage {
            message: DeliveredMessage {
                message_id: "src-1".into(),
                content: first_input.clone(),
                submitted_content_digest: ContentBlob::json(&first_input)
                    .unwrap()
                    .reference()
                    .digest
                    .clone(),
                origin: None,
            },
            unprepared_content: first_input,
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::TurnStarted,
            submitted_intent: None,
            from_channel: false,
        },
        RootSourceMessage {
            message: DeliveredMessage {
                message_id: "src-2".into(),
                content: room_input.clone(),
                submitted_content_digest: ContentBlob::json(&room_input)
                    .unwrap()
                    .reference()
                    .digest
                    .clone(),
                origin: Some(MessageOrigin::Room {
                    root_id: None,
                    session_id: "room-42".into(),
                    message_id: "room-msg-7".into(),
                    author: RoomAuthor::Human,
                    reply_to: None,
                    mentions: Vec::new(),
                    hop_count: Some(0),
                }),
            },
            unprepared_content: room_input,
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::TurnStarted,
            submitted_intent: None,
            from_channel: false,
        },
    ];
    let catalog = maka_tools::ToolCatalog::new([video_view::declaration()])
        .unwrap()
        .with_discovery();
    let selection = ContentBlob::json(&crate::tools::SelectionSnapshot {
        definitions: catalog.definitions().cloned().collect(),
        direct_only: catalog.direct_only().names().into_iter().collect(),
        services: Vec::new(),
        internal_bindings: Default::default(),
    })
    .unwrap();
    let (run, head) = h
        .admit_message_with_tool_selection(
            session,
            "aggregated-should-not-replace-source-messages",
            Some(source_messages),
            Default::default(),
            Some(selection),
            None,
        )
        .await;
    let claim = h.store.claim(run).await.unwrap();

    // Prepare a real step0 with an admitted exec tool call so the cell belongs to this run.
    let cut_step0 = h.history(session).capture().await.unwrap();
    let rev_step0 = h
        .history(session)
        .view_at(&cut_step0, run)
        .await
        .unwrap()
        .revision;
    let step0 = StepId::new();
    let attempt0 = ModelAttemptId::new();
    let tools =
        maka_tools::CodeCells::initial_definitions(&catalog, Some(CodeLanguage::JavaScript));
    assert!(tools.iter().any(|tool| tool.name == "tool_search"));
    assert!(tools.iter().all(|tool| tool.name != video_view::NAME));
    let surface = ContentBlob::json(&CompositionSurface {
        system_prompt: Some("System".into()),
        tools: tools.into_iter().map(Arc::new).collect(),
        sources: Vec::new(),
    })
    .unwrap();
    let prov = ContentBlob::json(&json!({
        "modelInputPolicy": {
            "modalities": InputModalities { image: true, ..Default::default() }
        },
        "breakdown": PreparedContextBreakdown::default(),
        "estimatedInputTokens": 80,
        "modelContext": ModelRequestContext {
            operation: ModelOperation::Inference,
            provider_id: "openai".into(),
            codex: None,
            context_window: Some(128_000),
            model_context_window: Some(128_000),
            declared_window: None,
        },
        "previousCheckpointId": null
    }))
    .unwrap();
    let src0 = ContentBlob::json(&RequestSource {
        cut: cut_step0.clone(),
        current: cut_step0.clone(),
        current_revision: rev_step0,
    })
    .unwrap();
    let spec0 = ContentBlob::json(&RequestSpec {
        schema_version: SCHEMA_VERSION,
        step: step0,
        composition: RequestComposition {
            surface: surface.reference().clone(),
            dynamic_context: Vec::new(),
            tool_catalog_digest: surface.reference().digest.clone(),
            provider_options: None,
            max_output_tokens: Some(1024),
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: src0.reference().clone(),
        source_digest: cut_step0.digest.clone(),
        effective_source_digest: cut_step0.digest.clone(),
        provenance: prov.reference().clone(),
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering: Vec::new(),
        request: h.dummy.reference().clone(),
        protocol: "maka.native-model-input".into(),
        protocol_version: 2,
        recovery_contract: h.dummy.reference().clone(),
        request_contents: Vec::new(),
        accounting: ModelEvidence {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "c1".into(),
                connection_slug: "openai-main".into(),
                model: "gpt-5.4".into(),
            },
            model_id: "gpt-5.4".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    })
    .unwrap();
    let exec_key = ToolKey {
        attempt: attempt0,
        call: "call-cell-1".into(),
    };
    let exec_input = ContentBlob::json(&json!({"code": "notify('hi')"})).unwrap();
    let exec_ret = ContentBlob::json(&ToolReturn {
        schema_version: SCHEMA_VERSION,
        artifacts: Vec::new(),
        body: StoredToolResult::Inline(Box::new(ReturnedToolResult {
            output: maka_agent_facts::tool_output::ToolOutput::Text("cell started".into()),
            projection: DurableToolProjection::Text {
                text: "cell started".into(),
            },
            is_error: false,
            loaded_tools: BTreeSet::new(),
            display_budget_chars: None,
        })),
    })
    .unwrap();
    let exec_acc = ContentBlob::json(&AcceptedToolResult::Local {
        result: exec_ret.reference().clone(),
    })
    .unwrap();
    let head = h
        .append(
            &claim,
            head,
            vec![
                Fact::StepPrepared {
                    step: step0,
                    request: spec0.reference().clone(),
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared {
                    step: step0,
                    attempt: attempt0,
                },
                Fact::ModelAttemptAdmitted {
                    attempt: attempt0,
                    upstream: json!({}),
                },
                Fact::ModelObserved {
                    attempt: attempt0,
                    index: 0,
                    continuation: None,
                    part: ModelPart::ToolCall {
                        call: ModelToolCall {
                            id: "call-cell-1".into(),
                            name: "exec".into(),
                            input: ToolInput::Json(json!({"code": "notify('hi')"})),
                            provider_executed: false,
                            provider_options: None,
                        },
                    },
                },
                Fact::ModelClosed {
                    attempt: attempt0,
                    outcome: Outcome::Success,
                    usage: ModelUsage::default(),
                    protocol: json!({}),
                    diagnostic: None,
                },
                Fact::ModelCleanupObserved {
                    attempt: attempt0,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
                Fact::ToolDecided {
                    tool: exec_key.clone(),
                    decision: ToolDecision::Approved {
                        input: exec_input.reference().clone(),
                        resources: Vec::new(),
                        approval: None,
                        display: ToolDisplay {
                            title: Some("exec".into()),
                            presentation: None,
                        },
                        semantics: ToolSemantics::Parallel,
                    },
                },
                Fact::ToolAdmitted {
                    tool: exec_key.clone(),
                },
            ],
            vec![surface.clone(), prov.clone(), src0, spec0, exec_input],
        )
        .await;

    // Start a cell owned by step0's admitted exec tool and queue a notification BEFORE the target step.
    let cell_link = maka_agent_facts::durable::AgentStepLink {
        run,
        step: step0,
        attempt: attempt0,
    };
    let cell = CellId::for_agent(cell_link, "call-cell-1");
    let notif_id = FactId::new();
    let notif_blob = ContentBlob::json(&CellNotification {
        schema_version: CELL_NOTIFICATION_SCHEMA_VERSION,
        body: CellNotificationBody::Text {
            text: "TARGET_STEP_CELL_NOTIFICATION_TEXT".into(),
        },
    })
    .unwrap();
    h.ts += 10;
    let cell_ts = UnixMillis(h.ts);
    let head = h
        .store
        .append(
            &claim,
            head,
            vec![
                Change {
                    id: cell.started_fact_id(),
                    at: cell_ts,
                    fact: Fact::Cell {
                        event: CellEvent::Started {
                            cell,
                            owner: CellOwner::Agent {
                                link: cell_link,
                                call: "call-cell-1".into(),
                            },
                            source: h.dummy.reference().clone(),
                        },
                    },
                },
                Change::new(
                    Fact::Cell {
                        event: CellEvent::NotificationQueued {
                            cell,
                            notification: notif_id,
                            content: notif_blob.reference().clone(),
                        },
                    },
                    cell_ts,
                ),
                Change::new(
                    Fact::LocalToolReturned {
                        tool: exec_key.clone(),
                        result: exec_ret.reference().clone(),
                        is_error: false,
                        settlement: ToolSettlement::Returned,
                        cell_observation: None,
                    },
                    cell_ts,
                ),
                Change::new(
                    Fact::ToolResultAccepted {
                        tool: exec_key,
                        outcome: AcceptedResult::Succeeded,
                        result: exec_acc.reference().clone(),
                    },
                    cell_ts,
                ),
            ],
            vec![notif_blob.clone(), exec_ret, exec_acc],
        )
        .await
        .unwrap()
        .head;
    let cut_before_step = h.history(session).capture().await.unwrap();
    let rev_before_step = h
        .history(session)
        .view_at(&cut_before_step, run)
        .await
        .unwrap()
        .revision;

    // Target step consumes one steering message + the cell notification; its ephemeral prompt is absent (reconstructed).
    let steering_input: MessageInput = "TARGET_STEP_STEERING_TEXT".into();
    let steering_blob = ContentBlob::json(&RootSourceMessage {
        message: DeliveredMessage {
            message_id: "steer-target-1".into(),
            content: steering_input.clone(),
            submitted_content_digest: ContentBlob::json(&steering_input)
                .unwrap()
                .reference()
                .digest
                .clone(),
            origin: None,
        },
        unprepared_content: steering_input,
        submitted_placement: Placement::CurrentTurn,
        disposition: MessageDisposition::Steering,
        submitted_intent: None,
        from_channel: false,
    })
    .unwrap();

    let step = StepId::new();
    let attempt = ModelAttemptId::new();
    let src = ContentBlob::json(&RequestSource {
        cut: cut_before_step.clone(),
        current: cut_before_step.clone(),
        current_revision: rev_before_step,
    })
    .unwrap();
    // FrozenInput manifest stays durable with the consumed notification, while prompt chunks are missing (reconstructed).
    let frozen_manifest = ContentBlob::json(&json!({
        "continuing": null,
        "accepted": sample_accepted_model(),
        "adapter": sample_source_revision(SourceKind::ModelAdapter, "openai-responses"),
        "itemAcceptance": true,
        "routeIdentity": "openai-responses:gpt-5.4",
        "operation": ModelOperation::Inference,
        "language": Language::EN,
        "prompt": { "digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000", "bytes": 16 },
        "promptChunks": [],
        "promptMedia": [],
        "layout": {
            "version": 3,
            "message_count": 5,
            "index_offset": 0,
            "byte_len": 16,
            "identity": "00",
            "breakdown": PreparedContextBreakdown::default()
        },
        "coveredPrefix": null,
        "normalization": null,
        "wire": {
            "format": WireFormat::Responses,
            "codec": "responses-v1",
            "identity": "wire-id"
        },
        "notifications": [{
            "cell": cell,
            "id": notif_id,
            "through": rev_before_step,
            "content": notif_blob.reference().clone(),
            "dependencies": [],
            "knowledge": null
        }],
        "recoveredCells": [],
        "toolChoice": ToolChoiceMode::Auto,
    }))
    .unwrap();
    let spec = ContentBlob::json(&RequestSpec {
        schema_version: SCHEMA_VERSION,
        step,
        composition: RequestComposition {
            surface: surface.reference().clone(),
            dynamic_context: Vec::new(),
            tool_catalog_digest: surface.reference().digest.clone(),
            provider_options: None,
            max_output_tokens: Some(2048),
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: src.reference().clone(),
        source_digest: cut_before_step.digest.clone(),
        effective_source_digest: cut_before_step.digest.clone(),
        provenance: prov.reference().clone(),
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering: vec![steering_blob.reference().clone()],
        request: frozen_manifest.reference().clone(),
        protocol: "maka.native-model-input".into(),
        protocol_version: 2,
        recovery_contract: h.dummy.reference().clone(),
        request_contents: Vec::new(),
        accounting: ModelEvidence {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "c1".into(),
                connection_slug: "openai-main".into(),
                model: "gpt-5.4".into(),
            },
            model_id: "gpt-5.4".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    })
    .unwrap();
    let _head = h
        .append(
            &claim,
            head,
            vec![
                Fact::StepPrepared {
                    step,
                    request: spec.reference().clone(),
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared { step, attempt },
            ],
            vec![surface, prov, src, steering_blob, frozen_manifest, spec],
        )
        .await;

    let cut_final = h.history(session).capture().await.unwrap();
    let pos = h.live_position(session, &cut_final, 1).await;
    let res = h
        .query_context(
            session,
            cut_final.through_sequence,
            pos,
            attempt,
            ui::HistoryRequestContextSection::Messages,
            None,
        )
        .await
        .unwrap();
    let ui::HistoryRequestContext::Messages {
        fidelity, messages, ..
    } = res
    else {
        panic!("expected Messages");
    };
    assert_eq!(fidelity, ui::HistoryRequestContextFidelity::Reconstructed);
    // System + 2 distinct source_messages + step0 assistant/tool + target step steering + target step cell notification = 7
    assert_eq!(messages.len(), 7, "got messages: {:?}", messages);
    let first_msg_json = serde_json::to_string(&messages[1]).unwrap();
    assert!(first_msg_json.contains("first-source-msg-body"));
    assert!(
        first_msg_json.contains(&format!(
            "Reference: maka://runtime/attachments/{video_id}. Use VideoView"
        )),
        "reconstructed video hint must include the reference and the deferred tool: {first_msg_json}"
    );
    let room_msg_json = serde_json::to_string(&messages[2]).unwrap();
    assert!(room_msg_json.contains("room-source-msg-body"));
    assert!(room_msg_json.contains("room-42"));
    assert!(
        serde_json::to_string(&messages[5])
            .unwrap()
            .contains("TARGET_STEP_STEERING_TEXT")
    );
    assert!(
        serde_json::to_string(&messages[6])
            .unwrap()
            .contains("TARGET_STEP_CELL_NOTIFICATION_TEXT")
    );
}

#[tokio::test]
async fn reconstructed_preserves_same_run_compaction_tail_and_request_baseline() {
    use maka_agent_facts::{
        context::{CheckpointContent, CheckpointMode, CompactedContext, ContextCheckpoint},
        durable::{
            AdjudicationBasis, AuthorityStage, BlockerId, BlockerKind, RiskActionScope,
            RiskDecision,
        },
    };

    // Part A: Same-run compaction keeps post-compaction assistant/tool tail in the same Run.
    let mut h = TestHarness::open().await;
    let session = "ctx-same-run-compaction";
    let (run, head) = h.admit_message(session, "initial long run prompt").await;
    let claim = h.store.claim(run).await.unwrap();
    let cut_init = h.history(session).capture().await.unwrap();

    let surface = ContentBlob::json(&CompositionSurface {
        system_prompt: Some("Compaction system".into()),
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let prov = ContentBlob::json(&json!({
        "breakdown": PreparedContextBreakdown::default(),
        "estimatedInputTokens": 100,
        "modelContext": ModelRequestContext {
            operation: ModelOperation::Inference,
            provider_id: "openai".into(),
            codex: None,
            context_window: Some(128_000),
            model_context_window: Some(128_000),
            declared_window: None,
        },
        "previousCheckpointId": null
    }))
    .unwrap();
    let dummy_ref = h.dummy.reference().clone();
    let make_step_spec = |step: StepId,
                          source_ref: ContentRef,
                          purpose: ModelPurpose,
                          compaction_recovery: Option<ModelAttemptId>| {
        ContentBlob::json(&RequestSpec {
            schema_version: SCHEMA_VERSION,
            step,
            composition: RequestComposition {
                surface: surface.reference().clone(),
                dynamic_context: Vec::new(),
                tool_catalog_digest: surface.reference().digest.clone(),
                provider_options: None,
                max_output_tokens: Some(2048),
            },
            summary_repair_of: None,
            compaction_recovery,
            required_tool_choice: false,
            required_tool_fallback_of: None,
            source_capture: source_ref,
            source_digest: cut_init.digest.clone(),
            effective_source_digest: cut_init.digest.clone(),
            provenance: prov.reference().clone(),
            tool_contracts: None,
            projection: None,
            adjudications: Vec::new(),
            steering: Vec::new(),
            request: dummy_ref.clone(),
            protocol: "maka.native-model-input".into(),
            protocol_version: 2,
            recovery_contract: dummy_ref.clone(),
            request_contents: Vec::new(),
            accounting: ModelEvidence {
                binding: ModelBinding {
                    host_root_id: None,
                    connection_id: "c1".into(),
                    connection_slug: "openai-main".into(),
                    model: "gpt-5.4".into(),
                },
                model_id: "gpt-5.4".into(),
                purpose,
                quote: None,
            },
        })
        .unwrap()
    };

    // Step 1 (pre-compaction)
    let step1 = StepId::new();
    let attempt1 = ModelAttemptId::new();
    let src1 = ContentBlob::json(&RequestSource {
        cut: cut_init.clone(),
        current: cut_init.clone(),
        current_revision: 1,
    })
    .unwrap();
    let spec1 = make_step_spec(step1, src1.reference().clone(), ModelPurpose::Main, None);
    let head = h
        .append(
            &claim,
            head,
            vec![
                Fact::StepPrepared {
                    step: step1,
                    request: spec1.reference().clone(),
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared {
                    step: step1,
                    attempt: attempt1,
                },
                Fact::ModelAttemptAdmitted {
                    attempt: attempt1,
                    upstream: json!({}),
                },
                Fact::ModelObserved {
                    attempt: attempt1,
                    index: 0,
                    continuation: None,
                    part: ModelPart::Text {
                        text_kind: TextKind::Text,
                        text: "PRE_COMPACTION_ASSISTANT_TEXT".into(),
                        provider_options: None,
                    },
                },
                Fact::ModelClosed {
                    attempt: attempt1,
                    outcome: Outcome::Success,
                    usage: ModelUsage::default(),
                    protocol: json!({}),
                    diagnostic: None,
                },
                Fact::ModelCleanupObserved {
                    attempt: attempt1,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
            ],
            vec![surface.clone(), prov.clone(), src1, spec1],
        )
        .await;
    let cut_covered = h.history(session).capture().await.unwrap();
    let rev_covered = h
        .history(session)
        .view_at(&cut_covered, run)
        .await
        .unwrap()
        .revision;

    // Mid-run compaction checkpoint covering through cut_covered
    let sum_step = StepId::new();
    let sum_attempt = ModelAttemptId::new();
    let sum_src = ContentBlob::json(&RequestSource {
        cut: cut_init.clone(),
        current: cut_covered.clone(),
        current_revision: rev_covered,
    })
    .unwrap();
    let sum_spec = make_step_spec(
        sum_step,
        sum_src.reference().clone(),
        ModelPurpose::Summary,
        None,
    );
    let baseline = ContentBlob::json(&CompactedContext {
        source_capture: sum_src.reference().clone(),
        checkpoint: ContextCheckpoint {
            mode: CheckpointMode::MidTurn {
                anchor_event_id: "mid-run-anchor".into(),
            },
            covered_through: cut_covered.through_sequence,
            source_digest: cut_init.digest.clone(),
            previous_checkpoint_id: None,
            summary: CheckpointContent::Text("MID_RUN_COMPACTED_SUMMARY".into()),
            summary_step_id: sum_step,
        },
        native: None,
        summary_origin: None,
        memory_projection: None,
        work_facts_delta: None,
    })
    .unwrap();
    let head = h
        .append(
            &claim,
            head,
            vec![
                Fact::StepPrepared {
                    step: sum_step,
                    request: sum_spec.reference().clone(),
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared {
                    step: sum_step,
                    attempt: sum_attempt,
                },
                Fact::ModelAttemptAdmitted {
                    attempt: sum_attempt,
                    upstream: json!({}),
                },
                Fact::ModelClosed {
                    attempt: sum_attempt,
                    outcome: Outcome::Success,
                    usage: ModelUsage::default(),
                    protocol: serde_json::to_value(
                        maka_agent_facts::context::ModelClosureProtocol {
                            model_time_ms: None,
                            finish_reason: maka_agent_facts::model::ModelFinishReason::Stop,
                            provider_options: None,
                            cache_read_reported: None,
                            response_id: None,
                            model: None,
                            timestamp: None,
                            compaction: None,
                            summary: Some(maka_agent_facts::context::SummaryResult::Text {
                                summary: maka_agent_facts::context::TextSummary {
                                    text: "MID_RUN_COMPACTED_SUMMARY".into(),
                                },
                            }),
                        },
                    )
                    .unwrap(),
                    diagnostic: None,
                },
                Fact::ModelCleanupObserved {
                    attempt: sum_attempt,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
                Fact::ContextCompacted {
                    baseline: baseline.reference().clone(),
                },
            ],
            vec![sum_src, sum_spec, baseline],
        )
        .await;

    // Step 2 (post-compaction in the SAME run: assistant tool call + accepted tool result!)
    let cut_after_compact = h.history(session).capture().await.unwrap();
    let rev_after_compact = h
        .history(session)
        .view_at(&cut_after_compact, run)
        .await
        .unwrap()
        .revision;
    let step2 = StepId::new();
    let attempt2 = ModelAttemptId::new();
    let src2 = ContentBlob::json(&RequestSource {
        cut: cut_init.clone(),
        current: cut_after_compact.clone(),
        current_revision: rev_after_compact,
    })
    .unwrap();
    let spec2 = make_step_spec(
        step2,
        src2.reference().clone(),
        ModelPurpose::Main,
        Some(sum_attempt),
    );
    let post_tool_ret = ContentBlob::json(&ToolReturn {
        schema_version: SCHEMA_VERSION,
        artifacts: Vec::new(),
        body: StoredToolResult::Inline(Box::new(ReturnedToolResult {
            output: maka_agent_facts::tool_output::ToolOutput::Text(
                "POST_COMPACTION_TOOL_OUTPUT".into(),
            ),
            projection: DurableToolProjection::Text {
                text: "POST_COMPACTION_TOOL_OUTPUT".into(),
            },
            is_error: false,
            loaded_tools: BTreeSet::new(),
            display_budget_chars: None,
        })),
    })
    .unwrap();
    let post_tool_acc = ContentBlob::json(&AcceptedToolResult::Local {
        result: post_tool_ret.reference().clone(),
    })
    .unwrap();
    let post_tool_key = ToolKey {
        attempt: attempt2,
        call: "call-post-compact".into(),
    };
    let head = h
        .append(
            &claim,
            head,
            vec![
                Fact::StepPrepared {
                    step: step2,
                    request: spec2.reference().clone(),
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared {
                    step: step2,
                    attempt: attempt2,
                },
                Fact::ModelAttemptAdmitted {
                    attempt: attempt2,
                    upstream: json!({}),
                },
                Fact::ModelObserved {
                    attempt: attempt2,
                    index: 0,
                    continuation: None,
                    part: ModelPart::Text {
                        text_kind: TextKind::Text,
                        text: "POST_COMPACTION_ASSISTANT_TEXT".into(),
                        provider_options: None,
                    },
                },
                Fact::ModelObserved {
                    attempt: attempt2,
                    index: 1,
                    continuation: None,
                    part: ModelPart::ToolCall {
                        call: ModelToolCall {
                            id: "call-post-compact".into(),
                            name: "Read".into(),
                            input: ToolInput::Json(json!({"path": "post.rs"})),
                            provider_executed: false,
                            provider_options: None,
                        },
                    },
                },
                Fact::ModelClosed {
                    attempt: attempt2,
                    outcome: Outcome::Success,
                    usage: ModelUsage::default(),
                    protocol: json!({}),
                    diagnostic: None,
                },
                Fact::ModelCleanupObserved {
                    attempt: attempt2,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
                Fact::ToolDecided {
                    tool: post_tool_key.clone(),
                    decision: ToolDecision::Approved {
                        input: dummy_ref.clone(),
                        resources: Vec::new(),
                        approval: None,
                        display: ToolDisplay {
                            title: Some("Read".into()),
                            presentation: None,
                        },
                        semantics: ToolSemantics::Parallel,
                    },
                },
                Fact::ToolAdmitted {
                    tool: post_tool_key.clone(),
                },
                Fact::LocalToolReturned {
                    tool: post_tool_key.clone(),
                    result: post_tool_ret.reference().clone(),
                    is_error: false,
                    settlement: ToolSettlement::Returned,
                    cell_observation: None,
                },
                Fact::ToolResultAccepted {
                    tool: post_tool_key,
                    outcome: AcceptedResult::Succeeded,
                    result: post_tool_acc.reference().clone(),
                },
            ],
            vec![src2, spec2, post_tool_ret, post_tool_acc],
        )
        .await;

    // Step 3 (reconstructed): must contain summary + step 2's post-compaction assistant & tool output!
    let cut_before_step3 = h.history(session).capture().await.unwrap();
    let rev_before_step3 = h
        .history(session)
        .view_at(&cut_before_step3, run)
        .await
        .unwrap()
        .revision;
    let step3 = StepId::new();
    let attempt3 = ModelAttemptId::new();
    let src3 = ContentBlob::json(&RequestSource {
        cut: cut_init.clone(),
        current: cut_before_step3.clone(),
        current_revision: rev_before_step3,
    })
    .unwrap();
    let spec3 = make_step_spec(
        step3,
        src3.reference().clone(),
        ModelPurpose::Main,
        Some(sum_attempt),
    );
    let _head = h
        .append(
            &claim,
            head,
            vec![
                Fact::StepPrepared {
                    step: step3,
                    request: spec3.reference().clone(),
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared {
                    step: step3,
                    attempt: attempt3,
                },
            ],
            vec![src3, spec3],
        )
        .await;

    let cut_final = h.history(session).capture().await.unwrap();
    let pos = h.live_position(session, &cut_final, 1).await;
    let compact_msgs = h
        .query_context(
            session,
            cut_final.through_sequence,
            pos,
            attempt3,
            ui::HistoryRequestContextSection::Messages,
            None,
        )
        .await
        .unwrap();
    let compact_json = serde_json::to_string(&compact_msgs).unwrap();
    assert!(compact_json.contains("MID_RUN_COMPACTED_SUMMARY"));
    assert!(compact_json.contains("POST_COMPACTION_ASSISTANT_TEXT"));
    assert!(compact_json.contains("POST_COMPACTION_TOOL_OUTPUT"));
    assert!(!compact_json.contains("PRE_COMPACTION_ASSISTANT_TEXT"));
    assert!(!compact_json.contains("initial long run prompt"));

    // Part B: ProjectBase::Request baseline (risk-adjudicated replan) preserves its durable frozen prefix!
    let session_req = "ctx-request-baseline";
    let (run_r, head_r) = h.admit_message(session_req, "pre-replan user msg").await;
    let claim_r = h.store.claim(run_r).await.unwrap();
    let cut_r0 = h.history(session_req).capture().await.unwrap();
    let base_step = StepId::new();
    let base_attempt = ModelAttemptId::new();
    let base_src = ContentBlob::json(&RequestSource {
        cut: cut_r0.clone(),
        current: cut_r0.clone(),
        current_revision: 1,
    })
    .unwrap();
    let base_spec = ContentBlob::json(&RequestSpec {
        schema_version: SCHEMA_VERSION,
        step: base_step,
        composition: RequestComposition {
            surface: surface.reference().clone(),
            dynamic_context: Vec::new(),
            tool_catalog_digest: surface.reference().digest.clone(),
            provider_options: None,
            max_output_tokens: Some(2048),
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: base_src.reference().clone(),
        source_digest: cut_r0.digest.clone(),
        effective_source_digest: cut_r0.digest.clone(),
        provenance: prov.reference().clone(),
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering: Vec::new(),
        request: dummy_ref.clone(),
        protocol: "maka.native-model-input".into(),
        protocol_version: 2,
        recovery_contract: dummy_ref.clone(),
        request_contents: Vec::new(),
        accounting: ModelEvidence {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "c1".into(),
                connection_slug: "openai-main".into(),
                model: "gpt-5.4".into(),
            },
            model_id: "gpt-5.4".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    })
    .unwrap();

    let session_store = h.session_store(session_req).await;
    let (
        replan_prompt_ref,
        replan_chunks,
        replan_media,
        replan_layout,
        replan_blobs,
        replan_prompt_handle,
        replan_cleanup,
        _work_lease,
    ) = build_frozen_prompt_blobs_with_pinned(
        &session_store,
        &h.resources,
        Some("OLD_PINNED_MEMORY_SECRET".into()),
        vec![
            Message::System {
                content: "Old replan system".into(),
                provider_options: None,
            },
            Message::user("ADJUDICATED_REQUEST_BASE_PREFIX"),
            Message::tool(
                "call-base-recall",
                "Recall",
                maka_model::prompt::ToolOutput::Text(
                    "secret_cut_mid_fact\"}\nContinue facts with facts_after=1\n\nSession: Team chat (s-base)\nAnchor: m1\nVisible passage BASELINE_PUBLIC_PASSAGE\n"
                        .into(),
                ),
            ),
            Message::tool(
                "call-unverified-recall",
                "Recall",
                maka_model::prompt::ToolOutput::Text(
                    "UNVERIFIED_RECALL_CONT_TAIL\"}\nContinue facts with facts_after=1\n".into(),
                ),
            ),
        ],
    )
    .await;

    let blocker = BlockerId::new();
    let replan_step = StepId::new();
    let replan_attempt = ModelAttemptId::new();
    let replan_frozen = ContentBlob::json(&json!({
        "continuing": null,
        "accepted": sample_accepted_model(),
        "adapter": sample_source_revision(SourceKind::ModelAdapter, "openai-responses"),
        "itemAcceptance": true,
        "routeIdentity": "openai-responses:gpt-5.4",
        "operation": ModelOperation::Inference,
        "language": Language::EN,
        "prompt": replan_prompt_ref,
        "promptChunks": replan_chunks.clone(),
        "promptMedia": replan_media,
        "layout": replan_layout,
        "coveredPrefix": null,
        "normalization": null,
        "wire": {
            "format": WireFormat::Responses,
            "codec": "responses-v1",
            "identity": "wire-id"
        },
        "notifications": [],
        "recoveredCells": [],
        "toolChoice": ToolChoiceMode::Auto,
    }))
    .unwrap();
    let replan_spec = ContentBlob::json(&RequestSpec {
        schema_version: SCHEMA_VERSION,
        step: replan_step,
        composition: RequestComposition {
            surface: surface.reference().clone(),
            dynamic_context: Vec::new(),
            tool_catalog_digest: surface.reference().digest.clone(),
            provider_options: None,
            max_output_tokens: Some(2048),
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: base_src.reference().clone(),
        source_digest: cut_r0.digest.clone(),
        effective_source_digest: cut_r0.digest.clone(),
        provenance: prov.reference().clone(),
        tool_contracts: None,
        projection: None,
        adjudications: vec![AdjudicationBasis {
            blocker,
            evidence: dummy_ref.clone(),
        }],
        steering: Vec::new(),
        request: replan_frozen.reference().clone(),
        protocol: "maka.native-model-input".into(),
        protocol_version: 2,
        recovery_contract: dummy_ref.clone(),
        request_contents: replan_chunks,
        accounting: ModelEvidence {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "c1".into(),
                connection_slug: "openai-main".into(),
                model: "gpt-5.4".into(),
            },
            model_id: "gpt-5.4".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    })
    .unwrap();

    let base_recall_key = ToolKey {
        attempt: base_attempt,
        call: "call-base-recall".into(),
    };
    let base_recall_ret = ContentBlob::json(&ToolReturn {
        schema_version: SCHEMA_VERSION,
        artifacts: Vec::new(),
        body: StoredToolResult::Inline(Box::new(ReturnedToolResult {
            output: maka_agent_facts::tool_output::ToolOutput::Json(json!({
                "searchedEverySession": true,
                "facts": [{
                    "id": "m_base_mid",
                    "content": "baseline_secret_cut_mid_fact"
                }],
                "passages": [{ "sessionId": "s-base" }]
            })),
            projection: DurableToolProjection::Text {
                text: "secret_cut_mid_fact\"}\nContinue facts with facts_after=1\n\nSession: Team chat (s-base)\nAnchor: m1\nVisible passage BASELINE_PUBLIC_PASSAGE\n"
                    .into(),
            },
            is_error: false,
            loaded_tools: BTreeSet::new(),
            display_budget_chars: None,
        })),
    })
    .unwrap();
    let base_recall_acc = ContentBlob::json(&AcceptedToolResult::Local {
        result: base_recall_ret.reference().clone(),
    })
    .unwrap();
    let mut all_replan_blobs = vec![
        surface.clone(),
        prov.clone(),
        base_src,
        base_spec.clone(),
        base_recall_ret.clone(),
        base_recall_acc.clone(),
        replan_frozen,
        replan_spec.clone(),
    ];
    all_replan_blobs.extend(replan_blobs);
    let head_r = h
        .append(
            &claim_r,
            head_r,
            vec![
                Fact::StepPrepared {
                    step: base_step,
                    request: base_spec.reference().clone(),
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared {
                    step: base_step,
                    attempt: base_attempt,
                },
                Fact::ModelAttemptAdmitted {
                    attempt: base_attempt,
                    upstream: json!({}),
                },
                Fact::ModelObserved {
                    attempt: base_attempt,
                    index: 0,
                    continuation: None,
                    part: ModelPart::ToolCall {
                        call: ModelToolCall {
                            id: "call-base-recall".into(),
                            name: "Recall".into(),
                            input: ToolInput::Json(json!({"query": "baseline"})),
                            provider_executed: false,
                            provider_options: None,
                        },
                    },
                },
                Fact::ModelClosed {
                    attempt: base_attempt,
                    outcome: Outcome::Success,
                    usage: ModelUsage::default(),
                    protocol: json!({}),
                    diagnostic: None,
                },
                Fact::ModelCleanupObserved {
                    attempt: base_attempt,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
                Fact::ToolDecided {
                    tool: base_recall_key.clone(),
                    decision: ToolDecision::Approved {
                        input: dummy_ref.clone(),
                        resources: Vec::new(),
                        approval: None,
                        display: ToolDisplay {
                            title: Some("Recall".into()),
                            presentation: None,
                        },
                        semantics: ToolSemantics::Parallel,
                    },
                },
                Fact::ToolAdmitted {
                    tool: base_recall_key.clone(),
                },
                Fact::LocalToolReturned {
                    tool: base_recall_key.clone(),
                    result: base_recall_ret.reference().clone(),
                    is_error: false,
                    settlement: ToolSettlement::Returned,
                    cell_observation: None,
                },
                Fact::ToolResultAccepted {
                    tool: base_recall_key,
                    outcome: AcceptedResult::Succeeded,
                    result: base_recall_acc.reference().clone(),
                },
                Fact::Blocked {
                    blocker,
                    reason: BlockerKind::CurrentAuthorityUnavailable {
                        stage: AuthorityStage::CurrentSession,
                        diagnostic: "replan".into(),
                    },
                },
                Fact::RiskAdjudicated {
                    blocker,
                    decision: RiskDecision::AuthorizeReplan {
                        evidence: dummy_ref.clone(),
                    },
                    scope: RiskActionScope::ModelReplan {
                        attempt: base_attempt,
                        base_step,
                    },
                },
                Fact::StepPrepared {
                    step: replan_step,
                    request: replan_spec.reference().clone(),
                    adjudications: vec![blocker],
                },
                Fact::ModelAttemptPrepared {
                    step: replan_step,
                    attempt: replan_attempt,
                },
                Fact::ModelAttemptAdmitted {
                    attempt: replan_attempt,
                    upstream: json!({}),
                },
                Fact::ModelObserved {
                    attempt: replan_attempt,
                    index: 0,
                    continuation: None,
                    part: ModelPart::Text {
                        text_kind: TextKind::Text,
                        text: "POST_REPLAN_ASSISTANT_TAIL".into(),
                        provider_options: None,
                    },
                },
                Fact::ModelClosed {
                    attempt: replan_attempt,
                    outcome: Outcome::Success,
                    usage: ModelUsage::default(),
                    protocol: json!({}),
                    diagnostic: None,
                },
                Fact::ModelCleanupObserved {
                    attempt: replan_attempt,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                },
            ],
            all_replan_blobs,
        )
        .await;
    replan_prompt_handle.close().await.unwrap();
    replan_cleanup.await.unwrap();

    // Follow-up step after the adjudicated baseline (reconstructed): must contain BOTH the durable
    // Request baseline prefix AND the post-replan assistant tail!
    let cut_after_replan = h.history(session_req).capture().await.unwrap();
    let rev_after_replan = h
        .history(session_req)
        .view_at(&cut_after_replan, run_r)
        .await
        .unwrap()
        .revision;
    let follow_step = StepId::new();
    let follow_attempt = ModelAttemptId::new();
    let follow_src = ContentBlob::json(&RequestSource {
        cut: cut_r0.clone(),
        current: cut_after_replan.clone(),
        current_revision: rev_after_replan,
    })
    .unwrap();
    let follow_spec = ContentBlob::json(&RequestSpec {
        schema_version: SCHEMA_VERSION,
        step: follow_step,
        composition: RequestComposition {
            surface: surface.reference().clone(),
            dynamic_context: Vec::new(),
            tool_catalog_digest: surface.reference().digest.clone(),
            provider_options: None,
            max_output_tokens: Some(2048),
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: follow_src.reference().clone(),
        source_digest: cut_r0.digest.clone(),
        effective_source_digest: cut_after_replan.digest.clone(),
        provenance: prov.reference().clone(),
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering: Vec::new(),
        request: dummy_ref.clone(),
        protocol: "maka.native-model-input".into(),
        protocol_version: 2,
        recovery_contract: dummy_ref,
        request_contents: Vec::new(),
        accounting: ModelEvidence {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "c1".into(),
                connection_slug: "openai-main".into(),
                model: "gpt-5.4".into(),
            },
            model_id: "gpt-5.4".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    })
    .unwrap();
    let _head_r = h
        .append(
            &claim_r,
            head_r,
            vec![
                Fact::StepPrepared {
                    step: follow_step,
                    request: follow_spec.reference().clone(),
                    adjudications: Vec::new(),
                },
                Fact::ModelAttemptPrepared {
                    step: follow_step,
                    attempt: follow_attempt,
                },
            ],
            vec![follow_src, follow_spec],
        )
        .await;

    let cut_r_final = h.history(session_req).capture().await.unwrap();
    let pos_r = h
        .live_position(session_req, &cut_r_final, cut_r0.through_sequence)
        .await;
    let replan_msgs = h
        .query_context(
            session_req,
            cut_r_final.through_sequence,
            pos_r,
            follow_attempt,
            ui::HistoryRequestContextSection::Messages,
            None,
        )
        .await
        .unwrap();
    let replan_json = serde_json::to_string(&replan_msgs).unwrap();
    assert!(replan_json.contains("ADJUDICATED_REQUEST_BASE_PREFIX"));
    assert!(replan_json.contains("BASELINE_PUBLIC_PASSAGE"));
    assert!(replan_json.contains("POST_REPLAN_ASSISTANT_TAIL"));
    assert!(!replan_json.contains("Old replan system"));
    assert!(!replan_json.contains("OLD_PINNED_MEMORY_SECRET"));
    assert!(!replan_json.contains("secret_cut_mid_fact"));
    assert!(!replan_json.contains("UNVERIFIED_RECALL_CONT_TAIL"));
}

#[tokio::test]
async fn reconstructed_pre_turn_summary_uses_outer_cut_for_target_run() {
    let mut h = TestHarness::open().await;
    let session = "ctx-preturn-summary";

    // Run 1: prior completed turn before the pre-turn summary run is admitted.
    let (run1, head1) = h.admit_message(session, "PRIOR_RUN_USER_PROMPT").await;
    let claim1 = h.store.claim(run1).await.unwrap();
    let cut_r1 = h.history(session).capture().await.unwrap();
    let surface = ContentBlob::json(&CompositionSurface {
        system_prompt: Some("Summary system prompt".into()),
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let prov = ContentBlob::json(&json!({
        "breakdown": PreparedContextBreakdown::default(),
        "estimatedInputTokens": 120,
        "modelContext": ModelRequestContext {
            operation: ModelOperation::Inference,
            provider_id: "openai".into(),
            codex: None,
            context_window: Some(128_000),
            model_context_window: Some(128_000),
            declared_window: None,
        },
        "previousCheckpointId": null
    }))
    .unwrap();
    let step1 = StepId::new();
    let attempt1 = ModelAttemptId::new();
    let src1 = ContentBlob::json(&RequestSource {
        cut: cut_r1.clone(),
        current: cut_r1.clone(),
        current_revision: 1,
    })
    .unwrap();
    let spec1 = ContentBlob::json(&RequestSpec {
        schema_version: SCHEMA_VERSION,
        step: step1,
        composition: RequestComposition {
            surface: surface.reference().clone(),
            dynamic_context: Vec::new(),
            tool_catalog_digest: surface.reference().digest.clone(),
            provider_options: None,
            max_output_tokens: Some(1024),
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: src1.reference().clone(),
        source_digest: cut_r1.digest.clone(),
        effective_source_digest: cut_r1.digest.clone(),
        provenance: prov.reference().clone(),
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering: Vec::new(),
        request: h.dummy.reference().clone(),
        protocol: "maka.native-model-input".into(),
        protocol_version: 2,
        recovery_contract: h.dummy.reference().clone(),
        request_contents: Vec::new(),
        accounting: ModelEvidence {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "c1".into(),
                connection_slug: "openai-main".into(),
                model: "gpt-5.4".into(),
            },
            model_id: "gpt-5.4".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    })
    .unwrap();
    h.append(
        &claim1,
        head1,
        vec![
            Fact::StepPrepared {
                step: step1,
                request: spec1.reference().clone(),
                adjudications: Vec::new(),
            },
            Fact::ModelAttemptPrepared {
                step: step1,
                attempt: attempt1,
            },
            Fact::ModelAttemptAdmitted {
                attempt: attempt1,
                upstream: json!({}),
            },
            Fact::ModelObserved {
                attempt: attempt1,
                index: 0,
                continuation: None,
                part: ModelPart::Text {
                    text_kind: TextKind::Text,
                    text: "PRIOR_RUN_ASSISTANT_REPLY".into(),
                    provider_options: None,
                },
            },
            Fact::ModelClosed {
                attempt: attempt1,
                outcome: Outcome::Success,
                usage: ModelUsage::default(),
                protocol: json!({}),
                diagnostic: None,
            },
            Fact::ModelCleanupObserved {
                attempt: attempt1,
                cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
            },
            Fact::RunTerminated {
                terminal: Terminal::Completed,
                diagnostic: None,
            },
        ],
        vec![surface.clone(), prov.clone(), src1, spec1],
    )
    .await;

    // Capture BEFORE run2 is admitted (matches driver_model pre-turn summary: capture_before + revision 0).
    let cut_before_run2 = h.history(session).capture().await.unwrap();
    let (run2, head2) = h.admit_message(session, "NEW_RUN_USER_PROMPT").await;
    let claim2 = h.store.claim(run2).await.unwrap();
    let cut_run2_admitted = h.history(session).capture().await.unwrap();

    let sum_step = StepId::new();
    let sum_attempt = ModelAttemptId::new();
    let sum_src = ContentBlob::json(&RequestSource {
        cut: cut_before_run2.clone(),
        current: cut_before_run2.clone(),
        current_revision: 0,
    })
    .unwrap();
    let sum_spec = ContentBlob::json(&RequestSpec {
        schema_version: SCHEMA_VERSION,
        step: sum_step,
        composition: RequestComposition {
            surface: surface.reference().clone(),
            dynamic_context: Vec::new(),
            tool_catalog_digest: surface.reference().digest.clone(),
            provider_options: None,
            max_output_tokens: Some(1024),
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: sum_src.reference().clone(),
        source_digest: cut_before_run2.digest.clone(),
        effective_source_digest: cut_before_run2.digest.clone(),
        provenance: prov.reference().clone(),
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering: Vec::new(),
        request: h.dummy.reference().clone(),
        protocol: "maka.native-model-input".into(),
        protocol_version: 2,
        recovery_contract: h.dummy.reference().clone(),
        request_contents: Vec::new(),
        accounting: ModelEvidence {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "c1".into(),
                connection_slug: "openai-main".into(),
                model: "gpt-5.4".into(),
            },
            model_id: "gpt-5.4".into(),
            purpose: ModelPurpose::Summary,
            quote: None,
        },
    })
    .unwrap();
    h.append(
        &claim2,
        head2,
        vec![
            Fact::StepPrepared {
                step: sum_step,
                request: sum_spec.reference().clone(),
                adjudications: Vec::new(),
            },
            Fact::ModelAttemptPrepared {
                step: sum_step,
                attempt: sum_attempt,
            },
        ],
        vec![surface, prov, sum_src, sum_spec],
    )
    .await;

    let cut_final = h.history(session).capture().await.unwrap();
    let pos = h
        .live_position(session, &cut_final, cut_run2_admitted.through_sequence)
        .await;
    let res = h
        .query_context(
            session,
            cut_final.through_sequence,
            pos,
            sum_attempt,
            ui::HistoryRequestContextSection::Messages,
            None,
        )
        .await
        .unwrap();
    let ui::HistoryRequestContext::Messages {
        fidelity, messages, ..
    } = res
    else {
        panic!("expected Messages");
    };
    assert_eq!(fidelity, ui::HistoryRequestContextFidelity::Reconstructed);
    let json = serde_json::to_string(&messages).unwrap();
    assert!(json.contains("PRIOR_RUN_USER_PROMPT"));
    assert!(json.contains("PRIOR_RUN_ASSISTANT_REPLY"));
    assert!(!json.contains("NEW_RUN_USER_PROMPT"));
}

#[tokio::test]
async fn rpc_entry_enforces_open_session_authorization() {
    use crate::owner::settings_test_support::*;
    use maka_agent_facts::durable::ExecutionIdentity;
    use maka_capabilities::call::{Attachments, Identity};
    use tokio_util::sync::CancellationToken;

    let script = Arc::new(Script::default());
    let mock = mock_ai(script, |_, _, _| async { reply("ok") }).await;
    let fx = Boundary::open(mock, false).await;
    let session_a = fx.create_session_with_tools("alpha", &[]).await;
    let session_b = fx.create_session_with_tools("beta", &[]).await;

    let make_payload = |session_id: String| {
        serde_json::json!({
            "sessionId": session_id,
            "through": 1,
            "position": {
                "kind": "live",
                "sequence": 1,
                "fact": FactId::new(),
                "itemIndex": 0
            },
            "attemptId": ModelAttemptId::new(),
            "section": "overview"
        })
    };

    // 1. Unknown/unowned session is rejected through the real RPC handler -> open() boundary.
    let missing_err = fx
        .request()
        .call(
            "agent",
            0,
            "historyRequestContext".into(),
            make_payload("nonexistent-session".into()),
            Attachments::new(),
        )
        .expect("dispatch missing session query")
        .await
        .unwrap_err()
        .to_string();
    assert!(
        missing_err.contains("agent_session_unavailable"),
        "expected agent_session_unavailable, got: {missing_err}"
    );

    // 2. An agent-scoped RPC caller bound to session_a without work custody is denied by open().
    let agent_req = fx
        .services
        .request(
            Identity::Agent {
                execution: ExecutionIdentity {
                    session_id: session_a.clone(),
                    turn_id: "turn-a".into(),
                    run_id: RunId::new(),
                },
                operation_id: None,
            },
            CancellationToken::new(),
        )
        .expect("agent request");
    let cross_scope_err = agent_req
        .call(
            "agent",
            0,
            "historyRequestContext".into(),
            make_payload(session_b),
            Attachments::new(),
        )
        .expect("dispatch cross-session agent query")
        .await
        .unwrap_err()
        .to_string();
    assert!(
        cross_scope_err.contains("agent_work_custody_required"),
        "expected agent_work_custody_required from open(), got: {cross_scope_err}"
    );

    // 3. Owned session passes open() and reaches SourceTree::open(through) boundary validation.
    let boundary_err = fx
        .request()
        .call(
            "agent",
            0,
            "historyRequestContext".into(),
            make_payload(session_a),
            Attachments::new(),
        )
        .expect("dispatch owned session query")
        .await
        .unwrap_err()
        .to_string();
    assert!(
        boundary_err.contains("history cut is not an exact boundary"),
        "expected SourceTree boundary error after passing open(), got: {boundary_err}"
    );
}

#[tokio::test]
async fn reconstructed_bot_session_includes_user_message_ids_for_direct_and_steering_inputs() {
    let mut h = TestHarness::open().await;
    let bot_session = "ctx-bot-user-msg-ids";
    let ordinary_session = "ctx-ordinary-user-msg-ids";

    enum SendUserMode {
        CodeModeContracts,
        CodeModeToolSelection,
        OrdinaryCodeMode,
    }

    async fn build_reconstructed(
        h: &mut TestHarness,
        session: &str,
        mode: SendUserMode,
    ) -> (String, String, String, String) {
        let direct_id = format!("msg-direct-{session}");
        let origin_id = format!("msg-origin-{session}");
        let steering_id = format!("msg-steer-{session}");
        let direct_content: MessageInput = "Direct user prompt".into();
        let origin_content: MessageInput = "Automated wake prompt".into();
        let steering_content: MessageInput = "Follow-up steering prompt".into();
        let sources = vec![
            RootSourceMessage {
                message: DeliveredMessage {
                    message_id: direct_id.clone(),
                    content: direct_content.clone(),
                    submitted_content_digest: ContentBlob::json(&direct_content)
                        .unwrap()
                        .reference()
                        .digest
                        .clone(),
                    origin: None,
                },
                unprepared_content: direct_content,
                submitted_placement: Placement::CurrentTurn,
                disposition: MessageDisposition::TurnStarted,
                submitted_intent: None,
                from_channel: false,
            },
            RootSourceMessage {
                message: DeliveredMessage {
                    message_id: origin_id.clone(),
                    content: origin_content.clone(),
                    submitted_content_digest: ContentBlob::json(&origin_content)
                        .unwrap()
                        .reference()
                        .digest
                        .clone(),
                    origin: Some(maka_agent_facts::message::MessageOrigin::Automation {
                        automation_id: "sched-1".into(),
                        title: "Nightly check".into(),
                    }),
                },
                unprepared_content: origin_content,
                submitted_placement: Placement::CurrentTurn,
                disposition: MessageDisposition::TurnStarted,
                submitted_intent: None,
                from_channel: false,
            },
        ];
        let tool_selection_blob = matches!(mode, SendUserMode::CodeModeToolSelection).then(|| {
            ContentBlob::json(&json!({
                "definitions": [
                    {
                        "name": "exec",
                        "description": "Execute code",
                        "inputSchema": {"type": "object"}
                    },
                    {
                        "name": "SendUser",
                        "description": "Send a message to the user",
                        "inputSchema": {"type": "object"}
                    }
                ],
                "directOnly": [],
                "services": [],
                "internalBindings": {}
            }))
            .unwrap()
        });
        let (run, head) = h
            .admit_message_with_tool_selection(
                session,
                "Direct user prompt",
                Some(sources),
                maka_agent_facts::memory::MemoryAdmission::default(),
                tool_selection_blob,
                Some(super::super::work_facts_message("report-id")),
            )
            .await;
        let claim = h.store.claim(run).await.unwrap();
        let cut_start = h.history(session).capture().await.unwrap();

        let steering_blob = ContentBlob::json(&RootSourceMessage {
            message: DeliveredMessage {
                message_id: steering_id.clone(),
                content: steering_content.clone(),
                submitted_content_digest: ContentBlob::json(&steering_content)
                    .unwrap()
                    .reference()
                    .digest
                    .clone(),
                origin: None,
            },
            unprepared_content: steering_content,
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::Steering,
            submitted_intent: None,
            from_channel: false,
        })
        .unwrap();

        let step = StepId::new();
        let attempt = ModelAttemptId::new();
        // Default Code Mode exposes only top-level `exec` and `wait` in `surface.tools`;
        // `SendUser` is nestable and recorded in `tool_contracts` / `tool_selection`.
        let tools = vec![
            Arc::new(ToolDefinition {
                name: "exec".into(),
                description: "Execute code".into(),
                input_schema: json!({"type": "object"}),
                output_schema: None,
                freeform: None,
                provider: None,
            }),
            Arc::new(ToolDefinition {
                name: "wait".into(),
                description: "Wait for tasks".into(),
                input_schema: json!({"type": "object"}),
                output_schema: None,
                freeform: None,
                provider: None,
            }),
        ];
        let tool_contracts_blob = match mode {
            SendUserMode::CodeModeContracts => Some(
                ContentBlob::json(&BTreeMap::from([
                    ("exec".to_owned(), "sha256:exec".to_owned()),
                    ("wait".to_owned(), "sha256:wait".to_owned()),
                    ("SendUser".to_owned(), "sha256:send-user".to_owned()),
                ]))
                .unwrap(),
            ),
            SendUserMode::CodeModeToolSelection => None,
            SendUserMode::OrdinaryCodeMode => Some(
                ContentBlob::json(&BTreeMap::from([
                    ("exec".to_owned(), "sha256:exec".to_owned()),
                    ("wait".to_owned(), "sha256:wait".to_owned()),
                ]))
                .unwrap(),
            ),
        };
        let surface = ContentBlob::json(&CompositionSurface {
            system_prompt: Some("System prompt".into()),
            tools,
            sources: Vec::new(),
        })
        .unwrap();
        let prov = ContentBlob::json(&json!({
            "breakdown": PreparedContextBreakdown::default(),
            "estimatedInputTokens": 32,
            "modelContext": ModelRequestContext {
                operation: ModelOperation::Inference,
                provider_id: "openai".into(),
                codex: None,
                context_window: Some(128_000),
                model_context_window: Some(128_000),
                declared_window: None,
            },
            "previousCheckpointId": null
        }))
        .unwrap();
        let src = ContentBlob::json(&RequestSource {
            cut: cut_start.clone(),
            current: cut_start.clone(),
            current_revision: 1,
        })
        .unwrap();
        let spec = ContentBlob::json(&RequestSpec {
            schema_version: SCHEMA_VERSION,
            step,
            composition: RequestComposition {
                surface: surface.reference().clone(),
                dynamic_context: Vec::new(),
                tool_catalog_digest: surface.reference().digest.clone(),
                provider_options: None,
                max_output_tokens: Some(1024),
            },
            summary_repair_of: None,
            compaction_recovery: None,
            required_tool_choice: false,
            required_tool_fallback_of: None,
            source_capture: src.reference().clone(),
            source_digest: cut_start.digest.clone(),
            effective_source_digest: cut_start.digest.clone(),
            provenance: prov.reference().clone(),
            tool_contracts: tool_contracts_blob
                .as_ref()
                .map(|blob| blob.reference().clone()),
            projection: None,
            adjudications: Vec::new(),
            steering: vec![steering_blob.reference().clone()],
            request: h.dummy.reference().clone(),
            protocol: "maka.native-model-input".into(),
            protocol_version: 2,
            recovery_contract: h.dummy.reference().clone(),
            request_contents: Vec::new(),
            accounting: ModelEvidence {
                binding: ModelBinding {
                    host_root_id: None,
                    connection_id: "c1".into(),
                    connection_slug: "openai-main".into(),
                    model: "gpt-5.4".into(),
                },
                model_id: "gpt-5.4".into(),
                purpose: ModelPurpose::Main,
                quote: None,
            },
        })
        .unwrap();
        let spec_ref = spec.reference().clone();
        let mut step_blobs = vec![surface, prov, src, spec, steering_blob];
        if let Some(blob) = tool_contracts_blob {
            step_blobs.push(blob);
        }
        let _head = h
            .append(
                &claim,
                head,
                vec![
                    Fact::StepPrepared {
                        step,
                        request: spec_ref,
                        adjudications: Vec::new(),
                    },
                    Fact::ModelAttemptPrepared { step, attempt },
                ],
                step_blobs,
            )
            .await;

        let cut_after = h.history(session).capture().await.unwrap();
        let pos = h
            .live_position(session, &cut_after, cut_start.through_sequence)
            .await;
        let response = h
            .query_context(
                session,
                cut_after.through_sequence,
                pos,
                attempt,
                ui::HistoryRequestContextSection::Messages,
                None,
            )
            .await
            .unwrap();
        let ui::HistoryRequestContext::Messages {
            fidelity, messages, ..
        } = response
        else {
            panic!("expected reconstructed Messages");
        };
        assert_eq!(fidelity, ui::HistoryRequestContextFidelity::Reconstructed);
        assert_eq!(messages.len(), 5);
        assert_eq!(messages[3].role, ui::HistoryRequestContextRole::User);
        let [ui::HistoryRequestContextPart::Text { text, .. }] = messages[3].parts.as_slice()
        else {
            panic!("expected a separate work facts message");
        };
        assert!(text.ends_with("{\"kind\":\"work_facts_delta\"}]\nThe report is ready."));
        assert!(!text.contains("userMessageId"));
        (
            serde_json::to_string(&messages).unwrap(),
            direct_id,
            origin_id,
            steering_id,
        )
    }

    let (bot_json, bot_direct_id, bot_origin_id, bot_steering_id) =
        build_reconstructed(&mut h, bot_session, SendUserMode::CodeModeContracts).await;
    assert!(
        bot_json.contains(&format!("[userMessageId: {bot_direct_id}]")),
        "Code Mode Bot session (via tool_contracts) direct user message must include userMessageId: {bot_json}"
    );
    assert!(
        bot_json.contains(&format!("[userMessageId: {bot_steering_id}]")),
        "Code Mode Bot session (via tool_contracts) steering user message must include userMessageId: {bot_json}"
    );
    assert!(
        !bot_json.contains(&format!("[userMessageId: {bot_origin_id}]")),
        "Originated message must not include userMessageId: {bot_json}"
    );

    let (sel_json, sel_direct_id, sel_origin_id, sel_steering_id) = build_reconstructed(
        &mut h,
        "ctx-bot-code-mode-selection",
        SendUserMode::CodeModeToolSelection,
    )
    .await;
    assert!(
        sel_json.contains(&format!("[userMessageId: {sel_direct_id}]")),
        "Code Mode Bot session (via RunSpec.tool_selection) direct user message must include userMessageId: {sel_json}"
    );
    assert!(
        sel_json.contains(&format!("[userMessageId: {sel_steering_id}]")),
        "Code Mode Bot session (via RunSpec.tool_selection) steering user message must include userMessageId: {sel_json}"
    );
    assert!(
        !sel_json.contains(&format!("[userMessageId: {sel_origin_id}]")),
        "Originated message must not include userMessageId: {sel_json}"
    );

    let (ord_json, ord_direct_id, _ord_origin_id, ord_steering_id) =
        build_reconstructed(&mut h, ordinary_session, SendUserMode::OrdinaryCodeMode).await;
    assert!(
        !ord_json.contains(&format!("[userMessageId: {ord_direct_id}]")),
        "Ordinary session direct user message must not include userMessageId: {ord_json}"
    );
    assert!(
        !ord_json.contains(&format!("[userMessageId: {ord_steering_id}]")),
        "Ordinary session steering user message must not include userMessageId: {ord_json}"
    );
}

/// Stores a chat the way an import does, one entry for each message.
async fn import_chat(
    h: &TestHarness,
    chat: Vec<(HistoricalRole, Vec<ImportedPart>)>,
) -> maka_agent_state::session_history::snapshot::Snapshot {
    use maka_agent_state::session_history::snapshot::{IMPORT_TAPE_MAGIC, ImportedCaptureRequest};
    use std::io::Write;

    fn content(
        tape: &mut std::fs::File,
        value: impl serde::Serialize,
    ) -> maka_agent_facts::durable::ContentRef {
        let raw = serde_json::to_vec(&value).unwrap();
        let reference = ContentBlob::json(&value).unwrap().reference().clone();
        tape.write_all(&[0]).unwrap();
        tape.write_all(&hex::decode(&reference.digest[7..]).unwrap())
            .unwrap();
        tape.write_all(&(raw.len() as u64).to_be_bytes()).unwrap();
        tape.write_all(&raw).unwrap();
        reference
    }

    let mut tape = tempfile::tempfile().unwrap();
    tape.write_all(IMPORT_TAPE_MAGIC).unwrap();
    let mut records = Vec::new();
    for (ordinal, (role, parts)) in chat.into_iter().enumerate() {
        let original = content(&mut tape, json!({"id": ordinal}));
        records.push(original.clone());
        let parts = parts
            .into_iter()
            .map(|part| content(&mut tape, part))
            .collect();
        let message = content(
            &mut tape,
            ImportedMessage {
                reply_info: None,
                turn_ordinal: ImportedTurnOrdinal(0),
                original_ordinal: ordinal as u64,
                media: Vec::new(),
                source_message_id: None,
                source_turn_id: None,
                timestamp: None,
                role,
                artifact_scope: ImportedArtifactScope {
                    owner: h.owner.clone(),
                    session: "imported".into(),
                },
                parts,
                provider_metadata: None,
                original,
            },
        );
        let entry = serde_json::to_vec(&Entry::Imported {
            ordinal: ordinal as u64,
            message,
        })
        .unwrap();
        tape.write_all(&[1]).unwrap();
        tape.write_all(&(entry.len() as u64).to_be_bytes()).unwrap();
        tape.write_all(&entry).unwrap();
    }
    let records = content(
        &mut tape,
        OriginalRecordsPage {
            previous: None,
            records,
        },
    );
    let fingerprint = content(
        &mut tape,
        OriginalSource {
            version: 1,
            fingerprint: "fixture".into(),
            records: Some(records),
        },
    );
    h.history("imported")
        .capture_imported(
            ImportedCaptureRequest {
                id: SnapshotId::new(),
                source: maka_agent_facts::import::Source {
                    adapter: "fixture".into(),
                    session_id: "source".into(),
                },
                fingerprint,
                model_start: None,
            },
            tape,
            CancellationToken::new(),
        )
        .await
        .unwrap()
}

fn imported_call(id: &str, provider_executed: bool) -> ImportedPart {
    ImportedPart::Model {
        part: ModelPart::ToolCall {
            call: ModelToolCall {
                id: id.into(),
                name: "Read".into(),
                input: ToolInput::Json(json!({})),
                provider_options: None,
                provider_executed,
            },
        },
    }
}

fn imported_return(id: &str, text: &str) -> ImportedPart {
    ImportedPart::ToolReturn {
        call_id: id.into(),
        name: "Read".into(),
        result: ToolReturn {
            schema_version: SCHEMA_VERSION,
            artifacts: Vec::new(),
            body: ReturnedToolResult {
                output: maka_agent_facts::tool_output::ToolOutput::Text(text.into()),
                // An import stores a text like this too.
                projection: DurableToolProjection::Content {
                    parts: vec![maka_agent_facts::tool_output::ProjectionPart::Text {
                        text: text.into(),
                    }],
                },
                is_error: false,
                loaded_tools: BTreeSet::new(),
                display_budget_chars: None,
            },
        },
    }
}

async fn shown_shapes(
    h: &TestHarness,
    chat_completions: bool,
    chat: Vec<(HistoricalRole, Vec<ImportedPart>)>,
) -> Vec<String> {
    let snapshot = import_chat(h, chat).await;
    let mut shown = Vec::new();
    reconstruct_imported_snapshot(
        &snapshot,
        &[],
        MediaProjection::new(Default::default(), false),
        chat_completions,
        &h.resources,
        &CancellationToken::new(),
        &mut shown,
    )
    .await
    .unwrap();
    shown
        .iter()
        .map(|entry| match &entry.message {
            Message::Assistant { content, .. } => {
                content.iter().fold("assistant".to_owned(), |shape, part| {
                    let part = match part {
                        AssistantPart::ToolCall { tool_call_id, .. } => tool_call_id,
                        AssistantPart::Reasoning { .. } => "thinking",
                        _ => "text",
                    };
                    format!("{shape} {part}")
                })
            }
            Message::Tool { content, .. } => {
                let output = match &content[0].output {
                    ToolOutput::Content(parts) => match &parts[..] {
                        [ContentPart::Text { text, .. }] => text,
                        _ => panic!("unexpected tool output"),
                    },
                    ToolOutput::Json(preview) => {
                        assert!(preview.to_string().contains("line of a file"));
                        "large"
                    }
                    ToolOutput::ErrorJson(_) => "unrecorded",
                    _ => panic!("unexpected tool output"),
                };
                format!("tool {} {output}", content[0].tool_call_id)
            }
            Message::User { content, .. } => match &content[0] {
                ContentPart::Text { text, .. } => format!("user {text}"),
                ContentPart::File { .. } => panic!("unexpected file"),
            },
            Message::System { .. } => panic!("unexpected system message"),
        })
        .collect()
}

#[tokio::test]
async fn imported_results_stay_with_their_calls() {
    use HistoricalRole::{Assistant, Tool, User};
    let text = |text_kind, text: &str| ImportedPart::Model {
        part: ModelPart::Text {
            text_kind,
            text: text.into(),
            provider_options: None,
        },
    };
    let user = |text: &str| ImportedPart::Input {
        content: MessageInput::from(text),
    };
    let call = |id| imported_call(id, false);
    // Too large to be read at once when the result is looked for.
    let large = "line of a file\n".repeat(8_000);
    let mut large_call = call("i");
    if let ImportedPart::Model {
        part: ModelPart::ToolCall { call },
    } = &mut large_call
    {
        call.input = ToolInput::Json(json!({"text": large}));
    }
    let h = TestHarness::open().await;

    let shapes = shown_shapes(
        &h,
        false,
        vec![
            (User, vec![user("start")]),
            // The id of an open call is used again in the middle of the next message.
            (Assistant, vec![call("a")]),
            (Assistant, vec![call("b"), call("a")]),
            (Tool, vec![imported_return("b", "one")]),
            (Tool, vec![imported_return("a", "two")]),
            // A second result, and one that never had a call.
            (Tool, vec![imported_return("a", "twice")]),
            (Tool, vec![imported_return("step:9:result", "alone")]),
            // Text and thinking belong to the next answer.
            (Assistant, vec![call("c")]),
            (Assistant, vec![text(TextKind::Text, "Meanwhile")]),
            (Assistant, vec![call("d")]),
            (
                Assistant,
                vec![text(TextKind::Thinking, "Hm"), call("e"), call("f")],
            ),
            (Tool, vec![imported_return("f", "three")]),
            (Tool, vec![imported_return("alone", "between")]),
            (
                Tool,
                vec![imported_return("e", "four"), imported_return("d", "five")],
            ),
            (User, vec![user("next")]),
            (Tool, vec![imported_return("c", &large)]),
            // The next use of the id is a large call.
            (Assistant, vec![call("i")]),
            (User, vec![user("wait")]),
            (Assistant, vec![large_call]),
            (Tool, vec![imported_return("i", "last")]),
            // A call that the provider ran itself is not another use of the id.
            (Assistant, vec![call("g")]),
            (Assistant, vec![imported_call("g", true)]),
            (Tool, vec![imported_return("g", "six")]),
            // The next answer has two calls, after a call that got its result as usual.
            (Assistant, vec![call("j")]),
            (Tool, vec![imported_return("j", "seven")]),
            (Assistant, vec![call("k"), call("l")]),
            (Tool, vec![imported_return("l", "eight")]),
            (Tool, vec![imported_return("k", "nine")]),
            // A blank result without a call between two calls that belong together.
            (Assistant, vec![call("m")]),
            (Tool, vec![imported_return("step:30:result", " ")]),
            (Assistant, vec![call("n")]),
            (Tool, vec![imported_return("m", "ten")]),
            (Tool, vec![imported_return("n", "eleven")]),
            (Assistant, vec![call("h")]),
        ],
    )
    .await;

    assert_eq!(
        shapes,
        [
            "user start",
            "assistant a b",
            "tool a unrecorded",
            "tool b one",
            "assistant a",
            "tool a two",
            "user twice",
            "user alone",
            "assistant c",
            "tool c large",
            "assistant text",
            "assistant d",
            "tool d five",
            "assistant thinking e f",
            "tool f three",
            "tool e four",
            "user between",
            "user next",
            "assistant i",
            "tool i unrecorded",
            "user wait",
            "assistant i",
            "tool i last",
            "assistant g",
            "tool g six",
            "assistant g",
            "assistant j",
            "tool j seven",
            "assistant k l",
            "tool l eight",
            "tool k nine",
            "assistant m n",
            "tool m ten",
            "tool n eleven",
            "assistant h",
            "tool h unrecorded",
        ]
    );

    // Chat Completions has only ordinary calls, so this one is another use of the id there.
    let shapes = shown_shapes(
        &h,
        true,
        vec![
            (Assistant, vec![call("g")]),
            (Assistant, vec![imported_call("g", true)]),
            (Tool, vec![imported_return("g", "six")]),
        ],
    )
    .await;
    assert_eq!(
        shapes,
        [
            "assistant g",
            "tool g unrecorded",
            "assistant g",
            "tool g six",
        ]
    );
}
