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

use super::{Api, ApiResult, Error, TimedJson, bearer};
use crate::maka_server::{
    WebGatewayLimits,
    directory::{self, TokenHash},
    wire::*,
};
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{
        HeaderMap, HeaderValue, Method, StatusCode,
        header::{self, CACHE_CONTROL, CONNECTION, ORIGIN, UPGRADE},
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures_util::{SinkExt, StreamExt};
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper_util::rt::TokioIo;
use std::{
    collections::{HashMap, HashSet},
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Semaphore, mpsc, oneshot},
    time::{Instant, timeout},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::server::create_response,
        protocol::{CloseFrame, Role, WebSocketConfig, frame::coding::CloseCode},
    },
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use url::Url;
use uuid::Uuid;

mod community;

const TICKET_TTL: Duration = Duration::from_secs(60);
const OFFER_TTL: Duration = Duration::from_secs(5);
const HOST_CONTROL_GRACE: Duration = Duration::from_millis(500);
const CLOSE_FLUSH_TIMEOUT: Duration = Duration::from_secs(1);
type Tunnel = TokioIo<Upgraded>;

struct Ticket {
    token: TokenHash,
    principal: WebPrincipal,
    root: RegisteredRootId,
    expires: Instant,
}

struct Pending {
    root: RegisteredRootId,
    reply: oneshot::Sender<Tunnel>,
}

#[derive(Clone)]
struct HostControl {
    registration: Uuid,
    offers: mpsc::Sender<WebStreamOffer>,
    outstanding: Arc<Semaphore>,
    stop: CancellationToken,
}

pub(in crate::maka_server) struct Gateway {
    origins: HashSet<HeaderValue>,
    limits: WebGatewayLimits,
    tickets: Mutex<HashMap<TokenHash, Ticket>>,
    hosts: Mutex<HashMap<RegisteredRootId, HostControl>>,
    pending: Mutex<HashMap<Uuid, Pending>>,
    handshakes: Arc<Semaphore>,
    bridges: Arc<Semaphore>,
    stop: CancellationToken,
    tasks: TaskTracker,
}

impl Gateway {
    pub(in crate::maka_server) fn new(
        origins: Vec<String>,
        limits: WebGatewayLimits,
        api_connections: usize,
        stop: CancellationToken,
    ) -> crate::Result<Self> {
        if limits.handshakes.get() >= api_connections {
            return Err(
                "Web handshake capacity must leave room for Host attach and API calls".into(),
            );
        }
        if limits.bridges.get() > Semaphore::MAX_PERMITS
            || limits.host_offers.get() > Semaphore::MAX_PERMITS
        {
            return Err("Web Gateway capacity exceeds the supported limit".into());
        }
        let origins = origins
            .into_iter()
            .map(|origin| {
                let url = Url::parse(&origin)?;
                if !matches!(url.scheme(), "https" | "http")
                    || url.origin().ascii_serialization() != origin
                {
                    return Err(
                        "Web Origin must be a serialized HTTP(S) origin, without a path".into(),
                    );
                }
                Ok(HeaderValue::from_str(&origin)?)
            })
            .collect::<crate::Result<_>>()?;
        Ok(Self {
            origins,
            limits,
            tickets: Mutex::default(),
            hosts: Mutex::default(),
            pending: Mutex::default(),
            handshakes: Arc::new(Semaphore::new(limits.handshakes.get())),
            bridges: Arc::new(Semaphore::new(limits.bridges.get())),
            stop,
            tasks: TaskTracker::new(),
        })
    }

    pub(in crate::maka_server) async fn shutdown(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }

    fn cors_origin<'a>(&self, headers: &'a HeaderMap) -> Option<&'a HeaderValue> {
        let mut origins = headers.get_all(ORIGIN).iter();
        let value = origins.next()?;
        (origins.next().is_none() && self.origins.contains(value)).then_some(value)
    }

    fn issue(
        &self,
        token: TokenHash,
        principal: WebPrincipal,
        root: RegisteredRootId,
    ) -> ApiResult<WebTicket> {
        let now = Instant::now();
        let mut tickets = self.tickets.lock().expect("ticket registry");
        if tickets.len() == self.limits.tickets.get() {
            tickets.retain(|_, ticket| ticket.expires > now);
            if tickets.len() == self.limits.tickets.get() {
                return Err(Error::Unavailable("Web ticket capacity reached"));
            }
        }
        let ticket = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        tickets.insert(
            TokenHash::new(&ticket),
            Ticket {
                token,
                principal,
                root,
                expires: now + TICKET_TTL,
            },
        );
        Ok(WebTicket::Ready {
            websocket_path: format!("/api/v1/web/ws?ticket={ticket}"),
            ticket,
            expires_in_secs: TICKET_TTL.as_secs(),
        })
    }

    fn consume_for_handshake(
        &self,
        query: Option<&str>,
    ) -> ApiResult<(Ticket, tokio::sync::OwnedSemaphorePermit)> {
        let raw = query
            .and_then(|query| query.strip_prefix("ticket="))
            .filter(|ticket| {
                ticket.len() == 64 && ticket.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .ok_or(Error::WebTicket)?;
        let hash = TokenHash::new(raw);
        let now = Instant::now();
        let mut tickets = self.tickets.lock().expect("ticket registry");
        let valid = match tickets.get(&hash) {
            Some(ticket) if ticket.expires > now => true,
            Some(_) => {
                tickets.remove(&hash);
                false
            }
            None => false,
        };
        if !valid {
            return Err(Error::WebTicket);
        }
        // Leave listener capacity for the Host's stream attach and ordinary API calls, and keep
        // valid tickets intact if handshake capacity is temporarily saturated.
        let permit = self
            .handshakes
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Unavailable("WebSocket handshake capacity reached"))?;
        let ticket = tickets.remove(&hash).expect("validated WebSocket ticket");
        Ok((ticket, permit))
    }

    fn host(&self, root: &RegisteredRootId) -> Option<HostControl> {
        self.hosts
            .lock()
            .expect("Host registry")
            .get(root)
            .filter(|host| !host.stop.is_cancelled() && !host.offers.is_closed())
            .cloned()
    }

    pub(super) fn disconnect_host(&self, root: &RegisteredRootId) {
        if let Some(host) = self.hosts.lock().expect("Host registry").remove(root) {
            host.stop.cancel();
        }
    }

    async fn open(
        &self,
        root: &RegisteredRootId,
        host: &HostControl,
        principal: WebPrincipal,
    ) -> ApiResult<Option<Tunnel>> {
        let _permit = host
            .outstanding
            .try_acquire()
            .map_err(|_| Error::Unavailable("Host Web stream capacity reached"))?;
        let id = Uuid::new_v4();
        let (reply, accepted) = oneshot::channel();
        self.pending.lock().expect("stream offers").insert(
            id,
            Pending {
                root: root.clone(),
                reply,
            },
        );
        let _offer = OfferGuard {
            pending: &self.pending,
            id,
        };
        match host.offers.try_send(WebStreamOffer { id, principal }) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Closed(_)) => return Ok(None),
            Err(mpsc::error::TrySendError::Full(_)) => {
                return Err(Error::Unavailable("Host Web stream queue is full"));
            }
        }
        Ok(host
            .stop
            .run_until_cancelled(timeout(OFFER_TTL, accepted))
            .await
            .and_then(|outcome| outcome.ok())
            .and_then(|outcome| outcome.ok()))
    }

    async fn control(
        self: &Arc<Self>,
        store: directory::Store,
        token: TokenHash,
        upgrade: OnUpgrade,
    ) -> crate::Result<()> {
        let mut tunnel = self
            .stop
            .run_until_cancelled(upgrade)
            .await
            .ok_or("Web Gateway is shutting down")?
            .map(TokioIo::new)?;
        let (send, mut offers) = mpsc::channel(self.limits.host_offers.get());
        let stop = self.stop.child_token();
        let registration = Uuid::new_v4();
        let control = HostControl {
            registration,
            offers: send,
            outstanding: Arc::new(Semaphore::new(self.limits.host_offers.get())),
            stop: stop.clone(),
        };
        // Register on the directory worker so revocation cannot race an authenticated upgrade.
        let gateway = self.clone();
        let root = store
            .transaction(move |db, _| {
                let root = directory::host_root(db, token)?;
                if let Some(previous) = gateway
                    .hosts
                    .lock()
                    .expect("Host registry")
                    .insert(root.clone(), control)
                {
                    previous.stop.cancel();
                }
                Ok(root)
            })
            .await?;
        let result = stop
            .run_until_cancelled(self.control_offers(&mut tunnel, &mut offers))
            .await;
        stop.cancel();
        let mut hosts = self.hosts.lock().expect("Host registry");
        if hosts
            .get(&root)
            .is_some_and(|host| host.registration == registration)
        {
            hosts.remove(&root);
        }
        result.unwrap_or(Ok(()))
    }

    async fn control_offers(
        &self,
        tunnel: &mut Tunnel,
        offers: &mut mpsc::Receiver<WebStreamOffer>,
    ) -> crate::Result<()> {
        let mut input = [0];
        loop {
            let offer = tokio::select! {
                read = tunnel.read(&mut input) => return match read? {
                    0 => Ok(()),
                    _ => Err("unexpected data on the Host web control stream".into()),
                },
                offer = offers.recv() => match offer {
                    Some(offer) => offer,
                    None => return Ok(()),
                },
            };
            let mut data = serde_json::to_vec(&offer)?;
            data.push(b'\n');
            timeout(OFFER_TTL, tunnel.write_all(&data)).await??;
        }
    }
}

