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

use crate::contract::{RecallPage, RecallPassage};
use maka_agent_facts::{
    durable::RunOwner,
    tool_call::ToolRejection,
    tool_output::{DurableToolProjection, ToolOutput, ToolSuccess},
    tools::*,
};
use maka_agent_state::{
    recall::{self as indexed, RecallStore},
    session_catalog::Record,
};
use maka_assistant::recall::search;
use maka_capabilities::call::Scope;
use serde_json::Value;
use std::{future::Future, sync::Arc};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub(crate) struct Recall {
    pub(super) authority: std::sync::OnceLock<std::sync::Weak<super::Owner>>,
    pub(super) store: Arc<maka_event_log::RootStore>,
    pub(super) durable: maka_agent_state::Store,
    pub(super) owner: RunOwner,
    pub(super) prefix: String,
    pub(super) data_source: crate::contract::DataSource,
    pub(super) enabled: bool,
    pub(super) services: maka_host_runtime::application::NativeServices,
    pub(super) stop: CancellationToken,
    pub(super) workers: tokio_util::task::TaskTracker,
}
impl Recall {
    fn data(&self, call: &Scope) -> Result<maka_event_log::root_store::DataWriter, ToolError> {
        let data = if let Some(execution) = call.identity.agent() {
            let custody = call
                .work_custody()
                .ok_or_else(|| failed("Recall work custody unavailable"))?;
            self.store
                .data_writer_for_work(custody.as_ref(), &execution.session_id)
        } else {
            self.store.data_writer()
        }
        .map_err(failed)?;
        self.durable.validate_root(&data).map_err(failed)?;
        Ok(data)
    }
    fn index(&self, call: &Scope) -> Result<RecallStore, ToolError> {
        RecallStore::new(self.data(call)?, self.owner.clone(), self.prefix.clone()).map_err(failed)
    }
    fn address(anchor: &indexed::Message) -> maka_agent_facts::history::HistoryRowAddress {
        maka_agent_facts::history::HistoryRowAddress::Live {
            sequence: anchor.position.source_sequence,
            fact: anchor.fact,
            item_index: anchor.position.item_index,
        }
    }
    async fn check(&self, call: &Scope) -> Result<(), ToolError> {
        if call.cancellation.is_cancelled() || self.stop.is_cancelled() {
            return Err(failed("Recall cancelled"));
        }
        let data = self.data(call)?;
        if let Some(execution) = call.identity.agent() {
            if !self.enabled {
                return Err(failed("Recall model access is disabled"));
            }
            if !super::owns_session(&self.prefix, &execution.session_id) {
                return Err(failed("Recall Session unavailable"));
            }
            RecallStore::new(data, self.owner.clone(), self.prefix.clone())
                .map_err(failed)?
                .validate_execution(execution.clone(), &call.cancellation)
                .await
                .map_err(failed)?;
        }
        Ok(())
    }

