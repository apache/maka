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

//! Append complete compacted material from its original bound source.
use super::*;
use maka_agent_engine::ports::CompactionAdoption;
use maka_agent_facts::context::{
    CheckpointContent, CompactedContext, RequestContextEvidence, codex_replay_allowed,
};
use maka_agent_facts::language::Language;
use maka_model::prompt::AssistantPart;
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::owner) struct CoveredPrefix {
    message_count: usize,
    digest: String,
}
impl CoveredPrefix {
    async fn read(
        prompt: &maka_agent_engine::prepared_prompt::PreparedPrompt,
        limit: Option<usize>,
    ) -> Result<(Self, usize), RunError> {
        use maka_agent_facts::model::prompt_source::source::MessageRole;
        let directory = prompt
            .recipes()
            .ok_or_else(|| unsupported("compaction-covered-directory"))?;
        let mut cursor = directory.open_metadata(0);
        let mut hash = Sha256::new();
        hash.update(b"maka.compaction-covered-prefix.v1\0");
        let mut count = 0;
        let mut end = 0;
        while let Some(message) = cursor.next().await? {
            if message.role == MessageRole::System || message.is_pinned_memory {
                continue;
            }
            hash.update((message.logical_identity.len() as u64).to_le_bytes());
            hash.update(message.logical_identity.as_bytes());
            count += 1;
            end = message.message_index + 1;
            if limit == Some(count) {
                break;
            }
        }
        Ok((
            Self {
                message_count: count,
                digest: format!("sha256:{}", hex::encode(hash.finalize())),
            },
            end,
        ))
    }
    pub(in crate::owner) async fn capture(
        prompt: &maka_agent_engine::prepared_prompt::PreparedPrompt,
    ) -> Result<Self, RunError> {
        let (covered, _) = Self::read(prompt, None).await?;
        if covered.message_count == 0 {
            return Err(RunError::CompactionFailed(
                "compaction has no original logical messages".into(),
            ));
        }
        Ok(covered)
    }
    async fn matching_tail_start(
        &self,
        prompt: &maka_agent_engine::prepared_prompt::PreparedPrompt,
    ) -> Result<Option<usize>, RunError> {
        if self.message_count == 0
            || !maka_agent_facts::archive::valid_projection_digest(&self.digest)
        {
            return Err(RunError::InvalidInput(
                "invalid original compaction coverage".into(),
            ));
        }
        let (actual, end) = Self::read(prompt, Some(self.message_count)).await?;
        Ok((actual == *self).then_some(end))
    }
}

impl DriverModel {
    async fn compaction_tail_start(
        &self,
        reader: &HistorySource<'_>,
        main: &maka_agent_engine::prepared_prompt::PreparedPrompt,
        main_input: &FrozenInput,
        summary_run: RunId,
        summary: &RequestSpec,
        summary_input: &FrozenInput,
    ) -> Result<Option<usize>, RunError> {
        use maka_agent_facts::model::prompt_source::source::MessageRole;

        if !summary_input
            .accepted
            .same_execution_route(&main_input.accepted)
            || summary_input.route_identity != main_input.route_identity
            || !same_adapter(&summary_input.adapter, &main_input.adapter)
        {
            return Err(RunError::CompactionMismatch);
        }
        let covered = summary_input
            .covered_prefix
            .as_ref()
            .ok_or_else(|| unsupported("compaction-covered-prefix"))?;
        if let Some(end) = covered.matching_tail_start(main).await? {
            return Ok(Some(end));
        }
        // Media projection preserves original metadata until the prompt is
        // frozen. Compare the actual fitted Summary prefix in that case.
        let frozen = self
            .restore_frozen(reader, summary_run, summary, summary_input)
            .await?;
        let result = async {
            let (original, end) = CoveredPrefix::read(&frozen, Some(covered.message_count)).await?;
            if original.message_count != covered.message_count {
                return Ok(None);
            }
            let directory = frozen
                .recipes()
                .ok_or_else(|| unsupported("compaction-covered-directory"))?;
            let mut suffix = directory.open_metadata(end);
            // Text Summary appends one user-role instruction. It cannot
            // count as a source message even if the same text occurs in Main.
            if summary_input.operation != ModelOperation::CodexCompaction
                && suffix.next().await?.map(|message| message.role) != Some(MessageRole::User)
            {
                return Ok(None);
            }
            if suffix.next().await?.is_some() {
                return Ok(None);
            }
            original.matching_tail_start(main).await
        }
        .await;
        match frozen.close().await {
            Ok(()) => result,
            Err(close) => Err(match result {
                Ok(_) => self.cleanup.preparation_failed(close),
                Err(error) => preparation::preparation_cleanup_error(error, close),
            }),
        }
    }

