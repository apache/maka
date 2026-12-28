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

/// Read-only summary of another enrolled Root reachable through the active router.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerRootSummary {
    pub root_id: String,
    pub name: String,
    pub online: bool,
    /// When this peer is an explicit model-share source, carries the provider's
    /// underlying Root ID for picker deduplication only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underlying_root_id: Option<String>,
}

/// An explicit Root route captured by a trusted embedding. The implementation
/// owns connection selection and authentication and must verify the target Root.
pub trait RootRouter: Send + Sync {
    fn ingress_grant(&self) -> Option<RootIngressGrant> {
        None
    }

    /// Snapshot of other enrolled Roots known to the directory router.
    fn peers(&self) -> Vec<PeerRootSummary> {
        Vec::new()
    }

    /// Broadcast channel firing a target `root_id` whenever it transitions to online.
    fn subscribe_online(&self) -> Option<tokio::sync::broadcast::Receiver<String>> {
        None
    }

    /// A mutation ID names this transport attempt. Its input can also contain
    /// a domain operation ID that remains stable across transport attempts.
    fn call<'a>(
        &'a self,
        root: &'a str,
        endpoint: &'a str,
        method: &'a str,
        input: Value,
        attachments: Attachments,
        mutation: Option<uuid::Uuid>,
    ) -> BoxFuture<'a, std::result::Result<Value, RootCallError>>;

    /// Open an authenticated bidirectional stream to a registered channel on a peer Root.
    fn open_stream<'a>(
        &'a self,
        _root: &'a str,
        _channel: &'a str,
    ) -> BoxFuture<'a, std::result::Result<RootStream, RootCallError>> {
        Box::pin(async {
            Err(RootCallError::Unavailable(
                "Root streaming is unavailable on this router".into(),
            ))
        })
    }
}

pub trait RootStreamIo:
    tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static
{
}
impl<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static> RootStreamIo for S {}

pub type RootStream = Box<dyn RootStreamIo>;

/// Target capability requested by a remote inference stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShareTarget {
    Model {
        connection_id: String,
        model_id: String,
    },
    External {
        runtime: String,
    },
}

/// RAII handle binding a live remote inference execution to a model share's runtime state.
pub struct ModelShareExecutionGuard {
    token: tokio_util::sync::CancellationToken,
    on_drop: Option<Box<dyn FnOnce() + Send>>,
}

impl ModelShareExecutionGuard {
    pub fn new(
        token: tokio_util::sync::CancellationToken,
        on_drop: impl FnOnce() + Send + 'static,
    ) -> Self {
        Self {
            token,
            on_drop: Some(Box::new(on_drop)),
        }
    }

    pub fn token(&self) -> &tokio_util::sync::CancellationToken {
        &self.token
    }
}

impl Drop for ModelShareExecutionGuard {
    fn drop(&mut self) {
        if let Some(cleanup) = self.on_drop.take() {
            cleanup();
        }
    }
}

/// Live authorization owner for a single cross-server model share on the provider Host.
pub trait ModelShareLease: Send + Sync {
    fn share_id(&self) -> &str;

    fn current_scope(
        &self,
    ) -> std::result::Result<maka_agent_facts::configuration::policy::ShareScope, &'static str>;

    /// Change counter watch driving catalog updates (never relied on for hard execution cancellation).
    fn subscribe_changes(&self) -> tokio::sync::watch::Receiver<u64>;

    fn record_tokens(&self, delta: u64) -> BoxFuture<'_, std::result::Result<(), String>>;

    /// Atomically verify admission against the live share state and register a cancellable execution.
    fn register_execution(
        &self,
        target: ShareTarget,
        parent_cancel: tokio_util::sync::CancellationToken,
    ) -> std::result::Result<ModelShareExecutionGuard, String>;
}

/// Authenticated peer identity delivered to a registered Root stream handler.
#[derive(Clone)]
pub enum RootStreamPeer {
    Server {
        root_id: String,
        co_located: bool,
    },
    ModelShare {
        share_id: String,
        lease: Arc<dyn ModelShareLease>,
    },
}

