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

use super::{anthropic, anthropic_documents, body, error, events, request};

use crate::{ModelError, ProviderFailureReason};
use maka_agent_facts::model::{ModelUsage, budget};
use maka_agent_ports::model::{Context, Emission, Lifetime, ProviderAdapter, Request, Session};
use maka_capabilities::http;
use maka_provider_protocol::{
    anthropic as protocol_anthropic, chat_completions as chat, output::Event,
};
use std::{
    collections::{HashSet, VecDeque},
    sync::{Arc, Mutex},
};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

// Backpressure for queued output, not a maximum response/event size. An atomic
// event larger than this window owns the entire window until consumed; ordinary
// deltas share it by bytes. Active streams retain no artificial admission lease.
const OUTPUT_WINDOW: u32 = 32 * 1024 * 1024;
const RESPONSE_LIMIT: usize = 8 * 1024 * 1024;
const WITHOUT_USAGE_CAPACITY: usize = 1024;

#[derive(Default)]
struct BoundedRouteSet {
    entries: HashSet<(u64, String)>,
    order: VecDeque<(u64, String)>,
}

impl BoundedRouteSet {
    fn contains(&self, route: &(u64, String)) -> bool {
        self.entries.contains(route)
    }

    fn insert(&mut self, route: (u64, String)) {
        if self.entries.contains(&route) {
            return;
        }
        if self.entries.len() >= WITHOUT_USAGE_CAPACITY
            && let Some(oldest) = self.order.pop_front()
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(route.clone());
        self.order.push_back(route);
    }
}

struct Shared {
    output: Arc<Semaphore>,
    without_usage: Mutex<BoundedRouteSet>,
}
impl Default for Shared {
    fn default() -> Self {
        Self {
            output: Arc::new(Semaphore::new(OUTPUT_WINDOW as usize)),
            without_usage: Mutex::default(),
        }
    }
}
#[derive(Default)]
pub(super) struct HttpAdapter(Arc<Shared>);
impl ProviderAdapter for HttpAdapter {
    fn recovery_contract(
        &self,
        kind: &maka_agent_ports::model::ProviderKind,
        tools: &[Arc<maka_agent_facts::tools::ToolDefinition>],
    ) -> Option<maka_agent_ports::model::RecoveryContract> {
        use maka_agent_ports::model::ProviderKind;
        if tools.iter().any(|tool| tool.provider.is_some()) {
            return None;
        }
        let protocol = match kind {
            ProviderKind::OpenaiChatCompletions | ProviderKind::OpenaiCompatible { .. } => {
                "maka.adapter.chat-completions.local-functions"
            }
            ProviderKind::Anthropic => "maka.adapter.anthropic-messages.local-functions",
            _ => return None,
        };
        Some(maka_agent_ports::model::RecoveryContract {
            protocol: protocol.into(),
            version: 1,
        })
    }
    fn continuation_cursor(
        &self,
        contract: &maka_agent_ports::model::RecoveryContract,
        part: &maka_agent_facts::model::ModelPart,
    ) -> Option<serde_json::Value> {
        use maka_agent_facts::model::{ModelPart, TextKind};
        if contract.version != 1
            || !matches!(
                contract.protocol.as_str(),
                "maka.adapter.chat-completions.local-functions"
                    | "maka.adapter.anthropic-messages.local-functions"
            )
        {
            return None;
        }
        let options = match part {
            ModelPart::Text {
                text_kind,
                provider_options,
                ..
            } => {
                let options = provider_options
                    .as_deref()
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                if *text_kind == TextKind::Thinking
                    && contract.protocol == "maka.adapter.anthropic-messages.local-functions"
                    && !["signature", "redactedData"].iter().any(|key| {
                        options["anthropic"][key]
                            .as_str()
                            .is_some_and(|value| !value.is_empty())
                    })
                {
                    return None;
                }
                options
            }
            ModelPart::ToolCall { call } if !call.provider_executed => call
                .provider_options
                .clone()
                .unwrap_or(serde_json::Value::Null),
            ModelPart::Source { .. } => serde_json::Value::Null,
            _ => return None,
        };
        Some(serde_json::json!({"providerOptions": options}))
    }