    async fn worker<T: Send + 'static>(
        &self,
        call: &Scope,
        work: impl Future<Output = Result<T, ToolError>> + Send + 'static,
    ) -> Result<T, ToolError> {
        let mut ticket = call.resources.reserve()?;
        ticket.start();
        let worker = self.workers.spawn(async move {
            let result = work.await;
            ticket.complete(Ok(()));
            result
        });
        tokio::select! {biased;_ =call.cancellation.cancelled()=>Err(failed("Recall cancelled")),_ =self.stop.cancelled()=>Err(failed("Recall cancelled")),result=worker=>result.map_err(|e|failed(format!("Recall worker failed: {e}")))?}
    }
    async fn batch(
        self: &Arc<Self>,
        call: &Scope,
        query: &search::Query,
        before: usize,
        after: usize,
        transcript_only: bool,
    ) -> Result<indexed::Batch, ToolError> {
        self.check(call).await?;
        let index = self.index(call)?;
        let exclude = if let Some(execution) = call.identity.agent() {
            Some(index.exclusion(execution.run_id).await.map_err(failed)?)
        } else {
            None
        };
        let query = indexed::SearchQuery {
            terms: query.terms.clone(),
            limit: query.limit,
            session_id: query.session_id.clone(),
            since: query.since,
            until: query.until,
            exclude,
            transcript_only,
            tool_before: query.tool_before,
        };
        let stop = call.cancellation.child_token();
        let _guard = stop.clone().drop_guard();
        let recall = self.clone();
        let scope = call.clone();
        self.worker(call, async move {
            recall.check(&scope).await?;
            let found = match index.search(query, before, after, stop).await {
                Ok(found) => found,
                Err(maka_event_log::StoreError::SessionNotFound) => {
                    return Err(failed("Recall Session unavailable"));
                }
                Err(error) => indexed::Batch {
                    titles: vec![],
                    hits: vec![],
                    next_tool_before: None,
                    gaps: vec![format!("Conversation history unavailable: {error}")],
                },
            };
            recall.check(&scope).await?;
            Ok(found)
        })
        .await
    }
    async fn facts(
        &self,
        call: &Scope,
        query: &search::Query,
        source_session: Option<&str>,
    ) -> maka_agent_state::memory::recall::FactPage {
        self.load_facts(call, query, source_session)
            .await
            .unwrap_or_else(|reason| maka_agent_state::memory::recall::FactPage {
                gaps: vec![reason],
                ..Default::default()
            })
    }

    async fn load_facts(
        &self,
        call: &Scope,
        query: &search::Query,
        source_session: Option<&str>,
    ) -> Result<maka_agent_state::memory::recall::FactPage, String> {
        use crate::contract::MemoryScope;
        let owner = self
            .authority
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or("Memory owner unavailable")?;
        let check_access = |requested: MemoryScope| {
            let owner = owner.clone();
            async move {
                if let Some(session_id) = source_session {
                    owner
                        .memory_read_access_for_session(session_id, &requested)
                        .await
                } else {
                    owner.memory_read_access(call, &requested).await
                }
            }
        };
        check_access(MemoryScope::Personal).await?;
        let personal = owner.memory_scope(MemoryScope::Personal).await?;
        let session = source_session
            .map(str::to_owned)
            .or_else(|| call.identity.agent().map(|e| e.session_id.clone()))
            .or_else(|| query.session_id.clone());
        let mut project_gap = None;
        let project = if let Some(session_id) = session {
            let requested = MemoryScope::Project {
                session_id: session_id.clone(),
            };
            match check_access(requested.clone()).await {
                Ok(()) => match owner.memory_scope(requested).await {
                    Ok(scope) => Some((scope, session_id)),
                    Err(reason) => {
                        project_gap = Some(reason);
                        None
                    }
                },
                Err(reason) => {
                    project_gap = Some(reason);
                    None
                }
            }
        } else {
            None
        };
        let data = self.data(call).map_err(|e| e.to_string())?;
        let mut page = data
            .query(maka_agent_state::memory::recall::SearchFacts {
                personal,
                project,
                terms: query.terms.clone(),
                after: query.facts_after.unwrap_or(0),
                limit: query.limit.unwrap_or(16),
                since: query.since,
                until: query.until,
            })
            .await
            .map_err(|e| e.to_string())?;
        if let Some(reason) = project_gap {
            page.gaps.push(reason);
        }
        check_access(MemoryScope::Personal).await?;
        Ok(page)
    }

    pub async fn query(
        self: &Arc<Self>,
        mut query: search::Query,
        context: &maka_host_runtime::application::Context,
    ) -> Result<RecallPage, String> {
        const PAGE: usize = 16;
        let call = context.scope();
        query.validate()?;
        let streaming = query.limit.is_none();
        let mut facts = self.facts(call, &query, None).await;
        let scoped = query.session_id.is_some();
        let stop = call.cancellation.child_token();
        let _guard = stop.clone().drop_guard();
        let mut gaps = std::mem::take(&mut facts.gaps);
        let mut sent_titles = std::collections::HashSet::new();
        let mut sent_turns = std::collections::HashSet::new();
        if streaming {
            query.limit = Some(PAGE);
        }
        loop {
            let mut found = self
                .batch(call, &query, 0, 0, true)
                .await
                .map_err(|e| e.to_string())?;
            gaps.append(&mut found.gaps);
            let preview = streaming && query.limit == Some(PAGE);
            let more = streaming
                && (found.next_tool_before.is_some()
                    || (preview && (found.titles.len() == PAGE || found.hits.len() == PAGE)));
            if streaming {
                found
                    .titles
                    .retain(|r| sent_titles.insert(r.metadata.id.clone()));
                found.hits.retain(|h| {
                    sent_turns.insert((h.session.metadata.id.clone(), h.anchor.turn_id.clone()))
                });
            }
            let mut titles = found.titles.into_iter();
            let mut hits = found.hits.into_iter();
            loop {
                self.check(call).await.map_err(|e| e.to_string())?;
                let records = titles.by_ref().take(PAGE).collect::<Vec<_>>();
                let anchors = hits.by_ref().take(PAGE).collect::<Vec<_>>();
                let exhausted = titles.len() == 0 && hits.len() == 0;
                let last = exhausted && !more;
                let source = self.data_source.clone();
                let cancel = stop.clone();
                let (page_titles, passages, errors) = self
                    .worker(call, async move {
                        tokio::task::spawn_blocking(move || {
                            let mut errors = Vec::new();
                            let mut summary =
                                |record| match crate::service::summary_for(&source, record) {
                                    Ok(value) => Ok(Some(value)),
                                    Err(reason) if scoped => Err(failed(reason)),
                                    Err(reason) => {
                                        errors.push(reason);
                                        Ok(None)
                                    }
                                };
                            let mut page_titles = Vec::with_capacity(records.len());
                            for record in records {
                                if let Some(title) = summary(record)? {
                                    page_titles.push(title);
                                }
                            }
                            let mut passages = Vec::with_capacity(anchors.len());
                            for hit in anchors {
                                let Some(session) = summary(hit.session)? else {
                                    continue;
                                };
                                let (excerpt, highlights) = preview::excerpt(
                                    &hit.anchor.body,
                                    hit.first_match_folded_byte,
                                    &hit.matched_terms,
                                    &cancel,
                                )
                                .map_err(failed)?;
                                passages.push(RecallPassage {
                                    session,
                                    anchor_position: Self::address(&hit.anchor),
                                    anchor_message_id: hit.anchor.message_id,
                                    through: hit.cut.through_sequence,
                                    excerpt,
                                    highlights,
                                    matched_terms: hit.matched_terms,
                                });
                            }
                            Ok::<_, ToolError>((page_titles, passages, errors))
                        })
                        .await
                        .map_err(failed)?
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                gaps.extend(errors);
                if !last && page_titles.is_empty() && passages.is_empty() {
                    if exhausted {
                        break;
                    }
                    continue;
                }
                self.check(call).await.map_err(|e| e.to_string())?;
                let page = RecallPage {
                    facts: std::mem::take(&mut facts.facts),
                    next_facts_after: facts.next.take(),
                    next_tool_before: found.next_tool_before.filter(|_| last && !streaming),
                    titles: page_titles,
                    passages,
                    complete: last && gaps.is_empty() && found.next_tool_before.is_none(),
                    gaps: if last {
                        std::mem::take(&mut gaps)
                    } else {
                        Vec::new()
                    },
                };
                if last {
                    return Ok(page);
                }
                context
                    .emit(serde_json::to_value(page).map_err(|e| e.to_string())?)
                    .await?;
                if exhausted {
                    break;
                }
            }
            // The preview discarded non-winning turns. Drain the entire first window once
            // before moving the exclusive tool cursor, or those turns would disappear.
            if !preview {
                query.tool_before = found.next_tool_before;
            }
            query.limit = Some(usize::MAX);
        }
    }
    async fn search_result(
        self: &Arc<Self>,
        call: &Scope,
        query: &search::Query,
        before: usize,
        after: usize,
        source_session: Option<&str>,
    ) -> Result<search::ResultSet, ToolError> {
        let found = self.batch(call, query, before, after, false).await?;
        let stop = call.cancellation.child_token();
        let _guard = stop.clone().drop_guard();
        let passages = self
            .worker(call, async move {
                tokio::task::spawn_blocking(move || {
                    let mut passages = Vec::with_capacity(found.hits.len());
                    for mut hit in found.hits {
                        preview::tool_messages(
                            &mut hit.messages,
                            Some((&hit.anchor.message_id, hit.first_match_folded_byte)),
                            &stop,
                        )
                        .map_err(failed)?;
                        passages.push(passage(
                            hit.session,
                            Self::address(&hit.anchor),
                            hit.cut.through_sequence,
                            hit.anchor,
                            hit.messages,
                            hit.matched_terms,
                            hit.score,
                            hit.has_more_before,
                            hit.has_more_after,
                        )?);
                    }
                    Ok::<_, ToolError>(passages)
                })
                .await
                .map_err(failed)?
            })
            .await?;
        let facts = self.facts(call, query, source_session).await;
        let searched_every_session = found.gaps.is_empty() && found.next_tool_before.is_none();
        let mut gaps = found.gaps;
        gaps.extend(facts.gaps);
        Ok(search::ResultSet {
            facts: facts.facts,
            next_facts_after: facts.next,
            next_tool_before: found.next_tool_before,
            passages,
            searched_every_session,
            gaps,
        })
    }
    async fn more_result(
        self: &Arc<Self>,
        call: &Scope,
        more: search::More,
    ) -> Result<search::ResultSet, ToolError> {
        self.check(call).await?;
        let index = self.index(call)?;
        let exclude = if let Some(execution) = call.identity.agent() {
            Some(index.exclusion(execution.run_id).await.map_err(failed)?)
        } else {
            None
        };
        let stop = call.cancellation.child_token();
        let _guard = stop.clone().drop_guard();
        let recall = self.clone();
        let scope = call.clone();
        let context = self
            .worker(call, async move {
                let mut context = index
                    .context(
                        more.session_id,
                        more.anchor_message_id,
                        maka_agent_state::recall::ContextWindow {
                            before: more.before.unwrap_or(8),
                            after: more.after.unwrap_or(8),
                        },
                        None,
                        exclude,
                        stop.clone(),
                    )
                    .await
                    .map_err(failed)?;
                recall.check(&scope).await?;
                tokio::task::spawn_blocking(move || {
                    preview::tool_messages(&mut context.messages, None, &stop).map_err(failed)?;
                    Ok(context)
                })
                .await
                .map_err(failed)?
            })
            .await?;
        let address = Self::address(&context.anchor);
        Ok(search::ResultSet {
            facts: vec![],
            next_facts_after: None,
            next_tool_before: None,
            passages: vec![passage(
                context.session,
                address,
                context.cut.through_sequence,
                context.anchor,
                context.messages,
                vec![],
                0.0,
                context.has_more_before,
                context.has_more_after,
            )?],
            searched_every_session: true,
            gaps: vec![],
        })
    }
    pub fn tools(self: &Arc<Self>) -> Vec<ToolRegistration> {
        search::definitions()
            .into_iter()
            .map(|(name, description, input_schema)| ToolRegistration {
                definition: ToolDefinition {
                    provider: None,
                    name: name.into(),
                    description: description.into(),
                    input_schema,
                    output_schema: None,
                    freeform: None,
                },
                nesting: ToolNesting::Nestable,
                semantics: ToolSemantics::Parallel,
                handler: ToolHandler::Prepared(self.clone()),
            })
            .collect()
    }
}
enum Input {
    Search {
        query: search::Query,
        before: usize,
        after: usize,
    },
    More(search::More),
}
impl Recall {
    pub(super) async fn invoke_background(
        self: &Arc<Self>,
        session_id: &str,
        name: &str,
        input: Value,
        cancellation: CancellationToken,
    ) -> Result<Value, ToolError> {
        if !self.enabled {
            return Err(failed("Recall access is disabled"));
        }
        if cancellation.is_cancelled() || self.stop.is_cancelled() {
            return Err(failed("Recall cancelled"));
        }
        let parsed = match name {
            "Recall" => {
                let value: search::ToolQuery =
                    serde_json::from_value(input).map_err(|e| failed(e.to_string()))?;
                let (query, before, after) =
                    value.into_parts().map_err(|e| failed(e.to_string()))?;
                Input::Search {
                    query,
                    before,
                    after,
                }
            }
            "RecallMore" => {
                let value: search::More =
                    serde_json::from_value(input).map_err(|e| failed(e.to_string()))?;
                value.validate().map_err(|e| failed(e.to_string()))?;
                Input::More(value)
            }
            _ => return Err(failed(format!("unsupported Recall tool: {name}"))),
        };
        let request = self
            .services
            .request(maka_capabilities::call::Identity::Native, cancellation)
            .map_err(failed)?;
        let call = request.scope();
        let result = async {
            self.check(call).await?;
            let found = match parsed {
                Input::Search {
                    query,
                    before,
                    after,
                } => {
                    self.search_result(call, &query, before, after, Some(session_id))
                        .await?
                }
                Input::More(more) => self.more_result(call, more).await?,
            };
            self.check(call).await?;
            self.worker(call, async move {
                tokio::task::spawn_blocking(move || serde_json::to_value(found).map_err(failed))
                    .await
                    .map_err(failed)?
            })
            .await
        }
        .await;
        request
            .finish()
            .await
            .map_err(ToolError::CleanupUnconfirmed)?;
        result
    }

    pub(super) async fn prepare_native(
        self: &Arc<Self>,
        name: String,
        input: Value,
        context: ToolCallContext,
        cancellation: CancellationToken,
        access: Arc<super::RunAccess>,
        semantics: ToolSemantics,
    ) -> Result<super::driver::PreparedTool, ToolRejection> {
        if name != "RecallMaterial" {
            let effect =
                <Self as ToolPreparer>::prepare(self, name, input, context, cancellation).await?;
            return Ok(super::driver::PreparedTool {
                effect,
                local: None,
                semantics,
            });
        }
        if cancellation.is_cancelled() || self.stop.is_cancelled() {
            return Err(ToolRejection::Cancelled);
        }
        let input: search::Material = serde_json::from_value(input).map_err(invalid)?;
        input.validate().map_err(invalid)?;
        self.prepare_material(input, context, cancellation, access, semantics)
            .await
    }
}
impl ToolPreparer for Recall {
    fn names(&self) -> Vec<String> {
        search::definitions()
            .into_iter()
            .map(|(name, _, _)| name.into())
            .collect()
    }
    fn prepare(
        &self,
        name: String,
        input: Value,
        context: ToolCallContext,
        cancellation: CancellationToken,
    ) -> PreparationFuture {
        let recall = Arc::new(self.clone());
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return Err(ToolRejection::Cancelled);
            }
            let (input, output_offset) = match name.as_str() {
                "Recall" => {
                    let value: search::ToolQuery =
                        serde_json::from_value(input).map_err(invalid)?;
                    let offset = value.output_offset;
                    let (query, before, after) = value.into_parts().map_err(invalid)?;
                    (
                        Input::Search {
                            query,
                            before,
                            after,
                        },
                        offset,
                    )
                }
                "RecallMore" => {
                    let value: search::More = serde_json::from_value(input).map_err(invalid)?;
                    value.validate().map_err(invalid)?;
                    let offset = value.output_offset;
                    (Input::More(value), offset)
                }
                "RecallMaterial" => {
                    return Err(ToolRejection::PreparationFailed {
                        message: "RecallMaterial requires original Native atomic completion".into(),
                    });
                }
                _ => return Err(ToolRejection::Unavailable),
            };
            let title = match &input {
                Input::Search { query, .. } => {
                    let query = query.terms.join(", ");
                    maka_agent_facts::display::Text::single_line(&query).map(|query| {
                        let query = query.fallback;
                        maka_agent_facts::display::Text::for_locales(|locale| {
                            maka_agent_facts::i18n::tool_title::search_history(locale, &query)
                        })
                    })
                }
                Input::More(_) => None,
            };
            let effect = PreparedEffect::new(move |cancellation| {
                Box::pin(async move {
                    // The Engine supplies the admitted ToolCallContext. The
                    // original native activation owns the request and settlement.
                    let request = recall
                        .services
                        .request_with_work(
                            maka_capabilities::call::Identity::Agent {
                                execution: context.execution,
                                operation_id: Some(context.operation_id),
                            },
                            cancellation,
                            context
                                .custody
                                .ok_or_else(|| failed("Execution custody unavailable"))?,
                        )
                        .map_err(failed)?;
                    let call = request.scope();
                    let result = async {
                        recall.check(call).await?;
                        let found = match input {
                            Input::Search {
                                query,
                                before,
                                after,
                            } => {
                                recall
                                    .search_result(call, &query, before, after, None)
                                    .await?
                            }
                            Input::More(more) => recall.more_result(call, more).await?,
                        };
                        recall.check(call).await?;
                        recall
                            .worker(call, async move {
                                tokio::task::spawn_blocking(move || {
                                    let text = model_page(&found, output_offset.unwrap_or(0))?;
                                    Ok(ToolSuccess::projected(
                                        ToolOutput::Json(
                                            serde_json::to_value(found).map_err(failed)?,
                                        ),
                                        DurableToolProjection::Text { text },
                                    ))
                                })
                                .await
                                .map_err(failed)?
                            })
                            .await
                    }
                    .await;
                    request
                        .finish()
                        .await
                        .map_err(ToolError::CleanupUnconfirmed)?;
                    result
                })
            })
            .presented(format!("maka.agent.Builtin@1/{name}"));
            Ok(if let Some(title) = title {
                effect.titled(title)
            } else {
                effect
            })
        })
    }
}
const CONTINUE: &str = "\nContinue with the same tool arguments and output_offset=";

