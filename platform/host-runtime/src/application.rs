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

//! Host service execution over the shared plugin lifecycle kernel.
pub mod abi;
pub mod backend;
mod caller;
mod completion;
mod context;
pub mod host;
pub mod logs;
pub mod management;
mod native_context;
pub mod operations;
mod owner;
mod provider_journal;
mod resource_ingress;
mod sql_completion;
pub mod transport;
pub use caller::{Caller, HostCallerAuthority};
pub use completion::{HandlerError, HandlerResult, HandlerValue};
pub use context::Context;
pub use native_context::{
    DynamicImportsSnapshot, ModelShareExecutionGuard, ModelShareLease, NativeContext,
    NativePersistence, NativeRequest, NativeServices, PeerRootSummary, RootCallError,
    RootIngressGrant, RootRouter, RootStream, RootStreamHandler, RootStreamIo, RootStreamPeer,
    RootStreamRegistration, RootStreamRegistry, SelectedNativeMethod, SettlingTarget, ShareTarget,
};
pub use resource_ingress::{
    CallResources, RESOURCE_CHUNK_LIMIT, ResourceCapture, ResourceCapturer, ResourceDescriptor,
};
pub mod requests;
mod subscriptions;
pub use maka_plugin_core::contract::ServiceTarget;
pub use subscriptions::Subscription;

use futures_util::future::BoxFuture;
pub use maka_capabilities::call::Attachments;
use maka_capabilities::call::Issuer;
use maka_capabilities::call::Scope;
use maka_event_log::applications::intents::{CallerConfirmation, CallerIntent, RecordedIntent};
use maka_packages::Package;
use maka_plugin_core::work::resources::Ticket;
use maka_plugin_core::{
    composition::{Input, InstanceId},
    contract::{Contract, Interface, MethodMode},
    deployment::DeploymentRef,
    operation::{
        OperationCleanup, OperationObservation, OperationOutcome, OperationReply, OperationResult,
        Receipt, RecoveryRef,
    },
    package::{Implementation, PackageRef, Packages},
    plan::{Plan, RemoteExports},
    runtime::{Activation, Capability, Phase, Published, Status},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    sync::{
        Arc, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub type Result<T> = std::result::Result<T, String>;

/// Runs only after final lifetime and Host policy admission. A handler error does
/// not prove failed cleanup; the owner separately settles Scope resources.
pub trait Handler: Send + Sync + 'static {
    fn call(
        &self,
        method: String,
        input: Value,
        context: Context,
    ) -> BoxFuture<'static, HandlerResult>;
}

/// Trusted Host policy, checked in the same owner turn as core admission.
/// Scope observation, package identity and a binding are not authorization.
pub trait Policy: Send + Sync + 'static {
    fn admit(&self, invocation: Invocation<'_>) -> Result<()>;
    /// Correlate resources across requests from one authenticated original
    /// caller. Called inside final admission, after `admit`, using private Scope
    /// evidence. This observation grants no method or resource access.
    fn caller(&self, _scope: &Scope) -> Option<Caller> {
        None
    }
    /// Authenticate a peer's caller-commit attestation against the original
    /// Scope's private evidence. This is additional to ordinary admission, not
    /// a Host grant or proof of another process's SQLite commit. Default deny.
    /// Checked in the final owner turn before execution, without an await.
    fn confirm_peer_mutation(
        &self,
        _invocation: Invocation<'_>,
        _intent: &CallerConfirmation,
    ) -> Result<()> {
        Err("peer caller confirmation is not authorized".into())
    }
    /// Reading caller history is independent of mutation and receipt admission.
    fn lookup_intent(&self, _invocation: IntentLookupInvocation<'_>) -> Result<()> {
        Err("caller intent lookup is not authorized".into())
    }
    /// Mutation admission never grants access to historical operation records.
    fn recover(&self, _invocation: RecoveryInvocation<'_>) -> Result<()> {
        Err("operation recovery is not authorized".into())
    }
}

/// Borrowed facts at final admission. Exact execution identities and actual
/// payloads stay distinct from the Scope's private authorization evidence.
#[derive(Clone, Copy)]
pub struct Invocation<'a> {
    pub scope: &'a Scope,
    /// True only for dispatches originating from an active instance's own
    /// captured composition bindings inside this deployment.
    pub internal_caller: bool,
    pub native_origin: Option<&'a Activation>,
    pub selected_native_method: Option<&'a SelectedNativeMethod>,
    pub consumer: &'a Activation,
    pub provider: &'a Activation,
    pub export: &'a str,
    pub contract: &'a Contract,
    pub method: &'a str,
    pub input: &'a Value,
    pub attachments: &'a Attachments,
}

/// The Host derives this caller namespace from the captured active consumer.
pub struct IntentLookupInvocation<'a> {
    pub scope: &'a Scope,
    pub internal_caller: bool,
    pub native_origin: Option<&'a Activation>,
    pub selected_native_method: Option<&'a SelectedNativeMethod>,
    pub consumer: &'a Activation,
    pub source: &'a DeploymentRef,
    pub operation: Uuid,
}

pub struct RecoveryInvocation<'a> {
    pub scope: &'a Scope,
    pub internal_caller: bool,
    pub native_origin: Option<&'a Activation>,
    pub selected_native_method: Option<&'a SelectedNativeMethod>,
    pub consumer: &'a Activation,
    pub reference: &'a RecoveryRef,
}

/// The actual native owner survives rejected exports and failed close futures.
/// Successful close confirms its resources have settled; dropping a close
/// observer or future is not that confirmation.
pub trait NativeOwner: Send + Sync + 'static {
    /// Start activation-owned background work after exports are published.
    /// Must return promptly; close must settle any work started here, even if
    /// this hook panics. Rejected or already retiring activations never start.
    fn activated(&self) {}
    fn try_reconfigure(&self, _next: &Value) -> bool {
        false
    }
    /// Signal retirement before accepted calls drain. This nonblocking hook may
    /// cancel owned pre-admission work that would otherwise delay those calls.
    /// It does not release resources or acknowledge cleanup; close still owns it.
    fn retiring(&self) {}
    /// Immutable execution facts not represented by the package, configuration
    /// or captured imports, including targets captured by the native factory.
    /// Returning Some attests that these facts fully identify this native
    /// implementation's execution semantics across equivalent activations.
    /// None keeps its bindings specific to the current activation.
    fn execution_basis(&self) -> Option<Value> {
        None
    }
    /// Fence independent producers only when all accepted background work has
    /// settled. Must not block. The returned guard prevents new background
    /// admissions until commit; dropping it resumes ordinary admission.
    /// None conservatively reports busy, including unsupported native owners.
    fn prepare_retirement(&self) -> Option<Box<dyn NativeRetirement>> {
        None
    }
    fn close(&self) -> BoxFuture<'static, Result<()>>;
    /// Optional event-driven confirmation after a failed close whose only
    /// remaining work is asynchronously settling retained scopes. Returning
    /// Ok(()) attests that all physical cleanup for this activation has now
    /// settled; cancellation never substitutes for confirmation.
    fn cleanup_recovery(&self) -> Option<BoxFuture<'static, Result<()>>> {
        None
    }
}
/// An actual native admission fence. Commit permanently stops its producers;
/// physical cleanup still belongs to NativeOwner::close.
pub trait NativeRetirement: Send {
    fn commit(self: Box<Self>);
}
/// For native owners whose work is entirely owned by Application invocations.
impl NativeRetirement for () {
    fn commit(self: Box<Self>) {}
}
impl NativeOwner for () {
    fn prepare_retirement(&self) -> Option<Box<dyn NativeRetirement>> {
        Some(Box::new(()))
    }
    fn close(&self) -> BoxFuture<'static, Result<()>> {
        Box::pin(async { Ok(()) })
    }
}
pub struct NativeActivation {
    pub exports: Result<BTreeMap<String, Published<Arc<dyn Handler>>>>,
    pub owner: Arc<dyn NativeOwner>,
}
type Factory =
    Arc<dyn Fn(NativeContext, Value) -> BoxFuture<'static, NativeActivation> + Send + Sync>;
