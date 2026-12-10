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

use maka_wsl_bridge::bootstrap::{
    DefaultTargetSettings, StaticBootstrapSettings, StaticConnectionSettings,
};
use std::path::Path;

pub(crate) async fn load_bootstrap_snapshot(
    root: &Path,
) -> Result<(StaticBootstrapSettings, Option<maka_network::Policy>), String> {
    let root = root.to_owned();
    let snapshot = tokio::task::spawn_blocking(move || {
        maka_config::bootstrap_export::read_static_bootstrap_readonly(&root)
    })
    .await
    .map_err(|err| format!("read local Host configuration task failed: {err}"))?
    .map_err(|err| format!("read local Host configuration failed: {err}"))?;

    let policy = match snapshot.network {
        Some(net) => Some(
            maka_network::Policy::from_host_settings(&net.proxy, net.password.as_deref())
                .await
                .map_err(|err| format!("build local Host network proxy policy: {err}"))?,
        ),
        None => None,
    };
    let settings = convert_static_export(snapshot.settings);
    Ok((settings, policy))
}

fn convert_static_export(
    export: maka_config::bootstrap_export::StaticBootstrapExport,
) -> StaticBootstrapSettings {
    StaticBootstrapSettings {
        network_proxy: export
            .network_proxy
            .and_then(|v| serde_json::to_value(v).ok()),
        proxy_password: export.proxy_password,
        connections: export.connections.map(|list| {
            list.into_iter()
                .map(|c| {
                    let models: Vec<serde_json::Value> = c
                        .models
                        .into_iter()
                        .filter_map(|m| serde_json::to_value(m).ok())
                        .collect();
                    let models_fetched_at = (!models.is_empty())
                        .then_some(c.models_fetched_at)
                        .flatten();
                    StaticConnectionSettings {
                        slug: c.slug,
                        name: c.name,
                        provider: c.provider,
                        configuration: c.configuration,
                        api_key: c.api_key,
                        request_headers: c.request_headers,
                        enabled: c.enabled,
                        enabled_model_ids: c.enabled_model_ids,
                        models,
                        models_fetched_at,
                        model_overrides: c
                            .model_overrides
                            .and_then(|m| serde_json::to_value(m).ok()),
                        request_body_overlay: c.request_body_overlay,
                    }
                })
                .collect()
        }),
        default_target: export.default_target.map(|t| DefaultTargetSettings {
            slug: t.slug,
            model_id: t.model_id,
        }),
        chat_defaults: export
            .chat_defaults
            .and_then(|v| serde_json::to_value(v).ok()),
    }
}
