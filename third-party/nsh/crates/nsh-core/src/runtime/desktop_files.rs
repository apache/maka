//! `nsh/desktop`'s local files and file dialogs: opening a file or folder
//! in its default app, showing one in the file manager, moving one to the
//! trash, and showing the system's open/save file and folder dialogs
//! (`FileDialog`), the TSX side of [`crate::prelude::open_path`],
//! [`crate::prelude::reveal_path`], [`crate::prelude::move_to_trash`] and
//! [`crate::prelude::file_dialog`]. Desktops only: on iOS, Android and the
//! web each rejects with `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`.
//! `openPath` and `revealPath` need the path granted by
//! `capabilities.fs.read` (or picked, saved, pasted or dropped by the
//! user); `moveToTrash` removes it, so it needs `capabilities.fs.write`
//! (or a path chosen in `FileDialog.saveFile`); `FileDialog` needs
//! `"picker": true`.

use std::path::{Path, PathBuf};

use crate::{
    element::{JsError, JsObject, Later, System, codes, module},
    file_dialog,
};

/// Rejects on a platform that is no desktop.
fn desktop_only(sys: &System, what: &str) -> Result<(), JsError> {
    if sys.os.is_desktop() {
        return Ok(());
    }
    Err(JsError::Error(format!(
        "{what} is only available on macOS, Windows and Linux"
    ))
    .with_code(codes::UNAVAILABLE))
}

/// Checks `path` is absolute and granted for reading, as written and as
/// resolved through its links: the system opens what a link points to, so
/// a link inside a granted folder leads nowhere outside it. Gives the
/// resolved path, the one the system is asked to open.
fn readable(sys: &System, path: &str) -> Result<String, JsError> {
    if !Path::new(path).is_absolute() {
        return Err(JsError::Type(format!("`{path}` is not an absolute path")));
    }
    super::fs::grant(sys, path, false)?;
    let real = crate::access::canonicalize(Path::new(path))
        .map_err(|error| JsError::from(error).with("path", path))?;
    let real = real.display().to_string();
    super::fs::grant(sys, &real, false)?;
    Ok(real)
}

/// Checks `path` is absolute and granted for writing, as written and with
/// its folder resolved through links. The last name stays as written: the
/// trash takes a link itself, not what it points to, and a link inside a
/// granted folder is the app's to remove. Gives the path the system is
/// asked to trash.
fn removable(sys: &System, path: &str) -> Result<String, JsError> {
    let given = Path::new(path);
    if !given.is_absolute() {
        return Err(JsError::Type(format!("`{path}` is not an absolute path")));
    }
    super::fs::grant(sys, path, true)?;
    let (Some(folder), Some(name)) = (given.parent(), given.file_name()) else {
        return Err(JsError::Type(format!("`{path}` has no name to trash")));
    };
    let folder = crate::access::canonicalize(folder)
        .map_err(|error| JsError::from(error).with("path", path))?;
    let real = folder.join(name).display().to_string();
    super::fs::grant(sys, &real, true)?;
    Ok(real)
}

/// A failure the system reported.
fn failed(error: String, path: &str) -> JsError {
    JsError::Error(error).with("path", path)
}

/// The desktop's local files.
#[module]
pub(crate) struct DesktopFiles;

#[module(flat)]
impl DesktopFiles {
    /// Opens the local file or folder at `path` (absolute) in its default
    /// app: a folder in the file manager, a document in the app that opens
    /// its type. Resolves once it opened; rejects when it did not (no app
    /// for it, it does not exist), with a `TypeError` for a relative path,
    /// with `ERR_ACCESS_DENIED` when `capabilities.fs.read` does not grant
    /// it and the user did not pick, paste or drop it, and with
    /// `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on iOS, Android and the web.
    /// `openUrl` opens no `file:` URLs; this is their way. Opening a
    /// program, a script or an app bundle runs it, as a double-click in the
    /// file manager does: grant `fs.read` only to folders the app means to
    /// open from.
    pub(crate) fn open_path(path: String, sys: System) -> Result<Later<()>, JsError> {
        desktop_only(&sys, "openPath")?;
        let real = readable(&sys, &path)?;
        Ok(Later::new(async move {
            crate::prelude::open_path(real)
                .await
                .map_err(|error| failed(error, &path))
        }))
    }

