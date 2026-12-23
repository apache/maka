//! `fs/promises`: capability-checked files. A call checks its path against
//! `capabilities.fs` (an `ERR_ACCESS_DENIED` rejection there) and its limits
//! (a `RangeError`, or `ERR_NSH_QUOTA_EXCEEDED` for the runtime's quotas)
//! by the path's text and the VM's resolved roots, without disk work; the
//! work then runs off the engine thread, confined to the granted root by a
//! cap-std `Dir`, so a symlink inside a root cannot lead a later operation
//! outside it. Browser hosts provide app-private virtual files through
//! `FileSystem`; the same Rust grant checks confine those requests to the
//! app’s data directory and intersect the manifest and host roots. Results
//! settle as core tasks.

use std::path::{Path, PathBuf};

#[cfg(not(target_arch = "wasm32"))]
use crate::access::{fs_roots, in_root, resolved};
use crate::{
    access::{inside, lexical},
    element::{
        ClassDef, Held, Instance, JsError, JsHost, JsIn, JsKind, JsObject, JsOwned, JsValue, Later,
        PropError, Quotas, Ret, System, TsTypes, class, codes, module,
    },
};

/// The largest file `readFile` returns.
const MAX_READ: usize = 64 * 1024 * 1024;
/// The most data one `writeFile` writes.
const MAX_WRITE: usize = 8 * 1024 * 1024;
/// Operations one VM may have outstanding.
const MAX_PENDING: usize = 1024;
/// File data one VM may hold in flight: data handed to `writeFile` until it
/// is written, and data read (contents and directory names) until JS takes
/// it.
const MAX_IN_FLIGHT: usize = 64 * 1024 * 1024;
/// The [`Quotas`] kind of outstanding operations.
const PENDING: &str = "fs.pending";
/// The [`Quotas`] kind of bytes in flight.
const IN_FLIGHT: &str = "fs.bytes";
/// What a read holds of the budget at a time past the size the file had
/// when it was opened.
#[cfg(not(target_arch = "wasm32"))]
const GROWTH: usize = 1024 * 1024;
/// The most entries and name bytes one `readdir` lists.
const MAX_ENTRIES: usize = 10_000;
const MAX_NAME_BYTES: usize = 1024 * 1024;
/// The name bytes a `readdir` holds of the budget ahead of listing them.
#[cfg(not(target_arch = "wasm32"))]
const NAME_BATCH: usize = 64 * 1024;

/// Promise-based files under the roots `capabilities.fs` grants. Every
/// failure rejects. I/O failures carry Node's `code` (`ENOENT`, `EEXIST`,
/// ...), `syscall` and `path`; a path no grant covers rejects with `code`
/// `ERR_ACCESS_DENIED` (`permission` `"fs"`, `resource` the path), a
/// platform without files with `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`, a
/// used-up quota with `ERR_NSH_QUOTA_EXCEEDED`.
#[module]
pub(crate) struct Fs;

#[module(flat, default)]
impl Fs {
    /// Reads at most 64 MiB. Omitted encoding returns Uint8Array. A runtime
    /// holds at most 64 MiB of file data in flight. Like every function
    /// here, it fails with an `Error & { code?: string; syscall?: string;
    /// path?: string }` (`error.code === "ENOENT"`).
    #[overload(fn(path: String) -> Vec<u8>)]
    #[overload(fn(path: String, encoding: Encoding) -> String)]
    pub(crate) fn read_file(
        path: String,
        encoding: Option<Encoding>,
        sys: System,
    ) -> Result<Later<Holding<FileData>>, JsError> {
        let grant = grant(&sys, &path, false)?;
        let pending = pending(&sys)?;
        let text = encoding.is_some();
        Ok(Later::new(async move {
            let _pending = pending;
            grant.read(&sys.quotas, text).await
        }))
    }

    /// Writes UTF-8 or Uint8Array bytes, replacing an existing regular
    /// file; at most 8 MiB.
    pub(crate) fn write_file(
        path: String,
        data: FileData,
        sys: System,
    ) -> Result<Later<()>, JsError> {
        let grant = grant(&sys, &path, true)?;
        let too_long = |len: usize| {
            JsError::Range(format!(
                "`{}` write is {len} bytes, over the {MAX_WRITE}-byte fs.writeFile limit",
                grant.name()
            ))
            .with_code("ERR_OUT_OF_RANGE")
        };
        let bytes = match data {
            FileData::Text(text) => text.into_bytes(),
            FileData::Bytes(bytes) => bytes,
            FileData::TooLong(len) => return Err(too_long(len)),
        };
        if bytes.len() > MAX_WRITE {
            return Err(too_long(bytes.len()));
        }
        let pending = pending(&sys)?;
        let held = sys
            .quotas
            .reserve(IN_FLIGHT, bytes.len(), MAX_IN_FLIGHT)
            .ok_or_else(|| {
                JsError::Error(format!(
                    "fs exceeded the per-runtime limit of {MAX_IN_FLIGHT} bytes of file data in flight"
                ))
                .with_code(codes::QUOTA_EXCEEDED)
            })?;
        Ok(Later::new(async move {
            let _held = (pending, held);
            grant.write(bytes).await
        }))
    }

    /// Lists a directory's names, sorted, or its entries with
    /// `{ withFileTypes: true }`; at most 10 000 entries.
    #[overload(fn(path: String, options: WithFileTypes) -> Vec<Instance<Dirent>>)]
    #[overload(fn(path: String, options: Option<ReaddirOptions>) -> Vec<String>)]
    pub(crate) fn readdir(
        path: String,
        options: Option<ReaddirOptions>,
        sys: System,
    ) -> Result<Later<Holding<Entries>>, JsError> {
        let types = options.and_then(|o| o.with_file_types).unwrap_or(false);
        let grant = grant(&sys, &path, false)?;
        let pending = pending(&sys)?;
        Ok(Later::new(async move {
            let _pending = pending;
            grant.entries(&sys.quotas, types).await
        }))
    }

    /// Whether the entry exists; a symlink exists even when its target is
    /// missing.
    pub(crate) fn exists(path: String, sys: System) -> Result<Later<bool>, JsError> {
        let grant = grant(&sys, &path, false)?;
        start(&sys, grant.exists())
    }

    /// Removes a file or a symlink itself, never its target.
    pub(crate) fn unlink(path: String, sys: System) -> Result<Later<()>, JsError> {
        let grant = grant(&sys, &path, true)?;
        start(&sys, grant.unlink())
    }

    /// Removes one empty directory.
    pub(crate) fn rmdir(path: String, sys: System) -> Result<Later<()>, JsError> {
        let grant = grant(&sys, &path, true)?;
        start(&sys, grant.rmdir())
    }

    /// Creates a directory (and its missing parents with
    /// `{ recursive: true }`).
    pub(crate) fn mkdir(
        path: String,
        options: Option<MakeDirectoryOptions>,
        sys: System,
    ) -> Result<Later<()>, JsError> {
        let recursive = options.as_ref().and_then(|o| o.recursive).unwrap_or(false);
        let mode = options.and_then(|o| o.mode);
        let grant = grant(&sys, &path, true)?;
        start(&sys, grant.mkdir(recursive, mode))
    }

    /// The entry's metadata, following a symlink.
    pub(crate) fn stat(path: String, sys: System) -> Result<Later<Stats>, JsError> {
        let grant = grant(&sys, &path, false)?;
        start(&sys, grant.stat(false))
    }

    /// The entry's metadata; a symlink's own.
    pub(crate) fn lstat(path: String, sys: System) -> Result<Later<Stats>, JsError> {
        let grant = grant(&sys, &path, false)?;
        start(&sys, grant.stat(true))
    }

    /// Moves an entry (a symlink itself, not its target).
    pub(crate) fn rename(from: String, to: String, sys: System) -> Result<Later<()>, JsError> {
        let source = grant(&sys, &from, true)?;
        let target = grant(&sys, &to, true)?;
        start(&sys, source.rename(target))
    }

    /// A symlink's target, as it is written.
    pub(crate) fn readlink(path: String, sys: System) -> Result<Later<String>, JsError> {
        let grant = grant(&sys, &path, false)?;
        start(&sys, grant.readlink())
    }
}

/// One outstanding operation of the VM's at most [`MAX_PENDING`].
fn pending(sys: &System) -> Result<Held, JsError> {
    sys.quotas.take(PENDING, MAX_PENDING).ok_or_else(|| {
        JsError::Error(format!(
            "fs exceeded the per-runtime outstanding host task limit of {MAX_PENDING}"
        ))
        .with_code(codes::QUOTA_EXCEEDED)
    })
}

/// `work` as an outstanding operation.
fn start<T: Ret + 'static>(
    sys: &System,
    work: impl Future<Output = Result<T, JsError>> + 'static,
) -> Result<Later<T>, JsError> {
    let pending = pending(sys)?;
    Ok(Later::new(async move {
        let _pending = pending;
        work.await
    }))
}

/// `readFile`'s encoding: UTF-8 text, as `"utf8"` or `{ encoding: "utf8" }`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Encoding;

impl JsValue for Encoding {
    fn ts_type(_types: &mut TsTypes) -> String {
        r#""utf8" | { encoding: "utf8" }"#.into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        let name = match value.kind() {
            JsKind::String => value.as_string(),
            JsKind::Object => {
                if let Some(key) = value.keys()?.into_iter().find(|k| k != "encoding") {
                    return Err(PropError(format!("unknown field `{key}`")));
                }
                value.field("encoding")?.get().as_string()
            }
            _ => None,
        };
        match name {
            Some(name) if matches!(name.to_ascii_lowercase().as_str(), "utf8" | "utf-8") => {
                Ok(Encoding)
            }
            _ => Err(value.expected(r#""utf8" (only UTF-8 text decoding is supported)"#)),
        }
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        Ok(JsOwned::new(host, host.new_string("utf8")?))
    }
}

/// A file's contents: UTF-8 text or bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FileData {
    Text(String),
    Bytes(Vec<u8>),
    /// Bytes past what one `writeFile` writes, left uncopied: their length.
    TooLong(usize),
}

impl JsValue for FileData {
    fn ts_type(_types: &mut TsTypes) -> String {
        "string | Uint8Array".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if let Some(text) = value.as_string() {
            return Ok(FileData::Text(text));
        }
        // Measured before the copy: a buffer far past the limit is refused
        // without one.
        if value.kind() == JsKind::Object
            && let Some(len) = value.field("byteLength")?.get().as_number()
            && len > MAX_WRITE as f64
        {
            return Ok(FileData::TooLong(len as usize));
        }
        value
            .as_bytes()
            .map(FileData::Bytes)
            .ok_or_else(|| value.expected("a string or Uint8Array"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        match self {
            FileData::Text(text) => text.to_js(host),
            FileData::Bytes(bytes) => bytes.to_js(host),
            FileData::TooLong(_) => Err(PropError("file data past the write limit".into())),
        }
    }
}

/// `mkdir`'s options.
#[derive(Debug, Clone, JsObject)]
#[prop(exact)]
pub(crate) struct MakeDirectoryOptions {
    /// Creates the missing parents too.
    recursive: Option<bool>,
    /// Permission bits for the new directories (e.g. `0o700`), before the
    /// process umask, as in Node. Unix only; ignored on Windows and the Web.
    mode: Option<u32>,
}

/// `readdir`'s options.
#[derive(Debug, Clone, JsObject)]
#[prop(exact)]
pub(crate) struct ReaddirOptions {
    /// Lists `Dirent`s instead of names.
    with_file_types: Option<bool>,
}

/// `readdir`'s options asking for `Dirent`s: the type of an overload.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WithFileTypes;

impl JsValue for WithFileTypes {
    fn ts_type(_types: &mut TsTypes) -> String {
        "{ withFileTypes: true }".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        match ReaddirOptions::from_js(value)?.with_file_types {
            Some(true) => Ok(WithFileTypes),
            _ => Err(value.expected("{ withFileTypes: true }")),
        }
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        ReaddirOptions {
            with_file_types: Some(true),
        }
        .to_js(host)
    }
}

/// A result holding part of the VM's in-flight budget until JS takes it.
pub(crate) struct Holding<T> {
    value: T,
    _held: Vec<Held>,
}

impl<T: Ret> Ret for Holding<T> {
    fn ts_type(types: &mut TsTypes) -> String {
        T::ts_type(types)
    }

    fn into_js<'a>(self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        // The budget is held until the value is JS's.
        let Holding { value, _held } = self;
        value.into_js(host)
    }

    fn classes(out: &mut Vec<&'static ClassDef>) {
        T::classes(out);
    }
}

/// What `readdir` lists.
pub(crate) enum Entries {
    Names(Vec<String>),
    Typed(Vec<Instance<Dirent>>),
}

impl Ret for Entries {
    fn ts_type(types: &mut TsTypes) -> String {
        format!(
            "{} | {}",
            <Vec<String> as Ret>::ts_type(types),
            <Vec<Instance<Dirent>> as Ret>::ts_type(types)
        )
    }

