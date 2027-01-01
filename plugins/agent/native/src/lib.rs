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

//! Agent execution as an ordinary native application plugin. Product composition
//! chooses whether to activate it; installing this crate does not start a product.
/// Public wire types and generated contracts. 公开协议类型与生成契约。
use maka_agent_api::contract;
pub mod checkpoints;
pub use service::history::stream_snapshot_text_chunks as stream_checkpoint_history;
mod diagnostics;
pub mod executor;
pub use executor::external::agy_front::{FRONT_HELPER, serve_front};
mod mcp;
mod model;
mod model_time;
mod owner;
pub use owner::realtime;
mod remote_inference;
pub mod room_space;
pub mod seat;
pub use owner::joined_rooms::{
    Publication, RemoteSpaceConnection, RoomJoinSource, RoomNetwork, RoomReceiver,
    SpaceBridgeCommand, SpaceBridgeTx, WakeOutcome,
};
pub use owner::role_model_availability;
mod service;
mod source_path;
mod tools;
use maka_agent_api::{Configuration, EXPORT, IMPLEMENTATION, configuration_schema};
use maka_host_runtime::application::{NativeActivation, NativeContext, NativeRegistry};
use maka_workspace_support as workspace;
use std::sync::Arc;

static AGENT_CONTRACT: std::sync::LazyLock<maka_plugin_core::contract::Contract> =
    std::sync::LazyLock::new(contract);

pub fn provide(
    registry: &mut NativeRegistry,
    catalog: Arc<maka_providers::catalog::Catalog>,
    state: maka_agent_state::Store,
    helper: std::path::PathBuf,
) -> Result<(), String> {
    provide_inner(registry, catalog, state, helper, Resources::default())
}

/// Supply the live embedding-side rate reader, sampled at the original request boundary.
pub fn provide_with_pricing(
    registry: &mut NativeRegistry,
    catalog: Arc<maka_providers::catalog::Catalog>,
    state: maka_agent_state::Store,
    helper: std::path::PathBuf,
    pricing: Arc<dyn maka_agent_engine::pricing::Pricing>,
) -> Result<(), String> {
    provide_inner(
        registry,
        catalog,
        state,
        helper,
        Resources {
            pricing: Some(pricing),
            ..Resources::default()
        },
    )
}

/// Trusted product assembly. Neither these stores nor execution budgets come from
/// imported Session state or model arguments.
#[derive(Clone, Default)]
pub struct Resources {
    pub realtime: Option<Arc<dyn Fn(realtime::Host) + Send + Sync>>,
    pub rooms: Option<Arc<dyn RoomNetwork>>,
    pub model_share_router: Option<Arc<dyn maka_host_runtime::application::RootRouter>>,
    pub configuration_root: Option<Arc<maka_event_log::root::RootOwner>>,
    /// Host-owned directories that managed tools must never read or write.
    pub private_paths: Vec<std::path::PathBuf>,
    /// Host-selected read-only boundary for nested workspace instructions.
    pub instruction_root: Option<Arc<maka_fs_tools::workspace::directory::PublishedDirectory>>,
    pub budget: Option<maka_agent_facts::durable::Budget>,
    pub initial_permissions: Option<maka_agent_api::contract::WorkspacePermissions>,
    pub pricing: Option<Arc<dyn maka_agent_engine::pricing::Pricing>>,
    #[cfg(test)]
    pub(crate) model_observation: Option<crate::model::Observation>,
}

pub fn provide_with_resources(
    registry: &mut NativeRegistry,
    catalog: Arc<maka_providers::catalog::Catalog>,
    state: maka_agent_state::Store,
    helper: std::path::PathBuf,
    resources: Resources,
) -> Result<(), String> {
    provide_inner(registry, catalog, state, helper, resources)
}

fn provide_inner(
    registry: &mut NativeRegistry,
    catalog: Arc<maka_providers::catalog::Catalog>,
    state: maka_agent_state::Store,
    helper: std::path::PathBuf,
    resources: Resources,
) -> Result<(), String> {
    registry.insert(
        maka_agent_api::IMPLEMENTATION.into(),
        Arc::new(move |context, configuration| {
            let catalog = catalog.clone();
            let state = state.clone();
            let helper = helper.clone();
            let resources = resources.clone();
            Box::pin(async move {
                match owner::Owner::open(context, configuration, catalog, state, helper, resources)
                    .await
                {
                    Ok(owner) => {
                        let service = Arc::new(service::Agent(owner));
                        NativeActivation {
                            exports: Ok(std::collections::BTreeMap::from([(
                                EXPORT.into(),
                                maka_plugin_core::runtime::Published {
                                    contract: AGENT_CONTRACT.clone(),
                                    value: service.clone()
                                        as Arc<dyn maka_host_runtime::application::Handler>,
                                },
                            )])),
                            owner: service,
                        }
                    }
                    Err(error) => error.activation(),
                }
            })
        }),
    )
}
