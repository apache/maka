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
use crate::attachments::DIAGNOSTICS_FILE;
use std::{
    collections::VecDeque,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
    sync::mpsc::{self, RecvTimeoutError, SyncSender},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

fn utc(at: u64) -> io::Result<String> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(at) * 1_000_000)
        .map_err(io::Error::other)?
        .format(&Rfc3339)
        .map_err(io::Error::other)
}

fn timeline(
    out: &mut impl Write,
    row: &Value,
    failures: &mut BTreeMap<String, usize>,
) -> io::Result<()> {
    let field = |key: &str| row[key].as_str().unwrap_or("-");
    let (stage, source, outcome) = (field("stage"), field("source"), field("outcome"));
    let at = utc(row["at"]
        .as_u64()
        .ok_or_else(|| io::Error::other("Missing diagnostic time"))?)?;
    write!(out, "--- {at}")?;
    if let Some(id) = row["attempt"].as_u64() {
        write!(out, " #{id}")?;
    }
    write!(out, " {source}")?;
    if let Some(name) = row["name"].as_str() {
        write!(out, " {name:?}")?;
    }
    for key in ["root", "route", "address"] {
        if let Some(value) = row[key].as_str() {
            write!(out, " {value}")?;
        }
    }
    write!(out, " | {stage} {outcome}")?;
    if let Some(ms) = row["ms"].as_u64() {
        write!(out, " {ms}ms")?;
    }
    let ctx = &row["context"];
    if let Some(timings) = row["timings"].as_array() {
        write!(out, " |")?;
        for pair in timings {
            write!(out, " {}={}ms", pair[0].as_str().unwrap_or("-"), pair[1])?;
        }
    }
    if let Some(budget) = ctx["serverDialTotalMs"].as_u64() {
        write!(out, " server dial total budget={budget}ms")?;
    }
    if let Some(budget) = ctx["quicOpenBiMs"].as_u64()
        && row["timings"]
            .as_array()
            .is_some_and(|t| t.iter().any(|pair| pair[0] == "channel"))
    {
        write!(out, " QUIC channel only={budget}ms")?;
    }
    if row["dial"] == true
        && row["route"].is_null()
        && row["outcome"] != "observed"
        && let Some(candidates) = ctx["relayCandidates"].as_array()
    {
        for candidate in candidates {
            write!(out, " candidate={}", candidate["address"])?;
        }
    }
    if let Some(id) = ctx["directoryAttempt"].as_u64() {
        write!(out, " directory=#{id}")?;
    }
    if ctx["recovered"] == true {
        write!(out, " recovered")?;
    }
    for (key, value) in [
        ("peerId", &row["peerId"]),
        ("pathState", &row["pathState"]),
        ("rttMs", &row["rttMs"]),
        ("lastKnownPath", &row["lastKnownPath"]),
        ("connectionSource", &ctx["connectionSource"]),
        ("fromRoute", &ctx["fromRoute"]),
        ("from", &ctx["fromAddress"]),
        ("iroh", &row["iroh"]),
        ("requests", &ctx["requests"]),
        ("keepalive", &ctx["keepalive"]),
        ("path", &row["systemPath"]),
        ("causes", &row["errorChain"]),
    ] {
        if !value.is_null() {
            write!(out, " {key}={value}")?;
        }
    }
    writeln!(out)?;
    if !matches!(outcome, "observed" | "ok" | "closed" | "-") {
        let reason = match (stage, outcome) {
            ("directory", _) => "Server directory/health; not a Host handshake",
            ("waitConnected", "timedOut" | "io") => {
                "Connect written locally; no Connected response read"
            }
            ("route", _) => "route not established",
            ("channel", _) => "channel not opened",
            ("lost", _) => "installed connection lost",
            _ => "see timeline",
        };
        *failures
            .entry(format!("{source} {stage} {outcome}: {reason}"))
            .or_default() += 1;
    }
    Ok(())
}

// Each volume is independently viewable and exportable below the 1 MiB
// text-sharing limit. A launch always starts a new volume on its first write.
const VOLUME: usize = 256 * 1024;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    enabled: bool,
    hours: u64,
    mb: usize,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            enabled: false,
            hours: 24,
            mb: 5,
        }
    }
}

impl Policy {
    fn validate(self) -> io::Result<Self> {
        if matches!(self.hours, 1 | 6 | 24 | 72) && matches!(self.mb, 1 | 5 | 10) {
            Ok(self)
        } else {
            Err(io::Error::other("Invalid diagnostics limits"))
        }
    }
}

#[derive(Serialize)]
struct Volume {
    id: String,
    first: u64,
    bytes: usize,
    current: bool,
}