    pub(in crate::owner) async fn validate_handoff_candidate(
        &self,
        view: &RunView,
        origin: maka_agent_facts::context::SummaryOrigin,
    ) -> Result<(), RunError> {
        let reader = self.history_reader(view.run).await?;
        let main = reader
            .request(
                view.run,
                view.current_step.ok_or(RunError::CompactionMismatch)?,
            )
            .await?;
        let main_input = self.frozen_input(&reader, view.run, &main).await?;
        let attempt = self.state.model_attempt(origin.run, origin.attempt).await?;
        let summary = reader.request(origin.run, attempt.step).await?;
        if !reader
            .can_replay_memory(summary.memory_replay, origin.run, view.run)
            .await?
        {
            return Err(RunError::CompactionMismatch);
        }
        let summary_input = self.frozen_input(&reader, origin.run, &summary).await?;
        let prompt = self
            .restore_frozen(&reader, view.run, &main, &main_input)
            .await?;
        let result = self
            .compaction_tail_start(
                &reader,
                &prompt,
                &main_input,
                origin.run,
                &summary,
                &summary_input,
            )
            .await;
        match (result, prompt.close().await) {
            (Ok(Some(_)), Ok(())) => Ok(()),
            (Ok(None), Ok(())) => Err(RunError::CompactionMismatch),
            (Err(error), Ok(())) => Err(error),
            (Ok(_), Err(close)) => Err(self.cleanup.preparation_failed(close)),
            (Err(error), Err(close)) => Err(preparation::preparation_cleanup_error(error, close)),
        }
    }

