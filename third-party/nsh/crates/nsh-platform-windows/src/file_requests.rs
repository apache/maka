//! Local paths ([`nsh_core::file_dialog`]): the shell's file dialogs
//! (`IFileOpenDialog`, with `FOS_PICKFOLDERS` for folders, and
//! `IFileSaveDialog`) owned by the surface's window, opening a file in its
//! app (`ShellExecuteW`), showing it selected in File Explorer
//! (`SHOpenFolderAndSelectItems`) and the Recycle Bin (`IFileOperation`
//! with `FOFX_RECYCLEONDELETE`). Each request runs on a thread of its own
//! (a single-threaded COM apartment), so the surface's message loop never
//! waits in it, and answers as a root `FileRequest` event.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

use nsh_core::{
    EventKind, EventPayload, ROOT_ID,
    file_dialog::{FileFilter, FileRequest, OpenDialog, SaveDialog},
    picker::{FilePickRequest, read_picked_files},
};
use windows::{
    Win32::{
        Foundation::{
            E_FAIL, E_INVALIDARG, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND,
            ERROR_FILENAME_EXCED_RANGE, ERROR_SUCCESS, HWND, MAX_PATH, SetLastError,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize,
        },
        UI::{
            Shell::{
                Common::COMDLG_FILTERSPEC, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI,
                FOF_SILENT, FOFX_RECYCLEONDELETE, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST,
                FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, FileOperation,
                FileSaveDialog, IFileDialog, IFileOpenDialog, IFileOperation, IFileSaveDialog,
                ILCreateFromPathW, ILFree, IShellItem, SHCreateItemFromParsingName,
                SHOpenFolderAndSelectItems, SIGDN_FILESYSPATH, ShellExecuteW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{HRESULT, HSTRING, PCWSTR, w},
};

use crate::surface::Surface;

/// The window that owns modal file/folder dialogs: the focused app window,
/// else any open app window, else the host window (for embedded views).
pub(crate) fn dialog_owner(surface: &Surface) -> HWND {
    crate::app_window::focused_hwnd(surface)
        .or_else(|| crate::app_window::hwnds(surface).into_iter().next())
        .unwrap_or_else(|| surface.hwnd())
}

/// Carries out request `id`.
pub(crate) fn request(surface: &Rc<Surface>, id: u32, request: &FileRequest) {
    let mut control = None;
    surface.control(|c| control = Some(c.clone()));
    let Some(control) = control else { return };
    // A window handle is an address the other thread only hands to the
    // dialog as its owner (null when no window of the surface is visible).
    let owner = crate::presenting::window_for(surface).map_or(0, |h| h.0 as isize);
    let request = request.clone();
    let spawned = std::thread::Builder::new()
        .name("nsh-paths".into())
        .spawn(move || {
            let answer = with_com(|| answer(id, HWND(owner as *mut _), &request))
                .unwrap_or_else(|e| EventPayload::file_failed(id, e.message()));
            control.dispatch_event(ROOT_ID, EventKind::FileRequest, answer);
        });
    if let Err(e) = spawned {
        log::warn!("cannot carry out a file request: {e}");
    }
}

/// Opens a host folder chooser on the same STA path as UI file requests.
pub(crate) fn choose_directory(
    surface: &Surface,
    done: impl FnOnce(Result<Option<PathBuf>, String>) + Send + 'static,
) {
    let owner = dialog_owner(surface).0 as isize;
    let ui = crate::window::UiThread::current();
    // Transfer the callback only after spawning, so a spawn failure is answerable.
    type Done = Box<dyn FnOnce(Result<Option<PathBuf>, String>) + Send>;
    let (send, recv) = std::sync::mpsc::sync_channel::<Done>(1);
    let spawned = std::thread::Builder::new()
        .name("nsh-folder".into())
        .spawn(move || {
            let Ok(done) = recv.recv() else { return };
            let mut dialog = OpenDialog::default();
            dialog.kind = nsh_core::file_dialog::OpenDialogKind::Folders;
            let result = with_com(|| pick_paths(HWND(owner as *mut _), &dialog))
                .and_then(|paths| paths)
                .map(|paths| paths.into_iter().next())
                .map_err(|error| error.to_string());
            ui.invoke(move || done(result));
        });
    match spawned {
        Ok(_) => {
            if let Err(error) = send.send(Box::new(done)) {
                (error.0)(Err("the folder chooser worker stopped".into()));
            }
        }
        Err(error) => done(Err(error.to_string())),
    }
}

/// Runs `f` in a single-threaded COM apartment of this thread.
pub(crate) fn with_com<T>(f: impl FnOnce() -> T) -> windows::core::Result<T> {
    // Dialogs open on it.
    let _cover = crate::headless::cover_thread();
    // SAFETY: COM is initialized for this thread and uninitialized after
    // `f`, which released every interface it made.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = f();
        CoUninitialize();
        Ok(result)
    }
}

fn answer(id: u32, owner: HWND, request: &FileRequest) -> EventPayload {
    let result = match request {
        FileRequest::OpenDialog(dialog) => pick_paths(owner, dialog),
        FileRequest::SaveDialog(dialog) => {
            save_file(owner, dialog).map(|p| p.into_iter().collect())
        }
        FileRequest::OpenPath(path) => open(path).map(|()| Vec::new()),
        FileRequest::RevealPath(path) => reveal(path).map(|()| Vec::new()),
        FileRequest::MoveToTrash(path) => trash(path).map(|()| Vec::new()),
        other => {
            log::debug!("windows: file request {other:?} is not supported");
            return EventPayload::file_failed(id, "not supported");
        }
    };
    match result {
        Ok(paths) => EventPayload::file_answer(id, paths),
        Err(e) => {
            if matches!(
                request,
                FileRequest::OpenDialog(_) | FileRequest::SaveDialog(_)
            ) {
                log::warn!("the file dialog failed: {e}");
            }
            EventPayload::file_failed(id, e.message())
        }
    }
}

fn shell_path(path: &Path) -> windows::core::Result<HSTRING> {
    use std::os::windows::ffi::OsStrExt;

    let mut units: Vec<_> = path.as_os_str().encode_wide().collect();
    let plain = normalize_shell_path(&mut units).ok_or_else(|| {
        windows::core::Error::new(E_INVALIDARG, "no equivalent Windows shell path")
    })?;
    Ok(HSTRING::from_wide(plain))
}

fn normalize_shell_path(path: &mut [u16]) -> Option<&[u16]> {
    const BACKSLASH: u16 = b'\\' as u16;
    const SLASH: u16 = b'/' as u16;
    const QUESTION: u16 = b'?' as u16;
    const DOT: u16 = b'.' as u16;

    // Folding separators first could turn a UNC spelling into a device path
    // or change a literal slash in a verbatim name.
    let rest = match path {
        [BACKSLASH, BACKSLASH, QUESTION, BACKSLASH, rest @ ..] => rest,
        [
            BACKSLASH | SLASH,
            BACKSLASH | SLASH,
            QUESTION | DOT,
            BACKSLASH | SLASH,
            ..,
        ] => {
            return None;
        }
        _ => {
            for unit in &mut *path {
                if *unit == SLASH {
                    *unit = BACKSLASH;
                }
            }
            return Some(path);
        }
    };

    let eq_ascii = |units: &[u16], name: &str| {
        units.len() == name.len()
            && units
                .iter()
                .zip(name.bytes())
                .all(|(&u, b)| u8::try_from(u).is_ok_and(|c| c.eq_ignore_ascii_case(&b)))
    };
    // Only strip a verbatim prefix when plain Win32 parsing preserves the target.
    let (plain, tail) = if rest.len() >= 4 && rest[3] == BACKSLASH && eq_ascii(&rest[..3], "UNC") {
        rest[2] = BACKSLASH;
        let tail = &rest[4..];
        if tail
            .split(|&u| u == BACKSLASH)
            .nth(1)
            .is_none_or(<[u16]>::is_empty)
        {
            return None;
        }
        (&rest[2..], tail)
    } else if rest.len() >= 3
        && u8::try_from(rest[0]).is_ok_and(|c| c.is_ascii_alphabetic())
        && rest[1] == b':' as u16
        && rest[2] == BACKSLASH
    {
        (&rest[..], &rest[3..])
    } else {
        return None;
    };
    if plain.len() >= MAX_PATH as usize {
        return None;
    }
    let tail = tail.strip_suffix(&[BACKSLASH]).unwrap_or(tail);
    if !tail.is_empty() {
        for part in tail.split(|&u| u == BACKSLASH) {
            if part.is_empty()
                || part.contains(&SLASH)
                || part.ends_with(&[DOT])
                || part.ends_with(&[b' ' as u16])
            {
                return None;
            }
            let stem = part.split(|&u| u == DOT).next().unwrap();
            let stem = &stem[..stem
                .iter()
                .rposition(|&u| u != b' ' as u16)
                .map_or(0, |i| i + 1)];
            if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"]
                .iter()
                .any(|name| eq_ascii(stem, name))
                || (stem.len() == 4
                    && (eq_ascii(&stem[..3], "COM") || eq_ascii(&stem[..3], "LPT"))
                    && matches!(stem[3], 0x31..=0x39 | 0xB9 | 0xB2 | 0xB3))
            {
                return None;
            }
        }
    }
    Some(plain)
}

fn item(path: &Path) -> windows::core::Result<IShellItem> {
    let target = shell_path(path)?;
    // SAFETY: a NUL-terminated path that outlives the call.
    unsafe { SHCreateItemFromParsingName(&target, None) }
}

fn item_path(item: &IShellItem) -> windows::core::Result<Option<PathBuf>> {
    // SAFETY: the name the shell allocated is freed once copied.
    unsafe {
        let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = name.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(name.0 as *const _));
        Ok(path)
    }
}

/// Sets what the open and save dialogs share.
fn configure(
    dialog: &IFileDialog,
    title: Option<&str>,
    button_label: Option<&str>,
    directory: Option<&PathBuf>,
    filters: &[FileFilter],
) -> windows::core::Result<()> {
    // SAFETY: COM calls on a dialog of this thread; the strings outlive
    // the calls that read them (the dialog copies them).
    unsafe {
        if let Some(title) = title {
            dialog.SetTitle(&HSTRING::from(title))?;
        }
        if let Some(label) = button_label {
            dialog.SetOkButtonLabel(&HSTRING::from(label))?;
        }
        if let Some(folder) = directory.and_then(|d| item(d).ok()) {
            dialog.SetFolder(&folder)?;
        }
        if !filters.is_empty() {
            // Each filter as the shell's dialogs show them:
            // `Markdown (*.md;*.markdown)`.
            let strings: Vec<(HSTRING, HSTRING)> = filters
                .iter()
                .map(|filter| {
                    let pattern = filter
                        .extensions
                        .iter()
                        .map(|e| format!("*.{e}"))
                        .collect::<Vec<_>>()
                        .join(";");
                    let name = format!("{} ({pattern})", filter.name);
                    (HSTRING::from(name), HSTRING::from(pattern))
                })
                .collect();
            let specs: Vec<COMDLG_FILTERSPEC> = strings
                .iter()
                .map(|(name, pattern)| COMDLG_FILTERSPEC {
                    pszName: PCWSTR(name.as_ptr()),
                    pszSpec: PCWSTR(pattern.as_ptr()),
                })
                .collect();
            dialog.SetFileTypes(&specs)?;
            if let Some(extension) = filters[0].extensions.first() {
                dialog.SetDefaultExtension(&HSTRING::from(extension.as_str()))?;
            }
        }
    }
    Ok(())
}

/// Shows `dialog` owned by `owner`: whether the user confirmed it (`false`
/// when cancelled).
///
/// # Safety
///
/// `dialog` belongs to this thread's COM apartment.
unsafe fn show(dialog: &IFileDialog, owner: HWND) -> windows::core::Result<bool> {
    let owner = (!owner.is_invalid()).then_some(owner);
    // SAFETY: as the caller promises.
    match unsafe { dialog.Show(owner) } {
        Ok(()) => Ok(true),
        Err(e) if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => Ok(false),
        Err(e) => Err(e),
    }
}

/// `Picker.pickFiles`: the shell's open dialog for `request`, on a thread
/// of its own as every request's; the files picked are read there and answer pick `id` as a
/// root `Pick` event.
pub(crate) fn pick_files(surface: &Rc<Surface>, id: u32, request: &FilePickRequest) {
    let mut control = None;
    surface.control(|c| control = Some(c.clone()));
    let Some(control) = control else { return };
    // A window handle is an address the other thread only hands to the
    // dialog as its owner (null when no window of the surface is visible).
    let owner = crate::presenting::window_for(surface).map_or(0, |h| h.0 as isize);
    let request = request.clone();
    let spawned = std::thread::Builder::new()
        .name("nsh-picker".into())
        .spawn(move || {
            let paths = with_com(|| pick_paths(HWND(owner as *mut _), &request.dialog()))
                .and_then(|paths| paths)
                .unwrap_or_else(|e| {
                    log::warn!("the file dialog failed: {e}");
                    Vec::new()
                });
            let files = read_picked_files(&paths, &request);
            control.dispatch_event(ROOT_ID, EventKind::Pick, EventPayload::Picked { id, files });
        });
    if let Err(e) = spawned {
        log::warn!("cannot show the file dialog: {e}");
    }
}

/// The paths picked in the dialog; none when it was cancelled. The
/// shell's dialog picks files or folders, not both: files and folders pick
/// files.
fn pick_paths(owner: HWND, request: &OpenDialog) -> windows::core::Result<Vec<PathBuf>> {
    // SAFETY: COM calls on a dialog this thread owns until it returns.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        let mut options = dialog.GetOptions()? | FOS_FORCEFILESYSTEM;
        let folders = request.kind == nsh_core::file_dialog::OpenDialogKind::Folders;
        options |= if folders {
            FOS_PICKFOLDERS
        } else {
            FOS_FILEMUSTEXIST
        };
        if request.multiple {
            options |= FOS_ALLOWMULTISELECT;
        }
        dialog.SetOptions(options)?;
        let filters: &[FileFilter] = if folders { &[] } else { &request.filters };
        configure(
            &dialog,
            request.title.as_deref(),
            request.button_label.as_deref(),
            request.directory.as_ref(),
            filters,
        )?;
        if !show(&dialog, owner)? {
            return Ok(Vec::new());
        }
        let items = dialog.GetResults()?;
        let mut paths = Vec::new();
        for i in 0..items.GetCount()? {
            paths.extend(item_path(&items.GetItemAt(i)?)?);
        }
        Ok(paths)
    }
}