    fn into_js<'a>(self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        match self {
            Entries::Names(names) => names.into_js(host),
            Entries::Typed(entries) => entries.into_js(host),
        }
    }

    fn classes(out: &mut Vec<&'static ClassDef>) {
        <Vec<Instance<Dirent>> as Ret>::classes(out);
    }
}

/// An entry of a directory `readdir` lists with `{ withFileTypes: true }`.
#[class(interface)]
pub(crate) struct Dirent {
    name: String,
    directory: bool,
}

#[class]
impl Dirent {
    /// The entry's name.
    #[getter]
    pub(crate) fn name(&self) -> String {
        self.name.clone()
    }

    /// Whether it is a directory.
    pub(crate) fn is_directory(&self) -> bool {
        self.directory
    }
}

/// What `stat` and `lstat` tell of an entry.
#[class(interface)]
#[derive(Debug, Clone)]
pub(crate) struct Stats {
    size: f64,
    mode: u32,
    mtime_ms: f64,
    atime_ms: f64,
    birthtime_ms: f64,
    file: bool,
    directory: bool,
    symlink: bool,
}

/// Milliseconds since the Unix epoch (negative before it) as a time.
fn time(millis: f64) -> std::time::SystemTime {
    let since = std::time::Duration::from_secs_f64(millis.abs() / 1000.0);
    if millis < 0.0 {
        std::time::UNIX_EPOCH - since
    } else {
        std::time::UNIX_EPOCH + since
    }
}

#[class]
impl Stats {
    /// Its size in bytes.
    #[getter]
    pub(crate) fn size(&self) -> f64 {
        self.size
    }

    /// Its type and permission bits.
    #[getter]
    pub(crate) fn mode(&self) -> u32 {
        self.mode
    }

    /// When it was last modified, in milliseconds since the Unix epoch.
    #[getter]
    pub(crate) fn mtime_ms(&self) -> f64 {
        self.mtime_ms
    }

    /// When it was last accessed, in milliseconds since the Unix epoch.
    #[getter]
    pub(crate) fn atime_ms(&self) -> f64 {
        self.atime_ms
    }

    /// When it was created, in milliseconds since the Unix epoch.
    #[getter]
    pub(crate) fn birthtime_ms(&self) -> f64 {
        self.birthtime_ms
    }

    /// When it was last modified.
    #[getter]
    pub(crate) fn mtime(&self) -> std::time::SystemTime {
        time(self.mtime_ms)
    }

    /// When it was last accessed.
    #[getter]
    pub(crate) fn atime(&self) -> std::time::SystemTime {
        time(self.atime_ms)
    }

    /// When it was created.
    #[getter]
    pub(crate) fn birthtime(&self) -> std::time::SystemTime {
        time(self.birthtime_ms)
    }

    /// Whether it is a regular file.
    pub(crate) fn is_file(&self) -> bool {
        self.file
    }

    /// Whether it is a directory.
    pub(crate) fn is_directory(&self) -> bool {
        self.directory
    }

    /// Whether it is a symlink (only `lstat` tells).
    pub(crate) fn is_symbolic_link(&self) -> bool {
        self.symlink
    }
}

/// A checked path: the granted roots it is in (canonical, in the order
/// of the grants) and the path within each. The work opens the first that
/// exists, off the engine thread.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Grant {
    within: Vec<(PathBuf, PathBuf)>,
    /// A write creates its root when it does not exist yet.
    write: bool,
    /// Its root is opened to look names up in, never to list: the folder
    /// of a file the user pasted or dropped, which the platform may keep
    /// from the app (on macOS, a screenshot's floating thumbnail is written
    /// to a folder no app may list, and the drag grants the file alone).
    search: bool,
    name: String,
    /// The path as the call gave it (an error's `path`).
    path: String,
}

/// One VM's granted roots, resolved: the canonical form of each root path
/// (the anchors and the manifest's root expanded), made the first time a
/// call names it. A root's place does not move while the VM runs; what is
/// in it is never cached.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct Roots(std::cell::RefCell<rustc_hash::FxHashMap<PathBuf, Option<PathBuf>>>);

#[cfg(not(target_arch = "wasm32"))]
impl crate::element::Local for Roots {}

#[cfg(not(target_arch = "wasm32"))]
impl Roots {
    /// Root `raw` of the manifest or the host grant: its expanded form and
    /// its canonical one (`None`: it names no root).
    fn get(&self, sys: &System, raw: &str) -> Option<(PathBuf, PathBuf)> {
        let data = sys.data_dir.clone().unwrap_or_default();
        let expanded = sys.paths.resolve_root(raw, &data).ok()?;
        let expanded = lexical(&expanded);
        let canonical = self
            .0
            .borrow_mut()
            .entry(expanded.clone())
            .or_insert_with(|| resolved(&expanded).ok())
            .clone()?;
        Some((expanded, canonical))
    }
}

/// The local files the user handed the app in its run: pasted into an
/// input or dropped on a view whose handler got them (`onPaste`'s and
/// `onFileDrop`'s `uris`). Each is readable at its exact path, as the user
/// chose it, whatever `capabilities.fs.read` declares: the path as the
/// event named it and its resolved form, and what that names (a file's
/// contents, a folder's own listing), never what is beside or below it.
/// Never written; forgotten when the VM goes.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct UserFiles(std::cell::RefCell<Vec<(PathBuf, PathBuf)>>);

#[cfg(not(target_arch = "wasm32"))]
impl crate::element::Local for UserFiles {}

/// The most files [`UserFiles`] keeps: the oldest go first.
#[cfg(not(target_arch = "wasm32"))]
const MAX_USER_FILES: usize = 4096;

/// Lets the app read the local files `uris` name (`file:` URLs) at their
/// exact paths for the rest of the VM's run: the user pasted or dropped
/// them, as a file chosen in a picker. `nsh-js` calls it as it hands a
/// paste or a drop to the app's handler, never for a drag that only
/// entered. Other URLs, and files that do not exist, are skipped.
#[doc(hidden)]
pub fn grant_user_files(locals: &crate::element::Locals, uris: &[String]) {
    #[cfg(target_arch = "wasm32")]
    let _ = (locals, uris);
    #[cfg(not(target_arch = "wasm32"))]
    {
        if uris.is_empty() {
            return;
        }
        let files = locals.get::<UserFiles>();
        let mut files = files.0.borrow_mut();
        for uri in uris {
            let Some(path) = crate::access::file_url_path(uri) else {
                continue;
            };
            let path = lexical(&path);
            let Ok(real) = crate::access::canonicalize(&path) else {
                continue;
            };
            if real.parent().is_none() || real.file_name().is_none() {
                continue;
            }
            files.retain(|(given, _)| *given != path);
            files.push((path, real));
        }
        let over = files.len().saturating_sub(MAX_USER_FILES);
        files.drain(..over);
    }
}

/// The local folders the user picked with `FileDialog.openFolder` or
/// `FileDialog.openFolders`: each is readable with everything below it for
/// the rest of the VM's run, whatever `capabilities.fs.read` declares, as a
/// folder the user opens in a sandboxed app is (macOS's security-scoped
/// folders). The folder as picked and its resolved form. Never written;
/// forgotten when the VM goes.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct UserFolders(std::cell::RefCell<Vec<(PathBuf, PathBuf)>>);

#[cfg(not(target_arch = "wasm32"))]
impl crate::element::Local for UserFolders {}

/// The local file paths the user chose in `FileDialog.saveFile`: each is
/// writable and readable at its exact path for the rest of the VM's run,
/// whatever `capabilities.fs.write` or `capabilities.fs.read` declares, as
/// a destination chosen in a sandboxed save panel (`NSSavePanel`). The path
/// as chosen and its parent-resolved form (the file itself may not exist
/// yet). Sibling entries stay out of reach; forgotten when the VM goes.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct UserSaveFiles(std::cell::RefCell<Vec<(PathBuf, PathBuf)>>);

#[cfg(not(target_arch = "wasm32"))]
impl crate::element::Local for UserSaveFiles {}

/// Lets the app read what the user picked in the open dialog
/// (`FileDialog.openFile`, `openFiles`, `openFolder`, `openFolders`) for
/// the rest of the VM's run: files at their exact paths, as a pasted or
/// dropped file; a folder with everything below it. Paths that do not exist
/// are skipped.
pub(crate) fn grant_picked_paths(locals: &crate::element::Locals, paths: &[PathBuf]) {
    #[cfg(target_arch = "wasm32")]
    let _ = (locals, paths);
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut files = Vec::new();
        let folders = locals.get::<UserFolders>();
        let mut folders = folders.0.borrow_mut();
        for path in paths {
            let given = lexical(path);
            let Ok(real) = crate::access::canonicalize(&given) else {
                continue;
            };
            if real.is_dir() {
                if real.parent().is_none() {
                    // A whole volume is no folder the user means to hand over.
                    continue;
                }
                folders.retain(|(g, _)| *g != given);
                folders.push((given, real));
            } else {
                files.push(crate::platform::clipboard::file_url(
                    &given.display().to_string(),
                ));
            }
        }
        let over = folders.len().saturating_sub(MAX_USER_FILES);
        folders.drain(..over);
        drop(folders);
        grant_user_files(locals, &files);
    }
}

/// Lets the app write and read the exact file path the user chose in
/// `FileDialog.saveFile` for the rest of the VM's run. The file itself does
/// not need to exist yet; its parent directory must exist so symlinked
/// ancestors are resolved once.
pub(crate) fn grant_save_path(locals: &crate::element::Locals, path: &Path) {
    #[cfg(target_arch = "wasm32")]
    let _ = (locals, path);
    #[cfg(not(target_arch = "wasm32"))]
    {
        if !path.is_absolute() {
            return;
        }
        let given = lexical(path);
        let (Some(parent), Some(name)) = (given.parent(), given.file_name()) else {
            return;
        };
        let Ok(real_parent) = crate::access::canonicalize(parent) else {
            return;
        };
        if !real_parent.is_dir() {
            return;
        }
        let real = real_parent.join(name);
        let files = locals.get::<UserSaveFiles>();
        let mut files = files.0.borrow_mut();
        files.retain(|(g, _)| *g != given);
        files.push((given, real));
        let over = files.len().saturating_sub(MAX_USER_FILES);
        files.drain(..over);
    }
}

/// The save destination `requested` names, by its path as chosen or its
/// parent-resolved one: its parent folder (resolved) and its file name.
#[cfg(not(target_arch = "wasm32"))]
fn user_save_file(sys: &System, requested: &Path) -> Option<(PathBuf, PathBuf)> {
    if !requested.is_absolute() {
        return None;
    }
    let requested = lexical(requested);
    let files = sys.locals.get::<UserSaveFiles>();
    let files = files.0.borrow();
    let (_, real) = files
        .iter()
        .rev()
        .find(|(given, real)| *given == requested || *real == requested)?;
    Some((
        real.parent()?.to_path_buf(),
        PathBuf::from(real.file_name()?),
    ))
}

