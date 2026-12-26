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

use crate::protocol::*;
use base64::Engine;
use maka_agent_facts::language::Language;
use maka_agent_facts::tools::ToolError;
use maka_capabilities::computer::BrowserConnection;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};
use tokio_util::sync::CancellationToken;
mod ax;
mod clipboard;
mod dialogs;
mod downloads;
mod filechooser;
mod frames;
mod origin;
mod owned_input;
mod ownership;
pub(crate) mod provider;
use provider::Provider;
mod keyboard;
mod primitives;
mod shortcut;
use primitives::*;
mod cua_dom;

mod preview;
mod screenshot;
pub(crate) mod steps;

pub(crate) use ownership::Host;
use ownership::{BrowserIdentity, TabIdentity};

#[derive(Clone, Debug)]
struct DomElement {
    backend: u64,
    frame: Option<frames::Frame>,
}

#[derive(Clone, Debug)]
struct DomCuaElement {
    element: DomElement,
    used: Vec<frames::Frame>,
}

#[derive(Clone, Debug)]
enum ElementRef {
    DomCua(DomCuaElement),
}

use crate::desktop::validate_connections;

pub(crate) struct Browsers {
    pub(crate) preview: crate::preview::PreviewRegistry,
    driver: std::sync::Arc<tokio::sync::Mutex<crate::Driver>>,
    owner: uuid::Uuid,
    epoch: crate::desktop::NativeEpochId,
    cursor_spec: Option<std::sync::Arc<crate::cursor::Spec>>,
    connections: Vec<BrowserConnection>,
    extension_providers: Vec<Provider>,
    extension_errors: Vec<String>,
    clipboards: HashMap<String, clipboard::Backend>,
    pub(crate) active_tab: Option<String>,
    targets: HashMap<String, Tab>,
}
// Borrow the actual invocation only for this call stack. No grant or
// successful permission result is stored in a tab or a metadata cache.
#[derive(Clone, Copy)]
pub(crate) struct BrowserCall<'a> {
    invocation: &'a crate::InvocationContext<'a>,
    cancellation: &'a CancellationToken,
    language: Language,
}
impl<'a> BrowserCall<'a> {
    pub(crate) fn new(
        invocation: &'a crate::InvocationContext<'a>,
        cancellation: &'a CancellationToken,
        language: Language,
    ) -> Self {
        Self {
            invocation,
            cancellation,
            language,
        }
    }
}

#[derive(Clone, Deserialize)]
struct TabInfo {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(rename = "webSocketDebuggerUrl", default)]
    websocket: Option<String>,
    #[serde(skip)]
    extension: Option<cua_driver_core::browser::ExtensionTabInfo>,
}
struct TabSource {
    provider: Provider,
    generation: String,
    info: TabInfo,
}

struct Tab {
    observation: Option<steps::Observation>,

    provider: Provider,
    generation: String,
    info: TabInfo,
    connection: Option<TabConnection>,
    origin_proof: Option<origin::DocumentOrigin>,
    navigation_admission: Option<origin::NavigationAdmission>,
    // Actual acknowledged provenance/order, never a metadata-derived grant.
    frame: Option<String>,
    refs: HashMap<u64, ElementRef>,
    frames: frames::Frames,
    ax: ax::Projection,

    navigation: Option<Navigation>,
    cursor_epoch: crate::desktop::NativeEpochId,
    cursor_owner: uuid::Uuid,
    cursor_host: std::sync::Arc<tokio::sync::Mutex<Host>>,
    cursor_spec: Option<std::sync::Arc<crate::cursor::Spec>>,
    last_turn: String,
    last_execution: crate::ExecutionCorrelation,
    dialogs: Option<dialogs::Controller>,
    downloads: Option<downloads::Controller>,
    filechoosers: Option<filechooser::Store>,
    upload_staging: Vec<tempfile::TempDir>,

    clipboard_store: std::sync::Arc<crate::browser_clipboard::Store>,
    clipboard_authorization: Option<std::sync::Arc<dyn crate::BrowserAttachmentAuthorization>>,
    attachment_settlement: Option<std::sync::Arc<dyn crate::OperationSettlement>>,
}

// Setup completion is independent of transport liveness and per-call admission.
enum TabConnection {
    Unprepared(Cdp),
    Prepared(Cdp),
}

impl TabConnection {
    fn socket(&self) -> &Cdp {
        match self {
            Self::Unprepared(socket) | Self::Prepared(socket) => socket,
        }
    }

    fn socket_mut(&mut self) -> &mut Cdp {
        match self {
            Self::Unprepared(socket) | Self::Prepared(socket) => socket,
        }
    }

    fn into_socket(self) -> Cdp {
        match self {
            Self::Unprepared(socket) | Self::Prepared(socket) => socket,
        }
    }
}

