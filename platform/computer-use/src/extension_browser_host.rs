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

//! Maka browser extension-host bootstrap, before CLI logging or async startup.

/// Select the installed extension-host entrypoint before CLI logging or async
/// startup. Explicit \`maka browser ...\` commands are parsed by the CLI.
pub fn bootstrap() -> Option<std::process::ExitCode> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("browser")) {
        return None;
    }
    #[cfg(feature = "native-desktop")]
    {
        cua_driver_core::browser::extension_process::bootstrap_installed()
    }
    #[cfg(not(feature = "native-desktop"))]
    {
        let extension = std::env::args_os()
            .nth(1)
            .and_then(|arg| arg.into_string().ok())
            .is_some_and(|arg| arg.starts_with("chrome-extension://"));
        if extension {
            eprintln!("Maka browser connector requires a build with native-desktop enabled");
            Some(std::process::ExitCode::FAILURE)
        } else {
            None
        }
    }
}

/// Run an explicit \`maka browser ...\` setup command parsed by the CLI.
pub async fn run_setup(arguments: Vec<std::ffi::OsString>) -> std::process::ExitCode {
    #[cfg(feature = "native-desktop")]
    {
        match tokio::task::spawn_blocking(move || {
            cua_driver_core::browser::extension_process::bootstrap_setup(&arguments)
        })
        .await
        {
            Ok(Some(code)) => code,
            Ok(None) => {
                eprintln!("Maka browser setup: unsupported command");
                std::process::ExitCode::FAILURE
            }
            Err(error) => {
                eprintln!("Maka browser setup: {error}");
                std::process::ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(feature = "native-desktop"))]
    {
        let _ = arguments;
        eprintln!("Maka browser connector requires a build with native-desktop enabled");
        std::process::ExitCode::FAILURE
    }
}

/// Idempotently register or refresh the current executable path for the
/// official Chrome Web Store Maka extension across installed Chromium browsers
/// on a background OS thread without blocking startup.
pub fn sync_official_registration_in_background() {
    #[cfg(feature = "native-desktop")]
    {
        let _ = std::thread::Builder::new()
            .name("maka-ext-reg".into())
            .spawn(|| {
                if let Err(error) =
                    cua_driver_core::browser::extension_process::sync_official_registration()
                {
                    tracing::debug!(%error, "official browser extension registration sync skipped");
                }
            });
    }
}
