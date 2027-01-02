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

//! Native Workbench bindings for the local Host and explicitly connected Roots.

mod app_icons;
mod assets;
mod browser_export;
mod diagrams;
mod dictation;
mod file_search;
mod files;
mod input_source;
mod links;
mod media_viewer;
mod message_export;
mod mutation;
pub(crate) mod note_assets;
mod pdf_viewer;
mod permission_settings;
mod permission_window;
mod plugins;
mod quick_tools;
mod realtime;
pub use realtime::{CascadeDevice, CascadeMicFrame, DeviceSession, UserSpeech, cascade};
mod remote_access;
mod resources;
mod roots;
mod ssh_onboarding;
mod system_permission;
mod terminal;
mod terminal_grid;
mod terminal_keys;
mod terminal_osc;
mod terminal_paint;
mod terminal_query;
mod terminal_rows;
mod terminal_view;
mod ui_services;
mod uploads;
mod video;

pub use mutation::OriginalMutation;
pub use permission_window::{PermissionGuide, SystemPermissionWindow};
pub use roots::{ConnectRoot, RootConnectionState, RootInfo, RootKind, RootSubscription};
pub use ssh_onboarding::{PreparedSshJoin, SshOnboarding, SshOnboardingInput, SshOnboardingServer};

use maka_app_client::{
    Client, FleetClient, MirrorRequest, RootId, RootMutation, ServerEnrollment, Subscription,
    SubscriptionEvent, WebSocketRoot,
};
use maka_plugin_core::contract::{Contract, Interface};
use maka_plugin_core::operation::OperationResult;
use nsh_core::prelude::*;
use nsh_core::{JsonValue, element::System};
use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    sync::{Arc, LazyLock, Mutex as StdMutex, OnceLock},
};
use tokio::runtime::Handle;
use tokio_util::task::TaskTracker;
use uuid::Uuid;
use video::RoomVideo;

const AGENT: &str = "agent";

pub struct StartupLinks(Arc<StdMutex<VecDeque<String>>>);

impl StartupLinks {
    // NSH delivers launch URLs to the progress engine, which the Workbench replaces.
    pub fn capture(config: &mut nsh_engine::EngineConfig) -> Self {
        let pending = Arc::new(StdMutex::new(VecDeque::new()));
        let links = Arc::clone(&pending);
        let mut registry = Registry::new();
        registry.setup(move || {
            let links = Arc::clone(&links);
            drop(spawn(async move {
                loop {
                    let url = next_url_scheme_open().await;
                    let mut links = links.lock().unwrap();
                    if links.len() == nsh_core::url_scheme::MAX_PENDING {
                        links.pop_front();
                    }
                    links.push_back(url);
                }
            }));
        });
        config.ui_sets.push(registry);
        Self(pending)
    }
}

fn absolute_local_path(path: String) -> Result<String, String> {
    if std::path::Path::new(&path).is_absolute() {
        Ok(path)
    } else {
        Err("Expected an absolute local path.".into())
    }
}

fn require_file_to_open(path: impl AsRef<std::path::Path>) -> Result<(), String> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() => Ok(()),
        Ok(meta) if meta.is_dir() => Err("open_path_directory".into()),
        Ok(_) => Err("open_path_unsupported".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err("agent_reveal_missing".into())
        }
        Err(error) => Err(error.to_string()),
    }
}

fn translate_host_path(filesystem: &HostFilesystem, path: String) -> Result<String, String> {
    match filesystem {
        HostFilesystem::Native => absolute_local_path(path),
        HostFilesystem::Wsl { distro } => {
            if path.starts_with('/') {
                maka_wsl_bridge::paths::linux_to_unc(distro, &path)
                    .map_err(|error| error.to_string())
            } else {
                absolute_local_path(path)
            }
        }
        HostFilesystem::Remote => Err("Requires local Host".into()),
    }
}

async fn resolve_local_file_target(
    owner: Arc<Owner>,
    source: ApplicationClient,
    session_id: String,
    path: JsonValue,
) -> Result<String, String> {
    let wsl_distro = match &owner.filesystem {
        HostFilesystem::Native => None,
        HostFilesystem::Wsl { distro } => Some(distro.clone()),
        HostFilesystem::Remote => return Err("Requires local Host".into()),
    };
    execute(owner.clone(), async move {
        let client = source.resolve(&owner).await?;
        let domain = client.source().state_domain.clone();
        match &wsl_distro {
            None => {
                if !client.is_local_owner().await || domain != owner.local_root_id {
                    return Err("Requires local Host".into());
                }
            }
            Some(distro) => {
                let matched_distro = domain.parse::<RootId>().ok().and_then(|id| {
                    owner
                        .desktop_owner
                        .as_ref()
                        .and_then(std::sync::Weak::upgrade)
                        .and_then(|desktop| desktop.fleet.wsl_distro_for_root(&id))
                        .or_else(|| owner.fleet.wsl_distro_for_root(&id))
                });
                if !client.is_local_owner().await
                    || domain != owner.client().source().state_domain
                    || matched_distro.as_deref() != Some(distro.as_str())
                {
                    return Err("Requires matching WSL Host".into());
                }
            }
        }
        // A UI import with a matching schema is not authority over the local filesystem.
        let bound = client.describe(AGENT).await?;
        let original = owner.client().describe(AGENT).await?;
        if bound.provider != original.provider || bound.export != original.export {
            return Err("Reveal requires the local workspace service".into());
        }
        require_contract(AGENT, "resolveRevealTarget", &bound.contract)?;
        let target = client
            .query(
                AGENT,
                "resolveRevealTarget",
                serde_json::json!({
                    "sessionId": session_id, "path": path
                }),
            )
            .await?;
        let resolved = serde_json::from_value::<String>(target)
            .map_err(|_| "Invalid reveal target".to_owned())?;
        match &wsl_distro {
            None => Ok(resolved),
            Some(distro) => maka_wsl_bridge::paths::linux_to_unc(distro, &resolved)
                .map_err(|error| error.to_string()),
        }
    })
    .await
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostFilesystem {
    Native,
    Wsl { distro: String },
    Remote,
}

/// Own native tasks independently of a JavaScript view's lifetime.
pub struct Bindings {
    owner: Arc<Owner>,
}
type RestartReply = tokio::sync::oneshot::Sender<Result<(), String>>;
type RestartHandler = Box<dyn Fn(RestartReply) + Send + Sync>;
struct Owner {
    realtime: realtime::Controller,
    restart: OnceLock<RestartHandler>,
    ssh_onboarding: OnceLock<Arc<dyn SshOnboarding>>,
    fleet: FleetClient,
    filesystem: HostFilesystem,
    local_root_id: String,
    root_owners: StdMutex<HashMap<String, std::sync::Weak<Owner>>>,
    runtime: Handle,
    stopping: tokio_util::sync::CancellationToken,
    tasks: StdMutex<Option<TaskTracker>>,
    plugins: plugins::Packages,
    reload: crate::reload::UiReload,
    staged_images: StdMutex<HashMap<Uuid, Arc<maka_ui_support::file::FileSnapshot>>>,
    guide: StdMutex<Option<PermissionGuide>>,
    desktop_owner: Option<std::sync::Weak<Owner>>,
    initial_wsl_distro: StdMutex<Option<String>>,
    permission_windows:
        StdMutex<Option<tokio::sync::mpsc::UnboundedSender<SystemPermissionWindow>>>,
    pdf_viewer_url: tokio::sync::OnceCell<String>,
    media_viewer: tokio::sync::OnceCell<Arc<media_viewer::MediaServer>>,
    video_frames: maka_room_media::VideoFrameStore,
    pub media: maka_room_media::DesktopMedia,
}
struct Scope {
    owner: Arc<Owner>,
    client: ApplicationClient,
    session: String,
    draft_slot: &'static str,
    /// Sends reserved by `reserve_send` until `confirm_send` takes them.
    reserved: StdMutex<HashMap<Uuid, maka_app_client::DraftSend>>,
}

/// Root services and session scopes within the Host admitted by the launcher.
#[class]
pub struct ApplicationHost {
    owner: Arc<Owner>,
    client: ApplicationClient,
    initial_session: Option<String>,
    web_mounts: maka_plugin_core::space_web::SpaceWebMountScope<'static>,
}

#[derive(Clone)]
enum ApplicationClient {
    Root,
    Ui(Arc<ui_services::Services>),
    // Setup windows retain the exact admitted connection, never a rebindable UI source.
    Permission(Client),
}

impl ApplicationClient {
    async fn root_client(owner: &Owner) -> Result<Client, String> {
        let client = owner.client().clone();
        if client.binding_retired() {
            client.refresh_if_retired().await?;
        }
        Ok(client)
    }

    async fn resolve(&self, owner: &Owner) -> Result<Client, String> {
        match self {
            Self::Root => Self::root_client(owner).await,
            Self::Ui(services) => services.client().await,
            Self::Permission(client) => Ok(client.clone()),
        }
    }

    async fn read<T, F, Fut>(&self, owner: &Owner, mut operation: F) -> Result<T, String>
    where
        F: FnMut(Client) -> Fut,
        Fut: Future<Output = Result<T, String>>,
    {
        let client = self.resolve(owner).await?;
        let generation = client.refresh_generation();
        let was_retired = client.binding_retired();
        match operation(client.clone()).await {
            Ok(value) => Ok(value),
            Err(error) => match self {
                Self::Root => {
                    if client.binding_retired() || client.refresh_generation() != generation {
                        client.refresh_if_retired().await?;
                        operation(owner.client().clone()).await
                    } else {
                        Err(error)
                    }
                }
                Self::Ui(services) => {
                    if !was_retired && client.binding_retired() {
                        let fresh = services.client().await?;
                        operation(fresh).await
                    } else {
                        Err(error)
                    }
                }
                Self::Permission(_) => Err(error),
            },
        }
    }

    async fn subscribe(
        &self,
        owner: &Owner,
        endpoint: String,
        method: String,
        input: JsonValue,
    ) -> Result<(Subscription, SubscriptionKind), String> {
        self.read(owner, |client| {
            let (endpoint, method, input) = (endpoint.clone(), method.clone(), input.clone());
            async move {
                require_terminal_control_for_client(&client, &endpoint, &method).await?;
                let kind = video::subscription_kind(owner, &client, &endpoint, &method).await?;
                Ok((client.subscribe(&endpoint, &method, input).await?, kind))
            }
        })
        .await
    }

    async fn local(&self, owner: &Owner) -> Result<Client, String> {
        match self {
            Self::Root => Self::root_client(owner).await,
            Self::Ui(services) => services.local_client().await,
            Self::Permission(client) => Ok(client.clone()),
        }
    }

    async fn refresh(&self, owner: &Owner) -> Result<(), String> {
        match self {
            Self::Root => owner.client().refresh().await,
            Self::Permission(_) => Err(
                "Reopen permission setup from its conversation to adopt a new Host binding".into(),
            ),
            Self::Ui(services) => {
                owner.read_ui(serde_json::json!({})).await?;
                services.client().await?;
                // Changed UI bindings must be adopted before recapturing public endpoints.
                owner.client().refresh().await
            }
        }
    }

    async fn mutation_context(
        &self,
        owner: &Owner,
        endpoint: String,
    ) -> Result<(Client, String, JsonValue), String> {
        match self {
            Self::Root => Ok((Self::root_client(owner).await?, endpoint, JsonValue::Null)),
            Self::Ui(services) => services.mutation_context(&endpoint).await,
            Self::Permission(_) => Err(
                "Permission setup uses the original human controls, not generic UI mutations"
                    .into(),
            ),
        }
    }

    fn asset_uri(&self, uri: String) -> Result<String, String> {
        match self {
            Self::Root => Ok(uri),
            Self::Ui(services) => services.asset_uri(&uri),
            Self::Permission(_) => Err("Permission setup does not resolve package assets".into()),
        }
    }
}

/// One immutable Agent session's editor and original send operations.
#[class]
pub struct ScopedHost {
    scope: Arc<Scope>,
}

impl Bindings {
    pub fn new(client: Client, runtime: Handle) -> Self {
        Self::with_host_filesystem(client, runtime, HostFilesystem::Native)
    }

    pub fn with_host_filesystem(
        client: Client,
        runtime: Handle,
        filesystem: HostFilesystem,
    ) -> Self {
        Self {
            owner: Arc::new(Owner {
                local_root_id: client.source().state_domain.clone(),
                root_owners: Default::default(),
                fleet: FleetClient::new(client),
                filesystem,
                runtime,
                stopping: Default::default(),
                tasks: StdMutex::new(Some(TaskTracker::new())),
                plugins: Default::default(),
                reload: Default::default(),
                staged_images: Default::default(),
                realtime: Default::default(),
                restart: Default::default(),
                ssh_onboarding: Default::default(),
                guide: Default::default(),
                desktop_owner: None,
                initial_wsl_distro: StdMutex::new(None),
                permission_windows: Default::default(),
                pdf_viewer_url: tokio::sync::OnceCell::new(),
                media_viewer: tokio::sync::OnceCell::new(),
                video_frames: Default::default(),
                media: maka_room_media::DesktopMedia::default(),
            }),
        }
    }

    pub fn video_frames(&self) -> maka_room_media::VideoFrameStore {
        self.owner.video_frames.clone()
    }

    pub fn attach_realtime(&self, run: realtime::DeviceRunner) {
        self.owner.realtime.attach(run);
    }

    pub fn attach_ssh_onboarding(&self, provider: Arc<dyn SshOnboarding>) {
        assert!(self.owner.ssh_onboarding.set(provider).is_ok());
    }

    pub fn attach_wsl_provider(
        &self,
        provider: Arc<dyn maka_app_client::WslProvider>,
        initial_distro: Option<String>,
    ) {
        self.owner.fleet.set_wsl_provider(provider);
        *self.owner.initial_wsl_distro.lock().unwrap() = initial_distro;
    }

    pub fn snapshot_wsl_targets(&self) -> Vec<maka_app_client::WslTargetSnapshot> {
        self.owner.fleet.snapshot_wsl_targets()
    }

    pub fn restore_wsl_targets(&self, targets: Vec<maka_app_client::WslTargetSnapshot>) {
        self.owner.fleet.restore_wsl_targets(targets);
    }

    pub fn spawn_wsl_discovery(&self) {
        let owner = Arc::clone(&self.owner);
        self.owner.runtime.spawn(async move {
            let _ = owner.fleet.refresh_wsl_environments().await;
        });
    }

    /// Package assets and immutable tool images read through this original Host.
    pub fn assets(&self) -> Arc<dyn nsh_engine::Assets> {
        Arc::new(assets::HostAssets(self.owner.clone()))
    }

    pub fn chunk_loader(&self) -> Arc<dyn nsh_engine::ChunkLoader> {
        Arc::new(plugins::Loader(self.owner.clone()))
    }

    pub fn reload(&self) -> crate::reload::UiReload {
        self.owner.reload.clone()
    }

    pub fn set_permission_restart(&self, handler: impl Fn(RestartReply) + Send + Sync + 'static) {
        let _ = self.owner.restart.set(Box::new(handler));
    }

    /// Installs the shell's dedicated system-permission window presenter.
    pub fn set_system_permission_windows(
        &self,
        sender: tokio::sync::mpsc::UnboundedSender<SystemPermissionWindow>,
    ) {
        *self.owner.permission_windows.lock().unwrap() = Some(sender);
    }

    /// Native objects own subscriptions; the launcher owns calls and durable recovery.
    pub fn registry(&self, initial_session: Option<String>) -> Registry {
        register_space_web_scheme();
        // Start one fleet resilience watcher per top-level desktop owner (guarded by take_reconnect_rx).
        if self.owner.desktop_owner.is_none()
            && let Some(reconnect_rx) = self.owner.fleet.take_reconnect_rx()
        {
            let weak_owner = Arc::downgrade(&self.owner);
            let fleet_stop = self.owner.fleet.shutdown_token();
            let owner_stop = self.owner.stopping.child_token();
            let _ = self.owner.spawn(async move {
                let Some(owner) = weak_owner.upgrade() else {
                    return;
                };
                if !owner.is_desktop_local_host().await {
                    return;
                }
                let net_watcher = maka_app_client::NetworkChangeWatcher::start().await.ok();
                let inbound_watcher = owner.client().watch_inbound_peers().await.ok();
                drop(owner);
                let weak_in = weak_owner.clone();
                let weak_start = weak_owner.clone();
                let weak_delay = weak_owner.clone();
                let weak_reconn = weak_owner.clone();
                run_fleet_resilience_loop(
                    owner_stop,
                    fleet_stop,
                    inbound_watcher,
                    net_watcher,
                    reconnect_rx,
                    move |peer_id| {
                        let Some(owner) = weak_in.upgrade() else {
                            return false;
                        };
                        owner.fleet.note_inbound_peer_connected(peer_id);
                        true
                    },
                    move |kind| {
                        let owner = weak_start.upgrade()?;
                        Some(Box::pin(async move {
                            let _ = remote_access::sync_builtin_fleet(&owner).await;
                            match kind {
                                FleetRefreshKind::Directory => {
                                    owner.fleet.refresh_directory().await
                                }
                                FleetRefreshKind::NetworkChange => {
                                    owner.fleet.notify_network_change().await
                                }
                            }
                        }))
                    },
                    move || {
                        weak_delay
                            .upgrade()
                            .and_then(|owner| owner.fleet.next_reconnecting_delay())
                    },
                    move || {
                        weak_reconn
                            .upgrade()
                            .is_some_and(|owner| owner.fleet.has_reconnecting_server_roots())
                    },
                )
                .await;
            });
        }
        registry(self.application_host_factory(initial_session))
    }

    pub fn application_host_factory(
        &self,
        initial_session: Option<String>,
    ) -> impl Fn() -> Instance<ApplicationHost> + use<> {
        let owner = self.owner.clone();
        move || {
            Instance::new(ApplicationHost {
                owner: owner.clone(),
                client: ApplicationClient::Root,
                initial_session: initial_session.clone(),
                web_mounts: maka_plugin_core::space_web::SpaceWebMountScope::global(),
            })
        }
    }

    /// Invalidate file drags before detaching this connection.
    pub fn close_permission_guide(&self) {
        if let Some(old) = self.owner.guide.lock().unwrap().take() {
            old.close();
        }
    }
    /// Fence new native tasks, close the original Host session and finish admitted IO.
    pub async fn close(&self) -> Result<(), String> {
        self.close_permission_guide();
        self.close_with(self.owner.client().close()).await
    }

    pub async fn quit_ephemeral(&self) -> Result<(), String> {
        self.close_with(self.owner.client().quit_ephemeral()).await
    }

    async fn close_with(
        &self,
        close: impl std::future::Future<Output = Result<(), String>>,
    ) -> Result<(), String> {
        self.owner.stopping.cancel();
        let tasks = self.owner.tasks.lock().unwrap().take();
        let (closed, (), ()) = tokio::join!(close, self.owner.fleet.close_remotes(), async move {
            if let Some(tasks) = tasks {
                tasks.close();
                tasks.wait().await;
            }
        });
        let journal = self.owner.fleet.close_remote_journal().await;
        match (closed, journal) {
            (Err(host), Err(journal)) => {
                Err(format!("{host}; remote operation journal: {journal}"))
            }
            (host, journal) => host.and(journal),
        }
    }
}

/// Describes the native Host types without connecting or creating runtime objects.
#[must_use]
pub fn ui_set_description() -> nsh_core::element::description::SetDescription {
    let registry = registry(|| panic!("declaration metadata must not instantiate the native Host"));
    (&registry).into()
}

fn registry(make_host: impl Fn() -> Instance<ApplicationHost> + Send + Sync + 'static) -> Registry {
    let mut registry = ui_registry();
    registry.value("host", make_host);
    registry
}

#[nsh_core::element::class]
struct WorkbenchLocales;

#[nsh_core::element::class]
impl WorkbenchLocales {
    pub fn read(&self, locale: String) -> Option<String> {
        crate::locales::read(&locale)
    }
}

fn register_space_web_scheme() {
    if let Ok(scheme) = nsh_core::web_resource::WebUrlScheme::new(
        maka_plugin_core::space_web::SPACE_WEB_SCHEME,
        |request| match maka_plugin_core::space_web::global_space_web_assets()
            .resolve_url(request.url())
        {
            Ok(asset) => request.respond(nsh_core::web_resource::WebResource::new(
                asset.mime_type,
                asset.bytes,
            )),
            Err(_) => request.fail(),
        },
    ) {
        nsh_core::web_resource::register_global_url_scheme(scheme);
    }
}

/// Native workbench components and classes, independent of the Host connection.
#[must_use]
pub fn ui_registry() -> Registry {
    let mut registry = Registry::ui_set("maka/host");
    registry.register::<crate::composer_input::ComposerInput>();
    registry.register::<crate::composer_input::file::MarkdownFileEditor>();
    registry.class::<crate::composer_input::ComposerInputState>();
    registry.register::<uploads::AttachmentPicker>();
    registry.class::<dictation::MessageDictation>();
    registry.class::<terminal_grid::TerminalGrid>();
    registry.register::<terminal_view::TerminalView>();
    registry.class::<uploads::UploadIntake>();
    registry.class::<uploads::StagedFile>();
    registry.class::<ui_services::UiScope>();
    registry.value("workbenchLocales", || Instance::new(WorkbenchLocales));
    registry
}

impl Owner {
    fn client(&self) -> &Client {
        self.fleet.local()
    }

    async fn is_desktop_local_host(&self) -> bool {
        self.desktop_owner.is_none() && self.client().is_local_owner().await
    }

    async fn read_ui(&self, input: JsonValue) -> Result<JsonValue, String> {
        require_contract(
            "management",
            "readUi",
            &self.client().describe("management").await?.contract,
        )?;
        let value = self.client().query("management", "readUi", input).await?;
        let mut catalog: maka_plugin_core::deployment::management::UiCatalog =
            serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
        self.plugins.observe(catalog.clone());
        if let Some(desktop) = self
            .desktop_owner
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
        {
            desktop.plugins.resolve_remote_ui(&mut catalog);
            return serde_json::to_value(catalog).map_err(|error| error.to_string());
        }
        Ok(value)
    }

    fn asset_owner(self: &Arc<Self>, root: &str) -> Result<Arc<Self>, String> {
        if self.client().source().state_domain == root {
            return Ok(self.clone());
        }
        self.root_owners
            .lock()
            .unwrap()
            .get(root)
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| format!("Root '{root}' is no longer active in Workbench"))
    }

    fn spawn<T: Send + 'static>(
        &self,
        operation: impl Future<Output = T> + Send + 'static,
    ) -> Result<tokio::task::JoinHandle<T>, String> {
        let tasks = self.tasks.lock().unwrap();
        Ok(tasks
            .as_ref()
            .ok_or("application bindings are closing")?
            .spawn_on(operation, &self.runtime))
    }
}

