//! `process`: desktop subprocesses owned by one VM, and the VM's process
//! metadata (`platform`, `arch`, `env`, `dataDir`, `cacheDir`, `exit`).
//! `nsh-js` makes the module's default object the global `process` and
//! adds `nextTick` (a JS job).
//!
//! A child runs under a supervisor thread with a reader per pipe and a
//! writer for stdin; they never touch the VM. Output goes through a channel
//! to a task of the core, which posts it to the app's listeners, or, for
//! `run`, captures it. The VM's children are a [`Local`]: when the VM goes,
//! every child is killed at once and the supervisors are joined together.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

use crate::element::{
    CallCx, Callback, Instance, JsError, JsObject, JsValue, Later, Local, PropEnum, PropError,
    System, TsTypes, class, codes, module,
};

/// Subprocesses owned by this app's VM, and its process metadata.
#[module]
pub(crate) struct Process;

#[module(flat, default)]
impl Process {
    /// The native operating system's name, as Rust's `std::env::consts::OS`
    /// and gpui-shell's say it: `"macos"`, `"windows"`, `"linux"`, `"ios"`,
    /// `"android"` (not Node's `"darwin"` / `"win32"`); `"harmonyos"` on
    /// HarmonyOS, which Rust's target calls Linux.
    #[allow(non_upper_case_globals)]
    pub(crate) const platform: &'static str = super::os::SYSTEM;
    /// The native CPU architecture's name, as Rust's
    /// `std::env::consts::ARCH` and gpui-shell's say it: `"aarch64"`,
    /// `"x86_64"` (not Node's `"arm64"` / `"x64"`).
    #[allow(non_upper_case_globals)]
    pub(crate) const arch: &'static str = std::env::consts::ARCH;

    /// Runs `command` (a program the installed app ships, as
    /// `asset:/<path>`, or one capabilities.process.execute grants; no
    /// shell) and captures up to 8 MiB per stream, with a default 30-second
    /// deadline. A child's environment is PATH, HOME, USERPROFILE,
    /// SystemRoot, TEMP, TMP, TMPDIR, LANG, LC_*, APPDATA, LOCALAPPDATA,
    /// PATHEXT, ComSpec and ProgramFiles from the host, plus the
    /// names capabilities.process.env grants; never the whole host
    /// environment. Every failure rejects: a command that is neither (or a
    /// `cwd` outside capabilities.fs.write) with `code` `ERR_ACCESS_DENIED`, a platform
    /// without processes with `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`, a
    /// launch failure with the OS's code (`ENOENT`), the deadline with
    /// `ETIMEDOUT`, output past the limit with
    /// `ERR_CHILD_PROCESS_STDIO_MAXBUFFER`.
    pub(crate) fn run(
        command: String,
        args: Option<Vec<String>>,
        options: Option<RunOptions>,
        sys: System,
        cx: CallCx<'_>,
    ) -> Result<Later<CommandOutput>, JsError> {
        let options = options.unwrap_or_default();
        let launch = native::Launch::new(
            &sys,
            command,
            args.unwrap_or_default(),
            options.cwd,
            timeout(options.timeout_ms)?.or(Some(RUN_TIMEOUT)),
        )?;
        #[cfg(not(target_arch = "wasm32"))]
        return Ok(native::run(&sys, launch, cx));
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (launch, cx);
            Err(unavailable())
        }
    }

    /// Starts `command` as `run` does and streams its decoded UTF-8 output,
    /// or complete lines with `lines: true`; stdin is closed unless
    /// `stdin: "pipe"`. Listeners get the event's payload only (gpui-shell's
    /// also get a context). It throws what `run` rejects with before the
    /// launch.
    pub(crate) fn spawn(
        command: String,
        args: Option<Vec<String>>,
        options: Option<SpawnOptions>,
        sys: System,
        cx: CallCx<'_>,
    ) -> Result<ChildProcess, JsError> {
        let options = options.unwrap_or_default();
        let launch = native::Launch::new(
            &sys,
            command,
            args.unwrap_or_default(),
            options.cwd,
            timeout(options.timeout_ms)?,
        )?;
        #[cfg(not(target_arch = "wasm32"))]
        return native::spawn(
            &sys,
            launch,
            options.stdin == Some(Stdin::Pipe),
            options.lines.unwrap_or(false),
            cx,
        );
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (launch, cx);
            Err(unavailable())
        }
    }

    /// Asks the host to exit (capabilities.process.exit); never exits the
    /// host process directly. Throws `ERR_ACCESS_DENIED` (`permission`
    /// `"process"`, `resource` `"exit"`) when not granted, and
    /// `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` when the host takes no exit
    /// requests.
    pub(crate) fn exit(code: Option<i32>, sys: System) -> Result<(), JsError> {
        if !sys.access.allows_exit() {
            return Err(JsError::access_denied(
                "process.exit() is not granted; set capabilities.process.exit to true in the \
                 manifest",
                "process",
                "exit",
            ));
        }
        let handler = sys.exit.ok_or_else(|| {
            JsError::Error(
                "process.exit() is granted but this host installed no exit request handler".into(),
            )
            .with_code(codes::UNAVAILABLE)
        })?;
        handler(code.unwrap_or(0));
        Ok(())
    }

    /// The environment variables the app may read: the default metadata
    /// names and those capabilities.process.env grants; a new object each
    /// time.
    #[getter]
    pub(crate) fn env(sys: System) -> BTreeMap<String, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = sys;
            BTreeMap::new()
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            std::env::vars_os()
                .filter_map(|(name, value)| {
                    Some((name.into_string().ok()?, value.into_string().ok()?))
                })
                .filter(|(name, _)| sys.access.allows_env(name))
                .collect()
        }
    }

    /// The app's own data directory, `null` when the host has none.
    #[getter]
    pub(crate) fn data_dir(sys: System) -> Option<String> {
        sys.data_dir.map(|dir| dir.to_string_lossy().into_owned())
    }

    /// The app's own cache directory, `null` when the host has none (the
    /// web, disk caching off).
    #[getter]
    pub(crate) fn cache_dir() -> Option<String> {
        crate::app_dirs::cache_dir().map(|dir| dir.to_string_lossy().into_owned())
    }

    /// The file the app's log lines are written to (a packaged desktop
    /// app's rolling log in its data directory), `null` when they go to the
    /// platform's log only.
    #[getter]
    pub(crate) fn log_file() -> Option<String> {
        crate::log_file::path().map(|file| file.to_string_lossy().into_owned())
    }
}

/// Options of `run`.
#[derive(Debug, Clone, Default, JsObject)]
pub(crate) struct RunOptions {
    /// An existing directory within a capabilities.fs.write root (the child
    /// may write there); defaults to the app's data directory, created when
    /// missing.
    cwd: Option<String>,
    /// Kills the process tree after this many milliseconds; `run` defaults
    /// to 30 seconds.
    timeout_ms: Option<f64>,
}

/// Options of `spawn`.
#[derive(Debug, Clone, Default, JsObject)]
pub(crate) struct SpawnOptions {
    /// As `run`'s.
    cwd: Option<String>,
    /// As `run`'s; a spawned child has no deadline by default.
    timeout_ms: Option<f64>,
    /// `"pipe"` lets `write` and `end` feed stdin; it is closed otherwise.
    stdin: Option<Stdin>,
    /// Delivers complete lines (without `\n` or `\r\n`) instead of chunks.
    lines: Option<bool>,
}

/// A child's stdin.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
pub(crate) enum Stdin {
    /// Written by `write`, closed by `end`.
    Pipe,
    /// Closed at once.
    #[default]
    Null,
}

/// What `run` resolves with.
#[derive(Debug, Clone, Default, JsObject)]
pub(crate) struct CommandOutput {
    /// The exit status, `null` when a signal ended the child.
    code: Option<i32>,
    /// The signal that ended it (`"SIGTERM"`), `null` when it exited.
    signal: Option<String>,
    stdout: String,
    stderr: String,
}

/// How a spawned child ended.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub(crate) struct ExitResult {
    /// The exit status, `null` when a signal ended it.
    code: Option<i32>,
    /// The signal that ended it (`"SIGTERM"`).
    signal: Option<String>,
    /// Why the runtime ended it (a timeout, an over-long line): the message
    /// `run` would reject with; absent otherwise.
    #[prop(skip_none)]
    error: Option<String>,
    /// The `code` of `error`, as `run`'s rejection carries it (`ETIMEDOUT`,
    /// `ERR_CHILD_PROCESS_STDIO_MAXBUFFER`); absent with it.
    #[prop(skip_none)]
    error_code: Option<String>,
}

/// A child's events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub(crate) enum ChildEvent {
    Stdout,
    Stderr,
    Exit,
}

/// The output events (`on`'s first overload).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub(crate) enum OutputEvent {
    Stdout,
    Stderr,
}

/// The exit event (`on`'s second overload).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub(crate) enum ExitEvent {
    Exit,
}