#[derive(Clone, Default)]
pub struct NativeRegistry {
    factories: BTreeMap<String, Factory>,
    root_router: Option<Arc<dyn RootRouter>>,
    root_streams: Option<Arc<RootStreamRegistry>>,
    builtin_server: host::remote_access::BuiltinServerReader,
    host_management: host::remote_access::HostManagementReader,
}
impl NativeRegistry {
    /// Installs an embedding-owned route to already authenticated Host peers.
    pub fn set_root_router(&mut self, router: Arc<dyn RootRouter>) {
        self.root_router = Some(router);
    }

    pub fn insert(&mut self, name: String, factory: Factory) -> Result<()> {
        if self.factories.contains_key(&name) {
            return Err("duplicate native implementation".into());
        }
        self.factories.insert(name, factory);
        Ok(())
    }
}

pub(super) struct Method {
    operation: Option<maka_event_log::applications::operations::OperationTemplate>,
    input: Arc<jsonschema::Validator>,
    output: Arc<jsonschema::Validator>,
    progress: Option<Arc<jsonschema::Validator>>,
}
pub(super) struct Service {
    registration_basis: OnceLock<Arc<str>>,
    contract: Arc<Contract>,
    methods: BTreeMap<String, Method>,
    implementation: Arc<dyn Handler>,
}
impl Service {
    fn new(contract: Contract, implementation: Arc<dyn Handler>) -> Result<Self> {
        // Operation templates check the same schemas that the live methods retain.
        maka_plugin_core::with_validation_cache(|| Self::compile(contract, implementation))
    }

    fn compile(contract: Contract, implementation: Arc<dyn Handler>) -> Result<Self> {
        let Interface::Service { methods } = &contract.interface else {
            return Err("Host export must declare a service".into());
        };
        let mut operations =
            maka_event_log::applications::operations::OperationTemplate::for_contract(&contract)
                .map_err(|e| e.to_string())?;
        let compiled = methods
            .iter()
            .map(|(name, method)| {
                Ok((
                    name.clone(),
                    Method {
                        operation: operations.remove(name),
                        progress: method
                            .progress
                            .as_ref()
                            .map(|schema| {
                                maka_plugin_core::validator(schema).map_err(|e| e.to_string())
                            })
                            .transpose()?,
                        input: maka_plugin_core::validator(&method.input)
                            .map_err(|e| e.to_string())?,
                        output: maka_plugin_core::validator(&method.output)
                            .map_err(|e| e.to_string())?,
                    },
                ))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            registration_basis: OnceLock::new(),
            contract: Arc::new(contract),
            methods: compiled,
            implementation,
        })
    }
}

/// An exact consumer/provider registration, never a JSON or name-based grant.
pub struct Binding(
    Capability<Service>,
    Arc<Contract>,
    Arc<str>,
    Arc<maka_plugin_core::package::PackageRef>,
    Arc<AtomicBool>,
    Option<Arc<BTreeSet<String>>>,
);
impl Clone for Binding {
    fn clone(&self) -> Self {
        Self(
            self.0.clone(),
            self.1.clone(),
            self.2.clone(),
            self.3.clone(),
            self.4.clone(),
            self.5.clone(),
        )
    }
}
impl Binding {
    /// Methods authorized by the consumer's declared import contract.
    /// `None` applies only to own exports or non-service bindings.
    pub fn allows_method(&self, method: &str) -> bool {
        self.5
            .as_deref()
            .is_none_or(|allowed| allowed.contains(method))
    }
    pub(super) fn allowed_methods(&self) -> Option<&BTreeSet<String>> {
        self.5.as_deref()
    }
    /// Read-only facts from the exact captured registration, never a grant.
    pub fn consumer(&self) -> &Activation {
        self.0.consumer()
    }
    pub fn export(&self) -> &str {
        self.0.export()
    }
    pub fn contract(&self) -> &Contract {
        &self.1
    }
    pub fn provider(&self) -> &Activation {
        self.0.provider()
    }
    /// Immutable package of the captured registration, not the desired provider.
    pub fn package(&self) -> &maka_plugin_core::package::PackageRef {
        &self.3
    }
    /// Comparable execution facts of this exact provider and captured imports.
    /// Opaque native providers make this digest activation-specific. Equality
    /// is not authorization or a handle for restoring a registration.
    pub fn execution_basis(&self) -> &str {
        &self.2
    }
    pub fn registration_epoch(&self) -> Uuid {
        self.0.registration_epoch()
    }
    // One-way evidence from actual admission; false never proves liveness.
    fn retired(&self) -> bool {
        self.4.load(Ordering::Relaxed)
    }
    fn mark_retired(&self) {
        self.4.store(true, Ordering::Relaxed);
    }
    fn observe_lifetime(&self, error: &maka_plugin_core::Error) {
        if matches!(error, maka_plugin_core::Error::Retired) {
            self.mark_retired();
        }
    }
}

pub struct Accepted {
    pub id: Uuid,
    result: oneshot::Receiver<QueryCompletion>,
}

/// One current declared import. Missing registrations carry no call authority.
pub enum CapturedImport {
    Ready(Binding),
    Unavailable {
        provider: InstanceId,
        export: String,
        contract: Contract,
        allowed_methods: Option<Arc<BTreeSet<String>>>,
    },
}
/// Independent business and executor-cleanup observations from the original Host owner.
pub struct QueryCompletion {
    pub result: Result<Value>,
    pub cleanup: Result<()>,
}
impl Accepted {
    /// Observe business only. This does not acknowledge executor cleanup.
    pub async fn result(self) -> Result<Value> {
        self.completion().await.result
    }
    /// Dropping this observer never cancels execution or acknowledges cleanup.
    pub async fn completion(self) -> QueryCompletion {
        self.result.await.unwrap_or_else(|_| QueryCompletion {
            result: Err("Host executor owner disappeared".into()),
            cleanup: Err("Host executor cleanup unconfirmed: owner disappeared".into()),
        })
    }
}