// A JS observer may disappear while IO is in progress. Execute on the launcher
// runtime, so freezing presentation never freezes a Call mutex or its cleanup.
async fn execute<T: Send + 'static>(
    owner: Arc<Owner>,
    operation: impl Future<Output = Result<T, String>> + Send + 'static,
) -> Result<T, String> {
    owner
        .spawn(operation)?
        .await
        .map_err(|error| format!("Host task failed: {error}"))?
}

static AGENT_CONTRACT: LazyLock<Contract> = LazyLock::new(maka_agent_api::contract);

// Validate the exact typed method, including its nominal service identity.
// An unrelated added method must not invalidate an existing Host's unchanged
// methods. Host output validation still checks the captured actual descriptor.
fn require_contract(endpoint: &str, method: &str, actual: &Contract) -> Result<(), String> {
    static TERMINAL_CONTRACT: LazyLock<Contract> =
        LazyLock::new(maka_workspace_api::terminal::contract);
    static SETTINGS_CONTRACT: LazyLock<Contract> =
        LazyLock::new(maka_settings_native::contract::contract);
    static AUTHENTICATION_CONTRACT: LazyLock<Contract> =
        LazyLock::new(maka_settings_native::contract::authentication_contract);
    static SETUP_CONTRACT: LazyLock<Contract> =
        LazyLock::new(maka_settings_native::contract::setup_contract);
    static MANAGEMENT_CONTRACT: LazyLock<Contract> =
        LazyLock::new(maka_plugin_core::deployment::management::deployment_manager_contract);
    let expected: &Contract = match endpoint {
        "agent" => &AGENT_CONTRACT,
        "terminal" => &TERMINAL_CONTRACT,
        "settings" => &SETTINGS_CONTRACT,
        "authentication" => &AUTHENTICATION_CONTRACT,
        "setup" => &SETUP_CONTRACT,
        "management" => &MANAGEMENT_CONTRACT,
        // Generic plugin queries keep the raw native unknown result contract.
        _ => return Ok(()),
    };
    if actual.name != expected.name
        || actual.version != expected.version
        || actual.transport != expected.transport
    {
        return Err(format!(
            "Host {endpoint}.{method} has an incompatible service contract; update this Host to use this feature"
        ));
    }
    let (Interface::Service { methods: expected }, Interface::Service { methods: actual }) =
        (&expected.interface, &actual.interface)
    else {
        return Err(format!("Host {endpoint}.{method} is not a service method"));
    };
    let expected = expected
        .get(method)
        .ok_or_else(|| format!("Unknown typed Host method {endpoint}.{method}"))?;
    let actual = actual.get(method).ok_or_else(|| {
        format!("Host does not support {endpoint}.{method}; update this Host to use this feature")
    })?;
    if actual != expected {
        return Err(format!(
            "Host {endpoint}.{method} has an incompatible method contract; update this Host to use this feature"
        ));
    }
    Ok(())
}

fn require_terminal_control_if_needed(
    endpoint: &str,
    method: &str,
    actual: &Contract,
) -> Result<(), String> {
    if endpoint == "terminal" && matches!(method, "acquire" | "control") {
        // Gate both acquire and control against the live-only Query contract before any keystrokes
        // can reach an older Host whose Mutation control would persist them to SQLite.
        require_contract("terminal", "control", actual)?;
    }
    Ok(())
}

async fn require_terminal_control_for_client(
    client: &Client,
    endpoint: &str,
    method: &str,
) -> Result<(), String> {
    if endpoint == "terminal" && matches!(method, "acquire" | "control") {
        let contract = client.describe("terminal").await?.contract;
        require_terminal_control_if_needed(endpoint, method, &contract)?;
    }
    Ok(())
}

#[class]
impl ApplicationHost {
    pub async fn choose_app_icon(this: Instance<Self>) -> Result<Option<String>, String> {
        use nsh_core::file_dialog::{FileDialog, FileFilter};
        drop(this);
        let path = FileDialog::new()
            .filter(FileFilter::new("PNG / JPEG", ["png", "jpg", "jpeg"]))
            .open_file()
            .await?;
        path.map(|p| {
            p.into_os_string()
                .into_string()
                .map_err(|_| "File path is not valid UTF-8".to_owned())
        })
        .transpose()
    }

    pub async fn list_app_icons(
        this: Instance<Self>,
        sys: System,
    ) -> Result<Vec<app_icons::Preview>, String> {
        app_icons::run(this, sys.data_dir, |dir| app_icons::list(&dir)).await
    }

    pub async fn import_app_icon(
        this: Instance<Self>,
        input: app_icons::Source,
        sys: System,
    ) -> Result<app_icons::Choice, String> {
        app_icons::run(this, sys.data_dir, move |dir| {
            app_icons::import(&dir, input.path.as_ref())
        })
        .await
    }

    pub async fn remove_app_icon(
        this: Instance<Self>,
        input: app_icons::Choice,
        sys: System,
    ) -> Result<(), String> {
        app_icons::run(this, sys.data_dir, move |dir| {
            app_icons::remove(&dir, &input.id)
        })
        .await
    }

    pub async fn apply_app_icon(
        this: Instance<Self>,
        input: app_icons::Choice,
        sys: System,
    ) -> Result<(), String> {
        app_icons::apply(this, sys.data_dir, input.id).await
    }

    /// The identity and services of the launcher-selected IPC Host.
    pub async fn root_info(this: Instance<Self>) -> Result<RootInfo, String> {
        let owner = roots::fleet_owner(&this)?;
        drop(this);
        execute(owner.clone(), async move {
            Ok(RootInfo::for_shell(
                owner.fleet.local_info().await?,
                owner.filesystem == HostFilesystem::Native,
            ))
        })
        .await
    }

    /// The local Root and the remote machines known to this shell.
    pub async fn list_roots(this: Instance<Self>) -> Result<Vec<RootInfo>, String> {
        let owner = roots::fleet_owner(&this)?;
        drop(this);
        execute(owner.clone(), async move {
            Ok(owner
                .fleet
                .roots()
                .await?
                .into_iter()
                .map(|info| RootInfo::for_shell(info, owner.filesystem == HostFilesystem::Native))
                .collect())
        })
        .await
    }

    /// Snapshot of locally discovered WSL distributions on this machine.
    pub fn list_wsl_environments(&self) -> Vec<roots::WslEnvironmentInfo> {
        self.owner
            .fleet
            .wsl_environments()
            .into_iter()
            .map(roots::WslEnvironmentInfo::from_fleet)
            .collect()
    }

    /// Refreshes the locally installed WSL distributions without starting stopped VMs.
    pub async fn refresh_wsl_environments(
        this: Instance<Self>,
    ) -> Result<Vec<roots::WslEnvironmentInfo>, String> {
        let owner = roots::fleet_owner(&this)?;
        drop(this);
        execute(owner.clone(), async move {
            Ok(owner
                .fleet
                .refresh_wsl_environments()
                .await?
                .into_iter()
                .map(roots::WslEnvironmentInfo::from_fleet)
                .collect())
        })
        .await
    }