/// The folder the user picked that holds `requested` (by the path as
/// picked or its resolved one): the folder, resolved, and the path in it.
#[cfg(not(target_arch = "wasm32"))]
fn user_folder(sys: &System, requested: &Path) -> Option<(PathBuf, PathBuf)> {
    if !requested.is_absolute() {
        return None;
    }
    let requested = lexical(requested);
    let folders = sys.locals.get::<UserFolders>();
    let folders = folders.0.borrow();
    folders.iter().rev().find_map(|(given, real)| {
        let rest = requested
            .strip_prefix(given)
            .or_else(|_| requested.strip_prefix(real))
            .ok()?;
        Some((real.clone(), rest.to_path_buf()))
    })
}

/// The user's file `requested` names, by its path as it was granted or its
/// resolved one: its folder (resolved) and its name in it.
#[cfg(not(target_arch = "wasm32"))]
fn user_file(sys: &System, requested: &Path) -> Option<(PathBuf, PathBuf)> {
    if !requested.is_absolute() {
        return None;
    }
    let requested = lexical(requested);
    let files = sys.locals.get::<UserFiles>();
    let files = files.0.borrow();
    let (_, real) = files
        .iter()
        .rev()
        .find(|(given, real)| *given == requested || *real == requested)?;
    Some((
        real.parent()?.to_path_buf(),
        PathBuf::from(real.file_name()?),
    ))
}

/// A capability-checked path in the host's private virtual filesystem.
#[cfg(any(target_arch = "wasm32", test))]
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) struct VirtualGrant {
    filesystem: std::sync::Arc<dyn crate::filesystem::FileSystem>,
    relative: String,
    path: String,
}

#[cfg(target_arch = "wasm32")]
type Grant = VirtualGrant;

/// Checks `path` against the `capabilities.fs` roots of a read or a write,
/// by its text (`.` and `..` resolved as written) and the roots' resolved
/// forms. Operations on links (`lstat`, `readlink`, `exists`, `unlink`,
/// `rename`, `rmdir`) then act on the last component itself.
pub(crate) fn grant(sys: &System, path: &str, write: bool) -> Result<Grant, JsError> {
    let access = &sys.access;
    let roots = if write {
        &access.declared.fs.write
    } else {
        &access.declared.fs.read
    };
    let available = crate::access::native_files(sys.os);
    let available = available || (cfg!(target_arch = "wasm32") && sys.filesystem.is_some());
    if !roots.is_empty() && !available {
        return Err(
            JsError::Error("native filesystem unavailable on this platform".into())
                .with_code(codes::UNAVAILABLE),
        );
    }
    // A destination the user chose in `FileDialog.saveFile`: writable and
    // readable at its exact path, still bounded by the host's grant when
    // the host narrows the app's.
    #[cfg(not(target_arch = "wasm32"))]
    if available {
        let data = sys.data_dir.clone().unwrap_or_default();
        if let Ok(requested) = requested_path(sys, path, &data)
            && let Some((folder, name)) = user_save_file(sys, &requested)
        {
            let real = folder.join(&name);
            let hosted = access.granted.as_ref().is_none_or(|host| {
                let roots_of = sys.locals.get::<Roots>();
                let grants = if write { &host.fs.write } else { &host.fs.read };
                fs_roots(grants).any(|r| {
                    roots_of
                        .get(sys, &r)
                        .is_some_and(|root| in_root(&real, &root).is_some())
                })
            });
            if hosted {
                return Ok(Grant {
                    within: vec![(folder, name.clone())],
                    write,
                    search: true,
                    name: name.display().to_string(),
                    path: path.to_owned(),
                });
            }
        }
    }
    // A file the user pasted or dropped: read at its exact path, still
    // within the host's grant when the host narrows the app's. Before the
    // declared roots: a root that holds it would open every folder on the
    // way for reading, and the user granted the file, not its folders.
    #[cfg(not(target_arch = "wasm32"))]
    if !write && available {
        let data = sys.data_dir.clone().unwrap_or_default();
        if let Ok(requested) = requested_path(sys, path, &data)
            && let Some((folder, name)) = user_file(sys, &requested)
        {
            let real = folder.join(&name);
            let hosted = access.granted.as_ref().is_none_or(|host| {
                let roots_of = sys.locals.get::<Roots>();
                fs_roots(&host.fs.read).any(|r| {
                    roots_of
                        .get(sys, &r)
                        .is_some_and(|root| in_root(&real, &root).is_some())
                })
            });
            if hosted {
                return Ok(Grant {
                    within: vec![(folder, name.clone())],
                    write,
                    search: true,
                    name: name.display().to_string(),
                    path: path.to_owned(),
                });
            }
        }
        // Below a folder the user picked: read from it as from a root.
        if let Ok(requested) = requested_path(sys, path, &data)
            && let Some((folder, relative)) = user_folder(sys, &requested)
        {
            let real = folder.join(&relative);
            // The host's grant narrows the folder: the path must be in one
            // of its roots too, and is read from the narrower of the two,
            // so a link below cannot lead out of the host's grant.
            let hosted = match access.granted.as_ref() {
                None => Some((folder, relative)),
                Some(host) => {
                    let roots_of = sys.locals.get::<Roots>();
                    fs_roots(&host.fs.read).find_map(|r| {
                        let root = roots_of.get(sys, &r)?;
                        let rest = in_root(&real, &root)?;
                        Some(if inside(&root.1, &folder).is_some() {
                            (root.1.clone(), rest)
                        } else {
                            (folder.clone(), relative.clone())
                        })
                    })
                }
            };
            if let Some((folder, relative)) = hosted {
                let (name, relative) = if relative.as_os_str().is_empty() {
                    (".".to_owned(), PathBuf::from("."))
                } else {
                    (relative.display().to_string(), relative)
                };
                return Ok(Grant {
                    within: vec![(folder, relative)],
                    write,
                    search: false,
                    name,
                    path: path.to_owned(),
                });
            }
        }
    }
    // By the path's text and the VM's resolved roots: no disk work on the
    // engine thread. A symlink inside a root cannot lead outside it: the
    // work runs in the opened root (cap-std).
    #[cfg(not(target_arch = "wasm32"))]
    {
        let roots_of = sys.locals.get::<Roots>();
        let data = sys.data_dir.clone().unwrap_or_default();
        let requested = requested_path(sys, path, &data)?;
        let host: Option<Vec<(PathBuf, PathBuf)>> = access.granted.as_ref().map(|host| {
            let grants = if write { &host.fs.write } else { &host.fs.read };
            fs_roots(grants)
                .filter_map(|r| roots_of.get(sys, &r))
                .collect()
        });
        let mut within = Vec::new();
        for raw in fs_roots(roots) {
            let Some(root) = roots_of.get(sys, &raw) else {
                continue;
            };
            let candidate = if requested.is_absolute() {
                lexical(&requested)
            } else {
                lexical(&root.1.join(&requested))
            };
            let Some(mut relative) = in_root(&candidate, &root) else {
                continue;
            };
            let mut base = root.1.clone();
            if let Some(host) = &host {
                // The host's grant narrows the root: the path must be in
                // one of its roots too; work from the narrower.
                let Some(granted) = host.iter().find_map(|h| {
                    let rest = in_root(&candidate, h)?;
                    Some((h, rest))
                }) else {
                    continue;
                };
                if inside(&granted.0.1, &root.1).is_some() {
                    base = granted.0.1.clone();
                    relative = granted.1;
                }
            }
            within.push((base, relative));
        }
        if let Some((_, first)) = within.first() {
            let name = if first.as_os_str().is_empty() {
                ".".to_owned()
            } else {
                first.display().to_string()
            };
            let within = within
                .into_iter()
                .map(|(root, rest)| {
                    let rest = if rest.as_os_str().is_empty() {
                        PathBuf::from(".")
                    } else {
                        rest
                    };
                    (root, rest)
                })
                .collect();
            return Ok(Grant {
                within,
                write,
                search: false,
                name,
                path: path.to_owned(),
            });
        }
    }
    #[cfg(target_arch = "wasm32")]
    if let Some(filesystem) = &sys.filesystem
        && let Some(relative) = virtual_relative(sys, path, write)?
    {
        return Ok(Grant {
            filesystem: filesystem.clone(),
            relative,
            path: path.into(),
        });
    }
    let what = if write { "write" } else { "read" };
    Err(JsError::access_denied(
        format!("filesystem {what} of `{path}` is not granted by capabilities.fs.{what}"),
        "fs",
        path,
    ))
}

/// [`System::readable_file`]: the real path of the file at `path`, granted
/// to read as `fs/promises` reads it, resolved through its links and still
/// inside the root that grants it, and a file that exists: a folder is
/// `EISDIR`, a FIFO or device `EINVAL`, as `confined::open_file` has them.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn readable_file(sys: &System, path: &str) -> Result<PathBuf, JsError> {
    let grant = grant(sys, path, false)?;
    let mut escaped = false;
    // What is there instead of a file, when something is.
    let mut other = std::io::ErrorKind::NotFound;
    for (root, relative) in &grant.within {
        let (Ok(real), Ok(real_root)) = (
            crate::access::canonicalize(&root.join(relative)),
            crate::access::canonicalize(root),
        ) else {
            continue;
        };
        if inside(&real, &real_root).is_none() {
            escaped = true;
            continue;
        }
        match std::fs::metadata(&real) {
            Ok(meta) if meta.is_file() => return Ok(real),
            Ok(meta) if meta.is_dir() => other = std::io::ErrorKind::IsADirectory,
            Ok(_) => other = std::io::ErrorKind::InvalidInput,
            Err(_) => {}
        }
    }
    if escaped {
        return Err(JsError::access_denied(
            format!("`{path}` leads out of the roots capabilities.fs.read grants"),
            "fs",
            path,
        ));
    }
    Err(JsError::from(std::io::Error::from(other)).with("path", path))
}

/// A page's files are the browser's, never a native path the system takes
/// (`ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`).
#[cfg(target_arch = "wasm32")]
pub(crate) fn readable_file(_sys: &System, path: &str) -> Result<PathBuf, JsError> {
    Err(JsError::Error(format!(
        "this platform has no native files to hand over (`{path}`)"
    ))
    .with_code(codes::UNAVAILABLE))
}

/// The path a call names, its placeholder (`${dataDir}`, ...) resolved. A
/// `..` the placeholder's own resolution refuses is kept as written, so a
/// path climbing out of every root is refused as any path outside them is
/// (`ERR_ACCESS_DENIED`), and one staying inside a root is that path.
fn requested_path(sys: &System, path: &str, data: &Path) -> Result<PathBuf, JsError> {
    if !path.starts_with("${") {
        return Ok(PathBuf::from(path));
    }
    sys.paths.resolve_root(path, data).or_else(|error| {
        let (head, tail) = path.split_at(path.find('}').map_or(path.len(), |end| end + 1));
        let climbs = tail.split('/').any(|part| part == "..");
        match sys.paths.resolve_root(head, data) {
            Ok(anchor) if climbs && tail.starts_with('/') && !tail.contains(['\0', '*']) => {
                // Component by component: `/` separates nothing in a
                // verbatim Windows anchor.
                Ok(anchor.join(
                    tail.split('/')
                        .filter(|part| !part.is_empty())
                        .collect::<PathBuf>(),
                ))
            }
            _ => Err(JsError::Type(error)),
        }
    })
}

