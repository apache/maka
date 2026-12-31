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

use crate::{PreparedEffect, ToolCatalog, ToolDefinition};
use maka_agent_facts::tool_call::ToolRejection;
use maka_agent_facts::tools::ToolError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeSet, sync::Arc};

pub const SEARCH: &str = "tool_search";

/// Read-only canonical discovery preferences, never executable capabilities.
/// Each request still captures its current authorized catalog.
#[derive(Clone)]
pub struct LoadedTools(maka_session_state::Session);

impl LoadedTools {
    pub fn new(session: maka_session_state::Session) -> Self {
        Self(session)
    }
    pub fn session(&self) -> &maka_session_state::Session {
        &self.0
    }
    pub fn temporary() -> Result<Self, ToolError> {
        Ok(Self::new(
            maka_session_state::Backend::temporary()
                .map_err(state_error)?
                .session("tools"),
        ))
    }
    pub async fn snapshot(&self) -> Result<Vec<String>, ToolError> {
        // Ignore any private staging on the supplied Session. Only accepted
        // canonical facts can affect a subsequent model request.
        let session = self.0.fork_draft();
        tokio::task::spawn_blocking(move || session.loaded())
            .await
            .map_err(|error| {
                ToolError::Persistence(format!("loaded tools reader failed: {error}"))
            })?
            .map_err(state_error)
    }
}
fn state_error(error: maka_session_state::Error) -> ToolError {
    // A canonical read failure must not masquerade as an empty loaded set.
    ToolError::Persistence(error.to_string())
}

