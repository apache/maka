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

use maka_agent_engine::{
    RunError,
    preparation::{
        PreparationIo, PromptBuilder, PromptSettings, prepare_dispatch_prompt, prepare_wire,
        restore_prompt, snapshot_prompt,
    },
};
use maka_agent_facts::{
    accounting::ModelEvidence,
    composition::{CompositionSurface, RequestComposition},
    context::{ModelOperation, ModelPurpose},
    durable::{
        BackendSpec, Budget, Fact, RequestSpec, RunId, RunOrigin, RunOwner, RunSpec,
        SCHEMA_VERSION, StepId, Trigger, UnixMillis,
    },
    execution::{CollaborationMode, ModelBinding},
    language::Language,
    model::{
        prompt::{ContentPart, FileData, Message, ToolOutput},
        prompt_source::source::{ContentRecipe, MessageRecipe, MessageRole, ToolOutputRecipe},
    },
};
use maka_agent_state::{Admission, Change, ContentBlob, DriverDomain, Store};
use maka_event_log::{
    RootStore,
    root::{RootNamespaces, RootOwner},
};
use maka_model::{
    ModelPreparationResources, PreparationPolicy, ProviderAuth, ProviderConfig, ProviderKind,
};
use serde_json::json;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PNG_A_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
const PNG_B_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

fn resources() -> ModelPreparationResources {
    ModelPreparationResources::new(PreparationPolicy {
        staging_bytes: 8 * 1024 * 1024,
        resident_bytes: 8 * 1024 * 1024,
        progress_bytes: 256 * 1024,
        work_bytes: 256 * 1024,
    })
    .unwrap()
}

fn provider() -> ProviderConfig {
    ProviderConfig {
        remote: None,
        image_input: None,
        adapter: None,
        connection_id: None,
        capabilities: Default::default(),
        kind: ProviderKind::OpenaiChatCompletions,
        model: "fixture".into(),
        base_url: "http://127.0.0.1:1".into(),
        auth: ProviderAuth::ApiKey("test".into()),
        headers: Default::default(),
        network: Default::default(),
        body_overlay: None,
        request_compression: Default::default(),
        input_modalities: Default::default(),
        media_transport: Default::default(),
    }
}

async fn collect_image_bytes(
    prompt: &maka_agent_engine::prepared_prompt::PreparedPrompt,
    resources: &ModelPreparationResources,
) -> Vec<Vec<u8>> {
    let recipes = prompt.recipes().expect("canonical prompt has recipes");
    let work = resources.acquire_work().await.unwrap();
    let budget = work.budget();
    let mut cursor = recipes.open(0);
    let mut images = Vec::new();
    while let Some(msg) = cursor.next().await.unwrap() {
        let parts = match msg {
            MessageRecipe::User { content, .. } => vec![content],
            MessageRecipe::Tool { content, .. } => {
                let mut results = content.open(0);
                let mut out = Vec::new();
                while let Some(res) = results.next().await.unwrap() {
                    if let ToolOutputRecipe::Content(parts) = res.output {
                        out.push(parts);
                    }
                }
                out
            }
            _ => Vec::new(),
        };
        for list in parts {
            let mut pc = list.open(0);
            while let Some(part) = pc.next().await.unwrap() {
                if let ContentRecipe::Media { media, .. } = part {
                    let mut bc = media.bytes.open(budget.clone());
                    let mut buf = budget.allocate(4096).await.unwrap();
                    let mut raw = Vec::new();
                    loop {
                        let read = bc.read_chunk(buf).await.unwrap();
                        raw.extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
                        buf = read.buffer;
                        if read.eof {
                            break;
                        }
                    }
                    images.push(raw);
                }
            }
        }
    }
    images
}

fn dummy_run_spec(
    owner: RunOwner,
    session_id: &str,
    blob_ref: maka_agent_facts::durable::ContentRef,
) -> RunSpec {
    RunSpec {
        schema_version: SCHEMA_VERSION,
        session_id: session_id.into(),
        owner,
        turn_id: "t1".into(),
        origin: RunOrigin::Local,
        trigger: Trigger::ContextCompact,
        workspace: "/tmp".into(),
        permission_basis: maka_sandbox::workspace::PermissionBasis {
            boundary_revision: 1,
            binding: maka_sandbox::workspace::BindingStamp {
                id: Uuid::new_v4(),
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
                connection_slug: "fixture".into(),
                model: "fixture".into(),
            },
            descriptor: blob_ref.clone(),
        },
        collaboration: CollaborationMode::Agent,
        language: Language::EN,
        tool_discovery: false,
        allowed_tools: None,
        mcp_revision: None,
        compaction_prompt: None,
        memory_projection: None,
        work_facts_delta: None,
        memory_admission: Default::default(),
        automatic_memory_epoch: None,
        system_prompt: blob_ref.clone(),
        tool_selection: blob_ref.clone(),
        input: blob_ref,
        budget: Budget {
            tokens: None,
            retries: 0,
            deadline: None,
        },
        budget_basis: None,
    }
}

#[tokio::test]
async fn media_capture_prefix_preserves_offsets_dedups_and_restores_verbatim() {
    roundtrip(PNG_A_B64, provider()).await;
}

#[tokio::test]
async fn resized_user_and_tool_images_keep_original_compaction_identities() {
    use base64::Engine as _;
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 2)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let mut prov = provider();
    prov.image_input = Some(maka_agent_facts::configuration::ImageInput {
        max_width: Some(1),
        ..Default::default()
    });
    roundtrip(
        &base64::engine::general_purpose::STANDARD.encode(png.into_inner()),
        prov,
    )
    .await;
}