/// Intersects manifest and host grants inside the app's private data root.
#[cfg(any(target_arch = "wasm32", test))]
#[cfg_attr(all(test, windows), allow(dead_code))]
fn virtual_relative(sys: &System, path: &str, write: bool) -> Result<Option<String>, JsError> {
    let Some(data) = &sys.data_dir else {
        return Ok(None);
    };
    let data = lexical(data);
    let access = &sys.access;
    let roots = if write {
        &access.declared.fs.write
    } else {
        &access.declared.fs.read
    };
    let expand = |raw: &str| sys.paths.resolve_root(raw, &data).ok().map(|p| lexical(&p));
    let requested = requested_path(sys, path, &data)?;
    if path.contains('\0') {
        return Err(JsError::Type("filesystem path contains NUL".into())
            .with_code("EINVAL")
            .with("path", path));
    }
    for root in roots.iter().filter_map(|r| expand(r)) {
        let candidate = lexical(&if crate::access::absolute(&requested) {
            requested.clone()
        } else {
            root.join(&requested)
        });
        if inside(&candidate, &root).is_none() {
            continue;
        }
        if let Some(host) = &access.granted {
            let grants = if write { &host.fs.write } else { &host.fs.read };
            if !grants
                .iter()
                .filter_map(|r| expand(r))
                .any(|r| inside(&candidate, &r).is_some())
            {
                continue;
            }
        }
        // OPFS is app-private even when a manifest names other roots.
        let Some(relative) = inside(&candidate, &data) else {
            continue;
        };
        return Ok(Some(relative.to_string_lossy().into_owned()));
    }
    Ok(None)
}

/// "cannot read `name`: the runtime already holds ... in flight".
fn exceeded(name: &str) -> JsError {
    JsError::Error(format!(
        "cannot read `{name}`: the runtime already holds {MAX_IN_FLIGHT} bytes of file data in flight"
    ))
    .with_code(codes::QUOTA_EXCEEDED)
}

/// Runs `work` off the engine thread (on the tasks' runtime's blocking
/// threads, else a thread of its own).
#[cfg(not(target_arch = "wasm32"))]
pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, JsError> + Send + 'static,
) -> Result<T, JsError> {
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        return runtime
            .spawn_blocking(work)
            .await
            .map_err(|e| JsError::Error(e.to_string()))?;
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("nsh-files".into())
        .spawn(move || {
            let _ = tx.send(work());
        })
        .map_err(|e| JsError::Error(e.to_string()))?;
    rx.await.map_err(|e| JsError::Error(e.to_string()))?
}

/// `relative` in canonical `root` with the symlinks on the way resolved
/// (the last component too when `follow`), when they lead to a place still
/// in `root`; else `relative` as it is.
#[cfg(not(target_arch = "wasm32"))]
fn through_links(root: &Path, relative: &Path, follow: bool) -> std::io::Result<PathBuf> {
    through_links_at(root, relative, follow, true, 0)
}

/// [`through_links`], leaving a dangling last link for the operation to
/// meet as the link itself.
#[cfg(not(target_arch = "wasm32"))]
fn through_links_without_dangling(
    root: &Path,
    relative: &Path,
    follow: bool,
) -> std::io::Result<PathBuf> {
    through_links_at(root, relative, follow, false, 0)
}

/// The most links one path is followed through, as the kernel bounds a
/// chain of them (`ELOOP`).
#[cfg(not(target_arch = "wasm32"))]
const MAX_LINK_HOPS: usize = 40;

/// [`through_links`] after `hops` dangling links.
#[cfg(not(target_arch = "wasm32"))]
fn through_links_at(
    root: &Path,
    relative: &Path,
    follow: bool,
    follow_dangling: bool,
    hops: usize,
) -> std::io::Result<PathBuf> {
    if follow
        && follow_dangling
        && hops < MAX_LINK_HOPS
        && let Some(target) = dangling_target(root, relative)
    {
        // A write creates what the link points at: the link is followed
        // although canonicalizing cannot (it has no target yet).
        return through_links_at(root, &target?, true, follow_dangling, hops + 1);
    }
    let (dirs, last) = match relative.file_name() {
        Some(name) if !follow => (relative.parent().unwrap_or(Path::new("")), Some(name)),
        _ => (relative, None),
    };
    let Ok(real) = resolved(&root.join(dirs)) else {
        return Ok(relative.to_path_buf());
    };
    let Some(mut rest) = inside(&real, root) else {
        return Ok(relative.to_path_buf());
    };
    if let Some(last) = last {
        rest.push(last);
    }
    if rest.as_os_str().is_empty() {
        Ok(PathBuf::from("."))
    } else {
        Ok(rest)
    }
}

/// Where `relative` in `root` leads when its last component is a symlink
/// whose target does not exist yet, as a path in `root`; `None` when it is
/// no such link or its target cannot be resolved inside `root`.
#[cfg(not(target_arch = "wasm32"))]
fn dangling_target(root: &Path, relative: &Path) -> Option<std::io::Result<PathBuf>> {
    let name = relative.file_name()?;
    let parent = resolved(&root.join(relative.parent().unwrap_or(Path::new("")))).ok()?;
    let parent = root.join(inside(&parent, root)?);
    let link = parent.join(name);
    if !std::fs::symlink_metadata(&link).ok()?.is_symlink() || std::fs::metadata(&link).is_ok() {
        return None;
    }
    resolve_link_target(root, &parent, &std::fs::read_link(&link).ok()?)
}

/// Where `target` of a dangling link in `parent` leads, resolving every
/// link in it before the `..` that follows as the filesystem does. Every
/// step must stay in `root`: a target that climbs or links out and back in
/// is not rewritten for cap-std. Only the last component may be missing;
/// a path that cannot resolve that far is left to the operation to fail.
/// Links are bounded as the kernel bounds them.
#[cfg(not(target_arch = "wasm32"))]
fn resolve_link_target(
    root: &Path,
    parent: &Path,
    target: &Path,
) -> Option<std::io::Result<PathBuf>> {
    resolve_link_target_at(root, parent, target, 1)
}

/// Whether `target`'s text requires its end to be a directory: it ends in
/// a separator, or in `/.` once trailing separators are gone. Rust's path
/// components drop both forms, so they are checked in the raw text. A dot
/// inside a name (`foo.`) is not one.
#[cfg(not(target_arch = "wasm32"))]
fn target_needs_directory(target: &Path) -> bool {
    let bytes = target.as_os_str().as_encoded_bytes();
    let separator = |byte: u8| byte == b'/' || (cfg!(windows) && byte == b'\\');
    let mut end = bytes.len();
    while end > 0 && separator(bytes[end - 1]) {
        end -= 1;
    }
    if end < bytes.len() {
        return true;
    }
    let trimmed = &bytes[..end];
    if trimmed.is_empty() {
        return !bytes.is_empty();
    }
    trimmed == b"."
        || (trimmed.len() > 1
            && trimmed[trimmed.len() - 1] == b'.'
            && separator(trimmed[trimmed.len() - 2]))
}

#[cfg(not(target_arch = "wasm32"))]
fn resolve_link_target_at(
    root: &Path,
    parent: &Path,
    target: &Path,
    hops: usize,
) -> Option<std::io::Result<PathBuf>> {
    if target_needs_directory(target) {
        return Some(Err(std::io::Error::from(std::io::ErrorKind::NotADirectory)));
    }
    if target.is_absolute() {
        let rest = inside(target, root)?;
        return resolve_link_parts(root, root.to_path_buf(), &rest, hops);
    }
    if target.has_root() {
        return None;
    }
    resolve_link_parts(root, parent.to_path_buf(), target, hops)
}

/// Resolves `target` from canonical `current` in `root`. Meeting a link
/// splices its target into the remaining path text, as the filesystem does,
/// so a `..` after it climbs the target's resolved location rather than
/// the link's name.
#[cfg(not(target_arch = "wasm32"))]
fn resolve_link_parts(
    root: &Path,
    mut current: PathBuf,
    target: &Path,
    mut hops: usize,
) -> Option<std::io::Result<PathBuf>> {
    use std::path::Component;

    let mut parts = target.components().peekable();
    while let Some(part) = parts.next() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if current == root {
                    if current.parent().is_none() {
                        continue;
                    }
                    return None;
                }
                if !current.pop() {
                    return None;
                }
            }
            Component::Normal(name) => {
                let candidate = current.join(name);
                let meta = match std::fs::symlink_metadata(&candidate) {
                    Ok(meta) => meta,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        if parts.peek().is_some() {
                            return None;
                        }
                        current.push(name);
                        return inside(&current, root).map(Ok);
                    }
                    Err(_) => return None,
                };
                if meta.is_symlink() {
                    if hops == MAX_LINK_HOPS {
                        return None;
                    }
                    hops += 1;
                    let mut redirected = std::fs::read_link(&candidate).ok()?;
                    for rest in parts {
                        redirected.push(rest.as_os_str());
                    }
                    return resolve_link_target_at(root, &current, &redirected, hops);
                }
                if !meta.is_dir() && parts.peek().is_some() {
                    return None;
                }
                current.push(name);
            }
            _ => return None,
        }
    }
    None
}

#[cfg(not(target_arch = "wasm32"))]
impl Grant {
    fn name(&self) -> &str {
        &self.name
    }

    /// The first of its roots that exists, opened, and the path in it. A
    /// write creates its first root when none exists (the app's own
    /// directory, `${dataDir}`); for a read, every entry of a root that
    /// does not exist is missing.
    ///
    /// Symlinks on the way are resolved first (the last component too when
    /// `follow`): cap-std refuses any link to an absolute path, even one
    /// whose target is still in the root (`~/link -> /home/me/elsewhere`).
    /// A target outside the root keeps the path as written, so cap-std
    /// still refuses it.
    fn open(&self, follow: bool) -> std::io::Result<(cap_std::fs::Dir, PathBuf)> {
        self.open_resolving(follow, true)
    }

    /// [`open`], leaving a dangling last link for operations such as
    /// `mkdir` that must meet the link itself rather than create its target.
    fn open_without_dangling(&self, follow: bool) -> std::io::Result<(cap_std::fs::Dir, PathBuf)> {
        self.open_resolving(follow, false)
    }

    fn open_resolving(
        &self,
        follow: bool,
        follow_dangling: bool,
    ) -> std::io::Result<(cap_std::fs::Dir, PathBuf)> {
        let mut failed = None;
        for (root, relative) in &self.within {
            let opened = if self.search {
                confined::open_folder(root)
            } else {
                confined::open_root(root)
            };
            match opened {
                Ok(dir) => {
                    let relative = if follow_dangling {
                        through_links(root, relative, follow)
                    } else {
                        through_links_without_dangling(root, relative, follow)
                    }?;
                    return Ok((dir, relative));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    failed.get_or_insert(e);
                }
            }
        }
        if let Some(e) = failed {
            return Err(e);
        }
        let Some((root, relative)) = self.within.first().filter(|_| self.write) else {
            return Err(std::io::ErrorKind::NotFound.into());
        };
        std::fs::create_dir_all(root)?;
        Ok((confined::open_root(root)?, relative.clone()))
    }

    /// I/O error `error` of `syscall` as Node's: the message names the
    /// entry, `code`, `syscall` and `path` tell it apart.
    fn error(&self, verb: &str, syscall: &'static str, error: std::io::Error) -> JsError {
        let code = crate::element::io_code(&error);
        let thrown = JsError::Error(format!("cannot {verb} `{}`: {error}", self.name));
        match code {
            Some(code) => thrown.with_code(code),
            None => thrown,
        }
        .with("syscall", syscall)
        .with("path", self.path.as_str())
    }

