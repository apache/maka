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

//! Runs the NSH application against one launcher-selected public Host.

use crate::terminal;
use maka_host_runtime::application::host::startup;
use maka_workbench::bindings::Bindings;
use nsh_core::{
    Points, Size,
    platform::{ColorScheme, Environment, Idiom},
};
use nsh_engine::EngineConfig;
use std::{
    io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub use crate::args::Args;

impl Args {
    fn root_path(&self) -> Result<PathBuf, String> {
        if let Some(root) = &self.root {
            return std::path::absolute(root).map_err(|error| error.to_string());
        }
        #[cfg(unix)]
        let home = std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
            .ok_or("home directory unavailable; select --root")?;
        #[cfg(windows)]
        let home = maka_sandbox::account_home().map_err(|error| error.to_string())?;
        Ok(home.join(".maka/application/host"))
    }

    /// Runs against the selected public Host using the caller's Tokio runtime.
    /// On macOS the caller must poll this future on the OS main thread.
    /// Host cleanup completes before an error is returned to the caller.
    pub async fn run(self) -> Result<(), String> {
        let launcher = std::env::current_exe().map_err(|error| error.to_string())?;
        self.run_with_launcher(launcher).await
    }

    /// Runs on the calling main thread, starting the Host through `launcher`.
    pub async fn run_with_launcher(self, launcher: PathBuf) -> Result<(), String> {
        let presentation = self.validate()?;
        let stop = Arc::new(AtomicBool::new(false));
        // Install before opening any Host session or entering terminal modes.
        let mut signals = Signals::watch(stop.clone()).map_err(|error| error.to_string())?;
        let path = self.root_path()?;
        let mut native = tokio::select! {
            result = startup::connect_root(&launcher, &path) => result?,
            _ = &mut signals.0 => return Ok(()),
        };
        if stop.load(Ordering::Acquire) {
            return native.close().await;
        }
        let (client, client_directory) =
            maka_workbench::host::admit(native, &path, "terminal").await?;
        let runtime = tokio::runtime::Handle::current();
        let bindings = Bindings::new(client, runtime.clone());
        let root_dir = client_directory.parent().unwrap_or(&path);
        let mut media_roots = vec![root_dir.join("plugin-data")];
        if let Some(cache) = maka_workbench::note_asset_cache_dir() {
            media_roots.push(cache);
        }
        let mut config = configuration(bindings.registry(self.session), runtime, media_roots);
        config.context = config.context.with(bindings.reload());
        config.data_dir = Some(client_directory);
        config.assets = Some(bindings.assets());
        config.chunk_loader = Some(bindings.chunk_loader());
        let (jobs, mut native_jobs) = tokio::sync::mpsc::unbounded_channel::<terminal::NativeJob>();
        let result = if stop.load(Ordering::Acquire) {
            Ok(())
        } else {
            let mut transport = tokio::task::spawn_blocking(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    terminal::run(config, stop.clone(), jobs, presentation)
                }));
                stop.store(true, Ordering::Release);
                result.unwrap_or_else(|panic| {
                    let message = panic
                        .downcast_ref::<&str>()
                        .copied()
                        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
                        .unwrap_or("unknown panic");
                    Err(format!("terminal worker panicked: {message}"))
                })
            });
            loop {
                tokio::select! {
                    result = &mut transport => break result
                        .unwrap_or_else(|error| Err(format!("terminal worker: {error}"))),
                    Some(job) = native_jobs.recv() => {
                        // The launcher directly block_on's this future on the OS
                        // main thread. AppKit construction, pumping and destruction
                        // stay here; neither transport nor Host IO waits on drawing.
                        job();
                    }
                }
            }
        };
        // Restore terminal modes before closing the admitted Host scope.
        let cleanup = bindings
            .close()
            .await
            .map_err(|error| format!("terminal Host cleanup: {error}"));
        let errors: Vec<_> = [result, cleanup]
            .into_iter()
            .filter_map(Result::err)
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

fn configuration(
    registry: nsh_core::element::Registry,
    runtime: tokio::runtime::Handle,
    media_roots: Vec<PathBuf>,
) -> EngineConfig {
    let viewport = Size::new(Points(960.0), Points(640.0));
    EngineConfig {
        viewport,
        environment: Environment {
            color_scheme: ColorScheme::Dark,
            idiom: Idiom::Terminal,
            window: viewport,
            ..Default::default()
        },
        ..maka_workbench::configuration_with_media_roots(registry, runtime, media_roots)
    }
}

struct Signals(tokio::task::JoinHandle<()>);
impl Signals {
    fn watch(stop: Arc<AtomicBool>) -> io::Result<Self> {
        #[cfg(unix)]
        let (mut interrupt, mut terminate) = (
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?,
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?,
        );
        #[cfg(windows)]
        let (mut interrupt, mut terminate) = (
            tokio::signal::windows::ctrl_c()?,
            tokio::signal::windows::ctrl_break()?,
        );
        Ok(Self(tokio::spawn(async move {
            tokio::select! { _ = interrupt.recv() => {}, _ = terminate.recv() => {} }
            stop.store(true, Ordering::Release);
        })))
    }
}
impl Drop for Signals {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Explicit terminal diagnostics stay in a file and include no text or keys.
pub fn initialize_terminal_interaction() -> Result<(), maka_host_runtime::HostError> {
    use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

    let Some(path) = std::env::var_os("MAKA_TERMINAL_INTERACTION_LOG") else {
        return Ok(());
    };
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    let level = tracing_subscriber::filter::LevelFilter::DEBUG;
    let targets = tracing_subscriber::filter::Targets::new()
        .with_target("nsh::interaction", level)
        .with_target("nsh::scroll", level);
    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_ansi(false)
        .with_writer(std::sync::Mutex::new(file))
        .finish()
        .with(targets)
        .try_init()?;
    Ok(())
}