    /// Lazily provisions, bootstraps, and connects a WSL distribution's Host.
    pub async fn activate_wsl(
        this: Instance<Self>,
        distro: String,
        override_root: Option<String>,
    ) -> Result<RootInfo, String> {
        let owner = roots::fleet_owner(&this)?;
        drop(this);
        execute(owner.clone(), async move {
            let info = owner.fleet.activate_wsl(&distro, override_root).await?;
            Ok(RootInfo::for_shell(
                info,
                owner.filesystem == HostFilesystem::Native,
            ))
        })
        .await
    }

    /// Bind all application services to one admitted Root.
    pub async fn scope_root(
        this: Instance<Self>,
        root_id: String,
    ) -> Result<Instance<Self>, String> {
        let owner = roots::fleet_owner(&this)?;
        drop(this);
        let id: RootId = root_id
            .parse()
            .map_err(|cause: maka_app_client::InvalidRootId| cause.to_string())?;
        let scoped = execute(owner.clone(), async move {
            let client = owner.fleet.root(&id)?.application().await?;
            let mut owners = owner.root_owners.lock().unwrap();
            owners.retain(|_, scope| scope.strong_count() != 0);
            if let Some(scoped) = owners.get(&root_id).and_then(std::sync::Weak::upgrade)
                && scoped.client().same_admission(&client)
            {
                return Ok(scoped);
            }
            let filesystem = match owner.fleet.wsl_distro_for_root(&id) {
                Some(distro) => HostFilesystem::Wsl { distro },
                None => HostFilesystem::Remote,
            };
            let mut bindings =
                Bindings::with_host_filesystem(client, owner.runtime.clone(), filesystem);
            let scoped = Arc::get_mut(&mut bindings.owner).expect("new bindings owner");
            scoped.local_root_id.clone_from(&owner.local_root_id);
            scoped.desktop_owner = Some(Arc::downgrade(&owner));
            owners.insert(root_id, Arc::downgrade(&bindings.owner));
            Ok(bindings.owner)
        })
        .await?;
        Ok(Instance::new(Self {
            owner: scoped,
            client: ApplicationClient::Root,
            initial_session: None,
            web_mounts: maka_plugin_core::space_web::SpaceWebMountScope::global(),
        }))
    }

    pub async fn enroll_server(this: Instance<Self>, input: JsonValue) -> Result<(), String> {
        let owner = roots::desktop_fleet_owner(&this).await?;
        drop(this);
        let input: ServerEnrollment =
            serde_json::from_value(input).map_err(|_| "Invalid Maka Server enrollment")?;
        execute(owner.clone(), async move {
            owner.fleet.enroll_server(input).await
        })
        .await
    }

    pub async fn refresh_directory(this: Instance<Self>) -> Result<(), String> {
        let owner = roots::desktop_fleet_owner(&this).await?;
        drop(this);
        execute(owner.clone(), async move {
            let _ = remote_access::sync_builtin_fleet(&owner).await;
            owner.fleet.refresh_directory().await
        })
        .await
    }

    pub async fn notify_network_change(this: Instance<Self>) -> Result<(), String> {
        let owner = roots::desktop_fleet_owner(&this).await?;
        drop(this);
        execute(owner.clone(), async move {
            let _ = remote_access::sync_builtin_fleet(&owner).await;
            owner.fleet.notify_network_change().await
        })
        .await
    }

    pub async fn server_update(
        this: Instance<Self>,
        instance_id: String,
        request: JsonValue,
    ) -> Result<JsonValue, String> {
        let owner = roots::desktop_fleet_owner(&this).await?;
        drop(this);
        execute(owner.clone(), async move {
            owner.fleet.server_update(&instance_id, request).await
        })
        .await
    }

    pub async fn server_directory(
        this: Instance<Self>,
        scope: String,
    ) -> Result<JsonValue, String> {
        let scope = remote_access::parse_server_scope(&scope)?;
        let owner = roots::desktop_fleet_owner(&this).await?;
        drop(this);
        execute(owner.clone(), async move {
            if scope == maka_app_client::ServerScope::Builtin {
                remote_access::sync_builtin_fleet(&owner).await?;
            }
            let snapshot = owner.fleet.server_directory(scope).await?;
            let mut directory =
                serde_json::to_value(&snapshot).map_err(|error| error.to_string())?;
            for (entry, host) in directory["hosts"]
                .as_array_mut()
                .expect("directory hosts")
                .iter_mut()
                .zip(&snapshot.snapshot.hosts)
            {
                entry["updateSupported"] = host
                    .capabilities
                    .iter()
                    .any(|cap| cap == "host-update")
                    .into();
                remote_access::project_host_build(entry, &host.capabilities);
            }
            Ok(directory)
        })
        .await
    }

    pub async fn peer_host_update(
        this: Instance<Self>,
        root_id: String,
        admission: String,
        request: JsonValue,
    ) -> Result<JsonValue, String> {
        let owner = roots::fleet_owner(&this)?;
        drop(this);
        let id = root_id.parse::<RootId>().map_err(|err| err.to_string())?;
        let admission = Uuid::parse_str(&admission).map_err(|err| err.to_string())?;
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct PeerUpdate {
            deployment_id: Option<Uuid>,
            request: maka_host_runtime::application::host::update::Request,
        }
        let PeerUpdate {
            deployment_id,
            request,
        } = serde_json::from_value(request).map_err(|err| err.to_string())?;
        execute(owner.clone(), async move {
            let (admission, status) = owner
                .fleet
                .peer_host_update(&id, admission, deployment_id, request)
                .await?;
            Ok(serde_json::json!({ "admission": admission, "status": status }))
        })
        .await
    }

    pub async fn host_update(
        this: Instance<Self>,
        scope: String,
        instance_id: String,
        root_id: String,
        peer_id: String,
        request: JsonValue,
    ) -> Result<JsonValue, String> {
        let owner = roots::desktop_fleet_owner(&this).await?;
        drop(this);
        let scope = remote_access::parse_server_scope(&scope)?;
        let request = serde_json::from_value(request).map_err(|error| error.to_string())?;
        execute(owner.clone(), async move {
            let status = owner
                .fleet
                .server_host_update(scope, &instance_id, &root_id, &peer_id, request)
                .await?;
            serde_json::to_value(status).map_err(|error| error.to_string())
        })
        .await
    }

    pub async fn revoke_server_host(
        this: Instance<Self>,
        scope: String,
        expected_instance_id: String,
        root_id: String,
        purge_mirror: bool,
    ) -> Result<bool, String> {
        let scope = remote_access::parse_server_scope(&scope)?;
        let owner = roots::desktop_fleet_owner(&this).await?;
        drop(this);
        execute(owner.clone(), async move {
            // Never auto-rebind to a different server instance during confirmation; enforce the
            // exact instance_id the user confirmed against.
            let revoked = owner
                .fleet
                .revoke_server_host(scope, &expected_instance_id, &root_id, purge_mirror)
                .await?;
            let _ = owner.fleet.refresh_directory().await;
            Ok(revoked)
        })
        .await
    }

    pub async fn revoke_server_device(
        this: Instance<Self>,
        scope: String,
        expected_instance_id: String,
        peer_id: String,
    ) -> Result<bool, String> {
        let scope = remote_access::parse_server_scope(&scope)?;
        let owner = roots::desktop_fleet_owner(&this).await?;
        drop(this);
        execute(owner.clone(), async move {
            // Never auto-rebind to a different server instance during confirmation; enforce the
            // exact instance_id the user confirmed against.
            let revoked = owner
                .fleet
                .revoke_server_device(scope, &expected_instance_id, &peer_id)
                .await?;
            let _ = owner.fleet.refresh_directory().await;
            Ok(revoked)
        })
        .await
    }

    pub async fn read_mirror(this: Instance<Self>, input: JsonValue) -> Result<JsonValue, String> {
        let owner = roots::fleet_owner(&this)?;
        drop(this);
        let request: MirrorRequest =
            serde_json::from_value(input).map_err(|cause| cause.to_string())?;
        execute(
            owner.clone(),
            async move { owner.fleet.mirror(request).await },
        )
        .await
    }

    pub fn supports_ssh(&self) -> bool {
        matches!(self.client, ApplicationClient::Root) && self.owner.ssh_onboarding.get().is_some()
    }

    pub async fn connect_ssh(
        this: Instance<Self>,
        input: SshOnboardingInput,
    ) -> Result<(), String> {
        let owner = roots::fleet_owner(&this)?;
        drop(this);
        execute(owner.clone(), async move {
            ssh_onboarding::connect(&owner, input).await
        })
        .await
    }

    /// Admit a remote Host with a provisioned WebSocket credential.
    pub async fn connect_root(
        this: Instance<Self>,
        input: ConnectRoot,
    ) -> Result<RootInfo, String> {
        let owner = roots::desktop_fleet_owner(&this).await?;
        drop(this);
        let input = WebSocketRoot {
            root_id: input
                .root_id
                .parse::<RootId>()
                .map_err(|error| error.to_string())?,
            endpoint: input.endpoint,
            bearer: input.bearer,
            name: input.name,
            client_instance: input.client_instance,
        };
        execute(owner.clone(), async move {
            Ok(RootInfo::for_shell(
                owner.fleet.connect_websocket(input).await?,
                false,
            ))
        })
        .await
    }

    pub async fn root_query(
        this: Instance<Self>,
        root_id: String,
        endpoint: String,
        method: String,
        input: JsonValue,
    ) -> Result<JsonValue, String> {
        let owner = roots::fleet_owner(&this)?;
        let root_id = root_id
            .parse::<RootId>()
            .map_err(|error| error.to_string())?;
        if root_id.as_str() == owner.client().source().state_domain {
            return Self::query(this, endpoint, method, input).await;
        }
        drop(this);
        execute(owner.clone(), async move {
            let root = owner.fleet.root(&root_id)?;
            if endpoint == "terminal" && method == "control" {
                let client = root.application().await?;
                require_terminal_control_for_client(&client, &endpoint, &method).await?;
            }
            root.query(&endpoint, &method, input).await
        })
        .await
    }

    pub async fn root_recent_model(
        this: Instance<Self>,
        root_id: String,
    ) -> Result<JsonValue, String> {
        let owner = roots::fleet_owner(&this)?;
        let root_id = root_id
            .parse::<RootId>()
            .map_err(|error| error.to_string())?;
        if root_id.as_str() == owner.client().source().state_domain {
            return Self::recent_model(this).await;
        }
        drop(this);
        execute(owner.clone(), async move {
            let client = owner.fleet.root(&root_id)?.application().await?;
            serde_json::to_value(client.recent_model().await?).map_err(|error| error.to_string())
        })
        .await
    }

    pub async fn root_pending_writes(
        this: Instance<Self>,
        root_id: String,
    ) -> Result<JsonValue, String> {
        let owner = roots::fleet_owner(&this)?;
        drop(this);
        let root_id = root_id
            .parse::<RootId>()
            .map_err(|error| error.to_string())?;
        execute(owner.clone(), async move {
            let mut writes = owner.fleet.pending_mutations(&root_id).await?;
            writes.retain(|write| {
                write.endpoint == "agent"
                    && matches!(
                        write.method.as_str(),
                        "create" | "send" | "respond" | "openBaka"
                    )
            });
            serde_json::to_value(writes).map_err(|error| error.to_string())
        })
        .await
    }

    /// Repeat with the original ID and input to reconcile a remote write.
    pub async fn root_mutate(
        this: Instance<Self>,
        root_id: String,
        operation_id: String,
        endpoint: String,
        method: String,
        input: JsonValue,
    ) -> Result<JsonValue, String> {
        let owner = roots::fleet_owner(&this)?;
        drop(this);
        let root_id = root_id
            .parse::<RootId>()
            .map_err(|error| error.to_string())?;
        let id = Uuid::parse_str(&operation_id).map_err(|error| error.to_string())?;
        execute(owner.clone(), async move {
            let result = owner
                .fleet
                .root(&root_id)?
                .mutate(id, &endpoint, &method, input)
                .await
                .map_err(|error| format!("Root '{root_id}' operation {id}: {error}"))?;
            Ok(match result {
                RootMutation::Returned(value) => {
                    serde_json::json!({"kind": "returned", "value": value})
                }
                RootMutation::Rejected(error) => {
                    serde_json::json!({"kind": "rejected", "error": error})
                }
            })
        })
        .await
    }

    pub async fn root_subscribe(
        this: Instance<Self>,
        root_id: String,
        endpoint: String,
        method: String,
        input: JsonValue,
    ) -> Result<Instance<RootSubscription>, String> {
        let owner = roots::fleet_owner(&this)?;
        drop(this);
        let root_id = root_id
            .parse::<RootId>()
            .map_err(|error| error.to_string())?;
        let subscription = execute(owner.clone(), async move {
            let (subscription, video) = if root_id.as_str() == owner.client().source().state_domain
            {
                let (subscription, kind) = ApplicationClient::Root
                    .subscribe(&owner, endpoint, method, input)
                    .await?;
                (subscription.into(), kind.video().cloned())
            } else {
                let root = owner.fleet.root(&root_id)?;
                if endpoint == "terminal" && method == "acquire" {
                    let client = root.application().await?;
                    require_terminal_control_for_client(&client, &endpoint, &method).await?;
                }
                let subscription = root.subscribe(&endpoint, &method, input).await?;
                let video = (endpoint == AGENT && method == "roomSpaceConnect")
                    .then_some(RoomVideo::Remote);
                (subscription, video)
            };
            Ok(RootSubscription::new(owner, subscription, video))
        })
        .await?;
        Ok(Instance::new(subscription))
    }

    pub fn normalize_remote_relay_url(&self, url: String) -> Option<String> {
        maka_host_runtime::application::host::remote_access::normalize_relay_url(url)
    }

    pub async fn can_manage_host(this: Instance<Self>) -> Result<bool, String> {
        let owner = roots::fleet_owner(&this)?;
        drop(this);
        execute(owner.clone(), async move {
            use maka_host_runtime::application::host::protocol::{Request, Response};
            match owner.client().host_control(Request::CanManageHost).await? {
                Response::CanManageHost(allowed) => Ok(allowed),
                _ => Err("unexpected Host management response".into()),
            }
        })
        .await
    }

    pub async fn set_host_admin(
        this: Instance<Self>,
        roster_id: String,
        peer_id: String,
        enabled: bool,
    ) -> Result<JsonValue, String> {
        let roster_id = uuid::Uuid::parse_str(&roster_id).map_err(|error| error.to_string())?;
        remote_access::control(
            this,
            remote_access::Action::SetHostAdmin {
                roster_id,
                peer_id,
                enabled,
            },
        )
        .await
    }

    pub async fn remote_access_status(
        this: Instance<Self>,
        invite_id: Option<String>,
    ) -> Result<JsonValue, String> {
        remote_access::control(this, remote_access::Action::Status { invite_id }).await
    }

    pub async fn update_remote_access(
        this: Instance<Self>,
        config: JsonValue,
        tokens: Vec<Option<String>>,
    ) -> Result<JsonValue, String> {
        remote_access::update(this, config, tokens).await
    }