    async fn read(self, quotas: &Quotas, text: bool) -> Result<Holding<FileData>, JsError> {
        let name = self.name.clone();
        let too_big = move |len: usize| {
            JsError::Error(format!(
                "`{name}` is {len} bytes, over the {MAX_READ}-byte limit for fs.readFile; read it in pieces or keep it out of the script"
            ))
            .with_code("ERR_FS_FILE_TOO_LARGE")
        };
        let (grant, file, size) = blocking(move || {
            let file = self
                .open(true)
                .and_then(|(dir, relative)| confined::open_file(&dir, &relative, false))
                .map_err(|e| self.error("read", "open", e))?;
            let size = file
                .metadata()
                .map_err(|e| self.error("read", "fstat", e))?
                .len();
            Ok((self, file, size))
        })
        .await?;
        let size = usize::try_from(size).unwrap_or(usize::MAX);
        if size > MAX_READ {
            return Err(too_big(size));
        }
        let mut held = vec![
            quotas
                .reserve(IN_FLIGHT, size, MAX_IN_FLIGHT)
                .ok_or_else(|| exceeded(&grant.name))?,
        ];
        let mut reserved = size;
        // The file may grow while it is read (or say 0, as `/proc` does):
        // what is read never goes past what is held by more than the byte
        // that tells growth from the end, and more is held a chunk at a time.
        let grant = std::sync::Arc::new(grant);
        let mut bytes = Vec::with_capacity(size);
        let mut file = file;
        loop {
            let want = reserved - bytes.len() + 1;
            let reader = grant.clone();
            let (back, read, more) = blocking(move || {
                use std::io::Read;
                let mut bytes = bytes;
                let before = bytes.len();
                file.by_ref()
                    .take(want as u64)
                    .read_to_end(&mut bytes)
                    .map_err(|e| reader.error("read", "read", e))?;
                let more = bytes.len() - before == want;
                Ok((file, bytes, more))
            })
            .await?;
            (file, bytes) = (back, read);
            if !more {
                break;
            }
            if bytes.len() > MAX_READ {
                return Err(too_big(bytes.len()));
            }
            let chunk = GROWTH.min(MAX_READ + 1 - reserved);
            held.push(
                quotas
                    .reserve(IN_FLIGHT, chunk, MAX_IN_FLIGHT)
                    .ok_or_else(|| exceeded(&grant.name))?,
            );
            reserved += chunk;
        }
        if bytes.len() > MAX_READ {
            return Err(too_big(bytes.len()));
        }
        let value = if text {
            let decoder = grant.clone();
            // Valid UTF-8 keeps its length, and so what it holds of the
            // budget.
            blocking(move || {
                String::from_utf8(bytes).map(FileData::Text).map_err(|e| {
                    JsError::Error(format!("cannot decode `{}` as UTF-8: {e}", decoder.name))
                        .with_code("EILSEQ")
                        .with("path", decoder.path.as_str())
                })
            })
            .await?
        } else {
            FileData::Bytes(bytes)
        };
        let len = match &value {
            FileData::Text(text) => text.len(),
            FileData::Bytes(bytes) => bytes.len(),
            FileData::TooLong(len) => *len,
        };
        drop(held);
        // At most what was held a moment ago: it fits.
        let held: Vec<Held> = quotas
            .reserve(IN_FLIGHT, len, MAX_IN_FLIGHT)
            .into_iter()
            .collect();
        Ok(Holding { value, _held: held })
    }

    async fn write(self, bytes: Vec<u8>) -> Result<(), JsError> {
        blocking(move || {
            use std::io::Write;
            let mut file = self
                .open(true)
                .and_then(|(dir, relative)| confined::open_file(&dir, &relative, true))
                .map_err(|e| self.error("write", "open", e))?;
            file.set_len(0)
                .map_err(|e| self.error("write", "ftruncate", e))?;
            file.write_all(&bytes)
                .map_err(|e| self.error("write", "write", e))
        })
        .await
    }

    async fn mkdir(self, recursive: bool, mode: Option<u32>) -> Result<(), JsError> {
        blocking(move || {
            self.open_without_dangling(true)
                .and_then(|(dir, relative)| {
                    let mut builder = cap_std::fs::DirBuilder::new();
                    builder.recursive(recursive);
                    #[cfg(unix)]
                    if let Some(mode) = mode {
                        use cap_std::fs::DirBuilderExt as _;
                        builder.mode(mode & 0o7777);
                    }
                    #[cfg(not(unix))]
                    let _ = mode;
                    dir.create_dir_with(relative, &builder)
                })
                .map_err(|e| self.error("create", "mkdir", e))
        })
        .await
    }

    /// Whether the entry exists; a symlink exists even when its target does
    /// not.
    async fn exists(self) -> Result<bool, JsError> {
        blocking(move || {
            Ok(self
                .open(false)
                .is_ok_and(|(dir, relative)| dir.symlink_metadata(&relative).is_ok()))
        })
        .await
    }

    async fn stat(self, link: bool) -> Result<Stats, JsError> {
        blocking(move || {
            self.open(!link)
                .and_then(|(dir, relative)| {
                    if link {
                        dir.symlink_metadata(relative)
                    } else {
                        dir.metadata(relative)
                    }
                })
                .map(confined::stats)
                .map_err(|e| self.error("stat", if link { "lstat" } else { "stat" }, e))
        })
        .await
    }

    async fn readlink(self) -> Result<String, JsError> {
        blocking(move || {
            self.open(false)
                .and_then(|(dir, relative)| dir.read_link_contents(&relative))
                .map(|p| p.to_string_lossy().into_owned())
                .map_err(|e| self.error("read link", "readlink", e))
        })
        .await
    }

    async fn unlink(self) -> Result<(), JsError> {
        blocking(move || {
            self.open(false)
                .and_then(|(dir, relative)| dir.remove_file(&relative))
                .map_err(|e| self.error("remove", "unlink", e))
        })
        .await
    }

    async fn rmdir(self) -> Result<(), JsError> {
        blocking(move || {
            self.open(false)
                .and_then(|(dir, relative)| dir.remove_dir(&relative))
                .map_err(|e| self.error("remove", "rmdir", e))
        })
        .await
    }

    async fn rename(self, to: Self) -> Result<(), JsError> {
        blocking(move || {
            self.open(false)
                .and_then(|(dir, relative)| {
                    let (target, to_relative) = to.open(false)?;
                    dir.rename(relative, &target, to_relative)
                })
                .map_err(|e| self.error("rename", "rename", e))
        })
        .await
    }

    async fn entries(self, quotas: &Quotas, types: bool) -> Result<Holding<Entries>, JsError> {
        let name = self.name.clone();
        let (grant, mut listing) = blocking(move || {
            let listing = self
                .open(true)
                .and_then(|(dir, relative)| dir.read_dir(&relative))
                .map_err(|e| self.error("list", "scandir", e))?;
            Ok((self, listing))
        })
        .await?;
        let grant = std::sync::Arc::new(grant);
        let mut entries = Vec::new();
        let mut name_bytes = 0;
        // The names are held a batch ahead of reading them.
        let mut held = Vec::new();
        let mut holding = 0;
        loop {
            held.push(
                quotas
                    .reserve(IN_FLIGHT, NAME_BATCH, MAX_IN_FLIGHT)
                    .ok_or_else(|| exceeded(&name))?,
            );
            holding += NAME_BATCH;
            let lister = grant.clone();
            let done;
            (listing, entries, name_bytes, done) = blocking(move || {
                let mut entries = entries;
                let mut name_bytes = name_bytes;
                while name_bytes < holding {
                    let Some(entry) = listing.next() else {
                        entries.sort_by(|a: &(String, bool), b| a.0.cmp(&b.0));
                        return Ok((listing, entries, name_bytes, true));
                    };
                    let entry = entry.map_err(|e| lister.error("list", "scandir", e))?;
                    let name = entry.file_name().to_string_lossy().into_owned();
                    name_bytes += name.len();
                    if entries.len() == MAX_ENTRIES || name_bytes > MAX_NAME_BYTES {
                        return Err(JsError::Range(format!(
                            "cannot list `{}`: directory exceeded the {MAX_ENTRIES}-entry or {MAX_NAME_BYTES}-name-byte fs.readdir limit",
                            lister.name
                        ))
                        .with_code("ERR_OUT_OF_RANGE")
                        .with("path", lister.path.as_str()));
                    }
                    let directory = entry.file_type().is_ok_and(|t| t.is_dir());
                    entries.push((name, directory));
                }
                Ok((listing, entries, name_bytes, false))
            })
            .await?;
            if done {
                break;
            }
        }
        drop(held);
        // At most what was held a moment ago: it fits.
        let held = quotas.reserve(IN_FLIGHT, name_bytes, MAX_IN_FLIGHT);
        let value = if types {
            Entries::Typed(
                entries
                    .into_iter()
                    .map(|(name, directory)| Instance::new(Dirent { name, directory }))
                    .collect(),
            )
        } else {
            Entries::Names(entries.into_iter().map(|(name, _)| name).collect())
        };
        Ok(Holding {
            value,
            _held: held.into_iter().collect(),
        })
    }
}

#[cfg(any(target_arch = "wasm32", test))]
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
impl VirtualGrant {
    fn name(&self) -> &str {
        &self.relative
    }

    async fn run(
        &self,
        operation: crate::filesystem::FileOperation,
        syscall: &'static str,
    ) -> Result<crate::filesystem::FileResponse, JsError> {
        self.filesystem
            .execute(crate::filesystem::FileRequest {
                path: self.relative.clone(),
                operation,
            })
            .await
            .map_err(|e| e.with("syscall", syscall).with("path", self.path.as_str()))
    }

    fn invalid(&self) -> JsError {
        JsError::Error("invalid host filesystem response".into())
            .with_code("EIO")
            .with("path", self.path.as_str())
    }

    async fn read(self, quotas: &Quotas, text: bool) -> Result<Holding<FileData>, JsError> {
        use crate::filesystem::{FileOperation as O, FileResponse as R};
        // Reserve before the host allocates file bytes, including concurrent reads.
        let held = quotas
            .reserve(IN_FLIGHT, MAX_READ, MAX_IN_FLIGHT)
            .ok_or_else(|| exceeded(self.name()))?;
        let R::Bytes(bytes) = self
            .run(
                O::Read {
                    max_bytes: MAX_READ,
                },
                "read",
            )
            .await?
        else {
            return Err(self.invalid());
        };
        if bytes.len() > MAX_READ {
            return Err(JsError::Error("file exceeds fs.readFile limit".into())
                .with_code("ERR_FS_FILE_TOO_LARGE"));
        }
        let len = bytes.len();
        let value = if text {
            FileData::Text(String::from_utf8(bytes).map_err(|e| {
                JsError::Error(e.to_string())
                    .with_code("EILSEQ")
                    .with("path", self.path.as_str())
            })?)
        } else {
            FileData::Bytes(bytes)
        };
        drop(held);
        let held = quotas
            .reserve(IN_FLIGHT, len, MAX_IN_FLIGHT)
            .ok_or_else(|| exceeded(self.name()))?;
        Ok(Holding {
            value,
            _held: vec![held],
        })
    }