    pub(super) async fn prepare_compacted_main(
        &self,
        view: &RunView,
        summary: ModelAttemptId,
        adoption: Option<&CompactionAdoption>,
        driver: &super::super::driver::NativeDriver,
    ) -> Result<PreparedStep, RunError> {
        use maka_agent_facts::model::prompt_source::source::MessageRecipe;
        let reader = self.history_reader(view.run).await?;
        let recorded;
        let (baseline, compacted) = match adoption {
            Some(adoption) => (&adoption.baseline, &adoption.material),
            None => {
                let baseline = view.baseline.as_ref().ok_or_else(|| {
                    RunError::ReconciliationRequired("adoption has no original baseline".into())
                })?;
                recorded = reader.decode(view.run, baseline).await?;
                (baseline, &recorded)
            }
        };
        let producer = match compacted.summary_origin {
            Some(origin) if origin.attempt == summary => origin.run,
            Some(_) => {
                return Err(RunError::InvalidInput(
                    "adoption names another original Summary attempt".into(),
                ));
            }
            None => view.run,
        };
        let attempt = self.state.model_attempt(producer, summary).await?;
        let summary_request = reader.request(producer, attempt.step).await?;
        if compacted.checkpoint.summary_step_id != attempt.step {
            return Err(RunError::InvalidInput(
                "adoption names another original Summary".into(),
            ));
        }
        let summary_input = self
            .frozen_input(&reader, producer, &summary_request)
            .await?;
        let current = view
            .current_step
            .ok_or_else(|| RunError::InvalidInput("adoption lost its pending request".into()))?;
        let current_request = reader.request(view.run, current).await?;
        let current_purpose = current_request.accounting.purpose;
        // An adopted background candidate leaves the overflowed Main current;
        // the overflow's own Summary names it in its recovery link.
        let overflowed = if current_purpose == ModelPurpose::Main {
            view.current_attempt
        } else {
            summary_request
                .compaction_recovery
                .filter(|_| producer == view.run)
        };
        let mut request = if current_request.accounting.purpose == ModelPurpose::Main {
            current_request
        } else {
            let main = match summary_request.compaction_recovery {
                Some(id) => Some(self.state.model_attempt(view.run, id).await?.step),
                None => {
                    self.state
                        .compaction_fallback(view.run, attempt.step)
                        .await?
                }
            }
            .ok_or_else(|| {
                RunError::InvalidInput("adoption has no original pending Main".into())
            })?;
            reader.request(view.run, main).await?
        };
        if request.accounting.purpose != ModelPurpose::Main {
            return Err(RunError::InvalidInput(
                "adoption selected a non-Main request".into(),
            ));
        }
        let mut frozen = self.frozen_input(&reader, view.run, &request).await?;
        if frozen.accepted != self.source.accepted {
            return Err(unsupported("adopted-main-model-changed"));
        }
        let model = self.source.capture().await?;
        let adapter = self.executor.binding(&model.provider)?;
        if !same_adapter(adapter.source(), &frozen.adapter)
            || preparation::route_identity(&model.provider)? != frozen.route_identity
        {
            return Err(unsupported("adopted-main-route-changed"));
        }
        if !reader
            .can_replay_memory(compacted.memory_replay, producer, view.run)
            .await?
        {
            return Err(RunError::CompactionMismatch);
        }
        if let Some(native) = &compacted.native {
            let main_context: RequestContextEvidence =
                reader.decode(view.run, &request.provenance).await?;
            let compatible = main_context
                .model_context
                .and_then(|context| context.codex)
                .is_some_and(|target| {
                    codex_replay_allowed(
                        request.accounting.model_id == summary_request.accounting.model_id,
                        native
                            .producer
                            .compatibility
                            .as_ref()
                            .zip(target.compatibility.as_ref())
                            .map(|(old, new)| old.comp_hash == new.comp_hash),
                        frozen.operation,
                    )
                });
            if !compatible {
                return Err(RunError::CompactionMismatch);
            }
        }
        let capture: RequestSource = reader.decode(view.run, &request.source_capture).await?;
        let checkpoint = if let Some(adoption) = adoption {
            adoption.checkpoint.to_string()
        } else {
            let mut after = if producer == view.run {
                let summary_capture: RequestSource = reader
                    .decode(producer, &summary_request.source_capture)
                    .await?;
                summary_capture.current_revision
            } else {
                0
            };
            let mut checkpoint = None;
            while after < view.revision {
                let page = self.state.history(view.run, after, 256).await?;
                if page.is_empty() {
                    break;
                }
                for fact in page {
                    if fact.revision > view.revision {
                        break;
                    }
                    after = fact.revision;
                    if matches!(&fact.fact,Fact::ContextCompacted{baseline:original} if original==baseline)
                    {
                        checkpoint = Some(fact.id.to_string());
                    }
                }
            }
            checkpoint.ok_or_else(|| {
                RunError::ReconciliationRequired(
                    "adoption lost its original checkpoint fact".into(),
                )
            })?
        };
        let original = self
            .restore_frozen(&reader, view.run, &request, &frozen)
            .await?;
        let cut_off = match overflowed {
            Some(id) => {
                let attempt = self.state.model_attempt(view.run, id).await?;
                attempt.step == request.step
                    && matches!(
                        attempt.recovery,
                        Some(AttemptRecovery::ContextOverflow {
                            observed_output: true
                        })
                    )
            }
            None => false,
        };
        let result=async{
            let start = self
                .compaction_tail_start(&reader, &original, &frozen, producer, &summary_request, &summary_input)
                .await?
                .ok_or(RunError::CompactionMismatch)?;
            let bound = driver.bind_step_tools(view, &model, adoption.is_some()).await?;
            let directory=original.recipes().ok_or_else(||unsupported("pending-main-directory"))?;
            let mut provenance:Value=reader.decode(view.run,&request.provenance).await?;
            let context = current_context(&mut provenance, &model, frozen.operation)?;
            let provider_options = request
                .composition
                .provider_options
                .clone()
                .ok_or_else(|| unsupported("frozen-main-options"))?;
            let settings=PromptSettings{operation:frozen.operation,codex:context.as_ref().and_then(|context|context.codex.as_ref()),language:frozen.language,provider:&model.provider,options:&provider_options,context_window:context.as_ref().and_then(|context|context.model_context_window),tool_choice:frozen.tool_choice};
            let definitions:Vec<_>=bound.definitions.into_iter().map(Arc::new).collect();
            let no_notifications = provenance
                .get("notifications")
                .is_none_or(|v| v.is_null() || v.as_array().is_none_or(Vec::is_empty));
            let no_compaction_request = provenance
                .get("compactionRequest")
                .is_none_or(Value::is_null);
            let rendered_dispatch = if let Some(instructions) = &frozen.instructions {
                Some(Arc::new(instructions.clone()))
            } else {
                extract_single_system_text(&directory, &self.resources).await?
            };
            let use_dispatch = rendered_dispatch.is_some()
                && frozen.operation == ModelOperation::Inference
                && matches!(
                    model.provider.kind,
                    maka_model::ProviderKind::OpenaiChatCompletions
                        | maka_model::ProviderKind::OpenaiCompatible { .. }
                        | maka_model::ProviderKind::OpenaiResponses
                        | maka_model::ProviderKind::OpenResponses(_)
                        | maka_model::ProviderKind::Anthropic
                );
            let target = ReplayTarget::new(&model, frozen.operation);
            let mut builder=preparation::PromptBuilder::new(self.preparation_io()?,self.resources.clone(),&self.cancellation).await?;
            let built=async{
                if !use_dispatch && frozen.instructions.is_none(){
                    let mut system=directory.open(0);
                    while let Some(recipe)=system.next().await?{if matches!(recipe,MessageRecipe::System{..}){builder.append_recipe(&recipe).await?;}}
                }
                self.append_pinned(&mut builder).await?;
                let summary_capture = self.append_compacted_material(&reader,view.run,compacted,target,frozen.language,&mut builder).await?;
                let mut tail=directory.open(start);
                while let Some(recipe) = tail.next().await? {
                    if recipe.is_pinned_memory() || matches!(recipe, MessageRecipe::System { .. }) {
                        continue;
                    }
                    if let Some(recipe) = target.recipe(recipe).await? {
                        builder.append_recipe(&recipe).await?;
                    }
                }
                if cut_off{builder.append(maka_model::prompt::Message::user(cut_off_note(frozen.language))).await?;}
                Ok::<RequestSource,RunError>(summary_capture)
            }.await;
            let summary_capture = match built {
                Ok(summary_capture) => summary_capture,
                Err(error) => {
                    return Err(match builder.close().await {
                        Ok(()) => error,
                        Err(close) => preparation::preparation_cleanup_error(error, close),
                    });
                }
            };
            let no_observed_on_current = current_purpose != ModelPurpose::Main
                || view
                    .current_attempt
                    .is_none_or(|id| view.attempts.get(&id).is_none_or(|a| a.observed == 0));
            let pending_prompt_prefix = if use_dispatch
                && !cut_off
                && producer == view.run
                && view.run == self.execution.run_id
                && view.terminal.is_none()
                && view.cells.is_empty()
                && view.external.is_none()
                && view.replans.is_empty()
                && request.steering.is_empty()
                && no_notifications
                && no_compaction_request
                && no_observed_on_current
                && capture.current_revision >= summary_capture.current_revision
                && !builder.has_media()
            {
                let seeded = self
                    .snapshot_compacted_prompt_prefix(
                        &reader,
                        view,
                        &model,
                        target,
                        frozen.operation,
                        baseline,
                        &checkpoint,
                        &capture,
                        summary_capture.current_revision,
                        rendered_dispatch.as_ref().expect("checked").as_str(),
                        &builder,
                    )
                    .await;
                match seeded {
                    Ok(cached) => cached,
                    Err(error) => {
                        return Err(match builder.close().await {
                            Ok(()) => error,
                            Err(close) => preparation::preparation_cleanup_error(error, close),
                        });
                    }
                }
            } else {
                None
            };
            let (mut prompt, shared_snapshot) = if use_dispatch {
                preparation::prepare_dispatch_prompt(
                    builder,
                    &settings,
                    &self.cancellation,
                    rendered_dispatch.clone().expect("checked"),
                )
                .await?
            } else {
                (
                    preparation::prepare_prompt(
                        builder,
                        &settings,
                        &self.cancellation,
                        frozen.instructions.clone().map(Arc::new),
                        ModelPurpose::Main,
                        None,
                    )
                    .await?,
                    None,
                )
            };
            let result=async{
                let reusable_wire = if let Some(snapshot) = &shared_snapshot
                    && !cut_off
                    && request.steering.is_empty()
                    && no_notifications
                    && no_compaction_request
                    && view.replans.is_empty()
                {
                    snapshot
                        .prepare_chat_wire(&mut prompt, &settings, &definitions, None, &self.cancellation)
                        .await?
                        .map(|wire| (wire, snapshot.layout().clone()))
                } else {
                    None
                };
                preparation::prepare_wire(&settings,&mut prompt,&definitions,model.main_output_limit,&self.cancellation).await?;
                let calibration=self.calibration(view,&capture,&model,Some(&checkpoint)).await?;
                let prepared=preparation::prepare_request(&settings,prompt.clone(),definitions.clone(),preparation::OutputBudget::Compute(model.main_output_limit),ModelPurpose::Main,calibration)?;
                self.check_pinned_window(&model, &prepared.context_breakdown)?;
                let snapshot=preparation::snapshot_prompt(self.preparation_io()?,self.resources.clone(),&prepared.request.prompt,&self.cancellation).await?;
                let (prompt,layout_chunks,layout_media,layout,cleanup)=snapshot.into_parts();
                let evidence=self.cleanup.clone();
                self.workers.spawn(async move{if let Err(error)=cleanup.await{evidence.observe(&error);}});
                frozen.prompt=prompt;frozen.prompt_chunks=layout_chunks.iter().map(|chunk| chunk.reference().clone()).collect();frozen.prompt_media=layout_media.iter().map(|blob| blob.reference().clone()).collect();frozen.layout=layout;frozen.covered_prefix=None;
                frozen.instructions=prepared.request.prompt.instructions().map(str::to_owned);
                frozen.normalization=prepared.request.prompt.normalization().cloned();frozen.wire=FrozenWire::capture(&prepared.request.prompt)?;
                let (body,texts)=frozen.seal()?;
                let recovery=ContentBlob::json(&FrozenRecovery{protocol:format!("{PROTOCOL}/recovery"),version:VERSION,request:body.reference().clone(),adapter:frozen.adapter.clone(),contract:original_recovery_contract(&adapter,&model.provider,&definitions,frozen.operation)})?;
                let projection=ContentBlob::json(&json!({"original":request.projection,"baseline":baseline,"checkpoint":checkpoint}))?;
                let tool_contracts = driver.tool_contracts(&bound.catalog, &definitions)?;
                let tool_contracts_blob = (!tool_contracts.is_empty())
                    .then(|| ContentBlob::json(&tool_contracts))
                    .transpose()?;
                let fields=provenance.as_object_mut().ok_or_else(||unsupported("frozen-main-provenance"))?;
                fields.insert("modelInputPolicy".into(), json!({"vision": model.supports_vision, "imageInput": model.provider.image_input}));
                fields.remove("toolContracts");
                fields.remove("notifications");
                fields.remove("recoveredCells");
                fields.remove("compactionRequest");
                fields.insert("inputDigest".into(),json!(prepared.input_digest));fields.insert("routeIdentity".into(),json!(prepared.route_identity));fields.insert("breakdown".into(),json!(prepared.context_breakdown));fields.insert("estimatedInputTokens".into(),json!(prepared.estimated_input_tokens));fields.insert("previousCheckpointId".into(),json!(checkpoint));
                let provenance=ContentBlob::json(&provenance)?;
                request.step=StepId::new();request.summary_repair_of=None;
                if producer == view.run && view.proactive_summary != Some(summary) {
                    request.compaction_recovery = Some(summary_request.compaction_recovery.unwrap_or(summary));
                }
                let mut surface: CompositionSurface = reader.decode(view.run, &request.composition.surface).await?;
                request.composition.tool_catalog_digest = maka_agent_engine::digest(&definitions)?;
                surface.tools = definitions;
                let surface_blob = ContentBlob::json(&surface)?;
                request.adjudications.clear();request.request=body.reference().clone();request.request_contents=frozen.content_refs();request.recovery_contract=recovery.reference().clone();request.provenance=provenance.reference().clone();request.tool_contracts=tool_contracts_blob.as_ref().map(|blob|blob.reference().clone());request.projection=Some(projection.reference().clone());request.effective_source_digest=projection.reference().digest.clone();request.composition.surface=surface_blob.reference().clone();request.composition.max_output_tokens=prepared.request.max_output_tokens;
                let next_wire = reusable_wire
                    .map(|(wire, wire_layout)| {
                        let scope = wire_prefix::Scope::new(
                            view,
                            &capture,
                            surface_blob.reference(),
                            tool_contracts_blob.as_ref().map(ContentBlob::reference),
                            Some(baseline),
                            Some(&checkpoint),
                            &model,
                        )?;
                        wire_prefix::StepWirePrefix::new(
                            scope,
                            wire,
                            capture.clone(),
                            &request,
                            &wire_layout,
                        )
                    })
                    .transpose()?;
                let mut contents=vec![body,recovery,projection,provenance,surface_blob];
                if let Some(blob)=tool_contracts_blob{contents.push(blob);}
                contents.extend(layout_chunks);
                contents.extend(layout_media);
                contents.extend(texts);
                Ok((contents, next_wire))
            }.await;
            drop(shared_snapshot);
            let (contents, next_wire)=match prompt.close().await{Ok(())=>result,Err(close)=>Err(match result{Ok(_)=>self.cleanup.preparation_failed(close),Err(error)=>preparation::preparation_cleanup_error(error,close)})}?;
            Ok((
                PreparedStep {
                    request,
                    contents,
                    notifications: vec![],
                    steering: None,
                    prompt: None,
                },
                bound.catalog,
                pending_prompt_prefix,
                next_wire,
            ))
        }.await;
        let (prepared, catalog, pending_prompt_prefix, next_wire) = match original.close().await {
            Ok(()) => result,
            Err(close) => Err(match result {
                Ok(_) => self.cleanup.preparation_failed(close),
                Err(error) => preparation::preparation_cleanup_error(error, close),
            }),
        }?;
        driver.install_step_tools(prepared.request.step, catalog)?;
        if let Some(cached_prompt) = pending_prompt_prefix {
            *self.replay_cache.prompt_prefix.lock().unwrap() = Some(cached_prompt);
        }
        if let Some(next_wire) = next_wire {
            let bytes = next_wire.heap_bytes();
            let cached = self.resources.retain_idle(next_wire, bytes);
            *self.replay_cache.wire.lock().unwrap() = cached;
        }
        Ok(prepared)
    }

