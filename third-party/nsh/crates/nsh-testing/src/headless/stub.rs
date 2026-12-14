//! A stand-in for a device's network in tests: a network that answers
//! from a list ([`StubNetwork`]), and one that keeps what it is asked
//! ([`RecordingNetwork`]). Storage's is [`crate::MemoryStorage`].

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use nsh_core::time::Instant;
use nsh_engine::{
    Clock, FetchEvent, FetchEvents, FetchTask, HttpBody, HttpHead, HttpRequest, Network,
};
use regex::Regex;

/// A response [`StubNetwork`] gives.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct StubResponse {
    /// The status code.
    pub status: u16,
    /// Header names and values.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Vec<u8>,
    /// The request fails with this instead (no response: offline, a reset
    /// connection).
    pub error: Option<String>,
    /// How long the response takes.
    pub delay: Duration,
    /// Later parts of the body, sent after `body`: each its time after the
    /// one before (on the network's clock), then its bytes.
    pub parts: Vec<(Duration, Vec<u8>)>,
    /// The body does not end after its last part: the response stays open
    /// until the request is cancelled, or dropped with its app.
    pub open: bool,
}

/// Gives the response to a request ([`StubRoute::Handler`]): `reply` takes
/// it, now or later, from any thread.
pub type StubHandler = Arc<dyn Fn(HttpRequest, StubReply) + Send + Sync>;

/// Takes the response a [`StubHandler`] gives.
pub struct StubReply(Box<dyn FnOnce(StubResponse) + Send>);

impl StubReply {
    /// Answers the request with `response`.
    pub fn send(self, response: StubResponse) {
        (self.0)(response);
    }
}

/// What [`StubNetwork`] answers the requests a route matches with.
#[derive(Clone)]
pub enum StubRoute {
    /// This response.
    Response(StubResponse),
    /// What the handler gives.
    Handler(StubHandler),
}

impl From<StubResponse> for StubRoute {
    fn from(response: StubResponse) -> Self {
        StubRoute::Response(response)
    }
}

impl std::fmt::Debug for StubRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StubRoute::Response(response) => f.debug_tuple("Response").field(response).finish(),
            StubRoute::Handler(_) => f.write_str("Handler"),
        }
    }
}

/// The URLs a route matches: one, or (with `*`) a glob.
#[derive(Debug)]
pub(crate) enum Url {
    Exact(String),
    Glob(Regex),
}

impl Url {
    pub(crate) fn of(pattern: &str) -> Url {
        if !pattern.contains('*') {
            return Url::Exact(pattern.to_owned());
        }
        let parts: Vec<String> = pattern.split('*').map(regex::escape).collect();
        let re = Regex::new(&format!("^{}$", parts.join(".*"))).expect("an escaped glob");
        Url::Glob(re)
    }

    pub(crate) fn matches(&self, url: &str) -> bool {
        match self {
            Url::Exact(want) => want == url,
            Url::Glob(re) => re.is_match(url),
        }
    }
}

/// `fetch` that answers from a list of routes, by method and URL (the
/// first that matches); a request none matches fails, so a test never
/// reaches the network unasked.
#[derive(Debug, Default)]
pub struct StubNetwork {
    routes: Vec<(String, Url, StubRoute)>,
    requests: Mutex<Vec<HttpRequest>>,
    /// What responses' `delay`s are on: the app's clock.
    clock: Clock,
    /// Its answers still to come, for a headless driver to settle by.
    pub(crate) awaited: Arc<Awaited>,
}

/// The answers a [`StubNetwork`] still owes, by what they wait for: a
/// manual clock settles a step at once when every one waits for the clock
/// to move or is held open, wakes when a route's function answers, and
/// holds a move until a route's function has answered.
#[derive(Debug, Default)]
pub(crate) struct Awaited {
    /// Responses waiting for their `delay` (or a part's) to pass on the
    /// clock.
    on_clock: std::sync::atomic::AtomicUsize,
    /// Responses held open ([`StubResponse::open`]): nothing more comes for
    /// them.
    held: std::sync::atomic::AtomicUsize,
    /// Requests whose route function has not answered yet.
    elsewhere: std::sync::atomic::AtomicUsize,
    /// Route functions' answers so far, counted once given or dropped
    /// (before they leave `elsewhere`).
    answered: std::sync::atomic::AtomicUsize,
    /// Told when a route function answers.
    wake: Mutex<Option<crossbeam_channel::Sender<()>>>,
}

