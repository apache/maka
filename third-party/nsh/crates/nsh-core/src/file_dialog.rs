//! The system's file dialogs and file manager for local paths: the open
//! and save dialogs ([`FileDialog`]; [`OpenDialog`] and [`SaveDialog`] are
//! the requests it sends the platform), opening a file or folder in its default app, showing
//! it in the file manager and moving it to the trash
//! ([`crate::element::open_path`], [`crate::element::reveal_path`],
//! [`crate::element::move_to_trash`]).
//!
//! Each request is a [`Command::FileRequest`](crate::Command::FileRequest)
//! on the root with a [`FileRequest`]; the platform carries it out
//! (AppKit's `NSOpenPanel`, `NSSavePanel`, `NSWorkspace` and
//! `NSFileManager`; GTK's `GtkFileDialog`, `GtkFileLauncher` and
//! `g_file_trash`; the shell's `IFileOpenDialog`, `IFileSaveDialog`,
//! `ShellExecuteW`, `SHOpenFolderAndSelectItems` and `IFileOperation`;
//! GPUI's prompts and openers) and answers with the root's
//! [`EventKind::FileRequest`](crate::EventKind::FileRequest), whose
//! [`EventPayload::FileRequest`](crate::EventPayload::FileRequest) carries
//! the paths and the error, if any ([`EventPayload::file_answer`],
//! [`EventPayload::file_failed`]).
//!
//! Only platforms whose
//! [`Environment::file_requests`](crate::platform::Environment::file_requests)
//! is set get these commands. Desktops support the full set; iOS and
//! Android support the open dialog, returning app-owned copies without
//! reading their contents into memory. Android also supports opening paths.
//! Unsupported requests (including all requests on the web) answer with
//! an error.
//!
//! The dialogs and local-path operations are exposed to TSX on
//! `nsh/desktop` (`FileDialog`, `openPath`, `revealPath`, `moveToTrash`)
//! behind the app's capabilities. Rust code starts one with
//! [`crate::prelude::file_dialog`] directly, without capability gates.

use std::path::{Path, PathBuf};

use crate::EventPayload;

/// What the open dialog lets the user pick ([`OpenDialog::kind`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum OpenDialogKind {
    /// Files.
    #[default]
    Files,
    /// Folders.
    Folders,
}

/// A group of file types a dialog offers, shown by its name: `Markdown`
/// for `md` and `markdown`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileFilter {
    /// What the dialog shows for it (`"Markdown"`).
    pub name: String,
    /// Its file extensions, without the dot, lower case (`"md"`); never
    /// empty.
    pub extensions: Vec<String>,
}

impl FileFilter {
    /// The files of `extensions` (`"md"`, `".md"` or `"*.md"`, any case),
    /// shown as `name`.
    pub fn new(
        name: impl Into<String>,
        extensions: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        let mut filter = FileFilter {
            name: name.into(),
            extensions: extensions.into_iter().map(Into::into).collect(),
        };
        normalize(&mut filter.extensions);
        filter
    }

    /// Whether `path`'s extension is one of the filter's, for platforms
    /// whose dialogs cannot filter (GPUI's). An extension may hold dots
    /// (`"tar.gz"`), so it is matched against the end of the file name,
    /// after at least one character of the name.
    pub fn matches(&self, path: &Path) -> bool {
        let Some(name) = path.file_name().map(|n| n.as_encoded_bytes()) else {
            return false;
        };
        self.extensions.iter().any(|x| {
            let x = x.as_bytes();
            name.len() > x.len() + 1
                && name[name.len() - x.len() - 1] == b'.'
                && name[name.len() - x.len()..].eq_ignore_ascii_case(x)
        })
    }
}

/// Whether `path` passes `filters`: any file when there are none.
pub fn passes(filters: &[FileFilter], path: &Path) -> bool {
    filters.is_empty() || filters.iter().any(|f| f.matches(path))
}

/// The system's file and folder dialogs (`open_file`, `open_files`,
/// `open_folder`, `open_folders`, `save_file`), modeled after `rfd`'s
/// `AsyncFileDialog` and GTK 4's `GtkFileDialog`:
///
/// ```ignore
/// let folder = file_dialog()
///     .title("Open Workspace")
///     .button_label("Open")
///     .open_folder()
///     .await?;
///
/// let files = file_dialog()
///     .filter(FileFilter::new("Markdown", ["md", "markdown"]))
///     .open_files()
///     .await?;
///
/// let save_to = file_dialog()
///     .file_name("Report.md")
///     .filter(FileFilter::new("Markdown", ["md"]))
///     .save_file()
///     .await?;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct FileDialog {
    /// The dialog's title; `None`: the system's. macOS shows none on a
    /// dialog attached to the window: give a [`Self::button_label`] too.
    pub title: Option<String>,
    /// The label of the button that confirms (`"Open"`, `"Export"`);
    /// `None`: the system's.
    pub button_label: Option<String>,
    /// The folder the dialog starts in; `None`: the system's choice.
    pub directory: Option<PathBuf>,
    /// The file name suggested for a save dialog (`"Untitled.md"`).
    pub file_name: Option<String>,
    /// The file types offered, the first chosen; none: any file. Ignored
    /// when picking folders.
    pub filters: Vec<FileFilter>,
}