// A read spends one mechanical-I/O budget across its lazy authorization and
// selector work. Host consent waits are deliberately outside these steps.
struct ReadBudget {
    remaining: Duration,
}
#[derive(Clone, Copy)]
enum ReadEffect {
    Observation,
}
impl ReadEffect {
    fn interrupted(self, message: &str) -> ToolError {
        match self {
            Self::Observation => failed(message),
        }
    }
}
async fn read_step<T>(
    budget: &mut Option<ReadBudget>,
    cancellation: &CancellationToken,
    future: impl std::future::Future<Output = Result<T, ToolError>>,
) -> Result<T, ToolError> {
    read_step_for(budget, cancellation, ReadEffect::Observation, future).await
}
async fn read_step_for<T>(
    budget: &mut Option<ReadBudget>,
    cancellation: &CancellationToken,
    effect: ReadEffect,
    future: impl std::future::Future<Output = Result<T, ToolError>>,
) -> Result<T, ToolError> {
    let Some(budget) = budget else {
        return future.await;
    };
    if cancellation.is_cancelled() {
        return Err(failed("Browser read cancelled"));
    }
    if budget.remaining.is_zero() {
        return Err(failed("Browser observation deadline exceeded"));
    }
    let began = tokio::time::Instant::now();
    let mut polled = false;
    let result = {
        let mut future = std::pin::pin!(future);
        let tracked = std::future::poll_fn(|context| {
            polled = true;
            future.as_mut().poll(context)
        });
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err("Browser read cancelled"),
            result = tokio::time::timeout(budget.remaining, tracked) => {
                result.map_err(|_| "Browser observation deadline exceeded")
            }
        }
    };
    budget.remaining = budget.remaining.saturating_sub(began.elapsed());
    match result {
        Ok(result) => result,
        // Polling proves only that this observer started, never that Extension
        // dispatch or an external effect occurred. Its original custody stays.
        Err(message) if polled => Err(effect.interrupted(message)),
        Err(message) => Err(failed(message)),
    }
}
enum Navigation {
    Loader(String),
}
#[derive(Clone)]
struct Cdp {
    connection: std::sync::Arc<cua_driver_core::browser::cdp_ws::CdpConnection>,
    dialogs: Option<dialogs::Link>,
}