struct OfferGuard<'a> {
    pending: &'a Mutex<HashMap<Uuid, Pending>>,
    id: Uuid,
}

impl Drop for OfferGuard<'_> {
    fn drop(&mut self) {
        self.pending.lock().expect("stream offers").remove(&self.id);
    }
}

const WEB_CSP: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self' ws: wss: https://api.github.com https://raw.githubusercontent.com; font-src 'self' data:; object-src 'none'; frame-ancestors 'none'; base-uri 'self'";

pub(super) fn router(
    router: Router<Api>,
    gateway: Arc<Gateway>,
    assets: Option<&'static [WebAsset]>,
) -> Router<Api> {
    let router = router
        .merge(
            Router::new()
                .route(WEB_TICKET_PATH, post(issue))
                .layer(DefaultBodyLimit::max(4096)),
        )
        .route("/api/v1/web/ws", get(websocket))
        .merge(community::router())
        .route(WEB_HOST_CONTROL_PATH, get(host_control))
        .route(
            &format!("{WEB_HOST_STREAM_PATH}/{{offer}}"),
            get(host_stream),
        )
        .layer(middleware::from_fn_with_state(gateway, cors));
    match assets {
        Some(assets) => router
            .fallback(move |request: Request| async move { serve_asset(assets, request).await }),
        None => router,
    }
}

async fn serve_asset(assets: &'static [WebAsset], request: Request) -> Response {
    if request.method() != Method::GET && request.method() != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let raw = request.uri().path();
    if raw == "/api" || raw.starts_with("/api/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let normalized = if raw == "/" { "/index.html" } else { raw };
    let asset = assets
        .iter()
        .find(|item| item.path == normalized)
        .or_else(|| {
            let last = normalized.rsplit('/').next().unwrap_or("");
            (!last.contains('.'))
                .then(|| assets.iter().find(|item| item.path == "/index.html"))
                .flatten()
        });
    let Some(asset) = asset else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let accepts_gzip = asset.gzipped
        && request
            .headers()
            .get(header::ACCEPT_ENCODING)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|accept| accepts_encoding(accept, "gzip"));
    let cache = if asset.immutable {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let (body, encoding) = if request.method() == Method::HEAD {
        (Body::empty(), accepts_gzip.then_some("gzip"))
    } else if !asset.gzipped {
        (Body::from(asset.bytes), None)
    } else if accepts_gzip {
        (Body::from(asset.bytes), Some("gzip"))
    } else {
        let compressed = asset.bytes;
        let Ok(Ok(decompressed)) = tokio::task::spawn_blocking(move || {
            use std::io::Read as _;
            let mut decoder = flate2::read::GzDecoder::new(compressed);
            let mut out = Vec::new();
            decoder.read_to_end(&mut out)?;
            Ok::<_, std::io::Error>(out)
        })
        .await
        else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        (Body::from(decompressed), None)
    };
    let mut response = (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, asset.content_type),
            (CACHE_CONTROL, cache),
            (header::CONTENT_SECURITY_POLICY, WEB_CSP),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        body,
    )
        .into_response();
    if asset.gzipped {
        response
            .headers_mut()
            .append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    if let Some(enc) = encoding {
        response
            .headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static(enc));
    }
    response
}

fn accepts_encoding(accept: &str, encoding: &str) -> bool {
    let mut best: Option<f32> = None;
    for part in accept.split(',') {
        let mut segs = part.trim().split(';');
        let token = segs.next().unwrap_or("").trim();
        if !token.eq_ignore_ascii_case(encoding) {
            continue;
        }
        let mut q = 1.0_f32;
        let mut valid = true;
        for param in segs {
            let Some((k, v)) = param.trim().split_once('=') else {
                continue;
            };
            if k.trim().eq_ignore_ascii_case("q") {
                match v.trim().parse::<f32>() {
                    Ok(val) if val.is_finite() && (0.0..=1.0).contains(&val) => q = val,
                    _ => valid = false,
                }
            }
        }
        if valid {
            best = Some(best.map_or(q, |prev| prev.max(q)));
        }
    }
    best.unwrap_or(0.0) > 0.0
}

