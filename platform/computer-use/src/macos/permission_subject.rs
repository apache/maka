/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use crate::{ComputerAppBinding, ComputerAppTarget};
use maka_agent_facts::{language::Language, tools::ToolError};
use platform_macos::apps::{self, AppInfo};
use std::path::Path;

pub(crate) enum Request {
    Name(String),
    // Raw computer calls approve the application, not a preselected window.
    RawApp(String),
    Window {
        window_id: u64,
        expected_process: Option<(u32, String)>,
    },
}

impl Request {
    pub(crate) fn resolve(self, language: Language) -> Result<ComputerAppTarget, ToolError> {
        super::require_desktop_blocking()?;
        let app = match self {
            Self::RawApp(name) => {
                let selected = raw_app_candidate(&name, &apps::list_all_apps())?;
                match selected {
                    Some((application_id, path)) => {
                        let name = path.to_str().ok_or_else(|| {
                            failed("application bundle path is not valid Unicode")
                        })?;
                        let app = apps::resolve_app_info(name).map_err(failed)?;
                        let actual_path = std::fs::canonicalize(
                            app.launch_path
                                .as_ref()
                                .ok_or_else(|| failed("application bundle path is unavailable"))?,
                        )
                        .map_err(failed)?;
                        if app.bundle_id.as_deref() != Some(application_id.as_str())
                            || actual_path != path
                        {
                            return Err(failed(
                                "application identity changed during app resolution",
                            ));
                        }
                        app
                    }
                    None => apps::resolve_app_info(&name).map_err(failed)?,
                }
            }
            Self::Name(name) => {
                let requested_path = Path::new(&name)
                    .is_absolute()
                    .then(|| std::fs::canonicalize(&name))
                    .transpose()
                    .map_err(failed)?;
                let matches: Vec<_> = apps::list_all_apps()
                    .into_iter()
                    .filter(|app| {
                        app.name.eq_ignore_ascii_case(&name)
                            || app.bundle_id.as_deref() == Some(&name)
                            || requested_path.as_ref().is_some_and(|path| {
                                app.launch_path
                                    .as_ref()
                                    .and_then(|candidate| std::fs::canonicalize(candidate).ok())
                                    .as_ref()
                                    == Some(path)
                            })
                    })
                    .collect();
                let windows: Vec<_> = platform_macos::windows::all_windows()
                    .into_iter()
                    .filter(|window| matches.iter().any(|app| app.pid == window.pid))
                    .collect();
                if windows.is_empty() {
                    apps::resolve_app_info(&name).map_err(failed)?
                } else if let Some(selected) = select_unique_window(&windows) {
                    return Self::Window {
                        window_id: u64::from(selected.window_id),
                        expected_process: None,
                    }
                    .resolve(language);
                } else {
                    return Err(failed(multiple_windows_error(&windows)));
                }
            }
            Self::Window {
                window_id,
                expected_process,
            } => {
                let window_id = u32::try_from(window_id).map_err(failed)?;
                let window =
                    platform_macos::windows::window_info_by_id(window_id).ok_or_else(|| {
                        failed(format!(
                            "stale_target: window {window_id} is no longer available"
                        ))
                    })?;
                let pid = u32::try_from(window.pid).map_err(failed)?;
                let process = crate::identity::process(pid)?;
                if expected_process
                    .as_ref()
                    .is_some_and(|expected| expected != &(pid, process.clone()))
                {
                    return Err(failed("stale_target: application process changed"));
                }
                let mut target = window_owner(window.pid, language)?;
                if crate::identity::process(pid)? != process
                    || platform_macos::windows::window_info_by_id(window_id)
                        .is_none_or(|current| current.pid != window.pid)
                {
                    return Err(failed(
                        "stale_target: window owner changed during app resolution",
                    ));
                }
                target.binding = Some(ComputerAppBinding {
                    pid,
                    window_id: u64::from(window_id),
                    process_generation: process,
                });
                return Ok(target);
            }
        };
        subject(app, language)
    }
}