    pub async fn prepare_device_pairing(
        this: Instance<Self>,
        host_name: String,
    ) -> Result<JsonValue, String> {
        remote_access::control(this, remote_access::Action::Pair(host_name)).await
    }

    pub async fn list_paired_devices(this: Instance<Self>) -> Result<JsonValue, String> {
        remote_access::control(this, remote_access::Action::List).await
    }

    pub async fn revoke_paired_device(
        this: Instance<Self>,
        peer_id: String,
    ) -> Result<JsonValue, String> {
        remote_access::control(this, remote_access::Action::Revoke(peer_id)).await
    }

    pub async fn set_server_device_access(
        this: Instance<Self>,
        roster_id: String,
        peer_id: String,
        allowed: bool,
    ) -> Result<JsonValue, String> {
        let roster_id = uuid::Uuid::parse_str(&roster_id).map_err(|error| error.to_string())?;
        remote_access::control(
            this,
            remote_access::Action::SetServerDeviceAccess {
                roster_id,
                peer_id,
                allowed,
            },
        )
        .await
    }

    pub async fn update_builtin_server(
        this: Instance<Self>,
        config: JsonValue,
    ) -> Result<JsonValue, String> {
        remote_access::update_builtin_server(this, config).await
    }

    pub async fn builtin_server_invite(
        this: Instance<Self>,
        request: JsonValue,
    ) -> Result<JsonValue, String> {
        remote_access::builtin_server_invite(this, request).await
    }

    pub async fn join_maka_server(this: Instance<Self>, input: JsonValue) -> Result<(), String> {
        remote_access::join_maka_server(this, input).await
    }

    pub async fn leave_maka_server(this: Instance<Self>, role: String) -> Result<(), String> {
        remote_access::leave_maka_server(this, role).await
    }