fn cors_eligible_path(path: &str) -> bool {
    path == WEB_TICKET_PATH
        || path == community::PATH
        || path == "/api/v1/server/update"
        || path == "/api/v1/whoami"
        || path == "/api/v1/directory"
        || path == "/api/v1/invites"
        || path == "/api/v1/hosts/revoke"
        || path == "/api/v1/devices/join"
        || path == "/api/v1/devices/revoke"
        || path == "/api/v1/config/latest"
        || path == "/api/v1/config/publish"
        || path.starts_with("/api/v1/mirror/")
}

async fn cors(State(gateway): State<Arc<Gateway>>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if !cors_eligible_path(path) {
        return next.run(request).await;
    }
    let origin = gateway.cors_origin(request.headers()).cloned();
    let mut response = if request.method() == Method::OPTIONS && origin.is_some() {
        (
            StatusCode::NO_CONTENT,
            [
                (header::ACCESS_CONTROL_ALLOW_METHODS, "GET, POST"),
                (
                    header::ACCESS_CONTROL_ALLOW_HEADERS,
                    "authorization, content-type",
                ),
            ],
        )
            .into_response()
    } else {
        next.run(request).await
    };
    response
        .headers_mut()
        .append(header::VARY, HeaderValue::from_static("Origin"));
    if let Some(origin) = origin {
        response
            .headers_mut()
            .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
    }
    response
}

async fn issue(
    State(api): State<Api>,
    headers: HeaderMap,
    TimedJson(request): TimedJson<WebTicketRequest>,
) -> ApiResult<impl IntoResponse> {
    let gateway = gateway(&api);
    let token = TokenHash::new(bearer(&headers)?);
    let root = request.root_id;
    let authorized_root = root.clone();
    let (principal, active) = api
        .store
        .transaction(move |db, _| directory::web::authorize(db, token, &authorized_root))
        .await?;
    let ticket = if active && gateway.host(&root).is_some() {
        gateway.issue(token, principal, root)?
    } else {
        WebTicket::HostOffline {
            mirror_path: mirror_path(&root),
        }
    };
    Ok(([(CACHE_CONTROL, "no-store")], Json(ticket)))
}

async fn websocket(State(api): State<Api>, mut request: Request) -> ApiResult<Response> {
    let gateway = gateway(&api);
    let mut handshake = axum::http::Request::builder()
        .method(request.method())
        .version(request.version());
    handshake
        .headers_mut()
        .expect("valid handshake")
        .clone_from(request.headers());
    let response = create_response(&handshake.body(()).expect("valid handshake"))
        .map_err(|_| Error::Invalid("invalid WebSocket upgrade"))?;
    let (ticket, handshake_permit) = gateway.consume_for_handshake(request.uri().query())?;
    let root = ticket.root.clone();
    let (principal, active) = api
        .store
        .transaction(move |db, _| directory::web::authorize(db, ticket.token, &root))
        .await?;
    if principal != ticket.principal {
        return Err(Error::WebTicket);
    }
    let tunnel = if let Some(host) = active.then(|| gateway.host(&ticket.root)).flatten() {
        let tunnel = gateway.open(&ticket.root, &host, principal).await?;
        if let Some(tunnel) = tunnel {
            let permit = gateway
                .bridges
                .clone()
                .try_acquire_owned()
                .map_err(|_| Error::Unavailable("WebSocket capacity reached"))?;
            Some((tunnel, host.stop, permit))
        } else {
            None
        }
    } else {
        None
    };
    let upgrade = hyper::upgrade::on(&mut request);
    let stop = gateway.stop.clone();
    let store = api.store.clone();
    gateway.tasks.spawn(async move {
        if let Some(Err(error)) = stop
            .run_until_cancelled(async {
                let config = WebSocketConfig::default()
                    .max_message_size(Some(2 * 1024 * 1024))
                    .max_frame_size(Some(2 * 1024 * 1024))
                    .max_write_buffer_size(2 * 1024 * 1024);
                let mut browser = WebSocketStream::from_raw_socket(
                    TokioIo::new(upgrade.await?),
                    Role::Server,
                    Some(config),
                )
                .await;
                let mut handshake_permit = Some(handshake_permit);
                let mut stream_closed = false;
                if let Some((host, host_stop, _permit)) = tunnel
                    && !host_stop.is_cancelled()
                {
                    drop(handshake_permit.take());
                    let bridged = host_stop
                        .run_until_cancelled(bridge(&mut browser, host))
                        .await;
                    if let Some(result) = bridged {
                        match result? {
                            BridgeEnd::Browser => return Ok(()),
                            BridgeEnd::Host(ended) => {
                                // The independent Host control connection may report
                                // shutdown just after the data connection ends.
                                stream_closed = timeout(HOST_CONTROL_GRACE, host_stop.cancelled())
                                    .await
                                    .is_err();
                                if let Err(error) = ended {
                                    tracing::debug!(%error, "Host web data stream ended");
                                }
                            }
                        }
                    }
                }
                let path = mirror_path(&ticket.root);
                let (control, reason) = if stream_closed {
                    (
                        WebControl::StreamClosed {
                            mirror_path: path,
                            ticket_path: WEB_TICKET_PATH.to_owned(),
                        },
                        "Host data stream closed",
                    )
                } else {
                    let active = store
                        .transaction(move |db, _| directory::web::host_active(db, &ticket.root))
                        .await?;
                    if active {
                        (
                            WebControl::HostOffline { mirror_path: path },
                            "Host offline",
                        )
                    } else {
                        (
                            WebControl::HostRevoked { mirror_path: path },
                            "Host revoked",
                        )
                    }
                };
                timeout(CLOSE_FLUSH_TIMEOUT, async {
                    browser
                        .send(Message::Text(serde_json::to_string(&control)?.into()))
                        .await?;
                    browser
                        .send(Message::Close(Some(CloseFrame {
                            code: CloseCode::Away,
                            reason: reason.into(),
                        })))
                        .await?;
                    while let Some(message) = browser.next().await {
                        if matches!(message?, Message::Close(_)) {
                            break;
                        }
                    }
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
                })
                .await?
            })
            .await
        {
            tracing::debug!(%error, "WebSocket tunnel closed");
        }
    });
    Ok(response.map(|_| Body::empty()).into_response())
}

