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
use cua_driver_core::browser::{
    ExtensionAdapterMode, ExtensionBrowserProvider, ExtensionEndpointIdentity,
    ExtensionProviderError, ExtensionTabInfo, ValidatedExtensionEndpoint,
};
use std::sync::Arc;
use tokio::sync::OnceCell;

#[derive(Clone)]
pub(super) enum Provider {
    Cdp(BrowserConnection),
    Extension {
        id: String,
        connection: Arc<ExtensionBrowserProvider>,
    },
}

impl PartialEq for Provider {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Cdp(left), Self::Cdp(right)) => left == right,
            (
                Self::Extension {
                    id: left_id,
                    connection: left,
                },
                Self::Extension {
                    id: right_id,
                    connection: right,
                },
            ) => left_id == right_id && Arc::ptr_eq(left, right),
            _ => false,
        }
    }
}

impl Eq for Provider {}

impl Provider {
    pub(super) fn id(&self) -> &str {
        match self {
            Self::Cdp(provider) => &provider.id,
            Self::Extension { id, .. } => id,
        }
    }

    pub(super) fn cdp(&self) -> Result<&BrowserConnection, ToolError> {
        match self {
            Self::Cdp(provider) => Ok(provider),
            Self::Extension { .. } => {
                Err(failed("extension provider does not expose direct CDP HTTP"))
            }
        }
    }

    pub(super) fn extension(&self) -> Option<&Arc<ExtensionBrowserProvider>> {
        match self {
            Self::Cdp(_) => None,
            Self::Extension { connection, .. } => Some(connection),
        }
    }

    pub(super) fn extension_mode(&self) -> Option<ExtensionAdapterMode> {
        match self {
            Self::Extension { connection, .. } if !connection.is_closed() => {
                ExtensionAdapterMode::from_host_name(&connection.identity().adapter)
            }
            _ => None,
        }
    }

    pub(super) fn public_tab_id(&self, raw: &str) -> String {
        match self {
            Self::Cdp(provider) => format!("{}:{raw}", provider.id),
            Self::Extension { .. } => raw.to_owned(),
        }
    }

    pub(super) async fn inventory(&self) -> Result<(String, Vec<TabInfo>), ToolError> {
        match self {
            Self::Cdp(provider) => inventory(provider).await,
            Self::Extension { connection, .. } => {
                if connection.is_closed() {
                    return Err(failed("extension browser generation is closed"));
                }
                let tabs = connection.list_tabs().await.map_err(extension_error)?;
                Ok((
                    connection.identity().generation.clone(),
                    tabs.into_iter().map(extension_tab).collect(),
                ))
            }
        }
    }
}

pub(super) fn extension_tab(tab: ExtensionTabInfo) -> TabInfo {
    TabInfo {
        id: tab.id.to_string(),
        title: tab.title.clone().unwrap_or_default(),
        url: tab.url.clone(),
        kind: "page".into(),
        websocket: None,
        extension: Some(tab),
    }
}

pub(super) fn extension_tab_json(tab: &ExtensionTabInfo) -> Value {
    let mut obj = json!({
        "id": tab.id.to_string(),
        "url": tab.url,
        "active": tab.active,
        "pinned": tab.pinned,
    });
    if let Some(title) = &tab.title {
        obj["title"] = json!(title);
    }
    if let Some(group) = &tab.group_title {
        obj["tabGroup"] = json!(group);
    }
    obj
}

pub(super) fn extension_error(
    error: impl std::borrow::Borrow<ExtensionProviderError>,
) -> ToolError {
    failed(error.borrow())
}

type ExtensionProviderCell = Arc<OnceCell<Result<Arc<ExtensionBrowserProvider>, ToolError>>>;

