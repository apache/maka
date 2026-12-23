use std::{
    io::ErrorKind,
    net::TcpStream,
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread,
    time::{Duration, Instant},
};

use tungstenite::{Message, WebSocket, protocol::WebSocketConfig, stream::MaybeTlsStream};

use crate::protocol::{
    BundleFormat, ClientMessage, HostPlatform, LogLevel, MAX_MESSAGE_SIZE, PROTOCOL_VERSION,
    RunningBuild, ServerMessage, StepOutcome, TestStep,
};

/// Something the dev server told the host. Hosts ignore events they do not
/// know (`_ => {}`), so the server can add events for some hosts only.
#[derive(Debug)]
#[non_exhaustive]
pub enum DevEvent {
    /// Connected (or reconnected) to the server.
    Connected,
    /// Lost the connection; the client keeps retrying.
    Disconnected,
    /// The server runs a test session: keep the model of the app test
    /// steps need, from the first bundle on. Comes before the bundle.
    Testing,
    /// The server's development session takes steps from `nsh test
    /// --attach`, and the host said it takes them ([`HostInfo::attach`]):
    /// keep the model of the app those steps need, from the first bundle
    /// on, without changing how the app runs. Comes before the bundle.
    Attachable,
    /// A step of the test: answer it with [`DevClient::step_done`] and its
    /// id.
    Step {
        /// Its id.
        id: u64,
        /// What to do.
        step: TestStep,
    },
    /// What a test session's app starts with
    /// ([`crate::protocol::ServerMessage::TestSetup`]): the storage it
    /// finds. Its requests go to the test ([`DevClient::fetch`]).
    TestSetup {
        /// The storage's entries.
        storage: Vec<(String, String)>,
        /// Trace the app: log each commit's timings and send each batch
        /// ([`DevClient::trace`]).
        trace: bool,
        /// What the test fixes of the app's environment, and its clipboard.
        environment: crate::protocol::TestEnvironment,
    },
    /// The test's answer to request `id` ([`DevClient::fetch`]): one
    /// event of it.
    Fetch {
        /// The request's id.
        id: u64,
        /// The event.
        reply: crate::protocol::FetchReply,
    },
    /// Run the host's own Rust root (see [`crate::protocol::ServerMessage::Root`]).
    Root,
    /// A rebuild started.
    Building,
    /// A build is ready and the host asks before applying it
    /// ([`HostInfo::reload_prompt`]): show the developer an update prompt,
    /// and call [`DevClient::reload`] when they choose to reload. The
    /// client keeps the updates until then, the latest build of several;
    /// when the app's Rust code changed, the server starts the session
    /// again instead. Comes again for each later build while one waits.
    UpdateReady,
    /// The build failed.
    BuildFailed(String),
    /// The host cannot run the app (see [`ServerMessage::CannotRun`]): no
    /// bundle comes until one needs only the UI sets it serves.
    CannotRun {
        /// The UI sets the app imports that the host does not serve.
        missing: Vec<String>,
        /// What to show the developer.
        message: String,
    },
    /// A hot update for hosts running bundle `base` (see
    /// [`ServerMessage::Patch`]); the bundle of `version` follows.
    Patch {
        /// The server run the build numbers are of
        /// ([`ServerMessage::Hello`]).
        session: u64,
        /// Build number after the update.
        version: u64,
        /// Build number the update applies to.
        base: u64,
        /// The update script.
        code: String,
        /// Its source map (JSON).
        source_map: Option<String>,
    },
    /// A new bundle.
    Bundle {
        /// The server run the build number is of.
        session: u64,
        /// Build number.
        version: u64,
        /// Payload format.
        format: BundleFormat,
        /// Payload.
        bytes: Vec<u8>,
        /// Source map (JSON), when the server has one.
        source_map: Option<String>,
        /// What the app declares it may reach (JSON), if it declares it.
        capabilities: Option<String>,
        /// The app's id (`nsh.json` `"id"`): give it to the bundle
        /// (`Bundle::with_app_id`), as it names where the app keeps its data.
        app_id: Option<String>,
        /// Checked URL scheme claims; an empty vector revokes earlier claims.
        url_schemes: Vec<String>,
        /// The main window's launch-time options (`nsh.json` `"window"`,
        /// JSON): give them to the bundle (`Bundle::with_main_window`).
        window: Option<String>,
        /// The app's lifecycle (`nsh.json` `"application"`, JSON): give it
        /// to the bundle (`Bundle::with_application`).
        application: Option<String>,
        /// The VM limits to run it with (`nsh run --limits`, see
        /// [`ServerMessage::Bundle`]): `nsh_core::js::Limits::development`
        /// reads them; `None` is none.
        limits: Option<String>,
        /// The extension packages to run on top of the app
        /// (`nsh run --extension`): the engine's installed extensions in
        /// this run, each module named `ext/<id>.js`.
        extensions: Vec<crate::protocol::DevExtension>,
    },
}