    pub(super) async fn calibration(
        &self,
        view: &RunView,
        source: &RequestSource,
        model: &maka_agent_engine::PreparedModel,
        checkpoint: Option<&str>,
    ) -> Result<Option<maka_agent_engine::preparation::Calibration>, RunError> {
        let history = self
            .state
            .session_history(view.spec.owner.clone(), view.spec.session_id.clone());
        let sample = history
            .calibration_sample(&source.current, Some(&self.cancellation))
            .await?;
        self.calibration_from_sample(sample, model, checkpoint)
    }

    pub(super) fn calibration_from_sample(
        &self,
        sample: Option<maka_agent_state::session_history::ModelCalibrationSample>,
        model: &maka_agent_engine::PreparedModel,
        checkpoint: Option<&str>,
    ) -> Result<Option<maka_agent_engine::preparation::Calibration>, RunError> {
        let route = preparation::route_identity(&model.provider)?;
        Ok(sample.and_then(|sample| {
            maka_agent_engine::preparation::Calibration::for_route(
                sample,
                &self.source.accepted.binding,
                &model.provider.model,
                &route,
                checkpoint,
            )
        }))
    }

    pub(super) async fn checkpoint_available(
        &self,
        reader: &HistorySource<'_>,
        run: RunId,
        reference: &ContentRef,
    ) -> Result<bool, RunError> {
        // A later Run can rebuild from filtered history instead of an opaque summary.
        let context: CompactedContext = reader.decode(run, reference).await?;
        reader
            .can_replay_memory(
                context.memory_replay,
                context.summary_origin.map_or(run, |o| o.run),
                self.execution.run_id,
            )
            .await
    }
    pub(super) async fn append_compacted(
        &self,
        reader: &HistorySource<'_>,
        run: RunId,
        baseline: &ContentRef,
        target: ReplayTarget<'_>,
        language: Language,
        messages: &mut preparation::PromptBuilder,
    ) -> Result<RequestSource, RunError> {
        let body: CompactedContext = reader.decode(run, baseline).await?;
        self.append_compacted_material(reader, run, &body, target, language, messages)
            .await
    }

