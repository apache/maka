//! A native module that checks the loaded app's data and cache directories.

use std::{path::PathBuf, time::Duration};

use nsh_core::prelude::*;

#[native_module("app/native")]
fn native(registry: &mut Registry) {
    registry.module::<Directories>();
}

/// Paths seen by the native module.
#[module]
pub struct Directories;

#[module]
impl Directories {
    /// Reports the directories available during JS evaluation.
    pub fn sync(process_data_dir: Option<String>) -> String {
        describe(nsh_core::data_dir(), process_data_dir)
    }

    /// Reports the same directories after the engine task yields.
    pub async fn later(process_data_dir: Option<String>) -> String {
        timer(Duration::from_millis(5)).await;
        let data = nsh_core::data_dir();
        if data != nsh_core::prelude::data_dir() {
            return "prelude directory mismatch".to_owned();
        }
        format!("{} match prelude", describe(data, process_data_dir))
    }
}

fn describe(data: Option<PathBuf>, process_data_dir: Option<String>) -> String {
    const APP_ID: &str = "com.example.nsh.dirs";

    let (Some(data), Some(cache)) = (data, nsh_core::cache_dir()) else {
        return "unavailable".to_owned();
    };
    if Some(&data) != process_data_dir.map(PathBuf::from).as_ref() {
        return "process.dataDir mismatch".to_owned();
    }
    if data.ends_with("files/nsh/com.example.nsh.dirs")
        && cache.ends_with("cache/nsh/com.example.nsh.dirs")
        && data.ancestors().nth(3) == cache.ancestors().nth(3)
    {
        return "Android app directories".to_owned();
    }
    if data.ends_with(APP_ID)
        && data
            .parent()
            .is_some_and(|root| cache == root.join("cache").join(APP_ID))
    {
        return "Android test directories".to_owned();
    }
    "unexpected directories".to_owned()
}