/// What a host tells the dev server about itself. Hosts in other crates
/// start from [`HostInfo::new`] and assign the fields they know, so a field
/// added later does not break them.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct HostInfo {
    /// Human-readable device name, shown in the developer's terminal.
    pub device: String,
    /// What kind of host it is.
    pub platform: HostPlatform,
    /// The bytecode format its engine loads (`BYTECODE_VERSION`).
    pub bytecode_version: String,
    /// The specifiers of the UI sets it serves (an app's
    /// own): the server sends no bundle that imports others.
    pub ui_sets: Vec<String>,
    /// It takes test steps ([`DevEvent::Step`]).
    pub tests: bool,
    /// It takes steps in a development session too, from `nsh test
    /// --attach` ([`DevEvent::Attachable`]).
    pub attach: bool,
    /// It asks the developer before applying a build
    /// ([`DevEvent::UpdateReady`]): the client keeps each build after the
    /// first until [`DevClient::reload`]. A test session's builds, a
    /// session's run with `nsh run --auto-reload` ([`ServerMessage::Hello`]'s
    /// `auto_reload`), and the
    /// ones before an attached session's steps, apply as they come.
    pub reload_prompt: bool,
}

impl HostInfo {
    /// A host of `platform` with nothing else said: no device name, no
    /// bytecode version, no UI sets, and it takes no steps.
    pub fn new(platform: HostPlatform) -> Self {
        HostInfo {
            device: String::new(),
            platform,
            bytecode_version: String::new(),
            ui_sets: Vec::new(),
            tests: false,
            attach: false,
            reload_prompt: false,
        }
    }
}

/// Connects a dev host to a dev server, reconnecting until dropped, and
/// forwards log lines to it.
pub struct DevClient {
    logs: SyncSender<ClientMessage>,
    /// Steps' outcomes, which are never dropped.
    replies: mpsc::Sender<ClientMessage>,
    /// The developer's requests to apply the kept build.
    reloads: mpsc::Sender<()>,
}

/// How long a read may block before pending log lines are flushed.
const POLL: Duration = Duration::from_millis(15);
/// Log lines queued while the socket is busy or down; older ones are dropped.
const LOG_QUEUE: usize = 1024;

