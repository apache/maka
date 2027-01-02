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

use super::http::HttpAdapter;
use futures_util::future::BoxFuture;
use maka_agent_facts::model::merge_provider_options;
use maka_agent_ports::model::{self, Context, Error, Lifetime, ProviderAdapter, Request, Session};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

pub(super) struct Adapter(pub(super) Arc<HttpAdapter>);

impl ProviderAdapter for Adapter {
    fn recovery_contract(
        &self,
        kind: &model::ProviderKind,
        tools: &[Arc<maka_agent_facts::tools::ToolDefinition>],
    ) -> Option<model::RecoveryContract> {
        self.0.recovery_contract(kind, tools)
    }
    fn continuation_cursor(
        &self,
        contract: &model::RecoveryContract,
        part: &maka_agent_facts::model::ModelPart,
    ) -> Option<Value> {
        self.0.continuation_cursor(contract, part)
    }
    fn supports_item_acceptance(&self) -> bool {
        self.0.supports_item_acceptance()
    }
    fn enforces_idle_timeout(&self) -> bool {
        self.0.enforces_idle_timeout()
    }

    fn open(
        &self,
        lifetime: Lifetime,
        cancellation: CancellationToken,
    ) -> BoxFuture<'_, Result<Arc<dyn Session>, Error>> {
        Box::pin(async move {
            let http = self.0.open(lifetime, cancellation).await?;
            Ok(Arc::new(MessagesSession {
                http,
                drops_mismatched_thinking: Arc::default(),
            }) as Arc<dyn Session>)
        })
    }
}

#[derive(Clone)]
struct MessagesSession {
    http: Arc<dyn Session>,
    drops_mismatched_thinking: Arc<OnceCell<AtomicBool>>,
}

impl Session for MessagesSession {
    fn stream(&self, request: Request, context: Context) -> BoxFuture<'static, Result<(), Error>> {
        let session = self.clone();
        Box::pin(async move { session.send(request, context).await })
    }
}

impl MessagesSession {
    async fn send(&self, request: Request, context: Context) -> Result<(), Error> {
        let Some(dropping) = with_drop_block(&request) else {
            return self.http.stream(request, context).await;
        };
        let drops_mismatched_thinking = self
            .drops_mismatched_thinking
            .get_or_try_init(async || {
                last_response_dropped_thinking(&context)
                    .await
                    .map(AtomicBool::new)
            })
            .await?;
        if drops_mismatched_thinking.load(Ordering::Relaxed) {
            return self.http.stream(dropping, context).await;
        }
        match self.http.stream(request, context.clone()).await {
            Err(error) if is_thinking_mismatch(&error) => {
                tracing::warn!(%error, "resending without the mismatched thinking");
                drops_mismatched_thinking.store(true, Ordering::Relaxed);
                self.resend(dropping, context).await
            }
            result => result,
        }
    }

    async fn resend(&self, mut request: Request, mut context: Context) -> Result<(), Error> {
        let Some(source) = &mut context.source else {
            return self.http.stream(request, context).await;
        };
        let reopened = source.frozen.open(context.cancellation.clone()).await?;
        request.prompt = reopened.prompt;
        source.cleanup = reopened.cleanup.clone();
        let result = self.http.stream(request, context).await;
        if !result.as_ref().is_err_and(Error::cleanup_unconfirmed) {
            reopened.cleanup.close().await.map_err(|error| {
                tracing::error!(stage = "anthropic_resend_source_close", %error, "cleanup unconfirmed");
                Error::CleanupUnconfirmed
            })?;
        }
        result
    }
}

async fn last_response_dropped_thinking(context: &Context) -> Result<bool, Error> {
    let options = match &context.source {
        Some(source) => source.frozen.last_response_options().await?,
        None => None,
    };
    let transformations = options
        .as_ref()
        .and_then(|options| options["anthropic"]["inputTransformations"].as_array());
    Ok(transformations.into_iter().flatten().any(|entry| {
        entry["type"] == "thinking_dropped" && entry["reason"] == "prefix_binding_mismatch"
    }))
}

// Anthropic sends no error code for this and only keeps this sentence stable.
fn is_thinking_mismatch(error: &Error) -> bool {
    matches!(error, Error::Http { status: 400, message: Some(message) }
        if message.contains("The block is bound to a different conversation"))
}

fn with_drop_block(request: &Request) -> Option<Request> {
    let kind = &request.provider_options["anthropic"]["thinking"]["type"];
    if !kind.is_null() && kind != "adaptive" {
        return None;
    }
    let drop_block = json!({"anthropic": {"thinking": {
        "type": "adaptive",
        "blockBinding": {"prefixMismatchBehavior": "drop_block"},
    }}});
    let mut dropping = request.clone();
    let mut options = Some(dropping.provider_options.take());
    merge_provider_options(&mut options, Some(drop_block));
    dropping.provider_options = options.unwrap_or_default();
    Some(dropping)
}