    pub fn register_space_web_assets(
        &self,
        space_id: String,
        entry_path: String,
        files: JsonValue,
    ) -> Result<String, String> {
        register_space_web_scheme();
        let Some(map) = files.as_object() else {
            return Err(
                "space web assets must be an object mapping relative paths to base64 strings"
                    .into(),
            );
        };
        let mut decoded = std::collections::BTreeMap::new();
        for (path, value) in map {
            let Some(b64) = value.as_str() else {
                return Err(format!("space web asset {path} must be a base64 string"));
            };
            let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64)
                .map_err(|e| format!("invalid base64 for space web asset {path}: {e}"))?;
            decoded.insert(path.clone(), bytes);
        }
        self.web_mounts.register(&space_id, &entry_path, decoded)
    }

    pub fn unregister_space_web_assets(&self, mount_id: String) {
        self.web_mounts.unregister(&mount_id);
    }

    pub async fn installed_applications(
        this: Instance<Self>,
    ) -> Result<Vec<quick_tools::InstalledApplication>, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner, quick_tools::installed_applications()).await
    }

    pub async fn application_icon(this: Instance<Self>, id: String) -> Result<String, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner, quick_tools::application_icon(id)).await
    }

    pub async fn start_menu_applications(
        this: Instance<Self>,
    ) -> Result<Vec<quick_tools::StartMenuApplication>, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner, quick_tools::start_menu_applications()).await
    }

    pub async fn open_start_menu_application(
        this: Instance<Self>,
        id: String,
    ) -> Result<(), String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner, quick_tools::open_start_menu_application(id)).await
    }

    pub async fn application_instance(
        this: Instance<Self>,
        path: String,
    ) -> Result<Option<i32>, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner, quick_tools::application_instance(path)).await
    }

    pub async fn start_menu_actions(
        this: Instance<Self>,
        id: String,
    ) -> Result<quick_tools::StartMenuActions, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner, quick_tools::start_menu_actions(id)).await
    }

    pub async fn start_menu_action(
        this: Instance<Self>,
        id: String,
        action: String,
        instance: Option<String>,
    ) -> Result<(), String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner, quick_tools::start_menu_action(id, action, instance)).await
    }

    pub async fn application_action(
        this: Instance<Self>,
        path: String,
        pid: i32,
        action: String,
    ) -> Result<(), String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner, quick_tools::application_action(path, pid, action)).await
    }

    pub async fn search_file_names(
        this: Instance<Self>,
        query: String,
    ) -> Result<Vec<String>, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner, quick_tools::search_file_names(query)).await
    }

    pub async fn file_search_folders(this: Instance<Self>) -> Result<Vec<String>, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner, async {
            tokio::task::spawn_blocking(file_search::personal_folders)
                .await
                .map_err(|err| err.to_string())
        })
        .await
    }

    pub async fn scoped_file_search(
        this: Instance<Self>,
        query: String,
        roots: Vec<String>,
    ) -> Result<file_search::SearchResult, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner, file_search::search(query, roots)).await
    }

    pub fn dictation_storage_prefix(&self) -> String {
        format!("dictation.{}.", self.owner.client().source().state_domain)
    }

    pub fn dictation_microphone_status(&self) -> String {
        permission_settings::dictation_microphone_status().into()
    }

    pub async fn authorize_dictation_microphone(this: Instance<Self>) -> Result<(), String> {
        let (owner, closed) = this.with(|host| {
            let closed = match &host.client {
                ApplicationClient::Ui(services) => services.closed.clone(),
                _ => host.owner.stopping.clone(),
            };
            (host.owner.clone(), closed)
        });
        drop(this);
        execute(owner.clone(), async move {
            let action = match permission_settings::dictation_microphone_status() {
                "granted" => return Ok(()),
                "notDetermined" => "request",
                _ => "open",
            };
            permission_settings::while_open(
                &closed,
                &owner.stopping,
                permission_settings::desktop_action(action, "microphone"),
            )
            .await
            .map_err(|error| {
                if error == "Missing microphone usage description" {
                    "dictation.error.app_bundle_required".into()
                } else {
                    error
                }
            })
        })
        .await
    }

    pub fn dictation_microphones(&self) -> Vec<serde_json::Value> {
        match maka_audio_duplex::microphones() {
            Ok(devices) => devices
                .into_iter()
                .map(|mic| serde_json::json!(mic))
                .collect(),
            Err(error) => {
                log::warn!("Microphone enumeration failed: {error}");
                Vec::new()
            }
        }
    }

    pub fn realtime_capabilities(&self) -> JsonValue {
        realtime::capabilities()
    }

    pub fn realtime_cascade_supported(&self) -> bool {
        realtime::cascade_supported()
    }

    pub fn realtime_tts_voices(&self) -> Vec<serde_json::Value> {
        realtime::tts_voices()
    }

    pub fn resolve_realtime_endpoint(&self, input: JsonValue) -> Result<String, String> {
        realtime::resolve_endpoint(input)
    }

    pub async fn start_realtime(this: Instance<Self>, input: JsonValue) -> Result<(), String> {
        let owner = this.with(realtime::desktop)?;
        realtime::start(&owner, input)
    }

    pub async fn stop_realtime(this: Instance<Self>) -> Result<(), String> {
        let owner = this.with(realtime::desktop)?;
        drop(this);
        owner.realtime.stop().await;
        Ok(())
    }

    pub fn mute_realtime(&self, muted: bool) -> Result<(), String> {
        realtime::desktop(self)?.realtime.mute(muted)
    }

    pub async fn send_realtime_text(this: Instance<Self>, text: String) -> Result<(), String> {
        let owner = this.with(realtime::desktop)?;
        drop(this);
        execute(owner.clone(), async move {
            owner.realtime.send_text(&owner, text).await
        })
        .await
    }

    pub async fn next_realtime(this: Instance<Self>) -> Result<JsonValue, String> {
        let owner = this.with(realtime::desktop)?;
        drop(this);
        execute(owner.clone(), async move { owner.realtime.next().await }).await
    }

    pub fn legacy_dictation_key(&self) -> bool {
        dictation::legacy_key()
    }

    pub fn message_dictation(&self) -> Result<Instance<dictation::MessageDictation>, String> {
        Ok(Instance::new(dictation::MessageDictation::new(
            self.owner.clone(),
            self.client.clone(),
        )?))
    }

    pub async fn open_local_path(this: Instance<Self>, path: String) -> Result<(), String> {
        let filesystem = this.with(|host| host.owner.filesystem.clone());
        drop(this);
        nsh_core::element::open_path(translate_host_path(&filesystem, path)?).await
    }

    pub async fn reveal_local_path(this: Instance<Self>, path: String) -> Result<(), String> {
        let filesystem = this.with(|host| host.owner.filesystem.clone());
        drop(this);
        nsh_core::element::reveal_path(translate_host_path(&filesystem, path)?).await
    }

    pub async fn trash_local_path(this: Instance<Self>, path: String) -> Result<(), String> {
        let (owner, filesystem) =
            this.with(|host| (host.owner.clone(), host.owner.filesystem.clone()));
        drop(this);
        if matches!(filesystem, HostFilesystem::Remote) {
            return Err("Requires local Host".into());
        }
        execute(owner, quick_tools::trash_local_path(path)).await
    }

    pub async fn frontmost_application(this: Instance<Self>) -> Result<Option<String>, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner, quick_tools::frontmost_application()).await
    }

    pub async fn list_input_sources(this: Instance<Self>) -> Vec<input_source::InputSourceInfo> {
        drop(this);
        input_source::list_input_sources().await
    }

    pub async fn current_input_source(this: Instance<Self>) -> Option<String> {
        drop(this);
        input_source::current_input_source().await
    }

    pub async fn select_input_source(this: Instance<Self>, id: String) -> bool {
        drop(this);
        input_source::select_input_source(id).await
    }

    pub async fn clipboard_text_change(
        this: Instance<Self>,
        seen: Option<f64>,
    ) -> Result<quick_tools::ClipboardChange, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner, quick_tools::clipboard_text_change(seen)).await
    }

    pub async fn clipboard_history_change(
        this: Instance<Self>,
        seen: Option<f64>,
    ) -> Result<quick_tools::HistoryChange, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner, quick_tools::clipboard_history_change(seen)).await
    }

    pub async fn restore_clipboard_entry(
        this: Instance<Self>,
        entry: quick_tools::ClipboardEntry,
    ) -> Result<(), String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner, quick_tools::restore_clipboard_entry(entry)).await
    }

    pub async fn recent_workspaces(this: Instance<Self>) -> Result<JsonValue, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        let original = owner.clone();
        execute(owner, async move {
            let client = source.local(&original).await?;
            serde_json::to_value(client.recent_workspaces().await?)
                .map_err(|error| error.to_string())
        })
        .await
    }

    pub async fn set_recent_workspace(
        this: Instance<Self>,
        path: String,
    ) -> Result<JsonValue, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        let original = owner.clone();
        execute(owner, async move {
            let recent = source
                .local(&original)
                .await?
                .set_recent_workspace(path)
                .await?;
            serde_json::to_value(recent).map_err(|error| error.to_string())
        })
        .await
    }

    pub async fn recent_model(this: Instance<Self>) -> Result<JsonValue, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        let original = owner.clone();
        execute(owner, async move {
            let client = source.local(&original).await?;
            serde_json::to_value(client.recent_model().await?).map_err(|error| error.to_string())
        })
        .await
    }

    pub async fn set_recent_model(
        this: Instance<Self>,
        model: JsonValue,
    ) -> Result<JsonValue, String> {
        let model: maka_app_client::RecentModel =
            serde_json::from_value(model).map_err(|_| "Invalid recent model")?;
        model.validate()?;
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        let original = owner.clone();
        execute(owner, async move {
            let saved = source
                .local(&original)
                .await?
                .set_recent_model(model)
                .await?;
            serde_json::to_value(saved).map_err(|error| error.to_string())
        })
        .await
    }

    /// Capture attachment input before a session exists.
    pub async fn stage_intake(
        this: Instance<Self>,
        input: uploads::IntakeInput,
    ) -> Result<uploads::StagedIntake, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        uploads::stage_intake(owner, input).await
    }

    /// Open the native OS file picker and stage selected files before a session exists.
    pub async fn pick_staged_attachments(
        this: Instance<Self>,
    ) -> Result<uploads::DialogStaged, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        uploads::pick_staged(owner).await
    }
    pub fn asset_uri(&self, uri: String) -> Result<String, String> {
        self.client.asset_uri(uri)
    }

    #[getter]
    pub fn restored(&self) -> JsonValue {
        self.owner.reload.restored()
    }

    pub async fn begin_ui_reload(this: Instance<Self>) -> Result<(), String> {
        let reload = this.with(|host| host.owner.reload.clone());
        drop(this);
        reload.pause().await
    }

    pub fn cancel_ui_reload(&self) -> Result<(), String> {
        self.owner.reload.resume()
    }

    pub fn reload_ui(&self, state: JsonValue, cx: CallCx<'_>) -> Result<(), String> {
        let pending = self.owner.reload.prepare(state)?;
        // Queue after this JS call, so replacing its engine cannot interrupt it.
        cx.start(async move {
            if let Err(error) = pending.enqueue() {
                eprintln!("maka-workbench: UI reload failed: {error}");
            }
        });
        Ok(())
    }

    /// Convert diagram labels to paths locally; NSH keeps its existing SVG loader.
    pub async fn diagram_image(
        this: Instance<Self>,
        svg: String,
        reject_omitted_images: Option<bool>,
    ) -> Result<String, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner, async move {
            tokio::task::spawn_blocking(move || {
                diagrams::image(&svg, reject_omitted_images.unwrap_or_default())
            })
            .await
            .map_err(|error| format!("Diagram worker failed: {error}"))?
        })
        .await
    }

    pub async fn reveal_workspace_file(
        this: Instance<Self>,
        session_id: String,
        path: JsonValue,
    ) -> Result<(), String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        let path = resolve_local_file_target(owner, source, session_id, path).await?;
        nsh_core::element::reveal_path(path).await
    }

    pub async fn open_workspace_file(
        this: Instance<Self>,
        session_id: String,
        path: JsonValue,
    ) -> Result<(), String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        let path = resolve_local_file_target(owner.clone(), source, session_id, path).await?;
        let target = path.clone();
        execute(owner, async move {
            tokio::task::spawn_blocking(move || require_file_to_open(&target))
                .await
                .map_err(|error| format!("File metadata check failed: {error}"))?
        })
        .await?;
        nsh_core::element::open_path(path).await
    }

    pub async fn open_browser(this: Instance<Self>, target: String) -> Result<(), String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        links::open_browser(owner, target).await
    }

    /// Display only. Keep the original opaque WorkspacePath for every Host call.
    pub fn path_label(&self, path: JsonValue) -> Result<String, String> {
        let path: maka_agent_api::contract::WorkspacePath =
            serde_json::from_value(path).map_err(|_| "Invalid workspace path")?;
        path.validate().map_err(|_| "Invalid workspace path")?;
        files::path_label(&path)
    }
    /// Full interface scaling is available only on the pixel renderer.
    #[getter]
    pub fn ui_scale_supported(&self) -> bool {
        engine_context::<crate::UiScale>().is_some()
    }

    /// Whether the shell's native folder picker yields paths valid on the Host.
    #[getter]
    pub fn local_folder_picker(&self) -> bool {
        matches!(
            self.owner.filesystem,
            HostFilesystem::Native | HostFilesystem::Wsl { .. }
        )
    }

    /// The WSL distribution name when this Host is scoped to a WSL2 Root.
    #[getter]
    pub fn wsl_distro(&self) -> Option<String> {
        match &self.owner.filesystem {
            HostFilesystem::Wsl { distro } => Some(distro.clone()),
            _ => None,
        }
    }

    /// Re-layout and rasterize at the requested density, using the same input geometry.
    pub fn preview_ui_scale(&self, scale: f32) -> Result<(), String> {
        let control = engine_context::<crate::UiScale>()
            .ok_or("interface scale is controlled by this terminal's font size")?;
        (control.preview)(scale)
    }

    /// The pixel renderer's current interface scale, shared by all UI packages.
    #[getter]
    pub fn ui_scale_factor(&self) -> Result<f32, String> {
        engine_context::<crate::UiScale>().map_or(Ok(1.0), |control| (control.current)())
    }

    /// Physical terminal activity, independent of any focused input field.
    #[getter]
    pub fn foreground(&self) -> bool {
        engine_context::<crate::Foreground>().is_some_and(|foreground| *foreground.0.borrow())
    }

    /// Observe Fleet root connection state changes immediately without waiting for directory polls.
    pub fn watch_roots(&self, callback: Callback<u64>, cx: CallCx<'_>) {
        let mut changes = self.owner.fleet.subscribe_roots_changed();
        let stopped = tokio_util::sync::CancellationToken::new();
        let stop = stopped.clone();
        let cleanup = cx.on_cleanup(move || stop.cancel());
        cx.start(async move {
            while !stopped.is_cancelled() {
                tokio::select! {
                    biased;
                    _ = stopped.cancelled() => break,
                    changed = changes.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let rev = *changes.borrow_and_update();
                        callback.post(rev);
                    }
                }
            }
            cleanup.release();
        });
    }

    /// Observe this terminal's current activity for the calling view's lifetime.
    pub fn watch_foreground(&self, callback: Callback<bool>, cx: CallCx<'_>) {
        let Some(foreground) = engine_context::<crate::Foreground>() else {
            callback.post(false);
            return;
        };
        let mut changes = foreground.0.clone();
        let stopped = tokio_util::sync::CancellationToken::new();
        let stop = stopped.clone();
        let cleanup = cx.on_cleanup(move || stop.cancel());
        cx.start(async move {
            while !stopped.is_cancelled() {
                let active = *changes.borrow_and_update();
                callback.post(active);
                tokio::select! {
                    biased;
                    _ = stopped.cancelled() => break,
                    changed = changes.changed() => if changed.is_err() { break },
                }
            }
            cleanup.release();
        });
    }

    /// The native startup language, using the same resolver as the desktop.
    #[getter]
    pub fn system_locale(&self) -> String {
        maka_i18n::system_locale()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        self.owner.client().source().state_domain.clone()
    }

    pub fn take_startup_links(&self) -> Vec<String> {
        let Some(links) = engine_context::<StartupLinks>() else {
            return Vec::new();
        };
        std::mem::take(&mut *links.0.lock().unwrap()).into()
    }

    /// The optional session initially requested by the launcher.
    #[getter]
    pub fn initial_session(&self) -> Option<String> {
        self.initial_session.clone()
    }

    /// The optional WSL distribution initially requested by the launcher.
    #[getter]
    pub fn initial_wsl_distro(&self) -> Option<String> {
        self.owner.initial_wsl_distro.lock().unwrap().clone()
    }

    /// Capture a session without rebinding another view's editor or sends.
    pub fn session(
        &self,
        session_id: String,
        draft_slot: Option<String>,
    ) -> Result<Instance<ScopedHost>, String> {
        let draft_slot = match draft_slot.as_deref() {
            None | Some("composer") => "composer",
            Some("voice_relay") => "voice_relay",
            Some(other) => return Err(format!("Unknown draft slot: {other}")),
        };
        if session_id.is_empty() {
            return Err("session must not be empty".into());
        }
        Ok(Instance::new(ScopedHost {
            scope: Arc::new(Scope {
                owner: self.owner.clone(),
                client: self.client.clone(),
                session: session_id,
                draft_slot,
                reserved: Default::default(),
            }),
        }))
    }

    pub async fn refresh(this: Instance<Self>) -> Result<(), String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move { source.refresh(&owner).await }).await
    }

    /// Whether this Host published the service in its captured catalogue.
    pub async fn has_service(this: Instance<Self>, endpoint: String) -> Result<bool, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            let ok = source
                .read(&owner, |client| {
                    let endpoint = endpoint.clone();
                    async move { client.describe(&endpoint).await.map(|_| ()) }
                })
                .await
                .is_ok();
            Ok(ok)
        })
        .await
    }

    pub async fn has_method(
        this: Instance<Self>,
        endpoint: String,
        method: String,
    ) -> Result<bool, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            let client = source.resolve(&owner).await?;
            Ok(client.has_method(&endpoint, &method).await)
        })
        .await
    }

    /// Bind declared UI services locally; the first service call captures its
    /// child Host session from the latest observed deployment source.
    pub fn bind_ui(
        &self,
        source: JsonValue,
        instance: JsonValue,
        definition_basis: String,
    ) -> Result<Instance<ui_services::UiScope>, String> {
        let source = serde_json::from_value(source).map_err(|error| error.to_string())?;
        let instance = serde_json::from_value(instance).map_err(|error| error.to_string())?;
        Ok(Instance::new(ui_services::UiScope::new(
            self.owner.clone(),
            source,
            instance,
            definition_basis,
            self.initial_session.clone(),
        )?))
    }

    /// Confirm one generic service operation, retaining its original receipt.
    pub async fn mutation(
        this: Instance<Self>,
        endpoint: String,
        method: String,
        input: JsonValue,
    ) -> Result<JsonValue, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            let (client, endpoint, correlation) = source.mutation_context(&owner, endpoint).await?;
            let id = Uuid::new_v4();
            let mutation = client
                .mutation(
                    id,
                    &endpoint,
                    &method,
                    input,
                    Default::default(),
                    None,
                    correlation,
                )
                .await?;
            mutation.prepare().await?;
            let reply = mutation.confirm().await?;
            Ok(serde_json::json!({"operationId": id, "reply": reply}))
        })
        .await
    }

    /// Observe progress and cancellation of the original generic service call.
    pub async fn begin_mutation(
        this: Instance<Self>,
        endpoint: String,
        method: String,
        input: JsonValue,
    ) -> Result<Instance<OriginalMutation>, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        let original = execute(owner.clone(), async move {
            let (client, endpoint, correlation) = source.mutation_context(&owner, endpoint).await?;
            let mutation = client
                .mutation(
                    Uuid::new_v4(),
                    &endpoint,
                    &method,
                    input,
                    Default::default(),
                    None,
                    correlation,
                )
                .await?;
            mutation.prepare().await?;
            Ok(OriginalMutation::new(owner, mutation))
        })
        .await?;
        Ok(Instance::new(original))
    }

    pub async fn desktop_permission_settings(this: Instance<Self>) -> Result<JsonValue, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        let can_restart = owner.restart.get().is_some();
        execute(owner, async move {
            let mut value = tokio::task::spawn_blocking(permission_settings::desktop)
                .await
                .map_err(|e| e.to_string())??;
            value["canRestart"] = can_restart.into();
            Ok(value)
        })
        .await
    }

    pub async fn host_permission_settings(this: Instance<Self>) -> Result<JsonValue, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            let client = source.resolve(&owner).await?;
            let snapshot = permission_settings::host(&client, None).await?;
            let local = permission_settings::local(&client, owner.client(), &snapshot).await;
            Ok(serde_json::json!({"local": local, "status": snapshot}))
        })
        .await
    }

    pub async fn reveal_permission_application(
        this: Instance<Self>,
        host: bool,
    ) -> Result<(), String> {
        let (owner, source) = this.with(|h| (h.owner.clone(), h.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            let ApplicationClient::Ui(services) = &source else {
                return Err("Requires Settings".into());
            };
            services.require_settings_page()?;
            let path = if host {
                let client = source.resolve(&owner).await?;
                let identity = permission_settings::host(&client, Some(&[])).await?;
                if !permission_settings::local(&client, owner.client(), &identity).await {
                    return Err("Requires local Host".into());
                }
                identity.bundle_path.map(std::path::PathBuf::from)
            } else {
                permission_settings::desktop_app().1
            };
            permission_settings::reveal(path).await
        })
        .await
    }

    pub fn cancel_microphone_request(&self) {
        if let ApplicationClient::Ui(services) = &self.client
            && let Some(pending) = services.microphone.lock().unwrap().take()
        {
            pending.cancel();
        }
    }

    pub async fn perform_permission_setting(
        this: Instance<Self>,
        subject: String,
        action: String,
        grant: String,
    ) -> Result<(), String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        let mut page = None;
        if subject == "desktop"
            && action == "request"
            && grant == "microphone"
            && let ApplicationClient::Ui(services) = &source
        {
            let pending = services.closed.child_token();
            if let Some(previous) = services.microphone.lock().unwrap().replace(pending.clone()) {
                previous.cancel();
            }
            page = Some(pending);
        }
        drop(this);
        execute(owner.clone(), async move {
            let ApplicationClient::Ui(services) = &source else {
                return Err("System permission actions require the Settings page".into());
            };
            services.require_settings_page()?;
            if action == "restart" {
                if subject != "desktop"
                    || !matches!(
                        grant.as_str(),
                        "accessibility" | "screen_recording" | "input_monitoring"
                    )
                {
                    return Err("Invalid restart target".into());
                }
                let handler = owner
                    .restart
                    .get()
                    .ok_or("This launcher cannot restart Maka")?;
                let (send, recv) = tokio::sync::oneshot::channel();
                handler(send);
                return recv.await.map_err(|_| "Restart cancelled")?;
            }
            if action == "end" {
                if let Some(g) = owner
                    .guide
                    .lock()
                    .unwrap()
                    .as_ref()
                    .filter(|g| g.matches(services.permission_scope, &subject, &grant))
                {
                    g.close();
                }
                return Ok(());
            }
            let guiding = matches!(
                grant.as_str(),
                "accessibility" | "screen_recording" | "input_monitoring"
            ) && matches!(action.as_str(), "open" | "request");
            let guide = if guiding {
                Some(PermissionGuide::begin(
                    &owner.guide,
                    services.permission_scope,
                    &subject,
                    &grant,
                    services.guide_scope()?,
                ))
            } else {
                None
            };
            if guide.is_none()
                && let Some(old) = owner
                    .guide
                    .lock()
                    .unwrap()
                    .as_ref()
                    .filter(|g| g.scope == services.permission_scope)
            {
                old.close();
            }
            let action = action.as_str();
            let application = if subject == "desktop" {
                permission_settings::while_open(
                    page.as_ref().unwrap_or(&services.closed),
                    &owner.stopping,
                    permission_settings::desktop_action(action, &grant),
                )
                .await?;
                permission_settings::desktop_app()
            } else {
                if subject != "host" {
                    return Err("Unknown permission subject".into());
                }
                let client = source.resolve(&owner).await?;
                let snapshot = permission_settings::host(&client, Some(&[])).await?;
                if !permission_settings::local(&client, owner.client(), &snapshot).await {
                    return Err("Computer permission actions require the local Host".into());
                }
                let application = (
                    snapshot.application.clone(),
                    snapshot.bundle_path.as_ref().map(std::path::PathBuf::from),
                );
                permission_settings::host_action(&client, action, &grant).await?;
                application
            };
            if let Some(guide) = guide
                && action == "open"
            {
                permission_window::show_guide(&owner, source, guide, application.0, application.1)
                    .await?;
            }
            Ok(())
        })
        .await
    }

    pub async fn observe_permission_setting(
        this: Instance<Self>,
        subject: String,
        grant: String,
    ) -> Result<JsonValue, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            let ApplicationClient::Ui(services) = &source else {
                return Err("Requires Settings".into());
            };
            services.require_settings_page()?;
            let guide = owner.guide.lock().unwrap().clone();
            let Some(guide) = guide
                .filter(|g| g.active() && g.matches(services.permission_scope, &subject, &grant))
            else {
                return Ok(JsonValue::Null);
            };
            let state = if subject == "desktop" {
                let observed =
                    tokio::task::spawn_blocking(move || permission_settings::desktop_grant(&grant))
                        .await
                        .map_err(|e| e.to_string())??;
                serde_json::to_value(observed).map_err(|e| e.to_string())?
            } else {
                let client = source.resolve(&owner).await?;
                let snapshot = permission_settings::host(&client, Some(&[&grant])).await?;
                if !permission_settings::local(&client, owner.client(), &snapshot).await {
                    guide.close();
                    return Ok(JsonValue::Null);
                }
                let item = snapshot
                    .grants
                    .first()
                    .ok_or("Unsupported Host permission")?;
                serde_json::to_value(item.state).map_err(|e| e.to_string())?
            };
            if !guide.active() {
                return Ok(JsonValue::Null);
            }
            Ok(state)
        })
        .await
    }

    /// Whether this shell presents system permissions in a dedicated window.
    #[getter]
    pub fn system_permission_window(&self) -> bool {
        permission_window::available(&self.owner)
    }

    /// Opens the original pending request, preserving this UI's Host scope.
    pub async fn open_system_permission_setup(
        this: Instance<Self>,
        session_id: String,
        request_id: String,
    ) -> Result<(), String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            permission_window::open(owner, source, session_id, request_id).await
        })
        .await
    }

    /// Reads effective grants on the Host, never in the desktop process.
    pub async fn system_permission_status(
        this: Instance<Self>,
        session_id: String,
        request_id: String,
    ) -> Result<JsonValue, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            source
                .read(&owner, |client| {
                    let input =
                        serde_json::json!({"sessionId": session_id, "requestId": request_id});
                    async move {
                        require_contract(
                            AGENT,
                            "systemPermissionStatus",
                            &client.describe(AGENT).await?.contract,
                        )?;
                        client.query(AGENT, "systemPermissionStatus", input).await
                    }
                })
                .await
        })
        .await
    }

    /// Requests one OS grant through a human-only, journaled Host operation.
    pub async fn request_system_permission(
        this: Instance<Self>,
        session_id: String,
        request_id: String,
        grant: String,
    ) -> Result<JsonValue, String> {
        use maka_plugin_core::operation::{OperationCleanup, OperationOutcome, Receipt};
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            let grant: maka_agent_facts::interaction::SystemPermissionGrant =
                serde_json::from_value(serde_json::Value::String(grant)).map_err(|error| error.to_string())?;
            let client = source.resolve(&owner).await?;
            require_contract(AGENT, "requestSystemPermission", &client.describe(AGENT).await?.contract)?;
            let grant_value = serde_json::to_value(grant).map_err(|error| error.to_string())?;
            let original = client.pending_controls().await?.into_iter().find(|operation| {
                operation.method == "requestSystemPermission"
                    && operation.session_id.as_deref() == Some(session_id.as_str())
                    && operation.correlation["requestId"] == request_id
                    && operation.correlation["grant"] == grant_value
            });
            let (id, reply) = if let Some(original) = original {
                client.operation_for_control(original.id).await?;
                (original.id, client.recover(original.id).await?)
            } else {
                let id = Uuid::new_v4();
                let mutation = client.control(id, "requestSystemPermission", serde_json::json!({
                    "sessionId": session_id, "requestId": request_id, "grant": grant,
                })).await?;
                mutation.prepare().await?;
                (id, mutation.confirm().await?)
            };
            match reply.receipt {
                Receipt::Recorded { outcome: OperationOutcome::Returned { result: OperationResult::Success { value } }, cleanup: OperationCleanup::Confirmed } => Ok(value),
                Receipt::Recorded { outcome: OperationOutcome::Returned { result: OperationResult::Failure { diagnostic } }, cleanup: OperationCleanup::Confirmed } => Err(diagnostic),
                Receipt::Recorded { outcome: OperationOutcome::NotExecuted { .. }, cleanup: OperationCleanup::Confirmed } => Err("The permission request was prevented before execution.".into()),
                _ => Err(format!("The permission request has no confirmed result. Recover original operation {id} before requesting again.")),
            }
        }).await
    }

    pub async fn system_permission_actions(
        this: Instance<Self>,
        session_id: String,
        request_id: String,
    ) -> Result<Vec<String>, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            let record = source
                .read(&owner, |client| {
                    let session_id = session_id.clone();
                    let request_id = request_id.clone();
                    async move { system_permission::read(&client, &session_id, &request_id).await }
                })
                .await?;
            Ok(system_permission::actions(&record, &owner.local_root_id))
        })
        .await
    }

    pub async fn system_permission_action(
        this: Instance<Self>,
        session_id: String,
        request_id: String,
        action: String,
    ) -> Result<(), String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            let client = source.resolve(&owner).await?;
            let record = system_permission::read(&client, &session_id, &request_id).await?;
            system_permission::perform(&record, &owner.local_root_id, &action).await
        })
        .await
    }

    /// Query any service exposed by the original Host catalogue.
    pub async fn query(
        this: Instance<Self>,
        endpoint: String,
        method: String,
        input: JsonValue,
    ) -> Result<JsonValue, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            source
                .read(&owner, |client| {
                    let endpoint = endpoint.clone();
                    let method = method.clone();
                    let input = input.clone();
                    async move {
                        require_terminal_control_for_client(&client, &endpoint, &method).await?;
                        client.query(&endpoint, &method, input).await
                    }
                })
                .await
        })
        .await
    }

    /// Read the platform UI catalog and publish its immutable package locators.
    pub async fn read_ui(this: Instance<Self>, input: JsonValue) -> Result<JsonValue, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner.clone(), async move { owner.read_ui(input).await }).await
    }

    pub async fn room_media(
        this: Instance<Self>,
        token: String,
        command: JsonValue,
    ) -> Result<JsonValue, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner.clone(), async move {
            owner.media.command(&token, command).await
        })
        .await
    }

    pub async fn next_media_event(
        this: Instance<Self>,
        token: String,
    ) -> Result<JsonValue, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        execute(owner.clone(), async move {
            owner.media.next_event(&token).await
        })
        .await
    }

    /// Return an owned generic subscription, with no second handle table.
    pub async fn subscribe(
        this: Instance<Self>,
        endpoint: String,
        method: String,
        input: JsonValue,
    ) -> Result<Instance<ScopedSubscription>, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        let subscription = execute(owner.clone(), async move {
            let (subscription, kind) = source.subscribe(&owner, endpoint, method, input).await?;
            Ok(ScopedSubscription {
                owner,
                subscription: Arc::new(subscription),
                kind,
            })
        })
        .await?;
        Ok(Instance::new(subscription))
    }

    /// Keep the original Agent file stream with its typed native collector.
    pub async fn read_file(
        this: Instance<Self>,
        input: JsonValue,
    ) -> Result<Instance<ScopedSubscription>, String> {
        let file: maka_agent_api::contract::FileRead =
            serde_json::from_value(input.clone()).map_err(|_| "Invalid file read selector")?;
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        let subscription = execute(owner.clone(), async move {
            let subscription = source
                .read(&owner, |client| {
                    let input = input.clone();
                    async move {
                        require_contract(
                            AGENT,
                            "readFile",
                            &client.describe(AGENT).await?.contract,
                        )?;
                        client.subscribe(AGENT, "readFile", input).await
                    }
                })
                .await?;
            Ok(ScopedSubscription {
                owner,
                subscription: Arc::new(subscription),
                kind: SubscriptionKind::File {
                    source: Some(file),
                    client: source,
                },
            })
        })
        .await?;
        Ok(Instance::new(subscription))
    }

    /// Prepare and confirm one allowed Agent control, preserving its original receipt.
    pub async fn control(
        this: Instance<Self>,
        method: String,
        input: JsonValue,
        content: Option<String>,
    ) -> Result<JsonValue, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            let client = source.resolve(&owner).await?;
            let id = Uuid::new_v4();
            let resources = content
                .map(|text| resources::text("content", text))
                .unwrap_or_default();
            let mutation = client
                .control_with_resources(id, &method, input, resources)
                .await?;
            mutation.prepare().await?;
            let reply = mutation.confirm().await?;
            Ok(serde_json::json!({"operationId": id, "reply": reply}))
        })
        .await
    }

    /// Prepare an Agent control before the caller confirms the original operation.
    pub async fn begin_control(
        this: Instance<Self>,
        method: String,
        input: JsonValue,
    ) -> Result<Instance<OriginalMutation>, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        let original = execute(owner.clone(), async move {
            let client = source.resolve(&owner).await?;
            let mutation = client.control(Uuid::new_v4(), &method, input).await?;
            mutation.prepare().await?;
            Ok(OriginalMutation::new(owner, mutation))
        })
        .await?;
        Ok(Instance::new(original))
    }

    /// Stream a local file into the connected Host's Notes asset store (local or remote).
    pub async fn upload_local_note_asset(
        this: Instance<Self>,
        path: String,
    ) -> Result<JsonValue, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            let client = source.resolve(&owner).await?;
            note_assets::upload_local_note_asset(&client, path).await
        })
        .await
    }

    /// Stream a content-addressed Note asset into local cache and return a native file:// URL.
    pub async fn materialize_note_asset(
        this: Instance<Self>,
        asset_id: String,
    ) -> Result<String, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            let client = source.resolve(&owner).await?;
            note_assets::materialize_note_asset(&client, asset_id).await
        })
        .await
    }

    /// Return the read-only loopback URL serving offline bundled PDF.js viewer assets.
    pub async fn pdf_viewer_url(this: Instance<Self>) -> Result<String, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        let desktop = owner
            .desktop_owner
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .unwrap_or(owner);
        execute(desktop.clone(), async move {
            desktop
                .pdf_viewer_url
                .get_or_try_init(|| async {
                    let server = pdf_viewer::LoopbackServer::bind().await?;
                    let url = server.index_url.clone();
                    let cancel = desktop.stopping.clone();
                    desktop
                        .spawn(server.serve(cancel))
                        .map_err(|_| "Workbench host is shutting down.".to_owned())?;
                    Ok(url)
                })
                .await
                .cloned()
        })
        .await
    }

    /// Open a token-gated loopback Range media stream for an authorized file or attachment.
    pub async fn open_media_viewer(
        this: Instance<Self>,
        request: JsonValue,
    ) -> Result<JsonValue, String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        let req: media_viewer::MediaRequest = serde_json::from_value(request)
            .map_err(|err| format!("Invalid media viewer request: {err}"))?;
        let desktop = owner
            .desktop_owner
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .unwrap_or_else(|| owner.clone());
        execute(owner.clone(), async move {
            let server = desktop
                .media_viewer
                .get_or_try_init(|| async {
                    let (server, listener) = media_viewer::MediaServer::bind().await?;
                    let cancel = desktop.stopping.clone();
                    desktop
                        .spawn(server.clone().serve(listener, cancel))
                        .map_err(|_| "Workbench host is shutting down.".to_owned())?;
                    Ok::<_, String>(server)
                })
                .await?
                .clone();
            let (token, url) = server.open(owner.client().clone(), req).await?;
            Ok(serde_json::json!({
                "token": token,
                "url": url,
            }))
        })
        .await
    }

    /// Revoke an active media viewer token and abort any in-flight Range stream.
    pub async fn close_media_viewer(this: Instance<Self>, token: String) -> Result<(), String> {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        let desktop = owner
            .desktop_owner
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .unwrap_or(owner);
        if let Some(server) = desktop.media_viewer.get() {
            server.close(&token);
        }
        Ok(())
    }

    /// Export a compiled Note HTML document to .html or .pdf via the native Save dialog.
    pub async fn export_note_document(
        this: Instance<Self>,
        format: String,
        suggested_title: String,
        html: String,
    ) -> Result<JsonValue, String> {
        drop(this);
        note_assets::export_note_document(format, suggested_title, html).await
    }

    /// Export message text as Markdown (.md) or plain text (.txt) via the native Save dialog.
    pub async fn export_message_text(
        this: Instance<Self>,
        format: String,
        suggested_title: String,
        content: String,
    ) -> Result<JsonValue, String> {
        drop(this);
        message_export::export_message_text(format, suggested_title, content).await
    }

    /// Export a message share card as a 2x full-height PNG file or PNG data URL for clipboard copy.
    pub async fn export_message_image(
        this: Instance<Self>,
        mode: String,
        suggested_title: String,
        html: String,
    ) -> Result<JsonValue, String> {
        drop(this);
        message_export::export_message_image(mode, suggested_title, html).await
    }

    /// Confirm one Settings mutation with an optional request-local secret resource.
    pub async fn settings_mutation(
        this: Instance<Self>,
        endpoint: String,
        method: String,
        input: JsonValue,
        secret: Option<String>,
    ) -> Result<JsonValue, String> {
        let resources = resources::settings(&endpoint, &method, &input, secret)?;
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            let client = source.resolve(&owner).await?;
            let id = Uuid::new_v4();
            require_contract(
                &endpoint,
                &method,
                &client.describe(&endpoint).await?.contract,
            )?;
            let mutation = client
                .settings_mutation(id, &endpoint, &method, input, resources)
                .await?;
            mutation.prepare().await?;
            let reply = mutation.confirm().await?;
            Ok(serde_json::json!({"operationId": id, "reply": reply}))
        })
        .await
    }

    /// Prepare one Settings attempt whose progress and cancellation keep the original Call.
    pub async fn begin_setting(
        this: Instance<Self>,
        endpoint: String,
        method: String,
        input: JsonValue,
        secret: Option<String>,
    ) -> Result<Instance<OriginalMutation>, String> {
        let resources = resources::settings(&endpoint, &method, &input, secret)?;
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        let original = execute(owner.clone(), async move {
            let client = source.resolve(&owner).await?;
            require_contract(
                &endpoint,
                &method,
                &client.describe(&endpoint).await?.contract,
            )?;
            let mutation = client
                .settings_mutation(Uuid::new_v4(), &endpoint, &method, input, resources)
                .await?;
            mutation.prepare().await?;
            Ok(OriginalMutation::new(owner, mutation))
        })
        .await?;
        Ok(Instance::new(original))
    }

    /// Unresolved Settings attempts, independent of the selected Agent session.
    pub async fn pending_settings(this: Instance<Self>) -> Result<JsonValue, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            let client = source.local(&owner).await?;
            let operations = client.pending_settings().await?;
            serde_json::to_value(operations).map_err(|error| error.to_string())
        })
        .await
    }

    /// Read a Settings attempt's original receipt without repeating its mutation.
    pub async fn recover_setting(
        this: Instance<Self>,
        operation_id: String,
    ) -> Result<JsonValue, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        let id = Uuid::parse_str(&operation_id).map_err(|error| error.to_string())?;
        execute(owner.clone(), async move {
            let client = source.local(&owner).await?;
            client.operation_for_settings(id).await?;
            let reply = client.recover(id).await?;
            serde_json::to_value(reply).map_err(|error| error.to_string())
        })
        .await
    }

    /// Fence a Settings attempt only before its preparation has committed.
    pub async fn abandon_setting(
        this: Instance<Self>,
        operation_id: String,
    ) -> Result<JsonValue, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        let id = Uuid::parse_str(&operation_id).map_err(|error| error.to_string())?;
        execute(owner.clone(), async move {
            let client = source.local(&owner).await?;
            client.operation_for_settings(id).await?;
            let operation = client.abandon_unprepared(id).await?;
            serde_json::to_value(operation).map_err(|error| error.to_string())
        })
        .await
    }

    /// Unresolved controls across this admitted Root, independent of the selected session.
    pub async fn pending_controls(this: Instance<Self>) -> Result<JsonValue, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        execute(owner.clone(), async move {
            let client = source.local(&owner).await?;
            let operations = client.pending_controls().await?;
            serde_json::to_value(operations).map_err(|error| error.to_string())
        })
        .await
    }

    /// Read a control's original receipt without reissuing its business method.
    pub async fn recover_control(
        this: Instance<Self>,
        operation_id: String,
    ) -> Result<JsonValue, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        let id = Uuid::parse_str(&operation_id).map_err(|error| error.to_string())?;
        execute(owner.clone(), async move {
            let client = source.local(&owner).await?;
            client.operation_for_control(id).await?;
            let reply = client.recover(id).await?;
            serde_json::to_value(reply).map_err(|error| error.to_string())
        })
        .await
    }

    /// Dismiss an original's recovery prompt, retaining its reference and actual outcome.
    pub async fn dismiss_control(this: Instance<Self>, operation_id: String) -> Result<(), String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        let id = Uuid::parse_str(&operation_id).map_err(|error| error.to_string())?;
        execute(owner.clone(), async move {
            let client = source.local(&owner).await?;
            client.dismiss_control(id).await
        })
        .await
    }

    /// Fence a control only if its preparation has not committed.
    pub async fn abandon_control(
        this: Instance<Self>,
        operation_id: String,
    ) -> Result<JsonValue, String> {
        let (owner, source) = this.with(|host| (host.owner.clone(), host.client.clone()));
        drop(this);
        let id = Uuid::parse_str(&operation_id).map_err(|error| error.to_string())?;
        execute(owner.clone(), async move {
            let client = source.local(&owner).await?;
            client.operation_for_control(id).await?;
            let operation = client.abandon_unprepared(id).await?;
            serde_json::to_value(operation).map_err(|error| error.to_string())
        })
        .await
    }
}