impl std::fmt::Debug for RootStreamPeer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Server {
                root_id,
                co_located,
            } => f
                .debug_struct("RootStreamPeer::Server")
                .field("root_id", root_id)
                .field("co_located", co_located)
                .finish(),
            Self::ModelShare { share_id, .. } => f
                .debug_struct("RootStreamPeer::ModelShare")
                .field("share_id", share_id)
                .finish(),
        }
    }
}

impl RootStreamPeer {
    /// Stable provider-side isolation key for conversation caches, external sessions, and scratch dirs.
    pub fn isolation_key(&self) -> String {
        match self {
            Self::Server { root_id, .. } => root_id.clone(),
            Self::ModelShare { share_id, .. } => format!("share:{share_id}"),
        }
    }
}

pub type RootStreamHandler = Arc<
    dyn Fn(
            RootStreamPeer,
            RootStream,
            tokio_util::sync::CancellationToken,
        ) -> BoxFuture<'static, ()>
        + Send
        + Sync,
>;

#[derive(Default)]
pub struct RootStreamRegistry {
    next_id: std::sync::atomic::AtomicU64,
    handlers: tokio::sync::watch::Sender<BTreeMap<String, (u64, RootStreamHandler)>>,
}

impl RootStreamRegistry {
    pub fn register(
        self: &Arc<Self>,
        channel: impl Into<String>,
        handler: RootStreamHandler,
    ) -> RootStreamRegistration {
        let channel = channel.into();
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.handlers.send_modify(|handlers| {
            handlers.insert(channel.clone(), (id, handler));
        });
        RootStreamRegistration {
            registry: self.clone(),
            channel,
            id,
        }
    }

    pub fn get(&self, channel: &str) -> Option<RootStreamHandler> {
        self.handlers
            .borrow()
            .get(channel)
            .map(|(_, handler)| handler.clone())
    }
}

pub struct RootStreamRegistration {
    registry: Arc<RootStreamRegistry>,
    channel: String,
    id: u64,
}

impl RootStreamRegistration {
    pub fn replaced(&self) -> impl Future<Output = bool> + Send + use<> {
        let mut handlers = self.registry.handlers.subscribe();
        let channel = self.channel.clone();
        let id = self.id;
        async move {
            handlers
                .wait_for(|handlers| {
                    handlers
                        .get(&channel)
                        .is_some_and(|(current, _)| *current != id)
                })
                .await
                .is_ok()
        }
    }
}

impl Drop for RootStreamRegistration {
    fn drop(&mut self) {
        self.registry.handlers.send_if_modified(|handlers| {
            if handlers
                .get(&self.channel)
                .is_some_and(|(id, _)| *id == self.id)
            {
                handlers.remove(&self.channel);
                true
            } else {
                false
            }
        });
    }
}

/// Methods published to directory Host peers by the trusted embedding.
pub struct RootIngressGrant {
    pub endpoint: &'static str,
    pub methods: &'static [&'static str],
}

#[derive(Debug, thiserror::Error)]
pub enum RootCallError {
    #[error("Root route unavailable: {0}")]
    Unavailable(String),
    #[error("Root rejected request: {0}")]
    Rejected(String),
}

/// Trusted native initialization receives facts from its actual Host owner,
/// after the initialization resource fence has been acquired. There is no guest
/// constructor, serialized capability, or implicit service activation here.
/// Any acquired native work remains the returned NativeOwner's responsibility.
pub struct NativeContext {
    pub(super) activation: Activation,
    pub(super) package: PackageRef,
    pub(super) persistence: Option<NativePersistence>,
    pub(super) services: NativeServices,
    pub(super) builtin_server: super::host::remote_access::BuiltinServerReader,
    pub(super) host_management: super::host::remote_access::HostManagementReader,
    pub(super) root_router: Option<Arc<dyn RootRouter>>,
    pub(super) root_streams: Option<Arc<RootStreamRegistry>>,
    pub(super) active_packages:
        tokio::sync::watch::Receiver<Arc<BTreeMap<PackageRef, Arc<maka_packages::Package>>>>,
}
impl NativeContext {
    /// Exact immutable package selected by the actual deployment plan.
    pub fn package(&self) -> &PackageRef {
        &self.package
    }

