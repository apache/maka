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

use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::{mpsc::UnboundedSender, oneshot::Sender};

#[cfg(unix)]
type ExecutableIdentity = (u64, u64);

#[cfg(windows)]
type ExecutableIdentity = std::path::PathBuf;

static STARTED_EXECUTABLE: OnceLock<ExecutableIdentity> = OnceLock::new();

#[cfg(unix)]
fn executable_identity() -> Option<ExecutableIdentity> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let file = std::fs::metadata(std::env::current_exe().ok()?).ok()?;
    (file.is_file() && file.permissions().mode() & 0o111 != 0).then(|| (file.dev(), file.ino()))
}

#[cfg(windows)]
fn executable_identity() -> Option<ExecutableIdentity> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    exe.is_file().then_some(exe)
}

pub(crate) fn remember_executable() {
    if let Some(id) = executable_identity() {
        let _ = STARTED_EXECUTABLE.set(id);
    }
}

// Set only after the ordinary Quit path accepted the request.
static RESTARTING: AtomicBool = AtomicBool::new(false);
static DIRECT_LAUNCH: AtomicBool = AtomicBool::new(false);

pub(crate) fn is_restarting() -> bool {
    RESTARTING.load(Ordering::Acquire)
}

pub(crate) fn enable_direct_relaunch() {
    DIRECT_LAUNCH.store(true, Ordering::Release);
}

pub(crate) fn launcher_supported() -> bool {
    std::env::var(maka_updater::RELAUNCH_SUPPORTED_ENV).as_deref() == Ok("1")
}

pub(crate) fn can_advertise() -> bool {
    (launcher_supported() || DIRECT_LAUNCH.load(Ordering::Acquire))
        && STARTED_EXECUTABLE.get().is_some()
}

fn supported() -> bool {
    can_advertise() && executable_identity().is_some_and(|id| STARTED_EXECUTABLE.get() == Some(&id))
}

#[cfg(target_os = "macos")]
fn dispatch_restart(
    call: Sender<Result<(), String>>,
    updater: Arc<crate::updater::Controller>,
    _exit: UnboundedSender<()>,
) {
    use dispatch2::DispatchQueue;
    use nsh_platform_macos::objc2::MainThreadMarker;

    DispatchQueue::main().exec_async(move || {
        let mtm = MainThreadMarker::new().expect("restart runs on AppKit's main thread");
        if !updater.reserve_desktop_restart() {
            let _ = call.send(Err("An update or restart is in progress".into()));
            return;
        }
        if nsh_platform_macos::try_quit_for_relaunch(mtm) {
            RESTARTING.store(true, Ordering::Release);
            let _ = call.send(Ok(()));
        } else {
            updater.cancel_desktop_restart();
            let _ = call.send(Err("The desktop could not complete its normal quit".into()));
        }
    });
}

#[cfg(not(target_os = "macos"))]
fn dispatch_restart(
    call: Sender<Result<(), String>>,
    updater: Arc<crate::updater::Controller>,
    exit: UnboundedSender<()>,
) {
    if !updater.reserve_desktop_restart() {
        let _ = call.send(Err("An update or restart is in progress".into()));
        return;
    }
    RESTARTING.store(true, Ordering::Release);
    if exit.send(()).is_ok() {
        let _ = call.send(Ok(()));
    } else {
        RESTARTING.store(false, Ordering::Release);
        updater.cancel_desktop_restart();
        let _ = call.send(Err("The desktop is already closing".into()));
    }
}

pub(crate) fn restart(
    call: Sender<Result<(), String>>,
    updater: Arc<crate::updater::Controller>,
    exit: UnboundedSender<()>,
) {
    if !can_advertise() {
        let _ = call.send(Err("The current launcher cannot reopen this desktop".into()));
        return;
    }
    let runtime = updater.runtime().clone();
    runtime.spawn(async move {
        let ok = tokio::task::spawn_blocking(supported)
            .await
            .unwrap_or(false);
        if !ok {
            let _ = call.send(Err("The current launcher cannot reopen this desktop".into()));
            return;
        }
        dispatch_restart(call, updater, exit);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remember_and_direct_relaunch_enable_support() {
        remember_executable();
        enable_direct_relaunch();
        assert!(can_advertise());
        assert!(supported());
    }
}