impl FileDialog {
    /// A file dialog with the system's defaults.
    pub fn new() -> Self {
        Self::default()
    }

    /// The dialog's title.
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// The label of the button that confirms.
    pub fn button_label(mut self, label: impl Into<String>) -> Self {
        self.button_label = Some(label.into());
        self
    }

    /// The folder the dialog starts in.
    pub fn directory(mut self, directory: impl Into<PathBuf>) -> Self {
        self.directory = Some(directory.into());
        self
    }

    /// The file name suggested for a save dialog.
    pub fn file_name(mut self, name: impl Into<String>) -> Self {
        self.file_name = Some(name.into());
        self
    }

    /// Offers the file types of `filter`, after those given before.
    pub fn filter(mut self, filter: FileFilter) -> Self {
        push_filter(&mut self.filters, filter);
        self
    }

    /// Offers the file types of `filters`, after those given before.
    pub fn filters(mut self, filters: impl IntoIterator<Item = FileFilter>) -> Self {
        for filter in filters {
            push_filter(&mut self.filters, filter);
        }
        self
    }

    /// Shows the open dialog to pick one file (`None` when cancelled).
    pub fn open_file(self) -> crate::element::Answer<Result<Option<PathBuf>, String>> {
        crate::element::open_dialog_single(self.into_open_dialog(OpenDialogKind::Files, false))
    }

    /// Shows the open dialog to pick one or more files (empty when cancelled).
    pub fn open_files(self) -> crate::element::Answer<Result<Vec<PathBuf>, String>> {
        crate::element::open_dialog_multiple(self.into_open_dialog(OpenDialogKind::Files, true))
    }

    /// Shows the open dialog to pick one folder (`None` when cancelled).
    pub fn open_folder(self) -> crate::element::Answer<Result<Option<PathBuf>, String>> {
        crate::element::open_dialog_single(self.into_open_dialog(OpenDialogKind::Folders, false))
    }

    /// Shows the open dialog to pick one or more folders (empty when cancelled).
    pub fn open_folders(self) -> crate::element::Answer<Result<Vec<PathBuf>, String>> {
        crate::element::open_dialog_multiple(self.into_open_dialog(OpenDialogKind::Folders, true))
    }

    /// Shows the save dialog to choose a destination file path (`None` when
    /// cancelled). The file is not created.
    pub fn save_file(self) -> crate::element::Answer<Result<Option<PathBuf>, String>> {
        crate::element::save_dialog(self.into_save_dialog())
    }

    /// The [`OpenDialog`] request this dialog builds.
    pub(crate) fn into_open_dialog(self, kind: OpenDialogKind, multiple: bool) -> OpenDialog {
        OpenDialog {
            kind,
            multiple,
            filters: if kind == OpenDialogKind::Folders {
                Vec::new()
            } else {
                self.filters
            },
            title: self.title,
            button_label: self.button_label,
            directory: self.directory,
        }
    }

    /// The [`SaveDialog`] request this dialog builds.
    pub(crate) fn into_save_dialog(self) -> SaveDialog {
        SaveDialog {
            file_name: self.file_name,
            filters: self.filters,
            title: self.title,
            button_label: self.button_label,
            directory: self.directory,
        }
    }
}

/// The open dialog request a platform carries out, built by [`FileDialog`]
/// (its `open_*` methods); backends read its fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct OpenDialog {
    /// What the user picks.
    pub kind: OpenDialogKind,
    /// The user may pick several.
    pub multiple: bool,
    /// The file types offered, the first chosen; none: any file. Ignored
    /// when picking folders.
    pub filters: Vec<FileFilter>,
    /// The dialog's title; `None`: the system's. macOS shows none on a
    /// dialog attached to the window: give a [`Self::button_label`] too.
    pub title: Option<String>,
    /// The label of the button that confirms (`"Link"`); `None`: the
    /// system's (`Open`). GPUI's `prompt`.
    pub button_label: Option<String>,
    /// The folder the dialog starts in; `None`: the system's choice.
    pub directory: Option<PathBuf>,
}

/// The save dialog request a platform carries out, built by
/// [`FileDialog::save_file`]; backends read its fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SaveDialog {
    /// The file name suggested (`"Untitled.md"`); `None`: none.
    pub file_name: Option<String>,
    /// The file types the file may have, the first chosen; none: any.
    pub filters: Vec<FileFilter>,
    /// The dialog's title; `None`: the system's.
    pub title: Option<String>,
    /// The label of the button that confirms (`"Export"`); `None`: the
    /// system's (`Save`).
    pub button_label: Option<String>,
    /// The folder the dialog starts in; `None`: the system's choice.
    pub directory: Option<PathBuf>,
}