#[class]
impl ScopedHost {
    /// The immutable session selected when this editor scope was created.
    #[getter]
    pub fn session_id(&self) -> String {
        self.scope.session.clone()
    }

    /// Execute one original terminal mutation in this immutable session.
    pub async fn terminal(
        this: Instance<Self>,
        method: String,
        input: JsonValue,
    ) -> Result<JsonValue, String> {
        let scope = this.with(|host| host.scope.clone());
        drop(this);
        terminal::mutate(scope, method, input).await
    }

    /// Unresolved original terminal actions for this exact session and Host.
    pub async fn pending_terminals(this: Instance<Self>) -> Result<JsonValue, String> {
        let scope = this.with(|host| host.scope.clone());
        drop(this);
        terminal::pending(scope).await
    }

    /// Recover an original terminal receipt, never repeat its business input.
    pub async fn recover_terminal(
        this: Instance<Self>,
        operation_id: String,
    ) -> Result<JsonValue, String> {
        let scope = this.with(|host| host.scope.clone());
        drop(this);
        terminal::recover(scope, operation_id).await
    }

    /// Fence a terminal original only if preparation did not commit.
    pub async fn abandon_terminal(
        this: Instance<Self>,
        operation_id: String,
    ) -> Result<JsonValue, String> {
        let scope = this.with(|host| host.scope.clone());
        drop(this);
        terminal::abandon(scope, operation_id).await
    }