struct Store {
    dir: PathBuf,
    policy: Policy,
    volumes: VecDeque<Volume>,
    bytes: usize,
}

fn replace(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut tmp = tempfile::Builder::new()
        .suffix(".writing")
        .tempfile_in(path.parent().unwrap())?;
    tmp.write_all(data)?;
    tmp.as_file().sync_data()?;
    tmp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

fn timestamp(line: &[u8]) -> io::Result<u64> {
    serde_json::from_slice::<Value>(line)?["at"]
        .as_u64()
        .ok_or_else(|| io::Error::other("Missing diagnostic time"))
}

const SHARE_PREFIX: &str = ".diagnostic-share-";

// Earlier iOS builds used the general share directory. Do not remove other
// documents, follow symlinks or inspect the contents of exported files.
#[cfg(any(target_os = "ios", test))]
fn clean_previous_exports(tmp: &Path) -> io::Result<()> {
    for entry in fs::read_dir(tmp)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("maka-export-")
            && entry.file_type()?.is_dir()
        {
            match fs::remove_file(entry.path().join(DIAGNOSTICS_FILE)) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

impl Store {
    fn open(dir: PathBuf) -> io::Result<Self> {
        #[cfg(target_os = "ios")]
        clean_previous_exports(&std::env::temp_dir())?;
        let mut store = Self {
            dir,
            policy: Policy::default(),
            volumes: VecDeque::new(),
            bytes: 0,
        };
        if !store.dir.try_exists()? {
            return Ok(store);
        }
        store.prepare()?;
        store.clean_exports()?;
        let settings = store.dir.join("policy.json");
        if settings.try_exists()? {
            store.policy = serde_json::from_slice::<Policy>(&fs::read(settings)?)?.validate()?;
        }
        for item in fs::read_dir(&store.dir)? {
            let path = item?.path();
            match path.extension().and_then(|s| s.to_str()) {
                Some("writing") => {
                    fs::remove_file(path)?;
                    continue;
                }
                Some("jsonl") => {}
                _ => continue,
            }
            let data = fs::read(&path)?;
            // A killed writer can leave a torn final line. Never parse it as a fact.
            let Some(end) = data.iter().rposition(|c| *c == b'\n') else {
                fs::remove_file(path)?;
                continue;
            };
            let bytes = end + 1;
            if bytes != data.len() {
                OpenOptions::new()
                    .write(true)
                    .open(&path)?
                    .set_len(bytes as u64)?
            }
            let first = timestamp(data.split(|c| *c == b'\n').next().unwrap())?;
            store.volumes.push_back(Volume {
                id: path.file_name().unwrap().to_string_lossy().into_owned(),
                first,
                bytes,
                current: false,
            });
            store.bytes += bytes;
        }
        store.volumes.make_contiguous().sort_by_key(|v| v.first);
        Ok(store)
    }

    fn clean_exports(&self) -> io::Result<()> {
        if self.dir.try_exists()? {
            for item in fs::read_dir(&self.dir)? {
                let item = item?;
                if item.file_name().to_string_lossy().starts_with(SHARE_PREFIX)
                    && item.file_type()?.is_dir()
                {
                    fs::remove_dir_all(item.path())?;
                }
            }
        }
        Ok(())
    }

    fn prepare(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
            if !self.dir.try_exists()? {
                fs::DirBuilder::new().mode(0o700).create(&self.dir)?;
            }
            fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))?;
        }
        #[cfg(not(unix))]
        fs::create_dir_all(&self.dir)?;
        #[cfg(target_os = "ios")]
        crate::platform::platform()
            .protect_diagnostics(&self.dir)
            .map_err(io::Error::other)?;
        Ok(())
    }

    fn configure(&mut self, next: Policy, now: u64) -> io::Result<()> {
        next.validate()?;
        // Increasing retention must not revive rows that expired during suspension.
        self.prune(now, 0)?;
        self.prepare()?;
        replace(&self.dir.join("policy.json"), &serde_json::to_vec(&next)?)?;
        self.policy = next;
        self.prune(now, 0)
    }

    fn remove_first(&mut self) -> io::Result<()> {
        let v = &self.volumes[0];
        fs::remove_file(self.dir.join(&v.id))?;
        self.bytes -= v.bytes;
        self.volumes.pop_front();
        Ok(())
    }

    fn prune(&mut self, now: u64, extra: usize) -> io::Result<()> {
        let cutoff = now.saturating_sub(self.policy.hours * 3600000);
        while let Some(v) = self.volumes.front() {
            if self.bytes + extra > self.policy.mb * 1_000_000 {
                self.remove_first()?;
                continue;
            }
            if v.first > cutoff {
                break;
            }
            let path = self.dir.join(&v.id);
            let data = fs::read(&path)?;
            let mut expired = 0;
            let mut first = None;
            for line in data.split_inclusive(|c| *c == b'\n') {
                let at = timestamp(line)?;
                if at > cutoff {
                    first = Some(at);
                    break;
                }
                expired += line.len();
            }
            if let Some(at) = first {
                let kept = &data[expired..];
                replace(&path, kept)?;
                let v = self.volumes.front_mut().unwrap();
                self.bytes -= v.bytes - kept.len();
                v.bytes = kept.len();
                v.first = at;
                break;
            }
            self.remove_first()?;
        }
        Ok(())
    }

    fn append(&mut self, event: &Value, now: u64) -> io::Result<()> {
        if !self.policy.enabled {
            return Ok(());
        }

        let mut line = serde_json::to_vec(event)?;
        line.push(b'\n');
        if line.len() > VOLUME {
            return Err(io::Error::other("Oversized diagnostic record"));
        }
        self.prune(now, line.len())?;
        if let Some(v) = self.volumes.back_mut()
            && v.current
            && v.bytes + line.len() <= VOLUME
        {
            let mut file = OpenOptions::new().append(true).open(self.dir.join(&v.id))?;
            if let Err(err) = file.write_all(&line).and_then(|()| file.sync_data()) {
                if let Err(rollback) = file.set_len(v.bytes as u64) {
                    log::error!(
                        "Failed to truncate incomplete diagnostic append: {}",
                        rollback.kind()
                    );
                }
                return Err(err);
            }
            v.bytes += line.len();
        } else {
            let id = format!("{}.jsonl", Uuid::now_v7());
            // Publish the first complete line atomically, then expose the volume.
            replace(&self.dir.join(&id), &line)?;
            self.volumes.push_back(Volume {
                id,
                first: now,
                bytes: line.len(),
                current: true,
            });
        }
        self.bytes += line.len();
        Ok(())
    }

    // Snapshot on the writer so retention and clear cannot change files mid-copy.
    // The full export never sends the archive or any file path through JS.
    fn export(&mut self, filtered: Option<String>) -> io::Result<tempfile::TempDir> {
        self.prune(now(), 0)?;
        if self.volumes.is_empty() {
            return Err(io::Error::other("No connection logs"));
        }
        // Inherit iOS protection and backup exclusion from the log directory.
        let dir = crate::attachments::export_directory(&self.dir, SHARE_PREFIX)?;
        let mut out = io::BufWriter::new(fs::File::create(dir.path().join(DIAGNOSTICS_FILE))?);
        if let Some(text) = filtered {
            out.write_all(text.as_bytes())?;
            out.flush()?;
            out.get_ref().sync_data()?;
            return Ok(dir);
        }
        writeln!(
            out,
            "--- Maka Diagnostics | exported {} | at=Unix ms; timeline=UTC; dial timings=monotonic ms",
            utc(now())?
        )?;
        writeln!(
            out,
            "--- Dial ms = elapsed since attempt start. Phase values are durations. Null budget = no explicit limit recorded at that scope."
        )?;
        writeln!(
            out,
            "--- Facts | observed = checkpoint, not completion. Dial path is a snapshot. System path is not a per-socket route."
        )?;
        writeln!(
            out,
            "--- Inference limits | A missing reply does not prove Host receipt, relay registration, or packet loss."
        )?;
        let mut failures = BTreeMap::new();
        let mut launch = Value::Null;
        for v in &self.volumes {
            let text = fs::read_to_string(self.dir.join(&v.id))?;
            for line in text.lines() {
                let row: Value = serde_json::from_str(line)?;
                if launch != row["launch"] {
                    launch = row["launch"].clone();
                    writeln!(out, "--- Launch {launch} | {}", row["environment"])?;
                }
                timeline(&mut out, &row, &mut failures)?;
            }
        }
        writeln!(
            out,
            "--- Failures by source and stage | {} groups",
            failures.len()
        )?;
        for (reason, count) in failures {
            writeln!(out, "--- {count} × {reason}")?;
        }
        writeln!(out, "--- Raw JSONL")?;
        for (index, v) in self.volumes.iter().enumerate() {
            writeln!(out, "--- Volume {} | {} ---", index + 1, v.first)?;
            let mut source = fs::File::open(self.dir.join(&v.id))?;
            if io::copy(&mut source, &mut out)? != v.bytes as u64 {
                return Err(io::Error::other("Incomplete diagnostic volume"));
            }
        }
        out.flush()?;
        out.get_ref().sync_data()?;
        Ok(dir)
    }

    fn read(&self, id: &str) -> io::Result<Vec<Value>> {
        let Some(v) = self.volumes.iter().find(|v| v.id == id) else {
            return Ok(vec![]);
        };
        let text = fs::read_to_string(self.dir.join(&v.id))?;
        let mut seen = BTreeSet::new();
        let mut rows = vec![];
        for line in text.lines().rev() {
            let row: Value = serde_json::from_str(line)?;
            if let Some(id) = row["attempt"].as_u64()
                && (row["dial"] == true
                    || row["launch"].is_null()
                    || row["stage"] == "directory"
                    || row["stage"] == "enroll")
                && !seen.insert(id)
            {
                continue;
            }
            rows.push(row);
        }
        Ok(rows)
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum Request {
    List,
    Preview,
    Read { id: String },
    Configure { policy: Policy },
    Clear,
}

enum Message {
    Export(
        Option<String>,
        oneshot::Sender<io::Result<tempfile::TempDir>>,
    ),
    Record(u64, Value),
    Request(Request, oneshot::Sender<Result<Value, String>>),
}

#[derive(Default)]
struct Active {
    hosts: BTreeMap<u64, TimedTrace>,
    directories: BTreeMap<u64, DirectoryRequest>,
}

struct DirectoryRequest {
    live: TimedTrace,
    part_started: Instant,
    parts: Vec<Value>,
}

pub(super) struct TimedTrace {
    pub trace: Trace,
    pub started: Instant,
}

struct Recording {
    epoch: tokio::sync::watch::Sender<u64>,
    active: SyncMutex<Active>,
}

impl Recording {
    fn epoch(&self) -> u64 {
        *self.epoch.borrow()
    }

    fn reset(&self, epoch: u64) {
        let mut active = self.active.lock().unwrap();
        self.epoch.send_replace(epoch);
        *active = Active::default();
    }
}

#[derive(Clone)]
pub(super) struct Recorder {
    tx: Arc<SyncSender<Message>>,
    recording: Arc<Recording>,
}

// Refreshes from different memberships can overlap or be cancelled independently.
pub(super) struct DirectoryTrace<'a> {
    recorder: &'a Recorder,
    id: u64,
}

impl DirectoryTrace<'_> {
    pub(super) fn begin(&self) {
        let mut active = self.recorder.recording.active.lock().unwrap();
        if let Some(request) = active.directories.get_mut(&self.id) {
            request.part_started = Instant::now();
        }
    }

    pub(super) fn part(&self, make: impl FnOnce(Duration) -> Value) {
        let mut active = self.recorder.recording.active.lock().unwrap();
        if let Some(request) = active.directories.get_mut(&self.id) {
            request.parts.push(make(request.part_started.elapsed()));
        }
    }

    pub(super) fn complete(&self) {
        let mut active = self.recorder.recording.active.lock().unwrap();
        if let Some(request) = active.directories.get_mut(&self.id) {
            request.live.trace.context["requestElapsedMs"] =
                json!(request.live.started.elapsed().as_millis());
        }
    }

    pub(super) fn finish(self) -> Option<TimedTrace> {
        let mut active = self.recorder.recording.active.lock().unwrap();
        let mut request = active.directories.remove(&self.id)?;
        request.live.trace.context["requests"] = Value::Array(request.parts);
        Some(request.live)
    }
}