struct TextPage {
    skip: usize,
    budget: usize,
    body: String,
    more: bool,
}

impl std::fmt::Write for TextPage {
    fn write_str(&mut self, chunk: &str) -> std::fmt::Result {
        if self.skip >= chunk.len() {
            self.skip -= chunk.len();
            return Ok(());
        }
        let chunk = chunk.get(self.skip..).ok_or(std::fmt::Error)?;
        self.skip = 0;
        for (byte, ch) in chunk.char_indices() {
            let width = match ch {
                '"' | '\\' => 2,
                c if c.is_ascii_control() => 6,
                c => c.len_utf16(),
            };
            if width > self.budget {
                self.body.push_str(&chunk[..byte]);
                self.more = true;
                return Err(std::fmt::Error);
            }
            self.budget -= width;
        }
        self.body.push_str(chunk);
        Ok(())
    }
}

fn model_page(result: &impl std::fmt::Display, offset: usize) -> Result<String, ToolError> {
    use maka_agent_facts::read::MAX_PAGE_CHARS;
    use std::fmt::Write;

    // Reserve the JSON quotes and continuation marker before filling the page.
    let mut page = TextPage {
        skip: offset,
        budget: MAX_PAGE_CHARS - 2 - CONTINUE.len() - 20,
        body: String::new(),
        more: false,
    };
    let rendered = write!(page, "{result}");
    if page.more {
        let next = offset + page.body.len();
        write!(page.body, "{CONTINUE}{next}").expect("writing to String");
    } else if rendered.is_err() || page.skip != 0 {
        return Err(failed(
            "Recall results changed. Restart without output_offset.",
        ));
    }
    Ok(page.body)
}

