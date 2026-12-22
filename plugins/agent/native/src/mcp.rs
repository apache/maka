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

pub(crate) mod files;
mod projects;
pub(crate) use projects::{
    Catalog, ClientGeneration, LiveServer, McpLayerOrigin, Prepared, Projects,
};

use crate::owner::access::RunAccess;
use maka_agent_api::{contract::WorkspaceAccess, session::ResolvedConfiguration};
use maka_agent_authority::permissions::Access;
use maka_agent_facts::{
    configuration::mcp::{ServerConfiguration, Transport},
    tool_call::ToolRejection,
    tools::{
        PreparationFuture, PreparedEffect, ToolCallContext, ToolError, ToolHandler, ToolNesting,
        ToolPreparer, ToolRegistration, ToolSemantics,
    },
};
use maka_mcp::Connection;
use maka_tool_catalog::input::Projection;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

// Display only. Request URLs and persisted configuration retain their full query.
pub(crate) fn display_http_url(raw: &str) -> Option<(String, bool)> {
    let mut url = reqwest::Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let has_query = url.query().is_some();
    if has_query {
        url.set_query(None);
        Some((url.into(), true))
    } else {
        Some((raw.to_owned(), false))
    }
}

#[derive(Clone)]
pub(crate) struct CleanupMaterial {
    _connections: Vec<Connection>,
    original: Vec<maka_mcp::CleanupMaterial>,
}
impl std::fmt::Debug for CleanupMaterial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CleanupMaterial { original_servers: .. }")
    }
}
impl CleanupMaterial {
    /// Observe the same runtime owners; this issues neither another close nor an ACK.
    pub async fn closed(&self) -> Result<(), String> {
        futures_util::future::try_join_all(self.original.iter().map(|owner| owner.closed()))
            .await
            .map(|_| ())
    }
}
#[derive(Debug)]
pub(crate) struct StartupError {
    pub message: String,
    pub material: Option<CleanupMaterial>,
}
impl StartupError {
    fn clean(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            material: None,
        }
    }
}
pub(crate) async fn capture_http_route(
    configuration: &maka_config::ConfigurationStore,
) -> Result<maka_network::Policy, &'static str> {
    let network = configuration
        .network_configuration()
        .await
        .map_err(|_| "MCP network settings are unavailable")?;
    maka_network::Policy::from_host_settings(&network.proxy, network.password.as_deref())
        .await
        .map_err(|error| match error {
            maka_network::Error::ProxyDiscovery(_) => "MCP system proxy discovery failed",
            _ => "MCP network settings are invalid",
        })
}

#[derive(Clone, Debug)]
pub(crate) struct CloseError {
    pub message: String,
    pub material: CleanupMaterial,
}
impl std::fmt::Display for StartupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::fmt::Display for CloseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for StartupError {}
impl std::error::Error for CloseError {}