/// Checked original invocation data, not accepted work or effect authority.
/// Holds original input/resource capacity and a Scope ticket until dispatch/drop;
/// the binding does not own its service value.
pub struct PreparedMutation {
    reference: RecoveryRef,
    invocation: Option<PreparedInvocation>,
}
struct PreparedInvocation {
    internal_caller: bool,
    binding: Binding,
    method: String,
    input: Value,
    scope: Scope,
    attachments: Attachments,
    capture: Option<Uuid>,
    admitted: resource_ingress::AttachmentSize,
    bytes: OwnedSemaphorePermit,
    resources: OwnedSemaphorePermit,
    // Last: inert drop releases physical custody before acknowledging its Scope.
    parent: Option<Ticket>,
}
impl PreparedMutation {
    pub fn reference(&self) -> &RecoveryRef {
        &self.reference
    }
    pub fn consumer(&self) -> &Activation {
        self.invocation
            .as_ref()
            .expect("original invocation")
            .binding
            .consumer()
    }
}
impl Drop for PreparedMutation {
    fn drop(&mut self) {
        if let Some(mut invocation) = self.invocation.take() {
            let parent = invocation.parent.take();
            drop(invocation);
            if let Some(ticket) = parent {
                ticket.complete(Ok(()));
            }
        }
    }
}

/// An accepted mutation always retains its original reference, even when its
/// result observer loses the owner. Only a recorded receipt confirms journal facts.
pub struct Mutation {
    pub id: Uuid,
    pub reference: RecoveryRef,
    result: oneshot::Receiver<OperationReply>,
    completion: oneshot::Receiver<MutationCompletion>,
    progress: Option<subscriptions::Items>,
}
/// Receipt knowledge and this request's actual executor cleanup are independent.
/// A historical receipt describes the original operation, not a new lookup's cleanup.
pub struct MutationCompletion {
    pub reply: OperationReply,
    pub cleanup: Result<()>,
}
impl Mutation {
    /// Ordered transient progress, never an operation receipt or cleanup proof.
    /// Historical replay produces no new items. Dropping this reader closes
    /// demand without cancelling the original mutation Scope.
    pub async fn recv(&mut self) -> Option<Value> {
        match &mut self.progress {
            Some(progress) => progress.recv().await,
            None => None,
        }
    }
    /// Observe original receipt knowledge only; this does not acknowledge cleanup.
    pub async fn result(mut self) -> OperationReply {
        let result = tokio::select! {
            result = &mut self.result => result,
            () = Self::drain_progress(&mut self.progress) => self.result.await,
        };
        result.unwrap_or_else(|_| OperationReply {
            reference: self.reference,
            receipt: Receipt::Unavailable {
                diagnostic: "Host executor owner disappeared; read original receipt".into(),
            },
        })
    }
    /// Original owner reports actual cleanup independently of receipt persistence.
    /// Losing this observer neither cancels execution nor acknowledges cleanup.
    pub async fn completion(mut self) -> MutationCompletion {
        let completion = tokio::select! {
            completion = &mut self.completion => completion,
            () = Self::drain_progress(&mut self.progress) => self.completion.await,
        };
        match completion {
            Ok(completion) => completion,
            Err(_) => MutationCompletion {
                // Losing cleanup evidence cannot erase an already published receipt.
                reply: self.result.await.unwrap_or_else(|_| OperationReply {
                    reference: self.reference,
                    receipt: Receipt::Unavailable {
                        diagnostic: "Host executor owner disappeared; read original receipt".into(),
                    },
                }),
                cleanup: Err("Host executor cleanup unconfirmed: owner disappeared".into()),
            },
        }
    }
    async fn drain_progress(progress: &mut Option<subscriptions::Items>) {
        // Drain while the handler can still be backpressured; stop waiting if
        // its independent result/cleanup channel closes even with a retained Context.
        if let Some(items) = progress {
            while items.recv().await.is_some() {}
        }
        drop(progress.take());
    }
}

#[derive(Clone, Default)]
pub struct Snapshot {
    /// Exact source currently being read/preflighted; not an adopted input or grant.
    pub loading: Option<DeploymentRef>,
    /// Latest validated committed source adopted by this owner.
    pub desired: Option<DeploymentRef>,
    /// Last source whose complete plan actually converged.
    pub effective: Option<DeploymentRef>,
    pub starting: bool,
    pub startup_error: Option<String>,
    pub(crate) startup_error_revision: Option<u64>,
    /// Failed initializers and their dependent instances in the desired source.
    /// Cleanup may still be pending; only a new source permits another attempt.
    pub initialization_failures: BTreeSet<InstanceId>,
    pub closing: bool,
    pub closed: bool,
    /// All shutdown attempts completed; cleanup_error may still retain failed custody.
    pub shutdown_complete: bool,
    pub cleanup_error: Option<String>,
    pub instances: Vec<Status>,
    pub slowest_init: Option<(String, std::time::Duration)>,
}

/// The deployment root owns its stop signal. Ordinary clients cannot keep that
/// root alive; root Drop requests retirement, never acknowledges cleanup.
pub struct Application {
    client: Client,
    adoptions: mpsc::Sender<Adoption>,
    stop: CancellationToken,
    retiring: CancellationToken,
    source: Option<DeploymentRef>,
}
impl Drop for Application {
    fn drop(&mut self) {
        self.retiring.cancel();
        self.stop.cancel();
    }
}
#[derive(Clone)]
pub struct Client {
    dispatch: Arc<Dispatch>,
    control: mpsc::Sender<Retirement>,
    updates: watch::Receiver<Snapshot>,
}

struct Dispatch {
    commands: mpsc::UnboundedSender<Command>,
    bytes: Arc<Semaphore>,
    resources: Arc<Semaphore>,
}

pub(super) enum Command {
    IsIdle {
        allow_observations: bool,
        reply: oneshot::Sender<Result<bool>>,
    },
    ShutdownIdle {
        allow_observations: bool,
        reply: oneshot::Sender<Result<bool>>,
    },
    CaptureImport {
        consumer: InstanceId,
        import: String,
        reply: oneshot::Sender<Result<CapturedImport>>,
    },
    CaptureUi {
        source: DeploymentRef,
        consumer: InstanceId,
        reply: oneshot::Sender<Result<BTreeMap<String, Vec<Binding>>>>,
    },
    Bind {
        consumer: Activation,
        import: String,
        reply: oneshot::Sender<Result<Vec<Binding>>>,
    },
    Call(Box<Call>),
    LookupIntent {
        internal_caller: bool,
        consumer: Activation,
        operation: Uuid,
        scope: Scope,
        parent: Ticket,
        reply: oneshot::Sender<Result<Option<CallerIntent>>>,
        _bytes: OwnedSemaphorePermit,
    },
    Recover {
        internal_caller: bool,
        consumer: Activation,
        reference: Box<RecoveryRef>,
        scope: Scope,
        parent: Option<Ticket>,
        reply: oneshot::Sender<Result<Option<OperationObservation>>>,
        _bytes: OwnedSemaphorePermit,
    },
}
pub(super) struct Call {
    internal_caller: bool,
    kind: CallKind,
    binding: Binding,
    method: String,
    input: Value,
    scope: Scope,
    attachments: Attachments,
    capture: Option<Uuid>,
    admitted: resource_ingress::AttachmentSize,
    bytes: OwnedSemaphorePermit,
    resources: OwnedSemaphorePermit,
    parent: Option<Ticket>,
}
type LocalInput = Box<dyn std::any::Any + Send + Sync>;