#[derive(Clone)]
pub struct Availability {
    catalog: ToolCatalog,
    loaded: LoadedTools,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct SearchInput {
    #[schemars(length(min = 1))]
    query: String,
    #[serde(default = "default_limit")]
    #[schemars(range(min = 1, max = 20))]
    limit: usize,
}
fn default_limit() -> usize {
    8
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchResult {
    activated: Vec<String>,
}

impl Availability {
    pub async fn capture(
        &self,
        model: Option<maka_agent_facts::tools::ModelToolContext>,
        execution: maka_agent_facts::durable::ExecutionIdentity,
        custody: Option<Arc<dyn maka_plugin_core::work::WorkCustody>>,
        cwd: String,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> Result<Self, ToolError> {
        let mut catalog = self.catalog.clone();
        let request = crate::request::BindingRequest {
            behavior: None,
            model,
            execution,
            custody,
            cwd,
            tools: BTreeSet::new(),
            available_tools: catalog.names().into(),
            cancellation,
        };
        catalog.bind_request(request).await?;
        Ok(self.with_subset(catalog))
    }

    pub fn new(catalog: ToolCatalog, loaded: LoadedTools) -> Self {
        Self { catalog, loaded }
    }
    pub fn enabled(&self) -> bool {
        self.catalog
            .definitions()
            .any(|tool| self.catalog.deferred_at_top_level(&tool.name))
    }
    pub fn nested(&self) -> Self {
        self.with_subset(self.catalog.nested())
    }

    fn with_subset(&self, catalog: ToolCatalog) -> Self {
        Self::new(catalog, self.loaded.clone())
    }

    pub fn direct_only(&self) -> Self {
        self.with_subset(self.catalog.direct_only())
    }
    pub async fn append_loaded_definitions(
        &self,
        definitions: &mut Vec<ToolDefinition>,
    ) -> Result<(), ToolError> {
        for name in self.loaded.snapshot().await? {
            if self.catalog.deferred_at_top_level(&name)
                && let Some(definition) = self.catalog.definition(&name)
            {
                definitions.push(definition.clone());
            }
        }
        Ok(())
    }
    /// The full, already-authorized request snapshot. Code Mode defers only
    /// descriptions, so metadata discovery never changes executable authority.
    pub fn all(&self) -> ToolCatalog {
        self.catalog.clone()
    }
    fn search_definition(names: &[&str]) -> ToolDefinition {
        let description = if names.is_empty() {
            "Find tools by name or description, including connected MCP server tools (mcp__*). Matches become callable on the next model step. Accepted loaded names persist in this Session across Host restarts; current permissions and availability apply.".to_owned()
        } else {
            format!(
                "Find tools by name or description. Matches become callable on the next model step. Accepted loaded names persist in this Session across Host restarts; current permissions and availability apply. Inventory: {}. Connected MCP server tools (mcp__*) are also searchable here.",
                names.join(", ")
            )
        };
        ToolDefinition {
            freeform: None,
            output_schema: None,
            provider: None,
            name: SEARCH.into(),
            description,
            input_schema: crate::input::inline_refs(schemars::schema_for!(SearchInput).into()),
        }
    }
    pub fn prepare_search(&self, input: &Value) -> Result<PreparedEffect, ToolRejection> {
        if !self.enabled() {
            return Err(ToolRejection::Unavailable);
        }
        let input: SearchInput = serde_json::from_value(input.clone()).map_err(|_| invalid())?;
        if input.query.trim().is_empty() || !(1..=20).contains(&input.limit) {
            return Err(invalid());
        }
        use maka_agent_facts::display::Text;
        let title = Text::single_line(&input.query).map(|query| {
            let query = query.fallback;
            Text::for_locales(|locale| {
                maka_agent_facts::i18n::tool_title::find_tools(locale, &query)
            })
        });
        let availability = self.clone();
        let effect = PreparedEffect::new(move |_| {
            Box::pin(async move {
                let found = availability.search(&input).await?;
                let loaded_tools = found.activated.iter().cloned().collect();
                let output = serde_json::to_value(found)
                    .map_err(|error| ToolError::Failed(error.to_string()))?;
                Ok(maka_agent_facts::tool_output::ToolSuccess::from(output)
                    .with_loaded_tools(loaded_tools))
            })
        })
        .presented("maka.agent.Builtin@1/tool_search".into());
        Ok(if let Some(title) = title {
            effect.titled(title)
        } else {
            effect
        })
    }
    async fn search(&self, input: &SearchInput) -> Result<SearchResult, ToolError> {
        let active = self.loaded.snapshot().await?;
        let query = input.query.trim().to_lowercase();
        let terms: Vec<_> = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect();
        // Scan the bound catalog metadata directly;
        // no search service or dependency graph is needed for this request view.
        let mut ranked: Vec<_> = self
            .catalog
            .definitions()
            .filter(|d| self.catalog.deferred_at_top_level(&d.name) && !active.contains(&d.name))
            .filter_map(|d| {
                let name = d.name.to_lowercase();
                let description = d.description.to_lowercase();
                let score = usize::from(name == query) * 1000
                    + terms
                        .iter()
                        .map(|term| {
                            if name.contains(term) {
                                10
                            } else if description.contains(term) {
                                1
                            } else {
                                0
                            }
                        })
                        .sum::<usize>();
                (score > 0).then_some((score, d))
            })
            .collect();
        ranked.sort_by(|(left, a), (right, b)| right.cmp(left).then_with(|| a.name.cmp(&b.name)));
        Ok(SearchResult {
            activated: ranked
                .into_iter()
                .take(input.limit)
                .map(|(_, definition)| definition.name.clone())
                .collect(),
        })
    }
}
fn invalid() -> ToolRejection {
    ToolRejection::InvalidInput {
        message: "Search requires a nonempty query and an optional limit from 1 to 20".into(),
    }
}
impl ToolCatalog {
    pub fn initial_definitions(&self) -> Vec<ToolDefinition> {
        let mut definitions = Vec::new();
        let mut deferred = Vec::new();
        for definition in self.definitions() {
            if self.deferred_at_top_level(&definition.name) {
                deferred.push(definition.name.as_str());
            } else {
                definitions.push(definition.clone());
            }
        }
        if !deferred.is_empty() {
            // MCP inventory changes must leave the static description cacheable.
            deferred.retain(|name| !name.starts_with("mcp__"));
            definitions.push(Availability::search_definition(&deferred));
        }
        definitions
    }

    pub fn visible_before_search(&self, name: &str) -> bool {
        self.always_visible(name) || matches!(name, "Shell" | "Read" | "AskUserQuestion")
    }

    pub fn deferred(&self, name: &str) -> bool {
        self.discovery && !self.visible_before_search(name)
    }

    fn deferred_at_top_level(&self, name: &str) -> bool {
        self.deferred(name) && !maka_agent_facts::tools::GOAL_TOOL_NAMES.contains(&name)
    }
}
