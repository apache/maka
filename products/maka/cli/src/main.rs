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

use clap::Parser;
mod access;
mod acp;
mod activation;
mod application;
mod args;
mod candidate;
mod checkpoint;
mod code;
mod deployment;
mod desktop;
mod distribution;
mod endpoint;
mod host_client;
mod host_relay;
mod initialize;
mod logging;
mod operation;
mod relay;
mod room;
mod run;
mod sandbox;
mod serve;
mod server;
mod signals;
mod startup;
#[cfg(target_os = "macos")]
#[path = "../../terminal-shell/src/args.rs"]
mod terminal_args;
#[cfg(not(target_os = "macos"))]
use maka_terminal_shell::args as terminal_args;
mod update;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
mod wsl_stdio;

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(maka_wsl_bridge::HELPER))
    {
        return wsl_stdio::entry();
    }
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(maka_agent_native::FRONT_HELPER))
    {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .and_then(|rt| {
                let result = rt.block_on(maka_agent_native::serve_front());
                rt.shutdown_background();
                result
            });
        if let Err(error) = result {
            eprintln!("agy ACP owner: {error}");
            return std::process::ExitCode::FAILURE;
        }
        return std::process::ExitCode::SUCCESS;
    }
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(maka_process::isolated::HELPER))
    {
        let mut args = std::env::args_os().skip(2).peekable();
        let resource = args.next();
        #[cfg(windows)]
        let state_root = if args.peek().is_some_and(|arg| arg == "--root") {
            args.next();
            Some(args.next().map(std::path::PathBuf::from))
        } else {
            None
        };
        let result = match (resource, args.next()) {
            #[cfg(windows)]
            (Some(role), Some(resource))
                if role == "--snapshot" && args.next().is_none() && state_root.is_none() =>
            {
                maka_process::isolated::run_snapshot(std::path::Path::new(&resource))
            }
            (Some(probe), None) if probe == maka_process::isolated::PROBE => {
                return std::process::ExitCode::SUCCESS;
            }
            (Some(resource), None) => tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .and_then(|runtime| {
                    let sandbox_runtime = maka_process::isolated::SandboxRuntime::default();
                    #[cfg(target_os = "linux")]
                    let sandbox_runtime =
                        sandbox_runtime.with_network_helper(std::env::current_exe()?);
                    #[cfg(windows)]
                    let sandbox_runtime = match state_root {
                        Some(Some(root)) if root.is_absolute() => sandbox_runtime.with_backend(
                            std::sync::Arc::new(maka_host_runtime::sandbox::windows::Backend::new(
                                &root,
                                &std::env::current_exe()?,
                            )),
                        ),
                        _ => {
                            return Err(std::io::Error::other(
                                "isolated helper requires an absolute StateRoot",
                            ));
                        }
                    };
                    let result = runtime.block_on(maka_process::isolated::run_helper(
                        std::path::Path::new(&resource),
                        &sandbox_runtime,
                    ));
                    // Tokio's stdin read can outlive its cancelled relay; this process exits next.
                    runtime.shutdown_background();
                    result
                }),
            _ => Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "expected exactly one isolated task resource path",
            )),
        };
        return match result {
            Ok(code) => std::process::exit(code),
            Err(error) => {
                eprintln!("isolated task helper: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    logging::initialize_extension_browser_trace_if_requested();
    if let Some(exit) = maka_computer_use::extension_browser_host::bootstrap() {
        return exit;
    }
    maka_computer_use::desktop::enable_process_dpi_awareness();
    if let Some(exit) = maka_computer_use::cursor::bootstrap() {
        return exit;
    }
    if let Some(exit) = maka_computer_use::desktop::bootstrap() {
        return exit;
    }
    maka_computer_use::desktop::register_windows_helper(distribution::windows_helper);
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(
            maka_process::network_namespace::HELPER,
        ))
    {
        let mut args = std::env::args_os().skip(2).peekable();
        let result = match (
            args.next()
                .and_then(|fd| fd.to_str().and_then(|fd| fd.parse().ok())),
            args.next(),
        ) {
            (Some(fd), Some(executable)) => {
                // This branch runs before the runtime or any worker thread.
                // The only inherited non-stdio fd belongs to trusted bootstrap.
                unsafe {
                    maka_process::network_namespace::enter(
                        fd,
                        std::path::Path::new(&executable),
                        args.collect(),
                    )
                }
            }
            _ => Err(std::io::Error::other("invalid network namespace bootstrap")),
        };
        if let Err(error) = result {
            eprintln!("sandbox network setup: {error}");
        }
        return std::process::ExitCode::FAILURE;
    }
    #[cfg(windows)]
    // Set once before threads or helpers start: native startup failures must
    // produce exit status, not a modal dialog that blocks a headless Host.
    unsafe {
        use windows_sys::Win32::System::Diagnostics::Debug::{
            SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
        };
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
    }
    #[cfg(windows)]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(
            maka_host_runtime::sandbox::windows::READ_PREPARATION,
        ))
    {
        let mut args = std::env::args_os().skip(2).peekable();
        let result = match (args.next(), args.next()) {
            (Some(root), None) => maka_host_runtime::sandbox::windows::prepare_default_reads(
                std::path::Path::new(&root),
            ),
            _ => Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid read preparation root",
            )),
        };
        return match result {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("sandbox read preparation: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    #[cfg(windows)]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(
            maka_process::bootstrap::DESKTOP_BOOTSTRAP,
        ))
    {
        return match unsafe { maka_process::bootstrap::serve_desktop() } {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("desktop preparation: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    #[cfg(windows)]
    {
        let role = std::env::args_os().nth(1);
        let role = role.as_deref().and_then(std::ffi::OsStr::to_str);
        if let Some(
            role @ (maka_process::bootstrap::RUNNER
            | maka_process::bootstrap::MXC_HELPER
            | maka_process::bootstrap::ELEVATED_SETUP),
        ) = role
        {
            return match sandbox_helper(role) {
                Ok(()) => std::process::ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("sandbox helper: {error}");
                    std::process::ExitCode::FAILURE
                }
            };
        }
    }
    let cli = args::Cli::parse();
    #[cfg(unix)]
    if cli.is_host_service()
        && let Some(path) = maka_process::login_path::resolve()
    {
        // Services inherit the manager's PATH, not the launcher's.
        // SAFETY: Host argument parsing starts no threads; logging and Tokio start below.
        unsafe { std::env::set_var("PATH", path) };
    }
    #[cfg(target_os = "linux")]
    if cli.is_terminal_shell()
        && std::path::Path::new("/dev/dxg").exists()
        && [
            "GALLIUM_DRIVER",
            "MESA_LOADER_DRIVER_OVERRIDE",
            "LIBGL_ALWAYS_SOFTWARE",
            "LIBGL_ALWAYS_INDIRECT",
        ]
        .iter()
        .all(|name| std::env::var_os(name).is_none())
    {
        // WSL's GPU bridge is available; prefer it over Mesa's software default.
        // SAFETY: This synchronous entry precedes logging, Tokio and the UI/GPU.
        // Normal cursor/desktop bootstraps only register executable/resolver
        // state; their helper paths return from main instead of reaching here.
        // Terminal-shell argument parsing starts no workers. No other thread
        // can read the environment while this process-local default is set.
        unsafe { std::env::set_var("GALLIUM_DRIVER", "d3d12") };
    }
    if let Err(error) = logging::initialize_for(&cli) {
        eprintln!("logging startup: {error}");
        return std::process::ExitCode::FAILURE;
    }
    match build_runtime() {
        Ok(runtime) => runtime.block_on(run(cli)),
        Err(error) => {
            if cli.is_terminal_shell() {
                terminal_args::report_error(format!("runtime startup: {error}"));
            } else {
                eprintln!("runtime startup: {error}");
            }
            std::process::ExitCode::FAILURE
        }
    }
}

const WORKER_THREAD_STACK_SIZE: usize = 8 * 1024 * 1024;

fn build_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        // Match the 8 MiB main-thread stack (`/STACK:8388608` on Windows MSVC
        // and the default on Linux/macOS) so deep async call chains on worker
        // threads do not hit Rust's 2 MiB default thread stack limit.
        .thread_stack_size(WORKER_THREAD_STACK_SIZE)
        .enable_all()
        .build()
}