/// What a listener gets: output text, or the exit.
#[derive(Debug, Clone)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) enum Payload {
    Text(String),
    Exit(ExitResult),
}

impl JsValue for Payload {
    fn ts_type(types: &mut TsTypes) -> String {
        format!("string | {}", ExitResult::ts_type(types))
    }

    fn from_js(value: crate::element::JsIn<'_>) -> Result<Self, PropError> {
        Err(value.expected("no value (a payload goes to JS only)"))
    }

    fn to_js<'a>(
        &self,
        host: &'a dyn crate::element::JsHost,
    ) -> Result<crate::element::JsOwned<'a>, PropError> {
        match self {
            Payload::Text(text) => text.to_js(host),
            Payload::Exit(exit) => exit.to_js(host),
        }
    }
}

/// A child process started by `spawn`.
#[class]
pub(crate) struct ChildProcess {
    pid: u32,
    child: Rc<Child>,
}

#[class]
impl ChildProcess {
    /// The child's process id.
    #[getter]
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    /// Calls `handler` with each piece (or line) of output, or once with
    /// the exit after the final output (at once when the child has exited).
    #[overload(fn(event: OutputEvent, #[args(text)] handler: Callback<String>) -> Instance<ChildProcess>)]
    #[overload(fn(event: ExitEvent, #[args(result)] handler: Callback<ExitResult>) -> Instance<ChildProcess>)]
    pub(crate) fn on(
        this: Instance<Self>,
        event: ChildEvent,
        #[args(payload)] handler: Callback<Payload>,
    ) -> Result<Instance<Self>, JsError> {
        let child = this.with(|c| c.child.clone());
        let exited = child.exited.borrow().clone();
        if let Some(exit) = exited {
            if event == ChildEvent::Exit {
                handler.call(Payload::Exit(exit)).map_err(JsError::Error)?;
            }
            return Ok(this);
        }
        let mut listeners = child.listeners.borrow_mut();
        let list = &mut listeners[event as usize];
        if list.len() >= MAX_LISTENERS {
            return Err(JsError::Error(format!(
                "a child takes at most {MAX_LISTENERS} listeners per event"
            ))
            .with_code(codes::QUOTA_EXCEEDED));
        }
        list.push(handler);
        drop(listeners);
        Ok(this)
    }

    /// Queues UTF-8 for stdin (`stdin: "pipe"`); at most 1 MiB may wait
    /// (`ERR_NSH_QUOTA_EXCEEDED` past it; `EPIPE` once the child is gone).
    pub(crate) fn write(&self, text: String) -> Result<(), JsError> {
        if !self.child.stdin_open.get() {
            return Err(JsError::Type(
                "ChildProcess.write needs stdin:\"pipe\" and an open stdin".into(),
            ));
        }
        #[cfg(not(target_arch = "wasm32"))]
        return native::write(&self.child, text);
        #[cfg(target_arch = "wasm32")]
        {
            let _ = text;
            Err(unavailable())
        }
    }

    /// Closes stdin.
    pub(crate) fn end(&self) {
        if self.child.stdin_open.replace(false) {
            #[cfg(not(target_arch = "wasm32"))]
            native::close_stdin(&self.child);
        }
    }

    /// Ends the whole process tree: SIGTERM to its process group, SIGKILL
    /// after 250 ms; on Windows its job ends at once.
    pub(crate) fn kill(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        native::kill(&self.child);
    }
}

/// `run`'s deadline when none is given.
const RUN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const MAX_LISTENERS: usize = 64;

/// What a platform without processes fails with.
fn unavailable() -> JsError {
    JsError::Error("process is available on desktop hosts".into()).with_code(codes::UNAVAILABLE)
}

fn timeout(ms: Option<f64>) -> Result<Option<std::time::Duration>, JsError> {
    match ms {
        None => Ok(None),
        Some(ms) if ms.is_finite() && ms > 0.0 && ms <= u32::MAX as f64 => {
            Ok(Some(std::time::Duration::from_secs_f64(ms / 1000.0)))
        }
        Some(_) => Err(JsError::Type(
            "process timeoutMs must be a positive number of milliseconds".into(),
        )),
    }
}

/// One spawned child as its object and its task see it.
pub(crate) struct Child {
    /// stdout, stderr and exit listeners, released at the exit.
    listeners: RefCell<[Vec<Callback<Payload>>; 3]>,
    /// How it ended, once it has.
    exited: RefCell<Option<ExitResult>>,
    stdin_open: Cell<bool>,
    #[cfg(not(target_arch = "wasm32"))]
    control: native::Control,
}

/// The VM's children: killed and joined when the VM goes.
#[derive(Default)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) struct Children {
    #[cfg(not(target_arch = "wasm32"))]
    inner: native::Children,
    /// Children started, for their ids.
    next: Cell<u64>,
}

impl Local for Children {
    fn close(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        self.inner.close();
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::{
        cell::{Cell, RefCell},
        ffi::OsString,
        io::{Read, Write},
        path::{Path, PathBuf},
        process::{Child as StdChild, Command, ExitStatus, Stdio},
        rc::Rc,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
            mpsc,
        },
        thread::{self, JoinHandle},
        time::{Duration, Instant},
    };

    use tokio::sync::mpsc as channel;

    use super::{Child, ChildEvent, ChildProcess, CommandOutput, ExitResult, Payload};
    use crate::{
        access::{Access, env_names_match},
        element::{CallCx, Held, JsError, Later, System, codes},
        image::AssetBase,
    };

    /// Output one VM holds in flight, and what `run` captures per stream
    /// (and the longest line `lines: true` delivers).
    const QUEUE_BYTES: usize = 8 * 1024 * 1024;
    const MAX_CHILDREN: usize = 32;
    /// The [`crate::element::Quotas`] kind children count under.
    const CHILDREN: &str = "process.children";
    /// How long a child has to exit after it is asked to before it is killed.
    const GRACE: Duration = Duration::from_millis(250);
    /// How long a killed child may take to exit before its supervisor gives
    /// it up: a child of another user (setuid) cannot be signalled.
    const ABANDON: Duration = Duration::from_secs(2);
    /// stdin queued for one child.
    const MAX_STDIN: usize = 1024 * 1024;
    /// Host variables every child gets; others only when
    /// `capabilities.process.env` grants them. Names match regardless of
    /// case; `LC_*` are included too. The Windows names are system folders
    /// and lookup settings, not user secrets: without `APPDATA` and
    /// `LOCALAPPDATA`, CLIs installed by npm or mise lose their config and
    /// data directories and fail as if they were not installed.
    const CHILD_ENV: &[&str] = &[
        "PATH",
        "HOME",
        "USERPROFILE",
        "SYSTEMROOT",
        "TEMP",
        "TMP",
        "TMPDIR",
        "LANG",
        "APPDATA",
        "LOCALAPPDATA",
        "PATHEXT",
        "COMSPEC",
        "PROGRAMFILES",
    ];

    pub(super) enum Input {
        Write(Vec<u8>),
        Close,
        Kill,
    }
    pub(super) enum Event {
        Output(bool, String),
        /// Its status, its signal, and why the runtime ended it.
        Exit(Option<i32>, Option<i32>, Option<JsError>),
    }

    /// The VM's side of its children.
    #[derive(Default)]
    pub(super) struct Children {
        /// Set when the VM goes: supervisors kill at once, readers stop.
        stopped: Arc<AtomicBool>,
        /// Output queued for the VM, across its children.
        queued: Arc<AtomicUsize>,
        /// Each running child's id, input and supervisor.
        running: RefCell<Vec<Running>>,
    }

    impl Children {
        /// Every supervisor is told before any is joined, and kills at once
        /// (no grace) when the VM stops, so teardown takes about as long as
        /// one child does.
        pub(super) fn close(&self) {
            self.stopped.store(true, Ordering::Release);
            let running = std::mem::take(&mut *self.running.borrow_mut());
            for (_, input, ..) in &running {
                let _ = input.send(Input::Kill);
            }
            for (_, _, worker, _) in running {
                if let Some(worker) = worker {
                    let _ = worker.join();
                }
            }
        }

        /// Forgets a child that exited, joining its supervisor (which sent
        /// the exit as its last act).
        fn finished(&self, id: u64) {
            let worker = {
                let mut running = self.running.borrow_mut();
                running
                    .iter()
                    .position(|(i, ..)| *i == id)
                    .and_then(|at| running.remove(at).2)
            };
            if let Some(worker) = worker {
                let _ = worker.join();
            }
        }
    }

    /// A running child: its id, input, supervisor and place in the VM's
    /// quota of children.
    type Running = (u64, mpsc::Sender<Input>, Option<JoinHandle<()>>, Held);

    /// A started child: its id and pid, its control, its events and the
    /// VM's children it is one of.
    type Started = (
        u64,
        u32,
        Control,
        channel::UnboundedReceiver<Event>,
        Rc<super::Children>,
    );

    /// What the object and its task use to reach the child.
    pub(super) struct Control {
        input: mpsc::Sender<Input>,
        queued_input: Arc<AtomicUsize>,
    }