    /// Read this editor's persisted draft and its monotonic editing revision.
    pub async fn load_draft(this: Instance<Self>) -> Result<JsonValue, String> {
        let scope = this.with(|host| host.scope.clone());
        execute(scope.owner.clone(), async move {
            let client = scope.client.local(&scope.owner).await?;
            match client
                .load_draft(AGENT, &scope.session, scope.draft_slot)
                .await?
            {
                Some(draft) => serde_json::to_value(draft).map_err(|error| error.to_string()),
                None => Ok(serde_json::json!({"revision": 0, "text": "", "attachments": []})),
            }
        })
        .await
    }

    /// Persist an edit before sending; a stale writer cannot replace a newer draft.
    pub async fn save_draft(
        this: Instance<Self>,
        expected_revision: u64,
        edit: JsonValue,
    ) -> Result<JsonValue, String> {
        let scope = this.with(|host| host.scope.clone());
        let edit: maka_app_client::DraftEdit =
            serde_json::from_value(edit).map_err(|_| "Invalid complete draft edit")?;
        execute(scope.owner.clone(), async move {
            let client = scope.client.local(&scope.owner).await?;
            let draft = client
                .save_draft(
                    AGENT,
                    &scope.session,
                    scope.draft_slot,
                    (expected_revision != 0).then_some(expected_revision),
                    edit,
                )
                .await?;
            serde_json::to_value(draft).map_err(|error| error.to_string())
        })
        .await
    }

    /// Admit attachment input under this editor's session owner.
    pub fn begin_intake(&self, input: uploads::IntakeInput) -> Instance<uploads::UploadIntake> {
        Instance::new(uploads::UploadIntake::begin(self.scope.clone(), input))
    }

    /// Open the native OS file picker and begin uploading selected files under this session.
    pub async fn pick_attachments(this: Instance<Self>) -> Result<uploads::DialogUpload, String> {
        let scope = this.with(|host| host.scope.clone());
        drop(this);
        uploads::pick_upload(scope).await
    }

    /// Upload a file that was selected before the session was created.
    pub fn begin_staged_upload(
        &self,
        file: Instance<uploads::StagedFile>,
    ) -> Result<Instance<uploads::UploadIntake>, String> {
        Ok(Instance::new(uploads::UploadIntake::staged(
            self.scope.clone(),
            file,
        )?))
    }

    /// Observe original upload receipts, including work admitted by an older view.
    pub fn watch_uploads(&self) -> Instance<uploads::UploadSubscription> {
        Instance::new(uploads::UploadSubscription::new(self.scope.clone()))
    }

    /// Distinguish a local selection failure from an original journaled upload.
    pub async fn find_upload(
        this: Instance<Self>,
        operation_id: String,
    ) -> Result<JsonValue, String> {
        let scope = this.with(|host| host.scope.clone());
        let id = Uuid::parse_str(&operation_id).map_err(|error| error.to_string())?;
        execute(scope.owner.clone(), async move {
            let client = scope.client.local(&scope.owner).await?;
            let operation = client
                .find_upload(&scope.session, scope.draft_slot, id)
                .await?;
            serde_json::to_value(operation).map_err(|error| error.to_string())
        })
        .await
    }

    /// Read an original upload's receipt without selecting or uploading bytes again.
    pub async fn recover_upload(
        this: Instance<Self>,
        operation_id: String,
    ) -> Result<JsonValue, String> {
        let scope = this.with(|host| host.scope.clone());
        let id = Uuid::parse_str(&operation_id).map_err(|error| error.to_string())?;
        execute(scope.owner.clone(), async move {
            let client = scope.client.local(&scope.owner).await?;
            client
                .operation_for_upload(&scope.session, scope.draft_slot, id)
                .await?;
            client.recover(id).await?;
            let operation = client
                .operation_for_upload(&scope.session, scope.draft_slot, id)
                .await?;
            serde_json::to_value(operation).map_err(|error| error.to_string())
        })
        .await
    }

    /// Fence an upload only before its original preparation has committed.
    pub async fn abandon_upload(
        this: Instance<Self>,
        operation_id: String,
    ) -> Result<JsonValue, String> {
        let scope = this.with(|host| host.scope.clone());
        let id = Uuid::parse_str(&operation_id).map_err(|error| error.to_string())?;
        execute(scope.owner.clone(), async move {
            let client = scope.client.local(&scope.owner).await?;
            client
                .operation_for_upload(&scope.session, scope.draft_slot, id)
                .await?;
            let operation = client.abandon_unprepared(id).await?;
            serde_json::to_value(operation).map_err(|error| error.to_string())
        })
        .await
    }

    /// Reserve one new send of an exact persisted draft revision. Once this
    /// returns, saving the draft makes a new revision this send never takes.
    pub async fn reserve_send(
        this: Instance<Self>,
        draft_revision: u64,
        selection: JsonValue,
    ) -> Result<String, String> {
        let scope = this.with(|host| host.scope.clone());
        execute(scope.owner.clone(), async move {
            let client = scope.client.local(&scope.owner).await?;
            let id = Uuid::new_v4();
            let mutation = client
                .reserve_send_draft(
                    id,
                    AGENT,
                    &scope.session,
                    scope.draft_slot,
                    draft_revision,
                    selection,
                )
                .await?;
            scope.reserved.lock().unwrap().insert(id, mutation);
            Ok(id.to_string())
        })
        .await
    }

    /// Prepare and confirm a send reserved by `reserve_send`.
    pub async fn confirm_send(
        this: Instance<Self>,
        operation_id: String,
    ) -> Result<JsonValue, String> {
        let scope = this.with(|host| host.scope.clone());
        let id = Uuid::parse_str(&operation_id).map_err(|error| error.to_string())?;
        execute(scope.owner.clone(), async move {
            let mutation = scope
                .reserved
                .lock()
                .unwrap()
                .remove(&id)
                .ok_or("send was not reserved by this view")?;
            let mutation = mutation.open().await?;
            mutation.prepare().await?;
            let reply = mutation.confirm().await?;
            Ok(serde_json::json!({"operationId": id, "reply": reply}))
        })
        .await
    }

    /// Freeze a new attempt of a confirmed unsent message without touching the editor.
    pub async fn retry_send(
        this: Instance<Self>,
        operation_id: String,
        selection: JsonValue,
    ) -> Result<String, String> {
        let scope = this.with(|host| host.scope.clone());
        let original = Uuid::parse_str(&operation_id).map_err(|error| error.to_string())?;
        execute(scope.owner.clone(), async move {
            let client = scope.client.local(&scope.owner).await?;
            scope.owned_operation(&client, original).await?;
            let id = Uuid::new_v4();
            let send = client.retry_send(original, id, selection).await?;
            scope.reserved.lock().unwrap().insert(id, send);
            Ok(id.to_string())
        })
        .await
    }

    /// Observe the native message ledger without replaying the original send.
    pub async fn send_delivery(
        this: Instance<Self>,
        operation_id: String,
    ) -> Result<JsonValue, String> {
        let scope = this.with(|host| host.scope.clone());
        let id = Uuid::parse_str(&operation_id).map_err(|error| error.to_string())?;
        execute(scope.owner.clone(), async move {
            let client = scope.client.local(&scope.owner).await?;
            scope.owned_operation(&client, id).await?;
            serde_json::to_value(client.send_delivery(id).await?).map_err(|error| error.to_string())
        })
        .await
    }

    /// Restore a confirmed unsent message and its verified attachments into the
    /// persisted draft and dismiss the pending send in one journal transaction.
    pub async fn restore_send(
        this: Instance<Self>,
        operation_id: String,
        expected_revision: u64,
    ) -> Result<JsonValue, String> {
        let scope = this.with(|host| host.scope.clone());
        let original = Uuid::parse_str(&operation_id).map_err(|error| error.to_string())?;
        execute(scope.owner.clone(), async move {
            let client = scope.client.local(&scope.owner).await?;
            scope.owned_operation(&client, original).await?;
            let draft = client
                .restore_send(
                    original,
                    AGENT,
                    &scope.session,
                    scope.draft_slot,
                    (expected_revision != 0).then_some(expected_revision),
                )
                .await?;
            serde_json::to_value(draft).map_err(|error| error.to_string())
        })
        .await
    }

    /// Hide one original message without replaying or cancelling it.
    pub async fn dismiss_send(this: Instance<Self>, operation_id: String) -> Result<(), String> {
        let scope = this.with(|host| host.scope.clone());
        let id = Uuid::parse_str(&operation_id).map_err(|error| error.to_string())?;
        execute(scope.owner.clone(), async move {
            let client = scope.client.local(&scope.owner).await?;
            scope.owned_operation(&client, id).await?;
            client.dismiss_send(id).await
        })
        .await
    }

    /// Read unresolved original sends after a view or application restart.
    pub async fn pending(this: Instance<Self>) -> Result<JsonValue, String> {
        let scope = this.with(|host| host.scope.clone());
        execute(scope.owner.clone(), async move {
            let client = scope.client.local(&scope.owner).await?;
            let operations = client
                .pending_operations(AGENT, &scope.session, scope.draft_slot)
                .await?;
            serde_json::to_value(operations).map_err(|error| error.to_string())
        })
        .await
    }

    /// Query only a previously persisted operation; never submit its send again.
    pub async fn recover(this: Instance<Self>, operation_id: String) -> Result<JsonValue, String> {
        let scope = this.with(|host| host.scope.clone());
        let id = Uuid::parse_str(&operation_id).map_err(|error| error.to_string())?;
        execute(scope.owner.clone(), async move {
            let client = scope.client.local(&scope.owner).await?;
            scope.owned_operation(&client, id).await?;
            let reply = client.recover(id).await?;
            serde_json::to_value(reply).map_err(|error| error.to_string())
        })
        .await
    }

    /// Fence only an original attempt whose preparation has not committed.
    pub async fn abandon_unprepared(
        this: Instance<Self>,
        operation_id: String,
    ) -> Result<JsonValue, String> {
        let scope = this.with(|host| host.scope.clone());
        let id = Uuid::parse_str(&operation_id).map_err(|error| error.to_string())?;
        execute(scope.owner.clone(), async move {
            let client = scope.client.local(&scope.owner).await?;
            scope.owned_operation(&client, id).await?;
            scope.reserved.lock().unwrap().remove(&id);
            let operation = client.abandon_unprepared(id).await?;
            serde_json::to_value(operation).map_err(|error| error.to_string())
        })
        .await
    }
}

impl Scope {
    async fn owned_operation(&self, client: &Client, id: Uuid) -> Result<(), String> {
        client
            .operation_for_draft(AGENT, &self.session, self.draft_slot, id)
            .await?;
        Ok(())
    }
}

/// A native subscription owns cleanup even if its promise or VM disappears.
#[class]
pub struct ScopedSubscription {
    owner: Arc<Owner>,
    subscription: Arc<Subscription>,
    kind: SubscriptionKind,
}
enum SubscriptionKind {
    Events,
    RoomSpace(RoomVideo),
    File {
        source: Option<maka_agent_api::contract::FileRead>,
        client: ApplicationClient,
    },
}

impl SubscriptionKind {
    fn video(&self) -> Option<&RoomVideo> {
        match self {
            Self::RoomSpace(video) => Some(video),
            _ => None,
        }
    }
}

impl Drop for ScopedSubscription {
    fn drop(&mut self) {
        if let Some(video) = self.kind.video() {
            video.close();
        }
        let subscription = self.subscription.clone();
        let _ = self.owner.spawn(async move { subscription.close().await });
        // Once task admission closes, Client.close owns final session cleanup.
    }
}

#[class]
impl ScopedSubscription {
    /// Verify a complete current-file stream using its original selector, off the JS heap.
    pub async fn read_file(this: Instance<Self>) -> Result<Instance<files::CapturedFile>, String> {
        let (owner, subscription, source) = this.with_mut(|item| {
            let source = match &mut item.kind {
                SubscriptionKind::File { source, client } => {
                    source.take().map(|source| (source, client.clone()))
                }
                SubscriptionKind::Events | SubscriptionKind::RoomSpace(_) => None,
            };
            (item.owner.clone(), item.subscription.clone(), source)
        });
        drop(this);
        let (source, client) =
            source.ok_or("File subscription already consumed or is not a file read")?;
        let capture = execute(owner, async move {
            let outcome = files::collect(&subscription, &source).await?;
            tokio::task::spawn_blocking(move || {
                let mut capture = files::presentation(outcome, source)?;
                capture.route_image(&client)?;
                Ok(capture)
            })
            .await
            .map_err(|_| "Current file presentation worker failed")?
        })
        .await?;
        Ok(Instance::new(capture))
    }
    /// Pull one observation from the original subscription.
    pub async fn next(this: Instance<Self>) -> Result<JsonValue, String> {
        if this.with(|item| matches!(item.kind, SubscriptionKind::File { .. })) {
            return Err("Consume file subscriptions with readFile".into());
        }
        let (owner, subscription, video) = this.with(|item| {
            (
                item.owner.clone(),
                item.subscription.clone(),
                item.kind.video().cloned(),
            )
        });
        drop(this);
        execute(owner.clone(), async move {
            let event = subscription.next().await;
            if let Some(video) = &video
                && !matches!(&event, Ok(Some(SubscriptionEvent::Item(_))))
            {
                video.close();
            }
            let mut value = match event? {
                Some(SubscriptionEvent::Item(value) | SubscriptionEvent::Finished(value)) => value,
                None => JsonValue::Null,
            };
            if let Some(video) = video {
                video.observe(&owner, &mut value)?;
            }
            Ok(value)
        })
        .await
    }

