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
use maka_computer_use::{
    AuthorizationFuture, BrowserEffectScope, BrowserHostEffects, BrowserLeaseChildRequest,
    BrowserPreparationBinding, CheckedSettlementFuture, HostEffectFactory, HostEffectFuture,
    HostUncertaintyFuture, OperationSettlement, SettlementFuture,
};
use std::sync::Weak;
use tokio_util::task::TaskTracker;

pub(super) struct Pending(pub TaskTracker);
impl OperationSettlement for Pending {
    fn retain(&self, f: SettlementFuture) -> Result<(), (ToolError, SettlementFuture)> {
        self.0.spawn(f);
        Ok(())
    }
    fn retain_checked(
        &self,
        f: CheckedSettlementFuture,
    ) -> Result<(), (ToolError, CheckedSettlementFuture)> {
        self.0.spawn(async move {
            if let Err(error) = f.await {
                tracing::error!(%error,"Browser operation failed to settle")
            }
        });
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct Effects {
    pub owner: Weak<Computer>,
    pub native: Weak<tokio::sync::Mutex<maka_computer_use::Session>>,
    pub attachment: Arc<browser_access::Attachment>,
}
impl BrowserEffectScope for Effects {
    fn check_session_preparation(
        &self,
        binding: BrowserPreparationBinding,
        cancel: CancellationToken,
    ) -> AuthorizationFuture {
        let attachment = self.attachment.clone();
        Box::pin(async move {
            attachment
                .effect_preparation_current(&binding, &cancel)
                .await
        })
    }
}
impl Effects {
    fn start(
        &self,
        mut work: HostEffectFuture,
        uncertainty: Option<HostUncertaintyFuture>,
    ) -> Result<(), ToolError> {
        let owner = self
            .owner
            .upgrade()
            .ok_or_else(|| failed("Computer closed"))?;
        let mut ticket = owner.resources.reserve().map_err(failed)?;
        ticket.start();
        owner.tasks.spawn(async move {
            let result = match uncertainty {
                Some(signal) => tokio::select! {
                    result=&mut work=>result,
                    error=signal=>{
                        tracing::warn!(%error,"Browser effect awaiting settlement");
                        work.await
                    }
                },
                None => work.await,
            };
            if let Err(error) = &result {
                tracing::warn!(%error,"Browser service effect failed")
            }
            ticket.complete(match result {
                Err(
                    e @ (ToolError::CleanupUnconfirmed(_)
                    | ToolError::Persistence(_)
                    | ToolError::OperationCleanupUnconfirmed { .. }),
                ) => Err(message(e)),
                _ => Ok(()),
            });
        });
        Ok(())
    }
}
impl BrowserHostEffects for Effects {
    fn spawn(&self, work: HostEffectFuture) -> Result<(), ToolError> {
        self.start(work, None)
    }
    fn spawn_scoped_guarded(
        &self,
        f: HostEffectFactory,
        _: Box<dyn FnOnce(ToolError) + Send>,
    ) -> Result<(), ToolError> {
        self.start(f(Arc::new(self.clone())), None)
    }
    fn spawn_scoped_custodied(
        &self,
        f: HostEffectFactory,
        u: HostUncertaintyFuture,
        _: Box<dyn FnOnce(ToolError) + Send>,
    ) -> Result<(), ToolError> {
        self.start(f(Arc::new(self.clone())), Some(u))
    }
    fn spawn_custodied(
        &self,
        f: HostEffectFuture,
        u: HostUncertaintyFuture,
        _: Box<dyn FnOnce(ToolError) + Send>,
    ) -> Result<(), ToolError> {
        self.start(f, Some(u))
    }
    fn supports_lease_children(&self) -> bool {
        self.owner.upgrade().is_some_and(|owner| {
            owner.configuration.browser_preparation.popup
                || !owner
                    .configuration
                    .browser_preparation
                    .request_headers
                    .is_empty()
        })
    }
    fn adopt_lease_child(&self, request: BrowserLeaseChildRequest) -> HostEffectFuture {
        let effects = self.clone();
        Box::pin(async move {
            let owner = effects
                .owner
                .upgrade()
                .ok_or_else(|| failed("Computer closed"))?;
            let native = effects
                .native
                .upgrade()
                .ok_or_else(|| failed("Browser run ended"))?;
            let work = browser_popup::run(
                owner.clone(),
                native,
                effects.attachment.clone(),
                request,
                Arc::new(effects),
            );
            owner
                .tasks
                .spawn(work)
                .await
                .map_err(|e| ToolError::OutcomeUnknown(message(e)))?
        })
    }
}