pub(super) enum CallKind {
    PrepareMutation {
        operation: Uuid,
        reply: oneshot::Sender<Result<PreparedMutation>>,
    },
    Query(oneshot::Sender<Result<Accepted>>),
    Subscription {
        reply: oneshot::Sender<Result<Subscription>>,
    },
    PendingMutation {
        operation: Uuid,
        recovery: Value,
        local_input: Option<LocalInput>,
        reply: oneshot::Sender<Result<Mutation>>,
    },
    Mutation {
        operation: Uuid,
        confirmation: Option<Confirmation>,
        local_input: Option<LocalInput>,
        reply: oneshot::Sender<Result<Mutation>>,
    },
}
// Only the local variant holds a caller Root lease. Peer observations must pass
// the final confirmation policy; the actual token stays in the caller process.
pub(super) enum Confirmation {
    Recorded(Box<RecordedIntent>),
    Peer(Box<CallerConfirmation>),
}
enum MutationAdmission {
    Owned { recovery: Value },
    Confirmed(Confirmation),
}
impl Confirmation {
    fn reference(&self) -> &RecoveryRef {
        match self {
            Self::Recorded(recorded) => &recorded.intent().reference,
            Self::Peer(intent) => &intent.reference,
        }
    }
}
impl CallKind {
    fn recovery(&self) -> Option<&Value> {
        match self {
            Self::PendingMutation { recovery, .. } => Some(recovery),
            Self::Mutation {
                confirmation: Some(Confirmation::Recorded(recorded)),
                ..
            } => Some(&recorded.intent().recovery),
            _ => None,
        }
    }
    fn input_size(&self, input: &Value) -> Result<usize> {
        let input = maka_plugin_core::json::value_size(input, usize::MAX)?;
        let recovery = self
            .recovery()
            .map(maka_event_log::applications::intents::validate_recovery)
            .transpose()
            .map_err(|error| error.to_string())?
            .unwrap_or(0);
        input
            .checked_add(recovery)
            .ok_or_else(|| "Host mutation input length overflow".into())
    }
    fn operation(&self) -> Option<Uuid> {
        match self {
            Self::Query(_) | Self::Subscription { .. } => None,
            Self::Mutation { operation, .. }
            | Self::PrepareMutation { operation, .. }
            | Self::PendingMutation { operation, .. } => Some(*operation),
        }
    }
    fn closed(&self) -> bool {
        match self {
            Self::Query(reply) => reply.is_closed(),
            Self::Subscription { reply, .. } => reply.is_closed(),
            Self::Mutation { reply, .. } | Self::PendingMutation { reply, .. } => reply.is_closed(),
            Self::PrepareMutation { reply, .. } => reply.is_closed(),
        }
    }
    fn reject(self, error: String) {
        match self {
            Self::Query(reply) => {
                let _ = reply.send(Err(error));
            }
            Self::Subscription { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::Mutation { reply, .. } | Self::PendingMutation { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::PrepareMutation { reply, .. } => {
                let _ = reply.send(Err(error));
            }
        }
    }
    fn take_confirmation(&mut self) -> Option<Confirmation> {
        match self {
            Self::Mutation { confirmation, .. } => confirmation.take(),
            _ => None,
        }
    }
    fn peer_intent(&self) -> Option<&CallerConfirmation> {
        match self {
            Self::Mutation {
                confirmation: Some(Confirmation::Peer(intent)),
                ..
            } => Some(intent),
            _ => None,
        }
    }
    fn expected(&self) -> Option<&RecoveryRef> {
        match self {
            Self::Mutation {
                confirmation: Some(confirmation),
                ..
            } => Some(confirmation.reference()),
            _ => None,
        }
    }
    fn accept(
        self,
        id: Uuid,
        reference: Option<RecoveryRef>,
        validator: Arc<jsonschema::Validator>,
        progress: Option<Arc<jsonschema::Validator>>,
        stop: CancellationToken,
    ) -> (Reply, Option<subscriptions::Emitter>) {
        match self {
            Self::PrepareMutation { .. } | Self::PendingMutation { .. } => {
                unreachable!("uncommitted mutation cannot accept execution")
            }
            Self::Query(reply) => {
                let (output, result) = oneshot::channel();
                let _ = reply.send(Ok(Accepted { id, result }));
                (Reply::Query(output), None)
            }
            Self::Subscription { reply } => {
                let (output, result) = oneshot::channel();
                let (subscriber, emitter) =
                    subscriptions::channel(Accepted { id, result }, validator, stop);
                let _ = reply.send(Ok(subscriber));
                (Reply::Query(output), Some(emitter))
            }
            Self::Mutation { reply, .. } => {
                let reference = reference.expect("admitted mutation reference");
                let (output, completion) = oneshot::channel();
                let (outcome, result) = oneshot::channel();
                let (progress, emitter) = match progress {
                    Some(validator) => {
                        let (items, emitter) = subscriptions::items(validator, stop.child_token());
                        (Some(items), Some(emitter))
                    }
                    None => (None, None),
                };
                let _ = reply.send(Ok(Mutation {
                    id,
                    reference: reference.clone(),
                    result,
                    completion,
                    progress,
                }));
                (
                    Reply::Mutation {
                        reference: Box::new(reference),
                        result: Some(outcome),
                        reply: output,
                    },
                    emitter,
                )
            }
        }
    }
}
pub(super) enum Reply {
    Query(oneshot::Sender<QueryCompletion>),
    Mutation {
        reference: Box<RecoveryRef>,
        result: Option<oneshot::Sender<OperationReply>>,
        reply: oneshot::Sender<MutationCompletion>,
    },
}
impl Reply {
    fn operation_reply(
        reference: RecoveryRef,
        receipt: Result<OperationObservation>,
    ) -> OperationReply {
        let receipt = match receipt {
            Ok(observation) => {
                assert_eq!(reference, observation.reference);
                Receipt::Recorded {
                    outcome: observation.outcome,
                    cleanup: observation.cleanup,
                }
            }
            Err(error) => Receipt::Unavailable {
                diagnostic: owner::diagnostic(&error),
            },
        };
        OperationReply { reference, receipt }
    }
    // Publishing knowledge does not move any executor or caller custody.
    fn publish_receipt(&mut self, receipt: &Result<OperationObservation>) {
        if let Self::Mutation {
            reference, result, ..
        } = self
            && let Some(result) = result.take()
        {
            let _ = result.send(Self::operation_reply(
                (**reference).clone(),
                receipt.clone(),
            ));
        }
    }
    fn send(
        mut self,
        result: Result<Value>,
        cleanup: Result<()>,
        receipt: Option<Result<OperationObservation>>,
    ) {
        if let Some(receipt) = &receipt {
            self.publish_receipt(receipt);
        }
        match self {
            Self::Query(reply) => {
                let _ = reply.send(QueryCompletion { result, cleanup });
            }
            Self::Mutation {
                reference, reply, ..
            } => {
                let receipt = receipt.expect("mutation completion carries receipt knowledge");
                let _ = reply.send(MutationCompletion {
                    reply: Self::operation_reply(*reference, receipt),
                    cleanup,
                });
            }
        }
    }
}
pub(super) struct Adoption {
    source: DeploymentRef,
    reply: oneshot::Sender<Result<()>>,
}
pub(super) struct Retirement {
    activation: Activation,
    reply: oneshot::Sender<Result<()>>,
}

impl Application {
    pub fn start(
        input: Input,
        packages: Vec<Package>,
        native: NativeRegistry,
        issuer: Issuer,
        policy: Arc<dyn Policy>,
        scripts: Option<Arc<dyn backend::Factory>>,
    ) -> Result<Self> {
        Self::start_owned(
            input,
            packages,
            native,
            issuer,
            policy,
            scripts,
            None,
            None,
            owner::DEFAULT_SHUTDOWN_RECOVERY_GRACE,
            BTreeSet::new(),
        )
    }

    /// Loads the original source and exact bytes in one storage snapshot.
    /// The execution owner retains the storage lease through actual cleanup.
    pub async fn start_from_store(
        store: Arc<maka_event_log::root_store::RootStore>,
        deployment: Uuid,
        native: NativeRegistry,
        issuer: Issuer,
        policy: Arc<dyn Policy>,
        scripts: Option<Arc<dyn backend::Factory>>,
    ) -> Result<Self> {
        let loaded = store
            .load_application(deployment)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("deployment not found")?;
        Self::start_loaded(store, loaded, native, issuer, policy, scripts)
    }

    /// Start a committed snapshot belonging to the same live original Root.
    pub fn start_loaded(
        store: Arc<maka_event_log::root_store::RootStore>,
        loaded: maka_event_log::applications::LoadedDeployment,
        native: NativeRegistry,
        issuer: Issuer,
        policy: Arc<dyn Policy>,
        scripts: Option<Arc<dyn backend::Factory>>,
    ) -> Result<Self> {
        Self::start_loaded_with_grace(
            store,
            loaded,
            native,
            issuer,
            policy,
            scripts,
            owner::DEFAULT_SHUTDOWN_RECOVERY_GRACE,
        )
    }

    pub(crate) fn start_loaded_with_grace(
        store: Arc<maka_event_log::root_store::RootStore>,
        loaded: maka_event_log::applications::LoadedDeployment,
        native: NativeRegistry,
        issuer: Issuer,
        policy: Arc<dyn Policy>,
        scripts: Option<Arc<dyn backend::Factory>>,
        shutdown_recovery_grace: std::time::Duration,
    ) -> Result<Self> {
        Self::start_loaded_with_options(
            store,
            loaded,
            native,
            issuer,
            policy,
            scripts,
            shutdown_recovery_grace,
            BTreeSet::new(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_loaded_with_options(
        store: Arc<maka_event_log::root_store::RootStore>,
        loaded: maka_event_log::applications::LoadedDeployment,
        mut native: NativeRegistry,
        issuer: Issuer,
        policy: Arc<dyn Policy>,
        scripts: Option<Arc<dyn backend::Factory>>,
        shutdown_recovery_grace: std::time::Duration,
        priority_consumers: BTreeSet<InstanceId>,
    ) -> Result<Self> {
        store
            .check_application(&loaded)
            .map_err(|error| error.to_string())?;
        // Persisted remote declarations are compatibility observations. This
        // executor has no trusted remote transport and cannot turn them into grants.
        if !loaded.source().remote_exports.is_empty() {
            return Err("remote Host executor is unavailable".into());
        }
        operations::provide(&mut native)?;
        management::provide(&mut native)?;
        logs::provide(&mut native)?;
        let (source, packages, plan, snapshot) = loaded.into_parts();
        Self::start_owned(
            source.input,
            packages,
            native,
            issuer,
            policy,
            scripts,
            Some((snapshot, store)),
            Some(plan),
            shutdown_recovery_grace,
            priority_consumers,
        )
    }

    /// Adopt exact committed bytes without granting plugin code a management capability.
    /// Success acknowledges desired input, not activation or cleanup completion.
    pub async fn adopt_committed(&self, source: DeploymentRef) -> Result<()> {
        let (reply, result) = oneshot::channel();
        self.adoptions
            .try_send(Adoption { source, reply })
            .map_err(|e| e.to_string())?;
        result
            .await
            .map_err(|_| "Host owner disappeared during adoption".to_string())?
    }

    /// The source this root originally started from; live progress is in Snapshot.
    pub fn source(&self) -> Option<&DeploymentRef> {
        self.source.as_ref()
    }

    #[allow(clippy::too_many_arguments)]
    fn start_owned(
        input: Input,
        packages: Vec<Package>,
        native: NativeRegistry,
        issuer: Issuer,
        policy: Arc<dyn Policy>,
        scripts: Option<Arc<dyn backend::Factory>>,
        persisted: Option<(
            maka_event_log::applications::SourceSnapshot,
            Arc<maka_event_log::root_store::RootStore>,
        )>,
        plan: Option<Plan>,
        shutdown_recovery_grace: std::time::Duration,
        priority_consumers: BTreeSet<InstanceId>,
    ) -> Result<Self> {
        let (plan, sources) = match plan {
            Some(plan) => prepare_plan(packages, &native, persisted.is_some(), plan)?,
            None => prepare(&input, packages, &native, persisted.is_some())?,
        };
        let scheduler = tokio::runtime::Handle::try_current().map_err(|e| e.to_string())?;
        let (commands, receiver) = mpsc::unbounded_channel();
        let (control, controls) = mpsc::channel(16);
        let (adoptions, adoption_requests) = mpsc::channel(16);
        let (updates, observations) = watch::channel(Snapshot {
            starting: true,
            ..Default::default()
        });
        let stop = CancellationToken::new();
        let retiring = CancellationToken::new();
        let preparation_resources =
            maka_capabilities::model_preparation::ModelPreparationResources::new(
                maka_capabilities::model_preparation::PreparationPolicy::default(),
            )
            .map_err(|error| error.to_string())?;
        let dispatch = Arc::new(Dispatch {
            commands,
            bytes: Arc::new(Semaphore::new(resource_ingress::INPUT_WINDOW)),
            resources: Arc::new(Semaphore::new(resource_ingress::RESOURCE_WINDOW)),
        });
        let client = Client {
            dispatch: dispatch.clone(),
            control,
            updates: observations,
        };
        let source = persisted
            .as_ref()
            .map(|(source, _)| source.reference().clone());
        scheduler.spawn(
            owner::Owner::new(
                plan,
                input,
                sources,
                native,
                issuer,
                preparation_resources,
                policy,
                scripts,
                updates,
                Arc::downgrade(&dispatch),
                persisted,
                shutdown_recovery_grace,
                priority_consumers,
            )
            .run(
                receiver,
                controls,
                adoption_requests,
                stop.clone(),
                retiring.clone(),
            ),
        );
        Ok(Self {
            client,
            adoptions,
            stop,
            retiring,
            source,
        })
    }
    pub fn client(&self) -> Client {
        self.client.clone()
    }
    pub async fn ready(&self) -> Result<()> {
        self.client.ready().await
    }
    /// Signal native owners that Host retirement has begun before transport drain
    /// completes, without advancing plugin close ahead of physical transport cleanup.
    pub fn notify_retiring(&self) {
        self.retiring.cancel();
    }
    pub async fn shutdown(&self) -> Result<()> {
        self.retiring.cancel();
        self.stop.cancel();
        self.wait_closed().await
    }
    /// Read-only check for whether invocations and native background work are
    /// currently idle without committing retirement or interrupting execution.
    /// When `allow_observations` is true, passive read-only subscriptions (such
    /// as open idle desktop UI watches) do not count as busy work.
    pub async fn is_idle(&self, allow_observations: bool) -> Result<bool> {
        if self.client.snapshot().closing {
            return Ok(false);
        }
        let (reply, receive) = oneshot::channel();
        self.client
            .dispatch
            .commands
            .send(Command::IsIdle {
                allow_observations,
                reply,
            })
            .map_err(|_| "Host owner disappeared before idle check".to_string())?;
        receive
            .await
            .map_err(|_| "Host owner disappeared before idle check".to_string())?
    }
    /// Atomically retire only if invocations and native background work are
    /// idle. A busy result preserves admission. Success awaits real cleanup;
    /// dropping this observer never cancels an already committed retirement.
    pub async fn shutdown_if_idle(&self) -> Result<bool> {
        self.shutdown_if_idle_with_options(false).await
    }
    /// Like [`Self::shutdown_if_idle`], optionally allowing passive read-only
    /// observation subscriptions to be cancelled once all active work and
    /// native background producers are verified idle.
    pub async fn shutdown_if_idle_with_options(&self, allow_observations: bool) -> Result<bool> {
        if self.client.snapshot().closing {
            self.wait_closed().await?;
            return Ok(true);
        }
        let (reply, receive) = oneshot::channel();
        self.client
            .dispatch
            .commands
            .send(Command::ShutdownIdle {
                allow_observations,
                reply,
            })
            .map_err(|_| "Host owner disappeared before idle retirement".to_string())?;
        if !receive
            .await
            .map_err(|_| "Host owner disappeared before idle retirement".to_string())??
        {
            return Ok(false);
        }
        self.wait_closed().await?;
        Ok(true)
    }
    async fn wait_closed(&self) -> Result<()> {
        let mut updates = self.client.updates.clone();
        loop {
            let snapshot = updates.borrow().clone();
            if snapshot.shutdown_complete {
                return snapshot.cleanup_error.map_or(Ok(()), Err);
            }
            updates
                .changed()
                .await
                .map_err(|_| "Host owner disappeared before cleanup".to_string())?;
        }
    }
}
impl Client {
    pub fn snapshot(&self) -> Snapshot {
        self.updates.borrow().clone()
    }
    pub async fn ready(&self) -> Result<()> {
        let mut updates = self.updates.clone();
        loop {
            let snapshot = updates.borrow().clone();
            if let Some(error) = snapshot.startup_error {
                return Err(error);
            }
            if let Some(error) = snapshot.cleanup_error {
                return Err(error);
            }
            if snapshot.closing {
                return Err("Host deployment is closing".into());
            }
            if !snapshot.starting {
                return Ok(());
            }
            updates
                .changed()
                .await
                .map_err(|_| "Host owner disappeared during startup".to_string())?;
        }
    }
    /// Observe one current instance without requiring unrelated startup work to
    /// succeed. The returned activation still needs exact binding and admission.
    pub async fn ready_instance(&self, id: &InstanceId) -> Result<Activation> {
        let mut updates = self.updates.clone();
        loop {
            let snapshot = updates.borrow().clone();
            if snapshot.closing {
                return Err("Host deployment is closing".into());
            }
            if snapshot.initialization_failures.contains(id) {
                if let Some(error) = snapshot
                    .instances
                    .iter()
                    .find(|s| s.activation.instance() == id && s.phase == Phase::Retiring)
                    .and_then(|s| s.failures.first().cloned())
                {
                    return Err(error);
                }
                return Err("Host instance failed to initialize".into());
            }
            if let Some(status) = snapshot
                .instances
                .iter()
                .find(|s| s.activation.instance() == id && s.phase == Phase::Active)
            {
                return Ok(status.activation.clone());
            }
            if !snapshot.starting {
                return Err(snapshot
                    .cleanup_error
                    .unwrap_or_else(|| "Host instance is unavailable".into()));
            }
            updates
                .changed()
                .await
                .map_err(|_| "Host owner disappeared during instance startup".to_string())?;
        }
    }
    /// Capture all imports from one enabled UI consumer in its exact adopted source.
    /// Source adoption and dependency initialization use the owner's notifications.
    pub async fn capture_ui(
        &self,
        source: DeploymentRef,
        consumer: InstanceId,
    ) -> Result<BTreeMap<String, Vec<Binding>>> {
        let mut updates = self.updates.clone();
        loop {
            let snapshot = updates.borrow().clone();
            if snapshot.closing {
                return Err("Host deployment is closing".into());
            }
            if let Some(desired) = &snapshot.desired {
                if desired.state_domain != source.state_domain
                    || desired.deployment != source.deployment
                {
                    return Err("foreign UI deployment source".into());
                }
                if desired.revision > source.revision {
                    return Err("UI deployment source was superseded".into());
                }
                if desired == &source {
                    if snapshot.initialization_failures.contains(&consumer) {
                        return Err("UI service dependency failed to initialize".into());
                    }
                    if snapshot.instances.iter().any(|status| {
                        status.activation.instance() == &consumer && status.phase == Phase::Active
                    }) {
                        break;
                    }
                    if !snapshot.starting {
                        return Err(snapshot
                            .cleanup_error
                            .unwrap_or_else(|| "UI consumer is unavailable".into()));
                    }
                    updates.changed().await.map_err(|_| {
                        "Host owner disappeared during UI binding capture".to_string()
                    })?;
                    continue;
                }
            }
            if snapshot.loading.is_none()
                && snapshot
                    .startup_error_revision
                    .is_none_or(|revision| revision >= source.revision)
                && let Some(error) = snapshot.startup_error
            {
                return Err(error);
            }
            updates
                .changed()
                .await
                .map_err(|_| "Host owner disappeared during UI binding capture".to_string())?;
        }
        let (reply, result) = oneshot::channel();
        self.dispatch
            .commands
            .send(Command::CaptureUi {
                source,
                consumer,
                reply,
            })
            .map_err(|error| error.to_string())?;
        result
            .await
            .map_err(|_| "Host deployment is closed".to_string())?
    }
    pub async fn bind(&self, consumer: Activation, import: String) -> Result<Vec<Binding>> {
        let (reply, result) = oneshot::channel();
        self.dispatch
            .commands
            .send(Command::Bind {
                consumer,
                import,
                reply,
            })
            .map_err(|e| e.to_string())?;
        result
            .await
            .map_err(|_| "Host deployment is closed".to_string())?
    }
    /// Capture one declared provider from the current checked plan and its
    /// actual registration in the same owner turn. This never waits or activates.
    pub async fn capture_import(
        &self,
        consumer: InstanceId,
        import: String,
    ) -> Result<CapturedImport> {
        let (reply, result) = oneshot::channel();
        self.dispatch
            .commands
            .send(Command::CaptureImport {
                consumer,
                import,
                reply,
            })
            .map_err(|e| e.to_string())?;
        result
            .await
            .map_err(|_| "Host deployment is closed".to_string())?
    }
    pub async fn start(
        &self,
        binding: Binding,
        method: String,
        input: Value,
        scope: Scope,
        attachments: CallResources,
    ) -> Result<Accepted> {
        attachments.check_scope(&scope)?;
        let (reply, result) = oneshot::channel();
        self.dispatch.enqueue(
            false,
            binding,
            method,
            input,
            scope,
            attachments,
            None,
            CallKind::Query(reply),
        )?;
        result
            .await
            .map_err(|_| "Host deployment is closed".to_string())?
    }
    /// Starts an independently cancellable stream. Dropping the subscriber (or
    /// this admission future) requests cancellation, never confirms cleanup.
    pub async fn subscribe(
        &self,
        binding: Binding,
        method: String,
        input: Value,
        scope: Scope,
        attachments: CallResources,
    ) -> Result<Subscription> {
        attachments.check_scope(&scope)?;
        let scope = scope.child().map_err(|e| e.to_string())?;
        let guard = scope.cancellation.clone().drop_guard();
        let (reply, result) = oneshot::channel();
        self.dispatch.enqueue(
            false,
            binding,
            method,
            input,
            scope,
            attachments,
            None,
            CallKind::Subscription { reply },
        )?;
        let subscriber = result
            .await
            .map_err(|_| "Host deployment is closed".to_string())??;
        guard.disarm();
        Ok(subscriber)
    }
    /// Checks and captures the original invocation without dispatching an effect.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_mutation(
        &self,
        binding: Binding,
        method: String,
        input: Value,
        scope: Scope,
        operation: Uuid,
        attachments: CallResources,
    ) -> BoxFuture<'static, Result<PreparedMutation>> {
        // Queue and reserve original custody synchronously. A concurrent close
        // cannot acknowledge this request between publication and first poll.
        let queued = (|| {
            attachments.check_scope(&scope)?;
            let ticket = if attachments.captured() {
                None
            } else {
                Some(scope.resources.reserve().map_err(|e| e.to_string())?)
            };
            let (reply, result) = oneshot::channel();
            self.dispatch.enqueue(
                false,
                binding,
                method,
                input,
                scope,
                attachments,
                ticket,
                CallKind::PrepareMutation { operation, reply },
            )?;
            Ok::<_, String>(result)
        })();
        Box::pin(async move {
            queued?
                .await
                .map_err(|_| "Host deployment is closed".to_string())?
        })
    }
    /// Requires caller persistence, then rechecks the original invocation at dispatch.
    pub async fn mutate(
        &self,
        prepared: PreparedMutation,
        recorded: RecordedIntent,
    ) -> Result<Mutation> {
        self.dispatch_mutation(
            prepared,
            MutationAdmission::Confirmed(Confirmation::Recorded(Box::new(recorded))),
        )
        .await
    }
    /// Dispatches an authenticated peer adapter's caller-commit attestation.
    /// JSON observations do not prove commit or authorize execution: the Host's
    /// final `Policy::confirm_peer_mutation` must check the original private
    /// Scope evidence and exact caller source/consumer/request, in addition to
    /// `Policy::admit`. It defaults to refusal. No Host caller intent is written.
    /// The caller adapter must retain its actual `RecordedIntent` until remote
    /// cleanup is confirmed; this observation cannot own the remote caller Root.
    pub async fn mutate_from_peer(
        &self,
        prepared: PreparedMutation,
        intent: CallerConfirmation,
    ) -> Result<Mutation> {
        intent.validate().map_err(|e| e.to_string())?;
        self.dispatch_mutation(
            prepared,
            MutationAdmission::Confirmed(Confirmation::Peer(Box::new(intent))),
        )
        .await
    }
    /// The trusted Host gateway is the caller: persist its original intent in
    /// this Application's Root before final admission and execution. Ordinary
    /// peer transports must use their caller's recorded confirmation instead.
    pub async fn mutate_owned(
        &self,
        prepared: PreparedMutation,
        recovery: Value,
    ) -> Result<Mutation> {
        self.dispatch_mutation(prepared, MutationAdmission::Owned { recovery })
            .await
    }
    async fn dispatch_mutation(
        &self,
        mut prepared: PreparedMutation,
        admission: MutationAdmission,
    ) -> Result<Mutation> {
        if matches!(&admission, MutationAdmission::Confirmed(value) if &prepared.reference != value.reference())
        {
            return Err("caller intent disagrees with original preparation".into());
        }
        let reference = prepared.reference.clone();
        let PreparedInvocation {
            internal_caller,
            binding,
            method,
            input,
            scope,
            attachments,
            capture,
            admitted,
            mut bytes,
            resources,
            parent,
        } = prepared.invocation.take().expect("original invocation");
        let (reply, result) = oneshot::channel();
        let kind = match admission {
            MutationAdmission::Owned { recovery } => CallKind::PendingMutation {
                local_input: None,
                operation: reference.operation,
                recovery,
                reply,
            },
            MutationAdmission::Confirmed(confirmation) => CallKind::Mutation {
                local_input: None,
                operation: reference.operation,
                confirmation: Some(confirmation),
                reply,
            },
        };
        let required =
            resource_ingress::input_charge(kind.input_size(&input)?, admitted.descriptors)?;
        let held = u32::try_from(bytes.num_permits()).map_err(|_| "invalid input reservation")?;
        let additional = required
            .checked_sub(held)
            .ok_or("invalid mutation input reservation")?;
        bytes.merge(
            self.dispatch
                .bytes
                .clone()
                .try_acquire_many_owned(additional)
                .map_err(|_| "Host mutation recovery budget exhausted")?,
        );
        self.dispatch
            .commands
            .send(Command::Call(Box::new(Call {
                internal_caller,
                parent,
                kind,
                binding,
                method,
                input,
                scope,
                attachments,
                capture,
                admitted,
                bytes,
                resources,
            })))
            .map_err(|e| e.to_string())?;
        result
            .await
            .map_err(|_| "Host deployment is closed".to_string())?
    }
    /// A fixed-root observation; no current provider is resolved or invoked.
    pub async fn recover(
        &self,
        consumer: Activation,
        reference: RecoveryRef,
        scope: Scope,
    ) -> Result<Option<OperationObservation>> {
        self.dispatch
            .recover(false, consumer, reference, scope, None)?
            .await
            .map_err(|_| "Host deployment is closed".to_string())?
    }
    pub async fn retire(&self, activation: Activation) -> Result<()> {
        let (reply, result) = oneshot::channel();
        self.control
            .try_send(Retirement { activation, reply })
            .map_err(|e| e.to_string())?;
        result
            .await
            .map_err(|_| "Host deployment is closed".to_string())?
    }
    pub fn activation(&self, id: &InstanceId) -> Result<Activation> {
        self.updates
            .borrow()
            .instances
            .iter()
            .find(|s| s.activation.instance() == id)
            .map(|s| s.activation.clone())
            .ok_or_else(|| "activation unavailable".into())
    }
}

fn check_reference(reference: &RecoveryRef) -> Result<usize> {
    maka_plugin_core::json::check_delivery(
        &serde_json::to_value(reference).map_err(|e| e.to_string())?,
        usize::MAX,
    )
    .map_err(|e| e.to_string())
}

fn json_size<T: serde::Serialize + ?Sized>(value: &T) -> Result<usize> {
    struct Count(usize);
    impl Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_add(bytes.len())
                .ok_or_else(|| std::io::Error::other("service JSON length overflow"))?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, value).map_err(|e| e.to_string())?;
    Ok(count.0)
}

impl Dispatch {
    // Transfer each actual work owner explicitly; none is encoded as a grant.
    #[allow(clippy::too_many_arguments)]
    fn enqueue(
        &self,
        internal_caller: bool,
        binding: Binding,
        method: String,
        input: Value,
        scope: Scope,
        attachments: CallResources,
        parent: Option<Ticket>,
        kind: CallKind,
    ) -> Result<()> {
        // Early validation also drops physical input before its inert ticket.
        let custody = (attachments, parent);
        let size = kind.input_size(&input)?;
        if method.is_empty() {
            return Err("invalid service method".into());
        }
        let resource_ingress::Reserved {
            attachments,
            bytes,
            resources,
            admitted,
            parent,
            ..
        } = self.resources(custody.0, &scope, size, custody.1)?;
        let capture = (kind.operation().is_some() && !attachments.is_empty()).then(Uuid::new_v4);
        self.commands
            .send(Command::Call(Box::new(Call {
                internal_caller,
                parent,
                kind,
                binding,
                method,
                input,
                scope,
                attachments,
                capture,
                admitted,
                bytes,
                resources,
            })))
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    fn lookup_intent(
        &self,
        internal_caller: bool,
        consumer: Activation,
        operation: Uuid,
        scope: Scope,
        parent: Ticket,
    ) -> Result<oneshot::Receiver<Result<Option<CallerIntent>>>> {
        if operation.is_nil() {
            return Err("invalid caller intent operation identity".into());
        }
        let bytes = self
            .bytes
            .clone()
            .try_acquire_many_owned(resource_ingress::charge(
                json_size(&operation)?,
                resource_ingress::INPUT_WINDOW,
            ))
            .map_err(|_| "Host caller intent lookup budget exhausted")?;
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::LookupIntent {
                internal_caller,
                consumer,
                operation,
                scope,
                parent,
                reply,
                _bytes: bytes,
            })
            .map_err(|e| e.to_string())?;
        Ok(result)
    }
    fn recover(
        &self,
        internal_caller: bool,
        consumer: Activation,
        reference: RecoveryRef,
        scope: Scope,
        parent: Option<Ticket>,
    ) -> Result<oneshot::Receiver<Result<Option<OperationObservation>>>> {
        let size = check_reference(&reference)?;
        let bytes = self
            .bytes
            .clone()
            .try_acquire_many_owned(resource_ingress::charge(
                size.max(1),
                resource_ingress::INPUT_WINDOW,
            ))
            .map_err(|_| "Host recovery budget exhausted")?;
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::Recover {
                internal_caller,
                consumer,
                reference: Box::new(reference),
                scope,
                parent,
                reply,
                _bytes: bytes,
            })
            .map_err(|e| e.to_string())?;
        Ok(result)
    }
}

/// Validate an entire candidate before changing any live activation.
fn prepare(
    input: &Input,
    packages: Vec<Package>,
    native: &NativeRegistry,
    durable: bool,
) -> Result<(Plan, BTreeMap<PackageRef, Arc<Package>>)> {
    let mut declarations = Packages::default();
    for package in &packages {
        declarations
            .insert_checked(
                package.application_ref(),
                package
                    .manifest()
                    .application
                    .as_ref()
                    .ok_or("application package declaration required")?
                    .clone(),
            )
            .map_err(|e| e.to_string())?;
    }
    let plan =
        Plan::prepare(input, &declarations, &RemoteExports::new()).map_err(|e| e.to_string())?;
    prepare_plan(packages, native, durable, plan)
}

fn has_js_host_entry(package: &Package) -> bool {
    package
        .manifest()
        .application
        .as_ref()
        .is_some_and(|declaration| {
            declaration
                .all_host_entries()
                .any(|(_, host)| matches!(host.implementation, Implementation::JavaScript { .. }))
        })
}

fn prepare_plan(
    packages: Vec<Package>,
    native: &NativeRegistry,
    durable: bool,
    plan: Plan,
) -> Result<(Plan, BTreeMap<PackageRef, Arc<Package>>)> {
    // Retain only packages whose runtime bytes are needed in-process (JS Host modules
    // or declared plugin skills); large UI-only bundles stay out of Owner.sources.
    let sources = packages
        .into_iter()
        .filter(|p| has_js_host_entry(p) || !p.manifest().skills.is_empty())
        .map(|p| (p.application_ref(), Arc::new(p)))
        .collect();
    for instance in plan.instances().values().filter(|i| !i.disabled) {
        if let Some(entry) = instance.host_entry() {
            for export in entry.exports.values() {
                let Interface::Service { methods } = &export.contract.interface else {
                    return Err("Host service executor requires service exports".into());
                };
                if methods
                    .values()
                    .any(|m| m.mode == MethodMode::Mutation && !durable)
                {
                    return Err("durable mutation requires a State Root".into());
                }
            }
            if let Implementation::Native { implementation } = &entry.implementation
                && !native.factories.contains_key(implementation)
            {
                return Err(format!(
                    "native implementation unavailable: {implementation}"
                ));
            }
        }
    }
    Ok((plan, sources))
}
