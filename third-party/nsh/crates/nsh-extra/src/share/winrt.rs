//! The share sheet on Windows: WinRT's `DataTransferManager`, bound to the
//! surface's visible top-level `HWND` through `IDataTransferManagerInterop`
//! and shown with `ShowShareUIForWindow`.
//!
//! Files are resolved to `StorageFile` items on a short-lived multithreaded
//! apartment worker thread before switching to the UI thread, because
//! `StorageFile::GetFileFromPathAsync` blocks on storage activation.
//! `DataPackage` properties require a non-empty title, so the sheet falls back
//! from the request's title to the window's title, the first file's name, the
//! URL's host (or the URL itself), and finally `"Share"`.
//!
//! WinRT does not always deliver `ShareCompleted` or `ShareCanceled` (for
//! example, some desktop dismissals close the sheet without raising either
//! event). The platform registers `DataPackage`'s `ShareCompleted`,
//! `ShareCanceled` and `Destroyed` events alongside a lightweight watchdog
//! that checks window liveness and foreground focus every [`WATCH_MS`]:
//! - `ShareCompleted` wins with the chosen app name or its `AppUserModelId`.
//! - `ShareCanceled` answers dismissed.
//! - `Destroyed` waits one grace tick so a racing completion/cancel wins.
//! - Returning to the owner window after leaving (or staying after
//!   `DataRequested`) settles the share; ten minutes away settles with the
//!   fallback outcome (shared if a target was chosen, else dismissed).

#[cfg(target_os = "windows")]
pub(super) use self::platform::{available, show};
use super::{Answered, ShareError, ShareOutcome, ShareSheet};

/// How often the open share sheet is checked on the watchdog thread.
const WATCH_MS: u64 = 250;

/// Watchdog ticks before failing when `DataRequested` never fires (3 seconds).
const REQUEST_WAIT: u32 = 12;

/// Watchdog ticks after `DataPackage::Destroyed` so a racing
/// `ShareCompleted` or `ShareCanceled` answers first (250 ms).
const DESTROYED_GRACE: u32 = 1;

/// Watchdog ticks back in the owner window after leaving it before settling
/// the share (1 second).
const BACK: u32 = 4;

/// Watchdog ticks after `DataRequested` when focus never left the owner
/// window (2 seconds).
const STAYED: u32 = 8;

/// Watchdog ticks after which a share the user never returned to settles
/// with [`WatchState::fallback_outcome`] (10 minutes, matching macOS).
const GIVE_UP: u32 = (10 * 60 * 1000 / WATCH_MS) as u32;

/// Whether a shared URL uses `DataPackage::SetWebLink` or `SetApplicationLink`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SharedUriKind {
    Web,
    Application,
}

/// Classifies `url` as a web link (`http` / `https`, case-insensitive) or an
/// application link.
fn classify_uri(url: &str) -> SharedUriKind {
    match url.split_once(':') {
        Some((scheme, _))
            if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") =>
        {
            SharedUriKind::Web
        }
        _ => SharedUriKind::Application,
    }
}

/// Returns `value` trimmed when it is non-empty.
fn trimmed(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty()).then_some(value)
}

/// Extracts a file name across both Windows and POSIX separators, ignoring
/// bare drive roots like `C:\`.
fn file_name(path: &str) -> Option<&str> {
    let name = path.rsplit(['\\', '/']).next()?;
    let is_drive =
        name.len() == 2 && name.as_bytes()[0].is_ascii_alphabetic() && name.as_bytes()[1] == b':';
    (!name.is_empty() && !is_drive).then_some(name)
}

/// Derives a title from a shared URL: its host when it has one, else the URL
/// itself.
fn url_title(url: &str) -> Option<String> {
    url::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().and_then(trimmed).map(str::to_owned))
        .or_else(|| trimmed(url).map(str::to_owned))
}