    /// Shows the item at `path` (absolute) selected in the file manager
    /// (Finder, File Explorer, the desktop's file manager). Resolves once
    /// it showed; rejects when it did not (it does not exist), and as
    /// `openPath` does for a relative, ungranted path or another platform.
    pub(crate) fn reveal_path(path: String, sys: System) -> Result<Later<()>, JsError> {
        desktop_only(&sys, "revealPath")?;
        let real = readable(&sys, &path)?;
        Ok(Later::new(async move {
            crate::prelude::reveal_path(real)
                .await
                .map_err(|error| failed(error, &path))
        }))
    }

    /// Moves the file or folder at `path` (absolute) to the trash (the
    /// Recycle Bin on Windows). Resolves with where it went when the
    /// system says (macOS), `null` otherwise, which is no failure; rejects
    /// when it could not (it does not exist, the volume has no trash). A
    /// link is moved itself, not what it points to. It rejects with a
    /// `TypeError` for a relative path, with `ERR_ACCESS_DENIED` when
    /// `capabilities.fs.write` does not grant it, and with
    /// `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on iOS, Android and the web.
    pub(crate) fn move_to_trash(
        path: String,
        sys: System,
    ) -> Result<Later<Option<String>>, JsError> {
        desktop_only(&sys, "moveToTrash")?;
        let real = removable(&sys, &path)?;
        Ok(Later::new(async move {
            match crate::prelude::move_to_trash(real).await {
                Ok(moved) => Ok(moved.map(|moved| moved.display().to_string())),
                Err(error) => Err(failed(error, &path)),
            }
        }))
    }
}

/// Rejects when the `picker` capability is not granted.
fn picker_granted(sys: &System) -> Result<(), JsError> {
    if sys.access.allows_picker() {
        return Ok(());
    }
    Err(JsError::access_denied(
        "the picker is not granted: add `\"picker\": true` to capabilities in nsh.json",
        "picker",
        "",
    ))
}

/// The file types a dialog offers, or why they are none.
fn dialog_filters(
    filters: Option<Vec<FileFilter>>,
) -> Result<Vec<file_dialog::FileFilter>, JsError> {
    let mut out = Vec::new();
    for filter in filters.unwrap_or_default() {
        let filter = file_dialog::FileFilter::new(filter.name, filter.extensions);
        if filter.extensions.is_empty() {
            return Err(JsError::Range(
                "a filter's `extensions` must name at least one extension".into(),
            ));
        }
        out.push(filter);
    }
    Ok(out)
}

/// The folder a dialog starts in, which must be absolute.
fn dialog_directory(directory: Option<String>) -> Result<Option<PathBuf>, JsError> {
    match directory {
        Some(directory) if !Path::new(&directory).is_absolute() => Err(JsError::Type(format!(
            "`directory` `{directory}` is not an absolute path"
        ))),
        directory => Ok(directory.map(Into::into)),
    }
}

/// The desktop's native open and save file dialogs.
#[module]
pub(crate) struct FileDialog;

#[module]
impl FileDialog {
    /// Shows the system's "Open File" dialog for a single file and resolves
    /// with the chosen absolute path, or `null` when the user cancels.
    /// Nothing is read: for the rest of the run, `fs/promises` can read the
    /// picked file at its path whatever `capabilities.fs.read` declares.
    /// Desktops only: rejects with `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on
    /// iOS, Android and the web, with `ERR_ACCESS_DENIED` without
    /// `"picker": true`, with a `TypeError` for a relative `directory`, and
    /// with a `RangeError` for a filter without extensions.
    pub(crate) fn open_file(
        options: Option<OpenFileOptions>,
        sys: System,
    ) -> Result<Later<Option<String>>, JsError> {
        desktop_only(&sys, "FileDialog.openFile")?;
        picker_granted(&sys)?;
        let dialog = options.unwrap_or_default().dialog()?;
        let locals = sys.locals.clone();
        Ok(Later::new(async move {
            match dialog.open_file().await {
                Ok(Some(path)) => {
                    super::fs::grant_picked_paths(&locals, std::slice::from_ref(&path));
                    Ok(Some(path.display().to_string()))
                }
                Ok(None) => Ok(None),
                Err(error) => Err(JsError::Error(error)),
            }
        }))
    }