#[cfg(windows)]
fn sandbox_helper(role: &str) -> std::io::Result<()> {
    let mut args = std::env::args().skip(2);
    let invalid =
        || std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid helper endpoint");
    let endpoint = args
        .next()
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    let host = args
        .next()
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    if args.next().is_some() {
        return Err(invalid());
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            if role == maka_process::bootstrap::RUNNER {
                return maka_process::bootstrap::serve_runner(endpoint, host).await;
            }
            if role == maka_process::bootstrap::MXC_HELPER {
                return maka_process::bootstrap::serve_mxc(endpoint, host).await;
            }
            let request = maka_process::bootstrap::receive_administrative::<
                maka_host_runtime::sandbox::windows::Provision,
            >(endpoint, host)
            .await?;
            // This single-purpose process owns accepted setup through its
            // durable commit, independently of the parent's connection.
            let response = request
                .value
                .apply(&request.caller)
                .map_err(|error| error.to_string());
            request.respond(&response).await
        })
}

async fn run(cli: args::Cli) -> std::process::ExitCode {
    let error_exit = cli.error_exit_code();
    let terminal = cli.is_terminal_shell();
    let result = cli.run().await;
    match result {
        Err(error) => {
            if terminal {
                terminal_args::report_error(error.to_string());
            } else {
                eprintln!("{error}");
            }
            // Let Tokio wait for accepted blocking work to finish before the OS
            // releases its leases. A reported timeout does not cancel that work.
            std::process::ExitCode::from(error_exit)
        }
        Ok(exit) => exit,
    }
}

#[cfg(test)]
mod tests {
    use super::build_runtime;

    #[inline(never)]
    fn recurse_with_stack(depth: usize, acc: u8) -> u8 {
        let mut frame = [acc; 16 * 1024];
        let index = depth % frame.len();
        let byte = std::hint::black_box(&mut frame)[index];
        if depth == 0 {
            byte
        } else {
            let next = recurse_with_stack(depth - 1, byte.wrapping_add(1));
            std::hint::black_box(frame[0]).wrapping_add(next)
        }
    }

    #[test]
    fn runtime_worker_threads_exceed_default_two_mib_stack() {
        let runtime = build_runtime().expect("build CLI Tokio runtime");
        let caller = std::thread::current().id();
        // 193 * 16 KiB (~3 MiB) of live stack frames overflows Rust's 2 MiB
        // default worker thread stack while fitting comfortably in 8 MiB.
        let sum = runtime.block_on(async {
            tokio::spawn(async move {
                assert_ne!(
                    std::thread::current().id(),
                    caller,
                    "spawned task must execute on a Tokio worker thread"
                );
                recurse_with_stack(192, 1)
            })
            .await
            .expect("worker task should not overflow stack")
        });
        let expected = (1u8..=193u8).fold(0u8, u8::wrapping_add);
        assert_eq!(sum, expected);
    }
}