impl Drop for DirectoryTrace<'_> {
    fn drop(&mut self) {
        self.recorder
            .recording
            .active
            .lock()
            .unwrap()
            .directories
            .remove(&self.id);
    }
}

struct Worker {
    store: Store,
    channel: HostChannel,
    recording: Arc<Recording>,
    generation: u64,
    fault: bool,
}

impl Worker {
    fn notify(&self, value: Value) {
        self.channel
            .send("ios.connectionDiagnostic", value)
            .expect("valid event");
    }

    fn request(&mut self, request: Request, at: u64) -> io::Result<Value> {
        let barrier = match request {
            Request::Configure { policy } => {
                let changed = self.store.policy.enabled != policy.enabled;
                self.store.configure(policy, at)?;
                changed
            }
            Request::Clear => {
                self.store.clean_exports()?;
                while !self.store.volumes.is_empty() {
                    self.store.remove_first()?;
                }
                self.fault = false;
                true
            }
            Request::List => {
                self.store.prune(at, 0)?;
                false
            }
            Request::Preview => {
                self.store.prune(at, 0)?;
                let Some(volume) = self.store.volumes.back().filter(|v| v.current) else {
                    return Ok(json!([]));
                };
                let mut rows = self.store.read(&volume.id)?;
                rows.truncate(4);
                return Ok(Value::Array(rows));
            }
            Request::Read { id } => {
                self.store.prune(at, 0)?;
                return Ok(Value::Array(self.store.read(&id)?));
            }
        };
        // Invalidate outstanding measurements, including callbacks queued after clear.
        if barrier {
            self.generation += 1;
            let epoch = if self.store.policy.enabled && !self.fault {
                self.generation
            } else {
                0
            };
            self.recording.reset(epoch);
        }
        Ok(
            json!({"policy":self.store.policy,"epoch":self.recording.epoch(),
            "volumes":self.store.volumes,"fault":self.fault}),
        )
    }