    /// Shows the system's "Open File" dialog allowing multiple files and
    /// resolves with the chosen absolute paths, or `[]` when the user
    /// cancels. For the rest of the run, `fs/promises` can read each picked
    /// file at its path whatever `capabilities.fs.read` declares. Desktops
    /// only; rejects as `FileDialog.openFile` does.
    pub(crate) fn open_files(
        options: Option<OpenFileOptions>,
        sys: System,
    ) -> Result<Later<Vec<String>>, JsError> {
        desktop_only(&sys, "FileDialog.openFiles")?;
        picker_granted(&sys)?;
        let dialog = options.unwrap_or_default().dialog()?;
        let locals = sys.locals.clone();
        Ok(Later::new(async move {
            match dialog.open_files().await {
                Ok(paths) => {
                    super::fs::grant_picked_paths(&locals, &paths);
                    Ok(paths
                        .into_iter()
                        .map(|path| path.display().to_string())
                        .collect())
                }
                Err(error) => Err(JsError::Error(error)),
            }
        }))
    }

    /// Shows the system's "Open Folder" dialog for a single folder and
    /// resolves with the chosen absolute path, or `null` when the user
    /// cancels. Nothing is read: for the rest of the run, `fs/promises` can
    /// read the picked folder and everything below it whatever
    /// `capabilities.fs.read` declares. Writing still needs
    /// `capabilities.fs.write`. Desktops only; rejects with
    /// `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` off desktops, with
    /// `ERR_ACCESS_DENIED` without `"picker": true`, and with a `TypeError`
    /// for a relative `directory`.
    pub(crate) fn open_folder(
        options: Option<OpenFolderOptions>,
        sys: System,
    ) -> Result<Later<Option<String>>, JsError> {
        desktop_only(&sys, "FileDialog.openFolder")?;
        picker_granted(&sys)?;
        let dialog = options.unwrap_or_default().dialog()?;
        let locals = sys.locals.clone();
        Ok(Later::new(async move {
            match dialog.open_folder().await {
                Ok(Some(path)) => {
                    super::fs::grant_picked_paths(&locals, std::slice::from_ref(&path));
                    Ok(Some(path.display().to_string()))
                }
                Ok(None) => Ok(None),
                Err(error) => Err(JsError::Error(error)),
            }
        }))
    }

    /// Shows the system's "Open Folder" dialog allowing multiple folders
    /// and resolves with the chosen absolute paths, or `[]` when the user
    /// cancels. For the rest of the run, `fs/promises` can read each picked
    /// folder and everything below it whatever `capabilities.fs.read`
    /// declares. Desktops only; rejects as `FileDialog.openFolder` does.
    pub(crate) fn open_folders(
        options: Option<OpenFolderOptions>,
        sys: System,
    ) -> Result<Later<Vec<String>>, JsError> {
        desktop_only(&sys, "FileDialog.openFolders")?;
        picker_granted(&sys)?;
        let dialog = options.unwrap_or_default().dialog()?;
        let locals = sys.locals.clone();
        Ok(Later::new(async move {
            match dialog.open_folders().await {
                Ok(paths) => {
                    super::fs::grant_picked_paths(&locals, &paths);
                    Ok(paths
                        .into_iter()
                        .map(|path| path.display().to_string())
                        .collect())
                }
                Err(error) => Err(JsError::Error(error)),
            }
        }))
    }