impl Awaited {
    /// Whether some route's function has not answered yet.
    pub(crate) fn elsewhere(&self) -> bool {
        self.elsewhere.load(std::sync::atomic::Ordering::SeqCst) > 0
    }

    /// How many route functions' answers came (or were dropped) so far:
    /// one that came after a flush waits on the engine's queue.
    pub(crate) fn answered(&self) -> usize {
        self.answered.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether no answer comes in real time: some wait for the clock or
    /// are held open, and none waits for anything else.
    pub(crate) fn none_in_real_time(&self) -> bool {
        use std::sync::atomic::Ordering;
        !self.elsewhere()
            && (self.on_clock.load(Ordering::SeqCst) > 0 || self.held.load(Ordering::SeqCst) > 0)
    }

    /// Hears each answer of a route's function on the returned receiver.
    #[cfg(any(feature = "js", test))]
    pub(crate) fn subscribe(&self) -> crossbeam_channel::Receiver<()> {
        let (tx, rx) = crossbeam_channel::unbounded();
        *self.wake.lock().expect("wake") = Some(tx);
        rx
    }
}

/// A route function's answer still to come: counted until it is given or
/// dropped unanswered.
struct Elsewhere(Arc<Awaited>);

impl Elsewhere {
    fn new(awaited: &Arc<Awaited>) -> Self {
        awaited
            .elsewhere
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(awaited.clone())
    }
}

impl Drop for Elsewhere {
    fn drop(&mut self) {
        self.0
            .answered
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.0
            .elsewhere
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(wake) = self.0.wake.lock().expect("wake").as_ref() {
            let _ = wake.send(());
        }
    }
}

/// A response held open ([`StubResponse::open`]): counted until its
/// request is cancelled or dropped.
struct Held(Arc<Awaited>);

impl Held {
    fn new(awaited: &Arc<Awaited>) -> Self {
        awaited
            .held
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(awaited.clone())
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.0
            .held
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Where a request's answer goes, shared by its task and what answers it:
/// emptied when the answer ends, or when the request is cancelled or
/// dropped.
#[derive(Default)]
struct Answer {
    /// Out of it while they are called ([`report`]).
    events: Option<FetchEvents>,
    /// While the response is held open.
    held: Option<Held>,
    /// The request was cancelled or dropped: events out of it while that
    /// happened are not put back.
    closed: bool,
}

type Shared = Arc<Mutex<Answer>>;

/// Reports `event` with no lock held while the events run: what they set
/// off may drop the request's task (a test on a device drops it as the
/// answer ends). False when the request is cancelled or dropped, before or
/// meanwhile.
fn report(answer: &Shared, event: FetchEvent) -> bool {
    let Some(mut events) = answer.lock().expect("answer").events.take() else {
        return false;
    };
    events(event);
    let mut slot = answer.lock().expect("answer");
    if slot.closed {
        drop(slot);
        return false;
    }
    slot.events = Some(events);
    true
}

/// Reports `event`, the answer's last (its end, or its failure).
fn end(answer: &Shared, event: FetchEvent) {
    let events = answer.lock().expect("answer").events.take();
    if let Some(mut events) = events {
        events(event);
    }
}

impl StubNetwork {
    /// A network with `routes`, each keyed `"<METHOD> <URL>"` (`"GET
    /// https://api.example.com/todos"`; a bare URL is a `GET`); the URL is
    /// matched whole, its query included, and `*` in it matches anything
    /// (`"GET https://api.example.com/todos/*"`).
    pub fn new<R: Into<StubRoute>>(routes: impl IntoIterator<Item = (String, R)>) -> Self {
        let routes = routes
            .into_iter()
            .map(|(key, route)| {
                let (method, url) = match key.split_once(' ') {
                    Some((method, url))
                        if !method.is_empty()
                            && method.chars().all(|c| c.is_ascii_alphabetic()) =>
                    {
                        (method.to_ascii_uppercase(), url.trim().to_owned())
                    }
                    _ => ("GET".to_owned(), key.trim().to_owned()),
                };
                (method, Url::of(&url), route.into())
            })
            .collect();
        Self {
            routes,
            requests: Mutex::new(Vec::new()),
            clock: Clock::system(),
            awaited: Arc::default(),
        }
    }

    /// Its responses' `delay`s pass on `clock`, the app's: on a manual one
    /// they come when the test moves it past them.
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    /// The requests made so far, in order (bodies streamed by JS are not
    /// kept).
    pub fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().expect("requests").clone()
    }

    fn route(&self, request: &HttpRequest) -> Option<&StubRoute> {
        self.routes
            .iter()
            .find(|(method, url, _)| *method == request.method && url.matches(&request.url))
            .map(|(_, _, route)| route)
    }
}

impl Network for StubNetwork {
    fn fetch(&self, request: HttpRequest, mut events: FetchEvents) -> Box<dyn FetchTask> {
        self.requests
            .lock()
            .expect("requests")
            .push(request.clone());
        let route = self.route(&request).cloned();
        let streamed = request.body == HttpBody::Stream;
        if streamed {
            // The body is taken first, as a server would.
            events(FetchEvent::BodyWanted);
        }
        let task = StubTask {
            answer: Arc::new(Mutex::new(Answer {
                events: Some(events),
                ..Answer::default()
            })),
            pending: None,
        };
        let start = Pending {
            route,
            request,
            answer: task.answer.clone(),
            clock: self.clock.clone(),
            awaited: self.awaited.clone(),
        };
        let mut task = task;
        if streamed {
            task.pending = Some(start);
        } else {
            start.answer();
        }
        Box::new(task)
    }
}

/// A request to answer.
struct Pending {
    route: Option<StubRoute>,
    request: HttpRequest,
    answer: Shared,
    clock: Clock,
    awaited: Arc<Awaited>,
}

impl Pending {
    fn answer(self) {
        let url = self.request.url.clone();
        let answer = self.answer;
        let clock = self.clock;
        let awaited = self.awaited;
        let send = {
            let awaited = awaited.clone();
            move |response: StubResponse| deliver(&answer, url, response, &clock, &awaited)
        };
        match self.route {
            Some(StubRoute::Response(response)) => send(response),
            Some(StubRoute::Handler(handler)) => {
                // Counted until the answer is given (after it is, so the
                // engine has it by then), or the reply dropped.
                let away = Elsewhere::new(&awaited);
                let reply = move |response: StubResponse| {
                    send(response);
                    drop(away);
                };
                handler(self.request, StubReply(Box::new(reply)))
            }
            None => {
                let message = format!(
                    "{} {}: no response is listed for it",
                    self.request.method, self.request.url
                );
                send(StubResponse {
                    error: Some(message),
                    ..StubResponse::default()
                });
            }
        }
    }
}

/// Reports `response` (after its delay on `clock`) to the request whose
/// answer is `answer`, unless it was cancelled.
fn deliver(
    answer: &Shared,
    url: String,
    response: StubResponse,
    clock: &Clock,
    awaited: &Arc<Awaited>,
) {
    use std::sync::atomic::Ordering;
    // A duration the test validated fits the clock in practice; if a clock
    // already moved beyond what the platform can add it to, the response can
    // have no representable due time and never comes.
    let Some(at) = clock.now().checked_add(response.delay) else {
        return;
    };
    if response.delay.is_zero() {
        respond(answer, url, response, at, clock, awaited);
        return;
    }
    let answer = answer.clone();
    let later = clock.clone();
    let awaited = awaited.clone();
    awaited.on_clock.fetch_add(1, Ordering::SeqCst);
    clock.at(at, move || {
        respond(&answer, url, response, at, &later, &awaited);
        awaited.on_clock.fetch_sub(1, Ordering::SeqCst);
    });
}

/// Reports `response`, due at `at`: its head and body, then its parts,
/// each at its time after the one before.
fn respond(
    answer: &Shared,
    url: String,
    response: StubResponse,
    at: Instant,
    clock: &Clock,
    awaited: &Arc<Awaited>,
) {
    if let Some(message) = response.error {
        end(answer, FetchEvent::Failed(message));
        return;
    }
    let head = FetchEvent::Head(HttpHead {
        status: response.status,
        status_text: String::new(),
        url,
        redirected: false,
        headers: response.headers,
    });
    if !report(answer, head) {
        return;
    }
    if !response.body.is_empty() && !report(answer, FetchEvent::Data(response.body)) {
        return;
    }
    send_parts(
        answer,
        response.parts.into_iter(),
        at,
        response.open,
        clock,
        awaited,
    );
}

/// Reports the body's `parts` that follow the one sent at `from`, each
/// once `clock` reaches its time, then ends the body, or holds it open.
fn send_parts(
    answer: &Shared,
    mut parts: std::vec::IntoIter<(Duration, Vec<u8>)>,
    mut from: Instant,
    open: bool,
    clock: &Clock,
    awaited: &Arc<Awaited>,
) {
    use std::sync::atomic::Ordering;
    while let Some((after, bytes)) = parts.next() {
        let Some(at) = from.checked_add(after) else {
            return;
        };
        // Later on the clock: sent when it gets there, the rest after it.
        if at > clock.now() {
            let answer = answer.clone();
            let later = clock.clone();
            let awaited = awaited.clone();
            awaited.on_clock.fetch_add(1, Ordering::SeqCst);
            clock.at(at, move || {
                if send_part(&answer, bytes) {
                    send_parts(&answer, parts, at, open, &later, &awaited);
                }
                awaited.on_clock.fetch_sub(1, Ordering::SeqCst);
            });
            return;
        }
        if !send_part(answer, bytes) {
            return;
        }
        from = at;
    }
    if open {
        let mut slot = answer.lock().expect("answer");
        if slot.events.is_some() {
            slot.held = Some(Held::new(awaited));
        }
    } else {
        end(answer, FetchEvent::End);
    }
}

/// Reports a part of the body: false if the request was cancelled or
/// dropped.
fn send_part(answer: &Shared, bytes: Vec<u8>) -> bool {
    if bytes.is_empty() {
        return answer.lock().expect("answer").events.is_some();
    }
    report(answer, FetchEvent::Data(bytes))
}

/// A request of [`StubNetwork`]: whose body JS still streams until
/// `pending` answers it once the body is complete.
struct StubTask {
    answer: Shared,
    pending: Option<Pending>,
}

impl FetchTask for StubTask {
    fn send(&mut self, _chunk: Vec<u8>) {
        if self.pending.is_some() {
            report(&self.answer, FetchEvent::BodyWanted);
        }
    }