    async fn unit(
        self,
        operation: crate::filesystem::FileOperation,
        syscall: &'static str,
    ) -> Result<(), JsError> {
        match self.run(operation, syscall).await? {
            crate::filesystem::FileResponse::Unit => Ok(()),
            _ => Err(self.invalid()),
        }
    }
    async fn write(self, bytes: Vec<u8>) -> Result<(), JsError> {
        self.unit(crate::filesystem::FileOperation::Write(bytes), "write")
            .await
    }
    /// The host filesystem has no permission bits to set: `mode` is ignored.
    async fn mkdir(self, recursive: bool, _mode: Option<u32>) -> Result<(), JsError> {
        self.unit(
            crate::filesystem::FileOperation::Mkdir { recursive },
            "mkdir",
        )
        .await
    }
    async fn unlink(self) -> Result<(), JsError> {
        self.unit(crate::filesystem::FileOperation::Unlink, "unlink")
            .await
    }
    async fn rmdir(self) -> Result<(), JsError> {
        self.unit(crate::filesystem::FileOperation::Rmdir, "rmdir")
            .await
    }
    async fn rename(self, to: Self) -> Result<(), JsError> {
        self.unit(
            crate::filesystem::FileOperation::Rename { to: to.relative },
            "rename",
        )
        .await
    }
    async fn exists(self) -> Result<bool, JsError> {
        match self
            .run(crate::filesystem::FileOperation::Exists, "access")
            .await?
        {
            crate::filesystem::FileResponse::Exists(value) => Ok(value),
            _ => Err(self.invalid()),
        }
    }
    async fn readlink(self) -> Result<String, JsError> {
        match self
            .run(crate::filesystem::FileOperation::Readlink, "readlink")
            .await?
        {
            crate::filesystem::FileResponse::Link(value) => Ok(value),
            _ => Err(self.invalid()),
        }
    }
    async fn stat(self, link: bool) -> Result<Stats, JsError> {
        match self
            .run(
                crate::filesystem::FileOperation::Stat { link },
                if link { "lstat" } else { "stat" },
            )
            .await?
        {
            crate::filesystem::FileResponse::Metadata(m) => Ok(Stats {
                size: m.size as f64,
                mode: m.mode,
                mtime_ms: m.mtime_ms,
                atime_ms: m.atime_ms,
                birthtime_ms: m.birthtime_ms,
                file: m.file,
                directory: m.directory,
                symlink: m.symlink,
            }),
            _ => Err(self.invalid()),
        }
    }
    async fn entries(self, quotas: &Quotas, types: bool) -> Result<Holding<Entries>, JsError> {
        use crate::filesystem::{FileOperation as O, FileResponse as R};
        let held = quotas
            .reserve(IN_FLIGHT, MAX_NAME_BYTES, MAX_IN_FLIGHT)
            .ok_or_else(|| exceeded(self.name()))?;
        let R::Entries(mut entries) = self
            .run(
                O::Entries {
                    max_entries: MAX_ENTRIES,
                    max_name_bytes: MAX_NAME_BYTES,
                },
                "scandir",
            )
            .await?
        else {
            return Err(self.invalid());
        };
        let bytes = entries
            .iter()
            .try_fold(0usize, |n, e| n.checked_add(e.name.len()))
            .unwrap_or(usize::MAX);
        if entries.len() > MAX_ENTRIES || bytes > MAX_NAME_BYTES {
            return Err(JsError::Range("directory exceeds fs.readdir limits".into())
                .with_code("ERR_OUT_OF_RANGE"));
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        let value = if types {
            Entries::Typed(
                entries
                    .into_iter()
                    .map(|e| {
                        Instance::new(Dirent {
                            name: e.name,
                            directory: e.directory,
                        })
                    })
                    .collect(),
            )
        } else {
            Entries::Names(entries.into_iter().map(|e| e.name).collect())
        };
        drop(held);
        let held = quotas
            .reserve(IN_FLIGHT, bytes, MAX_IN_FLIGHT)
            .ok_or_else(|| exceeded(self.name()))?;
        Ok(Holding {
            value,
            _held: vec![held],
        })
    }
}

/// Opening granted roots and the files in them.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod confined {
    use std::{io, path::Path};

    use cap_std::fs::{Dir, File, Metadata, OpenOptions};

