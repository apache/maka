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

use super::body::RequestBody;
use futures_util::FutureExt;
use maka_agent_ports::model::Transport;
use maka_agent_ports::model::{RetryTransportPhase, Socket};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

type Result<T> = std::result::Result<T, super::Error>;
mod cache;
mod connect;
mod frame;
mod shared;
use cache::{Baseline, Prepared};
use connect::ConnectError;
use frame::{ReadError, receive};
pub use shared::Shared;

// Require two consecutive post-connect WS drops before enabling immediate
// fallback so a single weak-network jitter reconnects on WebSocket and preserves
// previous_response_id delta continuity.
const TRANSIENT_FALLBACK_THRESHOLD: u32 = 2;

/// Ephemeral connection reuse, scoped to one sequential Turn. Clones are leases,
/// not history owners; dropping the final lease closes any idle socket.
#[derive(Clone, Default)]
pub struct ResponsesLane(Arc<Mutex<Lane>>);

#[derive(Default)]
enum Lane {
    #[default]
    Fresh,
    Primary {
        idle: Option<Idle>,
        immediate_fallback: bool,
        transient_failures: u32,
    },
    Busy,
    Fallback,
}
struct Idle {
    socket: Arc<dyn Socket>,
    url: String,
    headers: BTreeMap<String, String>,
    network: u64,
    baseline: Option<Baseline>,
}

impl ResponsesLane {
    pub fn fallback_availability(
        &self,
    ) -> maka_agent_facts::model::retry_transport::FallbackAvailability {
        use maka_agent_facts::model::retry_transport::FallbackAvailability;
        match &*self.0.lock().unwrap() {
            Lane::Primary {
                immediate_fallback: true,
                ..
            } => FallbackAvailability::WarmIdlePrimary,
            Lane::Primary {
                immediate_fallback: false,
                ..
            } => FallbackAvailability::DeferredImmediatePrimary,
            Lane::Fresh | Lane::Busy | Lane::Fallback => FallbackAvailability::Unavailable,
        }
    }
    pub fn retry_transport_phase(&self) -> RetryTransportPhase {
        match &*self.0.lock().unwrap() {
            Lane::Fallback => RetryTransportPhase::Fallback,
            Lane::Fresh | Lane::Primary { .. } | Lane::Busy => RetryTransportPhase::Primary,
        }
    }

    pub fn restore_retry_transport_phase(&self, phase: RetryTransportPhase) -> Result<()> {
        let mut lane = self.0.lock().unwrap();
        match (&*lane, phase) {
            (Lane::Busy, _) => Err(error("cannot restore an active Responses transport")),
            (Lane::Fallback, RetryTransportPhase::Primary) => {
                Err(error("cannot reset consumed Responses fallback transport"))
            }
            (_, RetryTransportPhase::Primary) => Ok(()),
            (_, RetryTransportPhase::Fallback) => {
                *lane = Lane::Fallback;
                Ok(())
            }
        }
    }

    pub fn try_switch_fallback_transport(&self, _transport: &Shared) -> bool {
        let mut lane = self.0.lock().unwrap();
        let Lane::Primary { .. } = &*lane else {
            return false;
        };
        *lane = Lane::Fallback;
        true
    }

    pub fn response_id(&self) -> Option<String> {
        match &*self.0.lock().unwrap() {
            Lane::Primary {
                idle: Some(idle), ..
            } => idle.baseline.as_ref()?.response_id.clone(),
            Lane::Fresh | Lane::Primary { idle: None, .. } | Lane::Busy | Lane::Fallback => None,
        }
    }

    fn acquire(
        &self,
        cancellation: CancellationToken,
    ) -> Result<Option<(PrimaryLease, Option<Idle>)>> {
        let mut lane = self.0.lock().unwrap();
        let (idle, immediate_fallback, transient_failures) = match &mut *lane {
            Lane::Fresh => (None, false, 0),
            Lane::Primary {
                idle,
                immediate_fallback,
                transient_failures,
            } => (idle.take(), *immediate_fallback, *transient_failures),
            Lane::Busy => return Err(error("Responses primary transport is already active")),
            Lane::Fallback => return Ok(None),
        };
        *lane = Lane::Busy;
        Ok(Some((
            PrimaryLease {
                lane: Some(self.clone()),
                cancellation,
                immediate_fallback,
                transient_failures,
            },
            idle,
        )))
    }
}

