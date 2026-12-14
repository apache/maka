//! What a run knows of its extension packages (`docs/dev/extensions.md`):
//! the launcher's choice, as `nsh/extensions`' `Extensions.list()` (`nsh-js`)
//! and `nsh/updater`'s `installedExtensions()` report it.

use crate::element::PropEnum;

/// Where an installed extension stands in this run ([`ExtensionInfo::state`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum)]
#[non_exhaustive]
pub enum ExtensionState {
    /// Loaded, past its trial.
    #[default]
    Running,
    /// Loaded for the first time: it has not proved it runs yet, and a
    /// failure rolls it back.
    Trial,
    /// Installed, not loaded: built for another API of the host app (or
    /// a newer runtime).
    Incompatible,
    /// Loaded, and its `activate` threw (or an error it caused stopped the
    /// app).
    Failed,
}

/// An installed extension package.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ExtensionInfo {
    /// Its id (the package's app id).
    pub id: String,
    /// Its version string.
    pub version: String,
    /// Its build number.
    pub build: u64,
    /// The host API it was built for (`"1.2"`).
    pub api: String,
    /// Where it stands in this run.
    pub state: ExtensionState,
}

impl ExtensionInfo {
    /// Extension `id` at `version` and `build`, built for host API `api`.
    pub fn new(
        id: impl Into<String>,
        version: impl Into<String>,
        build: u64,
        api: impl Into<String>,
        state: ExtensionState,
    ) -> ExtensionInfo {
        ExtensionInfo {
            id: id.into(),
            version: version.into(),
            build,
            api: api.into(),
            state,
        }
    }

    /// Whether the run loaded its code (`activate` imports it).
    pub fn loaded(&self) -> bool {
        matches!(
            self.state,
            ExtensionState::Running | ExtensionState::Trial | ExtensionState::Failed
        )
    }
}
