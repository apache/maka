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
use crate::storage::{StateChange, Storage};
use maka_plugin_core::storage::{Mutation as StateMutation, Page, Record, Scan, Store};

/// Actual request capabilities shared by native and JavaScript services.
/// Imports and own exports are captured from the consumer activation, never
/// resolved by a guest-supplied global name. Calls preserve the original private Scope evidence.
pub struct Context {
    pub(super) stream: Option<subscriptions::Emitter>,
    pub(super) caller: Option<Caller>,
    pub(super) native_context: Option<Arc<dyn std::any::Any + Send + Sync>>,
    pub(super) local_input: Option<LocalInput>,
    pub(super) scope: Scope,
    pub(super) consumer: Activation,
    pub(super) requester: Activation,
    pub(super) operation: Option<RecoveryRef>,
    pub(super) operation_scope:
        Option<maka_event_log::applications::operations::OperationDispatchScope>,
    pub(super) state: Result<Storage>,
    pub(super) attachments: Attachments,
    pub(super) imports: Arc<BTreeMap<String, Vec<Binding>>>,
    pub(super) exports: Arc<BTreeMap<String, Binding>>,
    pub(super) dispatch: Weak<Dispatch>,
}
impl Context {
    /// Actual calling activation, captured by dispatch. Resource services may
    /// bind handles to this identity; possession of it does not grant access.
    pub fn requester(&self) -> &Activation {
        &self.requester
    }
    /// Original policy-authenticated caller, if the embedding supplies one.
    /// Equality is only an additional resource-ownership check, never a grant.
    pub fn caller(&self) -> Option<&Caller> {
        self.caller.as_ref()
    }
    /// Publish bounded, schema-checked subscription or mutation progress. Backpressure waits
    /// for the reader; producer completion or cancellation rejects further emits.
    pub fn emit(&self, value: Value) -> BoxFuture<'static, Result<()>> {
        match &self.stream {
            Some(stream) => stream.emit(value),
            None => Box::pin(async { Err("request does not declare a progress stream".into()) }),
        }
    }
    pub fn operation(&self) -> Option<&RecoveryRef> {
        self.operation.as_ref()
    }
    /// Proof of the actual original Host dispatch, never reconstructed from a receipt.
    pub fn operation_scope(
        &self,
    ) -> Option<&maka_event_log::applications::operations::OperationDispatchScope> {
        self.operation_scope.as_ref()
    }
    pub fn work_custody(&self) -> Option<&Arc<dyn maka_plugin_core::work::WorkCustody>> {
        self.scope.work_custody()
    }
    /// Read the original local native caller's typed in-process context.
    /// Method authorization and the domain capability's live checks still apply.
    pub fn native_context<T: std::any::Any + Send + Sync>(&self) -> Option<Arc<T>> {
        if self.scope.cancellation.is_cancelled() {
            return None;
        }
        self.native_context.as_ref()?.clone().downcast::<T>().ok()
    }

    /// Input supplied by this mutation's immediate local caller. Child calls never inherit it.
    pub fn local_input<T: std::any::Any + Send + Sync>(&self) -> Option<&T> {
        self.local_input.as_ref()?.downcast_ref()
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }
    pub fn attachments(&self) -> &Attachments {
        &self.attachments
    }
    /// Read this provider's captured package and instance data, including tombstones.
    pub fn state_read(&self, key: String) -> Result<BoxFuture<'static, Result<Option<Record>>>> {
        self.state_query(move |store| {
            Box::pin(async move { store.read(key).await.map_err(|error| error.to_string()) })
        })
    }
    pub fn state_scan(&self, query: Scan) -> Result<BoxFuture<'static, Result<Page>>> {
        self.state_query(move |store| {
            Box::pin(async move { store.scan(query).await.map_err(|error| error.to_string()) })
        })
    }
    pub fn state_write(
        &self,
        mutations: Vec<StateMutation>,
    ) -> Result<BoxFuture<'static, Result<Vec<Record>>>> {
        self.state_query(move |store| {
            Box::pin(async move {
                use maka_plugin_core::storage::Store as _;
                store
                    .batch(mutations)
                    .await
                    .map_err(|error| error.to_string())
            })
        })
    }
    /// Pure preparation only. The original durable dispatch owns final validation
    /// and the atomic data/receipt commit after the handler actually returns.
    pub fn prepare_state(&self, mutations: Vec<StateMutation>) -> Result<StateChange> {
        if self.scope.cancellation.is_cancelled() {
            return Err("Host request was revoked".into());
        }
        if self.operation_scope.is_none() {
            return Err("pure state completion requires a durable mutation".into());
        }
        self.state
            .as_ref()
            .map_err(Clone::clone)?
            .prepare(mutations)
            .map_err(|error| error.to_string())
    }
    fn state_query<T: Send + 'static>(
        &self,
        query: impl FnOnce(Storage) -> BoxFuture<'static, Result<T>> + Send + 'static,
    ) -> Result<BoxFuture<'static, Result<T>>> {
        if self.scope.cancellation.is_cancelled() {
            return Err("Host request was revoked".into());
        }
        let store = self.state.clone()?;
        let mut ticket = self
            .scope
            .resources
            .reserve()
            .map_err(|error| error.to_string())?;
        let worker = tokio::spawn(async move {
            ticket.start();
            let result = query(store).await;
            ticket.complete(Ok(()));
            result
        });
        Ok(Box::pin(async move {
            worker
                .await
                .map_err(|error| format!("state query worker disappeared: {error}"))?
        }))
    }
    /// Enqueues work before returning its observer. Dropping that observer cannot
    /// acknowledge cleanup or cancel an accepted child. The parent waits for the
    /// actual executor's cleanup, independently of its business result.
    pub fn call(
        &self,
        import: &str,
        provider: usize,
        method: String,
        input: Value,
        attachments: Attachments,
    ) -> Result<BoxFuture<'static, Result<Value>>> {
        self.call_binding(
            self.import_binding(import, provider)?,
            method,
            input,
            attachments,
        )
    }
    /// Invoke a captured imported service or this owner's export.
    pub fn call_target(
        &self,
        target: &ServiceTarget,
        method: String,
        input: Value,
        attachments: Attachments,
    ) -> Result<BoxFuture<'static, Result<Value>>> {
        self.call_binding(
            select_service(&self.imports, &self.exports, target)?.clone(),
            method,
            input,
            attachments,
        )
    }
    pub fn call_binding(
        &self,
        binding: Binding,
        method: String,
        input: Value,
        attachments: Attachments,
    ) -> Result<BoxFuture<'static, Result<Value>>> {
        let (reply, result) = oneshot::channel();
        self.enqueue_binding(
            binding,
            method,
            input,
            attachments.into(),
            self.scope.clone(),
            CallKind::Query(reply),
        )?;
        Ok(Box::pin(async move {
            result
                .await
                .map_err(|_| "Host deployment is closed".to_string())??
                .result()
                .await
        }))
    }
    /// Captures and enqueues a child subscription before returning its observer.
    /// Closing demand cancels only this child; the parent Ticket waits for the
    /// actual executor's cleanup, including when the observer is dropped.
    pub fn subscribe(
        &self,
        import: &str,
        provider: usize,
        method: String,
        input: Value,
        attachments: Attachments,
    ) -> Result<BoxFuture<'static, Result<Subscription>>> {
        self.subscribe_binding(
            self.import_binding(import, provider)?,
            method,
            input,
            attachments,
        )
    }
    /// Subscribe to a captured imported service or this owner's export.
    pub fn subscribe_target(
        &self,
        target: &ServiceTarget,
        method: String,
        input: Value,
        attachments: Attachments,
    ) -> Result<BoxFuture<'static, Result<Subscription>>> {
        self.subscribe_binding(
            select_service(&self.imports, &self.exports, target)?.clone(),
            method,
            input,
            attachments,
        )
    }
    fn subscribe_binding(
        &self,
        binding: Binding,
        method: String,
        input: Value,
        attachments: Attachments,
    ) -> Result<BoxFuture<'static, Result<Subscription>>> {
        let scope = self
            .scope
            .with_child_cancellation()
            .map_err(|error| error.to_string())?;
        let guard = scope.cancellation.clone().drop_guard();
        let (reply, result) = oneshot::channel();
        self.enqueue_binding(
            binding,
            method,
            input,
            attachments.into(),
            scope,
            CallKind::Subscription { reply },
        )?;
        Ok(Box::pin(async move {
            let subscription = result
                .await
                .map_err(|_| "Host deployment is closed".to_string())??;
            guard.disarm();
            Ok(subscription)
        }))
    }
    /// The observer's outer Err is admission failure. Once accepted, business
    /// uncertainty is always an OperationReply with its original RecoveryRef.
    /// A clean refusal additionally requires this request Scope's real finish.
    /// The caller supplies opaque recovery for its exact final request; the Host
    /// persists it before final admission but never interprets it as authority.
    #[allow(clippy::too_many_arguments)]
    pub fn mutate(
        &self,
        import: &str,
        provider: usize,
        method: String,
        input: Value,
        operation: Uuid,
        recovery: Value,
        attachments: impl Into<CallResources>,
    ) -> Result<BoxFuture<'static, Result<OperationReply>>> {
        let result = self.begin_mutation(
            import,
            provider,
            method,
            input,
            operation,
            recovery,
            attachments,
        )?;
        Ok(Box::pin(async move { Ok(result.await?.result().await) }))
    }
    /// Deliver a typed input to this one local dispatch under the current caller's grant.
    /// The input cannot be serialized or recreated by receipt recovery.
    #[allow(clippy::too_many_arguments)]
    pub async fn begin_local_mutation<T: std::any::Any + Send + Sync>(
        &self,
        import: &str,
        provider: usize,
        method: String,
        input: Value,
        operation: Uuid,
        recovery: Value,
        local_input: T,
    ) -> Result<Mutation> {
        let binding = self.import_binding(import, provider)?;
        if binding.provider().remote_target().is_some() {
            return Err("Local mutation input requires a local provider".into());
        }
        self.begin_mutation_binding(
            binding,
            method,
            input,
            operation,
            recovery,
            CallResources::default(),
            Some(Box::new(local_input)),
            self.scope.clone(),
        )?
        .await
    }

    /// Enqueues a durable mutation directly against one captured or dynamically
    /// rebound capability belonging to this consumer activation.
    #[allow(clippy::too_many_arguments)]
    pub fn begin_mutation_with_binding(
        &self,
        binding: Binding,
        method: String,
        input: Value,
        operation: Uuid,
        recovery: Value,
        attachments: impl Into<CallResources>,
    ) -> Result<BoxFuture<'static, Result<Mutation>>> {
        self.begin_mutation_binding(
            binding,
            method,
            input,
            operation,
            recovery,
            attachments.into(),
            None,
            self.scope.clone(),
        )
    }

    /// Enqueues the same durable mutation and exposes its original progress
    /// reader. Final receipt and physical cleanup remain independent; dropping
    /// this observer cannot release the accepted request's parent Ticket.
    #[allow(clippy::too_many_arguments)]
    pub fn begin_mutation(
        &self,
        import: &str,
        provider: usize,
        method: String,
        input: Value,
        operation: Uuid,
        recovery: Value,
        attachments: impl Into<CallResources>,
    ) -> Result<BoxFuture<'static, Result<Mutation>>> {
        self.begin_mutation_binding(
            self.import_binding(import, provider)?,
            method,
            input,
            operation,
            recovery,
            attachments.into(),
            None,
            self.scope.clone(),
        )
    }

    /// Like `begin_mutation`, with a child cancellation token so callers can cancel
    /// this mutation without cancelling the enclosing request Scope.
    #[allow(clippy::too_many_arguments)]
    pub fn begin_mutation_with_cancel(
        &self,
        import: &str,
        provider: usize,
        method: String,
        input: Value,
        operation: Uuid,
        recovery: Value,
        attachments: impl Into<CallResources>,
    ) -> Result<(
        tokio_util::sync::CancellationToken,
        BoxFuture<'static, Result<Mutation>>,
    )> {
        let scope = self
            .scope
            .with_child_cancellation()
            .map_err(|error| error.to_string())?;
        let cancel = scope.cancellation.clone();
        let future = self.begin_mutation_binding(
            self.import_binding(import, provider)?,
            method,
            input,
            operation,
            recovery,
            attachments.into(),
            None,
            scope,
        )?;
        Ok((cancel, future))
    }
    /// Mutate an imported service or own export with the original operation receipt.
    pub fn mutate_target(
        &self,
        target: &ServiceTarget,
        method: String,
        input: Value,
        operation: Uuid,
        recovery: Value,
        attachments: impl Into<CallResources>,
    ) -> Result<BoxFuture<'static, Result<OperationReply>>> {
        let result =
            self.begin_mutation_target(target, method, input, operation, recovery, attachments)?;
        Ok(Box::pin(async move { Ok(result.await?.result().await) }))
    }
    /// Observe progress and settlement of a selected service mutation.
    pub fn begin_mutation_target(
        &self,
        target: &ServiceTarget,
        method: String,
        input: Value,
        operation: Uuid,
        recovery: Value,
        attachments: impl Into<CallResources>,
    ) -> Result<BoxFuture<'static, Result<Mutation>>> {
        self.begin_mutation_binding(
            select_service(&self.imports, &self.exports, target)?.clone(),
            method,
            input,
            operation,
            recovery,
            attachments.into(),
            None,
            self.scope.clone(),
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn begin_mutation_binding(
        &self,
        binding: Binding,
        method: String,
        input: Value,
        operation: Uuid,
        recovery: Value,
        attachments: CallResources,
        local_input: Option<LocalInput>,
        scope: Scope,
    ) -> Result<BoxFuture<'static, Result<Mutation>>> {
        let (reply, result) = oneshot::channel();
        self.enqueue_binding(
            binding,
            method,
            input,
            attachments,
            scope,
            CallKind::PendingMutation {
                operation,
                recovery,
                local_input,
                reply,
            },
        )?;
        Ok(Box::pin(async move {
            result
                .await
                .map_err(|_| "Host deployment is closed".to_string())?
        }))
    }
    /// Observe this captured consumer's original caller intent across source revisions.
    /// A missing intent is meaningful only after the Host's independent lookup gate.
    /// The opaque recovery payload and reference never restore execution authority.
    pub fn lookup_intent(
        &self,
        operation: Uuid,
    ) -> Result<BoxFuture<'static, Result<Option<CallerIntent>>>> {
        if self.scope.cancellation.is_cancelled() {
            return Err("Host request was revoked".into());
        }
        let dispatch = self.dispatch.upgrade().ok_or("Host deployment is closed")?;
        let ticket = self.scope.resources.reserve().map_err(|e| e.to_string())?;
        let result = dispatch.lookup_intent(
            true,
            self.consumer.clone(),
            operation,
            self.scope.clone(),
            ticket,
        )?;
        Ok(Box::pin(async move {
            result
                .await
                .map_err(|_| "Host deployment is closed".to_string())?
        }))
    }
    /// Uses the original reference, never the current import/provider selection.
    pub fn recover(
        &self,
        reference: RecoveryRef,
    ) -> Result<BoxFuture<'static, Result<Option<OperationObservation>>>> {
        if self.scope.cancellation.is_cancelled() {
            return Err("Host request was revoked".into());
        }
        let dispatch = self.dispatch.upgrade().ok_or("Host deployment is closed")?;
        let ticket = self.scope.resources.reserve().map_err(|e| e.to_string())?;
        let result = dispatch.recover(
            true,
            self.consumer.clone(),
            reference,
            self.scope.clone(),
            Some(ticket),
        )?;
        Ok(Box::pin(async move {
            result
                .await
                .map_err(|_| "Host deployment is closed".to_string())?
        }))
    }
    fn import_binding(&self, import: &str, provider: usize) -> Result<Binding> {
        self.imports
            .get(import)
            .and_then(|providers| providers.get(provider))
            .cloned()
            .ok_or_else(|| "unknown request import provider".into())
    }
    fn enqueue_binding(
        &self,
        binding: Binding,
        method: String,
        input: Value,
        attachments: CallResources,
        scope: Scope,
        kind: CallKind,
    ) -> Result<()> {
        if self.scope.cancellation.is_cancelled() {
            return Err("Host request was revoked".into());
        }
        if binding.consumer() != &self.consumer {
            return Err("binding does not belong to this consumer activation".into());
        }
        let dispatch = self.dispatch.upgrade().ok_or("Host deployment is closed")?;
        attachments.check_scope(&scope)?;
        // A captured input already owns its original Ticket and reservations.
        // Local descriptors reserve before their first trait call as before.
        let ticket = if attachments.captured() {
            None
        } else {
            Some(self.scope.resources.reserve().map_err(|e| e.to_string())?)
        };
        dispatch.enqueue(
            true,
            binding,
            method,
            input,
            scope,
            attachments,
            ticket,
            kind,
        )?;
        Ok(())
    }
}

pub(super) fn select_service<'a>(
    imports: &'a BTreeMap<String, Vec<Binding>>,
    exports: &'a BTreeMap<String, Binding>,
    target: &ServiceTarget,
) -> Result<&'a Binding> {
    match target {
        ServiceTarget::Import { name } => match imports.get(name).map(Vec::as_slice) {
            Some([binding]) => Ok(binding),
            Some(_) => Err(format!("service import must select one provider: {name}")),
            None => Err(format!("unknown service import: {name}")),
        },
        ServiceTarget::Export { name } => exports
            .get(name)
            .ok_or_else(|| format!("unknown own service export: {name}")),
    }
}