    /// Close this original subscription without releasing unknown physical work.
    pub async fn close(this: Instance<Self>) -> Result<(), String> {
        this.with(|item| {
            if let Some(video) = item.kind.video() {
                video.close();
            }
        });
        let (owner, subscription) =
            this.with(|item| (item.owner.clone(), item.subscription.clone()));
        drop(this);
        execute(owner, async move { subscription.close().await }).await
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FleetRefreshKind {
    Directory,
    NetworkChange,
}

impl FleetRefreshKind {
    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::NetworkChange, _) | (_, Self::NetworkChange) => Self::NetworkChange,
            (Self::Directory, Self::Directory) => Self::Directory,
        }
    }
}

trait InboundPeerEvents: Send {
    fn next_peer(&mut self) -> impl std::future::Future<Output = Option<String>> + Send;
}

impl InboundPeerEvents for maka_host_runtime::application::host::InboundPeerWatcher {
    async fn next_peer(&mut self) -> Option<String> {
        self.next().await.ok().flatten()
    }
}

trait NetworkChangeEvents: Send {
    fn next_change(&mut self) -> impl std::future::Future<Output = bool> + Send;
}

impl NetworkChangeEvents for maka_app_client::NetworkChangeWatcher {
    async fn next_change(&mut self) -> bool {
        self.changed().await
    }
}

type FleetRefreshFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>>;

#[allow(clippy::too_many_arguments)]
async fn run_fleet_resilience_loop<I, N, OnIn, Start, NextDelay, HasReconn>(
    owner_stop: tokio_util::sync::CancellationToken,
    fleet_stop: tokio_util::sync::CancellationToken,
    mut inbound_watcher: Option<I>,
    mut net_watcher: Option<N>,
    mut reconnect_rx: tokio::sync::mpsc::Receiver<()>,
    mut on_inbound: OnIn,
    mut start_refresh: Start,
    mut next_delay: NextDelay,
    mut has_reconnecting_server_roots: HasReconn,
) where
    I: InboundPeerEvents,
    N: NetworkChangeEvents,
    OnIn: FnMut(&str) -> bool,
    Start: FnMut(FleetRefreshKind) -> Option<FleetRefreshFuture>,
    NextDelay: FnMut() -> Option<std::time::Duration>,
    HasReconn: FnMut() -> bool,
{
    let mut tick = tokio::time::interval(maka_app_client::SLEEP_WATCH_TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_wall = std::time::SystemTime::now();
    let mut last_mono = std::time::Instant::now();
    let mut retry_at: Option<tokio::time::Instant> = None;
    let mut dir_err_backoff = std::time::Duration::from_secs(1);
    let mut in_flight: Option<FleetRefreshFuture> = None;
    let mut pending: Option<FleetRefreshKind> = None;

    macro_rules! enqueue_refresh {
        ($kind:expr) => {{
            let kind: FleetRefreshKind = $kind;
            if in_flight.is_none() {
                match start_refresh(kind) {
                    Some(fut) => in_flight = Some(fut),
                    None => break,
                }
            } else {
                pending = Some(match pending {
                    Some(existing) => existing.merge(kind),
                    None => kind,
                });
            }
        }};
    }

    loop {
        let retry_deadline = in_flight.is_none().then_some(retry_at).flatten();
        tokio::select! {
            biased;
            () = owner_stop.cancelled() => break,
            () = fleet_stop.cancelled() => break,
            inbound = async {
                match &mut inbound_watcher {
                    Some(watcher) => watcher.next_peer().await,
                    None => std::future::pending().await,
                }
            } => match inbound {
                Some(peer_id) => {
                    if !on_inbound(&peer_id) {
                        break;
                    }
                }
                None => {
                    inbound_watcher = None;
                }
            },
            changed = async {
                match &mut net_watcher {
                    Some(watcher) => watcher.next_change().await,
                    None => std::future::pending().await,
                }
            } => {
                if !changed {
                    net_watcher = None;
                    continue;
                }
                retry_at = None;
                dir_err_backoff = std::time::Duration::from_secs(1);
                last_wall = std::time::SystemTime::now();
                last_mono = std::time::Instant::now();
                tick.reset();
                enqueue_refresh!(FleetRefreshKind::NetworkChange);
            }
            signal = reconnect_rx.recv() => match signal {
                Some(()) => {
                    retry_at = None;
                    dir_err_backoff = std::time::Duration::from_secs(1);
                    enqueue_refresh!(FleetRefreshKind::Directory);
                }
                None => break,
            },
            res = async {
                match &mut in_flight {
                    Some(fut) => fut.await,
                    None => std::future::pending().await,
                }
            } => {
                in_flight = None;
                // Re-baseline clocks after I/O so slow HTTP/directory calls are never
                // misclassified as another sleep-resume cycle on the next tick.
                last_wall = std::time::SystemTime::now();
                last_mono = std::time::Instant::now();
                tick.reset();
                if let Some(next_kind) = pending.take() {
                    retry_at = None;
                    match start_refresh(next_kind) {
                        Some(fut) => in_flight = Some(fut),
                        None => break,
                    }
                } else {
                    match res {
                        Ok(()) => {
                            dir_err_backoff = std::time::Duration::from_secs(1);
                            retry_at = next_delay().map(|wait| tokio::time::Instant::now() + wait);
                        }
                        Err(_) => {
                            if has_reconnecting_server_roots() {
                                retry_at = Some(tokio::time::Instant::now() + dir_err_backoff);
                                dir_err_backoff =
                                    (dir_err_backoff * 2).min(std::time::Duration::from_secs(4));
                            } else {
                                retry_at = None;
                            }
                        }
                    }
                }
            }
            () = async {
                match retry_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            } => {
                retry_at = None;
                enqueue_refresh!(FleetRefreshKind::Directory);
            }
            _ = tick.tick() => {
                let now_wall = std::time::SystemTime::now();
                let now_mono = std::time::Instant::now();
                let resumed = maka_app_client::sleep_resume_detected(
                    last_wall,
                    now_wall,
                    last_mono,
                    now_mono,
                    maka_app_client::SLEEP_WATCH_TICK,
                );
                last_wall = now_wall;
                last_mono = now_mono;
                if resumed {
                    retry_at = None;
                    dir_err_backoff = std::time::Duration::from_secs(1);
                    enqueue_refresh!(FleetRefreshKind::NetworkChange);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::require_file_to_open;

    #[test]
    fn require_file_to_open_allows_regular_file_and_rejects_directories_and_app_bundles() {
        let temp = tempfile::tempdir().expect("tempdir");
        let file = temp.path().join("notes.txt");
        std::fs::write(&file, b"hello").expect("write file");
        assert_eq!(require_file_to_open(&file), Ok(()));

        let dir = temp.path().join("folder");
        std::fs::create_dir(&dir).expect("create dir");
        assert_eq!(
            require_file_to_open(&dir),
            Err("open_path_directory".to_owned())
        );

        for bundle_name in ["Example.app", "UPPER.APP"] {
            let bundle = temp.path().join(bundle_name);
            std::fs::create_dir(&bundle).expect("create app bundle dir");
            assert_eq!(
                require_file_to_open(&bundle),
                Err("open_path_directory".to_owned())
            );
        }

        let missing = temp.path().join("missing.txt");
        assert_eq!(
            require_file_to_open(&missing),
            Err("agent_reveal_missing".to_owned())
        );
    }

    #[cfg(unix)]
    #[test]
    fn require_file_to_open_follows_symlinks_to_app_bundles_and_files() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().expect("tempdir");
        let bundle = temp.path().join("Target.app");
        std::fs::create_dir(&bundle).expect("create app bundle dir");
        let bundle_link = temp.path().join("AliasToApp");
        symlink(&bundle, &bundle_link).expect("create symlink to app bundle");
        assert_eq!(
            require_file_to_open(&bundle_link),
            Err("open_path_directory".to_owned())
        );

        let file = temp.path().join("readme.md");
        std::fs::write(&file, b"# hi").expect("write file");
        let file_link = temp.path().join("readme-link.md");
        symlink(&file, &file_link).expect("create symlink to file");
        assert_eq!(require_file_to_open(&file_link), Ok(()));

        let broken_link = temp.path().join("broken");
        symlink(temp.path().join("gone.app"), &broken_link).expect("create broken symlink");
        assert_eq!(
            require_file_to_open(&broken_link),
            Err("agent_reveal_missing".to_owned())
        );
    }

    #[cfg(unix)]
    #[test]
    fn require_file_to_open_rejects_non_regular_unix_socket() {
        use std::os::unix::net::UnixListener;

        let temp = tempfile::tempdir().expect("tempdir");
        let sock_path = temp.path().join("test.sock");
        let _listener = UnixListener::bind(&sock_path).expect("bind unix socket");
        assert_eq!(
            require_file_to_open(&sock_path),
            Err("open_path_unsupported".to_owned())
        );
    }

    #[test]
    fn legacy_mutation_terminal_control_contract_blocks_acquire_and_control_before_input() {
        use super::require_terminal_control_if_needed;
        use maka_plugin_core::contract::{Interface, MethodMode};

        let current = maka_workspace_api::terminal::contract();
        assert_eq!(
            require_terminal_control_if_needed("terminal", "acquire", &current),
            Ok(())
        );
        assert_eq!(
            require_terminal_control_if_needed("terminal", "control", &current),
            Ok(())
        );

        let mut legacy = current.clone();
        let Interface::Service { methods } = &mut legacy.interface else {
            panic!("terminal contract must be a service");
        };
        methods
            .get_mut("control")
            .expect("terminal.control descriptor")
            .mode = MethodMode::Mutation;

        let expected_err = Err(
            "Host terminal.control has an incompatible method contract; update this Host to use this feature"
                .to_owned(),
        );
        assert_eq!(
            require_terminal_control_if_needed("terminal", "acquire", &legacy),
            expected_err
        );
        assert_eq!(
            require_terminal_control_if_needed("terminal", "control", &legacy),
            expected_err
        );
        // Read-only terminal inspection on an older Host remains permitted.
        for readonly_method in ["list", "read", "watch", "watchOutput"] {
            assert_eq!(
                require_terminal_control_if_needed("terminal", readonly_method, &legacy),
                Ok(())
            );
        }
    }

    use std::sync::{Arc, Mutex};
    use tokio_util::sync::CancellationToken;

    use super::{
        FleetRefreshKind, InboundPeerEvents, NetworkChangeEvents, run_fleet_resilience_loop,
    };

    impl InboundPeerEvents for tokio::sync::mpsc::Receiver<String> {
        async fn next_peer(&mut self) -> Option<String> {
            self.recv().await
        }
    }

    impl NetworkChangeEvents for tokio::sync::mpsc::Receiver<()> {
        async fn next_change(&mut self) -> bool {
            self.recv().await.is_some()
        }
    }

    #[tokio::test]
    async fn resilience_loop_consumes_inbound_and_network_events_while_refresh_is_in_flight() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let owner_stop = CancellationToken::new();
        let fleet_stop = CancellationToken::new();
        let (inbound_tx, inbound_rx) = tokio::sync::mpsc::channel::<String>(4);
        let (net_tx, net_rx) = tokio::sync::mpsc::channel::<()>(4);
        let (reconnect_tx, reconnect_rx) = tokio::sync::mpsc::channel::<()>(4);

        let inbound_seen = Arc::new(tokio::sync::Notify::new());
        let inbound_peers = Arc::new(Mutex::new(Vec::<String>::new()));
        let first_started = Arc::new(tokio::sync::Notify::new());
        let release_first = Arc::new(tokio::sync::Notify::new());
        let second_done = Arc::new(tokio::sync::Notify::new());
        let started_kinds = Arc::new(Mutex::new(Vec::<FleetRefreshKind>::new()));
        let active_count = Arc::new(AtomicUsize::new(0));
        let max_concurrency = Arc::new(AtomicUsize::new(0));

        let task = tokio::spawn({
            let owner_stop = owner_stop.clone();
            let fleet_stop = fleet_stop.clone();
            let inbound_seen = inbound_seen.clone();
            let inbound_peers = inbound_peers.clone();
            let first_started = first_started.clone();
            let release_first = release_first.clone();
            let second_done = second_done.clone();
            let started_kinds = started_kinds.clone();
            let active_count = active_count.clone();
            let max_concurrency = max_concurrency.clone();
            let reconnect_tx = reconnect_tx.clone();
            async move {
                run_fleet_resilience_loop(
                    owner_stop,
                    fleet_stop,
                    Some(inbound_rx),
                    Some(net_rx),
                    reconnect_rx,
                    move |peer_id| {
                        inbound_peers.lock().unwrap().push(peer_id.to_owned());
                        let _ = reconnect_tx.try_send(());
                        inbound_seen.notify_one();
                        true
                    },
                    move |kind| {
                        let call_index = {
                            let mut kinds = started_kinds.lock().unwrap();
                            kinds.push(kind);
                            kinds.len()
                        };
                        let cur = active_count.fetch_add(1, Ordering::SeqCst) + 1;
                        max_concurrency.fetch_max(cur, Ordering::SeqCst);
                        let active_count = active_count.clone();
                        let first_started = first_started.clone();
                        let release_first = release_first.clone();
                        let second_done = second_done.clone();
                        Some(Box::pin(async move {
                            if call_index == 1 {
                                first_started.notify_one();
                                release_first.notified().await;
                            }
                            active_count.fetch_sub(1, Ordering::SeqCst);
                            if call_index == 2 {
                                second_done.notify_one();
                            }
                            Ok(())
                        }))
                    },
                    || None,
                    || false,
                )
                .await;
            }
        });

        // 1. Trigger a Directory refresh that blocks (simulating a 15s HTTP request).
        reconnect_tx.send(()).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), first_started.notified())
            .await
            .expect("first refresh must start");

        // 2. While the first refresh is still blocked, inbound peer and network change events
        //    must be consumed immediately without blocking and without violating single-in-flight.
        inbound_tx.send("win-peer-1".into()).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), inbound_seen.notified())
            .await
            .expect("inbound peer event must be processed immediately while refresh is in flight");
        assert_eq!(inbound_peers.lock().unwrap().as_slice(), ["win-peer-1"]);

        net_tx.send(()).await.unwrap();
        tokio::task::yield_now().await;
        assert_eq!(
            started_kinds.lock().unwrap().as_slice(),
            [FleetRefreshKind::Directory],
            "network change while in flight must coalesce instead of running concurrently"
        );
        assert_eq!(max_concurrency.load(Ordering::SeqCst), 1);

        // 3. Unblock the first refresh: the coalesced follow-up must run immediately as
        //    NetworkChange (upgraded over Directory) while maintaining concurrency == 1.
        release_first.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(2), second_done.notified())
            .await
            .expect("coalesced NetworkChange refresh must run immediately after first finishes");
        assert_eq!(
            started_kinds.lock().unwrap().as_slice(),
            [FleetRefreshKind::Directory, FleetRefreshKind::NetworkChange]
        );
        assert_eq!(max_concurrency.load(Ordering::SeqCst), 1);

        owner_stop.cancel();
        tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .expect("resilience loop must exit promptly on cancellation")
            .unwrap();
    }
}