    fn monitor(
        &self,
        sender: std::sync::Weak<SyncSender<Message>>,
    ) -> Option<(Value, Box<dyn std::any::Any>)> {
        let recording = self.recording.clone();
        let ticket = recording.epoch();
        if ticket == 0 {
            return None;
        }
        let platform = crate::platform::platform();
        let environment = platform.diagnostic_environment();
        let handle = platform.monitor_network(Box::new(move |snapshot| {
            if recording.epoch() != ticket {return;}
            if let Some(tx) = sender.upgrade() {
                let row = json!({"at":now(),"source":"host","stage":"path","outcome":"observed","ms":0,"systemPath":snapshot});
                if tx.try_send(Message::Record(ticket,row)).is_err() {
                    log::warn!("Network path diagnostic queue unavailable");
                }
            }
        }));
        Some((environment, handle))
    }

    fn run(mut self, rx: mpsc::Receiver<Message>, tx: std::sync::Weak<SyncSender<Message>>) {
        let launch = Uuid::new_v4().to_string();
        let mut monitor = self.monitor(tx.clone());
        loop {
            let command = if self.store.volumes.is_empty() {
                rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                rx.recv_timeout(Duration::from_secs(30))
            };
            let result = match command {
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    let before = self.store.bytes;
                    self.store.prune(now(), 0).map(|_| {
                        if before != self.store.bytes {
                            self.notify(json!({"changed":true}))
                        }
                    })
                }
                Ok(Message::Record(ticket, mut event)) => {
                    if ticket == 0 || ticket != self.recording.epoch() {
                        continue;
                    }
                    event["launch"] = json!(launch);
                    event["environment"] = monitor.as_ref().expect("enabled recorder").0.clone();
                    let at = event["at"].as_u64().expect("record time");
                    self.store.append(&event, at).map(|_| {
                        // No identifying fields in the HostChannel inbox. Details
                        // are requested only while a log view is open.
                        self.notify(json!({"at":at,"stage":event["stage"],"source":event["source"],"outcome":event["outcome"]}));
                    })
                }
                Ok(Message::Export(filtered, reply)) => {
                    let _ = reply.send(self.store.export(filtered));
                    continue;
                }
                Ok(Message::Request(request, reply)) => {
                    let before = self.recording.epoch();
                    let result = self.request(request, now());
                    if before != self.recording.epoch() {
                        monitor.take();
                        monitor = self.monitor(tx.clone());
                    }
                    // The caller can detach while this command is in the queue.
                    let _ = reply.send(result.map_err(error));
                    continue;
                }
            };
            if let Err(err) = result {
                log::error!("Connection log write failed: {}", err.kind());
                self.fault = true;
                self.recording.reset(0);
                monitor.take();
                self.notify(json!({"fault":true}));
            }
        }
    }
}

