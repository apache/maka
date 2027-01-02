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

//! Conversation endpoint and invocation-bound catalog, credentials and transport sessions.
use super::*;
use axum::{
    Router, extract::Request as HttpRequest, http::StatusCode, response::IntoResponse, routing::any,
};
use rmcp::{
    RoleServer, ServerHandler,
    model::*,
    service::RequestContext,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService,
        session::{SessionManager, local::LocalSessionManager},
    },
};
use std::sync::{Mutex, Weak};
use tokio::sync::Notify;

type Service = StreamableHttpService<Handler, LocalSessionManager>;
#[derive(Clone)]
pub(super) struct DiscoveryAttempt {
    token: String,
    listed: CancellationToken,
}
impl DiscoveryAttempt {
    pub fn bearer(&self) -> &str {
        &self.token
    }
    pub fn discovered(&self) -> bool {
        self.listed.is_cancelled()
    }
}
struct Route {
    bridge: Arc<Bridge>,
    token: String,
    attempt_stop: CancellationToken,
    manager: Arc<LocalSessionManager>,
    service: Service,
}
fn new_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}
fn build_route(
    bridge: &Arc<Bridge>,
    token: String,
    attempt_listed: CancellationToken,
    attempt_stop: CancellationToken,
    manager: Arc<LocalSessionManager>,
) -> Arc<Route> {
    let weak = Arc::downgrade(bridge);
    let mut config = StreamableHttpServerConfig::default();
    config.legacy_session_mode = true;
    config.json_response = true;
    config.max_request_body_bytes = runtime::MAX_MESSAGE_BYTES;
    config.cancellation_token = attempt_stop.clone();
    let service = StreamableHttpService::new(
        move || {
            weak.upgrade()
                .map(|bridge| Handler::new(bridge, attempt_listed.clone()))
                .ok_or_else(|| std::io::Error::other("MCP scope retired"))
        },
        manager.clone(),
        config,
    );
    Arc::new(Route {
        bridge: bridge.clone(),
        token,
        attempt_stop,
        manager,
        service,
    })
}
struct EndpointState {
    route: Option<Arc<Route>>,
    active: Weak<Bridge>,
    retired: bool,
}
pub(super) struct Endpoint {
    pub session_id: String,
    address: std::net::SocketAddr,
    url: String,
    state: Mutex<EndpointState>,
    server_stop: CancellationToken,
    server: tokio::sync::Mutex<Option<tokio::task::JoinHandle<std::io::Result<()>>>>,
}
impl Endpoint {
    pub async fn open(session_id: String) -> Result<Arc<Self>, Error> {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|e| Error::Provider(e.to_string()))?;
        let address = listener
            .local_addr()
            .map_err(|e| Error::Provider(e.to_string()))?;
        let endpoint = Arc::new(Self {
            session_id,
            address,
            url: format!("http://{address}/mcp"),
            state: Mutex::new(EndpointState {
                route: None,
                active: Weak::new(),
                retired: false,
            }),
            server_stop: CancellationToken::new(),
            server: tokio::sync::Mutex::new(None),
        });
        let weak = Arc::downgrade(&endpoint);
        let router = Router::new().route(
            "/mcp",
            any(move |request: HttpRequest| {
                let weak = weak.clone();
                async move {
                    let Some(endpoint) = weak.upgrade() else {
                        return StatusCode::GONE.into_response();
                    };
                    // Capture authority before reading the body or waiting on transport I/O.
                    let route = {
                        let state = endpoint.state.lock().expect("MCP endpoint lock poisoned");
                        state
                            .route
                            .as_ref()
                            .filter(|route| {
                                !state.retired
                                    && request
                                        .headers()
                                        .get("authorization")
                                        .and_then(|h| h.to_str().ok())
                                        .is_some_and(|h| {
                                            h.strip_prefix("Bearer ") == Some(route.token.as_str())
                                        })
                            })
                            .cloned()
                    };
                    let Some(route) = route else {
                        return StatusCode::UNAUTHORIZED.into_response();
                    };
                    route.handle(request).await
                }
            }),
        );
        let stopped = endpoint.server_stop.clone();
        *endpoint.server.lock().await = Some(tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(stopped.cancelled_owned())
                .await
        }));
        Ok(endpoint)
    }
    pub async fn local_addr(&self) -> Result<std::net::SocketAddr, Error> {
        let server = self.server.lock().await;
        if self.server_stop.is_cancelled()
            || self
                .state
                .lock()
                .expect("MCP endpoint lock poisoned")
                .retired
            || !server.as_ref().is_some_and(|task| !task.is_finished())
        {
            return Err(Error::Retired);
        }
        Ok(self.address)
    }
    pub fn bind(
        self: &Arc<Self>,
        tools: tools::Tools,
        directory: PathBuf,
        history_delivery: history::HistoryDelivery,
    ) -> Result<Arc<Bridge>, Error> {
        self.bind_backend(
            tools::ToolBackend::Local(Box::new(tools)),
            directory,
            history_delivery,
        )
    }

    pub fn bind_remote(
        self: &Arc<Self>,
        proxy: tools::RemoteToolProxy,
        directory: PathBuf,
        history_delivery: history::HistoryDelivery,
    ) -> Result<Arc<Bridge>, Error> {
        self.bind_backend(
            tools::ToolBackend::Remote(proxy),
            directory,
            history_delivery,
        )
    }

    fn bind_backend(
        self: &Arc<Self>,
        tools: tools::ToolBackend,
        directory: PathBuf,
        history_delivery: history::HistoryDelivery,
    ) -> Result<Arc<Bridge>, Error> {
        let definitions = tools.definitions();
        let mut state = self.state.lock().expect("MCP endpoint lock poisoned");
        if state.retired || self.server_stop.is_cancelled() {
            return Err(Error::Retired);
        }
        if state
            .active
            .upgrade()
            .is_some_and(|bridge| !bridge.drained())
        {
            return Err(Error::Invalid(
                "Previous Host MCP scope has not drained".into(),
            ));
        }
        let initial_token = new_token();
        let initial_listed = CancellationToken::new();
        let sessions_stop = CancellationToken::new();
        let initial_manager = Arc::new(LocalSessionManager::default());
        let bridge = Arc::new(Bridge {
            finish: tools.finish_signal(),
            finish_acked: CancellationToken::new(),
            tools,
            history_delivery,
            endpoint: Arc::downgrade(self),
            catalog: definitions,
            state: Mutex::new(Admission {
                phase: Phase::Opening,
                pending: 0,
                requests: 0,
                completed_calls: 0,
                handlers: 0,
                failure: None,
            }),
            changed: Notify::new(),
            cancelled: CancellationToken::new(),
            failed: CancellationToken::new(),
            listed: initial_listed.clone(),
            url: self.url.clone(),
            directory,
            token: initial_token.clone(),
            sessions_stop: sessions_stop.clone(),
            managers: Mutex::new(vec![initial_manager.clone()]),
            closing: tokio::sync::Mutex::new(()),
        });
        let route = build_route(
            &bridge,
            initial_token,
            initial_listed,
            sessions_stop.child_token(),
            initial_manager,
        );
        state.active = Arc::downgrade(&bridge);
        state.route = Some(route);
        Ok(bridge)
    }
    pub async fn finish(&self) -> Result<(), Error> {
        let bridge = {
            let mut state = self.state.lock().expect("MCP endpoint lock poisoned");
            state.retired = true;
            state.active.upgrade()
        };
        let drained = match bridge {
            Some(bridge) => {
                // Business failures belong to the canonical effect receipt. Only
                // still-live Host resources prevent this transport's retirement.
                let _business = bridge.close().await;
                bridge.drained()
            }
            None => true,
        };
        self.server_stop.cancel();
        let mut server = self.server.lock().await;
        if let Some(task) = server.as_mut() {
            tokio::time::timeout(Duration::from_secs(5), task)
                .await
                .map_err(|_| Error::CleanupUnconfirmed)?
                .map_err(|_| Error::CleanupUnconfirmed)?
                .map_err(|_| Error::CleanupUnconfirmed)?;
            *server = None;
        }
        if !drained {
            return Err(Error::CleanupUnconfirmed);
        }
        Ok(())
    }
}
impl Drop for Endpoint {
    fn drop(&mut self) {
        self.server_stop.cancel();
    }
}
impl Route {
    async fn handle(&self, request: HttpRequest) -> axum::response::Response {
        let Some(_request) = self.bridge.begin_request() else {
            return StatusCode::UNAUTHORIZED.into_response();
        };
        let work = async {
            // Newer stateless MCP revisions must not silently ignore a stale session header.
            if let Some(id) = request.headers().get("mcp-session-id") {
                let Ok(id) = id.to_str() else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                match self.manager.has_session(&id.to_owned().into()).await {
                    Ok(true) => {}
                    Ok(false) => return StatusCode::NOT_FOUND.into_response(),
                    Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                }
            }
            self.service.handle(request).await.into_response()
        };
        tokio::select! { biased;
            () = self.bridge.cancelled.cancelled() => StatusCode::UNAUTHORIZED.into_response(),
            () = self.attempt_stop.cancelled() => StatusCode::UNAUTHORIZED.into_response(),
            response = work => response,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Opening,
    Open,
    Closed,
}
struct Admission {
    phase: Phase,
    pending: usize,
    requests: usize,
    completed_calls: usize,
    handlers: usize,
    failure: Option<Error>,
}
impl Admission {
    fn idle(&self) -> bool {
        self.pending == 0 && self.requests == 0
    }
}
struct RequestGuard(Arc<Bridge>);
impl Drop for RequestGuard {
    fn drop(&mut self) {
        self.0
            .state
            .lock()
            .expect("MCP admission lock poisoned")
            .requests -= 1;
        self.0.changed.notify_waiters();
    }
}
pub(super) struct Bridge {
    tools: tools::ToolBackend,
    history_delivery: history::HistoryDelivery,
    endpoint: Weak<Endpoint>,
    catalog: Vec<Value>,
    state: Mutex<Admission>,
    changed: Notify,
    pub finish: CancellationToken,
    pub finish_acked: CancellationToken,
    pub cancelled: CancellationToken,
    pub failed: CancellationToken,
    pub listed: CancellationToken,
    pub url: String,
    directory: PathBuf,
    token: String,
    sessions_stop: CancellationToken,
    managers: Mutex<Vec<Arc<LocalSessionManager>>>,
    closing: tokio::sync::Mutex<()>,
}
impl maka_agent_ports::executor::RootSettlementOwner for Bridge {
    fn original_root_cleanup(&self) -> OperationCleanup {
        if self.drained() {
            OperationCleanup::Confirmed
        } else {
            OperationCleanup::Unconfirmed
        }
    }
    fn original_root_cleanup_signal(self: Arc<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            loop {
                let notified = self.changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.drained() {
                    return;
                }
                notified.await;
            }
        })
    }
}