    /// A checked launch: the command, its arguments, where and how long.
    pub(super) struct Launch {
        pub(super) command: String,
        pub(super) args: Vec<String>,
        cwd: PathBuf,
        timeout: Option<Duration>,
        env: Vec<(OsString, OsString)>,
    }

    impl Launch {
        pub(super) fn new(
            sys: &System,
            command: String,
            args: Vec<String>,
            cwd: Option<String>,
            timeout: Option<Duration>,
        ) -> Result<Self, JsError> {
            if !cfg!(any(
                target_os = "linux",
                target_os = "macos",
                target_os = "windows"
            )) || !sys.os.is_desktop()
            {
                return Err(super::unavailable());
            }
            if command.is_empty() || command.contains('\0') {
                return Err(JsError::Type("invalid executable".into()));
            }
            // The installed app's own programs are its code and need no
            // grant. Any other command does, by the name the app's source
            // writes: the path of a shipped file is the package's business.
            let granted = sys.access.allows_process(&command);
            let installed = (!granted).then(|| installed_program(sys, &command));
            let command = match installed.flatten() {
                Some(program) => program,
                None => {
                    let program = shipped_file(sys.asset_base.as_ref(), command.clone())?;
                    if !granted {
                        return Err(JsError::access_denied(
                            format!("`{command}` is not granted by capabilities.process.execute"),
                            "process",
                            command,
                        ));
                    }
                    program
                }
            };
            if args.len() > 4096 {
                return Err(JsError::Type("too many arguments".into()));
            }
            let args = args
                .into_iter()
                .map(|arg| shipped_file(sys.asset_base.as_ref(), arg))
                .collect::<Result<_, _>>()?;
            let cwd = match cwd {
                // A child may write where it runs: its directory needs a write grant.
                Some(cwd) => sys
                    .access
                    .authorize_file_with_paths(
                        Path::new(&cwd),
                        &sys.data_dir.clone().unwrap_or_default(),
                        &sys.paths,
                        true,
                    )
                    .map_err(|e| match e {
                        crate::access::FileRefusal::NotGranted(why) => {
                            JsError::access_denied(format!("cwd `{cwd}`: {why}"), "fs", &cwd)
                        }
                        e => JsError::Type(format!("cwd `{cwd}`: {e}")),
                    })?,
                // The app's own data directory, which needs no grant.
                None => {
                    let dir = sys.data_dir.clone().ok_or_else(|| {
                        JsError::Type(
                            "this host configured no app data directory for a default cwd; \
                             pass options.cwd"
                                .into(),
                        )
                    })?;
                    std::fs::create_dir_all(&dir).map_err(|e| {
                        let message = format!("could not create the app data directory: {e}");
                        match crate::element::io_code(&e) {
                            Some(code) => JsError::Error(message).with_code(code),
                            None => JsError::Error(message),
                        }
                    })?;
                    dir
                }
            };
            if !cwd.is_dir() {
                let code = if cwd.exists() { "ENOTDIR" } else { "ENOENT" };
                return Err(JsError::Error("cwd must be an existing directory".into())
                    .with_code(code)
                    .with("path", cwd.to_string_lossy().into_owned()));
            }
            Ok(Self {
                command,
                args,
                cwd,
                timeout,
                env: child_env(&sys.access),
            })
        }
    }

    /// The path of the file an `asset:/<path>` command or argument names,
    /// where the host put it (`base`); any other text as it is. A path with a root
    /// (`asset://bin/sh` strips to `/bin/sh`) or a `..` would leave the
    /// asset directories, and a file that has left them through a link is
    /// not the app's either.
    fn shipped_file(base: Option<&AssetBase>, text: String) -> Result<String, JsError> {
        let Some(path) = text.strip_prefix("asset:/") else {
            return Ok(text);
        };
        if path.split('/').any(|part| part == "..") {
            return Err(JsError::Type("an asset path may not contain `..`".into()));
        }
        // A drive (`C:`) and `\\` are Windows' ways to write a root.
        if path.is_empty() || path.starts_with('/') || path.contains([':', '\\']) {
            return Err(JsError::Type(format!(
                "`{text}` does not name a file the app ships: write asset:/<path>"
            )));
        }
        let missing = |why: &str| {
            Err(
                JsError::Error(format!("`{text}` names a bundled file, and {why}"))
                    .with_code("ENOENT"),
            )
        };
        let base = match base {
            None => return missing("this host resolves no asset paths (run the packaged app)"),
            Some(AssetBase::Http(_)) => {
                return missing(
                    "in development the app's assets are served over HTTP: run the packaged app",
                );
            }
            Some(base) => base,
        };
        // The first directory that has the file, which must still be one of
        // their files once the links of both are resolved.
        match base
            .file(path)
            .filter(|file| file.is_file() && base.confines(file))
        {
            // Rebuilt from its parts for the platform's own separators:
            // `cmd.exe` takes a `/` for a switch.
            Some(file) => {
                let file: PathBuf = file.components().collect();
                Ok(file.to_string_lossy().into_owned())
            }
            None => Err(JsError::Error(format!("the app ships no `{text}`")).with_code("ENOENT")),
        }
    }

    /// The program the installed app ships as `command`, an `asset:/` name
    /// ([`installed_assets`](crate::access::TrustedPaths::installed_assets)).
    /// It is looked for there alone: a downloaded package or an extension
    /// that has a file of that name neither replaces nor hides it.
    fn installed_program(sys: &System, command: &str) -> Option<String> {
        let dir = sys.paths.installed_assets.clone()?;
        command.starts_with("asset:/").then_some(())?;
        shipped_file(Some(&AssetBase::Directory(dir)), command.to_owned()).ok()
    }

    /// The host variables a child gets: [`CHILD_ENV`], `LC_*`, and the names
    /// both the app's `capabilities.process.env` and its host grant list.
    fn child_env(access: &Access) -> Vec<(OsString, OsString)> {
        let listed = |names: &[String], name: &str| names.iter().any(|n| env_names_match(n, name));
        std::env::vars_os()
            .filter(|(name, _)| {
                let Some(name) = name.to_str() else {
                    return false;
                };
                CHILD_ENV.iter().any(|n| env_names_match(n, name))
                    || name.get(..3).is_some_and(|p| env_names_match(p, "LC_"))
                    || (listed(&access.declared.process.env, name)
                        && access
                            .granted
                            .as_ref()
                            .is_none_or(|g| listed(&g.process.env, name)))
            })
            .collect()
    }

    /// Node's properties of a launch failure of `command`: `syscall`
    /// (`spawn <command>`) and `path`.
    pub(super) fn spawn_error(error: JsError, command: &str) -> JsError {
        error
            .with("syscall", format!("spawn {command}"))
            .with("path", command)
    }

    pub(super) fn resolve_executable(command: &str) -> Result<PathBuf, JsError> {
        let path = Path::new(command);
        if path.is_absolute() {
            return executable(path);
        }
        // On Windows `:` names a drive (`C:tool.exe` is relative to that
        // drive's current directory, and joined to a PATH directory it
        // replaces it) or a stream: neither is a bare name.
        if command.contains(['/', '\\']) || (cfg!(windows) && command.contains(':')) {
            return Err(JsError::Type(
                "use a bare executable name or an absolute path".into(),
            ));
        }
        let host_path = std::env::var_os("PATH")
            .ok_or_else(|| JsError::Error("host PATH is unset".into()).with_code("ENOENT"))?;
        resolve_in(command, &host_path)
    }

    /// Bare name `command` in the absolute directories of `host_path`.
    pub(super) fn resolve_in(
        command: &str,
        host_path: &std::ffi::OsStr,
    ) -> Result<PathBuf, JsError> {
        for directory in std::env::split_paths(host_path).filter(|p| p.is_absolute()) {
            let candidate = directory.join(command);
            // Windows runs no file without an extension: a name without one
            // is a program, `.com` then `.exe` (PATHEXT's default order), as
            // Node finds it. The file of that name beside it is not taken
            // (npm puts a shell script `codex` next to `codex.cmd`). Batch
            // files are not either: they run through a granted cmd.exe,
            // whose quoting the app then controls.
            #[cfg(target_os = "windows")]
            if candidate.extension().is_none() {
                for extension in ["com", "exe"] {
                    if let Ok(path) = executable(&candidate.with_extension(extension)) {
                        return Ok(path);
                    }
                }
                continue;
            }
            if let Ok(path) = executable(&candidate) {
                return Ok(path);
            }
        }
        Err(JsError::Error(format!(
            "executable `{command}` was not found in the host PATH"
        ))
        .with_code("ENOENT"))
    }

