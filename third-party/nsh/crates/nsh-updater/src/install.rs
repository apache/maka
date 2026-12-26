//! Replacing the installed app with a downloaded one, on the desktop.
//!
//! The new app is unpacked next to the installed one (a rename needs the
//! same volume) and checked: it must hold one runnable app, and on macOS
//! `codesign` must accept it. Its id and executable name may differ from the
//! installed app's (an app renamed, or moved to a new id): the manifest's
//! signature, checked before, is what binds the update to this app. Then, on
//! Linux, the whole directory is swapped by two renames, under the path the
//! user knows. On macOS the `.app` directory itself stays and its `Contents`
//! is swapped, so the bundle remains the same file for the Dock and Launch
//! Services (a new directory at the same path left a pinned Dock tile on the
//! old one, and the restarted app showed as a second icon); a renamed `.app`
//! takes its new name beside the old one's place, by two renames, when that
//! name is free. Windows refuses to rename a directory holding the running
//! executable or an open file (such as a file-backed font) but renames the
//! files themselves, so there each entry of the directory is swapped
//! (descending into directories holding the executable and any other real
//! directory Windows refuses to rename), undone if one fails, and what is
//! still in use is removed by the next run
//! ([`Installation::remove_leftovers`]).
//!
//! Installing may be split in two ([`Installation::stage`],
//! [`Staged::finish`]): unpacked and checked now, swapped in later, as the
//! app quits, so that what can fail fails while the app can still say so
//! and quitting only renames.
//!
//! The same machinery replaces a plain directory holding an executable
//! ([`Installation::directory`]): the `nsh` distribution, which `nsh upgrade`
//! replaces with a release's archive.
//!
//! An app installed where the user cannot write (a system package) has no
//! [`Installation::can_install`]: the app sends the user to the download.

use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs,
    path::{Component, Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

use crate::Error;

/// Names what this code leaves next to the app or in it.
pub(crate) const STAGING: &str = ".nsh-updater-";
const OLD: &str = ".nsh-updater-old-";
const EVACUATED: &str = ".nsh-updater-evacuated-";
const LEFTOVERS: &str = ".nsh-updater-leftovers";
/// An update unpacked and checked, waiting to replace the app
/// (`<STAGED><pid>.<seq>-<app's directory name>`, [`Installation::stage`]).
const STAGED: &str = ".nsh-updater-staged-";

static NEXT_STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Parses the owner token before the first `-` in a staging directory name:
/// either `<pid>` (legacy) or `<pid>.<seq>`.
fn parse_staged_owner(owner: &str) -> Option<u32> {
    match owner.split_once('.') {
        Some((pid, seq)) => {
            seq.parse::<u64>().ok()?;
            pid.parse::<u32>().ok()
        }
        None => owner.parse::<u32>().ok(),
    }
}

/// Returns `true` only when `pid` is confirmed to have exited. Query failures
/// (such as `EPERM` / `ERROR_ACCESS_DENIED`) return `false` so cleanup never
/// removes a stage owned by a live process it cannot inspect.
#[cfg(unix)]
fn is_process_confirmed_exited(pid: u32) -> bool {
    const ESRCH: i32 = 3;
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // SAFETY: kill(pid, 0) sends no signal and only probes whether `pid` exists.
    let rc = unsafe { kill(pid, 0) };
    rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(ESRCH)
}

/// Returns `true` only when `pid` is confirmed to have exited. Query failures
/// (such as `ERROR_ACCESS_DENIED`) return `false` so cleanup never removes a
/// stage owned by a live process it cannot inspect.
#[cfg(windows)]
fn is_process_confirmed_exited(pid: u32) -> bool {
    use std::ffi::c_void;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const ERROR_INVALID_PARAMETER: i32 = 87;
    const STILL_ACTIVE: u32 = 259;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn GetExitCodeProcess(handle: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    if pid == 0 {
        return false;
    }
    // SAFETY: OpenProcess/GetExitCodeProcess/CloseHandle check for a null handle
    // and close any opened handle before returning.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            // For a nonzero PID, ERROR_INVALID_PARAMETER means no such process;
            // ERROR_ACCESS_DENIED and any other failure preserve the stage.
            return std::io::Error::last_os_error().raw_os_error() == Some(ERROR_INVALID_PARAMETER);
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code != STILL_ACTIVE
    }
}

/// The app on disk.
#[derive(Debug, Clone)]
pub struct Installation {
    /// The directory or `.app` replaced.
    root: PathBuf,
    /// The executable, under `root`.
    executable: PathBuf,
}

impl Installation {
    /// The running app, if it is the package `config` (the bytes of its
    /// [`crate::CONFIG_ASSET`]) came from: the executable sits where `nsh
    /// package` puts it, beside that very file and an `app.json` of this
    /// id. Anything else has no installation (a development host, an app
    /// embedding NSH), and a plugin that names its host's id still does not
    /// hold its host's configuration unless it updates from the same source.
    pub fn current(id: &str, config: &[u8]) -> Option<Installation> {
        let executable = std::env::current_exe().ok()?;
        let executable = dunce_like(&executable);
        Installation::of(&executable, id, config)
    }

    /// As [`Installation::current`], for the executable at `executable`.
    pub fn of(executable: &Path, id: &str, config: &[u8]) -> Option<Installation> {
        let parent = executable.parent()?;
        let root = if cfg!(target_os = "macos") {
            let root = parent.parent()?.parent()?;
            root.extension().filter(|e| *e == "app")?;
            root
        } else {
            parent
        };
        let installation = Installation {
            root: root.to_owned(),
            executable: executable.strip_prefix(root).ok()?.to_owned(),
        };
        let holds_config = fs::read(resources(root).join("assets").join(crate::CONFIG_ASSET))
            .is_ok_and(|held| held == config);
        (holds_config && package_id(root).as_deref() == Some(id)).then_some(installation)
    }

    /// A directory replaced as a whole, `executable` under it: an archive
    /// holding one directory with an executable at the same place replaces
    /// it. `None` when `executable` is not under `root`.
    pub fn directory(root: &Path, executable: &Path) -> Option<Installation> {
        Some(Installation {
            root: root.to_owned(),
            executable: executable.strip_prefix(root).ok()?.to_owned(),
        })
    }

    /// Whether the user can replace the app: `false` under a directory only
    /// the system writes.
    pub fn can_install(&self) -> bool {
        let Ok(probe) = staging(self.scratch_parent()) else {
            return false;
        };
        fs::remove_dir(&probe).is_ok()
    }

    /// Writes the installed app as the reference of a patch to it
    /// ([`crate::delta::base`]), returning its SHA-256.
    pub fn delta_base(&self, out: impl std::io::Write) -> Result<String, Error> {
        crate::delta::base(&self.root, out)
    }

    /// Where the new app is unpacked: the directory it can be renamed from.
    fn scratch_parent(&self) -> &Path {
        self.root.parent().unwrap_or(&self.root)
    }

    /// Removes what an earlier update could not (Windows: the old
    /// executable, in use until the app exited), and updates of this app
    /// that other processes staged and never finished (one that crashed
    /// before it quit).
    pub fn remove_leftovers(&self) {
        let my_pid = std::process::id();
        if let (Some(name), Ok(entries)) =
            (self.root.file_name(), fs::read_dir(self.scratch_parent()))
        {
            let app_name = name.to_string_lossy();
            for entry in entries.flatten() {
                let path = entry.path();
                let file_name = entry.file_name();
                let file_name = file_name.to_string_lossy();
                let theirs = file_name.strip_prefix(STAGED).is_some_and(|rest| {
                    rest.split_once('-').is_some_and(|(owner, app)| {
                        parse_staged_owner(owner)
                            .is_some_and(|pid| pid != my_pid && is_process_confirmed_exited(pid))
                            && app == app_name
                    })
                });
                if theirs {
                    let _ = fs::remove_dir_all(&path);
                }
            }
        }
        let mut dir = self.root.clone();
        let mut components = self.executable.components();
        components.next_back();
        loop {
            clean_leftover_dir(&dir, false);
            match components.next() {
                Some(component) => dir.push(component),
                None => break,
            }
        }
        clean_recorded_leftover_dirs(&self.root);
    }

    /// Replaces the app with the archive at `archive` (`.tar.gz` or `.zip`,
    /// already verified, as `nsh package` makes them), returning the new
    /// app's executable, the one to restart (its name, and on macOS its
    /// `.app`'s, may have changed). The running app is left as it is: the
    /// caller restarts it (`nsh_core::restart`).
    pub fn install(&self, archive: &Path) -> Result<PathBuf, Error> {
        self.stage(archive)?.finish()
    }

    /// The first half of [`Installation::install`]: unpacks `archive` next
    /// to the app and checks the new app as `install` does, without
    /// touching the installed one. [`Staged::finish`] then swaps it in, for
    /// instance as the app quits; dropping the [`Staged`] removes what was
    /// unpacked. Each call uses a distinct scratch directory for this process
    /// so a failed or concurrent stage never disturbs an already-staged
    /// update. What a process that ended without finishing or dropping left is
    /// removed by the next [`Installation::remove_leftovers`].
    pub fn stage(&self, archive: &Path) -> Result<Staged, Error> {
        let scratch = self.staged_dir()?;
        let _ = fs::remove_dir_all(&scratch);
        fs::create_dir(&scratch)?;
        // Removes the directory again if a step below fails.
        let mut staged = Staged {
            installation: self.clone(),
            scratch,
            new: PathBuf::new(),
            target: self.root.clone(),
            executable: PathBuf::new(),
        };
        unpack(archive, &staged.scratch)?;
        staged.new = single_entry(&staged.scratch)?;
        staged.executable = self.check_new(&staged.new)?;
        staged.target = self.target(&staged.new);
        Ok(staged)
    }

    /// Where this process stages an update of this app: beside it, named
    /// after the process and the app so that the next run of the app (and
    /// no other app sharing the directory) knows it for its own.
    fn staged_dir(&self) -> Result<PathBuf, Error> {
        let name = self
            .root
            .file_name()
            .ok_or_else(|| Error::Install("the app has no directory name".into()))?;
        let seq = NEXT_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut staged = OsString::from(format!("{STAGED}{}.{seq}-", std::process::id()));
        staged.push(name);
        Ok(self.scratch_parent().join(staged))
    }

    /// Where the new app goes: the installed app's place, except on macOS
    /// for a `.app` renamed by the update (`Pal.app` to `Endless.app`) when
    /// its new name is free beside it. Windows swaps the entries of the
    /// directory holding the running executable, which cannot move, and
    /// Linux keeps the directory the user's launchers name.
    fn target(&self, new: &Path) -> PathBuf {
        if cfg!(target_os = "macos")
            && is_app_bundle(new)
            && is_app_bundle(&self.root)
            && let (Some(name), Some(parent)) = (new.file_name(), self.root.parent())
            && Some(name) != self.root.file_name()
            && !parent.join(name).exists()
        {
            return parent.join(name);
        }
        self.root.clone()
    }

    /// Whether `new` holds a runnable app; its executable, under `new`.
    fn check_new(&self, new: &Path) -> Result<PathBuf, Error> {
        let executable = new_executable(new, &self.executable)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            if fs::metadata(new.join(&executable))?.permissions().mode() & 0o111 == 0 {
                return Err(Error::Install("the new app is not executable".into()));
            }
        }
        if cfg!(target_os = "macos") && new.extension().is_some_and(|e| e == "app") {
            let status = Command::new("/usr/bin/codesign")
                .args(["--verify", "--deep", "--strict"])
                .arg(new)
                .status()?;
            if !status.success() {
                return Err(Error::Install("its code signature is not valid".into()));
            }
        }
        Ok(executable)
    }
}

/// An update unpacked and checked beside the app ([`Installation::stage`]),
/// not yet in its place. Dropping it removes what was unpacked.
#[derive(Debug)]
pub struct Staged {
    installation: Installation,
    /// The directory unpacked into, beside the app.
    scratch: PathBuf,
    /// The new app, in `scratch`.
    new: PathBuf,
    /// Where the new app goes: the installed app's place, or on macOS its
    /// new name beside it ([`Installation::target`]).
    target: PathBuf,
    /// The new app's executable, under it.
    executable: PathBuf,
}

impl Staged {
    /// The scratch directory holding this staged update beside the installation.
    pub fn scratch_dir(&self) -> &Path {
        &self.scratch
    }