impl Bridge {
    fn begin_request(self: &Arc<Self>) -> Option<RequestGuard> {
        let mut state = self.state.lock().expect("MCP admission lock poisoned");
        if state.phase == Phase::Closed {
            return None;
        }
        state.requests += 1;
        Some(RequestGuard(self.clone()))
    }
    pub fn bearer(&self) -> &str {
        &self.token
    }
    pub fn initial_discovery_attempt(&self) -> DiscoveryAttempt {
        DiscoveryAttempt {
            token: self.token.clone(),
            listed: self.listed.clone(),
        }
    }
    pub fn rotate_discovery_attempt(self: &Arc<Self>) -> Result<DiscoveryAttempt, Error> {
        let endpoint = self.endpoint.upgrade().ok_or(Error::Retired)?;
        let token = new_token();
        let listed = CancellationToken::new();
        let attempt_stop = self.sessions_stop.child_token();
        let manager = Arc::new(LocalSessionManager::default());
        let next_route = build_route(
            self,
            token.clone(),
            listed.clone(),
            attempt_stop,
            manager.clone(),
        );
        let old_route = {
            let mut endpoint_state = endpoint.state.lock().expect("MCP endpoint lock poisoned");
            if endpoint_state.retired {
                return Err(Error::Retired);
            }
            if !endpoint_state
                .route
                .as_ref()
                .is_some_and(|route| std::ptr::eq(route.bridge.as_ref(), self.as_ref()))
            {
                return Err(Error::Retired);
            }
            let bridge_state = self.state.lock().expect("MCP admission lock poisoned");
            if bridge_state.phase != Phase::Opening {
                return Err(Error::Cancelled);
            }
            endpoint_state.route.replace(next_route)
        };
        self.managers
            .lock()
            .expect("MCP session managers lock poisoned")
            .push(manager);
        if let Some(old_route) = old_route {
            old_route.attempt_stop.cancel();
        }
        Ok(DiscoveryAttempt { token, listed })
    }
    pub fn directory(&self) -> &std::path::Path {
        &self.directory
    }
    pub fn definitions(&self) -> &[Value] {
        &self.catalog
    }
    pub fn history_delivery(&self) -> history::HistoryDelivery {
        self.history_delivery
    }
    pub(crate) fn recall_guidance_surface(&self) -> tools::RecallGuidanceSurface {
        self.tools.recall_guidance_surface()
    }
    pub fn claude(&self) -> Value {
        serde_json::json!({"mcpServers":{"maka":{"type":"http","url":self.url,"headers":{"Authorization":format!("Bearer {}", self.token)}}}})
    }
    pub async fn wait_idle_after_finish(&self) -> usize {
        self.finish.cancelled().await;
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let state = self.state.lock().expect("MCP admission lock poisoned");
                if state.idle() {
                    return state.completed_calls;
                }
            }
            changed.await;
        }
    }
    pub fn admit(&self) -> Result<(), Error> {
        let mut state = self.state.lock().expect("MCP admission lock poisoned");
        if state.phase == Phase::Closed {
            return Err(Error::Cancelled);
        }
        state.phase = Phase::Open;
        Ok(())
    }
    pub fn close_admission(&self) {
        self.state
            .lock()
            .expect("MCP admission lock poisoned")
            .phase = Phase::Closed;
        self.cancelled.cancel();
        self.changed.notify_waiters();
    }
    pub async fn close(&self) -> Result<(), Error> {
        let _closing = self.closing.lock().await;
        self.close_admission();
        if let Some(endpoint) = self.endpoint.upgrade() {
            let mut state = endpoint.state.lock().expect("MCP endpoint lock poisoned");
            if state
                .route
                .as_ref()
                .is_some_and(|route| std::ptr::eq(route.bridge.as_ref(), self))
            {
                state.route = None;
            }
        }
        loop {
            let changed = self.changed.notified();
            if self
                .state
                .lock()
                .expect("MCP admission lock poisoned")
                .idle()
            {
                break;
            }
            changed.await;
        }
        self.sessions_stop.cancel();
        let managers = self
            .managers
            .lock()
            .expect("MCP session managers lock poisoned")
            .clone();
        let close_sessions = async {
            for manager in managers {
                let ids: Vec<_> = manager.sessions.read().await.keys().cloned().collect();
                for id in ids {
                    manager
                        .close_session(&id)
                        .await
                        .map_err(|_| Error::CleanupUnconfirmed)?;
                }
            }
            // LocalSessionManager::close_session enqueues Close; handler drop proves worker exit.
            loop {
                let changed = self.changed.notified();
                if self
                    .state
                    .lock()
                    .expect("MCP admission lock poisoned")
                    .handlers
                    == 0
                {
                    break;
                }
                changed.await;
            }
            Ok::<_, Error>(())
        };
        tokio::time::timeout(Duration::from_secs(5), close_sessions)
            .await
            .map_err(|_| Error::CleanupUnconfirmed)??;
        self.state
            .lock()
            .expect("MCP admission lock poisoned")
            .failure
            .clone()
            .map_or(Ok(()), Err)
    }
    pub(super) fn drained(&self) -> bool {
        let state = self.state.lock().expect("MCP admission lock poisoned");
        state.phase == Phase::Closed && state.idle() && state.handlers == 0
    }
    #[cfg(test)]
    pub(super) fn set_call_counts_for_test(&self, pending: usize, completed_calls: usize) {
        let mut state = self.state.lock().expect("MCP admission lock poisoned");
        state.pending = pending;
        state.completed_calls = completed_calls;
        self.changed.notify_waiters();
    }
    async fn call(
        self: &Arc<Self>,
        request: CallToolRequestParams,
        client_cancel: CancellationToken,
    ) -> Result<CallToolResponse, rmcp::ErrorData> {
        let (send, receive) = tokio::sync::oneshot::channel();
        {
            let mut state = self.state.lock().expect("MCP admission lock poisoned");
            if state.phase != Phase::Open {
                return Err(rmcp::ErrorData::invalid_request(
                    "Host tool admission closed",
                    None,
                ));
            }
            if self.finish.is_cancelled() {
                state.completed_calls += 1;
                return Ok(
                    CallToolResult::error(vec![ContentBlock::text(super::TURN_ENDED)]).into(),
                );
            }
            state.pending += 1;
            let bridge = self.clone();
            let call_cancel = self.cancelled.child_token();
            let work = self.tools.invoke(
                request.name.into_owned(),
                Value::Object(request.arguments.unwrap_or_default()),
                call_cancel.clone(),
            );
            // This worker survives client cancellation/disconnect. Only its original outcome settles T1.
            tokio::spawn(async move {
                let mut work = AssertUnwindSafe(work).catch_unwind();
                let result = tokio::select! {
                    result = &mut work => result,
                    () = client_cancel.cancelled() => { call_cancel.cancel(); work.await },
                };
                let (reply, fatal) = result.unwrap_or_else(|_| (
                    serde_json::json!({"isError":true,"content":[{"type":"text","text":"Host tool outcome is unknown"}]}),
                    Some(Error::Unknown),
                ));
                {
                    let mut state = bridge.state.lock().expect("MCP admission lock poisoned");
                    if let Some(fatal) = fatal {
                        if state.failure.is_none() || matches!(fatal, Error::CleanupUnconfirmed) {
                            state.failure = Some(fatal);
                        }
                        state.phase = Phase::Closed;
                        bridge.failed.cancel();
                        bridge.cancelled.cancel();
                    }
                    state.pending -= 1;
                    state.completed_calls += 1;
                }
                let _ = send.send(reply);
                bridge.changed.notify_waiters();
            });
        }
        let reply = receive
            .await
            .map_err(|_| rmcp::ErrorData::internal_error("Host tool owner lost", None))?;
        serde_json::from_value::<CallToolResult>(reply)
            .map(Into::into)
            .map_err(|_| rmcp::ErrorData::internal_error("Invalid Host tool projection", None))
    }
}
struct Handler {
    bridge: Arc<Bridge>,
    attempt_listed: CancellationToken,
}
impl Handler {
    fn new(bridge: Arc<Bridge>, attempt_listed: CancellationToken) -> Self {
        bridge
            .state
            .lock()
            .expect("MCP admission lock poisoned")
            .handlers += 1;
        Self {
            bridge,
            attempt_listed,
        }
    }