impl Recorder {
    pub(super) fn open(dir: PathBuf, channel: HostChannel) -> io::Result<Self> {
        let mut store = Store::open(dir)?;
        store.prune(now(), 0)?;
        let recording = Arc::new(Recording {
            epoch: tokio::sync::watch::Sender::new(u64::from(store.policy.enabled)),
            active: SyncMutex::default(),
        });
        let (tx, rx) = mpsc::sync_channel(256);
        let recorder = Self {
            tx: Arc::new(tx),
            recording: recording.clone(),
        };
        let worker = Worker {
            store,
            channel,
            recording,
            generation: 1,
            fault: false,
        };
        let sender = Arc::downgrade(&recorder.tx);
        std::thread::Builder::new()
            .name("connection-log".into())
            .spawn(move || worker.run(rx, sender))?;
        Ok(recorder)
    }

    pub(super) fn watch_epoch(&self) -> tokio::sync::watch::Receiver<u64> {
        self.recording.epoch.subscribe()
    }

    pub(super) fn epoch(&self) -> u64 {
        self.recording.epoch()
    }

    pub(super) fn track(&self, id: u64, trace: Trace) {
        let mut active = self.recording.active.lock().unwrap();
        if trace.epoch != 0 && self.epoch() == trace.epoch {
            active.hosts.insert(
                id,
                TimedTrace {
                    trace,
                    started: Instant::now(),
                },
            );
        }
    }