    pub fn activation(&self) -> &Activation {
        &self.activation
    }
    /// Captured imports for work owned by this actual native plugin. This is
    /// not a grant; every invocation still passes the embedding's Host policy.
    pub fn services(&self) -> NativeServices {
        self.services.clone()
    }
    pub fn builtin_server(&self) -> super::host::remote_access::BuiltinServerReader {
        self.builtin_server.clone()
    }
    pub fn host_management(&self) -> super::host::remote_access::HostManagementReader {
        self.host_management.clone()
    }

    /// An embedding may supply routes to other admitted Roots.
    pub fn root_router(&self) -> Option<Arc<dyn RootRouter>> {
        self.root_router.clone()
    }

    /// Register a handler for authenticated bidirectional streams opened by peer Roots.
    pub fn register_root_stream(
        &self,
        channel: impl Into<String>,
        handler: RootStreamHandler,
    ) -> Option<RootStreamRegistration> {
        self.root_streams
            .as_ref()
            .map(|registry| registry.register(channel, handler))
    }

    /// Ephemeral applications have no persistence.
    pub fn persistence(&self) -> Option<&NativePersistence> {
        self.persistence.as_ref()
    }

    /// Live immutable packages for instances currently in `Phase::Active` in this Host
    /// that declare bundled skills.
    pub fn active_packages(
        &self,
    ) -> tokio::sync::watch::Receiver<Arc<BTreeMap<PackageRef, Arc<maka_packages::Package>>>> {
        self.active_packages.clone()
    }
}

/// Exact applied source and its actual store travel together. Stable native
/// data ownership uses the Root domain, deployment UUID and instance identity;
/// source revision and activation epoch identify execution, not a new data owner.
/// Cloning the store retains its lease; it does not acknowledge native cleanup.
pub struct NativePersistence {
    pub(super) plan: Arc<maka_plugin_core::plan::Plan>,
    pub(super) source: DeploymentRef,
    pub(super) store: Arc<maka_event_log::root_store::RootStore>,
}
impl NativePersistence {
    /// Checked plan for this activation's exact source, not a later deployment head.
    pub fn plan(&self) -> &maka_plugin_core::plan::Plan {
        &self.plan
    }

    pub fn source(&self) -> &DeploymentRef {
        &self.source
    }
    pub fn store(&self) -> &Arc<maka_event_log::root_store::RootStore> {
        &self.store
    }
}

/// Structural identity of a local dynamic-import target still starting up.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SettlingTarget {
    pub instance: InstanceId,
    pub path: Vec<String>,
    pub package_id: String,
    pub export: String,
}

/// Atomic snapshot of active dynamic import bindings together with the
/// non-disabled local targets still starting for each declared dynamic import.
#[derive(Default)]
pub struct DynamicImportsSnapshot {
    bindings: BTreeMap<String, Vec<Binding>>,
    settling: BTreeMap<String, Vec<SettlingTarget>>,
}

impl DynamicImportsSnapshot {
    pub(super) fn new(
        bindings: BTreeMap<String, Vec<Binding>>,
        settling: BTreeMap<String, Vec<SettlingTarget>>,
    ) -> Self {
        Self { bindings, settling }
    }