    fn finish(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.answer();
        }
    }

    fn pause(&mut self, _paused: bool) {}

    /// Its answer stops as it drops.
    fn cancel(self: Box<Self>) {}
}

impl Drop for StubTask {
    /// Cancelled, or dropped with its app: nothing more is reported, and a
    /// response held open closes.
    fn drop(&mut self) {
        // Dropped once the lock is let go: they may hold what drops more.
        let _gone = {
            let mut slot = self.answer.lock().expect("answer");
            slot.closed = true;
            (slot.events.take(), slot.held.take())
        };
    }
}

/// A network that keeps the requests it is asked, then hands them to
/// another (a [`StubNetwork`], the real one): what a test reads back.
pub struct RecordingNetwork {
    inner: Arc<dyn Network>,
    requests: Mutex<Vec<HttpRequest>>,
}

impl RecordingNetwork {
    /// `inner`, its requests kept.
    pub fn new(inner: Arc<dyn Network>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            requests: Mutex::new(Vec::new()),
        })
    }

    /// Keeps `request` as made, though it is not made through this
    /// network (a host made it on its own).
    #[cfg(feature = "js")]
    pub(crate) fn record(&self, request: HttpRequest) {
        self.requests.lock().expect("requests").push(request);
    }

    /// The requests made so far, in order (bodies streamed by JS are not
    /// kept).
    pub fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().expect("requests").clone()
    }
}

