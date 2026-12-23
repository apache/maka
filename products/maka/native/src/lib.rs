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

//! Factories compiled into the Maka product; composition decides activation.
pub mod catalog;

use maka_host_runtime::application::NativeRegistry;
use std::{path::PathBuf, sync::Arc};

/// Complete migration catalog for the Maka product Root.
pub fn root_migrations() -> Vec<maka_event_log::migration::Migration> {
    [
        maka_event_log::ROOT_MIGRATIONS,
        maka_agent_state::MIGRATIONS,
    ]
    .concat()
}

pub fn provide(
    registry: &mut NativeRegistry,
    catalog: Arc<catalog::Catalog>,
    state: maka_agent_state::Store,
    helper: PathBuf,
) -> Result<(), String> {
    provide_with_resources(registry, catalog, state, helper, Default::default())
}

pub fn provide_with_resources(
    registry: &mut NativeRegistry,
    catalog: Arc<catalog::Catalog>,
    state: maka_agent_state::Store,
    helper: PathBuf,
    resources: maka_agent_native::Resources,
) -> Result<(), String> {
    provide_with_model_shares(registry, catalog, state, helper, resources, None)
}

pub fn provide_with_model_shares(
    registry: &mut NativeRegistry,
    catalog: Arc<catalog::Catalog>,
    state: maka_agent_state::Store,
    helper: PathBuf,
    resources: maka_agent_native::Resources,
    model_shares: Option<Arc<dyn maka_settings_native::model_shares::ModelShareNetwork>>,
) -> Result<(), String> {
    let configuration_root = resources.configuration_root.clone();
    maka_agent_native::provide_with_resources(registry, catalog.clone(), state, helper, resources)?;
    maka_acp_native::provide(registry)?;
    maka_files_native::provide(registry)?;
    maka_computer_native::provide(registry)?;
    maka_processes_native::provide(registry)?;
    maka_skills_native::provide(registry)?;
    maka_interactions_native::questions::provide(registry)?;
    maka_interactions_native::forms::provide(registry)?;
    maka_notes_native::provide(registry)?;
    maka_web::provide(registry)?;
    maka_decisions_api_native::provide(registry)?;
    maka_settings_native::provide_with_resources(
        registry,
        catalog,
        configuration_root,
        model_shares,
    )?;
    Ok(())
}