/// Computes the required non-empty `DataPackage.Properties.Title`: request
/// title -> window title -> first file name -> URL host or URL -> `"Share"`.
fn fallback_title(sheet: &ShareSheet, window_title: Option<&str>) -> String {
    sheet
        .title
        .as_deref()
        .and_then(trimmed)
        .or_else(|| window_title.and_then(trimmed))
        .or_else(|| {
            sheet
                .files
                .first()
                .and_then(|path| file_name(path))
                .and_then(trimmed)
        })
        .map(str::to_owned)
        .or_else(|| sheet.url.as_deref().and_then(url_title))
        .unwrap_or_else(|| "Share".to_owned())
}

/// Normalizes a local path for `StorageFile::GetFileFromPathAsync`: replaces
/// `/` with `\`, strips `\\?\UNC\` to `\\`, and strips `\\?\` before a drive
/// letter (`C:\...`).
fn storage_path(path: &str) -> String {
    let normalized = path.replace('/', "\\");
    if let Some(rest) = normalized.strip_prefix("\\\\?\\UNC\\") {
        return format!("\\\\{rest}");
    }
    if let Some(rest) = normalized.strip_prefix("\\\\?\\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\'
        {
            return rest.to_owned();
        }
    }
    normalized
}

/// Chooses the reported share target: the display name from
/// `TargetApplicationChosen`, else the `AppUserModelId` from `ShareCompleted`.
fn target_name(chosen: Option<&str>, completed_aumid: Option<&str>) -> Option<String> {
    chosen
        .and_then(trimmed)
        .or_else(|| completed_aumid.and_then(trimmed))
        .map(str::to_owned)
}

/// Tracks the lifecycle of one open Windows share sheet.
#[derive(Debug, Default, PartialEq, Eq)]
struct WatchState {
    data_requested: bool,
    target: Option<String>,
    left: bool,
    looks: u32,
    back: u32,
    destroyed_looks: Option<u32>,
}

impl WatchState {
    fn mark_data_requested(&mut self) {
        self.data_requested = true;
    }

    fn target_chosen(&mut self, name: Option<&str>) {
        if let Some(name) = name.and_then(trimmed) {
            self.target = Some(name.to_owned());
        }
    }

    fn share_completed(&self, aumid: Option<&str>) -> Answered {
        Ok(ShareOutcome::shared(target_name(
            self.target.as_deref(),
            aumid,
        )))
    }

    fn share_canceled(&self) -> Answered {
        Ok(ShareOutcome::dismissed())
    }

    fn destroyed(&mut self) {
        self.destroyed_looks.get_or_insert(0);
    }

    fn fallback_outcome(&self) -> ShareOutcome {
        if self.target.is_some() {
            ShareOutcome::shared(self.target.clone())
        } else {
            ShareOutcome::dismissed()
        }
    }