impl Network for RecordingNetwork {
    fn fetch(&self, request: HttpRequest, events: FetchEvents) -> Box<dyn FetchTask> {
        self.requests
            .lock()
            .expect("requests")
            .push(request.clone());
        self.inner.fetch(request, events)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, TryRecvError};

    use super::*;

    fn fetch(network: &StubNetwork, request: HttpRequest) -> Vec<FetchEvent> {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let mut task = network.fetch(request, Box::new(move |e| sink.lock().unwrap().push(e)));
        task.finish();
        events.lock().unwrap().clone()
    }

    #[test]
    fn listed_requests_are_answered_and_others_fail() {
        let network = StubNetwork::new([
            (
                "https://api.test/todos".to_owned(),
                StubResponse {
                    status: 200,
                    headers: vec![("content-type".into(), "application/json".into())],
                    body: b"[]".to_vec(),
                    ..Default::default()
                },
            ),
            (
                "post https://api.test/todos".to_owned(),
                StubResponse {
                    status: 201,
                    ..Default::default()
                },
            ),
        ]);
        let events = fetch(&network, HttpRequest::get("https://api.test/todos"));
        assert!(matches!(&events[0], FetchEvent::Head(h) if h.status == 200));
        assert_eq!(events[1], FetchEvent::Data(b"[]".to_vec()));
        assert_eq!(events[2], FetchEvent::End);
        let events = fetch(&network, HttpRequest::post("https://api.test/todos", "x"));
        assert!(matches!(&events[0], FetchEvent::Head(h) if h.status == 201));
        assert_eq!(events[1], FetchEvent::End);
        let events = fetch(&network, HttpRequest::get("https://api.test/todos?all"));
        assert_eq!(
            events,
            [FetchEvent::Failed(
                "GET https://api.test/todos?all: no response is listed for it".into()
            )]
        );
        let mut streamed = HttpRequest::new("POST", "https://api.test/todos");
        streamed.body = HttpBody::Stream;
        let events = fetch(&network, streamed);
        assert_eq!(events[0], FetchEvent::BodyWanted);
        assert!(matches!(&events[1], FetchEvent::Head(h) if h.status == 201));
        assert_eq!(network.requests().len(), 4);
    }