    fn enforces_idle_timeout(&self) -> bool {
        true
    }
    fn open(
        &self,
        _: Lifetime,
        _: CancellationToken,
    ) -> futures_util::future::BoxFuture<'_, Result<Arc<dyn Session>, ModelError>> {
        let shared = self.0.clone();
        Box::pin(async move { Ok(Arc::new(HttpSession(shared)) as Arc<dyn Session>) })
    }
}
struct HttpSession(Arc<Shared>);
impl Session for HttpSession {
    fn stream(
        &self,
        request: Request,
        context: Context,
    ) -> futures_util::future::BoxFuture<'static, Result<(), ModelError>> {
        let shared = self.0.clone();
        Box::pin(async move { run(request, &context, shared).await })
    }
}
pub(super) enum Decoder {
    Anthropic {
        stream: Box<protocol_anthropic::stream::Stream>,
        documents: Option<anthropic_documents::Documents>,
    },
    Chat(Box<chat::Stream>),
}
impl Decoder {
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<Event>, ModelError> {
        let mut next_id = || uuid::Uuid::new_v4().to_string();
        match self {
            Self::Anthropic { stream, .. } => {
                stream.push(bytes, &mut next_id, |_| {}).map_err(failure)
            }
            Self::Chat(stream) => {
                let mut events = stream.push(bytes, &mut next_id).map_err(failure)?;
                if stream.terminal() {
                    events.extend(stream.finish(&mut next_id).map_err(failure)?);
                }
                Ok(events)
            }
        }
    }
    fn terminal_usage(&self, batch: &[Event]) -> Option<ModelUsage> {
        use maka_provider_protocol::output::Stop;

        // Chat emits its Finish at the end of the stream. A Messages batch can
        // contain several messages, of which the adapter consumes only the first.
        if matches!(self, Self::Chat(stream) if !stream.terminal()) {
            return None;
        }
        for event in batch {
            match event {
                Event::Error(_) => return None,
                Event::ProviderError { usage, .. } => {
                    return usage.as_deref().map(events::model_usage);
                }
                Event::Finish(finish) => {
                    if matches!(finish.reason, Stop::Interrupted | Stop::Error) {
                        return None;
                    }
                    let usage = finish.usage.as_ref()?;
                    let mut observed = events::model_usage(usage);
                    if matches!(finish.reason, Stop::ContentFilter | Stop::Other) {
                        return Some(observed);
                    }
                    // The completed generation also exposes protocol defaults.
                    // The independent observation retains only reported counters.
                    let raw = usage.raw.as_ref()?;
                    match self {
                        Self::Chat(_) => {
                            observed.output_tokens = raw["completion_tokens"].as_u64();
                            observed.reasoning_tokens =
                                raw["completion_tokens_details"]["reasoning_tokens"].as_u64();
                        }
                        Self::Anthropic { .. } => {
                            observed.input_tokens =
                                raw["input_tokens"].as_u64().and(observed.input_tokens);
                            observed.output_tokens =
                                raw["output_tokens"].as_u64().and(observed.output_tokens);
                            observed.cache_write_tokens =
                                raw["cache_creation_input_tokens"].as_u64();
                        }
                    }
                    return Some(observed);
                }
                _ => {}
            }
        }
        None
    }
    async fn resolve(
        &self,
        events: &mut [Event],
        cancellation: &CancellationToken,
    ) -> Result<(), ModelError> {
        if let Self::Anthropic {
            documents: Some(documents),
            ..
        } = self
        {
            documents.resolve(events, cancellation).await?;
        }
        Ok(())
    }
    fn finish(&mut self) -> Result<Vec<Event>, ModelError> {
        match self {
            Self::Anthropic { stream, .. } => Ok(stream.finish()),
            Self::Chat(stream) => stream
                .finish(&mut || uuid::Uuid::new_v4().to_string())
                .map_err(failure),
        }
    }
}
pub(super) fn failure(error: maka_provider_protocol::Error) -> ModelError {
    ModelError::Adapter(error.to_string())
}