    pub(super) fn active(&self, id: u64) -> Option<Trace> {
        self.recording
            .active
            .lock()
            .unwrap()
            .hosts
            .get(&id)
            .map(|live| live.trace.clone())
    }

    pub(super) fn finish(&self, id: u64) -> Option<TimedTrace> {
        self.recording.active.lock().unwrap().hosts.remove(&id)
    }

    pub(super) fn observe_path(
        &self,
        id: u64,
        path: Option<maka_remote_client::PathSummary>,
    ) -> Option<TimedTrace> {
        let mut active = self.recording.active.lock().unwrap();
        let live = active.hosts.get_mut(&id)?;
        Some(TimedTrace {
            trace: live.trace.update_path(path)?,
            started: live.started,
        })
    }

    pub(super) fn observe_keepalive(
        &self,
        id: u64,
        stats: &maka_remote_client::ConnectionStats,
        now: Instant,
        force: bool,
    ) -> Option<TimedTrace> {
        let mut active = self.recording.active.lock().unwrap();
        let live = active.hosts.get_mut(&id)?;
        Some(TimedTrace {
            trace: live.trace.update_keepalive(stats, now, force)?,
            started: live.started,
        })
    }

    pub(super) fn directory(&self, trace: Trace, checkpoint: bool) -> Option<DirectoryTrace<'_>> {
        let id = trace.attempt?;
        let mut active = self.recording.active.lock().unwrap();
        if self.epoch() != trace.epoch {
            return None;
        }
        let started = Instant::now();
        if checkpoint {
            self.push(trace.epoch, trace.event("directory", started, "observed"));
        }
        active.directories.insert(
            id,
            DirectoryRequest {
                live: TimedTrace { trace, started },
                part_started: started,
                parts: Vec::new(),
            },
        );
        Some(DirectoryTrace { recorder: self, id })
    }

    pub(super) fn push(&self, ticket: u64, mut event: Value) {
        event["at"] = json!(now());
        if ticket != 0
            && ticket == self.epoch()
            && self.tx.try_send(Message::Record(ticket, event)).is_err()
        {
            log::warn!("Connection diagnostic writer unavailable; event not recorded");
        }
    }

    pub(super) async fn export(
        &self,
        filtered: Option<String>,
    ) -> Result<tempfile::TempDir, String> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .try_send(Message::Export(filtered, tx))
            .map_err(error)?;
        rx.await.map_err(error)?.map_err(error)
    }

    pub(super) async fn request(&self, data: Value) -> Result<Value, String> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .try_send(Message::Request(decode(data)?, tx))
            .map_err(error)?;
        rx.await.map_err(error)?
    }
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock before epoch")
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn append(s: &mut Store, mut event: Value, at: u64) -> io::Result<()> {
        event["at"] = json!(at);
        s.append(&event, at)
    }
    fn event() -> Value {
        json!({"source":"saved","stage":"waitConnected","outcome":"observed","attempt":1})
    }

    #[test]
    fn disabled_by_default_and_restart_recovers_last_complete_stage() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("logs");
        let mut s = Store::open(dir.clone()).unwrap();
        let at = now();
        append(&mut s, event(), at).unwrap();
        assert!(!dir.exists());
        s.configure(
            Policy {
                enabled: true,
                ..Policy::default()
            },
            at,
        )
        .unwrap();
        append(&mut s, json!({"stage":"channel","attempt":1}), at).unwrap();
        append(&mut s, event(), at + 1).unwrap();
        let file = s.volumes[0].id.clone();
        OpenOptions::new()
            .append(true)
            .open(dir.join(&file))
            .unwrap()
            .write_all(b"{\"partial")
            .unwrap();
        let mut s = Store::open(dir).unwrap();
        let rows = s.read(&file).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["stage"], "waitConnected");
        assert_eq!(rows[0]["outcome"], "observed");
        append(&mut s, event(), at + 2).unwrap();
        assert_eq!(s.volumes.len(), 2);
        s.configure(
            Policy {
                enabled: false,
                hours: 1,
                mb: 1,
            },
            at + 3,
        )
        .unwrap();
        append(&mut s, event(), at + 4).unwrap();
        s.prune(at + 3600001, 0).unwrap();
        assert!(s.read(&file).unwrap().is_empty());
        s.prune(at + 3600002, 0).unwrap();
        assert!(s.volumes.is_empty());
    }

    #[test]
    fn export_distinguishes_slow_success_from_route_and_handshake_deadlines() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = Store::open(temp.path().join("logs")).unwrap();
        let at = now();
        store
            .configure(
                Policy {
                    enabled: true,
                    ..Policy::default()
                },
                at,
            )
            .unwrap();
        let cases = [
            ("Mac", "automatic", 8457, 92, 267, 8096, 1),
            ("Mac", "automatic", 8511, 35, 52, 8423, 0),
            ("EQ12", "automatic", 8342, 42, 55, 8244, 0),
            ("Mac", "server", 5000, 24, 66, 4910, 0),
            ("Mac", "server", 5001, 27, 4974, 0, 0),
        ];
        for (id, (name, source, ms, endpoint, route, wait, validate)) in
            cases.into_iter().enumerate()
        {
            let automatic = source == "automatic";
            let mut timings = vec![("endpoint", endpoint), ("route", route)];
            if wait != 0 {
                timings.extend([("channel", 0), ("sendConnect", 0), ("waitConnected", wait)]);
            }
            if automatic {
                timings.push(("validate", validate));
            }
            let mut row = json!({"attempt":id+1,"source":source,"name":name,"root":format!("test-{name}"),"stage":timings.last().unwrap().0,"timings":timings,"ms":ms,"outcome":if automatic{"ok"}else{"timedOut"},"context":{"quicOpenBiMs":15000}});
            if !automatic {
                row["context"]["serverDialTotalMs"] = json!(5000);
            }
            if wait != 0 {
                row["route"] = json!("relay");
                row["address"] = json!(if automatic {
                    "192.0.2.1:19443"
                } else {
                    "192.0.2.2:3340"
                });
            }
            append(&mut store, row, at + id as u64).unwrap();
        }
        append(
            &mut store,
            json!({"source":"server","stage":"directory","outcome":"timedOut","ms":15001}),
            at + 5,
        )
        .unwrap();
        append(&mut store, json!({"source":"saved","stage":"waitConnected","outcome":"observed","attempt":7,"ms":44}), at + 6).unwrap();
        let dir = store.export(None).unwrap();
        let text = fs::read_to_string(dir.path().join(DIAGNOSTICS_FILE)).unwrap();
        let (timeline, raw) = text.split_once("--- Raw JSONL").unwrap();
        let (facts, summary) = timeline.split_once("--- Failures").unwrap();
        for wait in [8096, 8423, 8244] {
            assert!(facts.lines().any(|line| line.contains("validate ok")
                && line.contains(&format!("waitConnected={wait}ms"))
                && !line.contains("server dial")));
        }
        assert!(facts.contains("route=4974ms server dial total budget=5000ms"));
        assert!(facts.contains("waitConnected=4910ms server dial total budget=5000ms"));
        assert!(summary.contains("server route timedOut: route not established"));
        assert!(summary.contains("server waitConnected timedOut: Connect written locally"));
        assert!(summary.contains("server directory timedOut: Server directory/health"));
        assert!(!summary.contains("automatic") && !summary.contains("observed"));
        assert_eq!(raw.lines().filter(|line| line.starts_with('{')).count(), 7);
        println!("{timeline}");
    }

    #[test]
    fn export_preserves_every_volume_above_one_mib_and_rejects_short_reads() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = Store::open(temp.path().join("logs")).unwrap();
        let at = now();
        store
            .configure(
                Policy {
                    enabled: true,
                    ..Policy::default()
                },
                at,
            )
            .unwrap();
        for n in 0..12 {
            append(&mut store, json!({"name":"x".repeat(100000),"n":n}), at + n).unwrap();
        }
        store.configure(Policy::default(), at + 12).unwrap();
        let dir = store.export(None).unwrap();
        let text = fs::read_to_string(dir.path().join("Maka-Diagnostics.txt")).unwrap();
        assert!(text.len() > nsh_extra::share::MAX_TEXT_BYTES);
        let records: Vec<_> = text
            .lines()
            .filter(|s| !s.starts_with("---"))
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect();
        assert_eq!(records.len(), 12);
        for (n, row) in records.iter().enumerate() {
            assert_eq!(
                row,
                &json!({"name":"x".repeat(100000),"n":n,"at":at+n as u64})
            );
        }
        fs::write(store.dir.join(&store.volumes[1].id), b"short").unwrap();
        assert!(store.export(None).is_err());
    }

    #[test]
    fn failed_new_volume_preserves_previous_launch_for_read_and_export() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("logs");
        let at = now();
        let mut s = Store::open(dir.clone()).unwrap();
        s.configure(
            Policy {
                enabled: true,
                ..Policy::default()
            },
            at,
        )
        .unwrap();
        append(&mut s, event(), at).unwrap();
        let mut s = Store::open(dir.clone()).unwrap();
        let saved = temp.path().join("saved");
        fs::rename(&dir, &saved).unwrap();
        assert!(append(&mut s, event(), at + 1).is_err());
        fs::rename(saved, dir).unwrap();
        let id = &s.volumes[0].id;
        let rows = s.read(id).unwrap();
        assert_eq!(rows.len(), 1);
        let exported = s.export(None).unwrap();
        let text = fs::read_to_string(exported.path().join(DIAGNOSTICS_FILE)).unwrap();
        assert_eq!(
            text.split_once("--- Raw JSONL\n").unwrap().1,
            format!("--- Volume 1 | {at} ---\n{}\n", rows[0])
        );
    }

    #[tokio::test]
    async fn restart_and_clear_sweep_interrupted_full_and_filtered_exports() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("logs");
        let mut s = Store::open(dir.clone()).unwrap();
        s.configure(
            Policy {
                enabled: true,
                ..Policy::default()
            },
            now(),
        )
        .unwrap();
        append(&mut s, event(), now()).unwrap();
        let full = s.export(None).unwrap().keep();
        let filtered = s.export(Some("filtered".into())).unwrap().keep();
        assert_eq!(
            fs::read_to_string(filtered.join(DIAGNOSTICS_FILE)).unwrap(),
            "filtered"
        );
        drop(s);
        let r = Recorder::open(dir.clone(), HostChannel::new()).unwrap();
        assert!(!full.exists() && !filtered.exists());
        let full = r.export(None).await.unwrap().keep();
        let filtered = r.export(Some("filtered".into())).await.unwrap().keep();
        r.request(json!({"kind":"clear"})).await.unwrap();
        assert!(!full.exists() && !filtered.exists());
        assert!(dir.join("policy.json").is_file());
    }

    #[test]
    fn old_share_cleanup_only_removes_diagnostics() {
        let temp = tempfile::tempdir().unwrap();
        let old = temp.path().join("maka-export-fixture");
        fs::create_dir(&old).unwrap();
        fs::write(old.join(DIAGNOSTICS_FILE), b"fixture").unwrap();
        fs::write(old.join("message.txt"), b"other").unwrap();
        fs::write(temp.path().join(DIAGNOSTICS_FILE), b"unrelated").unwrap();
        clean_previous_exports(temp.path()).unwrap();
        assert!(!old.join(DIAGNOSTICS_FILE).exists());
        assert!(old.join("message.txt").exists());
        assert!(temp.path().join(DIAGNOSTICS_FILE).exists());
    }

    #[test]
    fn smaller_budget_evicts_oldest_files_even_while_disabled() {
        let temp = tempfile::tempdir().unwrap();
        let mut s = Store::open(temp.path().join("logs")).unwrap();
        let at = now();
        s.configure(
            Policy {
                enabled: true,
                ..Policy::default()
            },
            at,
        )
        .unwrap();
        for n in 0..12 {
            append(&mut s, json!({"name":"x".repeat(100000),"n":n}), at + n).unwrap();
        }
        let first = s.volumes[0].id.clone();
        s.configure(
            Policy {
                enabled: false,
                mb: 1,
                hours: 24,
            },
            at + 12,
        )
        .unwrap();
        assert!(s.bytes <= 1_000_000);
        assert!(!s.dir.join(first).exists());
        assert_eq!(s.read(&s.volumes.back().unwrap().id).unwrap()[0]["n"], 11);
        assert!(
            s.configure(
                Policy {
                    hours: 0,
                    ..Policy::default()
                },
                at
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn clear_is_a_barrier_for_queued_and_in_flight_records() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("logs");
        let r = Recorder::open(dir.clone(), HostChannel::new()).unwrap();
        let configure =
            |enabled| json!({"kind":"configure","policy":{"enabled":enabled,"hours":6,"mb":1}});
        r.request(configure(true)).await.unwrap();
        let epoch = r.epoch();
        r.push(epoch, event());
        r.request(json!({"kind":"clear"})).await.unwrap();
        r.push(epoch, event());
        assert_eq!(
            r.request(json!({"kind":"list"})).await.unwrap()["volumes"],
            json!([])
        );
        let active = r.epoch();
        r.push(active, event());
        r.request(configure(false)).await.unwrap();
        r.push(active, json!({"stage":"discard"}));
        let snapshot = r.request(json!({"kind":"list"})).await.unwrap();
        let rows = r
            .request(json!({"kind":"read","id":snapshot["volumes"][0]["id"]}))
            .await
            .unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["stage"], "waitConnected");
        drop(r);
        let s = Store::open(dir).unwrap();
        assert!(!s.policy.enabled);
        assert_eq!((s.policy.hours, s.policy.mb), (6, 1));
    }
}