fn failed(error: impl std::fmt::Display) -> ToolError {
    ToolError::Failed(error.to_string())
}
fn invalid(error: impl std::fmt::Display) -> ToolRejection {
    ToolRejection::InvalidInput {
        message: error.to_string(),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "A passage combines the resolved address with its exact anchor, matched terms and context window"
)]
fn passage(
    record: Record,
    address: maka_agent_facts::history::HistoryRowAddress,
    through: u64,
    anchor: indexed::Message,
    messages: Vec<indexed::Message>,
    matched_terms: Vec<String>,
    score: f64,
    has_more_before: bool,
    has_more_after: bool,
) -> Result<search::Passage, ToolError> {
    let session_id = record.metadata.id.clone();
    let title = record
        .metadata
        .configuration
        .get("title")
        .and_then(Value::as_str)
        .ok_or_else(|| failed("Recall Session title invalid"))?
        .to_owned();
    let anchor_id = anchor.message_id.clone();
    Ok(search::Passage {
        session_id,
        session_title: title,
        anchor_message_id: anchor_id.clone(),
        anchor_position: address,
        through,
        turn_id: anchor.turn_id,
        messages: messages
            .into_iter()
            .map(|message| search::PassageMessage {
                is_anchor: message.message_id == anchor_id,
                message_id: message.message_id,
                role: match message.role {
                    indexed::Role::User => maka_agent_ports::session::history::Role::User,
                    indexed::Role::Assistant => maka_agent_ports::session::history::Role::Assistant,
                    indexed::Role::ToolCall => maka_agent_ports::session::history::Role::ToolCall,
                    indexed::Role::ToolResult => {
                        maka_agent_ports::session::history::Role::ToolResult
                    }
                    indexed::Role::Compaction => {
                        maka_agent_ports::session::history::Role::Compaction
                    }
                    indexed::Role::Failure => maka_agent_ports::session::history::Role::Failure,
                },
                text: message.body,
                timestamp: message.timestamp,
                attachments: message.attachments,
            })
            .collect(),
        matched_terms,
        score,
        has_more_before,
        has_more_after,
    })
}
mod material;
mod preview;
#[cfg(test)]
mod tests;