#[derive(Clone)]
enum BodyEncoding {
    Chat(
        chat::request::PromptOptions,
        maka_agent_facts::language::Language,
    ),
    Anthropic(Arc<protocol_anthropic::prompt::streaming::Context>),
}
impl BodyEncoding {
    fn body(
        &self,
        fields: super::http_header::Header,
        prompt: crate::prompt::Prompt,
    ) -> Result<http::RequestBody, ModelError> {
        match self {
            Self::Chat(options, language) => {
                Ok(body::chat(fields, prompt, options.clone(), *language))
            }
            Self::Anthropic(metadata) => {
                let wire = prompt
                    .wire(crate::prompt::WireFormat::Anthropic)
                    .ok_or_else(|| {
                        ModelError::Adapter("reopened request lacks its Anthropic wire".into())
                    })?
                    .clone();
                anthropic::body(fields, wire, metadata.clone())
            }
        }
    }
}

async fn run(request: Request, context: &Context, shared: Arc<Shared>) -> Result<(), ModelError> {
    let mut response_body = None;
    let result = run_inner(request, context, shared, &mut response_body).await;
    if let Some(body) = response_body {
        body.cancel();
        body.close().await.map_err(body_error)?;
    }
    result
}
async fn run_inner(
    request: Request,
    context: &Context,
    shared: Arc<Shared>,
    response_body: &mut Option<Arc<dyn http::Body>>,
) -> Result<(), ModelError> {
    let quota_scope = error::QuotaScope::endpoint(&request.provider.base_url);
    let mut prepared = tokio::select! {
        biased;
        _ = context.cancellation.cancelled() => return Err(ModelError::Cancelled),
        result = request::prepare(request) => result?,
    };
    let route = (context.transport.identity(), prepared.url.clone());
    let remembered = prepared.compatible
        && shared
            .without_usage
            .lock()
            .expect("usage cache")
            .contains(&route);
    if remembered {
        prepared
            .body
            .as_object_mut()
            .expect("request object")
            .remove("stream_options");
    }
    let request::Prepared {
        url,
        headers,
        body,
        mut decoder,
        compatible,
        request_compression,
        mut anthropic_source,
        mut chat,
    } = prepared;
    let mut encoded_header = tokio::select! {
        biased;
        _ = context.cancellation.cancelled() => return Err(ModelError::Cancelled),
        header = super::http_header::Header::freeze(body) => header,
    };
    let mut events = events::Events::new();
    events.evidence.quota_scope = quota_scope;
    let mut retried = remembered;
    let encoding = if let Some((_, options, language)) = &chat {
        BodyEncoding::Chat(options.clone(), *language)
    } else {
        BodyEncoding::Anthropic(
            anthropic_source
                .as_ref()
                .expect("Anthropic encoding")
                .1
                .clone(),
        )
    };
    loop {
        let upload = if let Some(source) = &context.source {
            let (initial, cleanup) = if let Some((prompt, _, _)) = chat.take() {
                (
                    encoding.body(encoded_header.clone(), prompt)?,
                    source.cleanup.clone(),
                )
            } else if let Some((wire, metadata)) = anthropic_source.take() {
                (
                    anthropic::body(encoded_header.clone(), wire, metadata)?,
                    source.cleanup.clone(),
                )
            } else {
                let materialized = source.frozen.open(context.cancellation.clone()).await?;
                let body = encoding.body(encoded_header.clone(), materialized.prompt);
                match body {
                    Ok(body) => (body, materialized.cleanup),
                    Err(error) => {
                        materialized.cleanup.close().await.map_err(body_error)?;
                        return Err(error);
                    }
                }
            };
            let fields = encoded_header.clone();
            let frozen = source.frozen.clone();
            let encoding = encoding.clone();
            http::RequestBody::with_replay(initial.with_cleanup(cleanup), move |cancellation| {
                let fields = fields.clone();
                let frozen = frozen.clone();
                let encoding = encoding.clone();
                Box::pin(async move {
                    let materialized = frozen.open(cancellation).await.map_err(upload_error)?;
                    match encoding.body(fields, materialized.prompt) {
                        Ok(body) => Ok(body.with_cleanup(materialized.cleanup)),
                        Err(error) => {
                            materialized.cleanup.close().await?;
                            Err(upload_error(error))
                        }
                    }
                })
            })
        } else if let Some((prompt, options, language)) = &chat {
            let fields = encoded_header.clone();
            let prompt = prompt.clone();
            let options = options.clone();
            let language = *language;
            http::RequestBody::replayable(move || {
                body::chat(fields.clone(), prompt.clone(), options.clone(), language)
            })
        } else {
            let (wire, metadata) = anthropic_source.as_ref().expect("Anthropic encoding");
            let fields = encoded_header.clone();
            let wire = wire.clone();
            let metadata = metadata.clone();
            http::RequestBody::replayable(move || {
                anthropic::body(fields.clone(), wire.clone(), metadata.clone()).unwrap_or_else(
                    |error| {
                        http::RequestBody::stream(futures_util::stream::once(async move {
                            Err(upload_error(error))
                        }))
                    },
                )
            })
        };
        let response = dispatch(
            context,
            http::Request {
                method: maka_plugin_core::http::Method::Post,
                url: url.clone(),
                headers: headers.clone(),
                body: super::compress::encode_body(upload, request_compression),
            },
        )
        .await
        .map_err(|error| events.evidence.transport(error))?;
        *response_body = Some(response.body.clone());
        let body = BodyGuard(response.body);
        context.events.progress();
        let status = response.head.status;
        let sse = header(&response.head, "content-type").is_some_and(|mime| {
            mime.split(';')
                .next()
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("text/event-stream"))
        });
        let retry_after = super::retry::at(&response.head);
        events.evidence.retry_at_unix_ms = retry_after;
        if !(200..300).contains(&status) || !sse {
            let read = read_body(&body.0, context).await;
            let (mut bytes, truncated) = match read {
                Ok(result) => result,
                Err(error @ (ModelError::Cancelled | ModelError::CleanupUnconfirmed)) => {
                    return Err(error);
                }
                Err(_)
                    if request_compression == crate::RequestCompression::Zstd && status == 415 =>
                {
                    return Err(super::compress::unsupported_encoding_error(
                        request_compression,
                        status,
                        &[],
                    )
                    .expect("zstd 415 error"));
                }
                Err(error)
                    if !(200..300).contains(&status)
                        && (matches!(error, ModelError::TimedOut)
                            || matches!(&error, ModelError::Provider(failure)
                                if failure.reason() == ProviderFailureReason::Network)) =>
                {
                    return Err(events
                        .evidence
                        .provider(error::http_body_error(status, error), retry_after));
                }
                Err(error) => return Err(error),
            };
            if compatible && !retried && status == 400 && encoded_header.has_stream_options() {
                let text = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
                if text.contains("stream_options") || text.contains("include_usage") {
                    {
                        let mut cache = shared.without_usage.lock().expect("usage cache");
                        cache.insert(route.clone());
                    }
                    encoded_header = tokio::select! {
                        biased;
                        _ = context.cancellation.cancelled() => return Err(ModelError::Cancelled),
                        header = encoded_header.without_usage() => header,
                    };
                    retried = true;
                    body.0.close().await.map_err(body_error)?;
                    continue;
                }
            }
            if truncated {
                bytes.extend_from_slice(b" [response body truncated]");
            }
            if let Some(error) =
                super::compress::unsupported_encoding_error(request_compression, status, &bytes)
            {
                return Err(error);
            }
            return Err(events
                .evidence
                .provider(error::http_error(status, &bytes), retry_after));
        }
        // Request bytes have been dispatched. Retain only the decoder and
        // protocol metadata while receiving; output owns its actual queue budget.
        drop(encoded_header);
        drop(anthropic_source.take());
        drop(chat.take());
        loop {
            let chunk = tokio::time::timeout(context.idle_timeout, body.0.next())
                .await
                .map_err(|_| {
                    events.evidence.interrupted(
                        ProviderFailureReason::TimedOut,
                        ModelError::TimedOut.to_string(),
                    )
                })?
                .map_err(|error| match error {
                    http::Error::Denied => ModelError::Cancelled,
                    http::Error::CleanupUnconfirmed => ModelError::CleanupUnconfirmed,
                    http::Error::Failed(_) => events.evidence.interrupted(
                        ProviderFailureReason::Network,
                        "model HTTP transport interrupted",
                    ),
                    other => ModelError::Adapter(other.to_string()),
                })?;
            match chunk {
                Some(bytes) => {
                    context.events.progress();
                    // Bound the vector of decoded events even if an HTTP peer
                    // combines many records into one transport chunk.
                    for bytes in bytes.chunks(16 * 1024) {
                        let decoded = decoder.push(bytes)?;
                        emit(&decoder, decoded, &mut events, context, &shared).await?;
                        if events.finished {
                            body.0.close().await.map_err(body_error)?;
                            return Ok(());
                        }
                    }
                }
                None => {
                    let decoded = decoder.finish()?;
                    emit(&decoder, decoded, &mut events, context, &shared).await?;
                    return if events.finished {
                        Ok(())
                    } else {
                        Err(events.evidence.interrupted(
                            ProviderFailureReason::StreamTruncated,
                            "model stream ended without finish",
                        ))
                    };
                }
            }
        }
    }
}
pub(super) fn upload_error(error: ModelError) -> http::Error {
    match error {
        ModelError::CleanupUnconfirmed => http::Error::CleanupUnconfirmed,
        ModelError::Cancelled => http::Error::Denied,
        error => http::Error::Invalid(error.to_string()),
    }
}

