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

//! Unified single-binary black-box harness for `maka-cli`.
//!
//! Consolidates the CLI integration, reopen, external-job, and seeded micro-chaos suites
//! into one Cargo test target so post-merge CI links the heavy workspace graph once instead
//! of six separate times.

use std::path::PathBuf;

// Nextest remaps these paths when replaying an archived build.
pub(crate) fn maka_executable() -> PathBuf {
    std::env::var_os("CARGO_BIN_EXE_maka")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_maka")))
}

pub(crate) fn executable_tempdir() -> tempfile::TempDir {
    let executable = maka_executable();
    tempfile::tempdir_in(
        executable
            .parent()
            .expect("the Maka test executable has a parent directory"),
    )
    .expect("create fixture on the same filesystem as the actual Maka executable")
}

#[allow(dead_code)]
#[path = "../support/host.rs"]
pub(crate) mod host_support;

mod host_diagnostics;
#[cfg(unix)]
mod activation;
mod candidate;
mod initialize;
#[cfg(target_os = "linux")]
mod network_sandbox;
#[cfg(unix)]
mod peer_access;
#[cfg(unix)]
mod remote_transport;
#[cfg(unix)]
mod room_invite;
mod run;
mod sandbox;
mod startup;
mod terminal_shell;

#[path = "../bot_watch.rs"]
mod bot_watch;

#[path = "../retirement_recovery.rs"]
mod retirement_recovery;

#[cfg(unix)]
#[path = "../codemode_reopen.rs"]
mod codemode_reopen;
#[path = "../external_jobs.rs"]
mod external_jobs;
#[cfg(unix)]
#[path = "../journal_recovery.rs"]
mod journal_recovery;
#[cfg(unix)]
#[path = "../mainline_reopen.rs"]
mod mainline_reopen;
#[cfg(unix)]
#[path = "../producer_reopen.rs"]
mod producer_reopen;