struct CachedExtension {
    endpoint: ValidatedExtensionEndpoint,
    ready: ExtensionProviderCell,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CacheIdentity {
    owner: uuid::Uuid,
    adapter: String,
    extension_id: String,
    instance_id: String,
    generation: String,
}

#[derive(Default)]
pub(crate) struct ExtensionCache {
    entries: HashMap<CacheIdentity, CachedExtension>,
}

impl ExtensionCache {
    fn cell(
        &mut self,
        owner: uuid::Uuid,
        endpoint: &ValidatedExtensionEndpoint,
    ) -> Result<ExtensionProviderCell, ToolError> {
        let identity = endpoint.identity();
        let key = CacheIdentity {
            owner,
            adapter: identity.adapter.clone(),
            extension_id: identity.extension_id.clone(),
            instance_id: identity.instance_id.clone(),
            generation: identity.generation.clone(),
        };
        if let Some(existing) = self.entries.get(&key) {
            if !existing.endpoint.same_endpoint(endpoint) {
                self.entries.remove(&key);
            } else {
                let closed = existing
                    .ready
                    .get()
                    .is_some_and(|result| result.as_ref().map_or(true, |c| c.is_closed()));
                if !closed {
                    return Ok(existing.ready.clone());
                }
                self.entries.remove(&key);
            }
        }
        let ready = Arc::new(OnceCell::new());
        self.entries.insert(
            key,
            CachedExtension {
                endpoint: endpoint.clone(),
                ready: ready.clone(),
            },
        );
        Ok(ready)
    }

    pub(crate) fn prune_closed(&mut self, owner: uuid::Uuid) {
        self.entries.retain(|identity, entry| {
            identity.owner != owner
                || entry
                    .ready
                    .get()
                    .is_none_or(|result| result.as_ref().is_ok_and(|c| !c.is_closed()))
        });
    }

    pub(crate) async fn close_owner(&mut self, owner: uuid::Uuid) {
        self.entries.retain(|identity, _| identity.owner != owner);
    }
}

#[derive(Default)]
pub(super) struct Discovery {
    pub providers: Vec<Provider>,
    pub errors: Vec<String>,
}

pub(super) async fn discover(
    driver: &Arc<tokio::sync::Mutex<crate::Driver>>,
    owner: uuid::Uuid,
) -> Discovery {
    let mut result = Discovery::default();
    driver.lock().await.extension_browsers.prune_closed(owner);
    let endpoints =
        match tokio::task::spawn_blocking(cua_driver_core::browser::discover_extension_endpoints)
            .await
        {
            Ok(Ok(endpoints)) => endpoints,
            Ok(Err(error)) => {
                result.errors.push(error.to_string());
                return result;
            }
            Err(error) => {
                result.errors.push(error.to_string());
                return result;
            }
        };
    for endpoint in endpoints {
        let cell = match driver
            .lock()
            .await
            .extension_browsers
            .cell(owner, &endpoint)
        {
            Ok(cell) => cell,
            Err(error) => {
                result.errors.push(error.to_string());
                continue;
            }
        };
        let connection = match cell
            .get_or_init(|| async {
                ExtensionBrowserProvider::connect(endpoint)
                    .await
                    .map_err(extension_error)
            })
            .await
            .clone()
        {
            Ok(connection) => connection,
            Err(error) => {
                result.errors.push(error.to_string());
                continue;
            }
        };
        if connection.is_closed() {
            continue;
        }
        let identity: &ExtensionEndpointIdentity = connection.identity();
        let id = format!(
            "extension:{}:{}:{}:{}",
            identity.adapter, identity.extension_id, identity.instance_id, identity.generation
        );
        result
            .providers
            .push(Provider::Extension { id, connection });
    }
    result
}

pub(super) fn selection_mask<'provider>(
    selector: Option<&str>,
    providers: impl IntoIterator<Item = (&'provider str, Option<ExtensionAdapterMode>)>,
) -> Result<Vec<bool>, ToolError> {
    let providers = providers.into_iter().collect::<Vec<_>>();
    let exact = selector.is_some_and(|selector| providers.iter().any(|(id, _)| *id == selector));
    let short = selector.filter(|selector| !exact && *selector == "maka");
    let selected = providers
        .into_iter()
        .map(|(id, mode)| match selector {
            None => true,
            Some(_) if short.is_some() => mode.is_some(),
            Some(selector) => id == selector,
        })
        .collect::<Vec<_>>();
    if short.is_some() {
        match selected.iter().filter(|selected| **selected).count() {
            0 => {
                return Err(failed(
                    "browser_unavailable: no connected maka extension provider",
                ));
            }
            1 => {}
            _ => {
                return Err(failed(
                    "browser_ambiguous: multiple connected maka extension providers; use a full browser ID",
                ));
            }
        }
    }
    Ok(selected)
}
