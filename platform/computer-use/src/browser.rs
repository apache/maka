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
use cua_driver_core::browser::JsonStringLiteral;
use maka_agent_facts::language::Language;
use maka_agent_facts::tools::ToolError;
use maka_capabilities::computer::BrowserConnection;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};
use tokio_util::sync::CancellationToken;
mod ax;
mod clipboard;
mod cursor;
mod dialogs;
mod downloads;
mod extension;
mod filechooser;
mod frames;
mod host_handoff;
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
    #[serde(deserialize_with = "JsonStringLiteral::deserialize_raw")]
    title: JsonStringLiteral,
    url: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "webSocketDebuggerUrl")]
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
    extension_claim: Option<cua_driver_core::browser::ExtensionPhysicalClaim>,
    extension_wire: Option<cua_driver_core::browser::ExtensionWireContext>,
    extension_host_operation: Option<extension::BoundHostOperation>,
    // Actual acknowledged provenance/order, never a metadata-derived grant.
    extension_acquisition: Option<extension::Acquisition>,
    fixed_presentation: Option<extension::FixedPresentationScope>,
    frame: Option<String>,
    refs: HashMap<u64, ElementRef>,
    frames: frames::Frames,
    ax: ax::Projection,

    navigation: Option<Navigation>,
    cursor_world: Option<(String, u64)>,
    cursor_epoch: crate::desktop::NativeEpochId,
    cursor_owner: uuid::Uuid,
    cursor_host: std::sync::Arc<tokio::sync::Mutex<Host>>,
    cursor_spec: Option<std::sync::Arc<crate::cursor::Spec>>,
    last_turn: String,
    last_execution: crate::ExecutionCorrelation,
    dialogs: Option<dialogs::Controller>,
    downloads: Option<downloads::Controller>,
    filechoosers: Option<filechooser::Store>,
    dialog_host: Option<std::sync::Arc<dyn crate::BrowserHostEffects>>,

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
    ExtensionPreparation,
}
impl ReadEffect {
    fn interrupted(self, message: &str) -> ToolError {
        match self {
            Self::Observation => failed(message),
            Self::ExtensionPreparation => unknown(format!(
                "{message}; driver preparation may still be pending"
            )),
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
    extension_context: Option<cua_driver_core::browser::ExtensionWireContext>,
    preparation: extension::PreparationTransport,
}

// Preserve the Host's typed pre-dispatch refusal/uncertainty through existing
// anyhow CDP plumbing. This is not a transport reply or text classifier.
#[derive(Debug)]
struct CdpPreparationFailure(ToolError);
impl std::fmt::Display for CdpPreparationFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, formatter)
    }
}
impl std::error::Error for CdpPreparationFailure {}

impl Cdp {
    fn with_effect_scope(&self, scope: std::sync::Arc<dyn crate::BrowserEffectScope>) -> Self {
        let mut socket = self.clone();
        socket.preparation = self.preparation.with_effect_scope(scope);
        socket
    }

    fn spawn_host_effect(
        &self,
        host: &std::sync::Arc<dyn crate::BrowserHostEffects>,
        factory: impl FnOnce(Cdp) -> crate::HostEffectFuture + Send + 'static,
        rejected: Box<dyn FnOnce(ToolError) + Send>,
    ) -> Result<(), ToolError> {
        if matches!(
            self.preparation,
            extension::PreparationTransport::NotRequired
        ) {
            // Generic CDP and metadata-only adapters retain their existing
            // effect path. No artificial driver preparation scope is needed.
            host.spawn_guarded(factory(self.clone()), rejected)
        } else {
            let socket = self.clone();
            host.spawn_scoped_guarded(
                Box::new(move |scope| factory(socket.with_effect_scope(scope))),
                rejected,
            )
        }
    }

    /// This marker is created only before this physical CDP call is submitted.
    /// An older effect may still be unknown; this is not its settlement proof.
    fn is_pre_dispatch_guard_failure(error: &anyhow::Error) -> bool {
        error.is::<CdpPreparationFailure>()
    }