impl DevClient {
    /// Starts the client thread. `on_event` runs on that thread.
    pub fn start(
        url: String,
        host: HostInfo,
        mut on_event: impl FnMut(DevEvent) + Send + 'static,
    ) -> std::io::Result<DevClient> {
        let (logs, log_rx) = mpsc::sync_channel(LOG_QUEUE);
        let (replies, reply_rx) = mpsc::channel();
        let (reloads, reload_rx) = mpsc::channel();
        let mut hello = ClientMessage::Hello {
            protocol: PROTOCOL_VERSION,
            bytecode_version: host.bytecode_version,
            device: host.device,
            platform: Some(host.platform),
            ui_sets: Some(host.ui_sets),
            tests: host.tests,
            attach: host.attach,
            running: None,
            reload_prompt: host.reload_prompt,
        };
        // The build the app reached, across reconnects. Hosts check each
        // patch's base themselves, so a patch the app could not apply only
        // makes the server's catch-up patches fall through to the bundle.
        let mut running: Option<RunningBuild> = None;
        let attach = host.attach;
        let reload_prompt = host.reload_prompt;
        thread::Builder::new()
            .name("nsh-dev-client".into())
            .spawn(move || {
                let mut backoff = MIN_BACKOFF;
                // The last connection error reported, so a persistent one
                // (a frame over the size limit) is not repeated each retry.
                let mut reported: Option<String> = None;
                loop {
                    // Dropped while disconnected: stop retrying.
                    if let Err(TryRecvError::Disconnected) = log_rx.try_recv() {
                        return;
                    }
                    // The server sends a message in one frame: take frames
                    // as large as the messages it sends (a test's pasted
                    // files), not tungstenite's smaller default frame.
                    let config = WebSocketConfig::default()
                        .max_message_size(Some(MAX_MESSAGE_SIZE))
                        .max_frame_size(Some(MAX_MESSAGE_SIZE));
                    match tungstenite::client::connect_with_config(url.as_str(), Some(config), 3) {
                        Ok((socket, _)) => {
                            on_event(DevEvent::Connected);
                            if let ClientMessage::Hello { running: said, .. } = &mut hello {
                                *said = running;
                            }
                            let started = Instant::now();
                            let reached = running;
                            let end = session(
                                socket,
                                &hello,
                                &log_rx,
                                &reply_rx,
                                &reload_rx,
                                &mut running,
                                attach,
                                reload_prompt,
                                &mut on_event,
                            );
                            let error = match end {
                                Err(SessionEnd::Shutdown) => return,
                                Err(SessionEnd::Disconnected(error)) => error,
                                Ok(()) => None,
                            };
                            on_event(DevEvent::Disconnected);
                            // Only a session that got somewhere (a build
                            // arrived, or it lasted) resets the backoff: one
                            // the server ends right away, as with a frame
                            // over the size limit, must not retry at 10 Hz.
                            let progressed = running != reached || started.elapsed() >= STABLE;
                            if progressed {
                                backoff = MIN_BACKOFF;
                                reported = None;
                            } else {
                                backoff = next_backoff(backoff);
                            }
                            if let Some(error) = error
                                && reported.as_deref() != Some(error.as_str())
                            {
                                log::warn!("dev server connection error: {error}");
                                reported = Some(error);
                            }
                        }
                        Err(_) => backoff = next_backoff(backoff),
                    }
                    thread::sleep(backoff);
                }
            })?;
        Ok(DevClient {
            logs,
            replies,
            reloads,
        })
    }

    /// Applies the build the client keeps ([`DevEvent::UpdateReady`]): its
    /// hot updates when they apply to what the app runs, else its bundle;
    /// after a change to the app's Rust code, asks the server to start the
    /// session again. Nothing when no build waits.
    pub fn reload(&self) {
        let _ = self.reloads.send(());
    }

    /// Forwards the app's request `id` to the test, which answers with
    /// [`DevEvent::Fetch`]es of that id (a test session's).
    pub fn fetch(&self, id: u64, request: crate::protocol::WireRequest) {
        let _ = self.replies.send(ClientMessage::Fetch { id, request });
    }

    /// The app no longer wants the answer to request `id`.
    pub fn fetch_cancel(&self, id: u64) {
        let _ = self.replies.send(ClientMessage::FetchCancel { id });
    }

    /// Sends the mount items of a batch the traced app applied, a line
    /// each ([`DevEvent::TestSetup`]), in order with the steps' outcomes.
    pub fn trace(&self, items: Vec<String>) {
        let _ = self.replies.send(ClientMessage::Trace { items });
    }

    /// Sends the outcome of the step `id` ([`DevEvent::Step`]).
    pub fn step_done(&self, id: u64, outcome: StepOutcome) {
        let _ = self.replies.send(ClientMessage::StepDone { id, outcome });
    }