struct PrimaryLease {
    lane: Option<ResponsesLane>,
    cancellation: CancellationToken,
    immediate_fallback: bool,
    transient_failures: u32,
}
impl PrimaryLease {
    fn complete_healthy(mut self, idle: Idle) {
        let lane = self.lane.take().expect("active Responses lane lease");
        *lane.0.lock().unwrap() = Lane::Primary {
            idle: Some(idle),
            immediate_fallback: false,
            transient_failures: 0,
        };
    }
    fn complete_transient_failure(mut self) {
        let lane = self.lane.take().expect("active Responses lane lease");
        let transient_failures = self.transient_failures.saturating_add(1);
        *lane.0.lock().unwrap() = Lane::Primary {
            idle: None,
            immediate_fallback: transient_failures >= TRANSIENT_FALLBACK_THRESHOLD,
            transient_failures,
        };
    }
    fn complete_immediate_fallback(mut self) {
        let lane = self.lane.take().expect("active Responses lane lease");
        *lane.0.lock().unwrap() = Lane::Primary {
            idle: None,
            immediate_fallback: true,
            transient_failures: self.transient_failures,
        };
    }
    fn release_unchanged(mut self) {
        let lane = self.lane.take().expect("active Responses lane lease");
        *lane.0.lock().unwrap() = Lane::Primary {
            idle: None,
            immediate_fallback: self.immediate_fallback,
            transient_failures: self.transient_failures,
        };
    }
}
impl Drop for PrimaryLease {
    fn drop(&mut self) {
        if let Some(lane) = self.lane.take() {
            // Uncancelled drop means an outer timeout (e.g. idle timeout)
            // interrupted an active WS exchange; count it as transient.
            let (immediate_fallback, transient_failures) = if self.cancellation.is_cancelled() {
                (self.immediate_fallback, self.transient_failures)
            } else {
                let failures = self.transient_failures.saturating_add(1);
                (
                    self.immediate_fallback || failures >= TRANSIENT_FALLBACK_THRESHOLD,
                    failures,
                )
            };
            *lane.0.lock().unwrap() = Lane::Primary {
                idle: None,
                immediate_fallback,
                transient_failures,
            };
        }
    }
}

struct Active {
    connection: Idle,
    lease: PrimaryLease,
}

pub struct Exchange {
    lane: ResponsesLane,
    active: AsyncMutex<Option<Active>>,
    cancellation: CancellationToken,
    network: Arc<dyn Transport>,
    _transport: Arc<Shared>,
}

impl Exchange {
    pub fn new(
        lane: ResponsesLane,
        cancellation: CancellationToken,
        network: Arc<dyn Transport>,
        transport: Arc<Shared>,
    ) -> Self {
        Self {
            lane,
            active: AsyncMutex::new(None),
            cancellation: cancellation.child_token(),
            network,
            _transport: transport,
        }
    }