    /// The events a request gets within `wait`.
    fn fetch_within(
        network: &StubNetwork,
        request: HttpRequest,
        wait: Duration,
    ) -> Vec<FetchEvent> {
        let (tx, rx) = std::sync::mpsc::channel();
        let _task = network.fetch(
            request,
            Box::new(move |e| {
                let _ = tx.send(e);
            }),
        );
        let mut events = Vec::new();
        while let Ok(event) = rx.recv_timeout(wait) {
            let end = matches!(event, FetchEvent::End | FetchEvent::Failed(_));
            events.push(event);
            if end {
                break;
            }
        }
        events
    }

    #[test]
    fn routes_answer_by_handler_glob_error_and_delay() {
        let handler: StubHandler = Arc::new(|request: HttpRequest, reply: StubReply| {
            // Answered later, from another thread, as a test's JS handler does.
            std::thread::spawn(move || {
                reply.send(StubResponse {
                    status: 200,
                    body: request.url.into_bytes(),
                    ..Default::default()
                })
            });
        });
        let network = StubNetwork::new([
            (
                "GET https://api.test/todos/*".to_owned(),
                StubRoute::Handler(handler),
            ),
            (
                "GET https://api.test/offline".to_owned(),
                StubRoute::Response(StubResponse {
                    error: Some("the network is down".into()),
                    ..Default::default()
                }),
            ),
            (
                "GET https://api.test/slow".to_owned(),
                StubRoute::Response(StubResponse {
                    status: 204,
                    delay: Duration::from_millis(100),
                    ..Default::default()
                }),
            ),
        ]);
        let wait = Duration::from_secs(2);
        let events = fetch_within(&network, HttpRequest::get("https://api.test/todos/7"), wait);
        assert_eq!(
            events[1],
            FetchEvent::Data(b"https://api.test/todos/7".to_vec())
        );
        assert_eq!(
            fetch_within(&network, HttpRequest::get("https://api.test/offline"), wait),
            [FetchEvent::Failed("the network is down".into())]
        );
        let started = std::time::Instant::now();
        let events = fetch_within(&network, HttpRequest::get("https://api.test/slow"), wait);
        assert!(matches!(&events[0], FetchEvent::Head(h) if h.status == 204));
        assert!(started.elapsed() >= Duration::from_millis(100));
        // The glob does not reach past what it names.
        assert!(matches!(
            &fetch_within(&network, HttpRequest::get("https://api.test/todo"), wait)[0],
            FetchEvent::Failed(_)
        ));
    }