    async fn append_compacted_material(
        &self,
        reader: &HistorySource<'_>,
        run: RunId,
        body: &CompactedContext,
        target: ReplayTarget<'_>,
        language: Language,
        messages: &mut preparation::PromptBuilder,
    ) -> Result<RequestSource, RunError> {
        if !reader
            .can_replay_memory(
                body.memory_replay,
                body.summary_origin.map_or(run, |o| o.run),
                self.execution.run_id,
            )
            .await?
        {
            return Err(unsupported(
                "checkpoint contains memory admitted only to its original Run",
            ));
        }
        if matches!(
            &body.checkpoint.summary,
            CheckpointContent::CodexNative { .. }
        ) && body.native.is_none()
        {
            return Err(unsupported("native-compaction-item"));
        }
        body.validate().map_err(|reason| {
            RunError::InvalidInput(format!("invalid compacted context: {reason}"))
        })?;
        let producer = body.summary_origin.map_or(run, |origin| origin.run);
        let capture: RequestSource = reader.decode(producer, &body.source_capture).await?;
        if body.checkpoint.covered_through != capture.current.through_sequence
            || body.checkpoint.source_digest != capture.cut.digest
        {
            return Err(RunError::InvalidInput(
                "compacted context coverage differs from its original canonical source capture"
                    .into(),
            ));
        }
        match &body.checkpoint.summary {
            CheckpointContent::Text(text) => {
                let guidance =
                    maka_agent_facts::i18n::driver::checkpoint_snapshot_guidance(language);
                messages
                    .append(Message::user(format!("{guidance}{text}")))
                    .await?;
            }
            CheckpointContent::CodexNative { .. } => {
                let native = body
                    .native
                    .as_ref()
                    .ok_or_else(|| unsupported("native-compaction-item"))?;
                let request = reader
                    .request(producer, body.checkpoint.summary_step_id)
                    .await?;
                // The leaf carries its adopted replay basis; the checkpoint retains
                // the actual compactor's immutable producer provenance separately.
                let (model, provenance) = native.continuation.as_ref().map_or(
                    (request.accounting.model_id.as_str(), &native.producer),
                    |target| (target.model.as_str(), &target.provenance),
                );
                if !target.encrypted_allowed(model, Some(provenance)) {
                    return Err(RunError::InvalidInput(
                        "native Codex checkpoint requires compatible ChatGPT state or re-compaction".into(),
                    ));
                }
                append_observed(
                    messages,
                    Message::Assistant {
                        content: vec![AssistantPart::CodexCompaction {
                            item: native.item.item().clone(),
                        }],
                        provider_options: None,
                    },
                    maka_agent_facts::model::prompt_source::source::ReplayOrigin::observed(
                        model,
                        Some(provenance),
                    ),
                )
                .await?;
            }
        }
        Ok(capture)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Compacted adoption prefix snapshot captures the exact adopted baseline, covered cut, and replay state"
    )]
    async fn snapshot_compacted_prompt_prefix(
        &self,
        reader: &HistorySource<'_>,
        view: &RunView,
        model: &maka_agent_engine::PreparedModel,
        target: ReplayTarget<'_>,
        operation: ModelOperation,
        baseline: &ContentRef,
        checkpoint: &str,
        capture: &RequestSource,
        covered_through: u64,
        rendered_system: &str,
        builder: &preparation::PromptBuilder,
    ) -> Result<
        Option<maka_capabilities::model_preparation::ResidentCache<replay_cache::StepPromptPrefix>>,
        RunError,
    > {
        let input = self.cached_run_input(view).await?;
        if matches!(input.as_ref(), RunInput::Continuation { .. }) {
            return Ok(None);
        }
        let mut system = self.cached_spec_system(view).await?;
        resolve_input_skills(&self.state, view, &input, &mut system).await?;
        if render_system_text(system.as_ref().map(|v| v.text.as_str()), view) != rendered_system {
            return Ok(None);
        }
        let cached_recorded = self
            .replay_cache
            .prompt_prefix
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|cached| {
                cached.read(|prev| {
                    (prev.run == view.run
                        && prev.source.current_revision <= capture.current_revision)
                        .then(|| (prev.recorded.clone(), prev.source.current_revision))
                })
            })
            .flatten();
        let (base_recorded, scan_from) =
            cached_recorded.unwrap_or_else(|| (recovered::RecordedInputs::default(), 0));
        let capture_view = if capture.current_revision == view.revision {
            std::borrow::Cow::Borrowed(view)
        } else {
            let mut capped = view.clone();
            capped.revision = capture.current_revision;
            std::borrow::Cow::Owned(capped)
        };
        let recorded = if scan_from < capture.current_revision {
            self.recorded_inputs_from(
                reader,
                &capture_view,
                covered_through,
                scan_from,
                base_recorded,
                &Default::default(),
                None,
            )
            .await?
        } else {
            base_recorded
        };
        if !recorded.cells.is_empty() || !recorded.unfinished_provider_calls.is_empty() {
            return Ok(None);
        }
        let mut allowed_attempts = std::collections::BTreeSet::new();
        let mut last_emitted_attempt = None;
        let mut reasoning_seen = std::collections::BTreeSet::new();
        if covered_through < capture.current_revision {
            let mut after = covered_through;
            while after < capture.current_revision {
                let page = self.replay_history(reader, &capture_view, after).await?;
                if page.is_empty() {
                    break;
                }
                for fact in &page {
                    after = fact.revision;
                    match &fact.fact {
                        Fact::ModelAttemptPrepared { attempt, step } => {
                            if recorded.step_purposes.get(step) == Some(&ModelPurpose::Main) {
                                allowed_attempts.insert(*attempt);
                            }
                        }
                        Fact::ModelObserved { attempt, part, .. }
                            if allowed_attempts.contains(attempt) =>
                        {
                            if matches!(
                                part,
                                ModelPart::Text {
                                    text_kind: maka_agent_facts::model::TextKind::Thinking,
                                    ..
                                }
                            ) {
                                reasoning_seen.insert(*attempt);
                            } else {
                                last_emitted_attempt = Some(*attempt);
                            }
                        }
                        Fact::ModelClosed {
                            attempt,
                            outcome,
                            protocol,
                            ..
                        } if reasoning_seen.contains(attempt)
                            && *outcome == maka_agent_facts::accounting::Outcome::Success
                            && protocol.get("finishReason")
                                != Some(&json!(
                                    maka_agent_facts::model::ModelFinishReason::Length
                                )) =>
                        {
                            last_emitted_attempt = Some(*attempt);
                        }
                        _ => {}
                    }
                }
            }
        }
        if view.attempts.iter().any(|(id, a)| {
            allowed_attempts.contains(id)
                && a.closed.is_none()
                && !(a.interrupted.is_some()
                    && a.cleanup == maka_plugin_core::operation::OperationCleanup::Confirmed)
        }) || !view.tools.values().all(|t| {
            t.accepted.is_some()
                || t.prohibited_before_host.is_some()
                || matches!(t.decision, Some(ToolDecision::Rejected { .. }))
        }) {
            return Ok(None);
        }
        let Some(prompt_bytes) = builder.prefix_snapshot_bytes().await else {
            return Ok(None);
        };
        let target_digest = maka_agent_engine::digest(&(
            target.model,
            target.codex,
            &model.provider.kind,
            operation,
            false,
        ))?;
        let estimated_bytes = replay_cache::StepPromptPrefix::estimated_heap_bytes(
            prompt_bytes,
            capture,
            &view.spec.input,
            Some(baseline),
            &target_digest,
            system.as_ref(),
            Some(checkpoint),
            &recorded,
            &allowed_attempts,
        );
        let Some(reservation) = self
            .resources
            .try_reserve_idle::<replay_cache::StepPromptPrefix>(estimated_bytes)
        else {
            return Ok(None);
        };
        let Some(prompt_state) = builder.snapshot_prefix().await? else {
            return Ok(None);
        };
        let next_prefix = replay_cache::StepPromptPrefix {
            run: view.run,
            control_version: view.control_version,
            source: capture.clone(),
            input_ref: view.spec.input.clone(),
            baseline: Some(baseline.clone()),
            covered_through,
            target_digest,
            supports_vision: model.supports_vision,
            language: view.spec.language,
            system,
            previous_checkpoint_id: Some(checkpoint.to_owned()),
            recorded,
            allowed_attempts,
            last_emitted_attempt,
            prompt: prompt_state,
        };
        Ok(reservation.commit(next_prefix))
    }
}