fn body_error(error: http::Error) -> ModelError {
    match error {
        http::Error::CleanupUnconfirmed => ModelError::CleanupUnconfirmed,
        http::Error::Denied => ModelError::Cancelled,
        error => ModelError::Adapter(error.to_string()),
    }
}

fn observe_upload(
    input: http::RequestBody,
    activity: tokio::sync::watch::Sender<tokio::time::Instant>,
) -> http::RequestBody {
    input.inspect(move |chunk| {
        if chunk.as_ref().is_ok_and(|bytes| !bytes.is_empty()) {
            activity.send_replace(tokio::time::Instant::now());
        }
    })
}

async fn dispatch(
    context: &Context,
    mut request: http::Request,
) -> Result<http::Response, ModelError> {
    let (activity, mut progress) = tokio::sync::watch::channel(tokio::time::Instant::now());
    request.body = observe_upload(request.body, activity);
    let cancellation = context.cancellation.child_token();
    let pending = context.transport.request(request, cancellation.clone());
    tokio::pin!(pending);
    let cause = loop {
        let deadline = *progress.borrow_and_update() + context.idle_timeout;
        break tokio::select! {
            biased;
            result = &mut pending => return result,
            _ = context.cancellation.cancelled() => ModelError::Cancelled,
            Ok(()) = progress.changed() => continue,
            // No response byte arrived, so sending the same request again cannot repeat output.
            _ = tokio::time::sleep_until(deadline) => ModelError::Provider(crate::ProviderFailure::new(
                ProviderFailureReason::TimedOut,
                "model response did not start before the idle timeout",
                true,
                None,
            )),
        };
    };
    cancellation.cancel();
    match pending.await {
        Ok(response) => {
            response.body.cancel();
            response.body.close().await.map_err(body_error)?;
        }
        Err(error) if error.cleanup_unconfirmed() => return Err(error),
        Err(_) => {}
    }
    Err(cause)
}