    /// Shows the system's "Save File" dialog and resolves with the chosen
    /// absolute path, or `null` when the user cancels. Nothing is created:
    /// for the rest of the run, `fs/promises` can write and read that exact
    /// path (and `revealPath` / `openPath` can show or open it) whatever
    /// `capabilities.fs.write` declares. Desktops only; rejects as
    /// `FileDialog.openFile` does.
    pub(crate) fn save_file(
        options: Option<SaveFileOptions>,
        sys: System,
    ) -> Result<Later<Option<String>>, JsError> {
        desktop_only(&sys, "FileDialog.saveFile")?;
        picker_granted(&sys)?;
        let dialog = options.unwrap_or_default().dialog()?;
        let locals = sys.locals.clone();
        Ok(Later::new(async move {
            match dialog.save_file().await {
                Ok(Some(path)) => {
                    super::fs::grant_save_path(&locals, &path);
                    Ok(Some(path.display().to_string()))
                }
                Ok(None) => Ok(None),
                Err(error) => Err(JsError::Error(error)),
            }
        }))
    }
}

/// A group of file types a file dialog offers.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[prop(exact)]
pub(crate) struct FileFilter {
    /// What the dialog shows for it (`"Markdown"`), where it shows names.
    name: String,
    /// Its file extensions (`"md"`, `".md"` or `"*.md"`, any case).
    extensions: Vec<String>,
}

/// Options for `FileDialog.openFile` and `FileDialog.openFiles`.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[prop(exact)]
pub(crate) struct OpenFileOptions {
    /// The dialog's title (none: the system's).
    title: Option<String>,
    /// The label of the button that confirms (`"Open"`; none: the system's).
    button_label: Option<String>,
    /// The absolute folder the dialog starts in (none: the system's choice).
    directory: Option<String>,
    /// The file types offered, the first chosen (none: any file).
    filters: Option<Vec<FileFilter>>,
}

impl OpenFileOptions {
    fn dialog(self) -> Result<file_dialog::FileDialog, JsError> {
        let mut dialog = file_dialog::FileDialog::new();
        dialog.title = self.title;
        dialog.button_label = self.button_label;
        dialog.directory = dialog_directory(self.directory)?;
        dialog.filters = dialog_filters(self.filters)?;
        Ok(dialog)
    }
}

/// Options for `FileDialog.openFolder` and `FileDialog.openFolders`.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[prop(exact)]
pub(crate) struct OpenFolderOptions {
    /// The dialog's title (none: the system's).
    title: Option<String>,
    /// The label of the button that confirms (`"Open"`; none: the system's).
    button_label: Option<String>,
    /// The absolute folder the dialog starts in (none: the system's choice).
    directory: Option<String>,
}

impl OpenFolderOptions {
    fn dialog(self) -> Result<file_dialog::FileDialog, JsError> {
        let mut dialog = file_dialog::FileDialog::new();
        dialog.title = self.title;
        dialog.button_label = self.button_label;
        dialog.directory = dialog_directory(self.directory)?;
        Ok(dialog)
    }
}

/// Options for `FileDialog.saveFile`.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[prop(exact)]
pub(crate) struct SaveFileOptions {
    /// The file name suggested (`"Untitled.md"`).
    file_name: Option<String>,
    /// The file types the file may have, the first chosen (none: any).
    filters: Option<Vec<FileFilter>>,
    /// The dialog's title (none: the system's).
    title: Option<String>,
    /// The label of the button that confirms (`"Export"`; none: the system's).
    button_label: Option<String>,
    /// The absolute folder the dialog starts in (none: the system's choice).
    directory: Option<String>,
}

impl SaveFileOptions {
    fn dialog(self) -> Result<file_dialog::FileDialog, JsError> {
        let mut dialog = file_dialog::FileDialog::new();
        dialog.file_name = self.file_name;
        dialog.title = self.title;
        dialog.button_label = self.button_label;
        dialog.directory = dialog_directory(self.directory)?;
        dialog.filters = dialog_filters(self.filters)?;
        Ok(dialog)
    }
}