    fn failure(error: anyhow::Error) -> ToolError {
        if let Some(preparation) = error.downcast_ref::<CdpPreparationFailure>() {
            return preparation.0.clone();
        }
        use cua_driver_core::browser::{
            CdpFailureDisposition,
            cdp_ws::{CdpReplyError, ExtensionCdpRefusal},
        };
        let disposition = error
            .downcast_ref::<CdpReplyError>()
            .map(CdpReplyError::disposition)
            .or_else(|| {
                error
                    .downcast_ref::<ExtensionCdpRefusal>()
                    .map(ExtensionCdpRefusal::disposition)
            });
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
            extension_context: None,
            preparation: extension::PreparationTransport::NotRequired,
        })
    }
    async fn raw_call(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> anyhow::Result<Value> {
        let _preparation = self
            .preparation
            .before_request()
            .await
            .map_err(|error| anyhow::Error::new(CdpPreparationFailure(error)))?;
        match &self.extension_context {
            Some(context) => {
                self.connection
                    .call_with_extension_context(context, session, method, params)
                    .await
            }
            None => self.connection.call(session, method, params).await,
        }
    }
    async fn raw_observation(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> anyhow::Result<Value> {
        let _preparation = self
            .preparation
            .before_request()
            .await
            .map_err(|error| anyhow::Error::new(CdpPreparationFailure(error)))?;
        match &self.extension_context {
            Some(context) => {
                self.connection
                    .call_observation_with_extension_context(context, session, method, params)
                    .await
            }
            None => {
                self.connection
                    .call_observation(session, method, params)
                    .await
            }
        }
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
        let _preparation = self.preparation.before_request().await?;
        let result = match &self.extension_context {
            Some(context) => {
                self.connection
                    .call_with_extension_context(context, session, method, params)
                    .await
            }
            None => self.connection.call(session, method, params).await,
        };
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
        let call = async {
            let _preparation = self
                .preparation
                .before_request()
                .await
                .map_err(|error| anyhow::Error::new(CdpPreparationFailure(error)))?;
            match &self.extension_context {
                Some(context) => {
                    self.connection
                        .call_metadata_observation_with_extension_context(
                            context, session, read, params,
                        )
                        .await
                }
                None => {
                    self.connection
                        .call_metadata_observation(session, read, params)
                        .await
                }
            }
        };
        self.observe_reply(read.as_str(), call).await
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
        return extension::tab_info(extension);
    }
    json!({"id":provider.public_tab_id(&tab.id),"providerTabId":tab.id,"browserId":provider.id(),"titleJson":tab.title,"url":tab.url})
}
fn tab_matches(provider: &Provider, tab: &TabInfo, id: &str) -> bool {
    id == tab.id
        || id == provider.public_tab_id(&tab.id)
        || (provider.extension().is_some()
            && cua_driver_core::browser::parse_browser_tab_id(id)
                .is_some_and(|raw| raw.to_string() == tab.id))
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
        host.known(&browser)?;
        Ok((
            generation,
            tabs.into_iter()
                .filter(|tab| host.visible(&browser.tab(&tab.id), self.owner))
                .collect(),
        ))
    }

    async fn use_tab(
        &self,
        identity: &TabIdentity,
        turn: &str,
        execution: &crate::ExecutionCorrelation,
        cancellation: &CancellationToken,
    ) -> Result<(), ToolError> {
        let provider = self
            .host()
            .await
            .lock()
            .await
            .tabs
            .get(identity)
            .map(|lease| lease.creator.provider.clone());
        if let Some(provider) = provider {
            self.ensure_provider_handoff(&provider, cancellation)
                .await?;
        }
        self.host()
            .await
            .lock()
            .await
            .use_tab(identity, self.owner, turn, execution)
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
        let turn = invocation.turn();
        let execution = invocation.execution_correlation();
        // Check actual acquisition history before use_tab can update
        // the logical lease's recorded turn.
        self.check_download_tab_lease(
            handle,
            invocation.turn(),
            invocation.execution_correlation(),
        )
        .await?;
        let identity = self
            .targets
            .get(handle)
            .ok_or_else(|| failed("stale_tab: bind it again"))?
            .identity()?;
        self.use_tab(&identity, turn, execution, cancellation)
            .await?;
        let tab = self
            .targets
            .get_mut(handle)
            .expect("checked browser handle");
        tab.last_turn = turn.to_owned();
        tab.last_execution = execution.clone();
        tab.authorize_download_path(invocation, cancellation, language)
            .await?;
        self.host()
            .await
            .lock()
            .await
            .download_metadata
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
        let mut matches = Vec::new();
        for provider in self.providers(browser)? {
            if provider.extension().is_some() && matches!(&reference, TabReference::Id(_)) {
                let (generation, tabs) = self.extension_session_metadata(&provider, call).await?;
                if let Some(tab) = tabs.into_iter().find(|tab| match &reference {
                    TabReference::Id(id) => tab_matches(&provider, tab, id),
                    _ => false,
                }) {
                    matches.push((provider.clone(), generation, tab, true));
                    continue;
                }
                // A real known acquisition missing from the filtered
                // session view is unavailable, never globally reselected.
                if let TabReference::Id(id) = &reference
                    && self
                        .extension_has_acquisition(&provider, &generation, id)
                        .await?
                {
                    return Err(failed(
                        "tab_unavailable: known tab is not in this session's visible metadata",
                    ));
                }
            }
            let (generation, tabs) = provider.inventory().await?;
            for tab in tabs {
                let selected = match &reference {
                    TabReference::Id(id) => tab_matches(&provider, &tab, id),
                    TabReference::Url { url } => &tab.url == url,
                    TabReference::Mention { .. } => {
                        return Err(failed("tab mentions require a connected client provider"));
                    }
                };
                if selected {
                    matches.push((provider.clone(), generation.clone(), tab, false));
                }
            }
        }
        if matches.len() != 1 {
            return Err(failed(
                crate::language::i18n_catalog::browser::tab_selection_ambiguous(language),
            ));
        }
        let (provider, generation, tab, session_metadata) = matches.pop().unwrap();
        if provider.extension().is_some()
            && !session_metadata
            && !self
                .extension_has_acquisition(&provider, &generation, &tab.id)
                .await?
        {
            let bound = self
                .claim_user_tab(provider.id(), &tab.id, invocation, cancellation, language)
                .await?;
            return Ok(bound);
        }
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
        self.ensure_provider_handoff(&provider, cancellation)
            .await?;
        if provider.extension().is_some() {
            return self
                .create_extension(provider, url, invocation, cancellation, language)
                .await;
        }
        let turn = invocation.turn();
        let execution = invocation.execution_correlation();
        let (generation, _) = provider.inventory().await?;
        let identity = BrowserIdentity::of(&provider, &generation)?;
        check_input(cancellation)?;
        let browser = Cdp::connect(&generation, provider.cdp()?).await?;
        let host = self.host().await;
        let mut host = host.lock().await;
        host.known(&identity)?;
        check_input(cancellation)?;
        let created = browser
            .request(
                "Target.createTarget",
                json!({"url":"about:blank","background":true}),
            )
            .await;
        let id = match created {
            Ok(value) => match value["targetId"].as_str() {
                Some(id) => id.to_owned(),
                None => {
                    host.creation_unknown(
                        identity, self.owner, turn, execution, provider, generation,
                    );
                    return Err(unknown("browser did not return a target ID"));
                }
            },
            Err(error) => {
                if matches!(error, ToolError::OutcomeUnknown(_)) {
                    host.creation_unknown(
                        identity, self.owner, turn, execution, provider, generation,
                    );
                }
                return Err(error);
            }
        };
        host.created(
            identity.tab(&id),
            self.owner,
            turn,
            execution,
            provider.clone(),
            generation.clone(),
        )?;
        drop(host);
        let (current, tabs) = provider.inventory().await?;
        if current != generation {
            return Err(unknown("browser restarted after tab creation"));
        }
        let info = tabs.into_iter().find(|tab| tab.id == id).ok_or_else(|| {
            unknown(crate::language::i18n_catalog::browser::created_tab_not_observable(language))
        })?;
        let bound = self
            .bind(
                TabSource {
                    provider,
                    generation,
                    info,
                },
                invocation,
                cancellation,
                language,
            )
            .await?;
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
        cancellation: &tokio_util::sync::CancellationToken,
        _language: Language,
    ) -> Result<Value, ToolError> {
        let turn = invocation.turn();
        let execution = invocation.execution_correlation();
        let TabSource {
            provider,
            generation,
            info,
        } = source;
        self.ensure_provider_handoff(&provider, cancellation)
            .await?;
        let identity = BrowserIdentity::of(&provider, &generation)?.tab(&info.id);

        self.use_tab(&identity, turn, execution, cancellation)
            .await?;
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
            tab.last_turn = turn.to_owned();
            tab.last_execution = execution.clone();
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
                    extension_claim: None,
                    extension_wire: None,
                    extension_host_operation: None,
                    extension_acquisition: None,
                    fixed_presentation: None,
                    frame: None,
                    refs: HashMap::new(),
                    ax: ax::Projection::default(),
                    frames: frames::Frames::default(),

                    navigation: None,
                    cursor_world: None,
                    cursor_epoch: self.epoch,
                    cursor_owner: self.owner,
                    cursor_host,
                    cursor_spec: self.cursor_spec.clone(),
                    last_turn: turn.to_owned(),
                    last_execution: execution.clone(),
                    dialogs: None,
                    downloads: None,
                    filechoosers: None,
                    dialog_host: invocation.browser_host_effects(),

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
        self.use_tab(
            &identity,
            call.invocation.turn(),
            call.invocation.execution_correlation(),
            call.cancellation,
        )
        .await?;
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
        check_input(call.cancellation)?;
        tab.check_navigation(&url).await?;
        let result = tab.request("Page.navigate", json!({"url":url})).await?;
        if let Some(error) = result.get("errorText") {
            return Err(failed(format!("navigation failed: {error}")));
        }
        tab.navigation = result["loaderId"]
            .as_str()
            .map(|loader| Navigation::Loader(loader.into()));
        tab.wait_ready(call.language).await
    }
    pub(crate) async fn retire_epoch(
        &mut self,
        cursor: &crate::cursor::Spec,
    ) -> Result<(), ToolError> {
        self.host().await.lock().await.check_owned_inputs(
            self.owner,
            None,
            None,
            Some(self.epoch),
        )?;
        self.drain_extension_controls(None, None, Some(self.epoch))
            .await?;
        for tab in self.targets.values() {
            tab.begin_disconnect();
        }
        let mut failures = Vec::new();
        if let Err(error) = self.remove_cursors(cursor).await {
            failures.push(error.to_string());
        }
        let handles: Vec<_> = self.targets.keys().cloned().collect();
        for handle in handles {
            match self.targets.get_mut(&handle).unwrap().disconnect().await {
                Ok(()) => {
                    self.targets.remove(&handle);
                }
                Err(error) => failures.push(error.to_string()),
            }
        }
        if failures.is_empty() {
            for backend in self.clipboards.values() {
                backend.store.clear().await;
            }
            self.clipboards.clear();
            self.connections.clear();
            Ok(())
        } else {
            Err(ToolError::CleanupUnconfirmed(failures.join("; ")))
        }
    }

    pub(crate) async fn close(&mut self, cursor: &crate::cursor::Spec) -> Result<(), ToolError> {
        self.host()
            .await
            .lock()
            .await
            .check_owned_inputs(self.owner, None, None, None)?;
        self.drain_extension_controls(None, None, None).await?;
        let mut failures = Vec::new();
        if let Err(error) = self.retire_epoch(cursor).await {
            failures.push(error.to_string());
        }
        let host = self.host().await;
        extension::drain_extension_cleanup(&host, self.owner, None, None, None, None).await?;
        let mut host = host.lock().await;
        let cursor_result = host.finalize_cursors(self.owner, cursor).await;
        let tabs_result = host.finish(self.owner, None, None).await;
        if let Err(error) = cursor_result {
            failures.push(error.to_string());
        }
        if let Err(error) = tabs_result {
            failures.push(error.to_string());
        }
        if failures.is_empty() {
            host.extension.retain(|(owner, _), _| *owner != self.owner);
            drop(host);
            self.extension_providers.clear();
            self.extension_errors.clear();
            self.driver
                .lock()
                .await
                .extension_browsers
                .close_owner(self.owner)
                .await;
            self.release_handoff_user().await?;
            self.host().await.lock().await.handoffs.remove(&self.owner);
            Ok(())
        } else {
            Err(ToolError::CleanupUnconfirmed(failures.join("; ")))
        }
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
        if let Some(dialogs) = &self.dialogs {
            dialogs.host_effects(None);
        }
    }

    async fn disconnect(&mut self) -> Result<(), ToolError> {
        self.check_owned_input().await?;
        self.begin_disconnect();

        self.cleanup_downloads().await?;
        self.cleanup_filechoosers().await?;
        if let Some(dialogs) = self.dialogs.as_mut() {
            dialogs.close().await?;
        }
        self.dialogs = None;
        self.dialog_host = None;
        self.clipboard_authorization = None;
        self.connection = None;
        self.origin_proof = None;
        self.navigation_admission = None;
        self.extension_claim = None;
        self.extension_wire = None;
        self.extension_host_operation = None;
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
        Ok(match self.provider.extension() {
            Some(extension)
                if extension
                    .capabilities()
                    .map_err(provider::extension_error)?
                    .attachment_preparation
                    == cua_driver_core::browser::ExtensionAttachmentPreparation::FullPreparation =>
            {
                ReadEffect::ExtensionPreparation
            }
            _ => ReadEffect::Observation,
        })
    }

    async fn authorize(
        &mut self,
        navigation: Option<&str>,
        invocation: &crate::InvocationContext<'_>,
        cancellation: &tokio_util::sync::CancellationToken,
        language: Language,
    ) -> Result<(), ToolError> {
        self.authorize_with_intent(
            navigation,
            invocation,
            cancellation,
            language,
            extension::ClaimIntent::Implicit,
        )
        .await
    }

    async fn authorize_with_intent(
        &mut self,
        navigation: Option<&str>,
        invocation: &crate::InvocationContext<'_>,
        cancellation: &tokio_util::sync::CancellationToken,
        language: Language,
        claim_intent: extension::ClaimIntent,
    ) -> Result<(), ToolError> {
        self.authorize_with_budget(
            navigation,
            invocation,
            cancellation,
            language,
            claim_intent,
            &mut None,
        )
        .await
    }

    async fn authorize_with_budget(
        &mut self,
        navigation: Option<&str>,
        invocation: &crate::InvocationContext<'_>,
        cancellation: &tokio_util::sync::CancellationToken,
        language: Language,
        claim_intent: extension::ClaimIntent,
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
            self.prepare_origin_transport_with_budget(
                invocation,
                cancellation,
                language,
                claim_intent,
                budget,
            )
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
        self.prepare_origin_transport_with_budget(
            invocation,
            cancellation,
            language,
            claim_intent,
            budget,
        )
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
        if self.provider.extension().is_some() {
            let wire = cua_driver_core::browser::ExtensionWireContext::new(
                self.cursor_owner.to_string(),
                invocation.turn(),
            )
            .map_err(failed)?;
            if let Some(socket) = self.connection.as_mut().map(TabConnection::socket_mut) {
                socket.extension_context = Some(wire.clone());
            }
            self.extension_wire = Some(wire);
        }
        let before_services_frame = if self.connection.is_some() {
            Some(read_step_for(budget, cancellation, effect, self.frame()).await?)
        } else {
            None
        };
        let services = read_step_for(
            budget,
            cancellation,
            effect,
            invocation.prepare_browser_services(access, cancellation),
        )
        .await?;
        check_input(cancellation)?;
        read_step_for(
            budget,
            cancellation,
            effect,
            self.refresh_info(BrowserCall::new(invocation, cancellation, language)),
        )
        .await?;
        if self.document() != document {
            return Err(failed(
                "document changed during browser attachment preparation",
            ));
        }
        if let Some(frame) = before_services_frame
            && read_step_for(budget, cancellation, effect, self.frame()).await? != frame
        {
            return Err(failed(
                "document changed during browser attachment preparation",
            ));
        }
        self.clipboard_authorization = services.attachment;
        self.dialog_host = services.effects;
        self.attachment_settlement = services.settlement;
        if let Some(controller) = &self.dialogs {
            controller.host_effects(self.dialog_host.clone());
        }
        if self.provider.extension().is_some() {
            self.prepare_extension_with_budget(
                invocation,
                cancellation,
                language,
                claim_intent,
                budget,
            )
            .await?;
        }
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
        if self.provider.extension().is_some() && self.extension_acquisition.is_some() {
            return self
                .authorize_extension_download_path(invocation, cancellation)
                .await;
        }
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
        if let Some(extension) = self.provider.extension() {
            if extension.is_closed() || extension.identity().generation != self.generation {
                return Err(failed("stale_tab: extension browser generation changed"));
            }
            let pending = self.session_metadata(call).await?;
            let observed = pending.resolve(&self.info.id).await?;
            if observed
                .url
                .as_deref()
                .is_some_and(extension::is_internal_url)
            {
                return Err(failed(
                    "tab_unavailable: raw tab is not in this session's visible metadata",
                ));
            }
            self.info = provider::extension_tab(observed);
            return Ok(());
        }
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
                let claim = self.extension_claim.as_ref().ok_or_else(|| {
                    failed("extension metadata requires its admitted physical claim")
                })?;
                Cdp {
                    connection: connection
                        .open_cdp_channel(claim)
                        .await
                        .map_err(provider::extension_error)?,
                    dialogs: None,
                    extension_context: Some(self.extension_wire.clone().ok_or_else(|| {
                        failed("extension CDP requires its admitted session/turn context")
                    })?),
                    preparation: match connection
                        .capabilities()
                        .map_err(provider::extension_error)?
                        .attachment_preparation
                    {
                        cua_driver_core::browser::ExtensionAttachmentPreparation::MetadataOnly => {
                            extension::PreparationTransport::NotRequired
                        }
                        cua_driver_core::browser::ExtensionAttachmentPreparation::FullPreparation
                        | cua_driver_core::browser::ExtensionAttachmentPreparation::Unknown => {
                            extension::PreparationTransport::Unadmitted
                        }
                    },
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
                let socket = self
                    .connection
                    .as_mut()
                    .map(TabConnection::socket_mut)
                    .expect("connected metadata channel");
                let controller = dialogs::Controller::start(socket.clone());
                controller.host_effects(self.dialog_host.clone());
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
fn normalized_url(url: &str) -> Result<String, ToolError> {
    let url = convenience_url(url);
    reqwest::Url::parse(&url).map_err(failed)?;
    Ok(url)
}
fn convenience_url(url: &str) -> String {
    if reqwest::Url::parse(url).is_ok() {
        url.to_owned()
    } else {
        format!("https://{url}")
    }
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