    /// A request's events as they come, and its task.
    fn start(network: &StubNetwork, url: &str) -> (Box<dyn FetchTask>, Receiver<FetchEvent>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let task = network.fetch(
            HttpRequest::get(url),
            Box::new(move |e| {
                let _ = tx.send(e);
            }),
        );
        (task, rx)
    }

    fn came(rx: &Receiver<FetchEvent>) -> Vec<FetchEvent> {
        rx.try_iter().collect()
    }

    fn data(bytes: &str) -> FetchEvent {
        FetchEvent::Data(bytes.as_bytes().to_vec())
    }

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    /// A response whose body comes in parts, on `clock`.
    fn parted(clock: &Clock, open: bool) -> StubNetwork {
        let feed = StubResponse {
            status: 200,
            body: b"a".to_vec(),
            delay: ms(10),
            parts: vec![(ms(100), b"b".to_vec()), (ms(50), b"c".to_vec())],
            open,
            ..StubResponse::default()
        };
        StubNetwork::new([("GET https://api.test/feed".to_owned(), feed)]).with_clock(clock.clone())
    }

    #[test]
    fn parts_come_as_the_clock_reaches_them_then_the_body_ends() {
        let clock = Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let network = parted(&clock, false);
        let start_at = clock.now();
        let (_task, rx) = start(&network, "https://api.test/feed");
        assert!(came(&rx).is_empty());
        clock.advance_to(start_at + ms(10));
        let events = came(&rx);
        assert!(matches!(&events[0], FetchEvent::Head(h) if h.status == 200));
        assert_eq!(events[1..], [data("a")]);
        clock.advance_to(start_at + ms(109));
        assert!(came(&rx).is_empty());
        assert!(network.awaited.none_in_real_time());
        clock.advance_to(start_at + ms(110));
        assert_eq!(came(&rx), [data("b")]);
        clock.advance_to(start_at + ms(160));
        assert_eq!(came(&rx), [data("c"), FetchEvent::End]);
        assert!(!network.awaited.none_in_real_time(), "nothing owed");

        // A clock moved past them all at once sends them together, in
        // order, as it gets there.
        let (_task, rx) = start(&network, "https://api.test/feed");
        clock.advance_to(clock.now() + ms(1000));
        let events = came(&rx);
        assert_eq!(
            events[1..],
            [data("a"), data("b"), data("c"), FetchEvent::End]
        );
    }