    /// Queues a log line for the server. Never blocks; drops on overflow.
    pub fn log(&self, level: LogLevel, target: &str, message: &str) {
        let _ = self.logs.try_send(ClientMessage::Log {
            level,
            target: target.to_owned(),
            message: message.to_owned(),
        });
    }
}

/// The first delay before reconnecting.
const MIN_BACKOFF: Duration = Duration::from_millis(100);
/// The longest delay between reconnects.
const MAX_BACKOFF: Duration = Duration::from_secs(2);
/// How long a session must last to count as working when no build arrived.
const STABLE: Duration = Duration::from_secs(5);

fn next_backoff(backoff: Duration) -> Duration {
    (backoff * 2).min(MAX_BACKOFF)
}

enum SessionEnd {
    /// The connection ended, with the error that ended it, if any.
    Disconnected(Option<String>),
    /// The `DevClient` was dropped.
    Shutdown,
}

/// What a host that asks before reloading has not applied yet
/// ([`DevEvent::UpdateReady`]).
#[derive(Default)]
struct Held {
    /// Hot updates forming a continuous chain from the running build.
    patches: Vec<DevEvent>,
    /// The latest bundle, for an app the updates do not reach.
    bundle: Option<DevEvent>,
    /// The app's Rust code changed: the server starts again on reload.
    restart: bool,
}

impl Held {
    fn is_empty(&self) -> bool {
        self.patches.is_empty() && self.bundle.is_none() && !self.restart
    }

    fn clear(&mut self) {
        self.patches.clear();
        self.bundle = None;
        self.restart = false;
    }

    /// The build `self.patches` reaches when applied to `running`, or `None`
    /// once a full-reload bundle broke the patch chain.
    fn patch_tip(&self, running: Option<RunningBuild>) -> Option<RunningBuild> {
        match self.patches.last() {
            Some(DevEvent::Patch {
                session, version, ..
            }) => Some(RunningBuild {
                session: *session,
                version: *version,
            }),
            _ if self.bundle.is_none() => running,
            _ => None,
        }
    }

    /// Keeps a hot update when it continues the chain from `running`.
    fn push_patch(&mut self, patch: DevEvent, running: Option<RunningBuild>) {
        let DevEvent::Patch { session, base, .. } = &patch else {
            return;
        };
        let from = RunningBuild {
            session: *session,
            version: *base,
        };
        if self.patch_tip(running) == Some(from) {
            self.patches.push(patch);
            // Any earlier held bundle predates this update; the bundle for
            // this build follows unless its bytecode fails to compile.
            self.bundle = None;
        }
    }

    /// Keeps `bundle` as the latest waiting build, dropping any patches that
    /// do not reach it.
    fn set_bundle(&mut self, bundle: DevEvent) {
        let DevEvent::Bundle {
            session, version, ..
        } = &bundle
        else {
            return;
        };
        let target = RunningBuild {
            session: *session,
            version: *version,
        };
        let reaches = matches!(
            self.patches.last(),
            Some(DevEvent::Patch {
                session: ps,
                version: pv,
                ..
            }) if RunningBuild {
                session: *ps,
                version: *pv,
            } == target
        );
        if !reaches {
            self.patches.clear();
        }
        self.bundle = Some(bundle);
    }
}

/// Hands a patch or bundle to the host, tracking the build the app reaches.
fn deliver(
    event: DevEvent,
    running: &mut Option<RunningBuild>,
    on_event: &mut impl FnMut(DevEvent),
) {
    match &event {
        DevEvent::Patch {
            session,
            version,
            base,
            ..
        } => {
            let from = RunningBuild {
                session: *session,
                version: *base,
            };
            if *running == Some(from) {
                *running = Some(RunningBuild {
                    session: *session,
                    version: *version,
                });
            }
        }
        DevEvent::Bundle {
            session, version, ..
        } => {
            *running = Some(RunningBuild {
                session: *session,
                version: *version,
            });
        }
        _ => {}
    }
    on_event(event);
}