/// The file extensions of all `filters`, each once, for platforms whose
/// dialogs take one list.
pub fn extensions(filters: &[FileFilter]) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for extension in filters.iter().flat_map(|f| &f.extensions) {
        if !all.contains(extension) {
            all.push(extension.clone());
        }
    }
    all
}

/// What the platform is asked to do with local paths
/// ([`crate::Command::FileRequest`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FileRequest {
    /// Show the open dialog: answer with the paths picked, none when
    /// cancelled, or the error.
    OpenDialog(OpenDialog),
    /// Show the save dialog: answer with the path chosen, none when
    /// cancelled, or the error.
    SaveDialog(SaveDialog),
    /// Open the file or folder in its default app: answer with no error
    /// when it opened.
    OpenPath(PathBuf),
    /// Show the item selected in the file manager: answer with no error
    /// when it showed.
    RevealPath(PathBuf),
    /// Move the item to the trash: answer with where it went when the
    /// platform says (none otherwise), or the error.
    MoveToTrash(PathBuf),
}

/// Adds `filter` unless it has no extensions left.
fn push_filter(filters: &mut Vec<FileFilter>, filter: FileFilter) {
    if !filter.extensions.is_empty() {
        filters.push(filter);
    }
}

/// `extensions` as the dialogs take them: without leading dots or `*.`,
/// lower case, each once, empty ones left out.
fn normalize(extensions: &mut Vec<String>) {
    for extension in extensions.iter_mut() {
        let trimmed = extension
            .trim()
            .trim_start_matches('*')
            .trim_start_matches('.');
        *extension = trimmed.to_lowercase();
    }
    extensions.retain(|e| !e.is_empty());
    let mut seen = Vec::with_capacity(extensions.len());
    extensions.retain(|e| {
        let new = !seen.contains(e);
        if new {
            seen.push(e.clone());
        }
        new
    });
}

impl EventPayload {
    /// The answer to file request `id` that succeeded with `paths`: those
    /// picked, the one chosen to save to, where a trashed item went, or
    /// none (cancelled, or nothing to say).
    pub fn file_answer(id: u32, paths: Vec<PathBuf>) -> EventPayload {
        EventPayload::FileRequest {
            id,
            paths,
            error: None,
        }
    }

    /// The answer to file request `id` that failed, with why.
    pub fn file_failed(id: u32, error: impl Into<String>) -> EventPayload {
        EventPayload::FileRequest {
            id,
            paths: Vec::new(),
            error: Some(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_lose_dots_case_and_empty_extensions() {
        let filter = FileFilter::new("Markdown", [".MD", "*.markdown", "", "md", " txt "]);
        assert_eq!(filter.extensions, ["md", "markdown", "txt"]);
        assert!(filter.matches(Path::new("/a/B.Markdown")));
        assert!(!filter.matches(Path::new("/a/b.rs")));

        let dialog = FileDialog::new()
            .filter(filter)
            .filter(FileFilter::new("Nothing", [".", ""]))
            .filter(FileFilter::new("Text", ["TXT", "log"]));
        assert_eq!(
            dialog.filters.len(),
            2,
            "a filter without extensions is left out"
        );
        assert_eq!(
            extensions(&dialog.filters),
            ["md", "markdown", "txt", "log"]
        );
        assert!(passes(&dialog.filters, Path::new("/a/b.log")));
        assert!(!passes(&dialog.filters, Path::new("/a/b")));
        assert!(passes(&[], Path::new("/a/b")));
    }

    #[test]
    fn extensions_with_dots_match_the_end_of_the_name() {
        let filter = FileFilter::new("Archive", ["*.tar.gz", "zip"]);
        assert_eq!(filter.extensions, ["tar.gz", "zip"]);
        assert!(filter.matches(Path::new("/a/backup.tar.gz")));
        assert!(filter.matches(Path::new("/a/BACKUP.TAR.GZ")));
        assert!(filter.matches(Path::new("/a/x.zip")));
        assert!(!filter.matches(Path::new("/a/backup.gz")));
        assert!(!filter.matches(Path::new("/a/footar.gz")));
        // A name that is only the extension has no stem.
        assert!(!filter.matches(Path::new("/a/.zip")));
        assert!(!filter.matches(Path::new("/a/zip")));
    }

    #[test]
    fn folder_dialogs_offer_no_filters() {
        let dialog = FileDialog::new()
            .title("Open Workspace")
            .filter(FileFilter::new("Markdown", ["md"]));
        let files = dialog.clone().into_open_dialog(OpenDialogKind::Files, true);
        assert_eq!(
            (files.kind, files.multiple, files.filters.len()),
            (OpenDialogKind::Files, true, 1)
        );
        let folders = dialog
            .clone()
            .into_open_dialog(OpenDialogKind::Folders, false);
        assert_eq!(folders.kind, OpenDialogKind::Folders);
        assert!(folders.filters.is_empty() && !folders.multiple);
        assert_eq!(folders.title.as_deref(), Some("Open Workspace"));
        let save = dialog.file_name("Report.md").into_save_dialog();
        assert_eq!(
            (save.file_name.as_deref(), save.filters.len()),
            (Some("Report.md"), 1)
        );
    }
}
