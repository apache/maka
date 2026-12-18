//! The app's native file directories, available even in a synchronous
//! native module call that runs before the reactive runtime is entered.

use std::path::PathBuf;

use crate::element::engine_context;

/// The engine's resolved per-app file directories.
#[doc(hidden)]
#[derive(Default)]
#[non_exhaustive]
pub struct AppDirs {
    /// The app's directory for persistent files.
    pub data_dir: Option<PathBuf>,
    /// The app's directory for files that can be regenerated.
    pub cache_dir: Option<PathBuf>,
}

/// The NSH app's directory for persistent files such as a database.
///
/// This is the same directory as [`crate::prelude::data_dir`] and
/// `process.dataDir`. It is available in native module calls before the
/// reactive runtime is entered. On Android it defaults to
/// `filesDir/nsh/<app id>`.
///
/// Returns `None` when no native directory is configured, including on
/// the web and off the engine thread. Create the directory before writing.
pub fn data_dir() -> Option<PathBuf> {
    engine_context::<AppDirs>()?.data_dir.clone()
}

/// The NSH app's directory for files that can be regenerated.
///
/// The engine uses `<cache root>/<app id>`, which on Android defaults to
/// `cacheDir/nsh/<app id>`. It is available in native module calls before
/// the reactive runtime is entered.
///
/// Returns `None` when disk caching is disabled, when no native directory
/// is available (including on the web), or off the engine thread. Create
/// the directory before writing to it.
pub fn cache_dir() -> Option<PathBuf> {
    engine_context::<AppDirs>()?.cache_dir.clone()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::AppDirs;
    use crate::{cache_dir, data_dir, element::EngineContext};

    #[test]
    fn native_directories_follow_the_entered_engine() {
        let first = EngineContext::default().with(AppDirs {
            data_dir: Some(PathBuf::from("first/files")),
            cache_dir: Some(PathBuf::from("first/cache")),
        });
        let second = EngineContext::default().with(AppDirs {
            data_dir: Some(PathBuf::from("second/files")),
            cache_dir: None,
        });

        assert_eq!(data_dir(), None);
        assert_eq!(cache_dir(), None);
        {
            let _first = first.enter();
            assert_eq!(data_dir().as_deref(), Some(Path::new("first/files")));
            assert_eq!(cache_dir().as_deref(), Some(Path::new("first/cache")));
            {
                let _second = second.enter();
                assert_eq!(data_dir().as_deref(), Some(Path::new("second/files")));
                assert_eq!(cache_dir(), None);
            }
            assert_eq!(data_dir().as_deref(), Some(Path::new("first/files")));
            assert_eq!(cache_dir().as_deref(), Some(Path::new("first/cache")));
        }
        assert_eq!(data_dir(), None);
        assert_eq!(cache_dir(), None);
    }
}