    pub(crate) async fn start(
        &self,
        url: String,
        headers: BTreeMap<String, String>,
        body: RequestBody,
    ) -> Result<Option<RequestBody>> {
        // Cancellation drops the in-flight connect/send future and its socket.
        tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => Err(super::Error::Cancelled),
            result = self.start_inner(url, headers, body) => result,
        }
    }

    async fn start_inner(
        &self,
        url: String,
        headers: BTreeMap<String, String>,
        body: RequestBody,
    ) -> Result<Option<RequestBody>> {
        let mut active = self.active.lock().await;
        if active.is_some() {
            return Err(error("Responses WebSocket request already active"));
        }
        let Some((lease, mut idle)) = self.lane.acquire(self.cancellation.clone())? else {
            return Ok(Some(Prepared::new(body, None)?.full));
        };
        // Reconstruct before rejecting an old socket: store:false state cannot
        // be recovered by carrying its response id to another connection.
        let prepared =
            match Prepared::new(body, idle.as_mut().and_then(|idle| idle.baseline.take())) {
                Ok(prepared) => prepared,
                Err(err) => {
                    lease.release_unchanged();
                    return Err(err);
                }
            };
        let mut idle = idle.filter(|idle| {
            idle.url == url && idle.headers == headers && idle.network == self.network.identity()
        });
        // Consume an already observable idle close before deciding to reuse.
        // After send starts, failure is never retried by this transport.
        if let Some(connection) = idle.as_mut()
            && connection.socket.receive().now_or_never().is_some()
        {
            idle = None;
        }
        let reuse = idle.is_some();
        let mut connection = match idle {
            Some(idle) => idle,
            None => match connect::open(self.network.as_ref(), &url, &headers).await {
                Ok(socket) => Idle {
                    socket,
                    url,
                    headers,
                    network: self.network.identity(),
                    baseline: None,
                },
                Err(ConnectError::Unsupported(message)) | Err(ConnectError::Transient(message)) => {
                    // Protocol upgrade rejection fails fast; transient handshake
                    // exhaustion already spent 1+5 internal retries with no delta
                    // baseline to protect, so unlock immediate fallback directly.
                    lease.complete_immediate_fallback();
                    return Err(super::Error::Interrupted(message));
                }
                Err(ConnectError::Fatal(err)) => {
                    lease.release_unchanged();
                    return Err(err);
                }
            },
        };
        let body = if reuse {
            prepared.delta.as_ref().unwrap_or(&prepared.full)
        } else {
            &prepared.full
        };
        let text = body.clone().websocket();
        if let Err(cause) = self
            .network
            .send_text(connection.socket.clone(), text)
            .await
        {
            return Err(match cause {
                maka_agent_facts::model::error::ModelError::LocalAuthorization(cause) => {
                    lease.release_unchanged();
                    super::Error::LocalAuthorization(cause)
                }
                maka_agent_facts::model::error::ModelError::Cancelled => {
                    lease.release_unchanged();
                    super::Error::Cancelled
                }
                maka_agent_facts::model::error::ModelError::CleanupUnconfirmed => {
                    lease.release_unchanged();
                    super::Error::CleanupUnconfirmed
                }
                maka_agent_facts::model::error::ModelError::Provider(failure)
                    if failure.reason()
                        == maka_agent_facts::model::error::ProviderFailureReason::Network =>
                {
                    lease.complete_transient_failure();
                    // The engine owns recovery from canonical history. This
                    // transport never resends an uncertain response.create.
                    super::Error::Interrupted(failure.message().into())
                }
                cause => {
                    lease.release_unchanged();
                    super::Error::Transport(format!("Responses WebSocket send failed: {cause}"))
                }
            });
        }
        connection.baseline = Some(prepared.cache());
        *active = Some(Active { connection, lease });
        Ok(None)
    }

    pub async fn next(&self) -> Result<Option<String>> {
        let mut active = self.active.lock().await;
        let Some(Active { connection, .. }) = active.as_mut() else {
            return Ok(None);
        };
        let result = tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => Err(ReadError::Cancelled),
            result = receive(connection.socket.as_ref()) => result,
        };
        match result {
            Ok((text, terminal, reusable, event)) => {
                if terminal {
                    let Active {
                        mut connection,
                        lease,
                    } = active.take().expect("active Responses exchange");
                    if reusable {
                        connection.baseline = connection
                            .baseline
                            .take()
                            .and_then(|baseline| baseline.complete(&event["response"]));
                        lease.complete_healthy(connection);
                    } else {
                        lease.release_unchanged();
                    }
                }
                Ok(Some(text))
            }
            Err(error) => {
                let Active { lease, .. } = active.take().expect("active Responses exchange");
                match &error {
                    ReadError::Interrupted(_) => lease.complete_transient_failure(),
                    ReadError::Cancelled
                    | ReadError::CleanupUnconfirmed
                    | ReadError::Invalid(_) => lease.release_unchanged(),
                }
                Err(error.into_error())
            }
        }
    }
}