/// The path chosen in the dialog; none when it was cancelled.
fn save_file(owner: HWND, request: &SaveDialog) -> windows::core::Result<Option<PathBuf>> {
    // SAFETY: COM calls on a dialog this thread owns until it returns; the
    // name outlives the call that reads it.
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_FORCEFILESYSTEM)?;
        if let Some(name) = &request.file_name {
            dialog.SetFileName(&HSTRING::from(name.as_str()))?;
        }
        configure(
            &dialog,
            request.title.as_deref(),
            request.button_label.as_deref(),
            request.directory.as_ref(),
            &request.filters,
        )?;
        if !show(&dialog, owner)? {
            return Ok(None);
        }
        item_path(&dialog.GetResult()?)
    }
}

/// Opens `path` with its default app (its `open` verb).
fn open(path: &Path) -> windows::core::Result<()> {
    let target = shell_path(path)?;
    // SAFETY: plain call with valid NUL-terminated strings.
    let instance = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &target,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    shell_execute_result(instance.0 as isize)
}

fn shell_execute_result(code: isize) -> windows::core::Result<()> {
    use windows::Win32::Foundation::{
        E_FAIL, E_OUTOFMEMORY, ERROR_DLL_NOT_FOUND, ERROR_NO_ASSOCIATION, ERROR_SHARING_VIOLATION,
    };

    // ShellExecuteW returns a value above 32 on success. Some SE_ERR_*
    // values differ from their Win32 error codes.
    let hr = match code {
        33.. => return Ok(()),
        0 => E_OUTOFMEMORY,
        2 | 3 | 5 | 8 | 11 => HRESULT::from_win32(code as u32),
        26 => HRESULT::from_win32(ERROR_SHARING_VIOLATION.0),
        31 => HRESULT::from_win32(ERROR_NO_ASSOCIATION.0),
        32 => HRESULT::from_win32(ERROR_DLL_NOT_FOUND.0),
        _ => {
            return Err(windows::core::Error::new(
                E_FAIL,
                format!("ShellExecuteW failed with code {code}"),
            ));
        }
    };
    Err(windows::core::Error::from_hresult(hr))
}