    pub fn bindings(&self, import: &str) -> &[Binding] {
        self.bindings.get(import).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn is_settling(&self, import: &str) -> bool {
        self.settling
            .get(import)
            .is_some_and(|targets| !targets.is_empty())
    }

    pub fn settling_targets(&self, import: &str) -> &[SettlingTarget] {
        self.settling.get(import).map(Vec::as_slice).unwrap_or(&[])
    }

    pub(super) fn bindings_map(&self) -> &BTreeMap<String, Vec<Binding>> {
        &self.bindings
    }

    pub(super) fn settling_map(&self) -> &BTreeMap<String, Vec<SettlingTarget>> {
        &self.settling
    }
}

/// Frozen imports, own exports and dispatch for the original native activation.
/// Unlike a request Context, this handle does not inherit a peer's cancellation
/// or permission evidence. It cannot redirect retired bindings to a replacement.
#[derive(Clone)]
pub struct NativeServices {
    pub(super) activation: Activation,
    pub(super) imports: Arc<BTreeMap<String, Vec<Binding>>>,
    pub(super) dynamic_imports: tokio::sync::watch::Receiver<Arc<DynamicImportsSnapshot>>,
    pub(super) exports: Arc<BTreeMap<String, Binding>>,
    pub(super) dispatch: Weak<Dispatch>,
    pub(super) issuer: Issuer,
    pub(super) selected_method: Option<Arc<SelectedNativeMethod>>,
    pub(super) preparation_resources:
        maka_capabilities::model_preparation::ModelPreparationResources,
}
/// Private origin evidence can only be created through the Host's native factory
/// context. Public Identity remains observation and is never an authorization.
pub(super) struct NativeOrigin {
    pub activation: Activation,
    pub selected_method: Option<Arc<SelectedNativeMethod>>,
    pub caller_context: Option<Arc<dyn std::any::Any + Send + Sync>>,
    direct_resources:
        std::sync::OnceLock<std::sync::Weak<maka_plugin_core::work::resources::Resources>>,
}
impl NativeOrigin {
    pub(super) fn is_direct(&self, scope: &Scope) -> bool {
        self.direct_resources
            .get()
            .and_then(std::sync::Weak::upgrade)
            .is_some_and(|resources| Arc::ptr_eq(&resources, &scope.resources))
    }
}

/// An in-memory method capability captured by trusted native initialization.
/// It is never serialized or reconstructed from model-provided identifiers.
pub struct SelectedNativeMethod {
    pub(super) binding: Binding,
    pub(super) method: String,
}
impl SelectedNativeMethod {
    pub(super) fn matches(&self, binding: &Binding, method: &str) -> bool {
        self.binding.consumer() == binding.consumer()
            && self.binding.provider() == binding.provider()
            && self.binding.registration_epoch() == binding.registration_epoch()
            && self.binding.export() == binding.export()
            && self.method == method
    }
    pub(super) fn recovers(&self, consumer: &Activation, reference: &RecoveryRef) -> bool {
        self.binding.consumer() == consumer
            && self.binding.provider().instance() == &reference.namespace
            && self.binding.export() == reference.export
            && self.method == reference.method
    }
}
impl NativeServices {
    /// Shared Host allocation admission for model capture and streaming uploads.
    pub fn model_preparation_resources(
        &self,
    ) -> maka_capabilities::model_preparation::ModelPreparationResources {
        self.preparation_resources.clone()
    }

    pub fn imports(&self) -> impl Iterator<Item = (&str, &[Binding])> {
        self.imports
            .iter()
            .map(|(name, bindings)| (name.as_str(), bindings.as_slice()))
    }
    /// Snapshot of currently active bindings for one declared dynamic import.
    pub fn dynamic_bindings(&self, import: &str) -> Vec<Binding> {
        self.dynamic_imports.borrow().bindings(import).to_vec()
    }
    /// Observe atomic dynamic import bindings and settling state without retiring this activation.
    pub fn watch_dynamic_imports(
        &self,
    ) -> tokio::sync::watch::Receiver<Arc<DynamicImportsSnapshot>> {
        self.dynamic_imports.clone()
    }
    /// Select one captured service, including an export published by this owner.
    /// Own exports cannot execute until activation has successfully published them.
    pub fn binding(&self, target: &ServiceTarget) -> Result<&Binding> {
        super::context::select_service(&self.imports, &self.exports, target)
    }
    /// Capture the exact method selected by a native tool declaration. Requests
    /// made from this handle authorize only that original binding and method;
    /// auxiliary calls still require the embedding's independent native grants.
    pub fn select_method(&self, target: &ServiceTarget, method: &str) -> Result<Self> {
        self.select_binding_method(self.binding(target)?, method)
    }
    /// Select a member of this activation's actual captured import bindings.
    /// The index selects only from that immutable capture; it is not a grant.
    pub fn select_import_method(
        &self,
        import: &str,
        provider: usize,
        method: &str,
    ) -> Result<Self> {
        let binding = self
            .imports
            .get(import)
            .and_then(|bindings| bindings.get(provider))
            .ok_or("selected native import provider is unavailable")?;
        self.select_binding_method(binding, method)
    }
    fn select_binding_method(&self, binding: &Binding, method: &str) -> Result<Self> {
        let Interface::Service { methods } = &binding.contract().interface else {
            return Err("selected native method requires a service".into());
        };
        if !methods.contains_key(method) || !binding.allows_method(method) {
            return Err("selected native service method is unavailable".into());
        }
        let mut selected = self.clone();
        selected.selected_method = Some(Arc::new(SelectedNativeMethod {
            binding: binding.clone(),
            method: method.into(),
        }));
        Ok(selected)
    }
    /// The native owner supplies its domain work's identity and cancellation.
    /// A request is inert until ordinary call/subscribe/mutate/recover admission succeeds.
    pub fn request(
        &self,
        identity: maka_capabilities::call::Identity,
        cancellation: CancellationToken,
    ) -> Result<NativeRequest> {
        self.request_inner(identity, cancellation, None, None)
    }
    /// Carry actual native context for work without a Session or Run custody.
    pub fn request_with_context<T: std::any::Any + Send + Sync>(
        &self,
        identity: maka_capabilities::call::Identity,
        cancellation: CancellationToken,
        context: Arc<T>,
    ) -> Result<NativeRequest> {
        self.request_inner(identity, cancellation, None, Some(context))
    }