    /// Advances the watchdog by one tick and returns an answer when the share
    /// should finish.
    fn tick(&mut self, window_alive: bool, foreground_is_owner: bool) -> Option<Answered> {
        if let Some(n) = self.destroyed_looks {
            if n + 1 >= DESTROYED_GRACE {
                return Some(Ok(self.fallback_outcome()));
            }
            self.destroyed_looks = Some(n + 1);
            return None;
        }
        if !window_alive {
            return Some(Ok(self.fallback_outcome()));
        }
        self.looks += 1;
        if !self.data_requested && self.looks >= REQUEST_WAIT {
            return Some(Err(ShareError::failed(
                "share: the share sheet did not open",
            )));
        }
        if foreground_is_owner {
            self.back += 1;
            if (self.left && self.back >= BACK)
                || (!self.left && self.data_requested && self.looks >= STAYED)
            {
                return Some(Ok(self.fallback_outcome()));
            }
        } else {
            self.left = true;
            self.back = 0;
        }
        if self.looks >= GIVE_UP {
            return Some(Ok(self.fallback_outcome()));
        }
        None
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::{
        cell::RefCell,
        collections::HashMap,
        ffi::c_void,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use nsh_core::{
        ROOT_ID,
        element::{EngineId, run_on_main_thread},
    };
    use windows::{
        ApplicationModel::DataTransfer::{
            DataPackage, DataRequestedEventArgs, DataTransferManager, ShareCompletedEventArgs,
            TargetApplicationChosenEventArgs,
        },
        Foundation::{TypedEventHandler, Uri},
        Storage::{IStorageItem, StorageFile},
        Win32::{
            Foundation::HWND,
            System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
            UI::{
                Shell::IDataTransferManagerInterop,
                WindowsAndMessaging::{
                    GA_ROOT, GetAncestor, GetForegroundWindow, GetWindowTextLengthW,
                    GetWindowTextW, IsWindow, IsWindowVisible,
                },
            },
        },
        core::{AgileReference, HSTRING, IInspectable, Interface, Ref},
    };
    use windows_collections::IIterable;

    use super::{SharedUriKind, WATCH_MS, WatchState, classify_uri, fallback_title, storage_path};
    use crate::share::{Reply, ShareError, ShareOutcome, ShareSheet};

    /// The `DataPackage` and its event tokens, kept behind an agile reference
    /// so cleanup works regardless of which apartment raised `DataRequested`.
    struct PackageHook {
        package: AgileReference<DataPackage>,
        completed_token: Option<i64>,
        canceled_token: Option<i64>,
        destroyed_token: Option<i64>,
    }

    impl PackageHook {
        fn detach(&mut self) {
            if let Ok(package) = self.package.resolve() {
                if let Some(token) = self.completed_token.take() {
                    let _ = package.RemoveShareCompleted(token);
                }
                if let Some(token) = self.canceled_token.take() {
                    let _ = package.RemoveShareCanceled(token);
                }
                if let Some(token) = self.destroyed_token.take() {
                    let _ = package.RemoveDestroyed(token);
                }
            }
        }
    }

    /// An open share registered on a window's `DataTransferManager`. Dropped
    /// on the UI thread to detach its event handlers before a new share shows.
    struct Showing {
        hwnd: isize,
        reply: Reply,
        dtm: DataTransferManager,
        data_requested_token: Option<i64>,
        target_chosen_token: Option<i64>,
        package: Arc<Mutex<Option<PackageHook>>>,
    }

    impl Drop for Showing {
        fn drop(&mut self) {
            if let Some(token) = self.data_requested_token.take() {
                let _ = self.dtm.RemoveDataRequested(token);
            }
            if let Some(token) = self.target_chosen_token.take() {
                let _ = self.dtm.RemoveTargetApplicationChosen(token);
            }
            if let Some(mut hook) = self
                .package
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                hook.detach();
            }
        }
    }

    nsh_core::pooled_thread_local! {
        /// Each engine's open share (UI thread). Entries are detached on the
        /// UI thread when their share settles (and swept if a newer share
        /// replaces them) so WinRT handlers never stack on a window.
        static SHOWING: RefCell<HashMap<Option<EngineId>, Showing>> = RefCell::new(HashMap::new());
    }

    /// Removes `owner`'s `SHOWING` entry if it still belongs to `reply_id`,
    /// dropping it outside the `RefCell` borrow so WinRT handler removal
    /// cannot re-enter `SHOWING`.
    fn detach_showing(owner: Option<EngineId>, reply_id: u64) {
        let entry = SHOWING.with_borrow_mut(|showing| {
            if showing
                .get(&owner)
                .is_some_and(|entry| entry.reply.0.id == reply_id)
            {
                showing.remove(&owner)
            } else {
                None
            }
        });
        drop(entry);
    }

    /// Whether this surface can show Windows' share sheet.
    pub(in crate::share) async fn available() -> bool {
        run_on_main_thread(|| {
            (nsh_platform_windows::element_bounds(ROOT_ID).is_some()
                || nsh_platform_windows::presenting_window().is_some())
                && DataTransferManager::IsSupported().unwrap_or(false)
        })
        .await
        .unwrap_or(false)
    }

    /// Prepares any local files on an MTA worker thread, then presents the
    /// share sheet on the UI thread.
    pub(in crate::share) async fn show(sheet: ShareSheet, reply: Reply) {
        let files = if sheet.files.is_empty() {
            Vec::new()
        } else {
            match load_files(sheet.files.clone()).await {
                Ok(files) => files,
                Err(message) => {
                    reply.send(Err(ShareError::failed(message)));
                    return;
                }
            }
        };
        if reply.is_answered() {
            return;
        }
        let owner = reply.0.owner;
        let reply_id = reply.0.id;
        let task = reply.clone();
        match run_on_main_thread(move || show_on_ui(sheet, files, task)).await {
            Ok(Some(done)) => {
                let _ = done.await;
                let _ = run_on_main_thread(move || detach_showing(owner, reply_id)).await;
            }
            Ok(None) => {}
            Err(error) => {
                reply.send(Err(ShareError::failed(format!(
                    "share: the share sheet cannot be shown: {error}"
                ))));
            }
        }
    }

    /// Loads `paths` into agile `IStorageItem` references on a short-lived MTA
    /// thread so storage activation never blocks the UI or engine thread.
    async fn load_files(paths: Vec<String>) -> Result<Vec<AgileReference<IStorageItem>>, String> {
        let (sender, answer) = tokio::sync::oneshot::channel();
        let spawned = std::thread::Builder::new()
            .name("nsh-share-files".into())
            .spawn(move || {
                // SAFETY: the thread is new and its own: nothing else set
                // its apartment, and every non-agile WinRT object (the error
                // too, converted to a string) is dropped before the matching
                // `RoUninitialize`.
                let initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
                let loaded = load_storage_items(&paths).map_err(|error| error.to_string());
                if initialized {
                    // SAFETY: pairs the `RoInitialize` above.
                    unsafe { RoUninitialize() };
                }
                let _ = sender.send(loaded);
            });
        if let Err(error) = spawned {
            return Err(format!("share: cannot prepare files: {error}"));
        }
        match answer.await {
            Ok(Ok(items)) => Ok(items),
            Ok(Err(error)) => Err(format!("share: cannot prepare files: {error}")),
            Err(_) => Err("share: cannot prepare files: worker stopped".into()),
        }
    }

    fn load_storage_items(
        paths: &[String],
    ) -> windows::core::Result<Vec<AgileReference<IStorageItem>>> {
        let mut items = Vec::with_capacity(paths.len());
        for path in paths {
            let file =
                StorageFile::GetFileFromPathAsync(&HSTRING::from(storage_path(path)))?.join()?;
            let item: IStorageItem = file.cast()?;
            items.push(AgileReference::new(&item)?);
        }
        Ok(items)
    }

    fn top_visible(hwnd: HWND) -> Option<HWND> {
        if hwnd.is_invalid() {
            return None;
        }
        // SAFETY: plain queries on a window handle returned by this surface.
        let top = unsafe { GetAncestor(hwnd, GA_ROOT) };
        let top = if top.is_invalid() { hwnd } else { top };
        // SAFETY: plain visibility query on `top`.
        unsafe { IsWindowVisible(top) }.as_bool().then_some(top)
    }

    fn window_title(hwnd: HWND) -> Option<String> {
        // SAFETY: plain query on a live window handle.
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize + 1];
        // SAFETY: `buf` has space for `len` UTF-16 code units plus the null
        // terminator; `GetWindowTextW` returns at most `buf.len() - 1`.
        let read = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if read <= 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..read as usize]))
    }

    fn populate(
        data: &DataPackage,
        title: &str,
        sheet: &ShareSheet,
        files: &[AgileReference<IStorageItem>],
    ) -> windows::core::Result<()> {
        data.Properties()?.SetTitle(&HSTRING::from(title))?;
        if let Some(text) = &sheet.text {
            data.SetText(&HSTRING::from(text))?;
        }
        if let Some(url) = &sheet.url {
            let set_link =
                Uri::CreateUri(&HSTRING::from(url)).and_then(|uri| match classify_uri(url) {
                    SharedUriKind::Web => data.SetWebLink(&uri),
                    SharedUriKind::Application => data.SetApplicationLink(&uri),
                });
            if let Err(error) = set_link {
                log::debug!("share: falling back to text for URL: {error}");
                if let Some(combined) = sheet.combined_text() {
                    data.SetText(&HSTRING::from(combined))?;
                }
            }
        }
        if !files.is_empty() {
            let mut items = Vec::with_capacity(files.len());
            for file in files {
                items.push(Some(file.resolve()?));
            }
            data.SetStorageItemsReadOnly(&IIterable::<IStorageItem>::from(items))?;
        }
        Ok(())
    }

    fn handle_data_requested(
        args: Ref<DataRequestedEventArgs>,
        title: &str,
        sheet: &ShareSheet,
        files: &[AgileReference<IStorageItem>],
        state: &Arc<Mutex<WatchState>>,
        reply: &Reply,
        hooked_package: &Arc<Mutex<Option<PackageHook>>>,
    ) -> windows::core::Result<()> {
        if reply.is_answered() {
            return Ok(());
        }
        let Some(args) = args.as_ref() else {
            return Ok(());
        };
        let request = args.Request()?;
        let data = request.Data()?;
        if let Err(error) = populate(&data, title, sheet, files) {
            let message = format!("share: cannot prepare the share sheet: {error}");
            let _ = request.FailWithDisplayText(&HSTRING::from(&message));
            reply.send(Err(ShareError::failed(message)));
            return Ok(());
        }
        state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .mark_data_requested();

        let completed_token = {
            let state = Arc::clone(state);
            let reply = reply.clone();
            data.ShareCompleted(&TypedEventHandler::new(
                move |_, args: Ref<ShareCompletedEventArgs>| {
                    let aumid = args
                        .as_ref()
                        .and_then(|args| args.ShareTarget().ok())
                        .and_then(|target| target.AppUserModelId().ok())
                        .map(|id| id.to_string_lossy());
                    let outcome = state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .share_completed(aumid.as_deref());
                    reply.send(outcome);
                    Ok(())
                },
            ))
            .inspect_err(|error| log::debug!("share: cannot watch ShareCompleted: {error}"))
            .ok()
        };
        let canceled_token = {
            let state = Arc::clone(state);
            let reply = reply.clone();
            data.ShareCanceled(&TypedEventHandler::new(move |_, _: Ref<IInspectable>| {
                let outcome = state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .share_canceled();
                reply.send(outcome);
                Ok(())
            }))
            .inspect_err(|error| log::debug!("share: cannot watch ShareCanceled: {error}"))
            .ok()
        };
        let destroyed_token = {
            let state = Arc::clone(state);
            data.Destroyed(&TypedEventHandler::new(move |_, _: Ref<IInspectable>| {
                state.lock().unwrap_or_else(|e| e.into_inner()).destroyed();
                Ok(())
            }))
            .inspect_err(|error| log::debug!("share: cannot watch Destroyed: {error}"))
            .ok()
        };
        match AgileReference::new(&data) {
            Ok(agile) => {
                let previous = hooked_package
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .replace(PackageHook {
                        package: agile,
                        completed_token,
                        canceled_token,
                        destroyed_token,
                    });
                if let Some(mut previous) = previous {
                    previous.detach();
                }
            }
            Err(error) => {
                log::debug!("share: cannot keep data package reference: {error}");
                if let Some(token) = completed_token {
                    let _ = data.RemoveShareCompleted(token);
                }
                if let Some(token) = canceled_token {
                    let _ = data.RemoveShareCanceled(token);
                }
                if let Some(token) = destroyed_token {
                    let _ = data.RemoveDestroyed(token);
                }
            }
        }
        Ok(())
    }

    fn show_on_ui(
        sheet: ShareSheet,
        files: Vec<AgileReference<IStorageItem>>,
        reply: Reply,
    ) -> Option<tokio::sync::oneshot::Receiver<()>> {
        if reply.is_answered() {
            return None;
        }
        if !DataTransferManager::IsSupported().unwrap_or(false) {
            reply.send(Err(ShareError::unavailable(
                "this system has no share sheet",
            )));
            return None;
        }
        if nsh_platform_windows::element_bounds(ROOT_ID).is_none()
            && nsh_platform_windows::presenting_window().is_none()
        {
            reply.send(Err(ShareError::unavailable(
                "this surface shows no share sheet",
            )));
            return None;
        }
        let hwnd = sheet
            .anchor
            .and_then(nsh_platform_windows::element_bounds)
            .and_then(|eb| top_visible(eb.window))
            .or_else(nsh_platform_windows::presenting_window);
        let Some(hwnd) = hwnd else {
            reply.send(Err(ShareError::failed(
                "share: the surface is in no visible window",
            )));
            return None;
        };
        let owner = reply.0.owner;
        let hwnd_raw = hwnd.0 as isize;
        // Drop evicted entries outside the `RefCell` borrow so WinRT handler
        // removal cannot re-enter `SHOWING`.
        let evicted: Vec<Showing> = SHOWING.with_borrow_mut(|showing| {
            let keys: Vec<_> = showing
                .iter()
                .filter(|(entry_owner, entry)| {
                    **entry_owner == owner || entry.hwnd == hwnd_raw || entry.reply.is_answered()
                })
                .map(|(entry_owner, _)| *entry_owner)
                .collect();
            keys.into_iter()
                .filter_map(|key| showing.remove(&key))
                .collect()
        });
        for entry in evicted {
            entry.reply.send(Ok(ShareOutcome::dismissed()));
            drop(entry);
        }

        let interop =
            match windows::core::factory::<DataTransferManager, IDataTransferManagerInterop>() {
                Ok(interop) => interop,
                Err(error) => {
                    reply.send(Err(ShareError::failed(format!(
                        "share: cannot access the share sheet: {error}"
                    ))));
                    return None;
                }
            };
        // SAFETY: `hwnd` is a visible top-level window returned by this surface.
        let dtm: DataTransferManager = match unsafe { interop.GetForWindow(hwnd) } {
            Ok(dtm) => dtm,
            Err(error) => {
                reply.send(Err(ShareError::failed(format!(
                    "share: cannot access the share sheet: {error}"
                ))));
                return None;
            }
        };

        let title = fallback_title(&sheet, window_title(hwnd).as_deref());
        let state = Arc::new(Mutex::new(WatchState::default()));
        let package = Arc::new(Mutex::new(None));
        let mut showing = Showing {
            hwnd: hwnd_raw,
            reply: reply.clone(),
            dtm,
            data_requested_token: None,
            target_chosen_token: None,
            package: Arc::clone(&package),
        };

        let data_requested = {
            let state = Arc::clone(&state);
            let reply = reply.clone();
            let package = Arc::clone(&package);
            showing.dtm.DataRequested(&TypedEventHandler::new(
                move |_, args: Ref<DataRequestedEventArgs>| {
                    let result = handle_data_requested(
                        args, &title, &sheet, &files, &state, &reply, &package,
                    );
                    if let Err(error) = &result {
                        reply.send(Err(ShareError::failed(format!(
                            "share: cannot prepare the share sheet: {error}"
                        ))));
                    }
                    result
                },
            ))
        };
        match data_requested {
            Ok(token) => showing.data_requested_token = Some(token),
            Err(error) => {
                drop(showing);
                reply.send(Err(ShareError::failed(format!(
                    "share: cannot prepare the share sheet: {error}"
                ))));
                return None;
            }
        }

        showing.target_chosen_token = {
            let state = Arc::clone(&state);
            showing
                .dtm
                .TargetApplicationChosen(&TypedEventHandler::new(
                    move |_, args: Ref<TargetApplicationChosenEventArgs>| {
                        let name = args
                            .as_ref()
                            .and_then(|args| args.ApplicationName().ok())
                            .map(|name| name.to_string_lossy());
                        state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .target_chosen(name.as_deref());
                        Ok(())
                    },
                ))
                .inspect_err(|error| {
                    log::debug!("share: cannot watch TargetApplicationChosen: {error}")
                })
                .ok()
        };

        let reply_id = reply.0.id;
        SHOWING.with_borrow_mut(|map| {
            map.insert(owner, showing);
        });
        // SAFETY: `hwnd` is a visible top-level window returned by this
        // surface, and no `SHOWING` borrow is held across this call.
        if let Err(error) = unsafe { interop.ShowShareUIForWindow(hwnd) } {
            detach_showing(owner, reply_id);
            reply.send(Err(ShareError::failed(format!(
                "share: cannot open the share sheet: {error}"
            ))));
            return None;
        }
        if reply.is_answered() {
            detach_showing(owner, reply_id);
            return None;
        }
        watch(hwnd_raw, state, reply)
    }

    fn watch(
        hwnd_raw: isize,
        state: Arc<Mutex<WatchState>>,
        reply: Reply,
    ) -> Option<tokio::sync::oneshot::Receiver<()>> {
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let spawned = std::thread::Builder::new()
            .name("nsh-share-watch".into())
            .spawn(move || {
                let hwnd = HWND(hwnd_raw as *mut c_void);
                loop {
                    std::thread::sleep(Duration::from_millis(WATCH_MS));
                    if reply.is_answered() {
                        let _ = done_tx.send(());
                        return;
                    }
                    // SAFETY: plain queries; a destroyed window returns false or null.
                    let (alive, foreground_is_owner) = unsafe {
                        (
                            IsWindow(Some(hwnd)).as_bool(),
                            GetForegroundWindow() == hwnd,
                        )
                    };
                    let outcome = state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .tick(alive, foreground_is_owner);
                    if let Some(outcome) = outcome {
                        reply.send(outcome);
                        let _ = done_tx.send(());
                        return;
                    }
                }
            });
        match spawned {
            Ok(_) => Some(done_rx),
            Err(error) => {
                log::warn!("share: cannot watch the share sheet: {error}");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_are_classified_as_web_or_application() {
        assert_eq!(classify_uri("http://example.com"), SharedUriKind::Web);
        assert_eq!(classify_uri("HTTPS://example.com/a"), SharedUriKind::Web);
        assert_eq!(
            classify_uri("mailto:a@example.com"),
            SharedUriKind::Application
        );
        assert_eq!(classify_uri("myapp://open/1"), SharedUriKind::Application);
        assert_eq!(
            classify_uri("httpish://example.com"),
            SharedUriKind::Application
        );
    }

    #[test]
    fn fallback_title_follows_priority_order() {
        let sheet = ShareSheet {
            title: Some("  Trip  ".into()),
            url: Some("https://example.com/trip".into()),
            files: vec![r"C:\tmp\trip.pdf".into()],
            ..Default::default()
        };
        assert_eq!(fallback_title(&sheet, Some("Window")), "Trip");

        let no_title = ShareSheet {
            title: Some("   ".into()),
            ..sheet.clone()
        };
        assert_eq!(fallback_title(&no_title, Some("  My App  ")), "My App");

        assert_eq!(fallback_title(&no_title, Some("  ")), "trip.pdf");

        let posix_file = ShareSheet {
            files: vec!["/tmp/report.txt".into()],
            url: Some("https://example.com/r".into()),
            ..Default::default()
        };
        assert_eq!(fallback_title(&posix_file, None), "report.txt");

        let url_only = ShareSheet {
            url: Some("https://example.com/page".into()),
            ..Default::default()
        };
        assert_eq!(fallback_title(&url_only, None), "example.com");

        let mailto = ShareSheet {
            url: Some("mailto:user@example.com".into()),
            ..Default::default()
        };
        assert_eq!(fallback_title(&mailto, None), "mailto:user@example.com");

        let drive_root = ShareSheet {
            files: vec![r"C:\".into()],
            ..Default::default()
        };
        assert_eq!(fallback_title(&drive_root, None), "Share");
    }

    #[test]
    fn storage_paths_strip_verbatim_prefixes_and_flip_slashes() {
        assert_eq!(
            storage_path("C:/Users/me/photo.png"),
            r"C:\Users\me\photo.png"
        );
        assert_eq!(
            storage_path(r"\\?\C:\Users\me\photo.png"),
            r"C:\Users\me\photo.png"
        );
        assert_eq!(
            storage_path(r"\\?\C:/Users/me/photo.png"),
            r"C:\Users\me\photo.png"
        );
        assert_eq!(
            storage_path(r"\\?\UNC\server\share\doc.txt"),
            r"\\server\share\doc.txt"
        );
        assert_eq!(
            storage_path(r"\\?\Volume{1234}\doc.txt"),
            r"\\?\Volume{1234}\doc.txt"
        );
    }

    #[test]
    fn target_name_prefers_chosen_display_name_over_aumid() {
        assert_eq!(
            target_name(Some("  Mail  "), Some("Microsoft.Mail")),
            Some("Mail".into())
        );
        assert_eq!(
            target_name(Some("   "), Some("  Microsoft.Mail  ")),
            Some("Microsoft.Mail".into())
        );
        assert_eq!(target_name(None, Some("")), None);
        assert_eq!(target_name(None, None), None);
    }

    #[test]
    fn watch_state_fails_when_data_is_never_requested() {
        let mut state = WatchState::default();
        for _ in 0..REQUEST_WAIT - 1 {
            assert_eq!(state.tick(true, true), None);
        }
        let error = state.tick(true, true).unwrap().unwrap_err();
        assert_eq!(error.code, None);
        assert_eq!(error.message, "share: the share sheet did not open");
    }

    #[test]
    fn watch_state_completion_and_cancellation_report_exact_outcomes() {
        let mut state = WatchState::default();
        state.target_chosen(Some("Outlook"));
        assert_eq!(
            state.share_completed(Some("Microsoft.Outlook")),
            Ok(ShareOutcome::shared(Some("Outlook".into())))
        );
        assert_eq!(state.share_canceled(), Ok(ShareOutcome::dismissed()));

        let bare = WatchState::default();
        assert_eq!(
            bare.share_completed(Some("Contoso.App")),
            Ok(ShareOutcome::shared(Some("Contoso.App".into())))
        );
    }

    #[test]
    fn watch_state_destroyed_waits_for_grace_tick() {
        let mut state = WatchState::default();
        state.target_chosen(Some("Notes"));
        state.destroyed();
        // A second Destroyed does not reset the grace period.
        state.destroyed();
        assert_eq!(DESTROYED_GRACE, 1);
        assert_eq!(
            state.tick(true, false),
            Some(Ok(ShareOutcome::shared(Some("Notes".into()))))
        );

        let mut cancelled = WatchState::default();
        cancelled.destroyed();
        assert_eq!(
            cancelled.tick(true, true),
            Some(Ok(ShareOutcome::dismissed()))
        );
    }

    #[test]
    fn watch_state_settles_on_window_close_return_stay_or_timeout() {
        let mut closed = WatchState::default();
        assert_eq!(
            closed.tick(false, false),
            Some(Ok(ShareOutcome::dismissed()))
        );

        let mut returned = WatchState::default();
        returned.mark_data_requested();
        assert_eq!(returned.tick(true, false), None);
        for _ in 0..BACK - 1 {
            assert_eq!(returned.tick(true, true), None);
        }
        assert_eq!(
            returned.tick(true, true),
            Some(Ok(ShareOutcome::dismissed()))
        );

        let mut stayed = WatchState::default();
        stayed.mark_data_requested();
        stayed.target_chosen(Some("Copy link"));
        for _ in 0..STAYED - 1 {
            assert_eq!(stayed.tick(true, true), None);
        }
        assert_eq!(
            stayed.tick(true, true),
            Some(Ok(ShareOutcome::shared(Some("Copy link".into()))))
        );

        let mut away = WatchState::default();
        away.mark_data_requested();
        away.target_chosen(Some("Mail"));
        for _ in 0..GIVE_UP - 1 {
            assert_eq!(away.tick(true, false), None);
        }
        assert_eq!(
            away.tick(true, false),
            Some(Ok(ShareOutcome::shared(Some("Mail".into()))))
        );

        let mut away_without_target = WatchState::default();
        away_without_target.mark_data_requested();
        for _ in 0..GIVE_UP - 1 {
            assert_eq!(away_without_target.tick(true, false), None);
        }
        assert_eq!(
            away_without_target.tick(true, false),
            Some(Ok(ShareOutcome::dismissed()))
        );
    }
}