    fn executable(path: &Path) -> Result<PathBuf, JsError> {
        let metadata = std::fs::metadata(path)?;
        if !metadata.is_file() {
            return Err(JsError::Error("executable is not a file".into()).with_code("EACCES"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return Err(JsError::Error("file is not executable".into()).with_code("EACCES"));
            }
        }
        Ok(crate::access::canonicalize(path)?)
    }

    /// Launches `launch` under a supervisor: its id, pid, control and
    /// events, or a launch failure with Node's properties (`code`,
    /// `syscall`, `path`). The VM's quota of children is checked here.
    fn start(sys: &System, launch: Launch, stdin: bool) -> Result<Started, JsError> {
        let command = launch.command.clone();
        launch_child(sys, launch, stdin).map_err(|e| spawn_error(e, &command))
    }

    fn launch_child(sys: &System, launch: Launch, stdin: bool) -> Result<Started, JsError> {
        let children = sys.locals.get::<super::Children>();
        let place = sys.quotas.take(CHILDREN, MAX_CHILDREN).ok_or_else(|| {
            JsError::Error(format!("a VM may run at most {MAX_CHILDREN} children"))
                .with_code(codes::QUOTA_EXCEEDED)
        })?;
        let mut cmd = Command::new(resolve_executable(&launch.command)?);
        cmd.env_clear()
            .envs(launch.env)
            .args(launch.args)
            .current_dir(launch.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
            // The resolved file runs, under the name the app gave: a link's
            // name picks its behavior (`clang++`, busybox applets, a venv's
            // `python`).
            cmd.arg0(&launch.command);
        }
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            // A console child gets no console window of its own, and starts
            // suspended: it runs once it is in its job, so all it starts is.
            cmd.creation_flags(
                windows_sys::Win32::System::Threading::CREATE_NO_WINDOW
                    | windows_sys::Win32::System::Threading::CREATE_SUSPENDED,
            );
        }
        let child = cmd.spawn().map_err(|e| {
            let message = format!("could not launch process: {e}");
            match crate::element::io_code(&e) {
                Some(code) => JsError::Error(message).with_code(code),
                None => JsError::Error(message),
            }
        })?;
        let pid = child.id();
        let leader = Leader::start(child)
            .map_err(|e| JsError::Error(format!("could not start the process in its job: {e}")))?;
        let id = children.next.get() + 1;
        children.next.set(id);
        let (input, inputs) = mpsc::channel();
        let (events_tx, events) = channel::unbounded_channel();
        let mailbox = Mailbox {
            tx: events_tx,
            queued: children.inner.queued.clone(),
            stopped: children.inner.stopped.clone(),
            unreadable: Arc::new(AtomicBool::new(false)),
        };
        let queued_input = Arc::new(AtomicUsize::new(0));
        let worker_input = queued_input.clone();
        let timeout = launch.timeout;
        // The leader goes to the supervisor once it runs: a child whose
        // supervisor cannot start is killed here, not left running.
        let (hand, handed) = mpsc::channel::<Leader>();
        let worker = thread::Builder::new()
            .name("nsh-process".into())
            .spawn(move || {
                if let Ok(leader) = handed.recv() {
                    supervise(leader, inputs, mailbox, timeout, worker_input);
                }
            });
        let worker = match worker {
            Ok(worker) => {
                let _ = hand.send(leader);
                worker
            }
            Err(e) => {
                let mut leader = leader;
                leader.terminate(true);
                let _ = leader.reap();
                return Err(JsError::Error(format!(
                    "could not supervise the process: {e}"
                )));
            }
        };
        if !stdin {
            let _ = input.send(Input::Close);
        }
        children
            .inner
            .running
            .borrow_mut()
            .push((id, input.clone(), Some(worker), place));
        Ok((
            id,
            pid,
            Control {
                input,
                queued_input,
            },
            events,
            children,
        ))
    }

    /// `run`: the captured output once the child exits.
    pub(super) fn run(sys: &System, launch: Launch, cx: CallCx<'_>) -> Later<CommandOutput> {
        let (id, _, control, mut events, children) = match start(sys, launch, false) {
            Ok(started) => started,
            Err(e) => return Later::new(async move { Err::<CommandOutput, _>(e) }),
        };
        let kill = control.input.clone();
        let cleanup = cx.on_cleanup(move || {
            let _ = kill.send(Input::Kill);
        });
        let queued = children.inner.queued.clone();
        Later::new(async move {
            let mut stdout = String::new();
            let mut stderr = String::new();
            let mut overflowed = false;
            loop {
                let Some(event) = events.recv().await else {
                    return Err(JsError::Error(
                        "the process ended without an exit status".to_owned(),
                    ));
                };
                match event {
                    Event::Output(err, chunk) => {
                        queued.fetch_sub(chunk.len(), Ordering::AcqRel);
                        let captured = if err { &mut stderr } else { &mut stdout };
                        if overflowed {
                        } else if captured.len() + chunk.len() > QUEUE_BYTES {
                            overflowed = true;
                            let _ = control.input.send(Input::Kill);
                        } else {
                            captured.push_str(&chunk);
                        }
                    }
                    Event::Exit(code, signal, error) => {
                        children.inner.finished(id);
                        cleanup.release();
                        if overflowed {
                            return Err(max_buffer(format!(
                                "process output exceeded {QUEUE_BYTES} bytes on one stream"
                            )));
                        }
                        if let Some(error) = error {
                            return Err(error);
                        }
                        return Ok(CommandOutput {
                            code,
                            signal: signal.map(signal_name),
                            stdout,
                            stderr,
                        });
                    }
                }
            }
        })
    }

    /// `spawn`: the child's object; a task of the core delivers its events.
    pub(super) fn spawn(
        sys: &System,
        launch: Launch,
        stdin: bool,
        lines: bool,
        cx: CallCx<'_>,
    ) -> Result<ChildProcess, JsError> {
        let (id, pid, control, events, children) = start(sys, launch, stdin)?;
        let kill = control.input.clone();
        let child = Rc::new(Child {
            listeners: RefCell::default(),
            exited: RefCell::default(),
            stdin_open: Cell::new(stdin),
            control,
        });
        let cleanup = cx.on_cleanup(move || {
            let _ = kill.send(Input::Kill);
        });
        cx.start(deliver(child.clone(), events, children, id, lines, cleanup));
        Ok(ChildProcess { pid, child })
    }

    /// Posts a child's events to its listeners until it exits.
    async fn deliver(
        child: Rc<Child>,
        mut events: channel::UnboundedReceiver<Event>,
        children: Rc<super::Children>,
        id: u64,
        lines: bool,
        cleanup: crate::element::Cleanup,
    ) {
        let queued = children.inner.queued.clone();
        let mut pending = [String::new(), String::new()];
        let mut line_error = None;
        let post = |stream: usize, text: String| {
            for listener in &child.listeners.borrow()[stream] {
                listener.post(Payload::Text(text.clone()));
            }
        };
        loop {
            let Some(event) = events.recv().await else {
                return;
            };
            match event {
                Event::Output(err, chunk) => {
                    queued.fetch_sub(chunk.len(), Ordering::AcqRel);
                    let stream = usize::from(err);
                    if !lines {
                        post(stream, chunk);
                        continue;
                    }
                    let mut parts = chunk.split('\n').peekable();
                    while let Some(part) = parts.next() {
                        pending[stream].push_str(part);
                        if pending[stream].len() > QUEUE_BYTES {
                            line_error = Some(max_buffer(
                                "a line of output exceeded 8 MiB without a newline".to_owned(),
                            ));
                            pending[stream].clear();
                            kill(&child);
                            break;
                        }
                        if parts.peek().is_some() {
                            let mut line = std::mem::take(&mut pending[stream]);
                            if line.ends_with('\r') {
                                line.pop();
                            }
                            post(stream, line);
                        }
                    }
                }
                Event::Exit(code, signal, error) => {
                    for (stream, rest) in pending.iter_mut().enumerate() {
                        if !rest.is_empty() {
                            post(stream, std::mem::take(rest));
                        }
                    }
                    children.inner.finished(id);
                    // An owner that lives long must not collect one cleanup
                    // per child it ever ran.
                    cleanup.release();
                    let error = line_error.or(error);
                    let exit = ExitResult {
                        code,
                        signal: signal.map(signal_name),
                        error: error.as_ref().map(|e| e.message().to_owned()),
                        error_code: error.as_ref().and_then(|e| e.code()).map(str::to_owned),
                    };
                    *child.exited.borrow_mut() = Some(exit.clone());
                    child.stdin_open.set(false);
                    // The listeners go with the exit: nothing calls them again.
                    let listeners = std::mem::take(&mut *child.listeners.borrow_mut());
                    for listener in &listeners[ChildEvent::Exit as usize] {
                        listener.post(Payload::Exit(exit.clone()));
                    }
                    return;
                }
            }
        }
    }

    pub(super) fn write(child: &Child, text: String) -> Result<(), JsError> {
        let control = &child.control;
        let len = text.len();
        if control.queued_input.fetch_add(len, Ordering::AcqRel) + len > MAX_STDIN {
            control.queued_input.fetch_sub(len, Ordering::AcqRel);
            return Err(
                JsError::Error("stdin queue exceeded 1 MB".into()).with_code(codes::QUOTA_EXCEEDED)
            );
        }
        control
            .input
            .send(Input::Write(text.into_bytes()))
            .map_err(|_| JsError::Error("process input is closed".into()).with_code("EPIPE"))
    }

