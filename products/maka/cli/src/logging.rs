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

//! Process logging belongs to executable entry, before runtime/store startup.

pub(super) fn initialize_for(cli: &crate::args::Cli) -> Result<(), maka_host_runtime::HostError> {
    if cli.logs_to_stderr() {
        return initialize(cli.is_relay());
    }
    #[cfg(not(target_os = "macos"))]
    if cli.is_terminal_shell() {
        return maka_terminal_shell::entry::initialize_terminal_interaction();
    }
    Ok(())
}

fn initialize(standalone_relay: bool) -> Result<(), maka_host_runtime::HostError> {
    use tracing_subscriber::{
        filter::{LevelFilter, Targets},
        layer::SubscriberExt,
        util::SubscriberInitExt,
    };
    // Upstream relay diagnostics can contain arbitrary response and health text.
    let mut targets = Targets::new()
        .with_default(LevelFilter::WARN)
        .with_target("maka::startup", LevelFilter::INFO);
    if !standalone_relay {
        targets = targets
            .with_target("iroh::socket::transports::relay", LevelFilter::OFF)
            .with_target("iroh_relay", LevelFilter::OFF);
    }
    tracing_subscriber::fmt()
        .with_max_level(LevelFilter::INFO)
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .finish()
        .with(targets)
        .try_init()?;
    Ok(())
}

/// Task-owned passive extension RPC metadata only. The extension bootstrap precedes
/// normal logging, and stdout must remain the exact extension-message protocol.
pub(super) fn initialize_extension_browser_trace_if_requested() {
    if !extension_browser_trace_requested(
        std::env::var_os("MAKA_EXTENSION_RPC_TRACE").as_deref(),
        std::env::args_os().nth(1).as_deref(),
    ) {
        return;
    }
    if initialize_extension_browser_trace_subscriber().is_err() {
        // Collection failure invalidates the experiment, not extension behavior.
        eprintln!("extension RPC phase trace subscriber unavailable");
    }
}

fn initialize_extension_browser_trace_subscriber() -> Result<(), maka_host_runtime::HostError> {
    use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};
    let targets = tracing_subscriber::filter::Targets::new().with_target(
        "maka::extension_rpc_phase",
        tracing_subscriber::filter::LevelFilter::TRACE,
    );
    tracing_subscriber::fmt()
        .with_max_level(tracing_subscriber::filter::LevelFilter::TRACE)
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .finish()
        .with(targets)
        .try_init()?;
    Ok(())
}

fn extension_browser_trace_requested(
    value: Option<&std::ffi::OsStr>,
    origin: Option<&std::ffi::OsStr>,
) -> bool {
    value == Some(std::ffi::OsStr::new("1"))
        && origin
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|origin| origin.starts_with("chrome-extension://"))
}

/// Keep operator-only output off the diagnostics stream published by HostLogs.
pub(super) fn operator_stderr() -> std::io::Result<std::fs::File> {
    let stderr = std::io::stderr();
    #[cfg(unix)]
    let owned = std::os::fd::AsFd::as_fd(&stderr).try_clone_to_owned()?;
    #[cfg(windows)]
    let owned = std::os::windows::io::AsHandle::as_handle(&stderr).try_clone_to_owned()?;
    Ok(owned.into())
}

/// Dedicated Host processes keep stderr attached through final error reporting
/// and runtime shutdown. The caller supplies an already validated append file.
pub(super) fn capture(file: std::fs::File) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::{AsRawFd, IntoRawFd};
        // A caller may have started with stderr closed, so opening the capture
        // can itself allocate fd 2. Transfer that descriptor instead of closing
        // it when File drops, and give it ordinary stdio inheritance semantics.
        if file.as_raw_fd() == libc::STDERR_FILENO {
            // SAFETY: the owned file is the live stderr descriptor.
            if unsafe { libc::fcntl(libc::STDERR_FILENO, libc::F_SETFD, 0) } == -1 {
                return Err(std::io::Error::last_os_error());
            }
            let _ = file.into_raw_fd();
            return Ok(());
        }
        // SAFETY: both descriptors are valid; dup2 leaves stderr owning its own
        // reference after the original File is dropped.
        if unsafe { libc::dup2(file.as_raw_fd(), libc::STDERR_FILENO) } == -1 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, SetStdHandle};
        // SetStdHandle borrows the handle. Statics are not dropped at shutdown;
        // the OS closes it after the last process error has been written.
        static STDERR: std::sync::OnceLock<std::io::Result<std::fs::File>> =
            std::sync::OnceLock::new();
        STDERR
            .get_or_init(|| {
                // SAFETY: STDERR retains the owned file until process exit.
                if unsafe { SetStdHandle(STD_ERROR_HANDLE, file.as_raw_handle()) } == 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(file)
                }
            })
            .as_ref()
            .map(|_| ())
            .map_err(|error| std::io::Error::new(error.kind(), error.to_string()))
    }
}
