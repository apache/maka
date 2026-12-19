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
            E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, ERROR_ACCESS_DENIED, ERROR_BAD_FORMAT,
            ERROR_CANCELLED, ERROR_DLL_NOT_FOUND, ERROR_FILE_NOT_FOUND, ERROR_FILENAME_EXCED_RANGE,
            ERROR_NO_ASSOCIATION, ERROR_NOT_ENOUGH_MEMORY, ERROR_PATH_NOT_FOUND,
            ERROR_SHARING_VIOLATION, HWND, MAX_PATH,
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

/// Strips a Windows verbatim prefix (`\\?\C:\...` -> `C:\...`,
/// `\\?\UNC\server\share...` -> `\\server\share...`) only when the plain Win32
/// path names the exact same filesystem target (matching `nsh-core`'s
/// `access::without_verbatim_prefix` rules: `< MAX_PATH` UTF-16 code units,
/// valid root, and no empty, `.`, `..`, `/`-bearing, trailing-dot/space, or
/// DOS-device components).
fn plain_from_verbatim(units: &[u16]) -> Option<Vec<u16>> {
    const BACKSLASH: u16 = b'\\' as u16;
    const SLASH: u16 = b'/' as u16;
    const QUESTION: u16 = b'?' as u16;
    const DOT: u16 = b'.' as u16;
    const SPACE: u16 = b' ' as u16;
    const COLON: u16 = b':' as u16;

    if units.len() < 4
        || units[0] != BACKSLASH
        || units[1] != BACKSLASH
        || units[2] != QUESTION
        || units[3] != BACKSLASH
    {
        return None;
    }

    let rest = &units[4..];
    let (plain, tail, is_unc) = if rest.len() >= 4
        && matches!(rest[0], 0x55 | 0x75)
        && matches!(rest[1], 0x4E | 0x6E)
        && matches!(rest[2], 0x43 | 0x63)
        && rest[3] == BACKSLASH
    {
        let unc = &rest[4..];
        let mut out = Vec::with_capacity(unc.len() + 2);
        out.push(BACKSLASH);
        out.push(BACKSLASH);
        out.extend_from_slice(unc);
        (out, unc, true)
    } else if rest.len() >= 3
        && u8::try_from(rest[0]).is_ok_and(|b| b.is_ascii_alphabetic())
        && rest[1] == COLON
        && rest[2] == BACKSLASH
    {
        (rest.to_vec(), &rest[3..], false)
    } else {
        return None;
    };

    if plain.len() >= MAX_PATH as usize {
        return None;
    }

    let tail = tail.strip_suffix(&[BACKSLASH]).unwrap_or(tail);
    if is_unc {
        // UNC requires non-empty `server\share` (or `server\share\...`).
        let mut parts = tail.split(|&u| u == BACKSLASH);
        if parts.next().is_none_or(<[u16]>::is_empty) || parts.next().is_none_or(<[u16]>::is_empty)
        {
            return None;
        }
    }

    let is_dos_device = |comp: &[u16]| {
        let stem = comp.split(|&u| u == DOT).next().unwrap_or(comp);
        let trimmed = match stem.iter().rposition(|&u| u != SPACE) {
            Some(last) => &stem[..=last],
            None => &[],
        };
        let eq_ascii = |lit: &[u8]| {
            trimmed.len() == lit.len()
                && trimmed
                    .iter()
                    .zip(lit)
                    .all(|(&u, &b)| u8::try_from(u).is_ok_and(|c| c.eq_ignore_ascii_case(&b)))
        };
        if [&b"CON"[..], b"PRN", b"AUX", b"NUL", b"CONIN$", b"CONOUT$"]
            .into_iter()
            .any(eq_ascii)
        {
            return true;
        }
        trimmed.len() == 4
            && (trimmed[..3]
                .iter()
                .zip(b"COM")
                .all(|(&u, &b)| u8::try_from(u).is_ok_and(|c| c.eq_ignore_ascii_case(&b)))
                || trimmed[..3]
                    .iter()
                    .zip(b"LPT")
                    .all(|(&u, &b)| u8::try_from(u).is_ok_and(|c| c.eq_ignore_ascii_case(&b))))
            && matches!(
                trimmed[3],
                0x31..=0x39 | 0x00B9 | 0x00B2 | 0x00B3 // '1'..='9', '¹', '²', '³'
            )
    };

    let valid_component = |comp: &[u16]| {
        !comp.is_empty()
            && comp != [DOT]
            && comp != [DOT, DOT]
            && !comp.contains(&SLASH)
            && !comp.ends_with(&[DOT])
            && !comp.ends_with(&[SPACE])
            && !is_dos_device(comp)
    };

    if !tail.is_empty() && !tail.split(|&u| u == BACKSLASH).all(valid_component) {
        return None;
    }

    Some(plain)
}