    /// Output past what the runtime holds, as Node's `maxBuffer`.
    fn max_buffer(message: String) -> JsError {
        JsError::Range(message).with_code("ERR_CHILD_PROCESS_STDIO_MAXBUFFER")
    }

    pub(super) fn close_stdin(child: &Child) {
        let _ = child.control.input.send(Input::Close);
    }

    pub(super) fn kill(child: &Child) {
        let _ = child.control.input.send(Input::Kill);
    }

    /// A signal's name (`"SIGTERM"`).
    fn signal_name(signal: i32) -> String {
        #[cfg(unix)]
        {
            match signal {
                libc::SIGKILL => "SIGKILL",
                libc::SIGTERM => "SIGTERM",
                libc::SIGINT => "SIGINT",
                libc::SIGHUP => "SIGHUP",
                libc::SIGQUIT => "SIGQUIT",
                libc::SIGABRT => "SIGABRT",
                libc::SIGSEGV => "SIGSEGV",
                libc::SIGPIPE => "SIGPIPE",
                libc::SIGILL => "SIGILL",
                libc::SIGTRAP => "SIGTRAP",
                libc::SIGBUS => "SIGBUS",
                libc::SIGFPE => "SIGFPE",
                libc::SIGUSR1 => "SIGUSR1",
                libc::SIGUSR2 => "SIGUSR2",
                libc::SIGALRM => "SIGALRM",
                libc::SIGSYS => "SIGSYS",
                _ => return format!("signal {signal}"),
            }
            .to_owned()
        }
        #[cfg(not(unix))]
        {
            format!("signal {signal}")
        }
    }

    struct Mailbox {
        tx: channel::UnboundedSender<Event>,
        queued: Arc<AtomicUsize>,
        stopped: Arc<AtomicBool>,
        unreadable: Arc<AtomicBool>,
    }

    impl Mailbox {
        /// Queues output, waiting while the VM already holds [`QUEUE_BYTES`].
        fn output(&self, stderr: bool, chunk: String) -> bool {
            let len = chunk.len();
            loop {
                if self.stopped.load(Ordering::Acquire) {
                    return false;
                }
                if self.queued.fetch_add(len, Ordering::AcqRel) + len <= QUEUE_BYTES {
                    break;
                }
                self.queued.fetch_sub(len, Ordering::AcqRel);
                thread::sleep(Duration::from_millis(5));
            }
            if self.tx.send(Event::Output(stderr, chunk)).is_err() {
                self.queued.fetch_sub(len, Ordering::AcqRel);
                return false;
            }
            true
        }

        fn exit(&self, code: Option<i32>, signal: Option<i32>, error: Option<JsError>) {
            let _ = self.tx.send(Event::Exit(code, signal, error));
        }
    }

    #[cfg(unix)]
    pub(super) trait Pipe: std::os::fd::AsRawFd {}
    #[cfg(unix)]
    impl<T: std::os::fd::AsRawFd> Pipe for T {}
    #[cfg(not(unix))]
    pub(super) trait Pipe {}
    #[cfg(not(unix))]
    impl<T> Pipe for T {}