    /// Swaps the staged app in for the installed one, as
    /// [`Installation::install`] does: on Linux two renames, on macOS the
    /// `.app`'s `Contents` (two renames of the bundle when it takes a new
    /// name), on Windows the entries of the directory. Fails, leaving the
    /// installed app as it was, when either moved meanwhile (another
    /// update, the user moving the app). Returns the new app's executable,
    /// the one to restart. The running app is left as it is.
    ///
    /// Borrows `self` so a caller can retry when Windows reports
    /// [`std::io::ErrorKind::ResourceBusy`] (returned only when this
    /// process alone holds an open-file lock blocking the swap and every
    /// completed rename rolled back cleanly). The unpacked staging directory
    /// is kept on `ResourceBusy` and removed on success, on any other error,
    /// or when `self` is dropped.
    pub fn finish(&self) -> Result<PathBuf, Error> {
        let result = (|| {
            let Installation { root, executable } = &self.installation;
            if self.target != *root {
                // The next run, under the new name, would not know these.
                self.installation.remove_leftovers();
            }
            if cfg!(windows) {
                swap_entries(root, &self.new, executable)?;
            } else if cfg!(target_os = "macos") && self.target == *root && is_app_bundle(root) {
                // The `.app` directory itself stays and only what it holds
                // (`Contents`) is swapped: the bundle keeps its file identity,
                // which the Dock's pinned tile and Launch Services follow. A new
                // directory at the same path left the Dock with the old app's
                // tile beside the restarted one's.
                swap_entries(root, &self.new, Path::new(""))?;
            } else {
                swap_directory(root, &self.new, &self.target)?;
            }
            Ok(self.target.join(&self.executable))
        })();
        match &result {
            Err(Error::Io(io_err)) if io_err.kind() == std::io::ErrorKind::ResourceBusy => {}
            _ => {
                let _ = fs::remove_dir_all(&self.scratch);
            }
        }
        result
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.scratch);
    }
}

/// The executable of the app at `new`, relative to it: where the installed
/// app has its own (`installed`) when it is there, else the one the new app
/// names (macOS: `Info.plist`'s `CFBundleExecutable`), else the one runnable
/// file in the directory the installed app's executable sits in
/// (`Contents/MacOS`, or the app's directory).
fn new_executable(new: &Path, installed: &Path) -> Result<PathBuf, Error> {
    if new.join(installed).is_file() {
        return Ok(installed.to_owned());
    }
    if cfg!(target_os = "macos")
        && let Some(name) = bundle_executable(new)
    {
        let executable = Path::new("Contents/MacOS").join(name);
        if new.join(&executable).is_file() {
            return Ok(executable);
        }
    }
    let dir = installed.parent().unwrap_or(Path::new(""));
    let mut found = fs::read_dir(new.join(dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_file()))
        .filter(|entry| runnable(&entry.path()))
        .map(|entry| dir.join(entry.file_name()));
    match (found.next(), found.next()) {
        (Some(executable), None) => Ok(executable),
        _ => Err(Error::Install(format!(
            "the archive has no single app executable in {:?}",
            dir.display().to_string()
        ))),
    }
}

/// Whether the file at `path` is a program: an `.exe` on Windows, an
/// executable file elsewhere.
fn runnable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    }
}

/// `CFBundleExecutable` in a bundle's XML `Info.plist`, as `nsh package`
/// writes it.
fn bundle_executable(bundle: &Path) -> Option<String> {
    let text = fs::read_to_string(bundle.join("Contents/Info.plist")).ok()?;
    let rest = &text[text.find("<key>CFBundleExecutable</key>")? + 29..];
    let rest = rest.trim_start().strip_prefix("<string>")?;
    let name = &rest[..rest.find("</string>")?];
    (!name.is_empty() && !name.contains('/')).then(|| name.to_owned())
}

/// The id in a package's `nsh/app.json`.
fn package_id(root: &Path) -> Option<String> {
    let text = fs::read_to_string(resources(root).join("app.json")).ok()?;
    let info: serde_json::Value = serde_json::from_str(&text).ok()?;
    info.get("id")?.as_str().map(str::to_owned)
}

/// A package's `nsh` directory.
fn resources(root: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        root.join("Contents/Resources/nsh")
    } else {
        root.join("nsh")
    }
}

/// Linux reports a replaced executable as `<path> (deleted)`; the path is
/// the one the user started.
fn dunce_like(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_suffix(" (deleted)") {
        Some(path) => PathBuf::from(path),
        None => path.to_owned(),
    }
}

/// Whether `path` is a macOS application bundle (`*.app`): only a bundle takes
/// a new name from an update; a plain directory (`~/.nsh`) keeps its own.
fn is_app_bundle(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "app")
}

/// A fresh directory in `parent`.
fn staging(parent: &Path) -> std::io::Result<PathBuf> {
    let pid = std::process::id();
    for attempt in 0..100 {
        let path = parent.join(format!("{STAGING}{pid}-{attempt}"));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("no free staging directory"))
}

/// Unpacks an archive; entries outside `into` are refused by both readers.
fn unpack(archive: &Path, into: &Path) -> Result<(), Error> {
    let mut file = fs::File::open(archive)?;
    let mut magic = [0u8; 2];
    std::io::Read::read_exact(&mut file, &mut magic)?;
    std::io::Seek::rewind(&mut file)?;
    match &magic {
        [0x1f, 0x8b] => {
            let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
            tar.set_preserve_permissions(true);
            unpack_tar(&mut tar, into).map_err(|e| Error::Install(format!("unpack: {e}")))
        }
        _ if is_tar(&mut file)? => {
            let mut tar = tar::Archive::new(file);
            tar.set_preserve_permissions(true);
            unpack_tar(&mut tar, into).map_err(|e| Error::Install(format!("unpack: {e}")))
        }
        b"PK" => zip::ZipArchive::new(file)
            .and_then(|mut zip| zip.extract(into))
            .map_err(|e| Error::Install(format!("unpack: {e}"))),
        _ => Err(Error::Install("not a .tar.gz, .tar or .zip".into())),
    }
}

/// Whether `file` is a plain `.tar` (a patched update, [`crate::delta`]):
/// `ustar` at offset 257. Leaves the file at its start.
fn is_tar(file: &mut fs::File) -> std::io::Result<bool> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut magic = [0u8; 5];
    file.seek(SeekFrom::Start(257))?;
    let tar = file.read_exact(&mut magic).is_ok() && &magic == b"ustar";
    file.rewind()?;
    Ok(tar)
}

/// As [`tar::Archive::unpack`], without the AppleDouble files (`._<name>`)
/// macOS's `tar` adds for a file's extended attributes, every file having
/// some there: beside the app they are a second entry, in it they break its
/// signature.
fn unpack_tar<R: std::io::Read>(tar: &mut tar::Archive<R>, into: &Path) -> std::io::Result<()> {
    let mut directories = Vec::new();
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?;
        if path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("._"))
        {
            continue;
        }
        if entry.header().entry_type().is_dir() {
            directories.push(entry);
        } else {
            entry.unpack_in(into)?;
        }
    }
    // Last and deepest first: a directory's mode may not let files in.
    directories.sort_by(|a, b| b.path_bytes().cmp(&a.path_bytes()));
    for mut directory in directories {
        directory.unpack_in(into)?;
    }
    Ok(())
}

/// The one directory an archive holds (`<name>/`, `<name>.app/`).
fn single_entry(dir: &Path) -> Result<PathBuf, Error> {
    let mut entries = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    match (entries.pop(), entries.is_empty()) {
        (Some(entry), true) if entry.path().is_dir() => Ok(entry.path()),
        _ => Err(Error::Install(
            "the archive must hold one directory, the app".into(),
        )),
    }
}

#[derive(Debug)]
struct PathIoError {
    path: PathBuf,
    holders: Vec<String>,
    source: std::io::Error,
}

impl std::fmt::Display for PathIoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.holders.is_empty() {
            write!(f, "{}: {}", self.path.display(), self.source)
        } else {
            write!(
                f,
                "{} (in use by {}): {}",
                self.path.display(),
                self.holders.join(", "),
                self.source
            )
        }
    }
}

impl std::error::Error for PathIoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// Ensures non-deferrable errors never report [`std::io::ErrorKind::ResourceBusy`],
/// which [`Staged::finish`] reserves for a cleanly rolled-back lock held solely
/// by this process.
fn non_deferrable_kind(kind: std::io::ErrorKind) -> std::io::ErrorKind {
    if kind == std::io::ErrorKind::ResourceBusy {
        std::io::ErrorKind::Other
    } else {
        kind
    }
}

fn non_deferrable_error(source: std::io::Error) -> Error {
    let kind = source.kind();
    if kind == std::io::ErrorKind::ResourceBusy {
        Error::Io(std::io::Error::other(source))
    } else {
        Error::Io(source)
    }
}

fn rename_error(path: &Path, source: std::io::Error) -> Error {
    Error::Io(std::io::Error::new(
        non_deferrable_kind(source.kind()),
        PathIoError {
            path: path.to_owned(),
            holders: Vec::new(),
            source,
        },
    ))
}

#[cfg(windows)]
fn is_windows_sharing_error(source: &std::io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    const ERROR_USER_MAPPED_FILE: i32 = 1224;
    matches!(
        source.raw_os_error(),
        Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION | ERROR_USER_MAPPED_FILE)
    )
}

/// Internal error returned by [`swap_into`] and [`evacuate_dir`] so lock
/// ownership is queried only after rollback finishes.
enum SwapFailure {
    Error(Error),
    #[cfg(windows)]
    Rename {
        path: PathBuf,
        source: std::io::Error,
        is_dir: bool,
    },
}

impl From<Error> for SwapFailure {
    fn from(error: Error) -> Self {
        Self::Error(error)
    }
}

#[cfg(windows)]
mod lock_owner {
    use std::{
        collections::BTreeSet,
        ffi::c_void,
        fs,
        os::windows::ffi::OsStrExt as _,
        path::{Path, PathBuf},
        ptr,
    };

