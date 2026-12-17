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
            E_FAIL, E_OUTOFMEMORY, ERROR_ACCESS_DENIED, ERROR_BAD_FORMAT, ERROR_CANCELLED,
            ERROR_DLL_NOT_FOUND, ERROR_FILE_NOT_FOUND, ERROR_NO_ASSOCIATION,
            ERROR_NOT_ENOUGH_MEMORY, ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION, HWND,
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
            let result = with_com(|| pick_paths(HWND(owner as *mut _), &OpenDialog::folders()))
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
            pick_save_path(owner, dialog).map(|p| p.into_iter().collect())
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

/// Normalizes `path` for Win32 shell APIs (`ShellExecuteW`, `ILCreateFromPathW`,
/// `SHCreateItemFromParsingName`), which reject `\\?\` verbatim prefixes and
/// forward slashes.
fn shell_path(path: &Path) -> HSTRING {
    use std::os::windows::ffi::OsStrExt;

    const BACKSLASH: u16 = b'\\' as u16;
    const SLASH: u16 = b'/' as u16;
    const QUESTION: u16 = b'?' as u16;
    const DOT: u16 = b'.' as u16;
    const COLON: u16 = b':' as u16;

    let units: Vec<u16> = path.as_os_str().encode_wide().collect();

    // Verbatim UNC: `\\?\UNC\server\share...` -> `\\server\share...`
    if units.len() >= 8
        && units[0] == BACKSLASH
        && units[1] == BACKSLASH
        && units[2] == QUESTION
        && units[3] == BACKSLASH
        && matches!(units[4], 0x55 | 0x75)
        && matches!(units[5], 0x4E | 0x6E)
        && matches!(units[6], 0x43 | 0x63)
        && units[7] == BACKSLASH
    {
        let mut out = Vec::with_capacity(units.len() - 6);
        out.push(BACKSLASH);
        out.push(BACKSLASH);
        out.extend(
            units[8..]
                .iter()
                .map(|&u| if u == SLASH { BACKSLASH } else { u }),
        );
        return HSTRING::from_wide(&out);
    }

    // Verbatim disk: `\\?\C:\...` or `\\?\C:` -> `C:\...` or `C:`
    if units.len() >= 6
        && units[0] == BACKSLASH
        && units[1] == BACKSLASH
        && units[2] == QUESTION
        && units[3] == BACKSLASH
        && u8::try_from(units[4]).is_ok_and(|b| b.is_ascii_alphabetic())
        && units[5] == COLON
        && (units.len() == 6 || units[6] == BACKSLASH)
    {
        let normalized: Vec<u16> = units[4..]
            .iter()
            .map(|&u| if u == SLASH { BACKSLASH } else { u })
            .collect();
        return HSTRING::from_wide(&normalized);
    }

    // Leave other verbatim (`\\?\Volume{...}\...`) or Win32 device (`\\.\...`) paths untouched.
    if units.len() >= 4
        && units[0] == BACKSLASH
        && units[1] == BACKSLASH
        && (units[2] == QUESTION || units[2] == DOT)
        && units[3] == BACKSLASH
    {
        return HSTRING::from_wide(&units);
    }

    let normalized: Vec<u16> = units
        .into_iter()
        .map(|u| if u == SLASH { BACKSLASH } else { u })
        .collect();
    HSTRING::from_wide(&normalized)
}

/// Maps a failing `ShellExecuteW` return code (`<= 32`) to a non-OK `Error`.
fn shell_execute_error(code: usize) -> windows::core::Error {
    let win32 = match code {
        0 => return windows::core::Error::from_hresult(E_OUTOFMEMORY),
        2 => Some(ERROR_FILE_NOT_FOUND),
        3 => Some(ERROR_PATH_NOT_FOUND),
        5 => Some(ERROR_ACCESS_DENIED),
        8 => Some(ERROR_NOT_ENOUGH_MEMORY),
        11 => Some(ERROR_BAD_FORMAT),
        26 => Some(ERROR_SHARING_VIOLATION),
        31 => Some(ERROR_NO_ASSOCIATION),
        32 => Some(ERROR_DLL_NOT_FOUND),
        _ => None,
    };
    if let Some(err) = win32 {
        return windows::core::Error::from_hresult(HRESULT::from_win32(err.0));
    }
    let thread = windows::core::Error::from_thread();
    if thread.code().is_err() {
        thread
    } else {
        windows::core::Error::new(E_FAIL, format!("ShellExecuteW failed with code {code}"))
    }
}

fn item(path: &Path) -> windows::core::Result<IShellItem> {
    let target = shell_path(path);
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

/// `Picker.pickFiles`: the shell's open dialog for `request`, on a thread of
/// its own as every request's; the files picked are read there and answer
/// pick `id` as a root `Pick` event.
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
        let folders = !request.picks_files();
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
fn pick_save_path(owner: HWND, request: &SaveDialog) -> windows::core::Result<Option<PathBuf>> {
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
    let target = shell_path(path);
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
    // Above 32 is success; the rest are error codes.
    let code = instance.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(shell_execute_error(code.max(0) as usize))
    }
}