/// Pick the sole bindable window for an app-name lookup.
///
/// If an app owns exactly one on-screen window alongside off-screen helper
/// windows (untitled or with no Space membership, such as hidden AppKit/GPUI
/// auxiliary windows), select that visible window instead of blocking on a
/// ghost window. Any second on-screen window, or any second titled window with
/// Space membership (e.g. minimized or on another Space), remains ambiguous.
fn select_unique_window(
    windows: &[platform_macos::windows::WindowInfo],
) -> Option<&platform_macos::windows::WindowInfo> {
    match windows {
        [] => None,
        [only] => Some(only),
        _ => {
            let mut visible = windows.iter().filter(|w| w.is_on_screen);
            let only_visible = visible.next()?;
            if visible.next().is_some() {
                return None;
            }
            let space_query_available = only_visible
                .space_ids
                .as_ref()
                .is_some_and(|ids| !ids.is_empty());
            let has_other_real_window = windows.iter().any(|w| {
                w.window_id != only_visible.window_id
                    && !w.title.trim().is_empty()
                    && (!space_query_available
                        || w.space_ids.as_ref().is_some_and(|ids| !ids.is_empty()))
            });
            (!has_other_real_window).then_some(only_visible)
        }
    }
}

fn multiple_windows_error(windows: &[platform_macos::windows::WindowInfo]) -> String {
    let summary: Vec<_> = windows
        .iter()
        .map(|w| {
            serde_json::json!({
                "windowId": w.window_id,
                "title": w.title,
                "isOnScreen": w.is_on_screen,
            })
        })
        .collect();
    format!(
        "application has multiple open windows; choose an exact window via cua.getApp({{ windowId }}): {}",
        serde_json::Value::Array(summary)
    )
}

pub(crate) fn window_owner(pid: i32, language: Language) -> Result<ComputerAppTarget, ToolError> {
    use objc2_app_kit::NSRunningApplication;
    let (application_id, path) = {
        let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .ok_or_else(|| failed("window owner application is no longer running"))?;
        let application_id = app
            .bundleIdentifier()
            .ok_or_else(|| failed("window owner has no resolved application bundle identity"))?;
        let url = app
            .bundleURL()
            .ok_or_else(|| failed("window owner has no resolved application bundle URL"))?;
        let path = url
            .path()
            .ok_or_else(|| failed("window owner has no resolved application bundle path"))?;
        (application_id.to_string(), path.to_string())
    };
    let path = std::fs::canonicalize(path).map_err(failed)?;
    let mut executable = [0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: proc_pidpath writes within this initialized byte buffer. A failed
    // or unterminated result is rejected before converting the kernel path.
    let written =
        unsafe { libc::proc_pidpath(pid, executable.as_mut_ptr().cast(), executable.len() as u32) };
    if written <= 0 {
        return Err(failed(std::io::Error::last_os_error()));
    }
    let executable = std::ffi::CStr::from_bytes_until_nul(&executable).map_err(failed)?;
    use std::os::unix::ffi::OsStrExt;
    let executable = std::fs::canonicalize(std::ffi::OsStr::from_bytes(executable.to_bytes()))
        .map_err(failed)?;
    if !executable.starts_with(&path) {
        return Err(failed(
            "window owner bundle does not contain its process executable",
        ));
    }
    let path = path
        .to_str()
        .ok_or_else(|| failed("application bundle path is not valid Unicode"))?;
    let metadata = apps::resolve_app_info(path).map_err(failed)?;
    if metadata.bundle_id.as_deref() != Some(application_id.as_str()) {
        return Err(failed("window owner bundle identity changed on disk"));
    }
    crate::permission_subject::macos_target(
        metadata.name,
        application_id,
        path.to_owned(),
        language,
    )
}

// Check app identity ambiguity without turning the number of open windows
// into an app permission rule. Process/window provenance is bound later by the
// existing native Controller, after this canonical app subject is approved.
fn raw_app_candidate(
    name: &str,
    candidates: &[AppInfo],
) -> Result<Option<(String, std::path::PathBuf)>, ToolError> {
    let requested_path = Path::new(name)
        .is_absolute()
        .then(|| std::fs::canonicalize(name))
        .transpose()
        .map_err(failed)?;
    let mut identities = std::collections::BTreeSet::new();
    for app in candidates {
        let matches = if let Some(requested) = &requested_path {
            app.launch_path
                .as_ref()
                .and_then(|path| std::fs::canonicalize(path).ok())
                .as_ref()
                == Some(requested)
        } else {
            app.name.eq_ignore_ascii_case(name)
                || app.bundle_id.as_deref() == Some(name)
                || app.launch_path.as_deref() == Some(name)
        };
        if !matches {
            continue;
        }
        let bundle = app
            .bundle_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| failed("matched application has no bundle identifier"))?;
        let path = std::fs::canonicalize(
            app.launch_path
                .as_ref()
                .ok_or_else(|| failed("matched application has no bundle path"))?,
        )
        .map_err(failed)?;
        identities.insert((bundle.to_owned(), path));
    }
    if identities.len() > 1 {
        return Err(failed(
            "application matches multiple installed copies; choose an exact app path or window",
        ));
    }
    Ok(identities.into_iter().next())
}

