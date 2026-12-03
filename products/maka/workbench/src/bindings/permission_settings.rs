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

use maka_agent_api::contract::HostPermissions;
use maka_app_client::Client;
use serde_json::{Value, json};
use std::path::PathBuf;

pub(super) async fn host(
    client: &Client,
    grants: Option<&[&str]>,
) -> Result<HostPermissions, String> {
    super::require_contract(
        super::AGENT,
        "hostPermissions",
        &client.describe(super::AGENT).await?.contract,
    )?;
    serde_json::from_value(
        client
            .query(super::AGENT, "hostPermissions", json!({"grants":grants}))
            .await?,
    )
    .map_err(|error| error.to_string())
}

pub(super) async fn local(client: &Client, root: &Client, snapshot: &HostPermissions) -> bool {
    local_subject(
        &snapshot.state_domain,
        &client.source().state_domain,
        &root.source().state_domain,
        client.is_local_owner().await,
    )
}
fn local_subject(subject: &str, source: &str, root: &str, owner: bool) -> bool {
    owner && subject == source && source == root
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn maka_microphone_status() -> i32;
    fn maka_request_microphone(
        context: *mut std::ffi::c_void,
        complete: extern "C" fn(*mut std::ffi::c_void, bool),
    );
    fn maka_request_accessibility();
    fn AXIsProcessTrusted() -> bool;
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

#[cfg(target_os = "macos")]
fn microphone_state(status: i32) -> &'static str {
    match status {
        0 => "notDetermined",
        1 => "restricted",
        2 => "denied",
        3 => "granted",
        _ => "unknown",
    }
}

#[cfg(target_os = "macos")]
pub(super) fn desktop_app() -> (String, Option<PathBuf>) {
    let app = objc2_app_kit::NSRunningApplication::currentApplication();
    let path = app
        .bundleURL()
        .and_then(|url| url.path())
        .map(|p| PathBuf::from(p.to_string()))
        .filter(|p| p.extension().is_some_and(|ext| ext == "app"));
    (
        app.localizedName()
            .map(|n| n.to_string())
            .unwrap_or_else(|| "Maka".into()),
        path,
    )
}

#[cfg(not(target_os = "macos"))]
pub(super) fn desktop_app() -> (String, Option<PathBuf>) {
    (String::new(), None)
}

pub(super) fn desktop_grant(grant: &str) -> Result<bool, String> {
    #[cfg(target_os = "macos")]
    // SAFETY: preflight only; these functions have no arguments.
    unsafe {
        match grant {
            "accessibility" => Ok(AXIsProcessTrusted()),
            "screen_recording" => Ok(CGPreflightScreenCaptureAccess()),
            _ => Err("Unsupported permission".into()),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = grant;
        Err("Requires macOS".into())
    }
}

pub(super) fn dictation_microphone_status() -> &'static str {
    #[cfg(target_os = "macos")]
    // SAFETY: this argument-free AVFoundation preflight only observes the calling process.
    unsafe {
        microphone_state(maka_microphone_status())
    }
    #[cfg(not(target_os = "macos"))]
    {
        "unknown"
    }
}

pub(super) fn desktop() -> Result<Value, String> {
    #[cfg(target_os = "macos")]
    {
        let (application, path) = desktop_app();
        // SAFETY: these argument-free preflight calls only observe the calling process.
        let (screen, ax) = unsafe { (CGPreflightScreenCaptureAccess(), AXIsProcessTrusted()) };
        Ok(
            json!({"supported":true,"application":application,"canReveal":path.is_some(),"bundlePath":path,
            "microphone": dictation_microphone_status(), "screen_recording": screen, "accessibility": ax}),
        )
    }
    #[cfg(not(target_os = "macos"))]
    Ok(json!({"supported":false}))
}

pub(super) fn panel_url(grant: &str) -> Result<String, String> {
    if grant == "notifications" {
        return Ok("x-apple.systempreferences:com.apple.Notifications-Settings.extension".into());
    }
    let pane = match grant {
        "microphone" => "Privacy_Microphone",
        "accessibility" => "Privacy_Accessibility",
        "screen_recording" => "Privacy_ScreenCapture",
        "files" => "Privacy_FilesAndFolders",
        "disk" => "Privacy_AllFiles",
        _ => return Err("Unknown privacy panel".into()),
    };
    Ok(format!(
        "x-apple.systempreferences:com.apple.preference.security?{pane}"
    ))
}

async fn open(grant: &str) -> Result<(), String> {
    launch(vec![panel_url(grant)?]).await
}

pub(super) async fn reveal(path: Option<PathBuf>) -> Result<(), String> {
    let path = path.ok_or("Application bundle unavailable")?;
    launch(vec![
        "-R".into(),
        path.into_os_string()
            .into_string()
            .map_err(|_| "Invalid application path")?,
    ])
    .await
}

async fn launch(args: Vec<String>) -> Result<(), String> {
    let status = tokio::process::Command::new("/usr/bin/open")
        .args(args)
        .status()
        .await
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("open: {status}"))
    }
}

pub(super) async fn while_open<T>(
    page: &tokio_util::sync::CancellationToken,
    shutdown: &tokio_util::sync::CancellationToken,
    operation: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::select! {
        biased;
        _ = page.cancelled() => Err("Settings closed".into()),
        _ = shutdown.cancelled() => Err("Desktop closing".into()),
        result = operation => result,
    }
}