    const ERROR_SUCCESS: u32 = 0;
    const ERROR_MORE_DATA: u32 = 234;
    const CCH_RM_SESSION_KEY: usize = 32;
    const CCH_RM_MAX_APP_NAME: usize = 255;
    const CCH_RM_MAX_SVC_NAME: usize = 63;
    /// `RmRebootReasonPermissionDenied | SessionMismatch | CriticalProcess | CriticalService`.
    const RM_REBOOT_OTHER_MASK: u32 = 0x0f;
    const FILE_BATCH_SIZE: usize = 256;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RmUniqueProcess {
        process_id: u32,
        process_start_time: FileTime,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RmProcessInfo {
        process: RmUniqueProcess,
        app_name: [u16; CCH_RM_MAX_APP_NAME + 1],
        service_short_name: [u16; CCH_RM_MAX_SVC_NAME + 1],
        application_type: i32,
        app_status: u32,
        ts_session_id: u32,
        restartable: i32,
    }

    impl RmProcessInfo {
        const fn zeroed() -> Self {
            Self {
                process: RmUniqueProcess {
                    process_id: 0,
                    process_start_time: FileTime { low: 0, high: 0 },
                },
                app_name: [0; CCH_RM_MAX_APP_NAME + 1],
                service_short_name: [0; CCH_RM_MAX_SVC_NAME + 1],
                application_type: 0,
                app_status: 0,
                ts_session_id: 0,
                restartable: 0,
            }
        }
    }

    #[link(name = "rstrtmgr")]
    unsafe extern "system" {
        fn RmStartSession(
            session_handle: *mut u32,
            session_flags: u32,
            session_key: *mut u16,
        ) -> u32;
        fn RmEndSession(session_handle: u32) -> u32;
        fn RmRegisterResources(
            session_handle: u32,
            files_count: u32,
            file_names: *const *const u16,
            applications_count: u32,
            applications: *const c_void,
            services_count: u32,
            service_names: *const *const u16,
        ) -> u32;
        fn RmGetList(
            session_handle: u32,
            proc_info_needed: *mut u32,
            proc_info_count: *mut u32,
            affected_apps: *mut RmProcessInfo,
            reboot_reasons: *mut u32,
        ) -> u32;
    }

    struct Session(u32);

    impl Session {
        fn start() -> Option<Self> {
            let mut handle = 0u32;
            let mut session_key = [0u16; CCH_RM_SESSION_KEY + 1];
            // SAFETY: `handle` is a valid out pointer and `session_key` has
            // `CCH_RM_SESSION_KEY + 1` elements as required by `RmStartSession`.
            let code = unsafe { RmStartSession(&mut handle, 0, session_key.as_mut_ptr()) };
            (code == ERROR_SUCCESS).then_some(Self(handle))
        }

        fn register_files(&self, files: &[PathBuf]) -> bool {
            for chunk in files.chunks(FILE_BATCH_SIZE) {
                let wide: Vec<Vec<u16>> = chunk.iter().map(|path| to_wide_path(path)).collect();
                let ptrs: Vec<*const u16> = wide.iter().map(|path| path.as_ptr()).collect();
                // SAFETY: `self.0` is an open session handle and every pointer in
                // `ptrs` points to a NUL-terminated UTF-16 string living in `wide`.
                let code = unsafe {
                    RmRegisterResources(
                        self.0,
                        ptrs.len() as u32,
                        ptrs.as_ptr(),
                        0,
                        ptr::null(),
                        0,
                        ptr::null(),
                    )
                };
                if code != ERROR_SUCCESS {
                    return false;
                }
            }
            true
        }

        fn list(&self) -> Option<(Vec<RmProcessInfo>, u32)> {
            let mut needed = 0u32;
            let mut count = 0u32;
            let mut reboot_reasons = 0u32;
            let mut buf: Vec<RmProcessInfo> = Vec::new();
            for _ in 0..4 {
                let ptr = if buf.is_empty() {
                    ptr::null_mut()
                } else {
                    buf.as_mut_ptr()
                };
                // SAFETY: `self.0` is an open session handle; `ptr` is null when
                // `count == 0` or points to `count` initialized `RmProcessInfo` entries.
                let code =
                    unsafe { RmGetList(self.0, &mut needed, &mut count, ptr, &mut reboot_reasons) };
                match code {
                    ERROR_SUCCESS => {
                        buf.truncate(count as usize);
                        return Some((buf, reboot_reasons));
                    }
                    ERROR_MORE_DATA => {
                        let len = needed as usize;
                        if len == 0 {
                            return None;
                        }
                        buf.resize(len, RmProcessInfo::zeroed());
                        count = needed;
                    }
                    _ => return None,
                }
            }
            None
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            // SAFETY: `self.0` was opened by `RmStartSession` and is closed once here.
            unsafe {
                RmEndSession(self.0);
            }
        }
    }

    pub(super) enum LockHolders {
        /// Restart Manager confirmed no process currently holds the file (for
        /// example, the handle closed between `fs::rename` and `RmGetList`).
        None,
        SelfOnly,
        Others(Vec<String>),
        Unknown,
    }

    fn to_wide_path(path: &Path) -> Vec<u16> {
        const VERBATIM: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
        const UNC: [u16; 4] = [b'U' as u16, b'N' as u16, b'C' as u16, b'\\' as u16];
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if let Some(rest) = wide.strip_prefix(&VERBATIM)
            && !rest.starts_with(&UNC)
            && rest.len() < 260
        {
            wide.drain(..4);
        }
        wide.push(0);
        wide
    }

    fn collect_regular_files(dir: &Path, out: &mut Vec<PathBuf>) -> bool {
        let Ok(entries) = fs::read_dir(dir) else {
            return false;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                return false;
            };
            let Ok(file_type) = entry.file_type() else {
                return false;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                if !collect_regular_files(&entry.path(), out) {
                    return false;
                }
            } else if file_type.is_file() {
                out.push(entry.path());
            }
        }
        true
    }

    fn format_holder(info: &RmProcessInfo) -> String {
        let pid = info.process.process_id;
        let end = info
            .app_name
            .iter()
            .position(|&ch| ch == 0)
            .unwrap_or(info.app_name.len());
        let name = String::from_utf16_lossy(&info.app_name[..end]);
        let name = name.trim();
        if name.is_empty() {
            format!("pid {pid}")
        } else {
            format!("{name} (pid {pid})")
        }
    }

    /// Queries Windows Restart Manager for the processes holding `path`
    /// (for a directory, every real regular file beneath it). Fails closed to
    /// [`LockHolders::Unknown`] whenever Restart Manager cannot prove that
    /// this process alone holds the lock.
    pub(super) fn query(path: &Path, is_dir: bool) -> LockHolders {
        let files = if is_dir {
            let mut files = Vec::new();
            if !collect_regular_files(path, &mut files) || files.is_empty() {
                return LockHolders::Unknown;
            }
            files
        } else {
            vec![path.to_owned()]
        };
        let Some(session) = Session::start() else {
            return LockHolders::Unknown;
        };
        if !session.register_files(&files) {
            return LockHolders::Unknown;
        }
        let Some((apps, reboot_reasons)) = session.list() else {
            return LockHolders::Unknown;
        };
        let my_pid = std::process::id();
        let mut saw_self = false;
        let mut seen_other_pids = BTreeSet::new();
        let mut others = Vec::new();
        for info in &apps {
            let pid = info.process.process_id;
            if pid == my_pid {
                saw_self = true;
            } else if seen_other_pids.insert(pid) {
                others.push(format_holder(info));
            }
        }
        if !others.is_empty() {
            LockHolders::Others(others)
        } else if saw_self && (reboot_reasons & RM_REBOOT_OTHER_MASK) == 0 {
            LockHolders::SelfOnly
        } else if !is_dir && (reboot_reasons & RM_REBOOT_OTHER_MASK) == 0 {
            LockHolders::None
        } else {
            LockHolders::Unknown
        }
    }
}