    /// How a root's ancestors are opened: for search only where the OS has
    /// such a mode (`O_PATH` on Linux and Android, `O_SEARCH` on Apple's),
    /// else for reading.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const SEARCH: libc::c_int = libc::O_PATH;
    #[cfg(target_vendor = "apple")]
    const SEARCH: libc::c_int = libc::O_SEARCH;
    #[cfg(all(
        unix,
        not(any(target_os = "linux", target_os = "android", target_vendor = "apple"))
    ))]
    const SEARCH: libc::c_int = libc::O_RDONLY;

    /// Opens a canonical root. On Unix every component is opened with
    /// `O_NOFOLLOW` from `/`, so a symlink swapped in after the grant check
    /// cannot redirect the root.
    #[cfg(unix)]
    pub(crate) fn open_root(path: &Path) -> io::Result<Dir> {
        open_root_as(path, false)
    }

    /// Opens a canonical folder as [`open_root`] does, but only to look
    /// names up in (search, `O_SEARCH` on Apple's), never to list it: the
    /// folder of one granted file, which the platform may let the app open
    /// files in but not read (macOS's `com.apple.macl`).
    #[cfg(unix)]
    pub(crate) fn open_folder(path: &Path) -> io::Result<Dir> {
        open_root_as(path, true)
    }

    #[cfg(unix)]
    fn open_root_as(path: &Path, search_only: bool) -> io::Result<Dir> {
        use std::{
            ffi::CString,
            os::{fd::AsRawFd, unix::ffi::OsStrExt},
            path::Component,
        };

        let mut parts = path.components().peekable();
        if parts.next() != Some(Component::RootDir) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // A sandbox may permit traversing / without permitting its contents to be listed.
        let mut current = open_dir_at(libc::AT_FDCWD, c"/", search_only || parts.peek().is_some())?;
        while let Some(part) = parts.next() {
            let Component::Normal(name) = part else {
                return Err(io::ErrorKind::InvalidInput.into());
            };
            let name = CString::new(name.as_bytes())
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
            current = open_dir_at(
                current.as_raw_fd(),
                &name,
                search_only || parts.peek().is_some(),
            )?;
        }
        Ok(Dir::from_std_file(current))
    }

    #[cfg(unix)]
    fn open_dir_at(
        parent: std::os::fd::RawFd,
        name: &std::ffi::CStr,
        through: bool,
    ) -> io::Result<std::fs::File> {
        use std::os::fd::FromRawFd;

        let open = |access| {
            // SAFETY: parent is AT_FDCWD for / or a live directory descriptor.
            // name is NUL-terminated. Each opened directory stays pinned for the next step.
            unsafe {
                libc::openat(
                    parent,
                    name.as_ptr(),
                    access | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            }
        };
        let mut fd = open(if through { SEARCH } else { libc::O_RDONLY });
        if fd < 0 && through && SEARCH != libc::O_RDONLY {
            // Some older kernels do not support the search-only mode.
            fd = open(libc::O_RDONLY);
        }
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: openat returned an owned descriptor.
        Ok(unsafe { std::fs::File::from_raw_fd(fd) })
    }

    /// Opens a canonical root. cap-std confines every later operation to
    /// it; the root is the path the grant check resolved, opened through
    /// the ambient filesystem once.
    #[cfg(not(unix))]
    pub(crate) fn open_root(path: &Path) -> io::Result<Dir> {
        Dir::open_ambient_dir(path, cap_std::ambient_authority())
    }

    /// [`open_root`]: other platforms have no folder that opens its files
    /// but not its listing.
    #[cfg(not(unix))]
    pub(crate) fn open_folder(path: &Path) -> io::Result<Dir> {
        open_root(path)
    }

    /// Opens a regular file to read or to write (created when missing). On
    /// Unix it is opened non-blocking, so a FIFO or device cannot stall the
    /// worker; anything but a regular file is refused before a byte moves.
    pub(crate) fn open_file(dir: &Dir, path: &Path, write: bool) -> io::Result<File> {
        let mut options = OpenOptions::new();
        if write {
            options.write(true).create(true);
        } else {
            options.read(true);
        }
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK).mode(0o644);
        }
        let file = dir.open_with(path, &options)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            // Node's codes: a directory is EISDIR, a FIFO or device EINVAL.
            let kind = if meta.is_dir() {
                io::ErrorKind::IsADirectory
            } else {
                io::ErrorKind::InvalidInput
            };
            return Err(io::Error::new(kind, "not a regular file"));
        }
        Ok(file)
    }

    pub(super) fn stats(meta: Metadata) -> super::Stats {
        let millis = |time: io::Result<cap_std::time::SystemTime>| {
            // A time before the epoch is negative; one the file system does
            // not keep is 0.
            time.ok().map_or(0.0, |t| {
                match t.into_std().duration_since(std::time::UNIX_EPOCH) {
                    Ok(after) => after.as_secs_f64() * 1000.0,
                    Err(before) => -before.duration().as_secs_f64() * 1000.0,
                }
            })
        };
        #[cfg(unix)]
        let mode = {
            use cap_std::fs::MetadataExt;
            meta.mode()
        };
        // Node's modes on Windows: the type bits (a link's own, from
        // `lstat`), and write bits unless read-only.
        #[cfg(not(unix))]
        let mode = if meta.is_symlink() {
            0o120000
        } else if meta.is_dir() {
            0o040000
        } else {
            0o100000
        } | if meta.permissions().readonly() {
            0o444
        } else {
            0o666
        };
        super::Stats {
            size: meta.len() as f64,
            mode,
            atime_ms: millis(meta.accessed()),
            birthtime_ms: millis(meta.created()),
            mtime_ms: millis(meta.modified()),
            file: meta.is_file(),
            directory: meta.is_dir(),
            symlink: meta.is_symlink(),
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    fn writable_system(root: &std::path::Path) -> crate::element::System {
        use std::sync::Arc;

        use crate::{
            access::{Access, Capabilities, TrustedPaths},
            element::{Quotas, System},
        };
        let mut declared = Capabilities::default();
        declared.fs.write = vec![root.to_str().unwrap().into()];
        System::new(
            Arc::new(Access {
                declared,
                granted: None,
            }),
            None,
            TrustedPaths::default(),
            Quotas::default(),
        )
    }

    #[cfg(unix)]
    async fn write_file(
        sys: &crate::element::System,
        path: &std::path::Path,
        bytes: &[u8],
    ) -> Result<(), crate::element::JsError> {
        super::grant(sys, path.to_str().unwrap(), true)?
            .write(bytes.to_vec())
            .await
    }

    #[cfg(unix)]
    async fn make_dir(
        sys: &crate::element::System,
        path: &std::path::Path,
        recursive: bool,
    ) -> Result<(), crate::element::JsError> {
        super::grant(sys, path.to_str().unwrap(), true)?
            .mkdir(recursive, None)
            .await
    }

    /// A dangling link's target is resolved as the filesystem resolves it:
    /// links in its path before `..`, never by collapsing the text first,
    /// and never through a link that leaves the granted root. Absolute
    /// targets inside the root, relative `..` targets and chains still
    /// create their target.
    #[cfg(unix)]
    #[test]
    fn writes_through_dangling_links_resolve_their_targets() {
        use std::os::unix::fs::symlink;

        let base = std::env::temp_dir().join(format!("nsh-fs-dangling-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("root");
        let outside = base.join("outside");
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let root = crate::access::canonicalize(&root).unwrap();
        let outside = crate::access::canonicalize(&outside).unwrap();
        std::fs::write(root.join("out.txt"), "wrong").unwrap();
        symlink(root.join("a/b"), root.join("dir_link")).unwrap();
        symlink("dir_link/../out.txt", root.join("link")).unwrap();
        symlink(
            root.join("dir_link/../out-absolute.txt"),
            root.join("absolute-link"),
        )
        .unwrap();
        symlink(&outside, root.join("away")).unwrap();
        symlink("away/../inside.txt", root.join("escape")).unwrap();
        symlink(&root, outside.join("back")).unwrap();
        symlink("away/back/reentered.txt", root.join("reenter")).unwrap();
        symlink(root.join("real/absolute.txt"), root.join("absolute")).unwrap();
        symlink("sub/../target.txt", root.join("relative")).unwrap();
        symlink("missing-chain.txt", root.join("chain-end")).unwrap();
        symlink("chain-end", root.join("chain-start")).unwrap();
        symlink(
            "missing_dir/../file.txt",
            root.join("missing-parent-dotdot"),
        )
        .unwrap();
        symlink("missing_dir/file.txt", root.join("missing-parent-file")).unwrap();
        symlink("a/./missing.txt", root.join("curdir-target")).unwrap();
        symlink("sub/link2", root.join("link1")).unwrap();
        symlink("../nested-missing.txt", root.join("sub/link2")).unwrap();
        symlink("cycle-b", root.join("cycle-a")).unwrap();
        symlink("cycle-a", root.join("cycle-b")).unwrap();
        let sys = writable_system(&root);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            write_file(&sys, &root.join("link"), b"right")
                .await
                .unwrap();
            write_file(&sys, &root.join("absolute-link"), b"absolute-parent")
                .await
                .unwrap();
            assert!(
                write_file(&sys, &root.join("escape"), b"escape")
                    .await
                    .is_err()
            );
            assert!(
                write_file(&sys, &root.join("reenter"), b"reenter")
                    .await
                    .is_err()
            );
            write_file(&sys, &root.join("absolute"), b"absolute")
                .await
                .unwrap();
            write_file(&sys, &root.join("relative"), b"relative")
                .await
                .unwrap();
            write_file(&sys, &root.join("chain-start"), b"chain")
                .await
                .unwrap();
            assert!(
                write_file(&sys, &root.join("missing-parent-dotdot"), b"no")
                    .await
                    .is_err()
            );
            assert!(
                write_file(&sys, &root.join("missing-parent-file"), b"no")
                    .await
                    .is_err()
            );
            write_file(&sys, &root.join("curdir-target"), b"curdir")
                .await
                .unwrap();
            write_file(&sys, &root.join("link1"), b"nested")
                .await
                .unwrap();
            assert!(
                write_file(&sys, &root.join("cycle-a"), b"cycle")
                    .await
                    .is_err()
            );
        });
        assert_eq!(
            std::fs::read_to_string(root.join("a/out.txt")).unwrap(),
            "right"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("out.txt")).unwrap(),
            "wrong"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("a/out-absolute.txt")).unwrap(),
            "absolute-parent"
        );
        assert!(!root.join("out-absolute.txt").exists());
        assert!(!root.join("inside.txt").exists());
        assert!(!base.join("inside.txt").exists());
        assert!(!root.join("reentered.txt").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("real/absolute.txt")).unwrap(),
            "absolute"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("target.txt")).unwrap(),
            "relative"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("missing-chain.txt")).unwrap(),
            "chain"
        );
        assert!(!root.join("missing_dir").exists());
        assert!(!root.join("file.txt").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("a/missing.txt")).unwrap(),
            "curdir"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("nested-missing.txt")).unwrap(),
            "nested"
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// A target whose text requires a directory at the end (a trailing
    /// separator or `/.`) is never rewritten as though that requirement
    /// were not there: a file is not overwritten and a missing directory
    /// is not created as a regular file. A literal final dot in a name is
    /// still just a name.
    #[cfg(unix)]
    #[test]
    fn writes_through_dangling_links_reject_targets_requiring_directories() {
        use std::os::unix::fs::symlink;

        let base = std::env::temp_dir().join(format!("nsh-fs-dir-targets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let root = crate::access::canonicalize(&root).unwrap();
        std::fs::write(root.join("existing_file"), "keep").unwrap();
        symlink("existing_file", root.join("file_link")).unwrap();
        for (target, name) in [
            ("existing_file/", "file-slash"),
            ("existing_file/.", "file-dot"),
            ("file_link/.", "file-link-dot"),
            ("missing_dir/", "missing-slash"),
            ("missing_dir/.", "missing-dot"),
        ] {
            symlink(target, root.join(name)).unwrap();
        }
        symlink("note.", root.join("literal-dot")).unwrap();
        let sys = writable_system(&root);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            for name in [
                "file-slash",
                "file-dot",
                "file-link-dot",
                "missing-slash",
                "missing-dot",
            ] {
                assert!(
                    write_file(&sys, &root.join(name), b"bad").await.is_err(),
                    "{name}"
                );
            }
            write_file(&sys, &root.join("literal-dot"), b"dot")
                .await
                .unwrap();
        });
        assert_eq!(
            std::fs::read_to_string(root.join("existing_file")).unwrap(),
            "keep"
        );
        assert!(!root.join("missing_dir").exists());
        assert_eq!(std::fs::read_to_string(root.join("note.")).unwrap(), "dot");
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// `mkdir` acts on a dangling symlink itself: both plain and recursive
    /// creation fail with `EEXIST` instead of creating the directory the
    /// link points at. Links to existing directories still work as parent
    /// directories and as recursive no-ops.
    #[cfg(unix)]
    #[test]
    fn mkdir_never_creates_the_target_of_a_dangling_link() {
        use std::os::unix::fs::symlink;

        let base = std::env::temp_dir().join(format!("nsh-fs-mkdir-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("root");
        std::fs::create_dir_all(root.join("real")).unwrap();
        let root = crate::access::canonicalize(&root).unwrap();
        std::fs::write(root.join("file"), "file").unwrap();
        symlink("missing-plain", root.join("dangling-plain")).unwrap();
        symlink("missing-recursive", root.join("dangling-recursive")).unwrap();
        symlink("real", root.join("dir-link")).unwrap();
        symlink(root.join("real"), root.join("absolute-dir-link")).unwrap();
        symlink("file", root.join("file-link")).unwrap();
        let sys = writable_system(&root);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let plain = make_dir(&sys, &root.join("dangling-plain"), false)
                .await
                .unwrap_err();
            assert_eq!(plain.code(), Some("EEXIST"));
            let recursive = make_dir(&sys, &root.join("dangling-recursive"), true)
                .await
                .unwrap_err();
            assert_eq!(recursive.code(), Some("EEXIST"));
            assert!(
                make_dir(&sys, &root.join("dangling-recursive/child"), true)
                    .await
                    .is_err()
            );
            make_dir(&sys, &root.join("dir-link/new-child"), false)
                .await
                .unwrap();
            make_dir(&sys, &root.join("dir-link"), true).await.unwrap();
            make_dir(&sys, &root.join("dir-link/a/b"), true)
                .await
                .unwrap();
            make_dir(&sys, &root.join("absolute-dir-link"), true)
                .await
                .unwrap();
            let existing = make_dir(&sys, &root.join("dir-link"), false)
                .await
                .unwrap_err();
            assert_eq!(existing.code(), Some("EEXIST"));
            let file = make_dir(&sys, &root.join("file-link"), true)
                .await
                .unwrap_err();
            assert_eq!(file.code(), Some("EEXIST"));
        });
        assert!(!root.join("missing-plain").exists());
        assert!(!root.join("missing-recursive").exists());
        assert!(!root.join("missing-recursive/child").exists());
        assert!(root.join("real/new-child").is_dir());
        assert!(root.join("real/a/b").is_dir());
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// A pasted or dropped file is readable at its exact path, by the path
    /// as the event named it or its resolved form; nothing beside it, no
    /// write, and only within the host's grant when the host narrows.
    #[cfg(unix)]
    #[test]
    fn pasted_files_are_readable_at_their_exact_paths() {
        use std::{os::unix::fs::symlink, sync::Arc};

        use crate::{
            access::{Access, Capabilities, TrustedPaths},
            element::{Quotas, System},
        };
        let base = std::env::temp_dir().join(format!("nsh-fs-pasted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let data = base.join("data");
        let desk = base.join("desk");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(desk.join("folder/inner")).unwrap();
        std::fs::write(desk.join("a b.txt"), "pasted").unwrap();
        std::fs::write(desk.join("secret.txt"), "beside").unwrap();
        symlink(&desk, base.join("link")).unwrap();
        let mut declared = Capabilities::default();
        declared.fs.read = vec!["${dataDir}".into()];
        declared.fs.write = vec!["${dataDir}".into()];
        let sys = |granted: Option<Capabilities>| {
            System::new(
                Arc::new(Access {
                    declared: declared.clone(),
                    granted,
                }),
                Some(data.clone()),
                TrustedPaths::default(),
                Quotas::default(),
            )
        };
        let app = sys(None);
        let file = base.join("link/a b.txt");
        let file = file.to_str().unwrap();
        let real = crate::access::canonicalize(&desk.join("a b.txt")).unwrap();
        let real = real.to_str().unwrap();
        let denied = |r: Result<super::Grant, crate::element::JsError>| match r {
            Err(e) => assert_eq!(e.code(), Some(crate::element::codes::ACCESS_DENIED)),
            Ok(_) => panic!("granted"),
        };
        denied(super::grant(&app, file, false));
        let url = |path: &str| crate::platform::clipboard::file_url(path);
        super::grant_user_files(
            &app.locals,
            &[
                url(file),
                url(desk.join("folder").to_str().unwrap()),
                url(desk.join("missing.txt").to_str().unwrap()),
                "https://example.com/a.txt".into(),
            ],
        );
        for path in [file, real] {
            let grant = super::grant(&app, path, false).unwrap();
            let (dir, relative) = grant.open(true).unwrap();
            assert_eq!(dir.read_to_string(&relative).unwrap(), "pasted");
        }
        // A folder's own listing, nothing in it, nothing beside the file.
        assert!(super::grant(&app, desk.join("folder").to_str().unwrap(), false).is_ok());
        denied(super::grant(
            &app,
            desk.join("folder/inner").to_str().unwrap(),
            false,
        ));
        denied(super::grant(
            &app,
            desk.join("secret.txt").to_str().unwrap(),
            false,
        ));
        denied(super::grant(
            &app,
            desk.join("missing.txt").to_str().unwrap(),
            false,
        ));
        denied(super::grant(&app, &format!("{file}/../secret.txt"), false));
        denied(super::grant(&app, file, true));
        // Another VM's user files are its own.
        denied(super::grant(&sys(None), file, false));
        // A host that narrows the app's files narrows these too.
        let mut host = Capabilities::default();
        host.fs.read = vec!["${dataDir}".into()];
        let narrowed = sys(Some(host.clone()));
        super::grant_user_files(&narrowed.locals, &[url(file)]);
        denied(super::grant(&narrowed, file, false));
        host.fs.read.push(desk.to_str().unwrap().into());
        let wider = sys(Some(host));
        super::grant_user_files(&wider.locals, &[url(file)]);
        assert!(super::grant(&wider, file, false).is_ok());
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// A pasted or dropped file in a folder the app may search but not list
    /// (mode `--x` here; on macOS, the folder of a screenshot's floating
    /// thumbnail, whose `com.apple.macl` lets no app list it) is read: its
    /// folder is opened for search only. A declared root that also holds
    /// the file does not take over: it would open each folder on the way
    /// for reading where the platform has no `O_PATH` (macOS).
    #[cfg(unix)]
    #[test]
    fn a_pasted_file_in_an_unlistable_folder_is_read() {
        use std::{os::unix::fs::PermissionsExt, sync::Arc};

        use crate::{
            access::{Access, Capabilities, TrustedPaths},
            element::{Quotas, System},
        };
        // Permissions do not hold back root.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let base = std::env::temp_dir().join(format!("nsh-fs-unlistable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let data = base.join("data");
        let shot = base.join("shot");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&shot).unwrap();
        std::fs::write(shot.join("Screenshot.png"), "picture").unwrap();
        std::fs::set_permissions(&shot, std::fs::Permissions::from_mode(0o111)).unwrap();
        let file = shot.join("Screenshot.png");
        let file = file.to_str().unwrap();
        let app = |roots: Vec<String>| {
            let mut declared = Capabilities::default();
            declared.fs.read = roots;
            let app = System::new(
                Arc::new(Access {
                    declared,
                    granted: None,
                }),
                Some(data.clone()),
                TrustedPaths::default(),
                Quotas::default(),
            );
            super::grant_user_files(&app.locals, &[crate::platform::clipboard::file_url(file)]);
            app
        };
        let read = |app: &System| {
            let grant = super::grant(app, file, false).unwrap();
            assert!(grant.search, "the pasted file's own grant");
            let (dir, relative) = grant.open(true).unwrap();
            assert_eq!(dir.metadata(&relative).unwrap().len(), 7);
            dir.read_to_string(&relative).unwrap()
        };
        assert_eq!(read(&app(vec!["${dataDir}".into()])), "picture");
        assert_eq!(
            read(&app(vec![
                "${dataDir}".into(),
                base.to_str().unwrap().into()
            ])),
            "picture"
        );
        std::fs::set_permissions(&shot, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_path_is_inside_a_root_by_its_components() {
        use std::path::{Path, PathBuf};
        let root = Path::new(if cfg!(windows) {
            "C:\\data\\app"
        } else {
            "/data/app"
        });
        let file = root.join("notes").join("a.txt");
        assert_eq!(
            super::inside(&file, root),
            Some(PathBuf::from("notes").join("a.txt"))
        );
        assert_eq!(super::inside(root, root), Some(PathBuf::new()));
        let sibling = root.with_file_name("application");
        assert_eq!(super::inside(&sibling, root), None);
        #[cfg(windows)]
        assert!(super::inside(Path::new("c:\\DATA\\App\\x"), root).is_some());
    }

    /// A link to an absolute path still in the root is followed (cap-std
    /// alone refuses it); one leading out of the root is still refused.
    #[cfg(unix)]
    #[test]
    fn absolute_links_within_the_root_are_followed() {
        use std::{io::Read, os::unix::fs::symlink, path::Path};
        let base = std::env::temp_dir().join(format!("nsh-fs-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("root");
        let outside = base.join("outside");
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(root.join("real/a.txt"), "in").unwrap();
        std::fs::write(outside.join("a.txt"), "out").unwrap();
        let root = crate::access::canonicalize(&root).unwrap();
        let outside = crate::access::canonicalize(&outside).unwrap();
        symlink(root.join("real"), root.join("dir")).unwrap();
        symlink(root.join("real/a.txt"), root.join("file")).unwrap();
        symlink(&outside, root.join("away")).unwrap();
        let dir = super::confined::open_root(&root).unwrap();
        let read = |path: &str, follow: bool| {
            let relative = super::through_links(&root, Path::new(path), follow).unwrap();
            let mut text = String::new();
            super::confined::open_file(&dir, &relative, false)?.read_to_string(&mut text)?;
            std::io::Result::Ok(text)
        };
        // cap-std alone refuses both.
        assert!(super::confined::open_file(&dir, Path::new("dir/a.txt"), false).is_err());
        assert_eq!(read("dir/a.txt", true).unwrap(), "in");
        assert_eq!(read("file", true).unwrap(), "in");
        assert!(read("away/a.txt", true).is_err());
        // An operation on the link itself keeps its last component.
        assert_eq!(
            super::through_links(&root, Path::new("dir/file"), false).unwrap(),
            Path::new("real/file")
        );
        assert_eq!(
            super::through_links(&root, Path::new("file"), false).unwrap(),
            Path::new("file")
        );
        // A path that does not exist yet (a write) resolves its ancestors.
        assert_eq!(
            super::through_links(&root, Path::new("dir/new.txt"), true).unwrap(),
            Path::new("real/new.txt")
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// `System::readable_file`, a module's check of a file the app hands
    /// it: a file in a granted root by its path or its placeholder, a
    /// pasted one at its exact path; refused outside the roots, through a
    /// link out of its root, `EISDIR` for a folder, and `ENOENT` for a
    /// missing one.
    #[cfg(unix)]
    #[test]
    fn modules_read_the_files_fs_promises_reads() {
        use std::{os::unix::fs::symlink, sync::Arc};

        use crate::{
            access::{Access, Capabilities, TrustedPaths},
            element::{JsError, Quotas, System, codes},
        };
        let base = std::env::temp_dir().join(format!("nsh-fs-readable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let data = base.join("data");
        let outside = base.join("outside");
        std::fs::create_dir_all(data.join("docs")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(data.join("docs/report.pdf"), "report").unwrap();
        std::fs::write(outside.join("secret.txt"), "secret").unwrap();
        std::fs::write(outside.join("pasted.txt"), "pasted").unwrap();
        symlink(outside.join("secret.txt"), data.join("away.txt")).unwrap();
        let data = crate::access::canonicalize(&data).unwrap();
        let outside = crate::access::canonicalize(&outside).unwrap();
        let mut declared = Capabilities::default();
        declared.fs.read = vec!["${dataDir}".into()];
        let sys = System::new(
            Arc::new(Access {
                declared,
                granted: None,
            }),
            Some(data.clone()),
            TrustedPaths::default(),
            Quotas::default(),
        );
        let report = data.join("docs/report.pdf");
        assert_eq!(sys.readable_file(report.to_str().unwrap()).unwrap(), report);
        assert_eq!(
            sys.readable_file("${dataDir}/docs/report.pdf").unwrap(),
            report
        );
        let code =
            |r: Result<std::path::PathBuf, JsError>| r.unwrap_err().code().map(str::to_owned);
        let secret = outside.join("secret.txt");
        assert_eq!(
            code(sys.readable_file(secret.to_str().unwrap())).as_deref(),
            Some(codes::ACCESS_DENIED)
        );
        assert_eq!(
            code(sys.readable_file("${dataDir}/away.txt")).as_deref(),
            Some(codes::ACCESS_DENIED)
        );
        assert_eq!(
            code(sys.readable_file("${dataDir}/missing.pdf")).as_deref(),
            Some("ENOENT")
        );
        assert_eq!(
            code(sys.readable_file("${dataDir}/docs")).as_deref(),
            Some("EISDIR")
        );
        let pasted = outside.join("pasted.txt");
        let pasted = pasted.to_str().unwrap();
        assert!(sys.readable_file(pasted).is_err());
        super::grant_user_files(&sys.locals, &[crate::platform::clipboard::file_url(pasted)]);
        assert_eq!(sys.readable_file(pasted).unwrap().to_str(), Some(pasted));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn virtual_reads_hold_budget_and_preserve_host_error_fields() {
        use std::{future::Future, pin::Pin, sync::Arc};

        use crate::{
            element::{JsError, Quotas},
            filesystem::*,
        };
        struct Fake;
        impl FileSystem for Fake {
            fn execute(
                &self,
                request: FileRequest,
            ) -> Pin<Box<dyn Future<Output = Result<FileResponse, JsError>>>> {
                Box::pin(async move {
                    assert_eq!(request.path, "note.txt");
                    match request.operation {
                        FileOperation::Read { max_bytes } => {
                            assert_eq!(max_bytes, super::MAX_READ);
                            Ok(FileResponse::Bytes(b"hello".to_vec()))
                        }
                        _ => Err(JsError::Error("missing".into()).with_code("ENOENT")),
                    }
                })
            }
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let make = || super::VirtualGrant {
                filesystem: Arc::new(Fake),
                relative: "note.txt".into(),
                path: "${dataDir}/note.txt".into(),
            };
            let quotas = Quotas::default();
            let value = make().read(&quotas, true).await.unwrap();
            assert_eq!(value.value, super::FileData::Text("hello".into()));
            assert_eq!(quotas.held(super::IN_FLIGHT), 5);
            drop(value);
            assert_eq!(quotas.held(super::IN_FLIGHT), 0);
            let held = quotas
                .reserve(super::IN_FLIGHT, 1, super::MAX_IN_FLIGHT)
                .unwrap();
            assert!(make().read(&quotas, false).await.is_err());
            drop(held);
            let error = make().stat(false).await.unwrap_err();
            assert_eq!(error.code(), Some("ENOENT"));
            let JsError::Fields(error) = error else {
                panic!("structured error")
            };
            assert_eq!(
                error.field("path").and_then(|v| v.as_str()),
                Some("${dataDir}/note.txt")
            );
            assert_eq!(
                error.field("syscall").and_then(|v| v.as_str()),
                Some("stat")
            );
        });
    }

    // It models the web's rooted data directory (`/app-data/...`), absolute on
    // wasm32 but not on Windows, where `virtual_relative` never runs.
    #[test]
    #[cfg(not(windows))]
    fn virtual_paths_intersect_grants_and_remain_app_private() {
        use std::{path::PathBuf, sync::Arc};

        use crate::{
            access::{Access, Capabilities},
            element::System,
        };
        let mut declared = Capabilities::all();
        declared.fs.read = vec!["${dataDir}".into()];
        declared.fs.write = vec!["${dataDir}/notes".into()];
        let mut sys = System::new(
            Arc::new(Access {
                declared,
                granted: None,
            }),
            Some(PathBuf::from("/app-data/gallery")),
            Default::default(),
            Default::default(),
        );
        let check = |sys: &System, path, write| super::virtual_relative(sys, path, write).unwrap();
        assert_eq!(
            check(&sys, "notes/a.txt", false).as_deref(),
            Some("notes/a.txt")
        );
        assert_eq!(check(&sys, "a.txt", true).as_deref(), Some("notes/a.txt"));
        assert_eq!(
            check(&sys, "/app-data/gallery/notes/a.txt", true).as_deref(),
            Some("notes/a.txt")
        );
        assert_eq!(
            check(&sys, "${dataDir}/notes/a.txt", true).as_deref(),
            Some("notes/a.txt")
        );
        assert_eq!(check(&sys, "../other/a.txt", false), None);
        assert_eq!(check(&sys, "/app-data/gallery-other/a.txt", false), None);
        assert_eq!(check(&sys, "${dataDir}/outside/a.txt", true), None);
        // `..` after a placeholder resolves as in any path: outside every
        // root it is refused as such (`ERR_ACCESS_DENIED`), inside one it
        // is that path.
        assert_eq!(check(&sys, "${dataDir}/notes/../../secret", true), None);
        assert_eq!(
            check(&sys, "${dataDir}/notes/../notes/a.txt", true).as_deref(),
            Some("notes/a.txt")
        );
        assert!(super::virtual_relative(&sys, "${dataDir}x/a.txt", false).is_err());
        assert_eq!(
            super::virtual_relative(&sys, "bad\0name", false)
                .unwrap_err()
                .code(),
            Some("EINVAL")
        );
        let mut host = Capabilities::all();
        host.fs.read = vec!["${dataDir}/notes/allowed".into()];
        Arc::make_mut(&mut sys.access).granted = Some(host);
        assert_eq!(check(&sys, "notes/blocked.txt", false), None);
        assert_eq!(
            check(&sys, "notes/allowed/a.txt", false).as_deref(),
            Some("notes/allowed/a.txt")
        );
        Arc::make_mut(&mut sys.access).declared.fs.read = vec!["/".into()];
        assert_eq!(check(&sys, "/outside", false), None);
        Arc::make_mut(&mut sys.access).declared.fs.read.clear();
        assert_eq!(check(&sys, "notes/allowed/a.txt", false), None);
    }

    use crate::element::{Registry, declarations};

    #[test]
    fn the_declarations_keep_node_s_overloads_and_shapes() {
        let mut registry = Registry::runtime("fs/promises");
        registry.module::<super::Fs>();
        let d = declarations(&registry, &[]);
        for line in [
            "export declare function readFile(path: string): Promise<Uint8Array>;",
            r#"export declare function readFile(path: string, encoding: "utf8" | { encoding: "utf8" }): Promise<string>;"#,
            "export declare function writeFile(path: string, data: string | Uint8Array): Promise<void>;",
            "export declare function readdir(path: string, options: { withFileTypes: true }): Promise<Dirent[]>;",
            "export declare function readdir(path: string, options?: ReaddirOptions | null): Promise<(string)[]>;",
            "export declare function mkdir(path: string, options?: MakeDirectoryOptions | null): Promise<void>;",
            "export declare function rename(from: string, to: string): Promise<void>;",
            "export declare function exists(path: string): Promise<boolean>;",
            "export declare function lstat(path: string): Promise<Stats>;",
            "export interface Stats {",
            "  readonly mtime: Date;",
            "  readonly mtimeMs: number;",
            "  isSymbolicLink(): boolean;",
            "export interface Dirent {",
            "  readonly name: string;",
            "export default defaultExport;",
        ] {
            assert!(d.contains(line), "{line}\n{d}");
        }
        assert!(!d.contains("declare class"), "{d}");
    }
}