const COALESCE_DELTA_BYTES: usize = 4 * 1024;

fn try_coalesce_delta(
    pending: &mut Option<maka_agent_facts::model::ModelEvent>,
    next: maka_agent_facts::model::ModelEvent,
) -> Option<maka_agent_facts::model::ModelEvent> {
    use maka_agent_facts::model::ModelEvent;
    match (pending.as_mut(), &next) {
        (
            Some(ModelEvent::ToolInputDelta {
                id: prev_id,
                text: prev_text,
            }),
            ModelEvent::ToolInputDelta { id, text },
        ) if prev_id == id && prev_text.len() + text.len() <= COALESCE_DELTA_BYTES => {
            prev_text.push_str(text);
            return None;
        }
        (
            Some(ModelEvent::PartDelta {
                id: prev_id,
                text: prev_text,
                provider_options: None,
            }),
            ModelEvent::PartDelta {
                id,
                text,
                provider_options: None,
            },
        ) if prev_id == id && prev_text.len() + text.len() <= COALESCE_DELTA_BYTES => {
            prev_text.push_str(text);
            return None;
        }
        _ => {}
    }
    let is_coalescable = matches!(
        &next,
        ModelEvent::ToolInputDelta { .. }
            | ModelEvent::PartDelta {
                provider_options: None,
                ..
            }
    );
    if is_coalescable {
        pending.replace(next)
    } else {
        Some(next)
    }
}