    fn prepare_pipe(pipe: &impl Pipe) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            // SAFETY: the borrowed pipe owns a live fd; preserve its other flags.
            let flags = unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_GETFL) };
            if flags < 0
            // SAFETY: as above, with the flags just read.
                || unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) }
                    < 0
            {
                return Err(std::io::Error::last_os_error());
            }
        }
        #[cfg(not(unix))]
        let _ = pipe;
        Ok(())
    }

    /// How long a blocked pipe waits before its thread checks `stop` again.
    #[cfg(unix)]
    const PIPE_WAIT: Duration = Duration::from_millis(50);

    /// Waits until the non-blocking pipe can be read (or written), it closes,
    /// or [`PIPE_WAIT`] passes. Data wakes the thread at once instead of after
    /// a fixed sleep, so a reply reaches the VM without a polling delay.
    pub(super) fn wait_ready(pipe: &impl Pipe, write: bool) {
        #[cfg(unix)]
        {
            let mut fd = libc::pollfd {
                fd: pipe.as_raw_fd(),
                events: if write { libc::POLLOUT } else { libc::POLLIN },
                revents: 0,
            };
            // SAFETY: one valid pollfd for a live fd the caller borrows.
            if unsafe { libc::poll(&mut fd, 1, PIPE_WAIT.as_millis() as libc::c_int) } >= 0 {
                return;
            }
        }
        let _ = (pipe, write);
        thread::sleep(Duration::from_millis(5));
    }

    fn read_pipe(
        mut pipe: impl Read + Pipe,
        mailbox: Arc<Mailbox>,
        stderr: bool,
        stop: Arc<AtomicBool>,
    ) {
        if prepare_pipe(&pipe).is_err() {
            mailbox.unreadable.store(true, Ordering::Release);
            return;
        }
        let mut buffer = [0; 4096];
        let mut pending = Vec::new();
        loop {
            if stop.load(Ordering::Acquire) {
                break;
            }
            match pipe.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    pending.extend_from_slice(&buffer[..n]);
                    loop {
                        match std::str::from_utf8(&pending) {
                            Ok(s) => {
                                if !s.is_empty() && !mailbox.output(stderr, s.to_owned()) {
                                    return;
                                }
                                pending.clear();
                                break;
                            }
                            Err(e) => {
                                let valid = e.valid_up_to();
                                if valid != 0 {
                                    let s = String::from_utf8_lossy(&pending[..valid]).into_owned();
                                    if !mailbox.output(stderr, s) {
                                        return;
                                    }
                                    pending.drain(..valid);
                                }
                                if let Some(n) = e.error_len() {
                                    pending.drain(..n);
                                    if !mailbox.output(stderr, "\u{fffd}".into()) {
                                        return;
                                    }
                                } else {
                                    break;
                                }
                            }
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    wait_ready(&pipe, false);
                }
                Err(_) => break,
            }
        }
        if !pending.is_empty() {
            mailbox.output(stderr, String::from_utf8_lossy(&pending).into_owned());
        }
    }

    fn write_pipe(
        mut pipe: impl Write + Pipe,
        input: mpsc::Receiver<Input>,
        queued: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
    ) {
        if prepare_pipe(&pipe).is_err() {
            return;
        }
        while !stop.load(Ordering::Acquire) {
            let command = match input.recv_timeout(Duration::from_millis(5)) {
                Ok(command) => command,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            let Input::Write(bytes) = command else { break };
            queued.fetch_sub(bytes.len(), Ordering::AcqRel);
            let mut remaining = bytes.as_slice();
            while !remaining.is_empty() && !stop.load(Ordering::Acquire) {
                match pipe.write(remaining) {
                    Ok(0) => return,
                    Ok(n) => remaining = &remaining[n..],
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        wait_ready(&pipe, true);
                    }
                    Err(_) => return,
                }
            }
        }
    }

    /// The child a supervisor owns: the leader of a process group (Unix) or
    /// of a job (Windows). On Linux and Apple platforms its exit is
    /// noticed without reaping it, so its pid, which is also the group's id,
    /// stays taken (by the zombie) for as long as the group is signalled by
    /// it.
    struct Leader {
        child: StdChild,
        /// The status once the leader is reaped. On Unix its pid may then be
        /// reused, and the group is no longer signalled.
        reaped: Option<ExitStatus>,
        /// Reaped by the system instead (a host that ignores SIGCHLD): its
        /// pid, and the group it named, may be another's now, so nothing is
        /// signalled or waited for any more.
        #[cfg(unix)]
        gone: bool,
        #[cfg(target_vendor = "apple")]
        exits: Option<std::os::fd::OwnedFd>,
        /// The job the child and everything it starts run in: it ends them
        /// all, and they end with its last handle, whatever ends the host.
        #[cfg(target_os = "windows")]
        job: std::os::windows::io::OwnedHandle,
    }

    impl Leader {
        /// The leader of `child`, just spawned. On Windows the child starts
        /// suspended and runs once it is in its job; a child that cannot be
        /// put in one is killed.
        fn start(child: StdChild) -> std::io::Result<Self> {
            #[cfg(target_os = "windows")]
            let job = match job::contain(&child) {
                Ok(job) => job,
                Err(e) => {
                    let mut child = child;
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(e);
                }
            };
            Ok(Self {
                #[cfg(target_vendor = "apple")]
                exits: exit_queue(child.id()),
                child,
                reaped: None,
                #[cfg(unix)]
                gone: false,
                #[cfg(target_os = "windows")]
                job,
            })
        }

        /// Whether the leader has exited; it stays unreaped where that can be
        /// told.
        fn exited(&mut self) -> std::io::Result<bool> {
            if self.reaped.is_some() {
                return Ok(true);
            }
            #[cfg(unix)]
            if self.gone {
                return Ok(true);
            }
            #[cfg(any(target_os = "linux", target_os = "android"))]
            {
                // SAFETY: an all-zero siginfo_t is valid; waitid fills it for this child.
                let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
                // SAFETY: WNOWAIT leaves the child waitable; info outlives the call.
                let result = unsafe {
                    libc::waitid(
                        libc::P_PID,
                        self.child.id() as libc::id_t,
                        &mut info,
                        libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                    )
                };
                if result < 0 {
                    let error = std::io::Error::last_os_error();
                    if error.raw_os_error() == Some(libc::ECHILD) {
                        self.gone = true;
                        return Ok(true);
                    }
                    return Err(error);
                }
                // SAFETY: waitid succeeded, so si_pid is set (0 while the child runs).
                Ok(unsafe { info.si_pid() } != 0)
            }
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            {
                #[cfg(target_vendor = "apple")]
                if let Some(queue) = &self.exits {
                    use std::os::fd::AsRawFd;
                    // SAFETY: an all-zero kevent is a valid output buffer.
                    let mut event: libc::kevent = unsafe { std::mem::zeroed() };
                    let now = libc::timespec {
                        tv_sec: 0,
                        tv_nsec: 0,
                    };
                    // SAFETY: polls the live queue for one event without blocking.
                    let n = unsafe {
                        libc::kevent(queue.as_raw_fd(), std::ptr::null(), 0, &mut event, 1, &now)
                    };
                    return if n < 0 {
                        Err(std::io::Error::last_os_error())
                    } else {
                        Ok(n > 0)
                    };
                }
                match self.child.try_wait() {
                    Ok(status) => self.reaped = status,
                    #[cfg(unix)]
                    Err(e) if e.raw_os_error() == Some(libc::ECHILD) => self.gone = true,
                    Err(e) => return Err(e),
                }
                #[cfg(unix)]
                if self.gone {
                    return Ok(true);
                }
                Ok(self.reaped.is_some())
            }
        }

        /// Asks the tree to stop (SIGTERM to the group), or forces it
        /// (SIGKILL).
        fn terminate(&mut self, force: bool) {
            #[cfg(unix)]
            if self.reaped.is_none() && !self.gone && !waitable(self.child.id()) {
                self.gone = true;
            }
            #[cfg(unix)]
            if self.reaped.is_none() && !self.gone {
                // SAFETY: the child leads its own process group and is still
                // this process's to wait for, so its pid still names that
                // group.
                unsafe {
                    libc::kill(
                        -(self.child.id() as i32),
                        if force { libc::SIGKILL } else { libc::SIGTERM },
                    );
                }
            }
            // Windows has no signal to ask with: the job ends the whole tree,
            // the leader and every process it started, at once.
            #[cfg(target_os = "windows")]
            {
                let _ = force;
                job::terminate(&self.job);
            }
            #[cfg(not(any(unix, target_os = "windows")))]
            {
                let _ = force;
                let _ = self.child.kill();
            }
        }

        fn reap(mut self) -> Option<ExitStatus> {
            #[cfg(unix)]
            if self.gone {
                return None;
            }
            self.reaped.take().or_else(|| self.child.wait().ok())
        }
    }

    /// The Windows job of a child: what ends its whole tree.
    #[cfg(target_os = "windows")]
    mod job {
        use std::{
            ffi::c_void,
            io,
            os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
            thread::JoinHandle,
        };

        use windows_sys::Win32::{
            Foundation::INVALID_HANDLE_VALUE,
            System::{
                Diagnostics::ToolHelp::{
                    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First,
                    Thread32Next,
                },
                IO::CancelSynchronousIo,
                JobObjects::{
                    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                    SetInformationJobObject, TerminateJobObject,
                },
                Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME},
            },
        };

        /// Puts suspended `child` in a new job, which ends everything in it
        /// when its last handle closes, then lets the child run.
        pub(super) fn contain(child: &std::process::Child) -> io::Result<OwnedHandle> {
            // SAFETY: no name and default security; the handle is owned below.
            let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: a new handle nothing else owns.
            let job = unsafe { OwnedHandle::from_raw_handle(raw) };
            // SAFETY: an all-zero limit information is valid; one flag is set.
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: the live job; the structure and its size match the class.
            let set = unsafe {
                SetInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    &limits as *const _ as *const c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if set == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: the live job and the child's live process handle.
            if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0
            {
                return Err(io::Error::last_os_error());
            }
            resume(child.id())?;
            Ok(job)
        }

        /// Resumes the threads of suspended process `pid`: its one, main
        /// thread (`std` keeps no handle to it).
        fn resume(pid: u32) -> io::Result<()> {
            // SAFETY: a snapshot of the system's threads; owned below.
            let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
            if raw == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: a new handle nothing else owns.
            let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
            // SAFETY: an all-zero entry is valid once its size is set.
            let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            let mut resumed = false;
            // SAFETY: the live snapshot fills the entry it is given.
            let mut more = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) } != 0;
            while more {
                if entry.th32OwnerProcessID == pid {
                    // SAFETY: opens the thread by id; owned below when opened.
                    let thread =
                        unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                    if !thread.is_null() {
                        // SAFETY: a new handle nothing else owns.
                        let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
                        // SAFETY: the live thread handle, opened to resume it.
                        resumed |= unsafe { ResumeThread(thread.as_raw_handle()) } != u32::MAX;
                    }
                }
                // SAFETY: as above.
                more = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) } != 0;
            }
            if resumed {
                Ok(())
            } else {
                Err(io::Error::other("its main thread could not be resumed"))
            }
        }

        /// Ends every process in `job`.
        pub(super) fn terminate(job: &OwnedHandle) {
            // SAFETY: the live job handle.
            unsafe { TerminateJobObject(job.as_raw_handle(), 1) };
        }

        /// Cancels the blocking read or write `thread` is in, if any.
        pub(super) fn cancel_io(thread: &JoinHandle<()>) {
            // SAFETY: the live thread's handle, which the JoinHandle holds.
            unsafe { CancelSynchronousIo(thread.as_raw_handle()) };
        }
    }

    /// Joins the threads that end by `deadline`. One still blocked then (on a
    /// pipe a process outside the tree keeps open) ends by itself later;
    /// waiting for it could hold the VM's teardown forever.
    pub(super) fn join_by(threads: Vec<JoinHandle<()>>, deadline: Instant) {
        for thread in threads {
            while !thread.is_finished() && Instant::now() < deadline {
                // A blocking read or write of an anonymous pipe has no
                // timeout on Windows: it is cancelled.
                #[cfg(target_os = "windows")]
                job::cancel_io(&thread);
                thread::sleep(Duration::from_millis(1));
            }
            if thread.is_finished() {
                let _ = thread.join();
            } else {
                log::warn!("a process pipe thread is still blocked; it is left to end by itself");
            }
        }
    }

    /// Whether `pid` is still this process's child to wait for: running, or
    /// exited and not reaped. False once the system reaped it (a host that
    /// ignores SIGCHLD; `ECHILD`), when its pid may be another's.
    #[cfg(unix)]
    pub(super) fn waitable(pid: u32) -> bool {
        // SAFETY: an all-zero siginfo_t is valid; waitid fills it.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: WNOWAIT | WNOHANG neither reaps nor blocks; info outlives the call.
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        result == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ECHILD)
    }

    /// A kqueue that reports the child's exit without reaping it; `None` when
    /// it cannot be made, and then the exit is noticed by reaping.
    #[cfg(target_vendor = "apple")]
    fn exit_queue(pid: u32) -> Option<std::os::fd::OwnedFd> {
        use std::os::fd::{AsRawFd, FromRawFd};
        // SAFETY: kqueue takes no arguments and returns a new descriptor or -1.
        let fd = unsafe { libc::kqueue() };
        if fd < 0 {
            return None;
        }
        // SAFETY: kqueue returned a descriptor nothing else owns.
        let queue = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) };
        // SAFETY: an all-zero kevent is valid; the fields below make the request.
        let mut change: libc::kevent = unsafe { std::mem::zeroed() };
        change.ident = pid as usize;
        change.filter = libc::EVFILT_PROC;
        change.flags = libc::EV_ADD;
        change.fflags = libc::NOTE_EXIT;
        // SAFETY: registers one change on the live queue and receives nothing.
        let result = unsafe {
            libc::kevent(
                queue.as_raw_fd(),
                &change,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        // The child may already have exited (ESRCH): its exit is then found by reaping.
        (result == 0).then_some(queue)
    }

    fn supervise(
        mut leader: Leader,
        input: mpsc::Receiver<Input>,
        mailbox: Mailbox,
        timeout: Option<Duration>,
        queued_input: Arc<AtomicUsize>,
    ) {
        let stdout = leader.child.stdout.take().expect("piped stdout");
        let stderr = leader.child.stderr.take().expect("piped stderr");
        let stdin = leader.child.stdin.take().expect("piped stdin");
        let mailbox = Arc::new(mailbox);
        let io_stop = Arc::new(AtomicBool::new(false));
        let (writer_tx, writer_rx) = mpsc::channel();
        let writer_stop = io_stop.clone();
        let writer = thread::spawn(move || write_pipe(stdin, writer_rx, queued_input, writer_stop));
        let (out_mail, err_mail) = (mailbox.clone(), mailbox.clone());
        let (out_stop, err_stop) = (io_stop.clone(), io_stop.clone());
        let out = thread::spawn(move || read_pipe(stdout, out_mail, false, out_stop));
        let err = thread::spawn(move || read_pipe(stderr, err_mail, true, err_stop));
        let started = Instant::now();
        let mut terminating: Option<Instant> = None;
        let mut forced: Option<Instant> = None;
        let mut abandoned = false;
        let mut error = None;
        loop {
            let mut kill = mailbox.stopped.load(Ordering::Acquire);
            if mailbox.unreadable.load(Ordering::Acquire) {
                kill = true;
                error.get_or_insert_with(|| {
                    JsError::Error("process output could not be read".to_owned())
                });
            }
            if timeout.is_some_and(|limit| started.elapsed() >= limit) {
                kill = true;
                error.get_or_insert_with(|| {
                    JsError::Error("process timed out".to_owned()).with_code(codes::TIMED_OUT)
                });
            }
            // A pipe write may block: stdin is written on its own thread, never
            // this supervisor.
            match input.recv_timeout(Duration::from_millis(10)) {
                Ok(Input::Write(bytes)) => {
                    let _ = writer_tx.send(Input::Write(bytes));
                }
                Ok(Input::Close) => {
                    let _ = writer_tx.send(Input::Close);
                }
                Ok(Input::Kill) | Err(mpsc::RecvTimeoutError::Disconnected) => kill = true,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if kill && terminating.is_none() {
                leader.terminate(false);
                terminating = Some(Instant::now());
                let _ = writer_tx.send(Input::Close);
            }
            // A VM being torn down gives no grace period.
            let stopped = mailbox.stopped.load(Ordering::Acquire);
            if forced.is_none() && terminating.is_some_and(|at| stopped || at.elapsed() >= GRACE) {
                leader.terminate(true);
                forced = Some(Instant::now());
            }
            match leader.exited() {
                Ok(true) => break,
                Ok(false) => {}
                Err(e) => {
                    error = Some(e.into());
                    break;
                }
            }
            if forced.is_some_and(|at| at.elapsed() >= ABANDON) {
                error = Some(JsError::Error(
                    "the process could not be ended (it may run as another user)".into(),
                ));
                abandoned = true;
                break;
            }
        }
        // The leader may exit with descendants still holding its pipe handles.
        // It is not reaped yet, so its pid still names the group signalled here.
        // One that could not be ended is not waited for.
        let status = if abandoned {
            None
        } else {
            leader.terminate(true);
            leader.reap()
        };
        let _ = writer_tx.send(Input::Close);
        drop(writer_tx);
        // Drain final buffered output, but an escaped/detached descendant must
        // not keep inherited pipe handles (and therefore VM teardown) alive
        // forever. The output of a VM being torn down goes nowhere and is not
        // waited for.
        let drain_until = Instant::now() + Duration::from_millis(100);
        while !(writer.is_finished() && out.is_finished() && err.is_finished())
            && Instant::now() < drain_until
            && !mailbox.stopped.load(Ordering::Acquire)
        {
            thread::sleep(Duration::from_millis(5));
        }
        io_stop.store(true, Ordering::Release);
        join_by(
            vec![writer, out, err],
            Instant::now() + Duration::from_millis(100),
        );
        #[cfg(unix)]
        let signal = {
            use std::os::unix::process::ExitStatusExt;
            status.as_ref().and_then(|s| s.signal())
        };
        #[cfg(not(unix))]
        let signal = None;
        mailbox.exit(status.and_then(|s| s.code()), signal, error);
    }
}

#[cfg(target_arch = "wasm32")]
mod native {
    use crate::element::{JsError, System};

    pub(super) struct Launch;

    impl Launch {
        pub(super) fn new(
            _: &System,
            _: String,
            _: Vec<String>,
            _: Option<String>,
            _: Option<std::time::Duration>,
        ) -> Result<Self, JsError> {
            Err(super::unavailable())
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn declarations_come_from_the_spec() {
        let registry = crate::runtime::registries()
            .iter()
            .find(|registry| registry.specifier() == Some("process"))
            .unwrap();
        let d = crate::element::declarations(registry, &[]);
        for expected in [
            "export declare function run(command: string, args?: (string)[] | null, options?: RunOptions | null): Promise<CommandOutput>;",
            "export declare function spawn(command: string, args?: (string)[] | null, options?: SpawnOptions | null): ChildProcess;",
            "export declare const platform: string;",
            "  readonly env: Record<string, string>;",
            "  readonly dataDir: string | null;",
            "  readonly cacheDir: string | null;",
            "  readonly logFile: string | null;",
            "} & { nextTick: typeof nextTick };",
            "  on(event: ExitEvent, handler: (result: ExitResult) => void): ChildProcess;",
            "  on(event: OutputEvent, handler: (text: string) => void): ChildProcess;",
            "  get pid(): number;",
        ] {
            assert!(d.contains(expected), "{expected}\n{d}");
        }
        // Getters are the object's, never named exports.
        assert!(!d.contains("export declare function env"), "{d}");
    }

    #[test]
    fn a_blocked_pipe_thread_does_not_hold_the_supervisor() {
        use std::time::{Duration, Instant};
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let blocked = std::thread::spawn(move || {
            let _ = rx.recv();
        });
        let done = std::thread::spawn(|| {});
        let start = Instant::now();
        super::native::join_by(vec![done, blocked], start + Duration::from_millis(50));
        assert!(start.elapsed() < Duration::from_secs(1));
        drop(tx);
    }

    /// A pipe that has data wakes its reader at once; an empty one blocks
    /// in the kernel until the stop check, instead of spinning (#5801).
    #[cfg(unix)]
    #[test]
    fn a_pipe_reader_wakes_when_data_arrives() {
        use std::{
            io::Write,
            time::{Duration, Instant},
        };
        let (reader, writer) = std::io::pipe().unwrap();
        let start = Instant::now();
        super::native::wait_ready(&reader, false);
        assert!(
            start.elapsed() >= Duration::from_millis(30),
            "{:?}",
            start.elapsed()
        );
        drop((reader, writer));
        // A busy machine can run either thread late, so one wake in time is
        // enough: without it every try lasts the whole wait.
        let mut woke = Vec::new();
        for _ in 0..20 {
            let (reader, mut writer) = std::io::pipe().unwrap();
            let feed = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(10));
                writer.write_all(b"x").unwrap();
                writer
            });
            let start = Instant::now();
            super::native::wait_ready(&reader, false);
            woke.push(start.elapsed());
            drop(feed.join());
            if woke.last() < Some(&Duration::from_millis(30)) {
                return;
            }
        }
        panic!("{woke:?}");
    }

    /// An `asset:/…` command resolves to the file the host's asset
    /// directories have, and refuses what would leave them: a tail with a
    /// root (a host executable's path), a `..`, a link inside that leads
    /// out. It refuses too where there is no file to run (the dev server,
    /// a host with no asset directories).
    #[test]
    fn an_asset_program_resolves_within_the_asset_directories() {
        use std::sync::Arc;

        use super::native::Launch;
        use crate::{
            access::{Access, Capabilities},
            element::{JsError, System},
            image::AssetBase,
        };

        let temp = std::env::temp_dir();
        let assets = temp.join(format!("nsh-asset-run-{}", std::process::id()));
        let tool = assets.join("@app/tools/tool.exe");
        std::fs::create_dir_all(tool.parent().unwrap()).unwrap();
        #[cfg(windows)]
        std::fs::write(&tool, b"MZ").unwrap();
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(&tool, b"#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let base = AssetBase::Directories(vec![
            assets.clone(),
            temp.join(format!("nsh-asset-run-other-{}", std::process::id())),
        ]);
        let message_of = |error: JsError| match error {
            JsError::Type(message) | JsError::Range(message) | JsError::Error(message) => message,
            JsError::Fields(fields) => fields.message,
        };
        // The file `launch` names and `tool` are one file, links resolved.
        let same_file = |command: &str| {
            assert_eq!(
                crate::access::canonicalize(std::path::Path::new(command)).unwrap(),
                crate::access::canonicalize(&tool).unwrap()
            );
        };
        // A system whose asset directories are `base` and which grants
        // `name` alone, on a desktop OS (the default is a mobile one, which
        // `Launch` refuses before anything else).
        let granted = |name: &str| System {
            access: Arc::new(Access {
                declared: Capabilities {
                    process: crate::access::ProcessGrants {
                        execute: vec![name.into()],
                        ..Default::default()
                    },
                    ..Default::default()
                },
                granted: None,
            }),
            data_dir: Some(assets.parent().unwrap().join("data")),
            asset_base: Some(base.clone()),
            paths: Default::default(),
            quotas: Default::default(),
            locals: Default::default(),
            os: if cfg!(target_os = "windows") {
                crate::platform::Os::Windows
            } else if cfg!(target_os = "macos") {
                crate::platform::Os::MacOs
            } else {
                crate::platform::Os::Linux
            },
            ..Default::default()
        };

        // Resolved where the directories have it.
        let launch = Launch::new(
            &granted("asset:/@app/tools/tool.exe"),
            "asset:/@app/tools/tool.exe".into(),
            Vec::new(),
            None,
            None,
        )
        .unwrap();
        same_file(&launch.command);

        // The app's own files need no `@<package>`, and an argument names
        // one the same way: a script for the interpreter that runs it.
        let own = assets.join("daemon/main.mjs");
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        std::fs::write(&own, "").unwrap();
        let launch = Launch::new(
            &granted("asset:/daemon/main.mjs"),
            "asset:/daemon/main.mjs".into(),
            vec!["asset:/daemon/main.mjs".into(), "--port=0".into()],
            None,
            None,
        )
        .unwrap();
        assert_eq!(launch.command, own.to_string_lossy());
        assert_eq!(launch.args, [&*own.to_string_lossy(), "--port=0"]);
        let error = Launch::new(
            &granted("node"),
            "node".into(),
            vec!["asset:/daemon/other.mjs".into()],
            None,
            None,
        )
        .err()
        .unwrap();
        assert!(message_of(error).contains("the app ships no"));

        // What the installed app ships runs without a grant, its own copy
        // under a downloaded package that has a file of that name. What only
        // the package has needs one, and so does everything when the host
        // names no installed app.
        let package = temp.join(format!("nsh-asset-run-package-{}", std::process::id()));
        for name in ["daemon/main.mjs", "new.mjs"] {
            let file = package.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        let run = |installed: Option<&std::path::Path>, grant: &str, name: &str| {
            let mut sys = granted(grant);
            sys.asset_base = Some(AssetBase::Directories(vec![
                package.clone(),
                assets.clone(),
            ]));
            sys.paths.installed_assets = installed.map(Into::into);
            Launch::new(&sys, name.into(), Vec::new(), None, None)
        };
        let script = "asset:/daemon/main.mjs";
        let launch = run(Some(&assets), "git", script).unwrap();
        assert_eq!(launch.command, own.to_string_lossy());
        let launch = run(Some(&assets), script, script).unwrap();
        assert_eq!(
            launch.command,
            package.join("daemon/main.mjs").to_string_lossy()
        );
        for (installed, name) in [
            (None, script),
            (Some(&*assets), "asset:/new.mjs"),
            (Some(&*assets), "node"),
            (Some(&*assets), &*own.to_string_lossy()),
        ] {
            let error = run(installed, "git", name).err().unwrap();
            assert!(message_of(error).contains("not granted"), "{name}");
        }
        let error = run(Some(&assets), "git", "asset:/gone").err().unwrap();
        assert!(message_of(error).contains("the app ships no"));
        std::fs::remove_dir_all(&package).unwrap();

        // A path leading out of the asset directories is refused, granted
        // as written.
        let error = Launch::new(
            &granted("asset:/@app/../../outside.exe"),
            "asset:/@app/../../outside.exe".into(),
            Vec::new(),
            None,
            None,
        )
        .err()
        .unwrap();
        assert!(message_of(error).contains(".."));

        // A tail with a root is not a bundled file, however it is granted:
        // joined to a directory it would replace that directory and run a
        // host executable (`asset://bin/sh` strips to `/bin/sh`; a Windows
        // drive, or a share, the same).
        for name in [
            "asset://bin/sh",
            "asset:/C:/Windows/System32/cmd.exe",
            "asset://localhost/C$/Windows/System32/cmd.exe",
            "asset:/\\\\localhost\\c$\\Windows\\System32\\cmd.exe",
            "asset:/",
        ] {
            let error = Launch::new(&granted(name), name.into(), Vec::new(), None, None)
                .err()
                .unwrap();
            let message = message_of(error);
            assert!(
                message.contains("does not name a file the app ships"),
                "{name}: {message}"
            );
        }

        // A link inside the asset directories that leads out of them does
        // not run, granted by the name it has there: the file it names is
        // not one of their files once the links are resolved. (Windows
        // makes a symbolic link a privilege, so there the case is not
        // made.) The directories themselves reached through a link still
        // hold their own.
        #[cfg(unix)]
        {
            let outside = temp.join(format!("nsh-asset-run-outside-{}", std::process::id()));
            std::fs::write(&outside, b"#!/bin/sh\n").unwrap();
            let link = assets.join("@app/link.exe");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            let error = Launch::new(
                &granted("asset:/@app/link.exe"),
                "asset:/@app/link.exe".into(),
                Vec::new(),
                None,
                None,
            )
            .err()
            .unwrap();
            assert!(message_of(error).contains("the app ships no"));
            std::fs::remove_file(&link).unwrap();
            std::fs::remove_file(&outside).unwrap();

            let alias = temp.join(format!("nsh-asset-run-alias-{}", std::process::id()));
            std::os::unix::fs::symlink(&assets, &alias).unwrap();
            let linked = System {
                asset_base: Some(AssetBase::Directory(alias.clone())),
                ..granted("asset:/@app/tools/tool.exe")
            };
            let launch = Launch::new(
                &linked,
                "asset:/@app/tools/tool.exe".into(),
                Vec::new(),
                None,
                None,
            )
            .unwrap();
            same_file(&launch.command);
            std::fs::remove_file(&alias).unwrap();
        }

        // Served over HTTP (the dev server): no file to run.
        let http = System {
            asset_base: Some(AssetBase::Http("http://127.0.0.1:8799/assets/".into())),
            ..granted("asset:/@app/tools/tool.exe")
        };
        let error = Launch::new(
            &http,
            "asset:/@app/tools/tool.exe".into(),
            Vec::new(),
            None,
            None,
        )
        .err()
        .unwrap();
        assert!(message_of(error).contains("HTTP"));

        // No asset directories at all.
        let none = System {
            asset_base: None,
            ..granted("asset:/@app/tools/tool.exe")
        };
        let error = Launch::new(
            &none,
            "asset:/@app/tools/tool.exe".into(),
            Vec::new(),
            None,
            None,
        )
        .err()
        .unwrap();
        assert!(message_of(error).contains("resolves no asset paths"));

        std::fs::remove_dir_all(&assets).unwrap();
    }

    /// A child the system reaped (its host ignores SIGCHLD) is not
    /// signalled: its pid may be another process's.
    #[cfg(unix)]
    #[test]
    fn only_children_still_waited_for_are_signalled() {
        // The init process is no child of this one.
        assert!(!super::native::waitable(1));
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .spawn()
            .unwrap();
        // Running or exited, it is waitable until it is reaped.
        assert!(super::native::waitable(child.id()));
        let pid = child.id();
        child.wait().unwrap();
        assert!(!super::native::waitable(pid));
    }

    /// A bare name on Windows is a program (`.com`, `.exe`): the file of
    /// that name with no extension beside it (npm's shell script) and a
    /// batch file are not taken.
    #[cfg(target_os = "windows")]
    #[test]
    fn a_bare_name_on_windows_is_a_program_not_a_file_without_an_extension() {
        let dir = std::env::temp_dir().join(format!("nsh-resolve-{}", std::process::id()));
        let npm = dir.join("npm");
        let native = dir.join("native");
        std::fs::create_dir_all(&npm).unwrap();
        std::fs::create_dir_all(&native).unwrap();
        for file in [
            npm.join("tool"),
            npm.join("tool.cmd"),
            native.join("tool.exe"),
        ] {
            std::fs::write(file, b"").unwrap();
        }
        let only_npm = super::native::resolve_in("tool", npm.as_os_str());
        let path = std::env::join_paths([&npm, &native]).unwrap();
        let found = super::native::resolve_in("tool", &path);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(only_npm.is_err(), "{only_npm:?}");
        let found = found.unwrap();
        assert!(found.ends_with("tool.exe"), "{}", found.display());
    }

    /// A drive-relative name (`C:tool.exe`) is no bare name: joined to a PATH
    /// directory it would replace it and run what the process's current
    /// directory holds.
    #[cfg(target_os = "windows")]
    #[test]
    fn a_drive_relative_name_is_not_a_bare_name() {
        let cwd = std::env::current_dir().unwrap();
        let file = cwd.join(format!("nsh-drive-relative-{}.exe", std::process::id()));
        std::fs::write(&file, b"").unwrap();
        let drive = cwd.to_string_lossy()[..2].to_owned();
        let name = format!("{drive}{}", file.file_name().unwrap().to_string_lossy());
        let found = super::native::resolve_executable(&name);
        let _ = std::fs::remove_file(&file);
        let message = format!("{found:?}");
        assert!(found.is_err(), "{message}");
        assert!(message.contains("bare executable name"), "{message}");
    }
}