fn error(message: &'static str) -> super::Error {
    super::Error::Transport(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{StreamExt, future::BoxFuture};
    use maka_agent_facts::{
        context::ModelOperation,
        language::Language,
        model::{
            error::{ModelError, ProviderFailure, ProviderFailureReason},
            prompt::Message,
            prompt_source::Prompt,
            request::{
                Credentials, Provider, ProviderKind, Request as ModelRequest, ToolChoiceMode,
            },
            retry_transport::FallbackAvailability,
        },
    };
    use maka_agent_ports::model::{Connect, Frame, TextStream};
    use maka_capabilities::http;
    use serde_json::json;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ScriptedSocket {
        incoming: Mutex<VecDeque<std::result::Result<Option<Frame>, ModelError>>>,
        ready: AtomicUsize,
        sent: Arc<Mutex<Vec<String>>>,
    }

    impl ScriptedSocket {
        fn new(
            incoming: Vec<std::result::Result<Option<Frame>, ModelError>>,
            sent: Arc<Mutex<Vec<String>>>,
        ) -> Arc<Self> {
            Arc::new(Self {
                incoming: Mutex::new(incoming.into()),
                ready: AtomicUsize::new(0),
                sent,
            })
        }
    }

    impl Socket for ScriptedSocket {
        fn send(&self, _frame: Frame) -> BoxFuture<'_, std::result::Result<(), ModelError>> {
            Box::pin(async { Ok(()) })
        }

        fn send_text(
            &self,
            mut chunks: TextStream,
        ) -> BoxFuture<'_, std::result::Result<(), ModelError>> {
            let sent = self.sent.clone();
            Box::pin(async move {
                let mut buf = Vec::new();
                while let Some(chunk) = chunks.next().await {
                    buf.extend_from_slice(&chunk?);
                }
                sent.lock()
                    .unwrap()
                    .push(String::from_utf8(buf).expect("utf-8 websocket text"));
                self.ready.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        }

        fn receive(&self) -> BoxFuture<'_, std::result::Result<Option<Frame>, ModelError>> {
            let item = if self
                .ready
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                self.incoming.lock().unwrap().pop_front()
            } else {
                None
            };
            Box::pin(async move {
                match item {
                    Some(result) => result,
                    None => std::future::pending().await,
                }
            })
        }

        fn close(&self) -> BoxFuture<'_, std::result::Result<(), ModelError>> {
            Box::pin(async { Ok(()) })
        }
    }

    struct ScriptedTransport {
        connects: AtomicUsize,
        outcomes: Mutex<VecDeque<std::result::Result<Arc<dyn Socket>, ModelError>>>,
    }

    impl ScriptedTransport {
        fn new(outcomes: Vec<std::result::Result<Arc<dyn Socket>, ModelError>>) -> Arc<Self> {
            Arc::new(Self {
                connects: AtomicUsize::new(0),
                outcomes: Mutex::new(outcomes.into()),
            })
        }
    }

    impl Transport for ScriptedTransport {
        fn identity(&self) -> u64 {
            7
        }

        fn request(
            &self,
            _: http::Request,
            _: CancellationToken,
        ) -> BoxFuture<'_, std::result::Result<http::Response, ModelError>> {
            Box::pin(async { Err(ModelError::Adapter("unexpected HTTP request".into())) })
        }

        fn connect(
            &self,
            _: Connect,
        ) -> BoxFuture<'_, std::result::Result<Arc<dyn Socket>, ModelError>> {
            self.connects.fetch_add(1, Ordering::SeqCst);
            let outcome = self
                .outcomes
                .lock()
                .unwrap()
                .pop_front()
                .expect("scripted connect outcome");
            Box::pin(async move { outcome })
        }

        fn send_text(
            &self,
            socket: Arc<dyn Socket>,
            chunks: TextStream,
        ) -> BoxFuture<'_, std::result::Result<(), ModelError>> {
            Box::pin(async move { socket.send_text(chunks).await })
        }
    }

    fn request_body(previous_response_id: Option<&str>) -> RequestBody {
        let mut body = RequestBody::new(
            &ModelRequest {
                operation: ModelOperation::Inference,
                language: Language::EN,
                provider: Provider {
                    kind: ProviderKind::OpenaiResponses {
                        freeform_tools: true,
                    },
                    model: "gpt-5.4".into(),
                    base_url: "http://127.0.0.1:3425/v1".into(),
                    auth: Credentials::ApiKey("sk-test".into()),
                    headers: BTreeMap::new(),
                    body_overlay: None,
                    request_compression: maka_agent_facts::model::request::RequestCompression::None,
                    media_transport: Default::default(),
                },
                prompt: Prompt::from_messages(vec![Message::User {
                    content: vec![maka_agent_facts::model::prompt::ContentPart::Text {
                        text: "hello".into(),
                        provider_options: None,
                    }],
                    provider_options: None,
                }]),
                tools: Vec::new(),
                tool_choice: ToolChoiceMode::Auto,
                provider_options: json!({}),
                max_output_tokens: None,
            },
            None,
            0,
            Default::default(),
        )
        .unwrap();
        if let Some(id) = previous_response_id {
            body.properties["previous_response_id"] = json!(id);
        }
        body
    }

    fn completed_frame(id: &str) -> std::result::Result<Option<Frame>, ModelError> {
        Ok(Some(Frame::Text(
            json!({
                "type": "response.completed",
                "response": { "id": id }
            })
            .to_string(),
        )))
    }

    fn keepalive_timeout_frame() -> std::result::Result<Option<Frame>, ModelError> {
        Err(ModelError::Provider(ProviderFailure::new(
            ProviderFailureReason::Network,
            "model WebSocket keepalive ping timed out",
            false,
            None,
        )))
    }

    #[tokio::test]
    async fn single_transient_disconnect_recovers_on_websocket_and_preserves_delta() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let first_socket = ScriptedSocket::new(
            vec![completed_frame("resp_1"), keepalive_timeout_frame()],
            sent.clone(),
        );
        let second_socket = ScriptedSocket::new(
            vec![
                completed_frame("resp_2"),
                completed_frame("resp_3"),
                keepalive_timeout_frame(),
            ],
            sent.clone(),
        );
        let network = ScriptedTransport::new(vec![Ok(first_socket), Ok(second_socket)]);
        let shared = Arc::new(Shared::default());
        let lane = ResponsesLane::default();
        let headers = BTreeMap::new();
        let url = "ws://127.0.0.1:3425/v1/responses".to_string();

        // Turn 1 succeeds and establishes baseline resp_1.
        let ex1 = Exchange::new(
            lane.clone(),
            CancellationToken::new(),
            network.clone(),
            shared.clone(),
        );
        assert!(
            ex1.start(url.clone(), headers.clone(), request_body(None))
                .await
                .unwrap()
                .is_none()
        );
        assert!(ex1.next().await.unwrap().is_some());
        assert_eq!(lane.response_id().as_deref(), Some("resp_1"));

        // Turn 2 encounters one transient WS keepalive ping timeout: must stay on Primary.
        let ex2 = Exchange::new(
            lane.clone(),
            CancellationToken::new(),
            network.clone(),
            shared.clone(),
        );
        assert!(
            ex2.start(url.clone(), headers.clone(), request_body(Some("resp_1")))
                .await
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            ex2.next().await,
            Err(super::super::Error::Interrupted(_))
        ));
        assert_eq!(
            lane.fallback_availability(),
            FallbackAvailability::DeferredImmediatePrimary
        );
        assert!(lane.fallback_availability().can_fallback());
        assert!(!lane.fallback_availability().allows_immediate_fallback());
        assert_eq!(lane.retry_transport_phase(), RetryTransportPhase::Primary);

        // Retry reconnects over WebSocket, succeeds, and resets the transient failure counter.
        let ex3 = Exchange::new(
            lane.clone(),
            CancellationToken::new(),
            network.clone(),
            shared.clone(),
        );
        assert!(
            ex3.start(url.clone(), headers.clone(), request_body(None))
                .await
                .unwrap()
                .is_none()
        );
        assert!(ex3.next().await.unwrap().is_some());
        assert_eq!(lane.response_id().as_deref(), Some("resp_2"));
        assert_eq!(network.connects.load(Ordering::SeqCst), 2);

        // Next turn reuses the recovered WS connection with previous_response_id delta.
        let ex4 = Exchange::new(
            lane.clone(),
            CancellationToken::new(),
            network.clone(),
            shared.clone(),
        );
        assert!(
            ex4.start(url.clone(), headers.clone(), request_body(Some("resp_2")))
                .await
                .unwrap()
                .is_none()
        );
        assert!(ex4.next().await.unwrap().is_some());
        assert_eq!(network.connects.load(Ordering::SeqCst), 2);
        assert!(
            sent.lock()
                .unwrap()
                .last()
                .unwrap()
                .contains(r#""previous_response_id":"resp_2""#)
        );

        // Another isolated transient drop after recovery still defers immediate fallback.
        let ex5 = Exchange::new(
            lane.clone(),
            CancellationToken::new(),
            network.clone(),
            shared.clone(),
        );
        assert!(
            ex5.start(url, headers, request_body(Some("resp_3")))
                .await
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            ex5.next().await,
            Err(super::super::Error::Interrupted(_))
        ));
        assert_eq!(
            lane.fallback_availability(),
            FallbackAvailability::DeferredImmediatePrimary
        );
        assert!(!lane.fallback_availability().allows_immediate_fallback());
        // Budget exhaustion / budget.retries == 0 can still switch when caller commands it.
        assert!(lane.try_switch_fallback_transport(&shared));
    }

    #[tokio::test]
    async fn consecutive_transient_disconnects_unlock_permanent_fallback() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let s1 = ScriptedSocket::new(vec![keepalive_timeout_frame()], sent.clone());
        let s2 = ScriptedSocket::new(vec![keepalive_timeout_frame()], sent);
        let network = ScriptedTransport::new(vec![Ok(s1), Ok(s2)]);
        let shared = Arc::new(Shared::default());
        let lane = ResponsesLane::default();
        let headers = BTreeMap::new();
        let url = "ws://127.0.0.1:3425/v1/responses".to_string();

        let ex1 = Exchange::new(
            lane.clone(),
            CancellationToken::new(),
            network.clone(),
            shared.clone(),
        );
        ex1.start(url.clone(), headers.clone(), request_body(None))
            .await
            .unwrap();
        assert!(matches!(
            ex1.next().await,
            Err(super::super::Error::Interrupted(_))
        ));
        assert_eq!(
            lane.fallback_availability(),
            FallbackAvailability::DeferredImmediatePrimary
        );

        let ex2 = Exchange::new(
            lane.clone(),
            CancellationToken::new(),
            network.clone(),
            shared.clone(),
        );
        ex2.start(url.clone(), headers.clone(), request_body(None))
            .await
            .unwrap();
        assert!(matches!(
            ex2.next().await,
            Err(super::super::Error::Interrupted(_))
        ));
        assert_eq!(
            lane.fallback_availability(),
            FallbackAvailability::WarmIdlePrimary
        );
        assert!(lane.try_switch_fallback_transport(&shared));
        assert_eq!(lane.retry_transport_phase(), RetryTransportPhase::Fallback);

        // Once switched to Fallback, Exchange::start hands back the full HTTP body.
        let ex3 = Exchange::new(lane, CancellationToken::new(), network, shared);
        assert!(
            ex3.start(url, headers, request_body(None))
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn protocol_upgrade_rejection_fails_fast_and_enables_immediate_fallback() {
        for status in [400_u16, 404, 426] {
            let network = ScriptedTransport::new(vec![Err(ModelError::Http {
                status,
                message: Some("WebSocket upgrade rejected".into()),
            })]);
            let shared = Arc::new(Shared::default());
            let lane = ResponsesLane::default();
            let ex = Exchange::new(
                lane.clone(),
                CancellationToken::new(),
                network.clone(),
                shared.clone(),
            );
            let err = ex
                .start(
                    "ws://127.0.0.1:3425/v1/responses".into(),
                    BTreeMap::new(),
                    request_body(None),
                )
                .await
                .err()
                .expect("protocol upgrade rejection must error");
            assert!(matches!(err, super::super::Error::Interrupted(_)));
            assert_eq!(
                network.connects.load(Ordering::SeqCst),
                1,
                "HTTP {status} upgrade rejection must not burn 6 handshake retries"
            );
            assert_eq!(
                lane.fallback_availability(),
                FallbackAvailability::WarmIdlePrimary,
                "HTTP {status} upgrade rejection must allow immediate fallback"
            );
            assert!(lane.try_switch_fallback_transport(&shared));
            assert_eq!(lane.retry_transport_phase(), RetryTransportPhase::Fallback);
        }
    }

    #[tokio::test]
    async fn transient_handshake_status_retries_and_stays_primary() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let socket = ScriptedSocket::new(vec![completed_frame("resp_ok")], sent);
        let network = ScriptedTransport::new(vec![
            Err(ModelError::Http {
                status: 503,
                message: Some("WebSocket upgrade rejected".into()),
            }),
            Ok(socket),
        ]);
        let shared = Arc::new(Shared::default());
        let lane = ResponsesLane::default();
        let ex = Exchange::new(
            lane.clone(),
            CancellationToken::new(),
            network.clone(),
            shared,
        );
        assert!(
            ex.start(
                "ws://127.0.0.1:3425/v1/responses".into(),
                BTreeMap::new(),
                request_body(None),
            )
            .await
            .unwrap()
            .is_none()
        );
        assert!(ex.next().await.unwrap().is_some());
        assert_eq!(network.connects.load(Ordering::SeqCst), 2);
        assert_eq!(lane.retry_transport_phase(), RetryTransportPhase::Primary);
        assert_eq!(lane.response_id().as_deref(), Some("resp_ok"));
    }

    #[tokio::test]
    async fn non_reusable_terminal_frames_do_not_reset_transient_failure_streak() {
        for terminal_event in [
            json!({"type": "response.failed", "response": {"id": "resp_fail"}}),
            json!({"type": "error", "error": {"code": "server_error", "message": "502"}}),
            json!({"type": "response.cancelled", "response": {"id": "resp_cancel"}}),
        ] {
            let sent = Arc::new(Mutex::new(Vec::new()));
            let s1 = ScriptedSocket::new(vec![keepalive_timeout_frame()], sent.clone());
            let s2 = ScriptedSocket::new(
                vec![Ok(Some(Frame::Text(terminal_event.to_string())))],
                sent.clone(),
            );
            let s3 = ScriptedSocket::new(vec![keepalive_timeout_frame()], sent);
            let network = ScriptedTransport::new(vec![Ok(s1), Ok(s2), Ok(s3)]);
            let shared = Arc::new(Shared::default());
            let lane = ResponsesLane::default();
            let headers = BTreeMap::new();
            let url = "ws://127.0.0.1:3425/v1/responses".to_string();

            // Drop 1: transient_failures = 1 (deferred immediate fallback).
            let ex1 = Exchange::new(
                lane.clone(),
                CancellationToken::new(),
                network.clone(),
                shared.clone(),
            );
            ex1.start(url.clone(), headers.clone(), request_body(None))
                .await
                .unwrap();
            assert!(matches!(
                ex1.next().await,
                Err(super::super::Error::Interrupted(_))
            ));
            assert_eq!(
                lane.fallback_availability(),
                FallbackAvailability::DeferredImmediatePrimary
            );

            // Intervening !reusable terminal frame must NOT clear transient_failures,
            // while remaining fallback-capable if Primary retry budget is exhausted.
            let ex2 = Exchange::new(
                lane.clone(),
                CancellationToken::new(),
                network.clone(),
                shared.clone(),
            );
            ex2.start(url.clone(), headers.clone(), request_body(None))
                .await
                .unwrap();
            assert!(ex2.next().await.unwrap().is_some());
            assert!(lane.response_id().is_none());
            assert_eq!(
                lane.fallback_availability(),
                FallbackAvailability::DeferredImmediatePrimary
            );

            // Drop 2: streak reaches 2 and immediately unlocks WarmIdlePrimary.
            let ex3 = Exchange::new(
                lane.clone(),
                CancellationToken::new(),
                network.clone(),
                shared.clone(),
            );
            ex3.start(url, headers, request_body(None)).await.unwrap();
            assert!(matches!(
                ex3.next().await,
                Err(super::super::Error::Interrupted(_))
            ));
            assert_eq!(
                lane.fallback_availability(),
                FallbackAvailability::WarmIdlePrimary,
                "intervening non-reusable terminal {terminal_event} must not reset transient streak"
            );
            assert!(lane.try_switch_fallback_transport(&shared));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn exhausted_transient_handshake_retries_unlock_immediate_fallback() {
        let network = ScriptedTransport::new(
            (0..6)
                .map(|_| {
                    Err(ModelError::Http {
                        status: 503,
                        message: Some("WebSocket upgrade rejected".into()),
                    })
                })
                .collect(),
        );
        let shared = Arc::new(Shared::default());
        let lane = ResponsesLane::default();
        let ex = Exchange::new(
            lane.clone(),
            CancellationToken::new(),
            network.clone(),
            shared.clone(),
        );
        let err = ex
            .start(
                "ws://127.0.0.1:3425/v1/responses".into(),
                BTreeMap::new(),
                request_body(None),
            )
            .await
            .err()
            .expect("6 failed handshakes must error");
        assert!(matches!(err, super::super::Error::Interrupted(_)));
        assert_eq!(network.connects.load(Ordering::SeqCst), 6);
        assert_eq!(
            lane.fallback_availability(),
            FallbackAvailability::WarmIdlePrimary,
            "exhausted 1+5 internal handshake retries must unlock immediate fallback without another 6-attempt round"
        );
        assert!(lane.try_switch_fallback_transport(&shared));
        assert_eq!(lane.retry_transport_phase(), RetryTransportPhase::Fallback);
    }
}