/// Shows `path` selected in File Explorer.
fn reveal(path: &Path) -> windows::core::Result<()> {
    let target = shell_path(path);
    // SAFETY: the ID list made of a NUL-terminated path is freed after the
    // call that reads it; with no items, the shell selects the item the
    // list names.
    unsafe {
        let list = ILCreateFromPathW(&target);
        if list.is_null() {
            let err = windows::core::Error::from_thread();
            if err.code().is_err() {
                return Err(err);
            }
            let fallback = if path.exists() {
                windows::core::Error::new(E_FAIL, "cannot resolve path for File Explorer")
            } else {
                windows::core::Error::from_hresult(HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0))
            };
            return Err(fallback);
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
    use super::*;

    #[test]
    fn shell_path_normalizes_verbatim_and_forward_slash_paths() {
        assert_eq!(
            shell_path(Path::new(r"C:/Users/alice/demo.txt")).to_string_lossy(),
            r"C:\Users\alice\demo.txt"
        );
        assert_eq!(
            shell_path(Path::new("//server/share/dir/demo.txt")).to_string_lossy(),
            r"\\server\share\dir\demo.txt"
        );
        assert_eq!(
            shell_path(Path::new(r"\\?\C:\Users\alice\demo.txt")).to_string_lossy(),
            r"C:\Users\alice\demo.txt"
        );
        assert_eq!(
            shell_path(Path::new(r"\\?\C:\Users\alice/demo.txt")).to_string_lossy(),
            r"C:\Users\alice\demo.txt"
        );
        assert_eq!(shell_path(Path::new(r"\\?\C:")).to_string_lossy(), r"C:");
        assert_eq!(
            shell_path(Path::new(r"\\?\UNC\server\share\dir\demo.txt")).to_string_lossy(),
            r"\\server\share\dir\demo.txt"
        );
        assert_eq!(
            shell_path(Path::new(r"\\?\UNC\server\share\dir/demo.txt")).to_string_lossy(),
            r"\\server\share\dir\demo.txt"
        );
        assert_eq!(
            shell_path(Path::new(r"\\?\unc\server\share\demo.txt")).to_string_lossy(),
            r"\\server\share\demo.txt"
        );
        assert_eq!(
            shell_path(Path::new(
                r"\\?\Volume{00000000-0000-0000-0000-000000000000}\a.txt"
            ))
            .to_string_lossy(),
            r"\\?\Volume{00000000-0000-0000-0000-000000000000}\a.txt"
        );
        assert_eq!(
            shell_path(Path::new(r"\\.\pipe\maka")).to_string_lossy(),
            r"\\.\pipe\maka"
        );
    }

    #[test]
    fn shell_execute_error_maps_known_codes_to_failing_hresults() {
        assert_eq!(
            shell_execute_error(2).code(),
            HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0)
        );
        assert_eq!(
            shell_execute_error(3).code(),
            HRESULT::from_win32(ERROR_PATH_NOT_FOUND.0)
        );
        assert_eq!(
            shell_execute_error(5).code(),
            HRESULT::from_win32(ERROR_ACCESS_DENIED.0)
        );
        assert_eq!(
            shell_execute_error(31).code(),
            HRESULT::from_win32(ERROR_NO_ASSOCIATION.0)
        );
        assert_eq!(shell_execute_error(0).code(), E_OUTOFMEMORY);
        assert!(shell_execute_error(29).code().is_err());
    }

    #[test]
    fn shell_apis_accept_normalized_forward_slash_and_verbatim_paths() {
        let dir =
            std::env::temp_dir().join(format!("nsh_file_requests_probe_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.txt");
        std::fs::write(&file, b"ok").unwrap();

        let canonical = std::fs::canonicalize(&file).unwrap();
        let canonical_str = canonical.to_string_lossy();
        let stripped = if let Some(rest) = canonical_str.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else {
            canonical_str
                .strip_prefix(r"\\?\")
                .unwrap_or(&canonical_str)
                .to_owned()
        };
        let forward = PathBuf::from(stripped.replace('\\', "/"));
        let canonical_dir_slash_file = PathBuf::from(format!(
            "{}/sample.txt",
            canonical.parent().unwrap().display()
        ));

        with_com(|| {
            for candidate in [&canonical, &forward, &canonical_dir_slash_file] {
                let target = shell_path(candidate);
                // SAFETY: `ILCreateFromPathW` returns an owned PIDL freed immediately.
                unsafe {
                    let pidl = ILCreateFromPathW(&target);
                    assert!(
                        !pidl.is_null(),
                        "ILCreateFromPathW rejected normalized path for {candidate:?}"
                    );
                    ILFree(Some(pidl));
                }
                assert!(
                    item(candidate).is_ok(),
                    "SHCreateItemFromParsingName rejected normalized path for {candidate:?}"
                );
            }

            let missing = dir.join("does_not_exist.txt");
            let err = reveal(&missing).unwrap_err();
            assert!(
                err.code().is_err(),
                "reveal error must never be S_OK: {err}"
            );
        })
        .unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }
}