async fn extract_single_system_text(
    directory: &Arc<dyn maka_agent_facts::model::prompt_source::source::MessageSource>,
    resources: &ModelPreparationResources,
) -> Result<Option<Arc<String>>, RunError> {
    use maka_agent_facts::model::prompt_source::source::{MessageRecipe, TextEncoding};
    let mut cursor = directory.open(0);
    let mut found = None;
    while let Some(recipe) = cursor.next().await? {
        if let MessageRecipe::System {
            content,
            provider_options,
        } = recipe
        {
            if found.is_some()
                || provider_options.is_some()
                || content.encoding() != TextEncoding::Utf8
            {
                return Ok(None);
            }
            let work = resources.acquire_work().await?;
            let budget = work.budget();
            let mut bytes_cursor = content.bytes().open(budget.clone());
            let mut buffer = budget.allocate(32 * 1024).await?;
            let mut bytes = Vec::new();
            loop {
                let read = bytes_cursor.read_chunk(buffer).await?;
                buffer = read.buffer;
                if read.bytes_read > 0 {
                    bytes.extend_from_slice(&buffer.as_ref()[..read.bytes_read]);
                }
                if read.eof {
                    break;
                }
            }
            let Ok(text) = String::from_utf8(bytes) else {
                return Ok(None);
            };
            found = Some(Arc::new(text));
        }
    }
    Ok(found)
}

fn cut_off_note(language: Language) -> &'static str {
    maka_agent_facts::i18n::driver::cut_off_note(language)
}