    fn complete_list_tools(&self) -> Result<ListToolsResult, rmcp::ErrorData> {
        let result = serde_json::from_value(serde_json::json!({"tools":self.bridge.definitions()}))
            .map_err(|_| rmcp::ErrorData::internal_error("Invalid Host catalog", None));
        if result.is_ok() {
            self.attempt_listed.cancel();
            self.bridge.listed.cancel();
        }
        result
    }
}
impl Clone for Handler {
    fn clone(&self) -> Self {
        Self::new(self.bridge.clone(), self.attempt_listed.clone())
    }
}
impl Drop for Handler {
    fn drop(&mut self) {
        self.bridge
            .state
            .lock()
            .expect("MCP admission lock poisoned")
            .handlers -= 1;
        self.bridge.changed.notify_waiters();
    }
}
impl ServerHandler for Handler {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.instructions = Some(server_instructions(
            self.bridge.history_delivery(),
            self.bridge.recall_guidance_surface(),
        ));
        info
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, rmcp::ErrorData> {
        self.complete_list_tools()
    }
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, rmcp::ErrorData> {
        self.bridge.call(request, context.ct).await
    }
}

pub(super) fn post_compaction_guidance(
    surface: tools::RecallGuidanceSurface,
    exec_tool_name: &str,
) -> Option<String> {
    use tools::ToolExposure;

    let recall_call = match surface.recall {
        Some(ToolExposure::Direct) => Some("Maka's Recall tool directly".to_owned()),
        Some(ToolExposure::Nested) => Some(format!("tools.Recall inside {exec_tool_name}")),
        None => None,
    };
    let notes_call = match surface.note_read {
        Some(ToolExposure::Direct) => Some(match surface.note_search {
            Some(ToolExposure::Direct) => "NoteRead/NoteSearch directly".to_owned(),
            _ => "NoteRead directly".to_owned(),
        }),
        Some(ToolExposure::Nested) => Some(match surface.note_search {
            Some(ToolExposure::Nested) => {
                format!("tools.NoteRead/tools.NoteSearch inside {exec_tool_name}")
            }
            _ => format!("tools.NoteRead inside {exec_tool_name}"),
        }),
        None => None,
    };
    let (action, target) = match (recall_call, notes_call) {
        (Some(recall), Some(notes)) => (
            format!("{recall} and {notes}"),
            "original decisions and design docs",
        ),
        (Some(recall), None) => (recall, "original decisions"),
        (None, Some(notes)) => (notes, "original design docs"),
        (None, None) => return None,
    };
    let mut text = format!(
        "If conversation context was compacted or restored from a summary (native or external CLI internal compaction), never guess specs from brief summary phrases before continuing a pre-compaction multi-stage plan, changing architecture or code, or delegating workers: call {action} first to verify {target}."
    );
    if surface.recall.is_some() {
        text.push_str(
            " Authoritative history across restarts and compactions lives in Maka; prefer Maka Recall over scattered local CLI logs.",
        );
    }
    Some(text)
}