pub(crate) fn matching_processes(
    name: &str,
    apps: &[cua_driver_contract::AppInfo],
    expected: Option<&ComputerAppTarget>,
) -> Result<Vec<u32>, ToolError> {
    let requested_path = Path::new(name)
        .is_absolute()
        .then(|| std::fs::canonicalize(name))
        .transpose()
        .map_err(failed)?;
    let mut identities = std::collections::BTreeSet::new();
    let mut pids = Vec::new();
    for app in apps {
        let path = if let Some(requested) = &requested_path {
            let Some(path) = app
                .launch_path
                .as_ref()
                .and_then(|path| std::fs::canonicalize(path).ok())
                .filter(|path| path == requested)
            else {
                continue;
            };
            path
        } else {
            if !app.name.eq_ignore_ascii_case(name)
                && app.bundle_id.as_deref() != Some(name)
                && app.launch_path.as_deref() != Some(name)
            {
                continue;
            }
            std::fs::canonicalize(
                app.launch_path
                    .as_ref()
                    .ok_or_else(|| failed("matched application has no bundle path"))?,
            )
            .map_err(failed)?
        };
        let application_id = app
            .bundle_id
            .as_ref()
            .ok_or_else(|| failed("matched application has no bundle identifier"))?;
        if expected.is_some_and(|expected| {
            expected.identity.application_id.as_str() != application_id.as_str()
                || Path::new(&expected.display.app_path) != path.as_path()
        }) {
            return Err(failed("application identity changed after approval"));
        }
        identities.insert((application_id, path));
        pids.push(app.pid);
    }
    if identities.len() > 1 {
        return Err(failed(
            "application matches multiple installed copies; choose an exact app path or window",
        ));
    }
    Ok(pids)
}

pub(crate) fn running_window_owners(expected: &ComputerAppTarget) -> Vec<u32> {
    let running = apps::list_running_apps();
    let windows = platform_macos::windows::all_windows();
    running
        .into_iter()
        .filter(|app| {
            app.bundle_id.as_deref() == Some(expected.identity.application_id.as_str())
                && app
                    .launch_path
                    .as_ref()
                    .and_then(|path| std::fs::canonicalize(path).ok())
                    .is_some_and(|path| path == Path::new(&expected.display.app_path))
                && windows.iter().any(|window| window.pid == app.pid)
        })
        .filter_map(|app| u32::try_from(app.pid).ok())
        .collect()
}

pub(crate) fn verify_launch(
    expected: &ComputerAppTarget,
    language: Language,
) -> Result<(), ToolError> {
    let observed = Request::RawApp(expected.display.app_path.clone()).resolve(language)?;
    expected.check_observed(&observed)
}

pub(crate) fn verify_window(
    expected: &ComputerAppTarget,
    pid: u32,
    window_id: u64,
    process: &str,
    language: Language,
) -> Result<(), ToolError> {
    let observed = Request::Window {
        window_id,
        expected_process: Some((pid, process.to_owned())),
    }
    .resolve(language)?;
    expected.check_observed(&observed)
}

fn subject(app: AppInfo, language: Language) -> Result<ComputerAppTarget, ToolError> {
    let application_id = app
        .bundle_id
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| failed("application bundle identifier is unavailable"))?;
    let path = app
        .launch_path
        .ok_or_else(|| failed("application bundle path is unavailable"))?;
    let path = std::fs::canonicalize(path).map_err(failed)?;
    let app_path = path
        .to_str()
        .ok_or_else(|| failed("application bundle path is not valid Unicode"))?
        .to_owned();
    crate::permission_subject::macos_target(app.name, application_id, app_path, language)
}

