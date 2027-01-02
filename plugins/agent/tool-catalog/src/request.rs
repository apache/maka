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

//! Per-request projection of explicitly registered tools. A projection can
//! narrow availability or replace its own handler/descriptor, never add a name.

use crate::{CatalogError, ToolCatalog, catalog::RegisteredTool};
use maka_agent_facts::tools::ProviderTool;
use maka_agent_facts::tools::ToolError;
use maka_agent_facts::tools::ToolHandler;
use maka_agent_facts::tools::ToolNesting;
use maka_agent_facts::tools::ToolPreparer;
use maka_agent_facts::tools::ToolSemantics;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use std::{future::Future, pin::Pin};
pub enum BoundTool {
    Unavailable,
    Prepared(Arc<dyn ToolPreparer>),
    Input {
        handler: Arc<dyn ToolPreparer>,
        schema: Value,
        description: Option<String>,
    },
    InputWithModelProjection {
        handler: Arc<dyn ToolPreparer>,
        validation_schema: Value,
        project_model: fn(&mut Value),
    },
    Provider(ProviderTool),
}

impl RegisteredTool {
    fn bind_input_schema(
        &mut self,
        schema: Value,
        project_model: Option<fn(&mut Value)>,
    ) -> Result<(), ToolError> {
        let mut schema = crate::input::inline_refs(schema);
        let changed = schema != self.definition.input_schema;
        if changed {
            self.validator = Arc::new(
                jsonschema::options()
                    .offline()
                    .should_validate_formats(false)
                    .build(&schema)
                    .map_err(|e| ToolError::Failed(e.to_string()))?,
            );
        }
        if let Some(project_model) = project_model {
            project_model(&mut schema);
        }
        if changed || project_model.is_some() {
            Arc::make_mut(&mut self.definition).input_schema = schema;
        }
        Ok(())
    }
}

pub type BindingFuture =
    Pin<Box<dyn Future<Output = Result<BTreeMap<String, BoundTool>, ToolError>> + Send>>;
pub trait RequestBinding: Send + Sync {
    fn bind(&self, request: BindingRequest) -> BindingFuture;
}
#[derive(Clone)]
pub(crate) struct Group {
    names: BTreeSet<String>,
    binding: Arc<dyn RequestBinding>,
}
impl ToolCatalog {
    pub fn with_request_binding(
        mut self,
        names: BTreeSet<String>,
        binding: Arc<dyn RequestBinding>,
    ) -> Result<Self, CatalogError> {
        if names.is_empty()
            || names.iter().any(|name| {
                !self.entries.contains_key(name)
                    || self
                        .request_bindings
                        .iter()
                        .any(|group| group.names.contains(name))
            })
        {
            return Err(CatalogError::Invalid(
                "request binding must own distinct registered tools".into(),
            ));
        }
        Arc::make_mut(&mut self.request_bindings).push(Group { names, binding });
        Ok(self)
    }
    /// Apply request projections before publishing or invoking the catalog.
    pub async fn bind_request(&mut self, request: BindingRequest) -> Result<(), ToolError> {
        for group in self.request_bindings.iter() {
            let selected: BTreeSet<_> = group
                .names
                .iter()
                .filter(|name| self.entries.contains_key(*name))
                .cloned()
                .collect();
            if selected.is_empty() {
                continue;
            }
            let mut input = request.clone();
            input.tools = selected.clone();
            // The embedding owns cancellation and actual cleanup of this work.
            let bound = group.binding.bind(input).await?;
            if !bound.keys().eq(selected.iter()) {
                return Err(ToolError::Failed(
                    "request binding changed its registered tool names".into(),
                ));
            }
            for (name, projection) in bound {
                let entries = Arc::make_mut(&mut self.entries);
                let entry = entries.get(&name).expect("selected entry");
                let mut projected = (**entry).clone();
                let handler = match projection {
                    BoundTool::Input {
                        handler,
                        schema,
                        description,
                    } => {
                        projected.bind_input_schema(schema, None)?;
                        if let Some(description) = description
                            && description != projected.definition.description
                        {
                            Arc::make_mut(&mut projected.definition).description = description;
                        }
                        Some(handler)
                    }
                    BoundTool::InputWithModelProjection {
                        handler,
                        validation_schema,
                        project_model,
                    } => {
                        projected.bind_input_schema(validation_schema, Some(project_model))?;
                        Some(handler)
                    }
                    BoundTool::Prepared(handler) => Some(handler),
                    BoundTool::Unavailable => {
                        entries.remove(&name);
                        continue;
                    }
                    BoundTool::Provider(provider) => {
                        provider
                            .validate()
                            .map_err(|e| ToolError::Failed(e.into()))?;
                        if projected.definition.provider.as_ref() != Some(&provider) {
                            Arc::make_mut(&mut projected.definition).provider = Some(provider);
                        }
                        projected.nesting = ToolNesting::DirectOnly;
                        projected.semantics = ToolSemantics::Parallel;
                        None
                    }
                };
                if let Some(handler) = handler {
                    if !handler.names().contains(&name) {
                        return Err(ToolError::Failed(
                            "request handler does not own its tool".into(),
                        ));
                    }
                    if projected.definition.provider.is_some() {
                        Arc::make_mut(&mut projected.definition).provider = None;
                    }
                    projected.handler = ToolHandler::Prepared(handler);
                }
                entries.insert(name, Arc::new(projected));
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct BindingRequest {
    /// Frozen behavior identity for visibility decisions, never authority.
    pub behavior: Option<maka_agent_facts::execution::BehaviorId>,
    pub model: Option<maka_agent_facts::tools::ModelToolContext>,
    pub execution: maka_agent_facts::durable::ExecutionIdentity,
    pub custody: Option<Arc<dyn maka_plugin_core::work::WorkCustody>>,
    pub cwd: String,
    /// This binding group's names, restricted by the Host's tool ceiling.
    pub tools: BTreeSet<String>,
    /// Complete frozen tool ceiling before individual binding groups project it.
    pub available_tools: Arc<[String]>,
    pub cancellation: tokio_util::sync::CancellationToken,
}
