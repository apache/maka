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
    platform::{ColorScheme, Environment, Idiom, Locale, LocaleSettings},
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
    let (locale, locale_settings) = host_locale();
    EngineConfig {
        viewport,
        environment: Environment {
            color_scheme: ColorScheme::Dark,
            idiom: Idiom::Terminal,
            window: viewport,
            locale,
            locale_settings,
            ..Default::default()
        },
        ..maka_workbench::configuration_with_media_roots(registry, runtime, media_roots)
    }
}

#[cfg(target_os = "macos")]
fn host_locale() -> (Locale, LocaleSettings) {
    nsh_platform_macos::system_locale_settings()
}

#[cfg(target_os = "windows")]
fn host_locale() -> (Locale, LocaleSettings) {
    nsh_platform_windows::system_locale_settings()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn host_locale() -> (Locale, LocaleSettings) {
    posix_locale_settings(
        |name| std::env::var(name).ok(),
        || {
            std::fs::read_link("/etc/localtime")
                .ok()
                .and_then(|target| nsh_core::platform::TimeZone::parse(&target.to_string_lossy()))
                .or_else(|| {
                    std::fs::read_to_string("/etc/timezone")
                        .ok()
                        .and_then(|name| nsh_core::platform::TimeZone::parse(name.trim()))
                })
        },
    )
}

#[cfg(any(test, not(any(target_os = "macos", target_os = "windows"))))]
fn posix_locale_settings(
    var: impl Fn(&str) -> Option<String>,
    system_time_zone: impl FnOnce() -> Option<nsh_core::platform::TimeZone>,
) -> (Locale, LocaleSettings) {
    use nsh_core::platform::{Languages, TimeZone};

    let non_empty = |name: &str| var(name).filter(|value| !value.is_empty());
    let language_list = non_empty("LANGUAGE").unwrap_or_default();
    let locale = ["LC_ALL", "LC_TIME", "LC_NUMERIC", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| non_empty(name))
        .map(|value| Locale::parse(&value).unwrap_or_default())
        .or_else(|| language_list.split(':').find_map(Locale::parse))
        .unwrap_or_default();

    let regional_of = |category: &str| {
        ["LC_ALL", category, "LANG"]
            .iter()
            .find_map(|name| non_empty(name))
            .map_or_else(
                || LocaleSettings::of(locale),
                |value| LocaleSettings::parse(&value),
            )
    };
    let units = regional_of("LC_MEASUREMENT");
    let mut settings = regional_of("LC_TIME");
    settings.measurement_system = units.measurement_system;
    settings.temperature_unit = units.temperature_unit;
    settings.languages =
        Languages::parse(language_list.split(':')).unwrap_or_else(|| Languages::one(locale));
    settings.time_zone = TimeZone::posix(var("TZ").as_deref(), system_time_zone);
    (locale, settings)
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

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::platform::{HourCycle, TimeZone};

    #[test]
    fn posix_locale_settings_reads_timezone_and_regional_categories() {
        type EnvLookup = Box<dyn Fn(&str) -> Option<String>>;
        let env = |pairs: &[(&str, &str)]| -> EnvLookup {
            let pairs: Vec<(String, String)> = pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect();
            Box::new(move |key: &str| {
                pairs
                    .iter()
                    .find(|(name, _)| name == key)
                    .map(|(_, value)| value.clone())
            })
        };

        let (locale, settings) = posix_locale_settings(
            env(&[
                ("LANG", "zh_CN.UTF-8"),
                ("LC_TIME", "de_DE.UTF-8"),
                ("LANGUAGE", "zh_CN:en_US"),
                ("TZ", "Asia/Shanghai"),
            ]),
            || TimeZone::parse("Europe/Berlin"),
        );
        assert_eq!(locale, Locale::parse("de_DE.UTF-8").unwrap());
        assert_eq!(settings.hour_cycle, HourCycle::H23);
        assert_eq!(settings.time_zone.as_str(), "Asia/Shanghai");
        assert_eq!(settings.languages.as_slice()[0].as_str(), "zh-CN");

        let (_, fallback) = posix_locale_settings(env(&[("LANG", "en_US.UTF-8")]), || {
            TimeZone::parse("America/New_York")
        });
        assert_eq!(fallback.hour_cycle, HourCycle::H12);
        assert_eq!(fallback.time_zone.as_str(), "America/New_York");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn configuration_populates_host_locale_settings() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let config = configuration(
            nsh_core::element::Registry::new(),
            rt.handle().clone(),
            Vec::new(),
        );
        let (expected_locale, expected_settings) = nsh_platform_macos::system_locale_settings();
        assert_eq!(config.environment.locale, expected_locale);
        assert_eq!(config.environment.locale_settings, expected_settings);
    }
}