fn failed(error: impl std::fmt::Display) -> ToolError {
    ToolError::Failed(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_app_path_matches_an_inventory_alias_without_name_fallback() {
        let fixture = tempfile::tempdir().unwrap();
        let first = fixture.path().join("first/Editor.app");
        let second = fixture.path().join("second/Editor.app");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let alias = fixture.path().join("Editor.app");
        std::os::unix::fs::symlink(&first, &alias).unwrap();
        let app = |pid, path: &Path| cua_driver_contract::AppInfo {
            pid,
            name: "Editor".into(),
            running: true,
            active: false,
            bundle_id: Some("org.example.Editor".into()),
            launch_path: Some(path.to_str().unwrap().into()),
            kind: Some("desktop".into()),
            last_used: None,
        };
        let apps = [app(42, &alias), app(99, &second)];
        let canonical = std::fs::canonicalize(&first).unwrap();
        let approved = crate::permission_subject::macos_target(
            "Editor".into(),
            "org.example.Editor".into(),
            canonical.to_str().unwrap().into(),
            Language::EN,
        )
        .unwrap();
        assert_eq!(
            matching_processes(canonical.to_str().unwrap(), &apps, Some(&approved)).unwrap(),
            vec![42]
        );
        assert!(matching_processes("Editor", &apps, None).is_err());

        let mut changed = apps[0].clone();
        changed.bundle_id = Some("org.example.OtherApp".into());
        assert!(
            matching_processes(canonical.to_str().unwrap(), &[changed], Some(&approved)).is_err()
        );
    }

    #[test]
    fn raw_app_scope_deduplicates_aliases_but_refuses_distinct_installed_copies() {
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("first/Editor.app");
        let second = directory.path().join("second/Editor.app");
        let alias = directory.path().join("Editor.app");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        std::os::unix::fs::symlink(&first, &alias).unwrap();
        let record = |pid, path: &Path| AppInfo {
            name: "Editor".into(),
            pid,
            bundle_id: Some("org.example.Editor".into()),
            running: true,
            active: false,
            launch_path: Some(path.to_str().unwrap().into()),
            kind: Some("desktop".into()),
            last_used: None,
        };
        let same_copy = [record(11, &first), record(11, &alias)];
        assert_eq!(
            raw_app_candidate("org.example.Editor", &same_copy).unwrap(),
            Some((
                "org.example.Editor".into(),
                std::fs::canonicalize(&first).unwrap()
            ))
        );
        let different_copies = [record(11, &alias), record(22, &second)];
        assert!(raw_app_candidate("org.example.Editor", &different_copies).is_err());
        assert_eq!(
            raw_app_candidate(first.to_str().unwrap(), &different_copies).unwrap(),
            Some((
                "org.example.Editor".into(),
                std::fs::canonicalize(&first).unwrap()
            ))
        );
    }

    #[test]
    fn unique_window_selection_ignores_hidden_helpers_but_refuses_real_multi_window_apps() {
        let win = |id, title: &str, is_on_screen, on_current_space, space_ids: Option<Vec<u64>>| {
            platform_macos::windows::WindowInfo {
                window_id: id,
                pid: 42,
                app_name: "Maka".into(),
                title: title.into(),
                bounds: platform_macos::windows::WindowBounds {
                    x: 0.0,
                    y: 0.0,
                    width: 800.0,
                    height: 600.0,
                },
                layer: 0,
                z_index: 0,
                is_on_screen,
                current_space_id: None,
                on_current_space,
                space_ids,
            }
        };

        // Visible main window + off-screen unmapped auxiliary window (e.g. Maka / GPUI)
        let maka_pair = [
            win(60059, "Maka", true, Some(true), Some(vec![1])),
            win(60058, "Maka", false, None, None),
        ];
        assert_eq!(
            select_unique_window(&maka_pair).map(|w| w.window_id),
            Some(60059)
        );

        // Visible window + off-screen untitled helper window (e.g. Chrome / AlDente)
        let chrome_pair = [
            win(56283, "Pull requests", true, Some(true), Some(vec![1])),
            win(56527, "", false, Some(true), Some(vec![1])),
        ];
        assert_eq!(
            select_unique_window(&chrome_pair).map(|w| w.window_id),
            Some(56283)
        );

        // Two on-screen windows remain ambiguous and error lists their window IDs.
        let two_visible = [
            win(101, "Main", true, Some(true), Some(vec![1])),
            win(102, "Settings", true, Some(true), Some(vec![1])),
        ];
        assert!(select_unique_window(&two_visible).is_none());
        let err = multiple_windows_error(&two_visible);
        assert!(err.contains("application has multiple open windows"));
        assert!(err.contains("101") && err.contains("102"));

        // Visible window + real off-Space titled window remains ambiguous even when
        // on_current_space is None (display active Space unreadable, space_ids known).
        let off_space = [
            win(201, "Main", true, Some(true), Some(vec![1])),
            win(202, "Docs", false, None, Some(vec![4])),
        ];
        assert!(select_unique_window(&off_space).is_none());

        // When Space query fails globally (space_ids unavailable on all windows),
        // a titled off-screen window stays ambiguous rather than treated as a helper.
        let no_space_query = [
            win(301, "Main", true, None, None),
            win(302, "Docs", false, None, None),
        ];
        assert!(select_unique_window(&no_space_query).is_none());
    }
}