/// Maps a failed `ILCreateFromPathW` call when `GetLastError()` may still be 0.
fn il_create_error(err: windows::core::Error, path: &Path) -> windows::core::Error {
    if err.code().is_err() {
        return err;
    }
    match path.try_exists() {
        Ok(false) => {
            windows::core::Error::from_hresult(HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0))
        }
        Err(io_err) => io_err
            .raw_os_error()
            .map(|code| windows::core::Error::from_hresult(HRESULT::from_win32(code as u32)))
            .unwrap_or_else(|| {
                windows::core::Error::new(E_FAIL, "cannot resolve path for File Explorer")
            }),
        Ok(true) => windows::core::Error::new(E_FAIL, "cannot resolve path for File Explorer"),
    }
}

/// Shows `path` selected in File Explorer.
fn reveal(path: &Path) -> windows::core::Result<()> {
    let target = shell_path(path)?;
    if target.len() >= MAX_PATH as usize {
        return Err(windows::core::Error::from_hresult(HRESULT::from_win32(
            ERROR_FILENAME_EXCED_RANGE.0,
        )));
    }
    // SAFETY: the ID list made of a NUL-terminated path is freed after the
    // call that reads it; with no items, the shell selects the item the
    // list names.
    unsafe {
        SetLastError(ERROR_SUCCESS);
        let list = ILCreateFromPathW(&target);
        if list.is_null() {
            return Err(il_create_error(windows::core::Error::from_thread(), path));
        }
        let shown = SHOpenFolderAndSelectItems(list, None, 0);
        ILFree(Some(list));
        shown
    }
}