#[derive(Clone)]
struct Server {
    name: String,
    // A new external protocol session is a new authority generation.
    // Previously admitted work cannot silently acquire its replacement.
    generation: String,
    connection: Connection,
    live_bindings: Vec<LiveBinding>,
}
impl Server {
    fn new(config: &ServerConfiguration, generation: String, connection: Connection) -> Self {
        let live_bindings = connection
            .tools()
            .iter()
            .map(|tool| {
                let mut definition = tool.definition.clone();
                let (input_projection, input_schema) = Projection::project(definition.input_schema);
                definition.input_schema = input_schema;
                LiveBinding {
                    binding: Binding {
                        connection: connection.clone(),
                        name: definition.name.clone(),
                        remote_name: tool.remote_name.clone(),
                        server: config.name.clone(),
                        generation: generation.clone(),
                        input_projection,
                    },
                    definition,
                }
            })
            .collect();
        Self {
            name: config.name.clone(),
            generation,
            connection,
            live_bindings,
        }
    }
    /// This server with its current tools, or `None` if it has to be started again.
    async fn reuse(
        &self,
        config: &ServerConfiguration,
        cancellation: &CancellationToken,
    ) -> Option<Self> {
        if !self.connection.available() {
            return None;
        }
        if !self.connection.tools_changed() {
            return Some(self.clone());
        }
        match self.connection.refresh(config, cancellation).await {
            Ok(connection) => Some(Self::new(config, self.generation.clone(), connection)),
            Err(error) => {
                tracing::warn!(server = %config.name, %error, "MCP tools could not be listed again; reconnecting");
                None
            }
        }
    }
}
#[derive(Default)]
pub(crate) struct Servers {
    servers: Vec<Server>,
    pub names: BTreeMap<String, Vec<String>>,
    pub registrations: Vec<ToolRegistration>,
    pub bindings: BTreeMap<String, Option<String>>,
    pub(super) live_bindings: Vec<LiveBinding>,
}
impl Servers {
    pub async fn open(
        configurations: &[ServerConfiguration],
        configuration: &maka_config::ConfigurationStore,
    ) -> Result<Self, StartupError> {
        Self::open_cancellable(configurations, configuration, CancellationToken::new()).await
    }
    pub async fn open_cancellable(
        configurations: &[ServerConfiguration],
        configuration: &maka_config::ConfigurationStore,
        cancellation: CancellationToken,
    ) -> Result<Self, StartupError> {
        Self::reopen(None, configurations, configuration, cancellation).await
    }
    /// Opens the configured servers. A server whose connection in `previous` is still
    /// available keeps that connection and its generation, and lists its tools again if
    /// they changed; only the others start.
    pub(super) async fn reopen(
        previous: Option<&Self>,
        configurations: &[ServerConfiguration],
        configuration: &maka_config::ConfigurationStore,
        cancellation: CancellationToken,
    ) -> Result<Self, StartupError> {
        let mut servers = Self::default();
        if configurations.is_empty() {
            return Ok(servers);
        }
        let mut names = BTreeSet::new();
        for config in configurations {
            maka_mcp::validate(config).map_err(StartupError::clean)?;
            if !names.insert(&config.name) {
                return Err(StartupError::clean("MCP server names must be unique"));
            }
        }
        let reused = configurations.iter().map(|config| {
            let server = previous
                .and_then(|previous| previous.servers.iter().find(|s| s.name == config.name));
            let cancellation = &cancellation;
            async move { server?.reuse(config, cancellation).await }
        });
        let mut slots: Vec<Option<Server>> = futures_util::future::join_all(reused).await;
        let to_connect: Vec<(usize, &ServerConfiguration)> = configurations
            .iter()
            .enumerate()
            .filter(|(index, _)| slots[*index].is_none())
            .collect();
        let http_route = if to_connect
            .iter()
            .any(|(_, config)| matches!(config.transport, Transport::StreamableHttp { .. }))
        {
            Some(
                capture_http_route(configuration)
                    .await
                    .map_err(StartupError::clean)?,
            )
        } else {
            None
        };
        let batch_cancel = cancellation.child_token();
        let root_error: Arc<std::sync::OnceLock<String>> = Arc::new(std::sync::OnceLock::new());
        let outcomes =
            futures_util::future::join_all(to_connect.into_iter().map(|(index, config)| {
                let route = match &config.transport {
                    Transport::Stdio { .. } => maka_network::Policy::default(),
                    Transport::StreamableHttp { .. } => http_route
                        .as_ref()
                        .expect("HTTP route captured for StreamableHttp transport")
                        .clone(),
                };
                let cancel = batch_cancel.clone();
                let sibling_cancel = batch_cancel.clone();
                let root_error = root_error.clone();
                async move {
                    let result = Connection::connect_cancellable(config.clone(), route, cancel)
                        .await
                        .map_err(|error| {
                            let formatted =
                                format!("MCP server {}: {}", config.name, error.message);
                            if !sibling_cancel.is_cancelled() {
                                let _ = root_error.set(formatted.clone());
                            }
                            sibling_cancel.cancel();
                            (formatted, error.material)
                        });
                    (index, config, result)
                }
            }))
            .await;
        let mut first_error: Option<String> = None;
        let mut original_cleanup = Vec::new();
        let mut newly_opened = Vec::new();
        for (index, config, result) in outcomes {
            match result {
                Ok(connection) => {
                    newly_opened.push((index, config, connection));
                }
                Err((message, material)) => {
                    if first_error.is_none() {
                        first_error = Some(message);
                    }
                    if let Some(material) = material {
                        original_cleanup.push(material);
                    }
                }
            }
        }
        if let Some(mut message) = root_error.get().cloned().or(first_error) {
            let mut started = Self::default();
            for (_, config, connection) in newly_opened {
                started.servers.push(Server {
                    name: config.name.clone(),
                    generation: String::new(),
                    connection,
                    live_bindings: Vec::new(),
                });
            }
            if let Err(cleanup) = started.close().await {
                message.push_str(&format!("; {}", cleanup.message));
                original_cleanup.extend(cleanup.material.original);
            }
            let material = (!original_cleanup.is_empty()).then(|| CleanupMaterial {
                _connections: started.connections(),
                original: original_cleanup,
            });
            return Err(StartupError { message, material });
        }
        for (index, config, connection) in newly_opened {
            let generation = format!("mcp:{}:{}", config.name, uuid::Uuid::new_v4());
            slots[index] = Some(Server::new(config, generation, connection));
        }
        for server in slots.into_iter().flatten() {
            servers.push(server);
        }
        Ok(servers)
    }
    fn push(&mut self, server: Server) {
        self.names.insert(
            server.name.clone(),
            server
                .live_bindings
                .iter()
                .map(|live| live.name().to_owned())
                .collect(),
        );
        for live in &server.live_bindings {
            self.bindings
                .insert(live.name().to_owned(), Some(server.generation.clone()));
            self.registrations.push(live.declaration());
            self.live_bindings.push(live.clone());
        }
        self.servers.push(server);
    }
    /// Only the connections that `kept` does not hold, so that closing them leaves `kept` open.
    pub(super) fn except(&self, kept: Option<&Self>) -> Self {
        Self {
            servers: self
                .servers
                .iter()
                .filter(|server| {
                    !kept.is_some_and(|kept| {
                        kept.servers
                            .iter()
                            .any(|other| other.generation == server.generation)
                    })
                })
                .cloned()
                .collect(),
            ..Self::default()
        }
    }
    /// Every connection is open and its tools are the ones this layer captured.
    pub(super) fn current(&self) -> bool {
        self.servers
            .iter()
            .all(|server| server.connection.available() && !server.connection.tools_changed())
    }
    pub(crate) fn server_connections(&self) -> impl Iterator<Item = (&str, &Connection)> {
        self.servers
            .iter()
            .map(|server| (server.name.as_str(), &server.connection))
    }
    fn connections(&self) -> Vec<Connection> {
        self.servers
            .iter()
            .map(|server| server.connection.clone())
            .collect()
    }
    pub async fn close(&self) -> Result<(), CloseError> {
        let results = futures_util::future::join_all(
            self.servers.iter().map(|server| server.connection.close()),
        )
        .await;
        let mut message = None;
        let mut original = Vec::new();
        for result in results {
            if let Err(cause) = result {
                message.get_or_insert(cause.message);
                original.push(cause.material);
            }
        }
        match message {
            Some(message) => Err(CloseError {
                message,
                material: CleanupMaterial {
                    _connections: self.connections(),
                    original,
                },
            }),
            None => Ok(()),
        }
    }
}
#[derive(Clone)]
pub(super) struct LiveBinding {
    definition: maka_agent_facts::tools::ToolDefinition,
    binding: Binding,
}
impl LiveBinding {
    pub(super) fn available(&self) -> bool {
        self.binding.connection.available()
    }
    pub(crate) fn name(&self) -> &str {
        &self.definition.name
    }
    pub(crate) fn invoke_background(
        &self,
        input: serde_json::Value,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> maka_agent_facts::tools::ToolFuture {
        let connection = self.binding.connection.clone();
        let remote = self.binding.remote_name.clone();
        let input_projection = self.binding.input_projection;
        Box::pin(async move {
            if !connection.available() {
                return Err(ToolError::Failed("MCP server is unavailable".into()));
            }
            if cancellation.is_cancelled() {
                return Err(ToolError::Failed("MCP tool cancelled".into()));
            }
            let input = input_projection
                .decode(input)
                .map_err(|rejection| ToolError::Failed(rejection.to_string()))?;
            let success = connection.call(remote, input, cancellation).await?;
            success.into_json().map_err(ToolError::Failed)
        })
    }
    pub(super) fn server(&self) -> &str {
        &self.binding.server
    }
    pub(super) fn declaration(&self) -> ToolRegistration {
        self.registration(ToolHandler::Declaration(self.definition.name.clone()))
    }
    pub(super) fn run_handler(&self, access: Arc<RunAccess>) -> ToolHandler {
        ToolHandler::Prepared(Arc::new(RunBinding {
            binding: self.binding.clone(),
            access,
        }))
    }
    fn registration(&self, handler: ToolHandler) -> ToolRegistration {
        ToolRegistration {
            definition: self.definition.clone(),
            nesting: ToolNesting::Nestable,
            semantics: ToolSemantics::Parallel,
            handler,
        }
    }
}

#[derive(Clone)]
struct Binding {
    connection: Connection,
    name: String,
    remote_name: String,
    server: String,
    generation: String,
    input_projection: Projection,
}
struct RunBinding {
    binding: Binding,
    access: Arc<RunAccess>,
}
pub(crate) fn floor_allows_mcp(floor: &maka_sandbox::Sandbox) -> bool {
    match floor {
        maka_sandbox::Sandbox::Disabled => true,
        maka_sandbox::Sandbox::Managed { filesystem, .. } => {
            filesystem.default == maka_sandbox::filesystem::Access::Write
                || filesystem
                    .rules
                    .iter()
                    .any(|rule| rule.access == maka_sandbox::filesystem::Access::Write)
        }
        maka_sandbox::Sandbox::External { .. } => false,
    }
}
pub(crate) fn require_compatible_floor(floor: &maka_sandbox::Sandbox) -> Result<(), &'static str> {
    if floor_allows_mcp(floor) {
        Ok(())
    } else {
        Err(
            "IsolationUnavailable: this MCP server cannot prove compatibility with the Run's sandbox floor",
        )
    }
}
pub(crate) fn permitted(configuration: &ResolvedConfiguration, name: &str) -> bool {
    matches!(
        configuration.permissions.access,
        WorkspaceAccess::WorkspaceWrite | WorkspaceAccess::DangerFullAccess
    ) && configuration
        .tools
        .as_ref()
        .is_none_or(|names| names.iter().any(|allowed| allowed == name))
}
impl ToolPreparer for RunBinding {
    fn names(&self) -> Vec<String> {
        vec![self.binding.name.clone()]
    }
    fn prepare(
        &self,
        name: String,
        input: Value,
        context: ToolCallContext,
        cancellation: CancellationToken,
    ) -> PreparationFuture {
        let connection = self.binding.connection.clone();
        let access = self.access.clone();
        let expected = self.binding.name.clone();
        let remote = self.binding.remote_name.clone();
        let input_projection = self.binding.input_projection;
        Box::pin(async move {
            access.target_for_context(&context).await.map_err(|error| {
                ToolRejection::PreparationFailed {
                    message: error.to_string(),
                }
            })?;
            if name != expected || !connection.available() {
                return Err(ToolRejection::Unavailable);
            }
            if cancellation.is_cancelled() {
                return Err(ToolRejection::Cancelled);
            }
            let floor = access
                .sandbox_floor(&context.call.origin)
                .await
                .map_err(|error| ToolRejection::PreparationFailed {
                    message: error.to_string(),
                })?;
            require_compatible_floor(&floor).map_err(|message| ToolRejection::PolicyDenied {
                message: message.into(),
            })?;
            let input = input_projection.decode(input)?;
            let live = access.live_configuration().await.map_err(|error| {
                ToolRejection::PreparationFailed {
                    message: error.to_string(),
                }
            })?;
            if !permitted(&live, &name) {
                return Err(ToolRejection::PolicyDenied {
                    message: "MCP tool is outside the current session permissions".into(),
                });
            }
            // MCP dispatch requires an unrestricted Run, which already authorizes the call.
            Ok(PreparedEffect::new(move |cancel| {
                Box::pin(async move {
                    access.target_for_context(&context).await?;
                    require_compatible_floor(&access.sandbox_floor(&context.call.origin).await?)
                        .map_err(|message| ToolError::Failed(message.into()))?;
                    let live = access.live_configuration().await?;
                    if !permitted(&live, &name) {
                        return Err(ToolError::Failed(
                            "MCP permissions changed before dispatch".into(),
                        ));
                    }
                    connection.call(remote, input, cancel).await
                })
            }))
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use maka_event_log::root::{RootNamespaces, RootOwner};

    #[tokio::test]
    async fn concurrent_reopen_preserves_root_cause_error_over_sibling_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let root = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let configuration = maka_config::ConfigurationStore::for_root(root)
            .await
            .unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let configs = vec![
            ServerConfiguration {
                name: "slow_first".into(),
                transport: Transport::Stdio {
                    command: "/bin/sh".into(),
                    args: vec!["-c".into(), "exec sleep 30".into()],
                    cwd: cwd.clone(),
                    env: BTreeMap::new(),
                    pass_env: Vec::new(),
                },
                tools: None,
                read_only_tools: Vec::new(),
                preapproved: false,
                startup_timeout_ms: 10_000,
                call_timeout_ms: 10_000,
            },
            ServerConfiguration {
                name: "fast_failing_second".into(),
                transport: Transport::Stdio {
                    command: "/nonexistent-maka-mcp-binary-for-test".into(),
                    args: Vec::new(),
                    cwd,
                    env: BTreeMap::new(),
                    pass_env: Vec::new(),
                },
                tools: None,
                read_only_tools: Vec::new(),
                preapproved: false,
                startup_timeout_ms: 10_000,
                call_timeout_ms: 10_000,
            },
        ];

        let err = match tokio::time::timeout(
            std::time::Duration::from_secs(5),
            Servers::open(&configs, &configuration),
        )
        .await
        .expect("concurrent MCP open must abort slow sibling promptly when second server fails")
        {
            Ok(_) => panic!("expected MCP startup failure"),
            Err(err) => err,
        };
        assert!(
            err.message.contains("fast_failing_second"),
            "root-cause error must identify the failing server, got: {}",
            err.message
        );
        configuration.shutdown().await.unwrap();
    }
}