    /// Inherit the original work custody through actual Host child scopes.
    pub fn request_with_work(
        &self,
        identity: maka_capabilities::call::Identity,
        cancellation: CancellationToken,
        custody: Arc<dyn maka_plugin_core::work::WorkCustody>,
    ) -> Result<NativeRequest> {
        self.request_inner(identity, cancellation, Some(custody), None)
    }
    /// Carry one actual native domain context through local Host dispatch.
    /// It is never encoded, recovered from identifiers, or sent to another Host.
    pub fn request_with_work_and_context<T: std::any::Any + Send + Sync>(
        &self,
        identity: maka_capabilities::call::Identity,
        cancellation: CancellationToken,
        custody: Arc<dyn maka_plugin_core::work::WorkCustody>,
        context: Arc<T>,
    ) -> Result<NativeRequest> {
        self.request_inner(identity, cancellation, Some(custody), Some(context))
    }

    fn request_inner(
        &self,
        identity: maka_capabilities::call::Identity,
        cancellation: CancellationToken,
        custody: Option<Arc<dyn maka_plugin_core::work::WorkCustody>>,
        caller_context: Option<Arc<dyn std::any::Any + Send + Sync>>,
    ) -> Result<NativeRequest> {
        let origin = NativeOrigin {
            activation: self.activation.clone(),
            selected_method: self.selected_method.clone(),
            caller_context,
            direct_resources: std::sync::OnceLock::new(),
        };
        let scope = match custody {
            Some(custody) => self
                .issuer
                .issue_with_work(identity, origin, cancellation, custody),
            None => self.issuer.issue_with(identity, origin, cancellation),
        }
        .map_err(|error| error.to_string())?;
        let origin = self
            .issuer
            .evidence::<NativeOrigin>(&scope)
            .expect("just-issued native scope");
        assert!(
            origin
                .direct_resources
                .set(Arc::downgrade(&scope.resources))
                .is_ok()
        );
        Ok(NativeRequest(Context {
            stream: None,
            caller: None,
            native_context: None,
            local_input: None,
            scope,
            consumer: self.activation.clone(),
            requester: self.activation.clone(),
            operation: None,
            operation_scope: None,
            state: Err("native requests have no captured provider state".into()),
            attachments: Attachments::default(),
            imports: self.imports.clone(),
            exports: self.exports.clone(),
            dispatch: self.dispatch.clone(),
        }))
    }
}
/// Owned domain request, independent of the service call that started the work.
/// NativeOwner must finish all such requests before confirming its own cleanup.
/// Drop only requests cancellation; it cannot acknowledge executor cleanup.
pub struct NativeRequest(Context);
impl std::ops::Deref for NativeRequest {
    type Target = Context;
    fn deref(&self) -> &Context {
        &self.0
    }
}
impl NativeRequest {
    /// Only adds restrictions; the request still needs its original admission.
    pub fn with_sandbox_floor(mut self, floor: &maka_sandbox::Sandbox) -> Result<Self> {
        self.0
            .scope
            .restrict_sandbox(floor)
            .map_err(|error| error.to_string())?;
        Ok(self)
    }

    pub async fn finish(&self) -> Result<()> {
        self.0
            .scope
            .finish()
            .await
            .map_err(|error| error.to_string())
    }
}
impl Drop for NativeRequest {
    fn drop(&mut self) {
        self.0.scope.cancellation.cancel();
    }
}