impl Cdp {
    fn failure(error: anyhow::Error) -> ToolError {
        use cua_driver_core::browser::{CdpFailureDisposition, cdp_ws::CdpReplyError};
        let disposition = error
            .downcast_ref::<CdpReplyError>()
            .map(CdpReplyError::disposition);
        let message = error.to_string();
        // A matched driver invocation error can follow Chrome's timeout while
        // the Chrome effect continues. Only trusted local producer disposition
        // can distinguish that from a replied failure or an undispatched refusal.
        if matches!(
            disposition,
            Some(CdpFailureDisposition::ReplyFailure | CdpFailureDisposition::NotDispatched)
        ) {
            failed(message)
        } else {
            unknown(message)
        }
    }
    fn url(url: &str, provider: &BrowserConnection) -> Result<reqwest::Url, ToolError> {
        let url = reqwest::Url::parse(url).map_err(failed)?;
        let endpoint = reqwest::Url::parse(&provider.endpoint).map_err(failed)?;
        if url.scheme() != "ws"
            || url.host_str() != endpoint.host_str()
            || url.port_or_known_default() != endpoint.port_or_known_default()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(failed(
                "browser returned a websocket outside its configured endpoint",
            ));
        }
        Ok(url)
    }
    async fn connect(url: &str, provider: &BrowserConnection) -> Result<Self, ToolError> {
        let url = Self::url(url, provider)?;
        let connection = tokio::time::timeout(
            Duration::from_secs(10),
            cua_driver_core::browser::cdp_ws::CdpConnection::connect_bounded(
                url.as_str(),
                usize::MAX,
            ),
        )
        .await
        .map_err(|_| failed("browser connection timed out"))?
        .map_err(failed)?;
        Ok(Self {
            connection: std::sync::Arc::new(connection),
            dialogs: None,
        })
    }
    async fn raw_call(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> anyhow::Result<Value> {
        self.connection.call(session, method, params).await
    }
    async fn raw_observation(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> anyhow::Result<Value> {
        self.connection
            .call_observation(session, method, params)
            .await
    }
    async fn request(&self, method: &str, params: Value) -> Result<Value, ToolError> {
        self.request_in(None, method, params).await
    }
    async fn request_in(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, ToolError> {
        if matches!(
            method,
            "Page.getFrameTree"
                | "Page.getLayoutMetrics"
                | "Page.captureScreenshot"
                | "Accessibility.getFullAXTree"
                | "DOM.getDocument"
                | "DOMSnapshot.captureSnapshot"
                | "DOM.getContentQuads"
                | "DOM.getFrameOwner"
                | "DOM.describeNode"
                | "Runtime.getProperties"
        ) {
            return self.observe_in(session, method, params).await;
        }
        if let Some(dialogs) = &self.dialogs {
            dialogs.synchronize().await;
            dialogs.state.check_method(method)?;
        }
        let result = self.connection.call(session, method, params).await;
        if let Some(dialogs) = &self.dialogs {
            dialogs.synchronize().await;
        }
        result.map_err(Self::failure)
    }

    async fn observe_in(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, ToolError> {
        self.observe_reply(method, self.raw_observation(session, method, params))
            .await
    }

    async fn observe_metadata_in(
        &self,
        session: Option<&str>,
        read: cua_driver_core::browser::cdp_ws::CdpMetadataRead,
        params: Value,
    ) -> Result<String, ToolError> {
        self.observe_reply(
            read.as_str(),
            self.connection
                .call_metadata_observation(session, read, params),
        )
        .await
    }

    async fn observe_reply<T>(
        &self,
        method: &str,
        call: impl std::future::Future<Output = anyhow::Result<T>>,
    ) -> Result<T, ToolError> {
        if let Some(dialogs) = &self.dialogs {
            dialogs.synchronize().await;
            dialogs.state.check_method(method)?;
        }
        let result = {
            tokio::pin!(call);
            if let Some(dialogs) = &self.dialogs {
                tokio::select! {
                    biased;
                    dialog=dialogs.state.opened()=>Err(failed(format!("A {} JavaScript dialog is active; use tab.getJsDialog() first",dialog.metadata.kind.name()))),
                    result=&mut call=>result.map_err(Self::failure),
                }
            } else {
                call.await.map_err(Self::failure)
            }
        };
        if let Some(dialogs) = &self.dialogs {
            dialogs.synchronize().await;
        }
        result
    }
}

// This is a typed owner boundary, not an error-text classifier. Lower CDP
// requests retain raw diagnostics; the model-facing result adds advice once.
pub(crate) fn with_unknown_guidance(error: ToolError, language: Language) -> ToolError {
    match error {
        ToolError::OutcomeUnknown(message) => {
            ToolError::OutcomeUnknown(message + crate::language::browser_unknown(language))
        }
        error => error,
    }
}

async fn http_bytes(provider: &BrowserConnection, path: &str) -> Result<Vec<u8>, ToolError> {
    let url = format!("{}{path}", provider.endpoint.trim_end_matches('/'));
    // Platform trust-store loading is synchronous; keep it off the async poll stack.
    let client = tokio::task::spawn_blocking(|| {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
    })
    .await
    .map_err(failed)?
    .map_err(failed)?;
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(failed)?
        .error_for_status()
        .map_err(failed)?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
async fn http(provider: &BrowserConnection, path: &str) -> Result<Value, ToolError> {
    serde_json::from_slice(&http_bytes(provider, path).await?).map_err(failed)
}
async fn inventory(provider: &BrowserConnection) -> Result<(String, Vec<TabInfo>), ToolError> {
    let version = http(provider, "/json/version").await?;
    let generation = version["webSocketDebuggerUrl"]
        .as_str()
        .ok_or_else(|| failed("browser generation unavailable"))?
        .to_owned();
    let tabs: Vec<TabInfo> =
        serde_json::from_slice(&http_bytes(provider, "/json/list").await?).map_err(failed)?;
    Ok((
        generation,
        tabs.into_iter().filter(|t| t.kind == "page").collect(),
    ))
}
fn tab_info(provider: &Provider, tab: &TabInfo) -> Value {
    if let Some(extension) = &tab.extension {
        return provider::extension_tab_json(extension);
    }
    json!({"id":provider.public_tab_id(&tab.id),"providerTabId":tab.id,"browserId":provider.id(),"title":tab.title,"url":tab.url})
}
fn tab_matches(provider: &Provider, tab: &TabInfo, id: &str) -> bool {
    id == tab.id
        || id == provider.public_tab_id(&tab.id)
        || (provider.extension().is_some()
            && id.parse::<u64>().is_ok_and(|raw| raw.to_string() == tab.id))
}
impl Browsers {
    pub(crate) fn new(driver: std::sync::Arc<tokio::sync::Mutex<crate::Driver>>) -> Self {
        Self::with_owner(driver, uuid::Uuid::new_v4())
    }

    pub(crate) fn with_owner(
        driver: std::sync::Arc<tokio::sync::Mutex<crate::Driver>>,
        owner: uuid::Uuid,
    ) -> Self {
        Self {
            driver,
            owner,
            epoch: crate::desktop::NativeEpochId::new(),
            preview: Default::default(),
            cursor_spec: None,
            connections: Vec::new(),
            extension_providers: Vec::new(),
            extension_errors: Vec::new(),
            clipboards: HashMap::new(),
            active_tab: None,
            targets: HashMap::new(),
        }
    }

    pub(crate) fn with_epoch(
        driver: std::sync::Arc<tokio::sync::Mutex<crate::Driver>>,
        owner: uuid::Uuid,
        epoch: crate::desktop::NativeEpochId,
        preview: crate::preview::PreviewRegistry,
        cursor_spec: std::sync::Arc<crate::cursor::Spec>,
    ) -> Self {
        Self {
            driver,
            owner,
            epoch,
            preview,
            cursor_spec: Some(cursor_spec),
            connections: Vec::new(),
            extension_providers: Vec::new(),
            extension_errors: Vec::new(),
            clipboards: HashMap::new(),
            active_tab: None,
            targets: HashMap::new(),
        }
    }

    async fn host(&self) -> std::sync::Arc<tokio::sync::Mutex<Host>> {
        self.driver.lock().await.browsers.clone()
    }

    async fn visible_inventory(
        &self,
        provider: &Provider,
    ) -> Result<(String, Vec<TabInfo>), ToolError> {
        let (generation, tabs) = provider.inventory().await?;
        let browser = BrowserIdentity::of(provider, &generation)?;
        let host = self.host().await;
        let host = host.lock().await;
        Ok((
            generation,
            tabs.into_iter()
                .filter(|tab| host.visible(&browser.tab(&tab.id), self.owner))
                .collect(),
        ))
    }

    async fn use_tab(&self, identity: &TabIdentity) -> Result<(), ToolError> {
        self.host().await.lock().await.use_tab(identity, self.owner)
    }
    pub(crate) fn configure(
        &mut self,
        connections: Vec<BrowserConnection>,
    ) -> Result<(), ToolError> {
        validate_connections(&connections)?;
        if connections != self.connections && !self.targets.is_empty() {
            return Err(failed("Browser configuration changed during run"));
        }
        if connections != self.connections {
            self.clipboards.clear();
        }
        self.connections = connections;
        Ok(())
    }
    async fn download_path(
        &mut self,
        handle: &str,
        scope: &str,
        download_id: &str,
        call: BrowserCall<'_>,
    ) -> Result<Value, ToolError> {
        let BrowserCall {
            invocation,
            cancellation,
            language,
        } = call;
        let identity = self
            .targets
            .get(handle)
            .ok_or_else(|| failed("stale_tab: bind it again"))?
            .identity()?;
        self.use_tab(&identity).await?;
        let tab = self
            .targets
            .get_mut(handle)
            .expect("checked browser handle");
        tab.last_turn = invocation.turn().to_owned();
        tab.last_execution = invocation.execution_correlation().clone();
        tab.authorize_download_path(invocation, cancellation, language)
            .await?;
        self.host()
            .await
            .lock()
            .await
            .downloads
            .path(self.owner, &identity.browser, scope, download_id)
            .await
    }
    async fn attach_tab(
        &mut self,
        reference: TabReference,
        browser: Option<&str>,
        call: BrowserCall<'_>,
    ) -> Result<Value, ToolError> {
        let BrowserCall {
            invocation,
            cancellation,
            language,
        } = call;
        if matches!(reference, TabReference::Mention { .. }) {
            return Err(failed("tab mentions require a connected client provider"));
        }
        let mut matches = Vec::new();
        for provider in self.providers(browser)? {
            let (generation, tabs) = provider.inventory().await?;
            for tab in tabs {
                let selected = match &reference {
                    TabReference::Id(id) => tab_matches(&provider, &tab, id),
                    TabReference::Url { url } => &tab.url == url,
                    TabReference::Mention { .. } => unreachable!(),
                };
                if selected {
                    matches.push((provider.clone(), generation.clone(), tab, false));
                }
            }
        }
        if matches.is_empty() {
            let label = match &reference {
                TabReference::Id(id) => {
                    format!("Tab '{id}' not found; choose an exact ID from tabs.list")
                }
                TabReference::Url { url } => {
                    format!("Tab with URL '{url}' not found; choose an exact ID from tabs.list")
                }
                TabReference::Mention { .. } => unreachable!(),
            };
            return Err(failed(label));
        }
        if matches.len() > 1 {
            return Err(failed(
                crate::language::i18n_catalog::browser::tab_selection_ambiguous(language),
            ));
        }
        let (provider, generation, tab, _session_metadata) = matches.pop().unwrap();
        self.bind(
            TabSource {
                provider,
                generation,
                info: tab,
            },
            invocation,
            cancellation,
            language,
        )
        .await
    }

    fn providers(&self, id: Option<&str>) -> Result<Vec<Provider>, ToolError> {
        let providers: Vec<_> = self
            .connections
            .iter()
            .cloned()
            .map(Provider::Cdp)
            .chain(self.extension_providers.iter().cloned())
            .collect();
        let selected = provider::selection_mask(
            id,
            providers
                .iter()
                .map(|provider| (provider.id(), provider.extension_mode())),
        )?;
        let providers: Vec<_> = providers
            .into_iter()
            .zip(selected)
            .filter_map(|(provider, selected)| selected.then_some(provider))
            .collect();
        if providers.is_empty() && id.is_some() {
            let mut message = "browser_unavailable: no current matching provider".to_owned();
            if id.is_some_and(|id| id.starts_with("extension:"))
                && !self.extension_errors.is_empty()
            {
                message.push_str("; ");
                message.push_str(&self.extension_errors.join("; "));
            }
            return Err(failed(message));
        }
        Ok(providers)
    }
    async fn create(
        &mut self,
        provider: Provider,
        url: Option<String>,
        invocation: &crate::InvocationContext<'_>,
        cancellation: &tokio_util::sync::CancellationToken,
        language: Language,
    ) -> Result<Value, ToolError> {
        let bound = if let Provider::Extension { connection, .. } = &provider {
            check_input(cancellation)?;
            let created = connection
                .create_tab(Some("about:blank"), invocation.browser_group_title())
                .await
                .map_err(provider::extension_error)?;
            let generation = connection.identity().generation.clone();
            let info = provider::extension_tab(created);
            let identity = BrowserIdentity::of(&provider, &generation)?.tab(&info.id);
            self.host().await.lock().await.created(
                identity,
                self.owner,
                provider.clone(),
                generation.clone(),
            );
            self.bind(
                TabSource {
                    provider,
                    generation,
                    info,
                },
                invocation,
                cancellation,
                language,
            )
            .await?
        } else {
            let (generation, _) = provider.inventory().await?;
            let identity = BrowserIdentity::of(&provider, &generation)?;
            check_input(cancellation)?;
            let browser = Cdp::connect(&generation, provider.cdp()?).await?;
            let host = self.host().await;
            let mut host = host.lock().await;
            check_input(cancellation)?;
            let created = browser
                .request(
                    "Target.createTarget",
                    json!({"url":"about:blank","background":true}),
                )
                .await?;
            let id = created["targetId"]
                .as_str()
                .ok_or_else(|| unknown("browser did not return a target ID"))?
                .to_owned();
            host.created(
                identity.tab(&id),
                self.owner,
                provider.clone(),
                generation.clone(),
            );
            drop(host);
            let (current, tabs) = provider.inventory().await?;
            if current != generation {
                return Err(unknown("browser restarted after tab creation"));
            }
            let info = tabs.into_iter().find(|tab| tab.id == id).ok_or_else(|| {
                unknown(
                    crate::language::i18n_catalog::browser::created_tab_not_observable(language),
                )
            })?;
            self.bind(
                TabSource {
                    provider,
                    generation,
                    info,
                },
                invocation,
                cancellation,
                language,
            )
            .await?
        };
        let Handle::Tab(handle) =
            serde_json::from_value(bound["handle"].clone()).map_err(failed)?
        else {
            unreachable!("browser creation always binds a tab");
        };
        if let Some(url) = url {
            self.navigate(
                &handle,
                url,
                BrowserCall::new(invocation, cancellation, language),
            )
            .await?;
        }
        Ok(bound)
    }
    async fn bind(
        &mut self,
        source: TabSource,
        invocation: &crate::InvocationContext<'_>,
        _cancellation: &tokio_util::sync::CancellationToken,
        _language: Language,
    ) -> Result<Value, ToolError> {
        let TabSource {
            provider,
            generation,
            info,
        } = source;
        let identity = BrowserIdentity::of(&provider, &generation)?.tab(&info.id);

        self.use_tab(&identity).await?;
        if self
            .clipboards
            .get(provider.id())
            .is_none_or(|backend| backend.provider != provider || backend.generation != generation)
        {
            self.clipboards.insert(
                provider.id().to_owned(),
                clipboard::Backend::new(provider.clone(), generation.clone()),
            );
        }
        let clipboard_store = self.clipboards[provider.id()].store.clone();
        let existing = self.targets.iter().find_map(|(handle, tab)| {
            (tab.provider == provider && tab.identity().ok().as_ref() == Some(&identity))
                .then(|| handle.clone())
        });

        let handle = existing.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let id = provider.public_tab_id(&info.id);
        if let Some(tab) = self.targets.get_mut(&handle) {
            tab.clipboard_store = clipboard_store;
            tab.provider = provider;
            tab.generation = generation;
            tab.info = info;
            tab.last_turn = invocation.turn().to_owned();
            tab.last_execution = invocation.execution_correlation().clone();
        } else {
            let cursor_host = self.host().await;
            self.targets.insert(
                handle.clone(),
                Tab {
                    provider,
                    generation,
                    info,
                    connection: None,
                    observation: None,
                    origin_proof: None,
                    navigation_admission: None,
                    frame: None,
                    refs: HashMap::new(),
                    ax: ax::Projection::default(),
                    frames: frames::Frames::default(),

                    navigation: None,
                    cursor_epoch: self.epoch,
                    cursor_owner: self.owner,
                    cursor_host,
                    cursor_spec: self.cursor_spec.clone(),
                    last_turn: invocation.turn().to_owned(),
                    last_execution: invocation.execution_correlation().clone(),
                    dialogs: None,
                    downloads: None,
                    filechoosers: None,
                    upload_staging: Vec::new(),

                    clipboard_store,
                    clipboard_authorization: invocation
                        .browser_authorization()
                        .and_then(|authorization| authorization.attachment()),
                    attachment_settlement: invocation.operation_settlement(),
                },
            );
        }
        Ok(json!({"handle":Handle::Tab(handle),"id":id}))
    }
    async fn navigate(
        &mut self,
        handle: &str,
        url: String,
        call: BrowserCall<'_>,
    ) -> Result<(), ToolError> {
        validate_url(&url)?;
        let tab = self
            .targets
            .get(handle)
            .ok_or_else(|| failed("Tab is not attached"))?;
        let identity = tab.identity()?;
        self.use_tab(&identity).await?;
        let tab = self.targets.get_mut(handle).unwrap();
        tab.last_turn = call.invocation.turn().to_owned();
        tab.last_execution = call.invocation.execution_correlation().clone();
        tab.authorize(
            Some(&url),
            call.invocation,
            call.cancellation,
            call.language,
        )
        .await?;
        tab.connect_metadata().await?;
        tab.refs.clear();
        tab.observation = None;
        check_input(call.cancellation)?;
        tab.check_navigation(&url).await?;
        let result = tab.request("Page.navigate", json!({"url":url})).await?;
        if let Some(error) = result.get("errorText") {
            return Err(failed(format!("navigation failed: {error}")));
        }
        tab.navigation = result["loaderId"]
            .as_str()
            .map(|loader| Navigation::Loader(loader.into()));
        if tab.navigation.is_some() {
            tab.origin_proof = None;
        }
        tab.wait_ready(call.language).await
    }
    pub(crate) async fn retire_epoch(
        &mut self,
        _cursor: &crate::cursor::Spec,
    ) -> Result<(), ToolError> {
        self.preview.clear();
        let mut first_error = None;
        for (_, mut tab) in self.targets.drain() {
            if let Err(err) = tab.disconnect().await {
                first_error.get_or_insert(err);
            }
        }
        self.active_tab = None;
        if let Some(err) = first_error {
            return Err(err);
        }
        Ok(())
    }

    pub(crate) async fn close(&mut self, cursor: &crate::cursor::Spec) -> Result<(), ToolError> {
        let retire = self.retire_epoch(cursor).await;
        let host = self.host().await;
        let dl_close = host.lock().await.downloads.close_owner(self.owner).await;
        let to_close = host.lock().await.take_agent_created(self.owner);
        for (id, provider, generation) in to_close {
            match &provider {
                Provider::Cdp(cdp) => {
                    if let Ok(browser) = Cdp::connect(&generation, cdp).await {
                        let _ = browser
                            .request("Target.closeTarget", json!({"targetId": id.tab}))
                            .await;
                    }
                }
                Provider::Extension { connection, .. } => {
                    if let Ok(tab_id) = id.tab.parse::<u64>() {
                        let _ = connection.close_tab(tab_id).await;
                    }
                }
            }
        }
        self.extension_providers.clear();
        self.extension_errors.clear();
        self.driver
            .lock()
            .await
            .extension_browsers
            .close_owner(self.owner)
            .await;
        retire?;
        dl_close?;
        Ok(())
    }
}
impl Default for Browsers {
    fn default() -> Self {
        Self::new(std::sync::Arc::new(tokio::sync::Mutex::new(
            crate::Driver::default(),
        )))
    }
}
impl Tab {
    fn begin_disconnect(&self) {
        if let Some(choosers) = &self.filechoosers {
            choosers.begin_close();
        }
        if let Some(downloads) = &self.downloads {
            downloads.begin_close();
        }
    }

    async fn disconnect(&mut self) -> Result<(), ToolError> {
        self.check_owned_input().await?;
        self.begin_disconnect();

        self.cleanup_downloads().await?;
        self.cleanup_filechoosers().await?;
        let staging = std::mem::take(&mut self.upload_staging);
        if !staging.is_empty() {
            let _ = tokio::task::spawn_blocking(move || drop(staging)).await;
        }
        if let Some(dialogs) = self.dialogs.as_mut() {
            dialogs.close().await?;
        }
        self.dialogs = None;
        self.clipboard_authorization = None;
        self.connection = None;
        self.origin_proof = None;
        self.navigation_admission = None;
        Ok(())
    }

    fn document(&self) -> crate::BrowserDocument {
        crate::BrowserDocument {
            browser_id: self.provider.id().to_owned(),
            generation: self.generation.clone(),
            tab_id: self.info.id.clone(),
            url: self.info.url.clone(),
        }
    }

    fn read_effect(&self) -> Result<ReadEffect, ToolError> {
        Ok(ReadEffect::Observation)
    }

    async fn authorize(
        &mut self,
        navigation: Option<&str>,
        invocation: &crate::InvocationContext<'_>,
        cancellation: &tokio_util::sync::CancellationToken,
        language: Language,
    ) -> Result<(), ToolError> {
        self.authorize_with_budget(navigation, invocation, cancellation, language, &mut None)
            .await
    }

    async fn authorize_with_budget(
        &mut self,
        navigation: Option<&str>,
        invocation: &crate::InvocationContext<'_>,
        cancellation: &tokio_util::sync::CancellationToken,
        language: Language,
        budget: &mut Option<ReadBudget>,
    ) -> Result<(), ToolError> {
        let effect = if budget.is_some() {
            self.read_effect()?
        } else {
            ReadEffect::Observation
        };
        read_step_for(
            budget,
            cancellation,
            effect,
            self.refresh_info(BrowserCall::new(invocation, cancellation, language)),
        )
        .await?;
        if let Some(url) = navigation {
            self.navigation_admission = None;
            validate_url(url)?;
            // Establish only the existing transport before consent, so a same-URL
            // document replacement during consent cannot evade the source fence.
            self.prepare_metadata_with_budget(invocation, cancellation, language, budget)
                .await?;
            let document = self.document();
            let source =
                read_step_for(budget, cancellation, effect, self.document_identity()).await?;
            invocation
                .authorize_browser(
                    crate::BrowserAccess::Navigate {
                        document: document.clone(),
                        url: url.into(),
                    },
                    cancellation,
                )
                .await?;
            read_step_for(
                budget,
                cancellation,
                effect,
                self.refresh_info(BrowserCall::new(invocation, cancellation, language)),
            )
            .await?;
            if self.document() != document {
                return Err(failed(
                    "document changed during browser authorization; retry the operation",
                ));
            }
            if read_step_for(budget, cancellation, effect, self.document_identity()).await?
                != source
            {
                return Err(failed(
                    "document changed before navigation dispatch; retry the operation",
                ));
            }
            // A grant to leave A for B never grants content preparation on A.
            self.navigation_admission = Some(origin::NavigationAdmission::new(url, source));
            return Ok(());
        }
        // An adapter may run its fixed session machinery while acquiring the
        // transport. That has a separate current Host admission and is never
        // authorized by a prior URL's site consent.
        self.prepare_metadata_with_budget(invocation, cancellation, language, budget)
            .await?;
        let document = self.document();
        let proof = read_step_for(budget, cancellation, effect, self.document_origin()).await?;
        let access = proof.access();
        invocation
            .authorize_browser(access.clone(), cancellation)
            .await?;
        // Human consent may suspend this call while another actor navigates.
        // Never apply the admitted operation to that replacement document.
        read_step_for(
            budget,
            cancellation,
            effect,
            self.refresh_info(BrowserCall::new(invocation, cancellation, language)),
        )
        .await?;
        if self.document() != document {
            return Err(failed(
                "document changed during browser authorization; retry the operation",
            ));
        }
        read_step_for(budget, cancellation, effect, proof.check_current(self)).await?;
        check_input(cancellation)?;
        self.clipboard_authorization = invocation
            .browser_authorization()
            .and_then(|auth| auth.attachment());
        self.attachment_settlement = invocation.operation_settlement();
        Ok(())
    }

    fn identity(&self) -> Result<TabIdentity, ToolError> {
        Ok(BrowserIdentity::of(&self.provider, &self.generation)?.tab(&self.info.id))
    }
    async fn wait_ready(&mut self, language: Language) -> Result<(), ToolError> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let tree = self.request("Page.getFrameTree", json!({})).await?;
            let frame = &tree["frameTree"]["frame"];
            let expected = match &self.navigation {
                None => true,
                Some(Navigation::Loader(loader)) => frame["loaderId"].as_str() == Some(loader),
            };
            if expected {
                let ready = self
                    .connection
                    .as_ref()
                    .map(TabConnection::socket)
                    .ok_or_else(|| failed("tab connection unavailable"))?
                    .observe_in(
                        None,
                        "Runtime.evaluate",
                        json!({"expression":"document.readyState","returnByValue":true}),
                    )
                    .await?;
                if matches!(
                    ready["result"]["value"].as_str(),
                    Some("interactive" | "complete")
                ) {
                    self.navigation = None;
                    return Ok(());
                }
            }
            if tokio::time::Instant::now() >= deadline {
                self.navigation = None;
                return Err(failed(
                    crate::language::i18n_catalog::browser::page_not_observable(language),
                ));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    async fn authorize_download_path(
        &mut self,
        invocation: &crate::InvocationContext<'_>,
        cancellation: &CancellationToken,
        language: Language,
    ) -> Result<(), ToolError> {
        self.refresh_info(BrowserCall::new(invocation, cancellation, language))
            .await?;
        let source = self
            .authorize_download_source(invocation, cancellation)
            .await?;
        self.refresh_info(BrowserCall::new(invocation, cancellation, language))
            .await?;
        self.check_download_source(&source, invocation, cancellation)
            .await
    }

    async fn authorize_download_source(
        &self,
        invocation: &crate::InvocationContext<'_>,
        cancellation: &CancellationToken,
    ) -> Result<crate::BrowserDocument, ToolError> {
        let source = self.document();
        invocation
            .authorize_browser(
                crate::BrowserAccess::Metadata {
                    document: source.clone(),
                },
                cancellation,
            )
            .await?;
        validate_url(&source.url)?;
        // Download.path's public policy uses the current URL. This does not
        // grant content on an inherited about:blank or invent its effective Origin.
        if source.url != "about:blank" {
            invocation
                .authorize_browser(
                    crate::BrowserAccess::Read {
                        document: source.clone(),
                    },
                    cancellation,
                )
                .await?;
        }
        Ok(source)
    }

    async fn check_download_source(
        &self,
        source: &crate::BrowserDocument,
        invocation: &crate::InvocationContext<'_>,
        cancellation: &CancellationToken,
    ) -> Result<(), ToolError> {
        if self.document() != *source {
            return Err(failed(
                "download source URL or target changed during path authorization; retry the lookup",
            ));
        }
        let authorization = invocation
            .browser_authorization()
            .ok_or_else(|| failed("download path requires current Host authorization"))?;
        authorization
            .check(
                crate::BrowserAccess::Metadata {
                    document: source.clone(),
                },
                cancellation.clone(),
            )
            .await?;
        if source.url != "about:blank" {
            authorization
                .check(
                    crate::BrowserAccess::Read {
                        document: source.clone(),
                    },
                    cancellation.clone(),
                )
                .await?;
        }
        check_input(cancellation)
    }

    async fn refresh_info(&mut self, call: BrowserCall<'_>) -> Result<(), ToolError> {
        let (generation, tabs) = self.provider.inventory().await?;
        if generation != self.generation || !tabs.iter().any(|tab| tab.id == self.info.id) {
            self.disconnect().await?;
            self.refs.clear();
            self.frame = None;
            return Err(failed(
                crate::language::i18n_catalog::browser::stale_tab_closed_or_restarted(
                    call.language,
                ),
            ));
        }
        self.info = tabs
            .into_iter()
            .find(|tab| tab.id == self.info.id)
            .expect("verified tab identity");
        Ok(())
    }
    async fn connect_metadata(&mut self) -> Result<(), ToolError> {
        if self
            .connection
            .as_ref()
            .map(TabConnection::socket)
            .is_some_and(|socket| !socket.connection.is_closed())
        {
            return Ok(());
        }
        self.refs.clear();
        self.frame = None;
        self.connection = self
            .connection
            .take()
            .map(|connection| TabConnection::Unprepared(connection.into_socket()));
        let socket = match &self.provider {
            Provider::Cdp(provider) => {
                let websocket = self
                    .info
                    .websocket
                    .as_deref()
                    .ok_or_else(|| failed("tab has no CDP websocket"))?;
                Cdp::connect(websocket, provider).await?
            }
            Provider::Extension { connection, .. } => {
                let tab_id = self
                    .info
                    .id
                    .parse::<u64>()
                    .map_err(|_| failed("invalid extension tab id"))?;
                Cdp {
                    connection: connection
                        .attach_cdp(tab_id)
                        .await
                        .map_err(provider::extension_error)?,
                    dialogs: None,
                }
            }
        };
        self.connection = Some(TabConnection::Unprepared(socket));
        Ok(())
    }

    async fn verify(&mut self, call: BrowserCall<'_>) -> Result<(), ToolError> {
        self.refresh_info(call).await?;
        self.connect_metadata().await?;
        if matches!(self.connection, Some(TabConnection::Unprepared(_))) {
            // Partial setup must retain this socket's subscriptions and queued events.
            if self
                .connection
                .as_ref()
                .map(TabConnection::socket)
                .expect("connected metadata channel")
                .dialogs
                .is_none()
            {
                if let Some(controller) = self.dialogs.as_mut() {
                    controller.close().await?;
                }
                self.cleanup_downloads().await?;
                let socket = self
                    .connection
                    .as_mut()
                    .map(TabConnection::socket_mut)
                    .expect("connected metadata channel");
                let controller = dialogs::Controller::start(socket.clone());
                socket.dialogs = Some(controller.link.clone());
                self.dialogs = Some(controller);
                self.frames = frames::Frames::default();
            }
            self.request("Page.enable", json!({})).await?;
            if self
                .dialogs
                .as_ref()
                .and_then(|controller| controller.link.state.current())
                .is_none()
            {
                self.attach_frames().await?;
            }
            self.connection = self
                .connection
                .take()
                .map(|connection| TabConnection::Prepared(connection.into_socket()));
        }
        self.ensure_downloads().await?;
        Ok(())
    }
    async fn request(&mut self, method: &str, params: Value) -> Result<Value, ToolError> {
        self.connection
            .as_mut()
            .map(TabConnection::socket_mut)
            .ok_or_else(|| failed("tab connection unavailable"))?
            .request(method, params)
            .await
    }
    async fn frame(&mut self) -> Result<String, ToolError> {
        let tree = self.request("Page.getFrameTree", json!({})).await?;
        let frame = &tree["frameTree"]["frame"];
        Ok(format!(
            "{}:{}",
            frame["id"]
                .as_str()
                .ok_or_else(|| failed("missing main frame"))?,
            frame["loaderId"]
                .as_str()
                .ok_or_else(|| failed("missing document generation"))?
        ))
    }
    async fn point(&mut self, point: [f64; 2], _language: Language) -> Result<[f64; 2], ToolError> {
        let metrics = self.request("Page.getLayoutMetrics", json!({})).await?;
        let viewport = &metrics["cssVisualViewport"];
        let width = viewport["clientWidth"]
            .as_f64()
            .ok_or_else(|| failed("viewport dimensions unavailable"))?;
        let height = viewport["clientHeight"]
            .as_f64()
            .ok_or_else(|| failed("viewport dimensions unavailable"))?;
        if !point.iter().all(|value| value.is_finite() && *value >= 0.0)
            || point[0] >= width
            || point[1] >= height
        {
            return Err(failed(
                "Coordinate is outside the active tab content viewport",
            ));
        }
        Ok(point)
    }
    async fn before_input(
        &mut self,
        cancellation: &tokio_util::sync::CancellationToken,
        language: Language,
    ) -> Result<(), ToolError> {
        check_input(cancellation)?;
        let frame = self.frame().await?;
        check_input(cancellation)?;
        if self.frame.as_ref() != Some(&frame) {
            self.refs.clear();
            return Err(failed(
                crate::language::i18n_catalog::browser::stale_document_observe(language),
            ));
        }
        Ok(())
    }
}
fn validate_url(url: &str) -> Result<(), ToolError> {
    if url == "about:blank" {
        return Ok(());
    }
    let parsed = reqwest::Url::parse(url).map_err(failed)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(failed(
            "browser navigation supports HTTP(S) and about:blank",
        ));
    }
    Ok(())
}
fn failed(error: impl std::fmt::Display) -> ToolError {
    ToolError::Failed(error.to_string())
}
fn unknown(error: impl std::fmt::Display) -> ToolError {
    ToolError::OutcomeUnknown(error.to_string())
}

fn check_input(cancellation: &tokio_util::sync::CancellationToken) -> Result<(), ToolError> {
    if cancellation.is_cancelled() {
        Err(failed("Computer Use cancelled before input dispatch"))
    } else {
        Ok(())
    }
}