async fn history_identities(
    prompt: &maka_agent_engine::prepared_prompt::PreparedPrompt,
) -> Vec<Arc<str>> {
    let mut cursor = prompt.recipes().unwrap().open_metadata(0);
    let mut identities = Vec::new();
    while let Some(message) = cursor.next().await.unwrap() {
        if message.role != MessageRole::System {
            identities.push(message.logical_identity);
        }
    }
    identities
}

async fn roundtrip(png_a_b64: &str, prov: ProviderConfig) {
    use base64::Engine as _;
    let png_a = base64::engine::general_purpose::STANDARD
        .decode(png_a_b64)
        .unwrap();
    let png_b = base64::engine::general_purpose::STANDARD
        .decode(PNG_B_B64)
        .unwrap();

    let temp = tempfile::tempdir().unwrap();
    let ns = RootNamespaces {
        ownership: temp.path().join("owners"),
        control: temp.path().join("control"),
    };
    let owner_root = Arc::new(RootOwner::create(&temp.path().join("root"), &ns).unwrap());
    let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    let root = Arc::new(RootStore::open(owner_root, &catalog).await.unwrap());
    let data = root.data_writer().unwrap();
    let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
    let session = root
        .create_session("media-prefix-test", "fp-1", &json!({}), 1)
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    let (work_lease, _effects) = session
        .work_scope(None)
        .await
        .unwrap()
        .accept(cancel.clone());
    let io = PreparationIo::new(&work_lease.store()).unwrap();
    let res = resources();

    // 1. Build a prefix containing PNG A and snapshot it.
    let mut first = PromptBuilder::new(io.clone(), res.clone(), &cancel)
        .await
        .unwrap();
    first
        .append(Message::User {
            content: vec![
                ContentPart::text("first image"),
                ContentPart::File {
                    data: FileData::Data(png_a_b64.into()),
                    media_type: "image/png".into(),
                    provider_options: None,
                },
            ],
            provider_options: None,
        })
        .await
        .unwrap();
    let estimated = first.prefix_snapshot_bytes().await.expect("prefix bytes");
    let prefix = first
        .snapshot_prefix()
        .await
        .unwrap()
        .expect("media prefix snapshot");
    assert!(prefix.heap_bytes() >= estimated);
    first.close().await.unwrap();

    // 2. Hydrate from prefix, append duplicate PNG A (must dedup) and new PNG B (offset after A).
    let mut hydrated = PromptBuilder::try_from_prefix(io.clone(), res.clone(), &cancel, &prefix)
        .await
        .unwrap()
        .expect("hydrated builder");
    hydrated
        .append(Message::tool(
            "c1",
            "read",
            ToolOutput::Content(vec![
                ContentPart::File {
                    data: FileData::Data(png_a_b64.into()),
                    media_type: "image/png".into(),
                    provider_options: None,
                },
                ContentPart::File {
                    data: FileData::Data(PNG_B_B64.into()),
                    media_type: "image/png".into(),
                    provider_options: None,
                },
            ]),
        ))
        .await
        .unwrap();

    let options = json!({});
    let settings = PromptSettings {
        operation: ModelOperation::Inference,
        codex: None,
        language: Language::EN,
        provider: &prov,
        options: &options,
        context_window: None,
        tool_choice: maka_model::ToolChoiceMode::Auto,
    };
    let (prompt, snapshot) =
        prepare_dispatch_prompt(hydrated, &settings, &cancel, Arc::new("sys".into()))
            .await
            .unwrap();
    let before = history_identities(&prompt).await;
    assert_eq!(before.len(), 2);
    let frozen = if prov.image_input.is_some() {
        assert!(prompt.has_rewritten_media());
        prompt
            .promote(prompt.resident_bytes() + prompt.overlay_bytes(), &cancel)
            .await
            .unwrap();
        drop(snapshot);
        snapshot_prompt(io.clone(), res.clone(), &prompt.model(), &cancel)
            .await
            .unwrap()
    } else {
        let snapshot = snapshot.expect("unchanged media prompt keeps SharedSnapshot");
        assert!(!prompt.has_rewritten_media());
        snapshot.freeze(&res, &cancel).await.unwrap()
    };
    let (prompt_ref, chunks, media_blobs, layout, cleanup) = frozen.into_parts();
    assert_eq!(
        media_blobs.len(),
        2,
        "duplicate PNG A must deduplicate to one blob alongside PNG B"
    );

    // 3. Persist chunks + media blobs into a real Run and verify restore_prompt recovers all 3 images verbatim.
    let run_owner: RunOwner = serde_json::from_value(
        json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
    )
    .unwrap();
    let run_id = RunId::new();
    let input_blob = ContentBlob::json(&maka_agent_facts::input::RunInput::ContextCompact {
        request_fingerprint: "fp-media".into(),
    })
    .unwrap();
    let input_ref = input_blob.reference().clone();
    let chunk_refs: Vec<_> = chunks.iter().map(|b| b.reference().clone()).collect();
    let media_refs: Vec<_> = media_blobs.iter().map(|b| b.reference().clone()).collect();
    let commit = store
        .admit(Admission::with_identity(
            run_id,
            dummy_run_spec(run_owner.clone(), "media-prefix-test", input_ref.clone()),
            UnixMillis(1),
            vec![input_blob],
        ))
        .await
        .unwrap();
    let claim = store.claim(run_id).await.unwrap();
    let step = StepId::new();
    let mut request_contents = chunk_refs.clone();
    request_contents.extend(media_refs.iter().cloned());
    let surface_blob = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let surface_ref = surface_blob.reference().clone();
    let req_blob = ContentBlob::json(&RequestSpec {
        schema_version: SCHEMA_VERSION,
        step,
        composition: RequestComposition {
            surface: surface_ref,
            dynamic_context: Vec::new(),
            tool_catalog_digest: input_ref.digest.clone(),
            provider_options: None,
            max_output_tokens: None,
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: input_ref.clone(),
        source_digest: input_ref.digest.clone(),
        effective_source_digest: input_ref.digest.clone(),
        provenance: input_ref.clone(),
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering: Vec::new(),
        request: input_ref.clone(),
        protocol: "maka.agent.native.model/v1".into(),
        protocol_version: 1,
        recovery_contract: input_ref,
        request_contents,
        accounting: ModelEvidence {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "conn-1".into(),
                connection_slug: "fixture".into(),
                model: "fixture".into(),
            },
            model_id: "fixture".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    })
    .unwrap();
    let req_ref = req_blob.reference().clone();
    let mut step_blobs = vec![surface_blob, req_blob];
    step_blobs.extend(chunks);
    step_blobs.extend(media_blobs);
    store
        .append(
            &claim,
            commit.head,
            vec![Change::new(
                Fact::StepPrepared {
                    step,
                    request: req_ref,
                    adjudications: Vec::new(),
                },
                UnixMillis(2),
            )],
            step_blobs,
        )
        .await
        .unwrap();
    cleanup.await.unwrap();
    prompt.close().await.unwrap();

    let history = store.session_history(run_owner, "media-prefix-test".into());
    let cut = history.capture().await.unwrap();
    let restored = restore_prompt(
        io,
        res.clone(),
        &history,
        &cut,
        run_id,
        &prompt_ref,
        &chunk_refs,
        &media_refs,
        &layout,
        &cancel,
    )
    .await
    .unwrap();
    let restored_images = collect_image_bytes(&restored, &res).await;
    if prov.image_input.is_some() {
        assert_eq!(restored_images.len(), 3);
        assert_eq!(
            image::load_from_memory(&restored_images[0])
                .unwrap()
                .width(),
            1
        );
        assert_ne!(restored_images[0], png_a);
        assert_eq!(restored_images[0], restored_images[1]);
        assert_eq!(restored_images[2], png_b);
    } else {
        assert_eq!(restored_images, vec![png_a.clone(), png_a, png_b]);
    }
    assert_eq!(history_identities(&restored).await, before);
    restored.close().await.unwrap();
    work_lease.finish();
}

#[tokio::test]
async fn media_capture_prefix_closes_arenas_and_releases_permits_on_failure() {
    let temp = tempfile::tempdir().unwrap();
    let ns = RootNamespaces {
        ownership: temp.path().join("owners"),
        control: temp.path().join("control"),
    };
    let owner_root = Arc::new(RootOwner::create(&temp.path().join("root"), &ns).unwrap());
    let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    let root = Arc::new(RootStore::open(owner_root, &catalog).await.unwrap());
    let session = root
        .create_session("media-error-path-test", "fp-2", &json!({}), 1)
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    let (work_lease, _effects) = session
        .work_scope(None)
        .await
        .unwrap()
        .accept(cancel.clone());
    let workers = tokio_util::task::TaskTracker::new();
    let evidence = maka_agent_engine::cleanup::Evidence::default();
    let io =
        PreparationIo::new_tracked(&work_lease.store(), workers.clone(), evidence.clone()).unwrap();
    let res = resources();

    let mut seed_builder = PromptBuilder::new(io.clone(), res.clone(), &cancel)
        .await
        .unwrap();
    seed_builder
        .append(Message::user("carry media"))
        .await
        .unwrap();
    for idx in 0..128u16 {
        let mut payload = vec![b'A' + ((idx % 26) as u8); 1024];
        let tag = format!("{idx:04}");
        payload[..4].copy_from_slice(tag.as_bytes());
        let payload_b64 = String::from_utf8(payload).unwrap();
        seed_builder
            .append(Message::tool(
                format!("c-{idx}"),
                "read",
                ToolOutput::Content(vec![ContentPart::File {
                    data: FileData::Data(payload_b64),
                    media_type: "image/png".into(),
                    provider_options: None,
                }]),
            ))
            .await
            .unwrap();
    }
    let prefix = seed_builder
        .snapshot_prefix()
        .await
        .unwrap()
        .expect("media prefix snapshot");
    assert!(
        prefix.heap_bytes() > 96 * 1024,
        "prefix snapshot should include the 128 media entries"
    );
    // Leave 16 KiB free in a 256 KiB staging pool via a peer lease: initial_staging_bytes() fits
    // (proven by probe), both arenas open, and MediaCapture::from_prefix exhausts the semaphore
    // inside plan_directory with WouldBlock("staging planning capacity unavailable").
    let staging_cap = 256 * 1024;
    let tight = ModelPreparationResources::new(PreparationPolicy {
        staging_bytes: staging_cap,
        resident_bytes: 512 * 1024,
        progress_bytes: 256 * 1024,
        work_bytes: 128 * 1024,
    })
    .unwrap();
    let peer_lease = tight
        .try_reserve_staging(staging_cap - 16 * 1024)
        .unwrap()
        .expect("peer staging lease");
    let probe = PromptBuilder::new(io.clone(), tight.clone(), &cancel)
        .await
        .expect("initial_staging_bytes must fit in remaining 16 KiB staging budget");
    probe.close().await.unwrap();
    drop(probe);
    assert!(
        workers.is_empty(),
        "clean probe close must not fall back to Drop worker close"
    );

    let err = PromptBuilder::try_from_prefix(io.clone(), tight.clone(), &cancel, &prefix)
        .await
        .err()
        .expect("try_from_prefix must fail when MediaCapture::from_prefix exhausts staging budget");
    assert!(
        err.to_string()
            .contains("staging planning capacity unavailable"),
        "expected MediaCapture::from_prefix plan_directory failure after arenas opened, got: {err}"
    );
    assert!(
        workers.is_empty(),
        "failed try_from_prefix must close both arenas explicitly rather than leaking to Drop"
    );
    assert!(
        evidence.confirmed(),
        "explicit arena cleanup on failure must remain confirmed"
    );
    drop(peer_lease);
    assert!(
        tight.try_reserve_staging(staging_cap).unwrap().is_some(),
        "failed try_from_prefix leaked staging permits"
    );
    assert!(
        tight.try_retain_resident(512 * 1024).is_some(),
        "failed try_from_prefix leaked resident permits"
    );

    let ample = ModelPreparationResources::new(PreparationPolicy {
        staging_bytes: 1024 * 1024,
        resident_bytes: 1024 * 1024,
        progress_bytes: 256 * 1024,
        work_bytes: 128 * 1024,
    })
    .unwrap();
    let restored_builder = PromptBuilder::try_from_prefix(io, ample.clone(), &cancel, &prefix)
        .await
        .unwrap()
        .expect("try_from_prefix succeeds with ample budget");
    restored_builder.close().await.unwrap();
    drop(restored_builder);
    assert!(
        workers.is_empty(),
        "PromptBuilder::close must close both arenas explicitly without Drop fallback"
    );
    assert!(evidence.confirmed());
    assert!(
        ample.try_reserve_staging(1024 * 1024).unwrap().is_some(),
        "PromptBuilder::close must release staging permits from both arenas"
    );
    assert!(
        ample.try_retain_resident(1024 * 1024).is_some(),
        "PromptBuilder::close must release resident permits from both arenas"
    );
    work_lease.finish();
}

async fn collect_texts_and_images(
    prompt: &maka_agent_engine::prepared_prompt::PreparedPrompt,
    resources: &ModelPreparationResources,
) -> (Vec<String>, Vec<Vec<u8>>) {
    use maka_agent_facts::model::prompt_source::source::text;

    let recipes = prompt.recipes().expect("canonical prompt has recipes");
    let work = resources.acquire_work().await.unwrap();
    let budget = work.budget();
    let mut cursor = recipes.open(0);
    let mut texts = Vec::new();
    let mut images = Vec::new();
    while let Some(msg) = cursor.next().await.unwrap() {
        let parts = match msg {
            MessageRecipe::User { content, .. } => vec![content],
            MessageRecipe::Tool { content, .. } => {
                let mut results = content.open(0);
                let mut out = Vec::new();
                while let Some(res) = results.next().await.unwrap() {
                    if let ToolOutputRecipe::Content(parts) = res.output {
                        out.push(parts);
                    }
                }
                out
            }
            _ => Vec::new(),
        };
        for list in parts {
            let mut pc = list.open(0);
            while let Some(part) = pc.next().await.unwrap() {
                match part {
                    ContentRecipe::Text { text, .. } => {
                        let mut bc = text::cursor(text, budget.clone());
                        let mut buf = budget.allocate(4096).await.unwrap();
                        let mut raw = Vec::new();
                        loop {
                            let read = bc.read_chunk(buf).await.unwrap();
                            raw.extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
                            buf = read.buffer;
                            if read.eof {
                                break;
                            }
                        }
                        texts.push(String::from_utf8(raw).unwrap());
                    }
                    ContentRecipe::Media { media, .. } => {
                        let mut bc = media.bytes.open(budget.clone());
                        let mut buf = budget.allocate(4096).await.unwrap();
                        let mut raw = Vec::new();
                        loop {
                            let read = bc.read_chunk(buf).await.unwrap();
                            raw.extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
                            buf = read.buffer;
                            if read.eof {
                                break;
                            }
                        }
                        images.push(raw);
                    }
                }
            }
        }
    }
    (texts, images)
}

#[tokio::test]
async fn cell_notification_unreadable_png_and_avif_degrade_in_prepared_prompt_while_user_images_still_fail()
 {
    const TRUNCATED_2048X64_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAACAAAAABACAIAAAABcgBs";
    const AVIF_1X1_B64: &str = "AAAAGGZ0eXBhdmlmAAAAAGF2aWZtaWYxAAAAMG1ldGEAAAAAAAAAJOppcnAAAAAcaXBjbxAAABRpc3BlAAAAAAAAAAEAAAAB";

    let temp = tempfile::tempdir().unwrap();
    let ns = RootNamespaces {
        ownership: temp.path().join("owners"),
        control: temp.path().join("control"),
    };
    let owner_root = Arc::new(RootOwner::create(&temp.path().join("root"), &ns).unwrap());
    let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    let root = Arc::new(RootStore::open(owner_root, &catalog).await.unwrap());
    let session = root
        .create_session("cell-degrade-test", "fp-3", &json!({}), 1)
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    let (work_lease, _effects) = session
        .work_scope(None)
        .await
        .unwrap()
        .accept(cancel.clone());
    let io = PreparationIo::new(&work_lease.store()).unwrap();
    let res = resources();
    let prov = provider();
    let opts = json!({});
    let settings = PromptSettings {
        operation: ModelOperation::Inference,
        codex: None,
        language: Language::EN,
        provider: &prov,
        options: &opts,
        context_window: None,
        tool_choice: maka_model::ToolChoiceMode::Auto,
    };
    let sys = Arc::new(String::from("sys"));
    let cell_label = maka_agent_facts::i18n::history::cell_async_notification_label(Language::EN);

    // 1. Structured cell notification with a 2048x64 IHDR-only PNG (fails decode during resize) + valid PNG.
    let mut cell_png_builder = PromptBuilder::new(io.clone(), res.clone(), &cancel)
        .await
        .unwrap();
    cell_png_builder
        .append_cell_message(Message::User {
            content: vec![
                ContentPart::text(format!(
                    "{cell_label}\n{{\"cell\":\"c1\",\"state\":\"completed\"}}"
                )),
                ContentPart::text("keep-text"),
                ContentPart::File {
                    data: FileData::Data(TRUNCATED_2048X64_PNG_B64.into()),
                    media_type: "image/png".into(),
                    provider_options: None,
                },
                ContentPart::File {
                    data: FileData::Data(PNG_A_B64.into()),
                    media_type: "image/png".into(),
                    provider_options: None,
                },
            ],
            provider_options: None,
        })
        .await
        .unwrap();
    let (mut cell_png_prompt, _) =
        prepare_dispatch_prompt(cell_png_builder, &settings, &cancel, sys.clone())
            .await
            .unwrap();
    prepare_wire(&settings, &mut cell_png_prompt, &[], None, &cancel)
        .await
        .expect("cell notification broken PNG must degrade instead of failing Run");
    let (texts, images) = collect_texts_and_images(&cell_png_prompt, &res).await;
    assert!(texts.iter().any(|t| t == "keep-text"));
    assert!(
        texts
            .iter()
            .any(|t| t.contains("Omitted unreadable image (image/png)"))
    );
    assert_eq!(images.len(), 1);
    cell_png_prompt.close().await.unwrap();

    // 2. Structured cell notification with a Host-ref-style AVIF (rejected during probe) + valid PNG.
    let mut cell_avif_builder = PromptBuilder::new(io.clone(), res.clone(), &cancel)
        .await
        .unwrap();
    cell_avif_builder
        .append_cell_message(Message::User {
            content: vec![
                ContentPart::text(format!(
                    "{cell_label}\n{{\"cell\":\"c2\",\"state\":\"completed\"}}"
                )),
                ContentPart::text("keep-avif-sibling"),
                ContentPart::File {
                    data: FileData::Data(AVIF_1X1_B64.into()),
                    media_type: "image/avif".into(),
                    provider_options: None,
                },
                ContentPart::File {
                    data: FileData::Data(PNG_B_B64.into()),
                    media_type: "image/png".into(),
                    provider_options: None,
                },
            ],
            provider_options: None,
        })
        .await
        .unwrap();
    let (mut cell_avif_prompt, _) =
        prepare_dispatch_prompt(cell_avif_builder, &settings, &cancel, sys.clone())
            .await
            .unwrap();
    prepare_wire(&settings, &mut cell_avif_prompt, &[], None, &cancel)
        .await
        .expect("cell notification AVIF must degrade instead of failing Run");
    let (texts, images) = collect_texts_and_images(&cell_avif_prompt, &res).await;
    assert!(texts.iter().any(|t| t == "keep-avif-sibling"));
    assert!(
        texts
            .iter()
            .any(|t| t.contains("Omitted unreadable image (image/avif)"))
    );
    assert_eq!(images.len(), 1);
    cell_avif_prompt.close().await.unwrap();

    // 3. Direct user messages with the exact same cell label prefix + broken PNG or AVIF still fail with InvalidImage.
    let mut user_png_builder = PromptBuilder::new(io.clone(), res.clone(), &cancel)
        .await
        .unwrap();
    user_png_builder
        .append(Message::User {
            content: vec![
                ContentPart::text(format!(
                    "{cell_label}\nuser pasted a cell log with a broken png"
                )),
                ContentPart::File {
                    data: FileData::Data(TRUNCATED_2048X64_PNG_B64.into()),
                    media_type: "image/png".into(),
                    provider_options: None,
                },
            ],
            provider_options: None,
        })
        .await
        .unwrap();
    let (mut user_png_prompt, _) =
        prepare_dispatch_prompt(user_png_builder, &settings, &cancel, sys.clone())
            .await
            .unwrap();
    let err = prepare_wire(&settings, &mut user_png_prompt, &[], None, &cancel)
        .await
        .expect_err("direct user broken PNG must still fail with InvalidImage");
    assert!(matches!(err, RunError::InvalidImage(_)), "got: {err:?}");
    user_png_prompt.close().await.unwrap();

    let mut user_avif_builder = PromptBuilder::new(io, res, &cancel).await.unwrap();
    user_avif_builder
        .append(Message::User {
            content: vec![
                ContentPart::text(format!("{cell_label}\nuser pasted a cell log with an avif")),
                ContentPart::File {
                    data: FileData::Data(AVIF_1X1_B64.into()),
                    media_type: "image/avif".into(),
                    provider_options: None,
                },
            ],
            provider_options: None,
        })
        .await
        .unwrap();
    let err = prepare_dispatch_prompt(user_avif_builder, &settings, &cancel, sys)
        .await
        .err()
        .expect("direct user AVIF must still fail with InvalidImage");
    assert!(matches!(err, RunError::InvalidImage(_)), "got: {err:?}");

    work_lease.finish();
}

#[tokio::test]
async fn summary_compaction_preserves_degradable_media_provenance() {
    const TRUNCATED_2048X64_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAACAAAAABACAIAAAABcgBs";
    const AVIF_1X1_B64: &str = "AAAAGGZ0eXBhdmlmAAAAAGF2aWZtaWYxAAAAMG1ldGEAAAAAAAAAJOppcnAAAAAcaXBjbxAAABRpc3BlAAAAAAAAAAEAAAAB";

    let temp = tempfile::tempdir().unwrap();
    let ns = RootNamespaces {
        ownership: temp.path().join("owners"),
        control: temp.path().join("control"),
    };
    let owner_root = Arc::new(RootOwner::create(&temp.path().join("root"), &ns).unwrap());
    let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    let root = Arc::new(RootStore::open(owner_root, &catalog).await.unwrap());
    let session = root
        .create_session("summary-degrade-test", "fp-4", &json!({}), 1)
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    let (work_lease, _effects) = session
        .work_scope(None)
        .await
        .unwrap()
        .accept(cancel.clone());
    let io = PreparationIo::new(&work_lease.store()).unwrap();
    let res = resources();
    let prov = provider();
    let opts = json!({});
    let settings = PromptSettings {
        operation: ModelOperation::Inference,
        codex: None,
        language: Language::EN,
        provider: &prov,
        options: &opts,
        context_window: None,
        tool_choice: maka_model::ToolChoiceMode::Auto,
    };
    let cell_label = maka_agent_facts::i18n::history::cell_async_notification_label(Language::EN);
    let filler = "x".repeat(40_000);

    // 1. Summary-fitted prompt retaining broken Cell + Tool images alongside a valid image must degrade only the unreadable ones.
    let mut builder = PromptBuilder::new(io.clone(), res.clone(), &cancel)
        .await
        .unwrap();
    builder.append(Message::user(filler.clone())).await.unwrap();
    builder
        .append_cell_message(Message::User {
            content: vec![
                ContentPart::text(format!(
                    "{cell_label}\n{{\"cell\":\"c-sum\",\"state\":\"completed\"}}"
                )),
                ContentPart::File {
                    data: FileData::Data(TRUNCATED_2048X64_PNG_B64.into()),
                    media_type: "image/png".into(),
                    provider_options: None,
                },
            ],
            provider_options: None,
        })
        .await
        .unwrap();
    builder
        .append(Message::tool(
            "t-sum",
            "read",
            ToolOutput::Content(vec![
                ContentPart::File {
                    data: FileData::Data(AVIF_1X1_B64.into()),
                    media_type: "image/avif".into(),
                    provider_options: None,
                },
                ContentPart::File {
                    data: FileData::Data(PNG_A_B64.into()),
                    media_type: "image/png".into(),
                    provider_options: None,
                },
            ]),
        ))
        .await
        .unwrap();
    let raw_prompt = builder.finish().await.unwrap();
    let mut fitted = maka_agent_engine::context_input::fit_prepared_summary(
        &raw_prompt,
        6_000,
        Language::EN,
        &cancel,
    )
    .await
    .unwrap();
    fitted.prepare_media(&prov, &cancel).await.unwrap();
    prepare_wire(&settings, &mut fitted, &[], None, &cancel)
        .await
        .expect("compacted Cell/Tool broken images must degrade instead of killing Run");
    let (texts, images) = collect_texts_and_images(&fitted, &res).await;
    assert!(
        texts
            .iter()
            .any(|t| t.contains("Omitted unreadable image (image/png)"))
    );
    assert!(
        texts
            .iter()
            .any(|t| t.contains("Omitted unreadable image (image/avif)"))
    );
    assert_eq!(images.len(), 1);
    fitted.close().await.unwrap();
    raw_prompt.close().await.unwrap();

    // 2. Summary-fitted prompt retaining a broken direct-user image must still fail with InvalidImage.
    let mut user_builder = PromptBuilder::new(io, res, &cancel).await.unwrap();
    user_builder.append(Message::user(filler)).await.unwrap();
    user_builder
        .append(Message::User {
            content: vec![
                ContentPart::text("direct user broken image"),
                ContentPart::File {
                    data: FileData::Data(TRUNCATED_2048X64_PNG_B64.into()),
                    media_type: "image/png".into(),
                    provider_options: None,
                },
            ],
            provider_options: None,
        })
        .await
        .unwrap();
    let raw_user = user_builder.finish().await.unwrap();
    let mut fitted_user = maka_agent_engine::context_input::fit_prepared_summary(
        &raw_user,
        6_000,
        Language::EN,
        &cancel,
    )
    .await
    .unwrap();
    fitted_user.prepare_media(&prov, &cancel).await.unwrap();
    let err = prepare_wire(&settings, &mut fitted_user, &[], None, &cancel)
        .await
        .expect_err("compacted direct-user broken PNG must still fail with InvalidImage");
    assert!(matches!(err, RunError::InvalidImage(_)), "got: {err:?}");
    fitted_user.close().await.unwrap();
    raw_user.close().await.unwrap();

    work_lease.finish();
}

#[tokio::test]
async fn builtin_local_prepare_wire_and_request_succeeds_end_to_end() {
    let temp = tempfile::tempdir().unwrap();
    let ns = RootNamespaces {
        ownership: temp.path().join("owners"),
        control: temp.path().join("control"),
    };
    let owner_root = Arc::new(RootOwner::create(&temp.path().join("root"), &ns).unwrap());
    let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    let root = Arc::new(RootStore::open(owner_root, &catalog).await.unwrap());
    let session = root
        .create_session("builtin-local-wire-test", "fp-local", &json!({}), 1)
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    let (work_lease, _effects) = session
        .work_scope(None)
        .await
        .unwrap()
        .accept(cancel.clone());
    let io = PreparationIo::new(&work_lease.store()).unwrap();
    let res = resources();

    let mut prov = provider();
    prov.kind = ProviderKind::BuiltinLocal;
    prov.adapter = Some("builtin-local".into());
    prov.model = "qwen3-0.6b-q4km".into();
    prov.base_url = "http://127.0.0.1/maka-builtin-local".into();
    prov.auth = ProviderAuth::RequestHeaders(Default::default());

    let opts = json!({ "builtinLocal": { "disableThinking": true } });
    let settings = PromptSettings {
        operation: ModelOperation::Inference,
        codex: None,
        language: Language::EN,
        provider: &prov,
        options: &opts,
        context_window: Some(32_768),
        tool_choice: maka_model::ToolChoiceMode::Auto,
    };

    let mut builder = PromptBuilder::new(io.clone(), res.clone(), &cancel)
        .await
        .unwrap();
    builder
        .append(Message::user("hello local wire"))
        .await
        .unwrap();
    let sys = Arc::new(String::from("You are a concise local assistant."));
    let (mut prepared, _) = prepare_dispatch_prompt(builder, &settings, &cancel, sys)
        .await
        .unwrap();

    // Exercises WireEncoding::new -> chat_options -> count_prompt -> prepare_wire for BuiltinLocal.
    prepare_wire(&settings, &mut prepared, &[], None, &cancel)
        .await
        .expect("prepare_wire must succeed for ProviderKind::BuiltinLocal");

    let logical = prepared.model();
    assert!(
        logical.recipes().is_some(),
        "PromptBuilder must produce a frozen recipe-backed Prompt::from_recipes"
    );
    assert!(
        logical
            .wire(maka_model::prompt::WireFormat::ChatCompletions)
            .is_some(),
        "BuiltinLocal must populate ChatCompletions wire projection"
    );

    // Execute the exact PromptBuilder-produced Prompt::from_recipes() end-to-end through
    // ModelExecutor -> BuiltinLocal adapter -> Candle Qwen3 GGUF -> ModelEvent::Finished.
    let models_root = temp.path().join("builtin-models");
    let rel = maka_model::local::relative_gguf_path_for_model(&prov.model)
        .expect("known builtin local model path");
    write_minimal_synthetic_qwen3_gguf(&models_root.join(rel));

    let runtime = maka_model::local::LocalModelRuntime::with_root_and_ttl(
        &models_root,
        std::time::Duration::from_secs(30),
        true,
    );
    let executor = maka_model::ModelExecutor::new(std::time::Duration::from_secs(10))
        .expect("executor")
        .with_local_runtime(runtime);

    let request = maka_model::ModelRequest {
        operation: ModelOperation::Inference,
        language: Language::EN,
        provider: prov.clone(),
        prompt: logical.clone(),
        tools: Vec::new(),
        tool_choice: maka_model::ToolChoiceMode::Auto,
        provider_options: opts.clone(),
        max_output_tokens: Some(4),
    };

    let mut stream = executor
        .stream(request, CancellationToken::new())
        .await
        .expect("BuiltinLocal stream must open from Prompt::from_recipes()");
    let mut saw_delta = false;
    let mut saw_finished = false;
    while let Some(item) = stream.next().await {
        let emission = item.expect("Prompt::from_recipes stream event must succeed");
        match emission.event {
            maka_model::ModelEvent::PartDelta { text, .. } if !text.is_empty() => {
                saw_delta = true;
            }
            maka_model::ModelEvent::Finished { usage, .. } => {
                assert!(usage.input_tokens.unwrap_or(0) > 0);
                assert_eq!(usage.output_tokens, Some(4));
                saw_finished = true;
            }
            _ => {}
        }
    }
    stream.cancel_and_wait().await.expect("stream cleanup");
    assert!(
        saw_delta,
        "expected streaming PartDelta from Prompt::from_recipes"
    );
    assert!(
        saw_finished,
        "expected terminal ModelEvent::Finished from Prompt::from_recipes"
    );

    prepared.close().await.unwrap();
    work_lease.finish();
}

/// Write a tiny (~12 KB) synthetic GGUF v3 Qwen3 fixture for end-to-end PromptBuilder ->
/// ModelExecutor -> BuiltinLocal adapter testing without downloading multi-GB weights.
fn write_minimal_synthetic_qwen3_gguf(path: &std::path::Path) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create gguf dir");
    }
    const HIDDEN: usize = 8;
    const FFN: usize = 16;
    const Q_HEADS: usize = 2;
    const KV_HEADS: usize = 1;
    const HEAD_DIM: usize = 4;
    const VOCAB: usize = 16;

    let vocab = [
        "hello",
        "Ġworld",
        "!",
        "Ċ",
        "Ġ",
        "a",
        "b",
        "ok",
        "local",
        "wire",
        "You",
        "are",
        "<|im_start|>",
        "<|im_end|>",
        "<think>",
        "</think>",
    ];

    fn push_str(buf: &mut Vec<u8>, s: &str) {
        buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
    }
    fn push_kv_u32(buf: &mut Vec<u8>, k: &str, v: u32) {
        push_str(buf, k);
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&v.to_le_bytes());
    }
    fn push_kv_f32(buf: &mut Vec<u8>, k: &str, v: f32) {
        push_str(buf, k);
        buf.extend_from_slice(&6u32.to_le_bytes());
        buf.extend_from_slice(&v.to_le_bytes());
    }
    fn push_kv_str(buf: &mut Vec<u8>, k: &str, v: &str) {
        push_str(buf, k);
        buf.extend_from_slice(&8u32.to_le_bytes());
        push_str(buf, v);
    }
    fn push_kv_str_arr(buf: &mut Vec<u8>, k: &str, vals: &[&str]) {
        push_str(buf, k);
        buf.extend_from_slice(&9u32.to_le_bytes());
        buf.extend_from_slice(&8u32.to_le_bytes());
        buf.extend_from_slice(&(vals.len() as u64).to_le_bytes());
        for s in vals {
            push_str(buf, s);
        }
    }

    let ones = |n: usize| vec![1.0f32; n];
    let small = |n: usize, v: f32| vec![v; n];
    let mut out_w = vec![0.0f32; VOCAB * HIDDEN];
    for c in 0..HIDDEN {
        out_w[HIDDEN + c] = 5.0; // strongly favor token 1 ("Ġworld")
    }
    let tensors: Vec<(&str, Vec<u64>, Vec<f32>)> = vec![
        (
            "token_embd.weight",
            vec![HIDDEN as u64, VOCAB as u64],
            small(VOCAB * HIDDEN, 0.2),
        ),
        ("output.weight", vec![HIDDEN as u64, VOCAB as u64], out_w),
        ("output_norm.weight", vec![HIDDEN as u64], ones(HIDDEN)),
        ("blk.0.attn_norm.weight", vec![HIDDEN as u64], ones(HIDDEN)),
        (
            "blk.0.attn_q.weight",
            vec![HIDDEN as u64, (Q_HEADS * HEAD_DIM) as u64],
            small(HIDDEN * Q_HEADS * HEAD_DIM, 0.05),
        ),
        (
            "blk.0.attn_k.weight",
            vec![HIDDEN as u64, (KV_HEADS * HEAD_DIM) as u64],
            small(HIDDEN * KV_HEADS * HEAD_DIM, 0.05),
        ),
        (
            "blk.0.attn_v.weight",
            vec![HIDDEN as u64, (KV_HEADS * HEAD_DIM) as u64],
            small(HIDDEN * KV_HEADS * HEAD_DIM, 0.05),
        ),
        (
            "blk.0.attn_output.weight",
            vec![(Q_HEADS * HEAD_DIM) as u64, HIDDEN as u64],
            small(HIDDEN * Q_HEADS * HEAD_DIM, 0.05),
        ),
        (
            "blk.0.attn_q_norm.weight",
            vec![HEAD_DIM as u64],
            ones(HEAD_DIM),
        ),
        (
            "blk.0.attn_k_norm.weight",
            vec![HEAD_DIM as u64],
            ones(HEAD_DIM),
        ),
        ("blk.0.ffn_norm.weight", vec![HIDDEN as u64], ones(HIDDEN)),
        (
            "blk.0.ffn_gate.weight",
            vec![HIDDEN as u64, FFN as u64],
            small(HIDDEN * FFN, 0.05),
        ),
        (
            "blk.0.ffn_up.weight",
            vec![HIDDEN as u64, FFN as u64],
            small(HIDDEN * FFN, 0.05),
        ),
        (
            "blk.0.ffn_down.weight",
            vec![FFN as u64, HIDDEN as u64],
            small(FFN * HIDDEN, 0.05),
        ),
    ];

    let mut buf = Vec::new();
    buf.extend_from_slice(b"GGUF");
    buf.extend_from_slice(&3u32.to_le_bytes());
    buf.extend_from_slice(&(tensors.len() as u64).to_le_bytes());
    buf.extend_from_slice(&11u64.to_le_bytes());

    push_kv_str(&mut buf, "general.architecture", "qwen3");
    push_kv_u32(&mut buf, "qwen3.block_count", 1);
    push_kv_u32(&mut buf, "qwen3.embedding_length", HIDDEN as u32);
    push_kv_u32(&mut buf, "qwen3.attention.head_count", Q_HEADS as u32);
    push_kv_u32(&mut buf, "qwen3.attention.head_count_kv", KV_HEADS as u32);
    push_kv_u32(&mut buf, "qwen3.attention.key_length", HEAD_DIM as u32);
    push_kv_u32(&mut buf, "qwen3.context_length", 128);
    push_kv_f32(&mut buf, "qwen3.rope.freq_base", 1_000_000.0);
    push_kv_f32(&mut buf, "qwen3.attention.layer_norm_rms_epsilon", 1e-6);
    push_kv_u32(&mut buf, "tokenizer.ggml.eos_token_id", 13);
    push_kv_str_arr(&mut buf, "tokenizer.ggml.tokens", &vocab);

    let mut data_block = Vec::new();
    for (name, dims, values) in &tensors {
        while data_block.len() % 32 != 0 {
            data_block.push(0);
        }
        let offset = data_block.len() as u64;
        push_str(&mut buf, name);
        buf.extend_from_slice(&(dims.len() as u32).to_le_bytes());
        for d in dims {
            buf.extend_from_slice(&d.to_le_bytes());
        }
        buf.extend_from_slice(&0u32.to_le_bytes()); // F32
        buf.extend_from_slice(&offset.to_le_bytes());
        for v in values {
            data_block.extend_from_slice(&v.to_le_bytes());
        }
    }
    while buf.len() % 32 != 0 {
        buf.push(0);
    }
    buf.extend_from_slice(&data_block);
    std::fs::write(path, buf).expect("write synthetic gguf");
}