/// Normalizes `path` for Win32 shell APIs (`ShellExecuteW`, `ILCreateFromPathW`,
/// `SHCreateItemFromParsingName`), which reject `\\?\` verbatim prefixes and
/// forward slashes.
///
/// Verbatim (`\\?\`) paths are stripped only when the plain Win32 spelling is
/// guaranteed to refer to the exact same filesystem target; non-equivalent or
/// over-`MAX_PATH` verbatim paths fail explicitly instead of silently retargeting.
fn shell_path(path: &Path) -> windows::core::Result<HSTRING> {
    use std::os::windows::ffi::OsStrExt;

    const BACKSLASH: u16 = b'\\' as u16;
    const SLASH: u16 = b'/' as u16;
    const QUESTION: u16 = b'?' as u16;
    const DOT: u16 = b'.' as u16;

    let units: Vec<u16> = path.as_os_str().encode_wide().collect();

    if units.len() >= 4
        && units[0] == BACKSLASH
        && units[1] == BACKSLASH
        && units[2] == QUESTION
        && units[3] == BACKSLASH
    {
        if let Some(plain) = plain_from_verbatim(&units) {
            return Ok(HSTRING::from_wide(&plain));
        }
        return Err(windows::core::Error::new(
            E_INVALIDARG,
            "Windows shell APIs cannot safely address this verbatim path",
        ));
    }

    if units.len() >= 4
        && units[0] == BACKSLASH
        && units[1] == BACKSLASH
        && units[2] == DOT
        && units[3] == BACKSLASH
    {
        return Err(windows::core::Error::new(
            E_INVALIDARG,
            "Windows shell APIs cannot address device paths",
        ));
    }

    let normalized: Vec<u16> = units
        .into_iter()
        .map(|u| if u == SLASH { BACKSLASH } else { u })
        .collect();
    Ok(HSTRING::from_wide(&normalized))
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
    windows::core::Error::new(E_FAIL, format!("ShellExecuteW failed with code {code}"))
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
    let target = shell_path(path)?;
    if target.len() >= MAX_PATH as usize {
        return Err(windows::core::Error::new(
            HRESULT::from_win32(ERROR_FILENAME_EXCED_RANGE.0),
            "path exceeds the Windows Explorer MAX_PATH limit",
        ));
    }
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
    fn shell_path_normalizes_safe_verbatim_and_forward_slash_paths() {
        assert_eq!(
            shell_path(Path::new(r"C:/Users/alice/demo.txt"))
                .unwrap()
                .to_string_lossy(),
            r"C:\Users\alice\demo.txt"
        );
        assert_eq!(
            shell_path(Path::new("//server/share/dir/demo.txt"))
                .unwrap()
                .to_string_lossy(),
            r"\\server\share\dir\demo.txt"
        );
        assert_eq!(
            shell_path(Path::new(r"\\?\C:\Users\alice\demo.txt"))
                .unwrap()
                .to_string_lossy(),
            r"C:\Users\alice\demo.txt"
        );
        assert_eq!(
            shell_path(Path::new(r"\\?\C:\")).unwrap().to_string_lossy(),
            r"C:\"
        );
        assert_eq!(
            shell_path(Path::new(r"\\?\UNC\server\share\dir\demo.txt"))
                .unwrap()
                .to_string_lossy(),
            r"\\server\share\dir\demo.txt"
        );
        assert_eq!(
            shell_path(Path::new(r"\\?\unc\server\share\demo.txt"))
                .unwrap()
                .to_string_lossy(),
            r"\\server\share\demo.txt"
        );
    }

    #[test]
    fn shell_path_rejects_non_equivalent_verbatim_and_device_paths() {
        let over_max = format!(r"\\?\C:\{}file.txt", "segment_0123456789\\".repeat(15));
        for unsafe_path in [
            r"\\?\C:\work\report.",
            r"\\?\C:\work\report ",
            r"\\?\C:\work\NUL.txt",
            r"\\?\C:\work\COM1",
            r"\\?\C:\work\COM¹.txt",
            r"\\?\C:\work\..\a.txt",
            r"\\?\C:\work\.\a.txt",
            r"\\?\C:\work\a/b.txt",
            r"\\?\C:/Users/alice/demo.txt",
            r"\\?\C:",
            r"\\?\C:\work\\a.txt",
            r"\\?\UNC\server",
            r"\\?\UNC\server\share\dir/demo.txt",
            r"\\?\UNC\server\share\report.",
            r"\\?\Volume{00000000-0000-0000-0000-000000000000}\a.txt",
            r"\\.\pipe\maka",
            over_max.as_str(),
        ] {
            let err = shell_path(Path::new(unsafe_path)).unwrap_err();
            assert_eq!(
                err.code(),
                E_INVALIDARG,
                "expected E_INVALIDARG for {unsafe_path:?}, got {err}"
            );
        }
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
        assert_eq!(shell_execute_error(29).code(), E_FAIL);
    }

    #[test]
    fn shell_apis_accept_normalized_paths_and_reject_over_max_path_reveal() {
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

        with_com(|| {
            for candidate in [&canonical, &forward] {
                let target = shell_path(candidate).unwrap();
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

            // Paths exceeding MAX_PATH (260 UTF-16 code units including NUL) fail cleanly
            // without violating ILCreateFromPathW's MAX_PATH contract.
            let long_plain = format!(r"C:\{}sample.txt", "segment_0123456789\\".repeat(15));
            assert!(long_plain.encode_utf16().count() >= MAX_PATH as usize);
            let long_plain_err = reveal(Path::new(&long_plain)).unwrap_err();
            assert_eq!(
                long_plain_err.code(),
                HRESULT::from_win32(ERROR_FILENAME_EXCED_RANGE.0)
            );

            let long_verbatim = format!(r"\\?\{long_plain}");
            let long_verbatim_err = reveal(Path::new(&long_verbatim)).unwrap_err();
            assert_eq!(long_verbatim_err.code(), E_INVALIDARG);
        })
        .unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }
}
