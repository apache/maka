//! `nsh/desktop`'s local files: opening a file or folder in its default
//! app, showing one in the file manager, moving one to the trash and the
//! save dialog, the TSX side of [`crate::prelude::open_path`],
//! [`crate::prelude::reveal_path`], [`crate::prelude::move_to_trash`] and
//! [`crate::prelude::pick_save_path`]. Desktops only: on iOS, Android and
//! the web each rejects with `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`.
//! `openPath` and `revealPath` need the path granted by
//! `capabilities.fs.read` (or picked, pasted or dropped by the user);
//! `moveToTrash` removes it, so it needs `capabilities.fs.write`;
//! `pickSavePath` needs the `picker` capability.

use std::path::Path;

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

    /// Shows the system's save dialog and resolves with the absolute path
    /// the user chose to save to, `null` when they cancelled. The file is
    /// not created, and writing it with `fs/promises` still needs
    /// `capabilities.fs.write` to grant it. Rejects with `ERR_ACCESS_DENIED`
    /// when the `picker` capability is not granted, with an error when the
    /// dialog cannot show (Linux without a file chooser portal), and with
    /// `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on iOS, Android and the web.
    pub(crate) fn pick_save_path(
        options: Option<PickSavePathOptions>,
        sys: System,
    ) -> Result<Later<Option<String>>, JsError> {
        desktop_only(&sys, "pickSavePath")?;
        if !sys.access.allows_picker() {
            return Err(JsError::access_denied(
                "the picker is not granted: add `\"picker\": true` to capabilities in nsh.json",
                "picker",
                "",
            ));
        }
        let dialog = options.unwrap_or_default().dialog()?;
        Ok(Later::new(async move {
            match crate::prelude::pick_save_path(dialog).await {
                Ok(path) => Ok(path.map(|path| path.display().to_string())),
                Err(error) => Err(JsError::Error(error)),
            }
        }))
    }
}

/// How `pickSavePath` shows the save dialog.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[prop(exact)]
pub(crate) struct PickSavePathOptions {
    /// The file name suggested (`"Untitled.md"`).
    file_name: Option<String>,
    /// The file types the file may have, the first chosen (none: any).
    filters: Option<Vec<SaveFileFilter>>,
    /// The dialog's title (none: the system's).
    title: Option<String>,
    /// The label of the button that confirms (`"Export"`; none: the
    /// system's).
    button_label: Option<String>,
    /// The absolute folder the dialog starts in (none: the system's choice).
    directory: Option<String>,
}

/// A group of file types `pickSavePath` offers.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[prop(exact)]
pub(crate) struct SaveFileFilter {
    /// What the dialog shows for it (`"Markdown"`).
    name: String,
    /// Its file extensions (`"md"`, `".md"` or `"*.md"`, any case).
    extensions: Vec<String>,
}

impl PickSavePathOptions {
    /// The dialog these options make, or why they make none.
    fn dialog(self) -> Result<file_dialog::SaveDialog, JsError> {
        let mut dialog = file_dialog::SaveDialog::new();
        dialog.file_name = self.file_name;
        dialog.title = self.title;
        dialog.button_label = self.button_label;
        if let Some(directory) = self.directory {
            if !Path::new(&directory).is_absolute() {
                return Err(JsError::Type(format!(
                    "`directory` `{directory}` is not an absolute path"
                )));
            }
            dialog.directory = Some(directory.into());
        }
        for filter in self.filters.unwrap_or_default() {
            let filter = file_dialog::FileFilter::new(filter.name, filter.extensions);
            if filter.extensions.is_empty() {
                return Err(JsError::Range(
                    "a filter's `extensions` must name at least one extension".into(),
                ));
            }
            dialog = dialog.filter(filter);
        }
        Ok(dialog)
    }
}
