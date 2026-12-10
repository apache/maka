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

use crate::{
    BuildInfo,
    wsl::{
        ProvisionedWslRuntime, WslProvisionEvent, WslRuntimeError,
        linux::{self, Target},
    },
};
use maka_wsl_bridge::bootstrap::StaticBootstrapSettings;
use std::path::Path;
use tokio::process::Command;

pub const DEV_SSH_EXECUTABLE_ENV: &str = "MAKA_SSH_EXECUTABLE";

/// The factory must run the supplied Linux argv on the same SSH host and user,
/// without a PTY and with stdin forwarding enabled.
pub async fn provision_ssh_runtime<F>(
    command: impl Fn(&[&str]) -> Command + Sync,
    info: &BuildInfo,
    policy: Option<&maka_network::Policy>,
    cache_dir: &Path,
    override_root: Option<&str>,
    on_event: F,
) -> Result<ProvisionedWslRuntime, WslRuntimeError>
where
    F: FnMut(WslProvisionEvent),
{
    linux::provision_runtime(
        Target::Ssh(&command),
        info,
        policy,
        cache_dir,
        None,
        override_root,
        on_event,
    )
    .await
}

pub async fn bootstrap_ssh_root(
    command: impl Fn(&[&str]) -> Command + Sync,
    executable: &str,
    root: &str,
    settings: &StaticBootstrapSettings,
) -> Result<(), WslRuntimeError> {
    linux::bootstrap_root(Target::Ssh(&command), executable, root, settings).await
}