fn server_instructions(
    delivery: history::HistoryDelivery,
    surface: tools::RecallGuidanceSurface,
) -> String {
    let base = match delivery {
        history::HistoryDelivery::File => {
            "Maka Host tools for workspace files, shell processes, session/Room coordination (`maka://session/<id>`), presets, goals, and computer automation. Pass `maka://` resource URIs directly to Maka's `Read` tool (or `tools.Read(...)` in Code Mode) or use `Session*` tools."
        }
        history::HistoryDelivery::InlineOnly => {
            "Maka Host tools for workspace files, shell processes, session/Room coordination, presets, goals, and computer automation. Prior context is bounded inline evidence; use only the tools exposed in this session and do not assume an unavailable Read tool."
        }
        history::HistoryDelivery::InlineOrResource => {
            "Maka Host tools for workspace files, shell processes, session/Room coordination (`maka://session/<id>`), presets, goals, and computer automation. When the prompt provides a `maka://` history resource, pass it to Maka's `Read` tool (or `tools.Read(...)` in Code Mode) and paginate with the returned `next`; otherwise use only tools exposed in this session."
        }
    };
    match post_compaction_guidance(surface, "exec") {
        Some(extra) => format!("{base} {extra}"),
        None => base.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn late_in_flight_list_tools_from_retired_attempt_cannot_satisfy_rotated_attempt() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::open("test-mcp-rotation".into()).await.unwrap();
        let proxy = tools::RemoteToolProxy {
            definitions: vec![json!({
                "name": "exec",
                "description": "Code mode with nested tools",
                "inputSchema": {"type": "object", "properties": {}}
            })],
            finish: CancellationToken::new(),
            invoke: Arc::new(|_, _, _| {
                Box::pin(async { (json!({"isError": false, "content": []}), None) })
            }),
        };
        let bridge = endpoint
            .bind_remote(
                proxy,
                dir.path().join("mcp"),
                history::HistoryDelivery::InlineOrResource,
            )
            .unwrap();
        assert_eq!(
            bridge.history_delivery(),
            history::HistoryDelivery::InlineOrResource
        );

        let attempt_0 = bridge.initial_discovery_attempt();
        // Simulate an attempt-0 handler that already entered Host handling before rotation.
        let in_flight_handler_0 = Handler::new(bridge.clone(), attempt_0.listed.clone());

        let info = in_flight_handler_0.get_info();
        assert!(
            info.instructions
                .unwrap()
                .contains("paginate with the returned `next`")
        );
        let attempt_1 = bridge.rotate_discovery_attempt().unwrap();
        assert_ne!(attempt_0.bearer(), attempt_1.bearer());

        // Attempt 0's in-flight tools/list finishes AFTER attempt 1 has started.
        let _ = in_flight_handler_0.complete_list_tools().unwrap();
        drop(in_flight_handler_0);

        assert!(attempt_0.discovered());
        assert!(
            !attempt_1.discovered(),
            "retired attempt's late tools/list must not satisfy the rotated attempt"
        );

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let stale_resp = client
            .post(&bridge.url)
            .header("Authorization", format!("Bearer {}", attempt_0.bearer()))
            .header("Accept", "application/json, text/event-stream")
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": {"name": "stale-worker", "version": "1.6.4"}
                }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(stale_resp.status(), StatusCode::UNAUTHORIZED);
        assert!(!attempt_1.discovered());

        // Fresh attempt-1 worker authenticates with the rotated token and discovers tools.
        let init_resp = client
            .post(&bridge.url)
            .header("Authorization", format!("Bearer {}", attempt_1.bearer()))
            .header("Accept", "application/json, text/event-stream")
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": {"name": "fresh-worker", "version": "1.6.4"}
                }
            }))
            .send()
            .await
            .unwrap();
        assert!(init_resp.status().is_success());
        let sid = init_resp
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let _ = init_resp.text().await.unwrap();

        let mut notify = client
            .post(&bridge.url)
            .header("Authorization", format!("Bearer {}", attempt_1.bearer()))
            .header("Accept", "application/json, text/event-stream")
            .json(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        if let Some(sid) = sid.as_deref() {
            notify = notify.header("mcp-session-id", sid);
        }
        assert!(notify.send().await.unwrap().status().is_success());

        let mut list = client
            .post(&bridge.url)
            .header("Authorization", format!("Bearer {}", attempt_1.bearer()))
            .header("Accept", "application/json, text/event-stream")
            .json(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}));
        if let Some(sid) = sid.as_deref() {
            list = list.header("mcp-session-id", sid);
        }
        assert!(list.send().await.unwrap().status().is_success());
        assert!(attempt_1.discovered());

        endpoint.finish().await.unwrap();
    }

    #[test]
    fn server_instructions_match_actual_tool_exposure_contract() {
        use tools::{RecallGuidanceSurface, ToolExposure};

        // Baka external session: Recall is DirectOnly, NoteRead/NoteSearch are nested in exec.
        let baka_surface = RecallGuidanceSurface {
            recall: Some(ToolExposure::Direct),
            note_read: Some(ToolExposure::Nested),
            note_search: Some(ToolExposure::Nested),
        };
        let baka_text =
            server_instructions(history::HistoryDelivery::InlineOrResource, baka_surface);
        assert!(
            baka_text.contains("Maka's Recall tool directly"),
            "{baka_text}"
        );
        assert!(
            !baka_text.contains("tools.Recall"),
            "Baka Recall is DirectOnly: {baka_text}"
        );
        assert!(
            baka_text.contains("tools.NoteRead/tools.NoteSearch inside exec"),
            "{baka_text}"
        );
        assert!(baka_text.contains("Authoritative history"), "{baka_text}");

        // Ordinary external session: Recall and NoteRead/NoteSearch are nested in exec.
        let ordinary_surface = RecallGuidanceSurface {
            recall: Some(ToolExposure::Nested),
            note_read: Some(ToolExposure::Nested),
            note_search: Some(ToolExposure::Nested),
        };
        for delivery in [
            history::HistoryDelivery::File,
            history::HistoryDelivery::InlineOnly,
            history::HistoryDelivery::InlineOrResource,
        ] {
            let text = server_instructions(delivery, ordinary_surface);
            assert!(
                text.contains("tools.Recall inside exec"),
                "{delivery:?}: {text}"
            );
            assert!(
                text.contains("tools.NoteRead/tools.NoteSearch inside exec"),
                "{delivery:?}: {text}"
            );
            assert!(
                text.contains("Authoritative history"),
                "{delivery:?}: {text}"
            );
        }

        // Restricted external session (e.g. Read-only, no Recall or NoteRead): zero bogus guidance.
        let read_only = server_instructions(
            history::HistoryDelivery::InlineOrResource,
            RecallGuidanceSurface::default(),
        );
        assert!(!read_only.contains("Recall"), "{read_only}");
        assert!(!read_only.contains("NoteRead"), "{read_only}");
        assert!(!read_only.contains("Authoritative history"), "{read_only}");

        // RemoteToolProxy derives direct Recall + deferred NoteRead/NoteSearch accurately.
        let remote_baka = tools::ToolBackend::Remote(tools::RemoteToolProxy {
            definitions: vec![
                json!({
                    "name": "exec",
                    "description": "Code mode\n// Deferred tools callable via tools.<name>(input) (inspect schemas in ALL_TOOLS): NoteRead, NoteSearch, SessionRead\n",
                    "inputSchema": {"type": "object", "properties": {}}
                }),
                json!({
                    "name": "Recall",
                    "description": "Direct recall",
                    "inputSchema": {"type": "object", "properties": {}}
                }),
            ],
            finish: CancellationToken::new(),
            invoke: Arc::new(|_, _, _| Box::pin(async { (json!({}), None) })),
        });
        assert_eq!(remote_baka.recall_guidance_surface(), baka_surface);

        let remote_read_only = tools::ToolBackend::Remote(tools::RemoteToolProxy {
            definitions: vec![json!({
                "name": "exec",
                "description": "declare const tools: {\nRead(input: any): Promise<any>;\n};\n",
                "inputSchema": {"type": "object", "properties": {}}
            })],
            finish: CancellationToken::new(),
            invoke: Arc::new(|_, _, _| Box::pin(async { (json!({}), None) })),
        });
        assert_eq!(
            remote_read_only.recall_guidance_surface(),
            RecallGuidanceSurface::default()
        );
    }
}