async fn emit_one(
    event: maka_agent_facts::model::ModelEvent,
    context: &Context,
    shared: &Shared,
) -> Result<(), ModelError> {
    let size = budget::reservation(&event, OUTPUT_WINDOW)?;
    let reservation = tokio::select! {
        biased;
        _ = context.cancellation.cancelled() => return Err(ModelError::Cancelled),
        result = shared.output.clone().acquire_many_owned(size) => result.map_err(|_| ModelError::Cancelled)?,
    };
    tokio::select! {
        biased;
        _ = context.cancellation.cancelled() => return Err(ModelError::Cancelled),
        result = context.events.emit(Emission { event, reservation: Some(Arc::new(reservation)) }) => result?,
    }
    Ok(())
}

async fn emit(
    decoder: &Decoder,
    mut decoded: Vec<Event>,
    events: &mut events::Events,
    context: &Context,
    shared: &Shared,
) -> Result<(), ModelError> {
    if let Some(usage) = decoder.terminal_usage(&decoded) {
        context.events.observe_terminal_usage(usage);
    }
    decoder.resolve(&mut decoded, &context.cancellation).await?;
    let mut pending = None;
    for event in decoded {
        let translated = match events.push(event) {
            Ok(Some(event)) => event,
            Ok(None) => continue,
            Err(error) => {
                if let Some(buffered) = pending.take() {
                    emit_one(buffered, context, shared).await?;
                }
                return Err(error);
            }
        };
        if let Some(ready) = try_coalesce_delta(&mut pending, translated) {
            if let Some(buffered) = pending.take()
                && !matches!(
                    &ready,
                    maka_agent_facts::model::ModelEvent::ToolInputDelta { .. }
                        | maka_agent_facts::model::ModelEvent::PartDelta {
                            provider_options: None,
                            ..
                        }
                )
            {
                emit_one(buffered, context, shared).await?;
            }
            emit_one(ready, context, shared).await?;
        }
        if events.finished {
            break;
        }
    }
    if let Some(buffered) = pending.take() {
        emit_one(buffered, context, shared).await?;
    }
    Ok(())
}
struct BodyGuard(Arc<dyn http::Body>);
impl Drop for BodyGuard {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
fn header<'a>(head: &'a http::Head, name: &str) -> Option<&'a str> {
    head.headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .and_then(|(_, value)| std::str::from_utf8(value).ok())
}
async fn read_body(
    body: &Arc<dyn http::Body>,
    context: &Context,
) -> Result<(Vec<u8>, bool), ModelError> {
    let mut bytes = Vec::new();
    let mut truncated = false;
    while let Some(chunk) = tokio::time::timeout(context.idle_timeout, body.next())
        .await
        .map_err(|_| ModelError::TimedOut)?
        .map_err(|error| match error {
            http::Error::Denied => ModelError::Cancelled,
            http::Error::CleanupUnconfirmed => ModelError::CleanupUnconfirmed,
            http::Error::Failed(message) => ModelError::Provider(crate::ProviderFailure::new(
                ProviderFailureReason::Network,
                message,
                true,
                None,
            )),
            other => ModelError::Adapter(other.to_string()),
        })?
    {
        context.events.progress();
        let remaining = RESPONSE_LIMIT.saturating_sub(bytes.len());
        if chunk.len() > remaining {
            bytes.extend_from_slice(&chunk[..remaining]);
            truncated = true;
            break;
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok((bytes, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_usage_route_cache_evicts_oldest_without_full_clear() {
        let mut cache = BoundedRouteSet::default();
        for i in 0..WITHOUT_USAGE_CAPACITY {
            cache.insert((i as u64, format!("model-{i}")));
        }
        assert!(cache.contains(&(0, "model-0".into())));
        assert!(cache.contains(&(1, "model-1".into())));

        cache.insert((9999, "model-new".into()));
        assert!(!cache.contains(&(0, "model-0".into())));
        assert!(cache.contains(&(1, "model-1".into())));
        assert!(cache.contains(&(9999, "model-new".into())));
        assert_eq!(cache.entries.len(), WITHOUT_USAGE_CAPACITY);
    }
}

#[cfg(test)]
mod terminal_usage_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn chat_terminal_observation_excludes_defaulted_counters() {
        let mut decoder = Decoder::Chat(Box::new(chat::Stream::new("test".into())));
        let interim = decoder.push(b"data: {\"choices\":[{\"delta\":{\"content\":\"prefix\"},\"finish_reason\":\"length\"}]}\n\n").unwrap();
        assert!(decoder.terminal_usage(&interim).is_none());
        let terminal = decoder.push(b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":31,\"completion_tokens_details\":{\"reasoning_tokens\":0}}}\n\ndata: [DONE]\n\n").unwrap();
        let usage = decoder.terminal_usage(&terminal).unwrap();
        assert_eq!(
            usage,
            ModelUsage {
                input_tokens: Some(31),
                reasoning_tokens: Some(0),
                ..Default::default()
            }
        );
    }

    #[test]
    fn messages_batch_stops_at_first_terminal_or_error() {
        let message = |input: u64| {
            [
                json!({"type":"message_start","message":{"id":input.to_string(),"usage":{"input_tokens":input}}}),
                json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":0}}),
                json!({"type":"message_stop"}),
            ]
        };
        for (first, expected) in [
            (message(13).to_vec(), Some(13)),
            (
                vec![
                    json!({"type":"error","error":{"type":"overloaded_error","message":"overloaded"}}),
                ],
                None,
            ),
        ] {
            let wire = first
                .into_iter()
                .chain(message(24))
                .map(|frame| format!("data: {frame}\n\n"))
                .collect::<String>();
            let mut decoder = Decoder::Anthropic {
                stream: Box::new(protocol_anthropic::stream::Stream::new(Default::default())),
                documents: None,
            };
            let batch = decoder.push(wire.as_bytes()).unwrap();
            assert_eq!(
                decoder.terminal_usage(&batch),
                expected.map(|input| ModelUsage {
                    input_tokens: Some(input),
                    output_tokens: Some(0),
                    ..Default::default()
                })
            );
        }
    }
}