enum BridgeEnd {
    Browser,
    Host(io::Result<()>),
}

async fn bridge(browser: &mut WebSocketStream<Tunnel>, host: Tunnel) -> crate::Result<BridgeEnd> {
    let (mut send, mut receive) = browser.split();
    let (mut reader, mut writer) = tokio::io::split(host);
    let to_host = async {
        while let Some(message) = receive.next().await {
            match message? {
                Message::Binary(data) => {
                    if let Err(error) = writer.write_all(&data).await {
                        return Ok(Some(BridgeEnd::Host(Err(error))));
                    }
                }
                Message::Ping(_) | Message::Pong(_) => {}
                Message::Close(_) => return Ok(None),
                _ => return Err("WebSocket requires binary messages".into()),
            }
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(Some(BridgeEnd::Browser))
    };
    let to_browser = async {
        let mut buffer = [0; 16 * 1024];
        loop {
            let bytes = match reader.read(&mut buffer).await {
                Ok(0) => return Ok(BridgeEnd::Host(Ok(()))),
                Ok(bytes) => bytes,
                Err(error) => return Ok(BridgeEnd::Host(Err(error))),
            };
            send.send(Message::Binary(buffer[..bytes].to_vec().into()))
                .await?;
        }
    };
    let end = tokio::select! {
        result = to_host => result?,
        result = to_browser => return result,
    };
    if end.is_none() {
        // Tungstenite queues the reply on read. Reunite the socket to flush it
        // without sending any binary frame left in the split sink.
        let browser = send.reunite(receive).expect("matching WebSocket halves");
        timeout(CLOSE_FLUSH_TIMEOUT, browser.flush()).await??;
    }
    Ok(end.unwrap_or(BridgeEnd::Browser))
}

async fn host_control(State(api): State<Api>, mut request: Request) -> ApiResult<Response> {
    let (token, response) = prepare_host_upgrade(request.headers())?;
    let store = api.store.clone();
    store
        .transaction(move |db, _| directory::host_root(db, token))
        .await?;
    let gateway = gateway(&api);
    let upgrade = hyper::upgrade::on(&mut request);
    let worker = gateway.clone();
    gateway.tasks.spawn(async move {
        if let Err(error) = worker.control(store, token, upgrade).await {
            tracing::debug!(%error, "Host web control stream closed");
        }
    });
    Ok(response)
}

async fn host_stream(
    State(api): State<Api>,
    Path(id): Path<Uuid>,
    mut request: Request,
) -> ApiResult<Response> {
    let (token, response) = prepare_host_upgrade(request.headers())?;
    let root = api
        .store
        .transaction(move |db, _| directory::host_root(db, token))
        .await?;
    let gateway = gateway(&api);
    let reply = {
        let mut pending = gateway.pending.lock().expect("stream offers");
        if pending.get(&id).is_none_or(|offer| offer.root != root) {
            return Err(Error::Forbidden);
        }
        pending.remove(&id).expect("checked stream offer").reply
    };
    let upgrade = hyper::upgrade::on(&mut request);
    let stop = gateway.stop.clone();
    gateway.tasks.spawn(async move {
        if let Some(Ok(tunnel)) = stop.run_until_cancelled(upgrade).await {
            let _ = reply.send(TokioIo::new(tunnel));
        }
    });
    Ok(response)
}

fn gateway(api: &Api) -> &Arc<Gateway> {
    api.web.as_ref().expect("installed Web Gateway routes")
}

fn prepare_host_upgrade(headers: &HeaderMap) -> ApiResult<(TokenHash, Response)> {
    let token = TokenHash::new(bearer(headers)?);
    if !headers
        .get(UPGRADE)
        .is_some_and(|value| value == WEB_HOST_UPGRADE)
        || !headers
            .get(CONNECTION)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value
                    .split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case("upgrade"))
            })
    {
        return Err(Error::Invalid("invalid Host stream upgrade"));
    }
    Ok((
        token,
        (
            StatusCode::SWITCHING_PROTOCOLS,
            [(CONNECTION, "upgrade"), (UPGRADE, WEB_HOST_UPGRADE)],
        )
            .into_response(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        TlsTrust,
        maka_server::{
            InviteRequest, InviteRole, MakaServer, MakaServerClient, MakaServerConfig,
            ServerUpdates, WebAsset,
        },
    };
    use maka_remote_pairing::DeviceIdentity;
    use std::num::NonZeroUsize;

    fn test_web_ui() -> (&'static [WebAsset], &'static [u8]) {
        static FIXTURE: std::sync::OnceLock<(Vec<WebAsset>, &'static [u8])> =
            std::sync::OnceLock::new();
        let (assets, wasm_gz) = FIXTURE.get_or_init(|| {
            use std::io::Write as _;
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            encoder.write_all(b"raw-wasm").unwrap();
            let wasm_gz: &'static [u8] = Box::leak(encoder.finish().unwrap().into_boxed_slice());
            let assets = vec![
                WebAsset {
                    path: "/index.html",
                    content_type: "text/html; charset=utf-8",
                    bytes: b"<!doctype html><html></html>",
                    gzipped: false,
                    immutable: false,
                },
                WebAsset {
                    path: "/nsh.test.wasm",
                    content_type: "application/wasm",
                    bytes: wasm_gz,
                    gzipped: true,
                    immutable: true,
                },
            ];
            (assets, wasm_gz)
        });
        (assets.as_slice(), wasm_gz)
    }

    #[tokio::test]
    async fn serve_asset_serves_gzip_zero_copy_and_decompresses_for_identity_clients() {
        let (assets, wasm_gz) = test_web_ui();
        let req = |method: Method, path: &'static str, accept: Option<&'static str>| async move {
            let mut builder = Request::builder().method(method).uri(path);
            if let Some(value) = accept {
                builder = builder.header(header::ACCEPT_ENCODING, value);
            }
            serve_asset(assets, builder.body(Body::empty()).unwrap()).await
        };

        let gz = req(Method::GET, "/nsh.test.wasm", Some("gzip, deflate, br")).await;
        assert_eq!(gz.status(), StatusCode::OK);
        assert_eq!(gz.headers()[header::CONTENT_TYPE], "application/wasm");
        assert_eq!(gz.headers()[header::CONTENT_ENCODING], "gzip");
        assert_eq!(gz.headers()[header::VARY], "Accept-Encoding");
        assert!(
            gz.headers()[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
                .contains("'wasm-unsafe-eval'")
        );
        let gz_bytes = axum::body::to_bytes(gz.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(gz_bytes.as_ref(), wasm_gz);

        let raw = req(Method::GET, "/nsh.test.wasm", None).await;
        assert_eq!(raw.status(), StatusCode::OK);
        assert!(raw.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(raw.headers()[header::VARY], "Accept-Encoding");
        let raw_bytes = axum::body::to_bytes(raw.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(raw_bytes.as_ref(), b"raw-wasm");

        let rejected = req(Method::GET, "/nsh.test.wasm", Some("gzip;q=0")).await;
        assert_eq!(rejected.status(), StatusCode::OK);
        assert!(rejected.headers().get(header::CONTENT_ENCODING).is_none());
        let rejected_bytes = axum::body::to_bytes(rejected.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(rejected_bytes.as_ref(), b"raw-wasm");

        let index = req(Method::GET, "/index.html", Some("gzip")).await;
        assert!(index.headers().get(header::CONTENT_ENCODING).is_none());
        assert!(index.headers().get(header::VARY).is_none());

        let head = req(Method::HEAD, "/nsh.test.wasm", Some("gzip")).await;
        assert_eq!(head.headers()[header::CONTENT_ENCODING], "gzip");
        let head_bytes = axum::body::to_bytes(head.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(head_bytes.is_empty());
    }

    #[test]
    fn web_csp_allows_only_required_workbench_network_sources() {
        let connect = WEB_CSP
            .split("connect-src ")
            .nth(1)
            .and_then(|rest| rest.split(';').next())
            .unwrap();
        let sources: Vec<&str> = connect.split_whitespace().collect();
        assert_eq!(
            sources,
            [
                "'self'",
                "ws:",
                "wss:",
                "https://api.github.com",
                "https://raw.githubusercontent.com",
            ]
        );
        assert!(!WEB_CSP.contains("*"));
    }

    #[test]
    fn cors_eligible_path_includes_community_release() {
        assert!(cors_eligible_path(community::PATH));
        assert!(cors_eligible_path(WEB_TICKET_PATH));
        assert!(cors_eligible_path("/api/v1/mirror/session"));
        assert!(!cors_eligible_path("/api/v1/unlisted"));
    }

    #[test]
    fn cors_origin_matches_only_single_explicit_allowlist_entry() {
        let gateway = Gateway::new(
            vec!["https://console.example.test".into()],
            WebGatewayLimits::default(),
            128,
            CancellationToken::new(),
        )
        .unwrap();

        let mut allowed = HeaderMap::new();
        allowed.insert(
            ORIGIN,
            HeaderValue::from_static("https://console.example.test"),
        );
        assert_eq!(
            gateway.cors_origin(&allowed),
            Some(&HeaderValue::from_static("https://console.example.test"))
        );

        let mut duplicate = allowed.clone();
        duplicate.append(
            ORIGIN,
            HeaderValue::from_static("https://console.example.test"),
        );
        assert_eq!(gateway.cors_origin(&duplicate), None);

        let mut unlisted = HeaderMap::new();
        unlisted.insert(ORIGIN, HeaderValue::from_static("https://evil.example"));
        assert_eq!(gateway.cors_origin(&unlisted), None);
        assert_eq!(gateway.cors_origin(&HeaderMap::new()), None);
    }

    #[tokio::test]
    async fn web_gateway_allows_direct_and_proxied_origins_without_cors_reflection() {
        let staged = Arc::new(tokio::sync::Notify::new());
        let release = staged.clone();
        let dir = tempfile::tempdir().unwrap();
        let (server, ready) = MakaServer::bind(MakaServerConfig {
            state_dir: dir.path().to_path_buf(),
            relay_http: Some(([127, 0, 0, 1], 0).into()),
            relay_https: None,
            quic: None,
            api_http: Some(([127, 0, 0, 1], 0).into()),
            api_https: None,
            advertise_host: None,
            extra_advertise_hosts: Vec::new(),
            credentials: None,
            publish_pin: false,
            relay_auth_token: None,
            admin_token: Some("a".repeat(64)),
            notify_webhook: None,
            limits: Default::default(),
            web_origins: Vec::new(),
            web_limits: WebGatewayLimits {
                handshakes: NonZeroUsize::new(1).unwrap(),
                ..Default::default()
            },
            web_ui: Some(test_web_ui().0),
            version: "1.0.0".into(),
            updates: ServerUpdates::Standalone {
                check: || Box::pin(async { Ok(Some("1.1.0".into())) }),
                apply: Ok(Box::new(move |_| {
                    let release = release.clone();
                    Box::pin(async move {
                        release.notified().await;
                        Ok(Box::pin(async { Ok(()) }) as crate::maka_server::CommitServerUpdate)
                    })
                })),
            },
            allow_insecure_http: false,
        })
        .await
        .unwrap();

        let invite = server
            .inviter()
            .create_invite(InviteRequest {
                role: InviteRole::Host,
                label: None,
                ttl_secs: 60,
                max_uses: 1,
                control: false,
            })
            .await
            .unwrap();
        let root_id = "e".repeat(64);
        let client = MakaServerClient::new(&ready.server_url, TlsTrust::System).unwrap();
        let host = client
            .join_host(
                &invite.token,
                &DeviceIdentity::generate().unwrap(),
                root_id.parse().unwrap(),
                "Host".into(),
            )
            .await
            .unwrap();

        let http = reqwest::Client::new();
        let admin = "a".repeat(64);
        let base = ready.server_url.trim_end_matches('/');
        let info = http
            .get(format!("{base}/api/v1/whoami"))
            .bearer_auth(&admin)
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        assert_eq!(
            info["server"],
            serde_json::json!({"version":"1.0.0","mode":"standalone"})
        );
        let url = format!("{base}/api/v1/server/update");
        let check = || http.post(&url).json(&serde_json::json!({"kind":"check"}));
        assert_eq!(
            check().send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            check()
                .bearer_auth(host.host_token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        let status = check()
            .bearer_auth(&admin)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        let instance = status["instanceId"].as_str().unwrap();
        assert_eq!(
            status,
            serde_json::json!({
                "instanceId": instance, "version":"1.0.0", "mode":"standalone",
                "canInstall":true, "availableVersion":"1.1.0", "phase":"idle", "lastError":null
            })
        );
        let apply = |token: &str, id: &str, version: &str| {
            http.post(&url)
                .bearer_auth(token)
                .json(&serde_json::json!({"kind":"apply","instanceId":id,"version":version}))
        };
        for (id, version) in [("other", "1.1.0"), (instance, "1.0.1")] {
            assert_eq!(
                apply(&admin, id, version).send().await.unwrap().status(),
                StatusCode::CONFLICT
            );
        }
        let control_identity = DeviceIdentity::generate().unwrap();
        let device_identity = DeviceIdentity::generate().unwrap();
        for control in [false, true] {
            let invite = server
                .inviter()
                .create_invite(InviteRequest {
                    role: InviteRole::Device,
                    label: None,
                    ttl_secs: 60,
                    max_uses: 1,
                    control,
                })
                .await
                .unwrap();
            let device = client
                .join_device(
                    &invite.token,
                    if control {
                        &control_identity
                    } else {
                        &device_identity
                    },
                    "Device".into(),
                )
                .await
                .unwrap();
            let token = &device.device_token;
            let status = check()
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<serde_json::Value>()
                .await
                .unwrap();
            assert_eq!(status["canInstall"], control);
            let response = apply(token, instance, "1.1.0").send().await.unwrap();
            if control {
                assert_eq!(
                    response.json::<serde_json::Value>().await.unwrap()["phase"],
                    "updating"
                );
            } else {
                assert_eq!(response.status(), StatusCode::FORBIDDEN);
            }
        }
        assert_eq!(
            apply(&admin, instance, "1.1.0")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        http.post(format!("{base}/api/v1/devices/revoke"))
            .bearer_auth(&admin)
            .json(&serde_json::json!({"peerId":control_identity.public_key().to_string()}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        staged.notify_one();
        timeout(Duration::from_secs(5), async {
            loop {
                let state = http
                    .post(&url)
                    .bearer_auth(&admin)
                    .json(&serde_json::json!({"kind":"status"}))
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .json::<serde_json::Value>()
                    .await
                    .unwrap();
                if state["phase"] != "updating" {
                    assert_eq!(state["phase"], "failed");
                    assert!(state["lastError"].is_string());
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let ticket_url = format!("{base}/api/v1/web/ticket");
        let ws_url = format!("{base}/api/v1/web/ws");

        // LAN direct access and TLS-terminating / host-rewriting reverse proxies succeed on
        // /api/v1/web/ticket with a valid Bearer credential without needing --web-origin.
        for origin in [
            "http://192.168.124.8:3341",
            "https://maka.reverse-proxy.example",
        ] {
            let response = http
                .post(&ticket_url)
                .header(ORIGIN, origin)
                .bearer_auth(&admin)
                .json(&serde_json::json!({ "rootId": root_id }))
                .send()
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "origin {origin} should be allowed for Bearer-authenticated ticket issuance"
            );
            assert!(
                response
                    .headers()
                    .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                    .is_none(),
                "unlisted origin {origin} must never receive Access-Control-Allow-Origin"
            );
        }

        // Cross-origin preflight from an unlisted origin must not receive CORS permission.
        let preflight = http
            .request(Method::OPTIONS, &ticket_url)
            .header(ORIGIN, "https://evil.example")
            .header("access-control-request-method", "POST")
            .header(
                "access-control-request-headers",
                "authorization, content-type",
            )
            .send()
            .await
            .unwrap();
        assert!(
            preflight
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none()
        );

        // Unauthenticated cross-origin WebSocket upgrades are rejected before acquiring a
        // handshake permit, so exhausting the handshake semaphore still yields 401.
        let held_permit = server
            .api
            .web
            .as_ref()
            .unwrap()
            .handshakes
            .clone()
            .try_acquire_owned()
            .unwrap();
        let ws_unauth = http
            .get(format!("{ws_url}?ticket={}", "0".repeat(64)))
            .header(ORIGIN, "https://evil.example")
            .header(CONNECTION, "Upgrade")
            .header(UPGRADE, "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
            .send()
            .await
            .unwrap();
        assert_eq!(ws_unauth.status(), StatusCode::UNAUTHORIZED);
        drop(held_permit);

        server.shutdown().await.unwrap();
    }
}