#[cfg(any(target_os = "macos", test))]
async fn request_microphone(
    start: impl FnOnce(*mut std::ffi::c_void, extern "C" fn(*mut std::ffi::c_void, bool)),
) -> Result<(), String> {
    let (send, recv) = tokio::sync::oneshot::channel::<bool>();
    extern "C" fn complete(context: *mut std::ffi::c_void, requested: bool) {
        // SAFETY: each Objective-C path invokes its completion exactly once.
        let sender = unsafe { Box::from_raw(context.cast::<tokio::sync::oneshot::Sender<bool>>()) };
        let _ = sender.send(requested);
    }
    start(Box::into_raw(Box::new(send)).cast(), complete);
    if recv.await.unwrap_or(false) {
        Ok(())
    } else {
        Err("Missing microphone usage description".into())
    }
}

pub(super) async fn desktop_action(action: &str, grant: &str) -> Result<(), String> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (action, grant);
        Err("Requires macOS".into())
    }
    #[cfg(target_os = "macos")]
    match action {
        "open" => open(grant).await,
        "request" if grant == "microphone" => {
            request_microphone(|context, callback| {
                // SAFETY: AVFoundation retains its completion block and invokes it exactly once.
                unsafe { maka_request_microphone(context, callback) }
            })
            .await
        }
        "request" => {
            let grant = grant.to_owned();
            // SAFETY: these APIs take no borrowed arguments. Authorization is requested only on explicit action.
            tokio::task::spawn_blocking(move || unsafe {
                match grant.as_str() {
                    "screen_recording" => {
                        CGRequestScreenCaptureAccess();
                        Ok(())
                    }
                    "accessibility" => {
                        maka_request_accessibility();
                        Ok(())
                    }
                    _ => Err("Unknown desktop grant".into()),
                }
            })
            .await
            .map_err(|e| e.to_string())?
        }
        _ => Err("Unknown permission action".into()),
    }
}

pub(super) async fn host_action(client: &Client, action: &str, grant: &str) -> Result<(), String> {
    use maka_host_runtime::application::host::protocol::{Request, Response};
    if !cfg!(target_os = "macos") {
        return Err("Requires macOS".into());
    }
    if !matches!(grant, "accessibility" | "screen_recording") {
        return Err("Unknown Host grant".into());
    }
    match action {
        "open" => open(grant).await,
        "request" => {
            let grant = serde_json::from_value(json!(grant)).map_err(|e| e.to_string())?;
            match client
                .local_owner_control(Request::RequestComputerPermission { grant })
                .await?
            {
                Response::ComputerPermissionRequested(result) => result,
                _ => Err("Unexpected Host permission response".into()),
            }
        }
        _ => Err("Unknown permission action".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn unanswered_consent_releases_shutdown_and_ignores_late_decision() {
        for closing_page in [false, true] {
            let page = tokio_util::sync::CancellationToken::new();
            let shutdown = tokio_util::sync::CancellationToken::new();
            let (started, callback) = tokio::sync::oneshot::channel();
            let tracker = tokio_util::task::TaskTracker::new();
            let wait_page = page.clone();
            let wait_shutdown = shutdown.clone();
            let task = tracker.spawn(async move {
                while_open(
                    &wait_page,
                    &wait_shutdown,
                    request_microphone(move |context, complete| {
                        started
                            .send((context.expose_provenance(), complete))
                            .unwrap();
                    }),
                )
                .await
            });
            let (context, complete) = callback.await.unwrap();
            tracker.close();
            if closing_page {
                page.cancel();
            } else {
                shutdown.cancel();
            }
            tokio::time::timeout(std::time::Duration::from_secs(1), tracker.wait())
                .await
                .expect("shutdown waited for a user decision");
            assert!(task.await.unwrap().is_err());
            // AVFoundation can still deliver the original completion after the page is gone.
            complete(std::ptr::with_exposed_provenance_mut(context), true);
        }
    }
    #[test]
    fn guide_requires_local_transport_and_the_admitted_state_domain() {
        assert!(local_subject("a", "a", "a", true));
        assert!(!local_subject("a", "a", "a", false));
        assert!(!local_subject("b", "b", "a", true));
        assert!(!local_subject("a", "b", "a", true));
    }
    #[test]
    fn panel_url_maps_allowlisted_grants() {
        assert_eq!(
            panel_url("notifications").unwrap(),
            "x-apple.systempreferences:com.apple.Notifications-Settings.extension"
        );
        assert_eq!(
            panel_url("microphone").unwrap(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
        );
        assert_eq!(
            panel_url("accessibility").unwrap(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        );
        assert_eq!(
            panel_url("screen_recording").unwrap(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
        );
        assert_eq!(
            panel_url("files").unwrap(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders"
        );
        assert_eq!(
            panel_url("disk").unwrap(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"
        );
        assert!(panel_url("camera").is_err());
        assert!(panel_url("notifications?id=com.example.app").is_err());
    }
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn desktop_action_rejects_request_for_notifications() {
        assert_eq!(
            desktop_action("request", "notifications").await,
            Err("Unknown desktop grant".into())
        );
    }
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn unsupported_desktop() {
        assert_eq!(desktop().unwrap(), json!({"supported":false}));
        assert!(desktop_grant("accessibility").is_err());
        assert!(desktop_app().1.is_none());
    }
    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn unsupported_desktop_action_rejects_notifications_open() {
        assert_eq!(
            desktop_action("open", "notifications").await,
            Err("Requires macOS".into())
        );
    }
}