/// Applies what `held` keeps: its hot updates, then its latest bundle,
/// which the host skips when the updates reached it.
fn apply_held(
    held: &mut Held,
    running: &mut Option<RunningBuild>,
    on_event: &mut impl FnMut(DevEvent),
) {
    for patch in held.patches.drain(..) {
        deliver(patch, running, on_event);
    }
    if let Some(bundle) = held.bundle.take() {
        deliver(bundle, running, on_event);
    }
}

#[allow(clippy::too_many_arguments)]
fn session(
    mut socket: WebSocket<MaybeTlsStream<TcpStream>>,
    hello: &ClientMessage,
    logs: &Receiver<ClientMessage>,
    replies: &Receiver<ClientMessage>,
    reloads: &Receiver<()>,
    running: &mut Option<RunningBuild>,
    attach: bool,
    reload_prompt: bool,
    on_event: &mut impl FnMut(DevEvent),
) -> Result<(), SessionEnd> {
    if let MaybeTlsStream::Plain(stream) = socket.get_mut() {
        let _ = stream.set_read_timeout(Some(POLL));
        let _ = stream.set_nodelay(true);
    }
    send(&mut socket, hello)?;
    /// A bundle or patch announced by a text frame, waiting for its binary
    /// frames.
    struct Pending {
        version: u64,
        /// `Some(base)` for a patch.
        base: Option<u64>,
        format: BundleFormat,
        source_map: bool,
        capabilities: Option<String>,
        app_id: Option<String>,
        url_schemes: Vec<String>,
        window: Option<String>,
        application: Option<String>,
        limits: Option<String>,
        extensions: Vec<crate::protocol::DevExtension>,
        bytes: Option<Vec<u8>>,
    }
    let mut pending: Option<Pending> = None;
    let mut server_session = 0;
    // A test session, or one run with `--auto-reload`, applies each build
    // as it comes.
    let mut asks = reload_prompt;
    let mut held = Held::default();
    // Requests from before this connection apply to nothing it holds.
    while reloads.try_recv().is_ok() {}
    loop {
        while reloads.try_recv().is_ok() {
            if held.restart {
                held.clear();
                send(&mut socket, &ClientMessage::Reload)?;
            } else {
                apply_held(&mut held, running, on_event);
            }
        }
        loop {
            match logs.try_recv() {
                Ok(msg) => send(&mut socket, &msg)?,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Err(SessionEnd::Shutdown),
            }
        }
        while let Ok(msg) = replies.try_recv() {
            send(&mut socket, &msg)?;
        }
        let msg = match socket.read() {
            Ok(msg) => msg,
            Err(tungstenite::Error::Io(err))
                if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                continue;
            }
            Err(err) => return Err(SessionEnd::Disconnected(Some(err.to_string()))),
        };
        match msg {
            Message::Text(text) => match serde_json::from_str::<ServerMessage>(&text) {
                Ok(ServerMessage::Hello {
                    session,
                    test,
                    attach: attachable,
                    auto_reload,
                    ..
                }) => {
                    if server_session != session {
                        held.clear();
                    }
                    server_session = session;
                    // The developer asked for every build as it comes.
                    if auto_reload {
                        asks = false;
                    }
                    if test {
                        asks = false;
                        on_event(DevEvent::Testing);
                    } else if attachable && attach {
                        on_event(DevEvent::Attachable);
                    }
                }
                Ok(ServerMessage::Step { id, step }) => {
                    // An attached session's step sees the latest build.
                    apply_held(&mut held, running, on_event);
                    on_event(DevEvent::Step { id, step })
                }
                Ok(ServerMessage::TestSetup {
                    storage,
                    trace,
                    environment,
                }) => on_event(DevEvent::TestSetup {
                    storage,
                    trace,
                    environment,
                }),
                Ok(ServerMessage::Fetch { id, reply }) => on_event(DevEvent::Fetch { id, reply }),
                Ok(ServerMessage::Root) => {
                    *running = None;
                    held.clear();
                    on_event(DevEvent::Root)
                }
                // The update prompt stays while a build waits.
                Ok(ServerMessage::Building) if !held.is_empty() => {}
                Ok(ServerMessage::Building) => on_event(DevEvent::Building),
                Ok(ServerMessage::BuildFailed { message }) => {
                    on_event(DevEvent::BuildFailed(message));
                    // The build before it still waits.
                    if !held.is_empty() {
                        on_event(DevEvent::UpdateReady);
                    }
                }
                Ok(ServerMessage::RestartReady) => {
                    if asks {
                        held.restart = true;
                        on_event(DevEvent::UpdateReady);
                    }
                }
                Ok(ServerMessage::CannotRun { missing, message }) => {
                    on_event(DevEvent::CannotRun { missing, message })
                }
                Ok(ServerMessage::Bundle {
                    version,
                    format,
                    source_map,
                    capabilities,
                    app_id,
                    url_schemes,
                    window,
                    application,
                    limits,
                    extensions,
                }) => {
                    pending = Some(Pending {
                        version,
                        base: None,
                        format,
                        source_map,
                        capabilities,
                        app_id,
                        url_schemes,
                        window,
                        application,
                        limits,
                        extensions,
                        bytes: None,
                    })
                }
                Ok(ServerMessage::Patch {
                    version,
                    base,
                    source_map,
                }) => {
                    pending = Some(Pending {
                        version,
                        base: Some(base),
                        format: BundleFormat::Source,
                        source_map,
                        capabilities: None,
                        app_id: None,
                        url_schemes: Vec::new(),
                        window: None,
                        application: None,
                        limits: None,
                        extensions: Vec::new(),
                        bytes: None,
                    })
                }
                Err(err) => log::warn!("dev server sent an invalid message: {err}"),
            },
            Message::Binary(frame) => {
                let Some(mut p) = pending.take() else {
                    continue;
                };
                let (bytes, source_map) = match p.bytes.take() {
                    // Payload first; wait for the map if one was announced.
                    None if p.source_map => {
                        p.bytes = Some(frame.to_vec());
                        pending = Some(p);
                        continue;
                    }
                    None => (frame.to_vec(), None),
                    Some(bytes) => (bytes, String::from_utf8(frame.to_vec()).ok()),
                };
                let event = match p.base {
                    Some(base) => match String::from_utf8(bytes) {
                        Ok(code) => DevEvent::Patch {
                            session: server_session,
                            version: p.version,
                            base,
                            code,
                            source_map,
                        },
                        Err(_) => {
                            log::warn!("dev server sent a non-UTF-8 patch");
                            continue;
                        }
                    },
                    None => DevEvent::Bundle {
                        session: server_session,
                        version: p.version,
                        format: p.format,
                        bytes,
                        source_map,
                        capabilities: p.capabilities,
                        app_id: p.app_id,
                        url_schemes: p.url_schemes,
                        window: p.window,
                        application: p.application,
                        limits: p.limits,
                        extensions: p.extensions,
                    },
                };
                // The first build runs as it comes; later ones wait for
                // the developer, when the host asks.
                let reached = matches!(
                    &event,
                    DevEvent::Bundle { session, version, .. }
                        if *running == Some(RunningBuild { session: *session, version: *version })
                );
                if !asks || running.is_none() || reached {
                    deliver(event, running, on_event);
                    continue;
                }
                match event {
                    DevEvent::Patch { .. } => held.push_patch(event, *running),
                    DevEvent::Bundle { .. } => {
                        held.set_bundle(event);
                        on_event(DevEvent::UpdateReady);
                    }
                    _ => {}
                }
            }
            Message::Close(_) => return Err(SessionEnd::Disconnected(None)),
            _ => {}
        }
    }
}

fn send(
    socket: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    msg: &ClientMessage,
) -> Result<(), SessionEnd> {
    let text = serde_json::to_string(msg).expect("serializable");
    socket
        .send(Message::Text(text.into()))
        .map_err(|err| SessionEnd::Disconnected(Some(err.to_string())))
}