/// Moves `path` to the Recycle Bin, without asking or showing progress.
fn trash(path: &Path) -> windows::core::Result<()> {
    // SAFETY: COM calls on an operation this thread owns.
    unsafe {
        let operation: IFileOperation =
            CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        operation.SetOperationFlags(
            FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOFX_RECYCLEONDELETE,
        )?;
        operation.DeleteItem(&item(path)?, None)?;
        operation.PerformOperations()?;
        if operation.GetAnyOperationsAborted()?.as_bool() {
            return Err(windows::core::Error::new(
                windows::Win32::Foundation::E_ABORT,
                "moving to the Recycle Bin was cancelled",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::{
        E_OUTOFMEMORY, ERROR_ACCESS_DENIED, ERROR_DLL_NOT_FOUND, ERROR_NO_ASSOCIATION,
    };

    use super::*;

    #[test]
    fn shell_execute_reports_its_own_result() {
        let error = |code| shell_execute_result(code).unwrap_err().code();
        assert_eq!(error(0), E_OUTOFMEMORY);
        assert_eq!(error(2), HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0));
        assert_eq!(error(5), HRESULT::from_win32(ERROR_ACCESS_DENIED.0));
        assert_eq!(error(31), HRESULT::from_win32(ERROR_NO_ASSOCIATION.0));
        assert_eq!(error(32), HRESULT::from_win32(ERROR_DLL_NOT_FOUND.0));
        let unknown = shell_execute_result(17).unwrap_err();
        assert_eq!(unknown.code(), E_FAIL);
        assert!(unknown.message().contains("17"));
        assert!(shell_execute_result(33).is_ok());
    }

    #[test]
    fn shell_paths_use_plain_drive_and_unc_names() {
        for (source, expected) in [
            ("C:/dir/demo.txt", r"C:\dir\demo.txt"),
            ("//server/share/demo.txt", r"\\server\share\demo.txt"),
            (r"\\?\C:\", r"C:\"),
            (r"\\?\C:\dir\demo.txt", r"C:\dir\demo.txt"),
            (r"\\?\UNC\server\share\", r"\\server\share\"),
            (r"\\?\unc\server\share\demo.txt", r"\\server\share\demo.txt"),
        ] {
            assert_eq!(shell_path(Path::new(source)).unwrap(), expected);
        }
    }

    #[test]
    fn shell_paths_reject_devices_and_non_equivalent_verbatim_names() {
        for path in [
            r"\\.\pipe\demo",
            "//./pipe/demo",
            r"\/.\pipe/demo",
            r"\\./pipe/demo",
            "//?/C:/dir/demo",
            r"/\?\C:\dir\demo",
            r"\\?/C:\dir\demo",
            r"\\?\C:\dir/leaf",
            r"\\?\C:\dir/",
            r"\\?\C:/dir",
            r"\\?\C:",
            r"\\?\C:\dir\..",
            r"\\?\C:\.\file",
            r"\\?\C:\dir\\file",
            r"\\?\C:\dir\file.",
            r"\\?\C:\file ",
            r"\\?\C:\NUL.txt",
            r"\\?\C:\COM1",
            r"\\?\C:\com¹.txt",
            r"\\?\UNC\server",
            r"\\?\UNC\server\share\dir/file",
            r"\\?\Volume{123}\file",
        ] {
            assert_eq!(
                shell_path(Path::new(path)).unwrap_err().code(),
                E_INVALIDARG,
                "{path}"
            );
        }
        let long = format!(r"C:\{}", "a".repeat(MAX_PATH as usize));
        assert_eq!(
            reveal(Path::new(&long)).unwrap_err().code(),
            HRESULT::from_win32(ERROR_FILENAME_EXCED_RANGE.0)
        );
        assert_eq!(
            shell_path(Path::new(&format!(r"\\?\{long}")))
                .unwrap_err()
                .code(),
            E_INVALIDARG
        );
    }

    #[test]
    fn shell_items_accept_canonical_and_forward_slash_paths() {
        let file = std::env::current_exe().unwrap();
        let canonical = std::fs::canonicalize(&file).unwrap();
        let forward = PathBuf::from(
            shell_path(&canonical)
                .unwrap()
                .to_string()
                .replace('\\', "/"),
        );
        with_com(|| {
            for path in [canonical, forward] {
                let target = shell_path(&path).unwrap();
                // SAFETY: the path lives through the call. Free the returned PIDL once.
                unsafe {
                    let list = ILCreateFromPathW(&target);
                    assert!(!list.is_null(), "{path:?}");
                    ILFree(Some(list));
                }
                let resolved = item_path(&item(&path).unwrap()).unwrap().unwrap();
                assert_eq!(
                    std::fs::canonicalize(resolved).unwrap(),
                    std::fs::canonicalize(&file).unwrap()
                );
            }
        })
        .unwrap();
    }

    #[test]
    fn reveal_missing_path_and_zero_last_error_mapping_return_failing_hresults() {
        use windows::Win32::Foundation::S_OK;

        struct UniqueDir(PathBuf);
        impl UniqueDir {
            fn create(prefix: &str) -> Self {
                let base = std::env::temp_dir();
                let pid = std::process::id();
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos());
                for attempt in 0..1000u32 {
                    let path = base.join(format!("{prefix}-{pid}-{nanos}-{attempt}"));
                    match std::fs::create_dir(&path) {
                        Ok(()) => return Self(path),
                        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                        Err(err) => panic!("failed to create unique temp dir {path:?}: {err}"),
                    }
                }
                panic!("exhausted unique temp dir attempts under {base:?}");
            }
        }
        impl Drop for UniqueDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir(&self.0);
            }
        }

        let dir = UniqueDir::create("nsh-reveal-test");
        let missing = dir.0.join("missing.txt");

        let missing_err = with_com(|| reveal(&missing)).unwrap().unwrap_err();
        assert!(
            missing_err.code().is_err(),
            "revealing a missing path must return a failing HRESULT, got {missing_err:?}"
        );

        assert_eq!(
            il_create_error(windows::core::Error::from_hresult(S_OK), &missing).code(),
            HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0)
        );
        assert_eq!(
            il_create_error(windows::core::Error::from_hresult(S_OK), &dir.0).code(),
            E_FAIL
        );
        let denied = HRESULT::from_win32(ERROR_ACCESS_DENIED.0);
        assert_eq!(
            il_create_error(windows::core::Error::from_hresult(denied), &missing).code(),
            denied
        );
    }
}