/// Replaces `root` by `new`, moved to `target` (`root`, or a new name
/// beside it), by renames; puts the old one back if the new one cannot
/// move.
fn swap_directory(root: &Path, new: &Path, target: &Path) -> Result<(), Error> {
    let name = root
        .file_name()
        .ok_or_else(|| Error::Install("the app has no directory name".into()))?;
    let old = root.with_file_name(format!(
        "{OLD}{}-{}",
        std::process::id(),
        name.to_string_lossy()
    ));
    fs::rename(root, &old).map_err(|e| rename_error(root, e))?;
    if let Err(e) = fs::rename(new, target) {
        fs::rename(&old, root).map_err(|e| rename_error(&old, e))?;
        return Err(rename_error(target, e));
    }
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

/// Swaps the entries of `root` for those of `new`, the old ones renamed in
/// place, since what runs or is held open can be renamed but not removed.
/// Directories holding `executable` (relative to `root`) or open files
/// cannot be renamed on Windows either, so their entries are swapped or
/// evacuated in place. Entries the installer that put the app there owns,
/// and the new app does not ship, stay ([`installer_owned`]). Undone if any
/// step fails.
fn swap_entries(root: &Path, new: &Path, executable: &Path) -> Result<(), Error> {
    let pid = std::process::id();
    #[cfg(windows)]
    let mut retried = false;
    // Only Windows retries; elsewhere the first pass always returns or breaks.
    #[cfg_attr(not(windows), allow(clippy::never_loop))]
    let (renames, remove_dirs) = loop {
        let mut renames = Vec::new();
        let mut remove_dirs = Vec::new();
        match swap_into(root, new, executable, true, &mut renames, &mut remove_dirs) {
            Ok(()) => break (renames, remove_dirs),
            Err(failure) => {
                #[cfg(windows)]
                let mut rolled_back = true;
                for (from, to) in renames.iter().rev() {
                    let result = fs::rename(to, from);
                    #[cfg(windows)]
                    if result.is_err() {
                        rolled_back = false;
                    }
                    #[cfg(not(windows))]
                    let _ = result;
                }
                match failure {
                    SwapFailure::Error(err) => return Err(err),
                    #[cfg(windows)]
                    SwapFailure::Rename {
                        path,
                        source,
                        is_dir,
                    } => match lock_owner::query(&path, is_dir) {
                        // A file whose handle closed between `fs::rename` and
                        // `RmGetList` can succeed on one immediate retry.
                        lock_owner::LockHolders::None if !is_dir && rolled_back && !retried => {
                            retried = true;
                            continue;
                        }
                        lock_owner::LockHolders::SelfOnly if rolled_back => {
                            return Err(Error::Io(std::io::Error::new(
                                std::io::ErrorKind::ResourceBusy,
                                PathIoError {
                                    path,
                                    holders: Vec::new(),
                                    source,
                                },
                            )));
                        }
                        lock_owner::LockHolders::Others(holders) => {
                            return Err(Error::Io(std::io::Error::new(
                                non_deferrable_kind(source.kind()),
                                PathIoError {
                                    path,
                                    holders,
                                    source,
                                },
                            )));
                        }
                        lock_owner::LockHolders::None
                        | lock_owner::LockHolders::SelfOnly
                        | lock_owner::LockHolders::Unknown => {
                            return Err(rename_error(&path, source));
                        }
                    },
                }
            }
        }
    };
    let mut leftover_dirs = BTreeSet::new();
    for (_, to) in renames.iter().rev() {
        if to.file_name().is_some_and(is_old_backup) {
            // What is in use goes on the next run.
            if remove(to).is_err()
                && let Some(rel) = to
                    .parent()
                    .and_then(|parent| relative_subdir_key(root, parent))
            {
                leftover_dirs.insert(rel);
            }
        }
    }
    for dir in &remove_dirs {
        if fs::remove_dir(dir).is_err() {
            // On older Windows builds where delete-pending files remain until
            // handles close, mark this directory so `remove_leftovers` deletes
            // it on the next launch once its `.nsh-updater-old-*` entries are
            // gone.
            let _ = fs::write(dir.join(format!("{EVACUATED}{pid}")), b"");
            if let Some(rel) = relative_subdir_key(root, dir) {
                leftover_dirs.insert(rel);
            }
        }
    }
    if !leftover_dirs.is_empty() {
        record_leftover_dirs(root, &leftover_dirs);
    }
    Ok(())
}

/// One level of [`swap_entries`]; every rename done goes into `renames`, and
/// evacuated directories that the new app dropped go into `remove_dirs`
/// deepest first.
fn swap_into(
    root: &Path,
    new: &Path,
    executable: &Path,
    top: bool,
    renames: &mut Vec<(PathBuf, PathBuf)>,
    remove_dirs: &mut Vec<PathBuf>,
) -> Result<(), SwapFailure> {
    let pid = std::process::id();
    let new_entries = fs::read_dir(new)
        .map_err(non_deferrable_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(non_deferrable_error)?;
    let mut components = executable.components();
    let first = components.next().map(|c| c.as_os_str().to_owned());
    let rest = components.as_path();
    let descend = first.and_then(|first| {
        if rest.as_os_str().is_empty() || !is_real_dir(&root.join(&first)) {
            return None;
        }
        match matching_entry_name(&new_entries, &first) {
            Some((new_name, true)) => Some((first, new_name)),
            _ => None,
        }
    });
    let mut descend_in_use = Vec::new();
    for entry in fs::read_dir(root)
        .map_err(non_deferrable_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(non_deferrable_error)?
    {
        let name = entry.file_name();
        if is_old_backup(&name)
            || is_evacuated_marker(&name)
            || (top && name == LEFTOVERS)
            || descend.as_ref().is_some_and(|(old, _)| old == &name)
        {
            continue;
        }
        if top && installer_owned(&name) && matching_entry_name(&new_entries, &name).is_none() {
            continue;
        }
        let path = entry.path();
        let mut old = OsString::from(format!("{OLD}{pid}-"));
        old.push(&name);
        let to = root.join(old);
        match fs::rename(&path, &to) {
            Ok(()) => renames.push((path, to)),
            Err(e)
                if cfg!(windows)
                    && e.kind() == std::io::ErrorKind::PermissionDenied
                    && entry
                        .file_type()
                        .is_ok_and(|t| t.is_dir() && !t.is_symlink()) =>
            {
                match matching_entry_name(&new_entries, &name) {
                    Some((new_name, true)) => {
                        descend_in_use.push((name, new_name));
                    }
                    None => {
                        evacuate_dir(&path, pid, renames, remove_dirs)?;
                    }
                    #[cfg(windows)]
                    Some((_, false)) => {
                        return Err(SwapFailure::Rename {
                            path,
                            source: e,
                            is_dir: true,
                        });
                    }
                    #[cfg(not(windows))]
                    Some((_, false)) => return Err(SwapFailure::Error(rename_error(&path, e))),
                }
            }
            #[cfg(windows)]
            Err(e) if is_windows_sharing_error(&e) => {
                return Err(SwapFailure::Rename {
                    path,
                    source: e,
                    is_dir: false,
                });
            }
            Err(e) => return Err(SwapFailure::Error(rename_error(&path, e))),
        }
    }
    for entry in new_entries {
        let name = entry.file_name();
        if descend
            .as_ref()
            .is_some_and(|(_, new_name)| new_name == &name)
            || descend_in_use.iter().any(|(_, new_name)| new_name == &name)
        {
            continue;
        }
        let from = entry.path();
        let to = root.join(&name);
        fs::rename(&from, &to).map_err(|e| SwapFailure::Error(rename_error(&to, e)))?;
        renames.push((from, to));
    }
    if let Some((old_dir, new_dir)) = descend {
        swap_into(
            &root.join(old_dir),
            &new.join(new_dir),
            rest,
            false,
            renames,
            remove_dirs,
        )?;
    }
    for (old_dir, new_dir) in descend_in_use {
        swap_into(
            &root.join(old_dir),
            &new.join(new_dir),
            Path::new(""),
            false,
            renames,
            remove_dirs,
        )?;
    }
    Ok(())
}

/// Finds an entry in `entries` matching `name` (exact first, falling back to
/// case-insensitive on Windows), returning `(actual_name, is_real_dir)`.
fn matching_entry_name(
    entries: &[fs::DirEntry],
    name: &std::ffi::OsStr,
) -> Option<(OsString, bool)> {
    let is_dir = |entry: &fs::DirEntry| {
        entry
            .file_type()
            .is_ok_and(|t| t.is_dir() && !t.is_symlink())
    };
    if let Some(entry) = entries.iter().find(|entry| entry.file_name() == name) {
        return Some((entry.file_name(), is_dir(entry)));
    }
    if cfg!(windows) {
        let target = name.to_string_lossy().to_lowercase();
        if let Some(entry) = entries
            .iter()
            .find(|entry| entry.file_name().to_string_lossy().to_lowercase() == target)
        {
            return Some((entry.file_name(), is_dir(entry)));
        }
    }
    None
}

/// Renames every non-`OLD` entry inside an in-use directory so the directory
/// can be removed after the swap (or restored on rollback), descending into
/// real subdirectories that Windows also refuses to rename.
fn evacuate_dir(
    dir: &Path,
    pid: u32,
    renames: &mut Vec<(PathBuf, PathBuf)>,
    remove_dirs: &mut Vec<PathBuf>,
) -> Result<(), SwapFailure> {
    for entry in fs::read_dir(dir)
        .map_err(non_deferrable_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(non_deferrable_error)?
    {
        let name = entry.file_name();
        if is_old_backup(&name) || is_evacuated_marker(&name) {
            continue;
        }
        let path = entry.path();
        let mut old = OsString::from(format!("{OLD}{pid}-"));
        old.push(&name);
        let to = dir.join(old);
        match fs::rename(&path, &to) {
            Ok(()) => renames.push((path, to)),
            Err(e)
                if cfg!(windows)
                    && e.kind() == std::io::ErrorKind::PermissionDenied
                    && entry
                        .file_type()
                        .is_ok_and(|t| t.is_dir() && !t.is_symlink()) =>
            {
                evacuate_dir(&path, pid, renames, remove_dirs)?;
            }
            #[cfg(windows)]
            Err(e) if is_windows_sharing_error(&e) => {
                return Err(SwapFailure::Rename {
                    path,
                    source: e,
                    is_dir: false,
                });
            }
            Err(e) => return Err(SwapFailure::Error(rename_error(&path, e))),
        }
    }
    remove_dirs.push(dir.to_owned());
    Ok(())
}

/// Whether `name` matches an updater backup created by this module
/// (`.nsh-updater-old-<pid>-<rest>`).
fn is_old_backup(name: &std::ffi::OsStr) -> bool {
    let lossy = name.to_string_lossy();
    let Some(rest) = lossy.strip_prefix(OLD) else {
        return false;
    };
    rest.split_once('-').is_some_and(|(pid, tail)| {
        !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()) && !tail.is_empty()
    })
}

/// Whether `name` matches a deferred directory cleanup marker written by
/// [`swap_entries`] (`.nsh-updater-evacuated-<pid>`).
fn is_evacuated_marker(name: &std::ffi::OsStr) -> bool {
    let lossy = name.to_string_lossy();
    let Some(pid) = lossy.strip_prefix(EVACUATED) else {
        return false;
    };
    !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit())
}

/// Returns `dir` relative to `root` as a `/`-separated key when `dir` is a
/// strict subdirectory of `root` made of non-empty UTF-8 normal components.
fn relative_subdir_key(root: &Path, dir: &Path) -> Option<String> {
    let rel = dir.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for component in rel.components() {
        let Component::Normal(segment) = component else {
            return None;
        };
        let segment = segment.to_str()?;
        if segment.is_empty() || segment.contains(['/', '\n', '\r']) {
            return None;
        }
        parts.push(segment);
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn is_valid_leftover_key(rel: &str) -> bool {
    if rel.is_empty() || rel.contains(['\n', '\r']) {
        return false;
    }
    rel.split('/').all(|segment| {
        if segment.is_empty() {
            return false;
        }
        let mut components = Path::new(segment).components();
        matches!(
            (components.next(), components.next()),
            (Some(Component::Normal(_)), None)
        )
    })
}

/// Resolves a recorded relative directory key under `root`, rejecting any
/// non-normal component or symlink along the path.
fn resolve_real_subdir(root: &Path, rel: &str) -> Option<PathBuf> {
    if !is_valid_leftover_key(rel) {
        return None;
    }
    let mut path = root.to_path_buf();
    for segment in rel.split('/') {
        path.push(segment);
        if !is_real_dir(&path) {
            return None;
        }
    }
    Some(path)
}

fn format_leftover_dirs(dirs: &BTreeSet<&str>) -> String {
    let mut out = String::new();
    for dir in dirs {
        out.push_str(dir);
        out.push('\n');
    }
    out
}

/// Merges `dirs` with any valid entries already in `root/.nsh-updater-leftovers`
/// and writes them sorted, one per line.
fn record_leftover_dirs(root: &Path, dirs: &BTreeSet<String>) {
    let index_path = root.join(LEFTOVERS);
    let existing = fs::read_to_string(&index_path).ok();
    let mut merged: BTreeSet<&str> = dirs.iter().map(String::as_str).collect();
    if let Some(existing) = &existing {
        for line in existing.lines() {
            if is_valid_leftover_key(line) {
                merged.insert(line);
            }
        }
    }
    if !merged.is_empty() {
        let _ = fs::write(&index_path, format_leftover_dirs(&merged));
    }
}

/// Cleans only the nested directories recorded in `root/.nsh-updater-leftovers`,
/// returning immediately without walking `root` when the index is absent.
fn clean_recorded_leftover_dirs(root: &Path) {
    let index_path = root.join(LEFTOVERS);
    let Ok(content) = fs::read_to_string(&index_path) else {
        return;
    };
    let mut recorded: Vec<&str> = content.lines().filter(|line| !line.is_empty()).collect();
    // Deepest first so nested evacuated child directories are removed before
    // their parents.
    recorded.sort_by(|a, b| {
        b.matches('/')
            .count()
            .cmp(&a.matches('/').count())
            .then_with(|| a.cmp(b))
    });
    recorded.dedup();
    let mut remaining: BTreeSet<&str> = BTreeSet::new();
    for rel in recorded {
        let Some(dir) = resolve_real_subdir(root, rel) else {
            continue;
        };
        let has_pending_child = remaining.iter().any(|pending| {
            pending
                .strip_prefix(rel)
                .is_some_and(|rest| rest.starts_with('/'))
        });
        if has_pending_child {
            clean_leftover_dir(&dir, false);
            remaining.insert(rel);
        } else if !clean_leftover_dir(&dir, true) {
            remaining.insert(rel);
        }
    }
    if remaining.is_empty() {
        let _ = fs::remove_file(&index_path);
    } else {
        let updated = format_leftover_dirs(&remaining);
        if updated != content {
            let _ = fs::write(&index_path, updated);
        }
    }
}

/// Removes `.nsh-updater-old-*` entries directly inside `dir`. When
/// `prune_if_evacuated` is `true`, also removes `dir` if it carries an
/// `.nsh-updater-evacuated-*` marker and has no other entries remaining.
/// Returns `true` when nothing in `dir` still needs a later retry.
fn clean_leftover_dir(dir: &Path, prune_if_evacuated: bool) -> bool {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => return e.kind() == std::io::ErrorKind::NotFound,
    };
    let mut all_backups_removed = true;
    let mut evacuated_markers = Vec::new();
    let mut has_other_entries = false;
    for entry in entries {
        let Ok(entry) = entry else {
            all_backups_removed = false;
            continue;
        };
        let path = entry.path();
        let name = entry.file_name();
        if is_old_backup(&name) {
            if remove(&path).is_err() {
                all_backups_removed = false;
            }
        } else if is_evacuated_marker(&name) {
            evacuated_markers.push(path);
        } else {
            has_other_entries = true;
        }
    }
    if !prune_if_evacuated || evacuated_markers.is_empty() {
        return all_backups_removed;
    }
    if has_other_entries {
        for marker in &evacuated_markers {
            if fs::remove_file(marker).is_err() {
                all_backups_removed = false;
            }
        }
        return all_backups_removed;
    }
    if !all_backups_removed {
        return false;
    }
    for marker in &evacuated_markers {
        if fs::remove_file(marker).is_err() {
            return false;
        }
    }
    if fs::remove_dir(dir).is_ok() {
        true
    } else {
        if let Some(marker) = evacuated_markers.first() {
            let _ = fs::write(marker, b"");
        }
        false
    }
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.is_symlink())
}

/// An Inno Setup uninstaller's own files (`unins000.exe`, `.dat`, `.msg`),
/// which `nsh package --target windows`'s installer writes into the app's
/// directory: an update that removed them would leave the app installed
/// with no way to uninstall it, and its entry in Settings › Apps broken.
fn installer_owned(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy().to_ascii_lowercase();
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    matches!(extension, "exe" | "dat" | "msg")
        && stem.len() == 8
        && stem.starts_with("unins")
        && stem[5..].bytes().all(|b| b.is_ascii_digit())
}

fn remove(path: &Path) -> std::io::Result<()> {
    if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory removed at the end of the test.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> TempDir {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("nsh-updater-{}-{n}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const CONFIG: &[u8] = b"{config}";

    /// A package of `id`, version `version`, under `dir/name`.
    fn package(dir: &Path, name: &str, id: &str, version: &str) -> (PathBuf, PathBuf) {
        package_of(dir, name, "App", id, version)
    }

    /// As [`package`], its executable named `executable`.
    fn package_of(
        dir: &Path,
        name: &str,
        executable: &str,
        id: &str,
        version: &str,
    ) -> (PathBuf, PathBuf) {
        let root = dir.join(name);
        let (exe, resources) = if cfg!(target_os = "macos") {
            (
                root.join("Contents/MacOS").join(executable),
                root.join("Contents/Resources/nsh"),
            )
        } else if cfg!(windows) {
            (root.join(format!("{executable}.exe")), root.join("nsh"))
        } else {
            (root.join(executable), root.join("nsh"))
        };
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::create_dir_all(resources.join("assets")).unwrap();
        fs::write(resources.join("assets").join(crate::CONFIG_ASSET), CONFIG).unwrap();
        fs::write(&exe, version).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(
            resources.join("app.json"),
            serde_json::json!({ "id": id, "version": version }).to_string(),
        )
        .unwrap();
        (root, exe)
    }

    /// The version in a package's `app.json`.
    fn version(root: &Path) -> String {
        let text = fs::read_to_string(resources(root).join("app.json")).unwrap();
        let info: serde_json::Value = serde_json::from_str(&text).unwrap();
        info["version"].as_str().unwrap().to_owned()
    }

    /// Makes the package runnable as far as `codesign` is concerned, as `nsh
    /// package` does; elsewhere there is nothing to do.
    fn sign(root: &Path) {
        sign_as(root, "App", "com.example.app");
    }

    fn sign_as(root: &Path, executable: &str, id: &str) {
        if !cfg!(target_os = "macos") {
            return;
        }
        fs::copy(
            "/usr/bin/true",
            root.join("Contents/MacOS").join(executable),
        )
        .unwrap();
        fs::write(
            root.join("Contents/Info.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>{executable}</string>
<key>CFBundleIdentifier</key><string>{id}</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>"#
            ),
        )
        .unwrap();
        let output = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-", "--timestamp=none"])
            .arg(root)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    fn tar_gz(dir: &Path, root: &Path, archive: &str) -> PathBuf {
        let path = dir.join(archive);
        let gz = flate2::write::GzEncoder::new(
            fs::File::create(&path).unwrap(),
            flate2::Compression::fast(),
        );
        let mut tar = tar::Builder::new(gz);
        tar.append_dir_all(root.file_name().unwrap(), root).unwrap();
        tar.into_inner().unwrap().finish().unwrap();
        path
    }

    fn name() -> &'static str {
        if cfg!(target_os = "macos") {
            "App.app"
        } else {
            "App"
        }
    }

    #[test]
    fn only_a_package_of_this_id_is_an_installation() {
        let dir = TempDir::new();
        let (_, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        assert!(Installation::of(&exe, "com.example.app", CONFIG).is_some());
        // A plugin of its own source inside this app, even naming its id.
        assert!(Installation::of(&exe, "com.example.app", b"{other}").is_none());
        assert!(Installation::of(&exe, "com.other", CONFIG).is_none());
        let bare = dir.path().join("bare");
        fs::create_dir_all(&bare).unwrap();
        assert!(Installation::of(&bare.join("host"), "com.example.app", CONFIG).is_none());
    }

    #[test]
    fn an_archive_replaces_the_app() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let build = dir.path().join("build");
        let (new, _) = package(&build, name(), "com.example.app", "2.0.0");
        fs::write(resources(&new).join("added"), "x").unwrap();
        sign(&new);
        let archive = tar_gz(&build, &new, "new.tar.gz");

        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        assert!(installation.can_install());
        installation.install(&archive).unwrap();

        assert_eq!(version(&root), "2.0.0");
        assert!(resources(&root).join("added").exists());
        // Nothing is left beside it.
        let left: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".nsh-updater"))
            .collect();
        assert_eq!(left, Vec::<String>::new());
    }

    /// On macOS the `.app` directory stays the same file and only its
    /// `Contents` is swapped: the Dock's pinned tile follows that file, and
    /// a new directory at the same path showed the restarted app as a
    /// second Dock icon. Nothing else is left inside the bundle, which
    /// `codesign` would refuse.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_app_bundle_keeps_its_directory() {
        use std::os::unix::fs::MetadataExt as _;
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let inode = fs::metadata(&root).unwrap().ino();
        let build = dir.path().join("build");
        let (new, _) = package(&build, name(), "com.example.app", "2.0.0");
        sign(&new);
        let archive = tar_gz(&build, &new, "new.tar.gz");

        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        let installed = installation.install(&archive).unwrap();

        assert_eq!(installed, exe);
        assert_eq!(version(&root), "2.0.0");
        assert_eq!(fs::metadata(&root).unwrap().ino(), inode);
        let inside: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(inside, ["Contents"]);
        assert_eq!(left_beside(dir.path()), Vec::<String>::new());
        let status = Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&root)
            .status()
            .unwrap();
        assert!(status.success());
    }

    /// `tar -czf` on a Mac, as the guide has a developer archive an app they
    /// signed themselves.
    #[test]
    fn a_patch_from_the_installed_app_installs() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let build = dir.path().join("build");
        let (new, _) = package(&build, name(), "com.example.app", "2.0.0");
        fs::write(resources(&new).join("added"), "x").unwrap();
        sign(&new);
        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        let mut base = Vec::new();
        installation.delta_base(&mut base).unwrap();
        let mut tar = Vec::new();
        let result = crate::delta::tree(&new, &mut tar).unwrap();
        let mut patch = Vec::new();
        crate::delta::make(&base, &tar, &mut patch).unwrap();

        let patched = build.join("patched.tar");
        let out = fs::File::create(&patched).unwrap();
        crate::delta::apply(&base, &patch[..], out, &result).unwrap();
        installation.install(&patched).unwrap();
        assert_eq!(version(&root), "2.0.0");
        assert!(resources(&root).join("added").exists());
    }

    #[test]
    fn apple_double_files_are_not_installed() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let build = dir.path().join("build");
        let (new, _) = package(&build, name(), "com.example.app", "2.0.0");
        sign(&new);
        let path = build.join("new.tar.gz");
        let gz = flate2::write::GzEncoder::new(
            fs::File::create(&path).unwrap(),
            flate2::Compression::fast(),
        );
        let mut tar = tar::Builder::new(gz);
        let double = |tar: &mut tar::Builder<_>, path: String| {
            let mut header = tar::Header::new_gnu();
            header.set_size(1);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, path, &b"x"[..]).unwrap();
        };
        double(&mut tar, format!("._{}", name()));
        double(&mut tar, format!("{}/._inner", name()));
        tar.append_dir_all(name(), &new).unwrap();
        tar.into_inner().unwrap().finish().unwrap();

        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        installation.install(&path).unwrap();

        assert_eq!(version(&root), "2.0.0");
        assert!(!root.join("._inner").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_app_codesign_refuses_changes_nothing() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let build = dir.path().join("build");
        let (new, _) = package(&build, name(), "com.example.app", "2.0.0");
        sign(&new);
        // Changed after signing.
        fs::write(
            resources(&new).join("app.json"),
            r#"{"id":"com.example.app","version":"3.0.0"}"#,
        )
        .unwrap();
        let archive = tar_gz(&build, &new, "new.tar.gz");

        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        let error = installation.install(&archive).unwrap_err().to_string();
        assert!(error.contains("code signature"), "{error}");
        assert_eq!(version(&root), "1.0.0");
    }

    /// A directory installation (`nsh upgrade` replacing `~/.nsh` with an
    /// archive whose top entry is `nsh/`) stays where it is on every
    /// platform: only an `.app` takes the name of the new one.
    #[test]
    fn a_directory_keeps_its_place_whatever_the_new_entry_is_named() {
        let dir = TempDir::new();
        let root = dir.path().join(".nsh");
        let installation = Installation::directory(&root, &root.join("bin/nsh")).unwrap();
        let staged = dir.path().join(format!("{STAGED}1-.nsh"));
        assert_eq!(installation.target(&staged.join("nsh")), root);
        assert_eq!(installation.target(&staged.join("nsh.app")), root);
    }

    /// `Pal` (`com.example.pal`) becomes `Endless` (`com.example.endless`):
    /// a new id and executable name install, the restart starts the new
    /// executable, and nothing is left beside the app.
    #[test]
    fn an_app_moved_to_a_new_id_and_name_installs() {
        let (old_name, new_name) = if cfg!(target_os = "macos") {
            ("Pal.app", "Endless.app")
        } else {
            ("Pal", "Endless")
        };
        let dir = TempDir::new();
        let (root, exe) = package_of(dir.path(), old_name, "Pal", "com.example.pal", "1.0.0");
        let build = dir.path().join("build");
        let (new, _) = package_of(&build, new_name, "Endless", "com.example.endless", "2.0.0");
        sign_as(&new, "Endless", "com.example.endless");
        let archive = tar_gz(&build, &new, "new.tar.gz");

        let installation = Installation::of(&exe, "com.example.pal", CONFIG).unwrap();
        // A stage an earlier run of Pal left when it crashed.
        let crashed = dir
            .path()
            .join(format!("{STAGED}{}-{old_name}", exited_pid()));
        fs::create_dir_all(&crashed).unwrap();
        let installed = installation.install(&archive).unwrap();

        // macOS renames the bundle; Linux and Windows keep the directory.
        let expected_root = if cfg!(target_os = "macos") {
            dir.path().join(new_name)
        } else {
            root.clone()
        };
        let expected_exe = if cfg!(target_os = "macos") {
            expected_root.join("Contents/MacOS/Endless")
        } else if cfg!(windows) {
            expected_root.join("Endless.exe")
        } else {
            expected_root.join("Endless")
        };
        assert_eq!(installed, expected_exe);
        assert!(installed.is_file());
        assert_eq!(version(&expected_root), "2.0.0");
        assert_eq!(
            package_id(&expected_root).as_deref(),
            Some("com.example.endless")
        );
        if cfg!(target_os = "macos") {
            assert!(!root.exists());
        } else {
            assert!(!exe.exists());
        }
        // The new app, at its next start, is found by its new id and
        // removes what it may (Windows: the old executable).
        Installation::of(&installed, "com.example.endless", CONFIG)
            .unwrap()
            .remove_leftovers();
        assert_eq!(left_beside(dir.path()), Vec::<String>::new());
    }

    /// Windows' layout, on every system: the running `Pal.exe` is swapped
    /// for `Endless.exe` in place.
    #[test]
    fn entries_swap_to_a_renamed_executable() {
        let dir = TempDir::new();
        let root = dir.path().join("Pal");
        let new = dir.path().join("Endless");
        fs::create_dir_all(root.join("nsh")).unwrap();
        fs::create_dir_all(new.join("nsh")).unwrap();
        fs::write(root.join("Pal.exe"), "old").unwrap();
        fs::write(new.join("Endless.exe"), "new").unwrap();
        swap_entries(&root, &new, Path::new("Pal.exe")).unwrap();
        assert_eq!(fs::read_to_string(root.join("Endless.exe")).unwrap(), "new");
        assert!(!root.join("Pal.exe").exists());
    }

    #[test]
    fn an_archive_without_a_single_executable_changes_nothing() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let build = dir.path().join("build");
        let (new, new_exe) = package_of(&build, name(), "One", "com.example.app", "2.0.0");
        let second = new_exe.with_file_name(if cfg!(windows) { "Two.exe" } else { "Two" });
        fs::copy(&new_exe, &second).unwrap();
        let archive = tar_gz(&build, &new, "new.tar.gz");
        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        let error = installation.install(&archive).unwrap_err().to_string();
        assert!(error.contains("single app executable"), "{error}");
        assert_eq!(version(&root), "1.0.0");
    }

    #[cfg(unix)]
    #[test]
    fn a_non_executable_update_leaves_the_old_app_intact() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let build = dir.path().join("build");
        let (new, new_exe) = package(&build, name(), "com.example.app", "2.0.0");
        sign(&new);
        fs::set_permissions(new_exe, fs::Permissions::from_mode(0o644)).unwrap();
        let archive = tar_gz(&build, &new, "new.tar.gz");
        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        assert!(
            installation
                .install(&archive)
                .unwrap_err()
                .to_string()
                .contains("not executable")
        );
        assert_eq!(version(&root), "1.0.0");
        assert_eq!(fs::read_to_string(exe).unwrap(), "1.0.0");
    }

    #[test]
    fn garbage_is_not_an_archive() {
        let dir = TempDir::new();
        let (_, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let archive = dir.path().join("x");
        fs::write(&archive, "not an archive").unwrap();
        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        assert!(installation.install(&archive).is_err());
        assert_eq!(fs::read_to_string(&exe).unwrap(), "1.0.0");
    }

    /// What `.nsh-updater` left beside the app.
    fn left_beside(dir: &Path) -> Vec<String> {
        let mut left: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".nsh-updater"))
            .collect();
        left.sort();
        left
    }

    #[test]
    fn a_staged_update_replaces_the_app_only_when_finished() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let build = dir.path().join("build");
        let (new, _) = package(&build, name(), "com.example.app", "2.0.0");
        sign(&new);
        let archive = tar_gz(&build, &new, "new.tar.gz");
        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();

        // Dropped: the app stays, nothing is left.
        drop(installation.stage(&archive).unwrap());
        assert_eq!(version(&root), "1.0.0");
        assert_eq!(left_beside(dir.path()), Vec::<String>::new());

        // Staging a replacement uses a distinct scratch directory; dropping the
        // superseded handle cleans up only its own directory before finishing.
        let first = installation.stage(&archive).unwrap();
        let staged = installation.stage(&archive).unwrap();
        assert_eq!(version(&root), "1.0.0");
        assert_eq!(left_beside(dir.path()).len(), 2);
        drop(first);
        assert_eq!(left_beside(dir.path()).len(), 1);
        staged.finish().unwrap();
        assert_eq!(version(&root), "2.0.0");
        assert_eq!(left_beside(dir.path()), Vec::<String>::new());
    }

    #[test]
    fn a_staged_update_is_checked_when_staged() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let build = dir.path().join("build");
        let new = build.join(name());
        fs::create_dir_all(resources(&new)).unwrap();
        let archive = tar_gz(&build, &new, "new.tar.gz");
        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        assert!(installation.stage(&archive).is_err());
        assert_eq!(version(&root), "1.0.0");
        assert_eq!(left_beside(dir.path()), Vec::<String>::new());
    }

    #[test]
    fn finishing_after_the_app_moved_changes_nothing() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let build = dir.path().join("build");
        let (new, _) = package(&build, name(), "com.example.app", "2.0.0");
        sign(&new);
        let archive = tar_gz(&build, &new, "new.tar.gz");
        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        let staged = installation.stage(&archive).unwrap();
        let moved = dir.path().join("moved");
        fs::rename(&root, &moved).unwrap();
        assert!(staged.finish().is_err());
        assert!(!root.exists());
        assert_eq!(version(&moved), "1.0.0");
        assert_eq!(left_beside(dir.path()), Vec::<String>::new());
    }

    fn exited_pid() -> u32 {
        #[cfg(unix)]
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .spawn()
            .unwrap();
        #[cfg(windows)]
        let mut child = Command::new("cmd").args(["/C", "exit 0"]).spawn().unwrap();
        let pid = child.id();
        let _ = child.wait();
        pid
    }

    #[test]
    fn leftovers_are_stages_of_this_app_by_other_processes() {
        let dir = TempDir::new();
        let (_, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        let own = installation.staged_dir().unwrap();
        let own_second = installation.staged_dir().unwrap();
        assert_ne!(own, own_second);

        let dead = exited_pid();
        // Hold a piped stdin open so the child stays alive reliably without
        // relying on wall-clock timers or interactive console handles.
        #[cfg(unix)]
        let mut live_child = Command::new("/bin/sh")
            .args(["-c", "read _"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        #[cfg(windows)]
        let mut live_child = Command::new("cmd")
            .args(["/C", "set /p _="])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let live = live_child.id();

        let crashed = dir.path().join(format!("{STAGED}{dead}-{}", name()));
        let crashed_seq = dir.path().join(format!("{STAGED}{dead}.7-{}", name()));
        let live_legacy = dir.path().join(format!("{STAGED}{live}-{}", name()));
        let live_seq = dir.path().join(format!("{STAGED}{live}.2-{}", name()));
        let other_app = dir.path().join(format!("{STAGED}{dead}-Other{}", name()));
        let other_app_dashed = dir.path().join(format!("{STAGED}{dead}-x-{}", name()));
        for path in [
            &own,
            &own_second,
            &crashed,
            &crashed_seq,
            &live_legacy,
            &live_seq,
            &other_app,
            &other_app_dashed,
        ] {
            fs::create_dir_all(path).unwrap();
        }
        installation.remove_leftovers();
        drop(live_child.stdin.take());
        let _ = live_child.wait();

        assert!(own.exists());
        assert!(own_second.exists());
        assert!(!crashed.exists());
        assert!(!crashed_seq.exists());
        assert!(live_legacy.exists());
        assert!(live_seq.exists());
        assert!(other_app.exists());
        assert!(other_app_dashed.exists());
    }

    #[test]
    fn failed_second_stage_leaves_earlier_staged_update_installable() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let build = dir.path().join("build");
        let (v2, _) = package(&build, name(), "com.example.app", "2.0.0");
        sign(&v2);
        let archive_v2 = tar_gz(&build, &v2, "v2.tar.gz");
        let bad_archive = build.join("v3-bad.tar.gz");
        fs::write(&bad_archive, b"not an archive").unwrap();

        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        let staged_v2 = installation.stage(&archive_v2).unwrap();
        assert!(installation.stage(&bad_archive).is_err());

        staged_v2.finish().unwrap();
        assert_eq!(version(&root), "2.0.0");
    }

    #[test]
    fn entries_are_swapped_in_place_and_undone_on_failure() {
        let dir = TempDir::new();
        let root = dir.path().join("root");
        let new = dir.path().join("new");
        fs::create_dir_all(root.join("nsh")).unwrap();
        fs::create_dir_all(new.join("nsh")).unwrap();
        fs::write(root.join("App.exe"), "old").unwrap();
        fs::write(root.join("gone"), "old").unwrap();
        fs::write(new.join("App.exe"), "new").unwrap();
        swap_entries(&root, &new, Path::new("App.exe")).unwrap();
        assert_eq!(fs::read_to_string(root.join("App.exe")).unwrap(), "new");
        assert!(!root.join("gone").exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);

        // A new tree that is not there: everything is put back.
        let missing = dir.path().join("missing");
        assert!(swap_entries(&root, &missing, Path::new("App.exe")).is_err());
        assert_eq!(fs::read_to_string(root.join("App.exe")).unwrap(), "new");
        assert!(root.join("nsh").is_dir());
    }

    /// Windows cannot rename the directory holding the running executable
    /// (`bin/nsh.exe`): its entries are swapped, the rest as a whole.
    #[test]
    fn the_directory_holding_the_executable_is_swapped_inside() {
        let dir = TempDir::new();
        let root = dir.path().join("root");
        let new = dir.path().join("new");
        for tree in [&root, &new] {
            fs::create_dir_all(tree.join("bin")).unwrap();
            fs::create_dir_all(tree.join("runtime")).unwrap();
        }
        fs::write(root.join("bin/nsh.exe"), "old").unwrap();
        fs::write(root.join("bin/gone.exe"), "old").unwrap();
        fs::write(root.join("runtime/old"), "old").unwrap();
        fs::write(new.join("bin/nsh.exe"), "new").unwrap();
        fs::write(new.join("runtime/new"), "new").unwrap();
        let exe = Path::new("bin/nsh.exe");
        swap_entries(&root, &new, exe).unwrap();
        assert_eq!(fs::read_to_string(root.join("bin/nsh.exe")).unwrap(), "new");
        assert!(!root.join("bin/gone.exe").exists());
        assert!(root.join("runtime/new").exists());
        assert!(!root.join("runtime/old").exists());
    }

    /// The installer's uninstaller is not the app's: an update keeps it.
    #[test]
    fn an_installers_uninstaller_outlives_an_update() {
        let dir = TempDir::new();
        let root = dir.path().join("root");
        let new = dir.path().join("new");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&new).unwrap();
        fs::write(root.join("App.exe"), "old").unwrap();
        fs::write(root.join("unins000.exe"), "uninstaller").unwrap();
        fs::write(root.join("unins000.dat"), "log").unwrap();
        fs::write(root.join("uninstall-notes.txt"), "old").unwrap();
        fs::write(new.join("App.exe"), "new").unwrap();
        swap_entries(&root, &new, Path::new("App.exe")).unwrap();
        assert_eq!(fs::read_to_string(root.join("App.exe")).unwrap(), "new");
        assert_eq!(
            fs::read_to_string(root.join("unins000.exe")).unwrap(),
            "uninstaller"
        );
        assert_eq!(
            fs::read_to_string(root.join("unins000.dat")).unwrap(),
            "log"
        );
        // Only the uninstaller's own names: anything else the app no longer ships goes.
        assert!(!root.join("uninstall-notes.txt").exists());
        assert!(installer_owned(std::ffi::OsStr::new("UNINS001.MSG")));
        assert!(!installer_owned(std::ffi::OsStr::new("unins.exe")));
        assert!(!installer_owned(std::ffi::OsStr::new("uninstall.exe")));
    }

    #[test]
    fn an_archive_replaces_a_directory() {
        let dir = TempDir::new();
        let root = dir.path().join("nsh");
        let build = dir.path().join("build");
        let new = build.join("nsh");
        for (tree, version) in [(&root, "old"), (&new, "new")] {
            fs::create_dir_all(tree.join("bin")).unwrap();
            fs::write(tree.join("bin/nsh"), version).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(tree.join("bin/nsh"), fs::Permissions::from_mode(0o755))
                    .unwrap();
            }
        }
        fs::write(root.join("bin/stale"), "old").unwrap();
        let archive = tar_gz(&build, &new, "nsh.tar.gz");

        let installation = Installation::directory(&root, &root.join("bin/nsh")).unwrap();
        assert!(Installation::directory(&root, &dir.path().join("elsewhere")).is_none());
        installation.install(&archive).unwrap();
        assert_eq!(fs::read_to_string(root.join("bin/nsh")).unwrap(), "new");
        assert!(!root.join("bin/stale").exists());

        // An archive without the executable is refused.
        let empty = build.join("empty");
        fs::create_dir_all(empty.join("bin")).unwrap();
        fs::write(empty.join("bin/other"), "x").unwrap();
        let archive = tar_gz(&build, &empty, "empty.tar.gz");
        assert!(installation.install(&archive).is_err());
        assert_eq!(fs::read_to_string(root.join("bin/nsh")).unwrap(), "new");
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_parent_cannot_install() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let parent = root.parent().unwrap();
        fs::set_permissions(parent, fs::Permissions::from_mode(0o555)).unwrap();
        let can = Installation::of(&exe, "com.example.app", CONFIG)
            .unwrap()
            .can_install();
        let writable_anyway = fs::File::create(parent.join("probe")).is_ok();
        fs::set_permissions(parent, fs::Permissions::from_mode(0o755)).unwrap();
        // Root ignores the mode.
        assert_eq!(can, writable_anyway);
    }

    #[cfg(windows)]
    fn open_shared_read_delete(path: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_SHARE_READ: u32 = 1;
        const FILE_SHARE_DELETE: u32 = 4;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(path)
            .unwrap()
    }

    fn old_entries_under(dir: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name();
                if is_old_backup(&name) || is_evacuated_marker(&name) || name == LEFTOVERS {
                    found.push(path);
                } else if entry
                    .file_type()
                    .is_ok_and(|t| t.is_dir() && !t.is_symlink())
                {
                    found.extend(old_entries_under(&path));
                }
            }
        }
        found
    }

    #[cfg(windows)]
    struct MappedImage {
        _file: fs::File,
        mapping: *mut std::ffi::c_void,
        view: *const std::ffi::c_void,
    }

    #[cfg(windows)]
    impl MappedImage {
        /// Maps a PE image with `FILE_SHARE_READ | FILE_SHARE_DELETE` and
        /// `PAGE_READONLY | SEC_IMAGE_NO_EXECUTE`: Windows blocks renaming
        /// ancestor directories and blocks deleting the mapped file while
        /// allowing the file itself to be renamed, across all Windows versions.
        fn open(path: &Path) -> Self {
            use std::{ffi::c_void, os::windows::io::AsRawHandle as _, ptr};
            const PAGE_READONLY: u32 = 0x02;
            const SEC_IMAGE_NO_EXECUTE: u32 = 0x1100_0000;
            const FILE_MAP_READ: u32 = 0x04;
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn CreateFileMappingW(
                    file: *mut c_void,
                    attributes: *const c_void,
                    protect: u32,
                    max_size_high: u32,
                    max_size_low: u32,
                    name: *const u16,
                ) -> *mut c_void;
                fn MapViewOfFile(
                    mapping: *mut c_void,
                    access: u32,
                    offset_high: u32,
                    offset_low: u32,
                    bytes: usize,
                ) -> *mut c_void;
                fn CloseHandle(handle: *mut c_void) -> i32;
            }
            let file = open_shared_read_delete(path);
            // SAFETY: `file` is a valid open handle; the returned mapping
            // handle is checked for null before use and closed on error or drop.
            let mapping = unsafe {
                CreateFileMappingW(
                    file.as_raw_handle(),
                    ptr::null(),
                    PAGE_READONLY | SEC_IMAGE_NO_EXECUTE,
                    0,
                    0,
                    ptr::null(),
                )
            };
            assert!(
                !mapping.is_null(),
                "CreateFileMappingW failed: {}",
                std::io::Error::last_os_error()
            );
            // SAFETY: `mapping` is a valid section handle; a null view closes
            // `mapping` before panicking, and a non-null view is unmapped on drop.
            let view = unsafe { MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0) };
            if view.is_null() {
                let err = std::io::Error::last_os_error();
                // SAFETY: `mapping` is valid and will not be used again.
                unsafe {
                    CloseHandle(mapping);
                }
                panic!("MapViewOfFile failed: {err}");
            }
            Self {
                _file: file,
                mapping,
                view,
            }
        }
    }

    #[cfg(windows)]
    impl Drop for MappedImage {
        fn drop(&mut self) {
            use std::ffi::c_void;
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn UnmapViewOfFile(base: *const c_void) -> i32;
                fn CloseHandle(handle: *mut c_void) -> i32;
            }
            // SAFETY: `view` and `mapping` were created in `MappedImage::open`
            // and are released once here before `_file` drops.
            unsafe {
                UnmapViewOfFile(self.view);
                CloseHandle(self.mapping);
            }
        }
    }

    /// DirectWrite and GDI hold file-backed fonts open with
    /// `FILE_SHARE_READ | FILE_SHARE_DELETE`: Windows refuses to rename any
    /// ancestor directory (`nsh`), but renames the font file itself.
    #[cfg(windows)]
    #[test]
    fn windows_install_descends_into_in_use_asset_directory() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let font = resources(&root).join("assets/font.ttf");
        fs::write(&font, b"font-v1").unwrap();

        let build = dir.path().join("build");
        let (new, _) = package(&build, name(), "com.example.app", "2.0.0");
        fs::write(resources(&new).join("assets/font.ttf"), b"font-v2").unwrap();
        fs::write(resources(&new).join("assets/added.txt"), b"added").unwrap();
        let archive = tar_gz(&build, &new, "new.tar.gz");

        let handle = open_shared_read_delete(&font);
        let nsh_dir = resources(&root);
        let probe = root.join(format!("{OLD}probe-nsh"));
        let err = fs::rename(&nsh_dir, &probe).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);

        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        installation.install(&archive).unwrap();

        assert_eq!(version(&root), "2.0.0");
        assert_eq!(fs::read(&font).unwrap(), b"font-v2");
        assert_eq!(
            fs::read(resources(&root).join("assets/added.txt")).unwrap(),
            b"added"
        );
        drop(handle);
        assert_eq!(old_entries_under(&root), Vec::<PathBuf>::new());
    }

    #[cfg(windows)]
    #[test]
    fn windows_install_evacuates_removed_in_use_subdirectory() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let removed_dir = resources(&root).join("assets/removed_dir");
        fs::create_dir_all(&removed_dir).unwrap();
        let font = removed_dir.join("font.ttf");
        fs::write(&font, b"font-v1").unwrap();

        let build = dir.path().join("build");
        let (new, _) = package(&build, name(), "com.example.app", "2.0.0");
        let archive = tar_gz(&build, &new, "new.tar.gz");

        let handle = open_shared_read_delete(&font);
        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        installation.install(&archive).unwrap();
        drop(handle);

        assert_eq!(version(&root), "2.0.0");
        assert!(!font.exists());
        assert!(!removed_dir.exists());
        assert_eq!(old_entries_under(&root), Vec::<PathBuf>::new());
    }

    #[cfg(windows)]
    #[test]
    fn windows_install_rolls_back_after_descending_into_in_use_directory() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let font = resources(&root).join("assets/font.ttf");
        fs::write(&font, b"font-v1").unwrap();
        let blocked_dir = resources(&root).join("assets/z_blocked");
        fs::create_dir_all(&blocked_dir).unwrap();
        let blocked_file = blocked_dir.join("held.ttf");
        fs::write(&blocked_file, b"held-v1").unwrap();

        let build = dir.path().join("build");
        let (new, _) = package(&build, name(), "com.example.app", "2.0.0");
        fs::write(resources(&new).join("assets/font.ttf"), b"font-v2").unwrap();
        // Replaces an in-use directory with a regular file so the swap fails.
        fs::write(resources(&new).join("assets/z_blocked"), b"file-now").unwrap();
        let archive = tar_gz(&build, &new, "new.tar.gz");

        let font_handle = open_shared_read_delete(&font);
        let blocked_handle = open_shared_read_delete(&blocked_file);
        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        assert!(installation.install(&archive).is_err());

        drop(blocked_handle);
        drop(font_handle);
        assert_eq!(fs::read_to_string(&exe).unwrap(), "1.0.0");
        assert_eq!(version(&root), "1.0.0");
        assert_eq!(fs::read(&font).unwrap(), b"font-v1");
        assert_eq!(fs::read(&blocked_file).unwrap(), b"held-v1");
        assert_eq!(old_entries_under(&root), Vec::<PathBuf>::new());
    }

    #[cfg(windows)]
    #[test]
    fn windows_install_descends_into_case_renamed_in_use_directory() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let fonts_v1 = resources(&root).join("assets/Fonts");
        fs::create_dir_all(&fonts_v1).unwrap();
        let font_v1 = fonts_v1.join("font.ttf");
        fs::write(&font_v1, b"font-v1").unwrap();

        let build = dir.path().join("build");
        let (new, _) = package(&build, name(), "com.example.app", "2.0.0");
        let fonts_v2 = resources(&new).join("assets/fonts");
        fs::create_dir_all(&fonts_v2).unwrap();
        fs::write(fonts_v2.join("font.ttf"), b"font-v2").unwrap();
        fs::write(fonts_v2.join("extra.txt"), b"extra").unwrap();
        let archive = tar_gz(&build, &new, "new.tar.gz");

        let handle = open_shared_read_delete(&font_v1);
        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        installation.install(&archive).unwrap();

        assert_eq!(version(&root), "2.0.0");
        assert_eq!(
            fs::read(resources(&root).join("assets/fonts/font.ttf")).unwrap(),
            b"font-v2"
        );
        assert_eq!(
            fs::read(resources(&root).join("assets/fonts/extra.txt")).unwrap(),
            b"extra"
        );
        drop(handle);
        assert_eq!(old_entries_under(&root), Vec::<PathBuf>::new());
    }

    #[test]
    fn remove_leftovers_cleans_nested_old_entries() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let assets = resources(&root).join("assets");
        let stale_file = assets.join(format!("{OLD}999-font.ttf"));
        let stale_dir = assets.join(format!("{OLD}999-subdir"));
        let keep_file = assets.join("keep.ttf");
        fs::write(&stale_file, b"old").unwrap();
        fs::create_dir_all(&stale_dir).unwrap();
        fs::write(stale_dir.join("nested.ttf"), b"old").unwrap();
        fs::write(&keep_file, b"keep").unwrap();
        record_leftover_dirs(
            &root,
            &BTreeSet::from([relative_subdir_key(&root, &assets).unwrap()]),
        );

        Installation::of(&exe, "com.example.app", CONFIG)
            .unwrap()
            .remove_leftovers();

        assert!(!stale_file.exists());
        assert!(!stale_dir.exists());
        assert_eq!(fs::read(&keep_file).unwrap(), b"keep");
        assert_eq!(old_entries_under(&root), Vec::<PathBuf>::new());
    }

    #[test]
    fn remove_leftovers_keeps_ordinary_files_containing_old_marker() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let assets = resources(&root).join("assets");
        let root_ordinary = root.join("logo.nsh-updater-old-preview.png");
        let root_notpid = root.join(format!("{OLD}notpid-file.ttf"));
        let root_backup = root.join(format!("{OLD}999-old.bin"));
        let nested_ordinary = assets.join("logo.nsh-updater-old-preview.png");
        let nested_notpid = assets.join(format!("{OLD}notpid-file.ttf"));
        let nested_backup = assets.join(format!("{OLD}999-font.ttf"));
        for file in [
            &root_ordinary,
            &root_notpid,
            &root_backup,
            &nested_ordinary,
            &nested_notpid,
            &nested_backup,
        ] {
            fs::write(file, b"data").unwrap();
        }
        record_leftover_dirs(
            &root,
            &BTreeSet::from([relative_subdir_key(&root, &assets).unwrap()]),
        );

        Installation::of(&exe, "com.example.app", CONFIG)
            .unwrap()
            .remove_leftovers();

        assert!(root_ordinary.exists());
        assert!(root_notpid.exists());
        assert!(!root_backup.exists());
        assert!(nested_ordinary.exists());
        assert!(nested_notpid.exists());
        assert!(!nested_backup.exists());
        assert_eq!(old_entries_under(&root), Vec::<PathBuf>::new());
    }

    #[test]
    fn remove_leftovers_prunes_marked_evacuated_directory_and_keeps_legitimate_empty_dir() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let assets = resources(&root).join("assets");
        let dropped = assets.join("dropped");
        let keep_empty = assets.join("keep_empty");
        fs::create_dir_all(&dropped).unwrap();
        fs::create_dir_all(&keep_empty).unwrap();
        fs::write(dropped.join(format!("{OLD}999-font.ttf")), b"old").unwrap();
        fs::write(dropped.join(format!("{EVACUATED}999")), b"").unwrap();
        record_leftover_dirs(
            &root,
            &BTreeSet::from([
                relative_subdir_key(&root, &dropped).unwrap(),
                relative_subdir_key(&root, &keep_empty).unwrap(),
            ]),
        );

        Installation::of(&exe, "com.example.app", CONFIG)
            .unwrap()
            .remove_leftovers();

        assert!(!dropped.exists());
        assert!(keep_empty.is_dir());
        assert_eq!(old_entries_under(&root), Vec::<PathBuf>::new());
    }

    #[test]
    fn remove_leftovers_only_visits_recorded_subdirectories() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let assets = resources(&root).join("assets");
        let recorded = assets.join("recorded");
        let unrecorded = assets.join("unrecorded");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&recorded).unwrap();
        fs::create_dir_all(&unrecorded).unwrap();
        fs::create_dir_all(&outside).unwrap();

        let recorded_backup = recorded.join(format!("{OLD}999-recorded.ttf"));
        let unrecorded_backup = unrecorded.join(format!("{OLD}999-untouched.ttf"));
        let outside_backup = outside.join(format!("{OLD}999-outside.ttf"));
        fs::write(&recorded_backup, b"old").unwrap();
        fs::write(&unrecorded_backup, b"old").unwrap();
        fs::write(&outside_backup, b"old").unwrap();

        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();

        // Without an index, nested subdirectories are not walked.
        installation.remove_leftovers();
        assert!(recorded_backup.exists());
        assert!(unrecorded_backup.exists());

        let mut base_without_index = Vec::new();
        let hash_without_index = crate::delta::base(&root, &mut base_without_index).unwrap();

        // With an index, only valid recorded directories under `root` are cleaned;
        // traversal entries and unrecorded directories are left untouched.
        let recorded_key = relative_subdir_key(&root, &recorded).unwrap();
        fs::write(
            root.join(LEFTOVERS),
            format!("../outside\n{recorded_key}\nmissing/dir\n"),
        )
        .unwrap();

        let mut base_with_index = Vec::new();
        let hash_with_index = crate::delta::base(&root, &mut base_with_index).unwrap();
        assert_eq!(hash_with_index, hash_without_index);
        assert_eq!(base_with_index, base_without_index);

        installation.remove_leftovers();

        assert!(!recorded_backup.exists());
        assert!(unrecorded_backup.exists());
        assert!(outside_backup.exists());
        assert!(!root.join(LEFTOVERS).exists());
    }

    #[test]
    fn remove_leftovers_prunes_nested_evacuated_dirs_and_keeps_repopulated_dir() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let assets = resources(&root).join("assets");
        let parent = assets.join("a");
        let child = parent.join("b");
        let repopulated = assets.join("repopulated");
        fs::create_dir_all(&child).unwrap();
        fs::create_dir_all(&repopulated).unwrap();

        fs::write(parent.join(format!("{EVACUATED}999")), b"").unwrap();
        fs::write(child.join(format!("{OLD}999-leaf.ttf")), b"old").unwrap();
        fs::write(child.join(format!("{EVACUATED}999")), b"").unwrap();

        let stale_marker = repopulated.join(format!("{EVACUATED}999"));
        let stale_backup = repopulated.join(format!("{OLD}999-old.ttf"));
        let fresh_file = repopulated.join("fresh.ttf");
        fs::write(&stale_marker, b"").unwrap();
        fs::write(&stale_backup, b"old").unwrap();
        fs::write(&fresh_file, b"fresh").unwrap();

        // Write parent before child to verify deepest-first ordering.
        let parent_key = relative_subdir_key(&root, &parent).unwrap();
        let child_key = relative_subdir_key(&root, &child).unwrap();
        let repopulated_key = relative_subdir_key(&root, &repopulated).unwrap();
        fs::write(
            root.join(LEFTOVERS),
            format!("{parent_key}\n{child_key}\n{repopulated_key}\n"),
        )
        .unwrap();

        Installation::of(&exe, "com.example.app", CONFIG)
            .unwrap()
            .remove_leftovers();

        assert!(!child.exists());
        assert!(!parent.exists());
        assert!(repopulated.is_dir());
        assert!(!stale_marker.exists());
        assert!(!stale_backup.exists());
        assert_eq!(fs::read(&fresh_file).unwrap(), b"fresh");
        assert_eq!(old_entries_under(&root), Vec::<PathBuf>::new());
    }

    #[test]
    fn swap_entries_preserves_existing_leftovers_index() {
        let dir = TempDir::new();
        let root = dir.path().join("root");
        let new = dir.path().join("new");
        fs::create_dir_all(root.join("nsh/assets")).unwrap();
        fs::create_dir_all(new.join("nsh/assets")).unwrap();
        fs::write(root.join("App.exe"), "old").unwrap();
        fs::write(new.join("App.exe"), "new").unwrap();
        fs::write(root.join(LEFTOVERS), "nsh/assets\n").unwrap();

        swap_entries(&root, &new, Path::new("App.exe")).unwrap();

        assert_eq!(fs::read_to_string(root.join("App.exe")).unwrap(), "new");
        assert_eq!(
            fs::read_to_string(root.join(LEFTOVERS)).unwrap(),
            "nsh/assets\n"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_install_records_and_cleans_mapped_nested_leftover() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let assets = resources(&root).join("assets");
        let mapped_file = assets.join("font.ttf");
        fs::copy(std::env::current_exe().unwrap(), &mapped_file).unwrap();

        let build = dir.path().join("build");
        let (new, _) = package(&build, name(), "com.example.app", "2.0.0");
        fs::write(resources(&new).join("assets/font.ttf"), b"font-v2").unwrap();
        let archive = tar_gz(&build, &new, "new.tar.gz");

        let mapped = MappedImage::open(&mapped_file);
        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        installation.install(&archive).unwrap();

        let old_backup = assets.join(format!("{OLD}{}-font.ttf", std::process::id()));
        assert_eq!(version(&root), "2.0.0");
        assert_eq!(fs::read(&mapped_file).unwrap(), b"font-v2");
        assert!(old_backup.exists());
        assert_eq!(
            fs::read_to_string(root.join(LEFTOVERS)).unwrap(),
            "nsh/assets\n"
        );

        let mut with_leftovers = Vec::new();
        let hash_with_leftovers = crate::delta::base(&root, &mut with_leftovers).unwrap();
        let mut clean = Vec::new();
        let hash_clean = crate::delta::base(&new, &mut clean).unwrap();
        assert_eq!(hash_with_leftovers, hash_clean);
        assert_eq!(with_leftovers, clean);

        // Still mapped: `remove_leftovers` must retain the recorded directory.
        installation.remove_leftovers();
        assert!(old_backup.exists());
        assert_eq!(
            fs::read_to_string(root.join(LEFTOVERS)).unwrap(),
            "nsh/assets\n"
        );

        // Once unmapped and closed, `remove_leftovers` removes the backup and index.
        drop(mapped);
        installation.remove_leftovers();
        assert!(!old_backup.exists());
        assert!(!root.join(LEFTOVERS).exists());
        assert_eq!(old_entries_under(&root), Vec::<PathBuf>::new());
    }

    #[cfg(windows)]
    fn open_shared_read_only(path: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_SHARE_READ: u32 = 1;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)
            .unwrap()
    }

    /// Files opened without `FILE_SHARE_DELETE` (for example Media Foundation
    /// playing a local video or audio asset, C `fopen`, or SQLite) refuse
    /// `fs::rename` with `ERROR_SHARING_VIOLATION` while open. When this
    /// process alone holds the lock, `Staged::finish` returns
    /// `io::ErrorKind::ResourceBusy`, names the locked file, rolls back
    /// cleanly, and keeps the staged update so it can finish once the handle
    /// closes.
    #[cfg(windows)]
    #[test]
    fn windows_finish_defers_file_opened_without_delete_sharing_and_names_path() {
        let dir = TempDir::new();
        let (root, exe) = package_of(dir.path(), "Pal", "Pal", "com.example.pal", "1.0.0");
        let video = resources(&root).join("assets").join("intro.mp4");
        fs::write(&video, b"video-v1").unwrap();

        let build = dir.path().join("build");
        let (new, _) = package_of(&build, "Endless", "Endless", "com.example.pal", "2.0.0");
        fs::write(
            resources(&new).join("assets").join("intro.mp4"),
            b"video-v2",
        )
        .unwrap();
        let archive = tar_gz(&build, &new, "new.tar.gz");

        let handle = open_shared_read_only(&video);
        let installation = Installation::of(&exe, "com.example.pal", CONFIG).unwrap();
        let staged = installation.stage(&archive).unwrap();

        let err = staged.finish().unwrap_err();
        assert!(
            matches!(&err, Error::Io(io_err) if io_err.kind() == std::io::ErrorKind::ResourceBusy),
            "expected ResourceBusy for self-held lock, got: {err:?}"
        );
        let message = err.to_string();
        assert!(
            message.contains(&video.display().to_string()),
            "expected locked path in error, got: {message}"
        );
        assert_eq!(version(&root), "1.0.0");
        assert_eq!(fs::read_to_string(&exe).unwrap(), "1.0.0");
        assert_eq!(fs::read(&video).unwrap(), b"video-v1");
        assert!(!root.join("Endless.exe").exists());
        assert_eq!(old_entries_under(&root), Vec::<PathBuf>::new());
        assert_eq!(left_beside(dir.path()).len(), 1);

        drop(handle);
        let installed = staged.finish().unwrap();
        assert_eq!(installed, root.join("Endless.exe"));
        assert_eq!(version(&root), "2.0.0");
        assert_eq!(fs::read(&video).unwrap(), b"video-v2");
        assert!(!exe.exists());
        assert_eq!(old_entries_under(&root), Vec::<PathBuf>::new());
        assert_eq!(left_beside(dir.path()), Vec::<String>::new());
    }

    #[cfg(windows)]
    #[test]
    fn windows_finish_defers_in_use_directory_replaced_by_file() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let blocked_dir = resources(&root).join("assets").join("z_blocked");
        fs::create_dir_all(&blocked_dir).unwrap();
        let blocked_file = blocked_dir.join("held.ttf");
        fs::write(&blocked_file, b"held-v1").unwrap();

        let build = dir.path().join("build");
        let (new, _) = package(&build, name(), "com.example.app", "2.0.0");
        fs::write(
            resources(&new).join("assets").join("z_blocked"),
            b"file-now",
        )
        .unwrap();
        let archive = tar_gz(&build, &new, "new.tar.gz");

        let handle = open_shared_read_delete(&blocked_file);
        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        let staged = installation.stage(&archive).unwrap();

        let err = staged.finish().unwrap_err();
        assert!(
            matches!(&err, Error::Io(io_err) if io_err.kind() == std::io::ErrorKind::ResourceBusy),
            "expected ResourceBusy for self-held directory lock, got: {err:?}"
        );
        let message = err.to_string();
        assert!(
            message.contains(&blocked_dir.display().to_string()),
            "expected directory path in error, got: {message}"
        );
        assert_eq!(version(&root), "1.0.0");
        assert_eq!(fs::read(&blocked_file).unwrap(), b"held-v1");
        assert_eq!(old_entries_under(&root), Vec::<PathBuf>::new());
        assert_eq!(left_beside(dir.path()).len(), 1);

        drop(handle);
        staged.finish().unwrap();
        assert_eq!(version(&root), "2.0.0");
        assert_eq!(
            fs::read(resources(&root).join("assets/z_blocked")).unwrap(),
            b"file-now"
        );
        assert_eq!(old_entries_under(&root), Vec::<PathBuf>::new());
        assert_eq!(left_beside(dir.path()), Vec::<String>::new());
    }

    #[cfg(windows)]
    struct ChildLockGuard(Option<std::process::Child>);

    #[cfg(windows)]
    impl Drop for ChildLockGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                drop(child.stdin.take());
                let _ = child.wait();
            }
        }
    }

    #[cfg(windows)]
    fn spawn_file_lock_holder(
        test_name: &str,
        env_key: &str,
        path: &Path,
    ) -> (u32, ChildLockGuard) {
        use std::{
            io::{BufRead as _, BufReader},
            process::Stdio,
        };
        let exe = std::env::current_exe().unwrap();
        let mut child = Command::new(exe)
            .args(["--exact", test_name, "--nocapture"])
            .env(env_key, path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let stdout = child.stdout.take().unwrap();
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).unwrap();
            assert!(n > 0, "lock-holder child exited before signaling LOCKED");
            if line.trim() == "LOCKED" {
                break;
            }
        }
        (pid, ChildLockGuard(Some(child)))
    }

    #[cfg(windows)]
    #[test]
    fn windows_finish_rejects_file_held_by_another_process_and_names_it() {
        use std::io::{Read as _, Write as _};
        const HOLD_ENV: &str = "NSH_TEST_UPDATER_HOLD_LOCK_PATH";
        if let Some(path) = std::env::var_os(HOLD_ENV) {
            let _file = open_shared_read_only(Path::new(&path));
            println!("LOCKED");
            std::io::stdout().flush().unwrap();
            let _ = std::io::stdin().read(&mut [0u8; 1]);
            return;
        }

        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let video = resources(&root).join("assets").join("intro.mp4");
        fs::write(&video, b"video-v1").unwrap();

        let build = dir.path().join("build");
        let (new, _) = package(&build, name(), "com.example.app", "2.0.0");
        fs::write(
            resources(&new).join("assets").join("intro.mp4"),
            b"video-v2",
        )
        .unwrap();
        let archive = tar_gz(&build, &new, "new.tar.gz");

        let (holder_pid, guard) = spawn_file_lock_holder(
            "install::tests::windows_finish_rejects_file_held_by_another_process_and_names_it",
            HOLD_ENV,
            &video,
        );
        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        let staged = installation.stage(&archive).unwrap();

        let err = staged.finish().unwrap_err();
        drop(guard);

        assert!(
            matches!(&err, Error::Io(io_err) if io_err.kind() != std::io::ErrorKind::ResourceBusy),
            "expected non-ResourceBusy error for external lock, got: {err:?}"
        );
        let message = err.to_string();
        assert!(
            message.contains(&video.display().to_string())
                && message.contains("in use by")
                && message.contains(&holder_pid.to_string()),
            "expected path and holder pid {holder_pid} in error, got: {message}"
        );
        assert_eq!(version(&root), "1.0.0");
        assert_eq!(fs::read(&video).unwrap(), b"video-v1");
        assert_eq!(old_entries_under(&root), Vec::<PathBuf>::new());
        assert_eq!(left_beside(dir.path()), Vec::<String>::new());
    }

    #[cfg(windows)]
    #[test]
    fn windows_lock_owner_fails_closed_for_unlocked_directories() {
        let dir = TempDir::new();
        let empty = dir.path().join("empty");
        let unlocked = dir.path().join("unlocked");
        fs::create_dir_all(&empty).unwrap();
        fs::create_dir_all(&unlocked).unwrap();
        fs::write(unlocked.join("file.txt"), b"data").unwrap();

        assert!(matches!(
            lock_owner::query(&empty, true),
            lock_owner::LockHolders::Unknown
        ));
        assert!(matches!(
            lock_owner::query(&unlocked, true),
            lock_owner::LockHolders::Unknown
        ));
    }

    #[test]
    fn finish_drops_stage_on_non_recoverable_error() {
        let dir = TempDir::new();
        let (root, exe) = package(dir.path(), name(), "com.example.app", "1.0.0");
        let build = dir.path().join("build");
        let (new, _) = package(&build, name(), "com.example.app", "2.0.0");
        sign(&new);
        let archive = tar_gz(&build, &new, "new.tar.gz");
        let installation = Installation::of(&exe, "com.example.app", CONFIG).unwrap();
        let staged = installation.stage(&archive).unwrap();
        let moved = dir.path().join("moved");
        fs::rename(&root, &moved).unwrap();

        let err = staged.finish().unwrap_err();
        assert!(
            matches!(&err, Error::Io(io_err) if io_err.kind() != std::io::ErrorKind::ResourceBusy),
            "expected non-ResourceBusy error, got: {err:?}"
        );
        assert_eq!(version(&moved), "1.0.0");
        assert_eq!(left_beside(dir.path()), Vec::<String>::new());
    }
}
