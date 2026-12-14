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

// NSRunningApplication queries LaunchServices, whose client cache goes stale
// or returns nil in long-lived headless daemons without a main NSRunLoop.
// Resolve the owning .app bundle from kernel proc_pidpath first, using
// NSRunningApplication only to cross-check disk tampering on matching bundles
// or to resolve non-standard bundle layouts (e.g., iOS/Catalyst apps).
pub(crate) fn window_owner(pid: i32, language: Language) -> Result<ComputerAppTarget, ToolError> {
    let mut executable = [0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: proc_pidpath writes within this initialized byte buffer. A failed
    // or unterminated result is rejected before converting the kernel path.
    let written =
        unsafe { libc::proc_pidpath(pid, executable.as_mut_ptr().cast(), executable.len() as u32) };
    if written <= 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            return Err(failed("window owner application is no longer running"));
        }
        return Err(failed(error));
    }
    let executable = std::ffi::CStr::from_bytes_until_nul(&executable).map_err(failed)?;
    use std::os::unix::ffi::OsStrExt;
    let executable = std::fs::canonicalize(std::ffi::OsStr::from_bytes(executable.to_bytes()))
        .map_err(failed)?;

    let (path, runtime_bundle_id) = if let Some(bundle_path) = enclosing_app_bundle(&executable) {
        let bundle_path = std::fs::canonicalize(bundle_path).map_err(failed)?;
        if !executable.starts_with(&bundle_path) {
            return Err(failed(
                "window owner bundle does not contain its process executable",
            ));
        }
        let runtime_id = running_application_bundle(pid).and_then(|(id, url_path)| {
            let canonical = std::fs::canonicalize(url_path).ok()?;
            (canonical == bundle_path).then_some(id)
        });
        (bundle_path, runtime_id)
    } else {
        let (application_id, url_path) = running_application_bundle(pid)
            .ok_or_else(|| failed("window owner has no resolved application bundle identity"))?;
        let bundle_path = std::fs::canonicalize(url_path).map_err(failed)?;
        if !executable.starts_with(&bundle_path) {
            return Err(failed(
                "window owner bundle does not contain its process executable",
            ));
        }
        (bundle_path, Some(application_id))
    };

    let path = path
        .to_str()
        .ok_or_else(|| failed("application bundle path is not valid Unicode"))?;
    let metadata = apps::resolve_app_info(path).map_err(failed)?;
    let application_id = metadata
        .bundle_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| failed("window owner has no resolved application bundle identity"))?;
    if runtime_bundle_id
        .as_deref()
        .is_some_and(|id| id != application_id)
    {
        return Err(failed("window owner bundle identity changed on disk"));
    }
    crate::permission_subject::macos_target(
        metadata.name,
        application_id.to_owned(),
        path.to_owned(),
        language,
    )
}

fn running_application_bundle(pid: i32) -> Option<(String, String)> {
    use objc2_app_kit::NSRunningApplication;
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
    let application_id = app.bundleIdentifier()?;
    let url = app.bundleURL()?;
    let path = url.path()?;
    Some((application_id.to_string(), path.to_string()))
}

fn enclosing_app_bundle(executable: &Path) -> Option<std::path::PathBuf> {
    let mut current = executable.parent()?;
    loop {
        if current.file_name().and_then(|name| name.to_str()) == Some("MacOS")
            && let Some(contents) = current.parent()
            && contents.file_name().and_then(|name| name.to_str()) == Some("Contents")
            && let Some(bundle) = contents.parent()
            && bundle
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
            && bundle.join("Contents/Info.plist").is_file()
        {
            return Some(bundle.to_path_buf());
        }
        if current
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ext.eq_ignore_ascii_case("app")
                    || ext.eq_ignore_ascii_case("appex")
                    || ext.eq_ignore_ascii_case("xpc")
                    || ext.eq_ignore_ascii_case("framework")
                    || ext.eq_ignore_ascii_case("bundle")
                    || ext.eq_ignore_ascii_case("plugin")
            })
        {
            return None;
        }
        current = current.parent()?;
    }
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
    use std::process::Command;

    #[test]
    fn enclosing_app_bundle_resolves_standard_and_nested_apps_and_rejects_extensions() {
        let dir = tempfile::tempdir().unwrap();
        let make_plist = |bundle: &Path| {
            let contents = bundle.join("Contents");
            std::fs::create_dir_all(contents.join("MacOS")).unwrap();
            std::fs::write(contents.join("Info.plist"), "<plist/>").unwrap();
        };

        let outer = dir.path().join("Outer.app");
        make_plist(&outer);
        let nested = outer.join("Contents/Applications/Inner.app");
        make_plist(&nested);
        let appex = outer.join("Contents/PlugIns/Ext.appex");
        make_plist(&appex);
        let resources = outer.join("Contents/Resources");
        std::fs::create_dir_all(&resources).unwrap();

        assert_eq!(
            enclosing_app_bundle(&outer.join("Contents/MacOS/Outer")),
            Some(outer.clone())
        );
        assert_eq!(
            enclosing_app_bundle(&outer.join("Contents/MacOS/sub/helper")),
            Some(outer.clone())
        );
        assert_eq!(
            enclosing_app_bundle(&nested.join("Contents/MacOS/Inner")),
            Some(nested)
        );
        assert_eq!(
            enclosing_app_bundle(&appex.join("Contents/MacOS/Ext")),
            None
        );
        assert_eq!(enclosing_app_bundle(&resources.join("tool")), None);
        assert_eq!(enclosing_app_bundle(Path::new("/usr/bin/true")), None);
    }

    #[test]
    fn window_owner_resolves_live_bundle_without_launchservices_and_rejects_exited_or_raw_pid() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Probe.app");
        let macos = bundle.join("Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        std::fs::write(
            bundle.join("Contents/Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>org.apache.maka.test.probe</string>
    <key>CFBundleName</key>
    <string>Probe</string>
    <key>CFBundleExecutable</key>
    <string>Probe</string>
</dict>
</plist>"#,
        )
        .unwrap();
        let binary = macos.join("Probe");
        std::fs::copy("/bin/sleep", &binary).unwrap();

        let mut child = Command::new(&binary).arg("30").spawn().unwrap();
        let pid = i32::try_from(child.id()).unwrap();
        // /bin/sleep never checks in with AppKit/LaunchServices, so
        // NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        // is guaranteed None — exercising the kernel proc_pidpath path directly.
        assert!(running_application_bundle(pid).is_none());

        let resolved = window_owner(pid, Language::EN);
        let _ = child.kill();
        let _ = child.wait();

        let target =
            resolved.expect("live .app process must resolve even without NSRunningApplication");
        assert_eq!(target.identity.application_id, "org.apache.maka.test.probe");
        assert_eq!(
            Path::new(&target.display.app_path),
            std::fs::canonicalize(&bundle).unwrap().as_path()
        );

        let exited = window_owner(pid, Language::EN).unwrap_err();
        assert!(
            exited
                .to_string()
                .contains("window owner application is no longer running"),
            "exited PID must report no longer running, got {exited}"
        );

        let raw =
            window_owner(i32::try_from(std::process::id()).unwrap(), Language::EN).unwrap_err();
        assert!(
            raw.to_string()
                .contains("window owner has no resolved application bundle identity"),
            "non-bundle process must be rejected, got {raw}"
        );
    }
}