    #[test]
    fn an_open_response_holds_its_body_until_cancelled_or_dropped() {
        use std::sync::atomic::Ordering;
        let clock = Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let network = parted(&clock, true);
        let awaited = network.awaited.clone();
        let (task, rx) = start(&network, "https://api.test/feed");
        clock.advance_to(clock.now() + ms(1000));
        let events = came(&rx);
        assert_eq!(events[1..], [data("a"), data("b"), data("c")]);
        // Held open: no end, and nothing a wait in real time brings.
        assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(awaited.held.load(Ordering::SeqCst), 1);
        assert!(awaited.none_in_real_time());
        // An abort closes it: its events are dropped with it.
        task.cancel();
        assert_eq!(rx.try_recv(), Err(TryRecvError::Disconnected));
        assert_eq!(awaited.held.load(Ordering::SeqCst), 0);
        assert!(!awaited.none_in_real_time());

        // Dropped with its app, it closes too.
        let (task, rx) = start(&network, "https://api.test/feed");
        clock.advance_to(clock.now() + ms(1000));
        assert_eq!(awaited.held.load(Ordering::SeqCst), 1);
        drop(task);
        assert_eq!(came(&rx).len(), 4);
        assert_eq!(rx.try_recv(), Err(TryRecvError::Disconnected));
        assert_eq!(awaited.held.load(Ordering::SeqCst), 0);

        // Cancelled before its parts came, it sends none of them.
        let (task, rx) = start(&network, "https://api.test/feed");
        clock.advance_to(clock.now() + ms(10));
        assert_eq!(came(&rx).len(), 2);
        task.cancel();
        clock.advance_to(clock.now() + ms(1000));
        assert_eq!(rx.try_recv(), Err(TryRecvError::Disconnected));
        assert_eq!(awaited.held.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_task_dropped_by_its_own_answer_does_not_hang() {
        // A test on a device drops a request's task from its events as the
        // answer ends: from the clock's alarm, a part's, or a route
        // function's thread.
        let clock = Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let (go, gate) = std::sync::mpsc::channel::<()>();
        let gate = Mutex::new(Some(gate));
        let handler: StubHandler = Arc::new(move |_request, reply: StubReply| {
            // Answered once the test keeps its task.
            let gate = gate.lock().unwrap().take().unwrap();
            std::thread::spawn(move || {
                let _ = gate.recv();
                reply.send(StubResponse::default());
            });
        });
        let later = |response: StubResponse| {
            StubRoute::Response(StubResponse {
                delay: ms(10),
                ..response
            })
        };
        let network = StubNetwork::new([
            (
                "GET https://api.test/slow".to_owned(),
                later(StubResponse {
                    body: b"x".to_vec(),
                    ..StubResponse::default()
                }),
            ),
            (
                "GET https://api.test/parts".to_owned(),
                later(StubResponse {
                    parts: vec![(ms(10), b"y".to_vec())],
                    ..StubResponse::default()
                }),
            ),
            (
                "GET https://api.test/failing".to_owned(),
                later(StubResponse {
                    error: Some("offline".into()),
                    ..StubResponse::default()
                }),
            ),
            (
                "GET https://api.test/handled".to_owned(),
                StubRoute::Handler(handler),
            ),
        ])
        .with_clock(clock.clone());
        let (done, ended) = std::sync::mpsc::channel();
        let kept: Vec<_> = ["slow", "parts", "failing", "handled"]
            .into_iter()
            .map(|name| {
                let task: Arc<Mutex<Option<Box<dyn FetchTask>>>> = Arc::default();
                let own = task.clone();
                let done = done.clone();
                let events = Box::new(move |event: FetchEvent| {
                    if matches!(event, FetchEvent::End | FetchEvent::Failed(_)) {
                        drop(own.lock().unwrap().take());
                        let _ = done.send(name);
                    }
                });
                let url = format!("https://api.test/{name}");
                *task.lock().unwrap() = Some(network.fetch(HttpRequest::get(url), events));
                task
            })
            .collect();
        go.send(()).unwrap();
        let mover = std::thread::spawn(move || clock.advance_to(clock.now() + ms(100)));
        let mut ended: Vec<_> = (0..4)
            .map(|_| {
                ended
                    .recv_timeout(Duration::from_secs(10))
                    .expect("an answer hung")
            })
            .collect();
        ended.sort_unstable();
        assert_eq!(ended, ["failing", "handled", "parts", "slow"]);
        mover.join().unwrap();
        assert!(kept.iter().all(|task| task.lock().unwrap().is_none()));
    }
}
