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

use super::{Deployment, ExistingDeployment, Install, Mode, activation};
use crate::{
    access,
    args::{OutputMode, root_flag_suffix},
    host_client::LiveHost,
};
use clap::Args;
use maka_host_runtime::HostError;
use serde::Serialize;

#[derive(Args)]
pub(crate) struct Setup {
    #[command(flatten)]
    installation: Install,
    /// Prepare a short-lived credential for this remote Desktop principal.
    #[arg(long)]
    principal: Option<String>,
    /// Reserve the result line so an interactive launcher can hide pairing secrets.
    #[arg(long)]
    framed: bool,
    /// Print raw JSON even in an interactive terminal.
    #[arg(long)]
    json: bool,
}

// Contains a secret when pairing; never log or derive Debug.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    deployment: Deployment,
    host: LiveHost,
    #[serde(skip_serializing_if = "Option::is_none")]
    pairing: Option<access::Pairing>,
}

impl Setup {
    pub async fn run(self, stdout_tty: bool) -> Result<(), HostError> {
        let explicit_root = self
            .installation
            .explicit_root()
            .map(std::path::Path::to_owned);
        let pairing_input = self.principal.map(access::pairing_input).transpose()?;
        let (mut deployment, mut lease) =
            self.installation.install(ExistingDeployment::Reuse).await?;
        let dir = super::directory(&deployment.root_id)?;
        if super::query::pending(&dir, &deployment).await?.is_some() {
            let root_id = super::RootId(deployment.root_id.clone());
            drop(lease);
            super::update::recover_pending(&root_id).await?;
            (deployment, lease) = activation::prepare(&root_id).await?;
        }
        // Keep the same executor lease through activation and credential delivery.
        // A failed response does not undo an installation or grant reinstall rights.
        let (mut client, host) = activation::connect_or_launch(&deployment, lease.clone()).await?;
        let pairing = match pairing_input {
            Some(input) => Some(access::prepare(&mut client, input).await?),
            None => None,
        };
        lease.validate()?;
        let receipt = Receipt {
            deployment,
            host,
            pairing,
        };
        if self.framed || OutputMode::resolve(self.json, stdout_tty) == OutputMode::Json {
            let json = serde_json::to_string(&receipt)?;
            let prefix = if self.framed {
                "__MAKA_NATIVE_HOST_SETUP__"
            } else {
                ""
            };
            println!("{prefix}{json}");
        } else {
            print!("{}", format_human(&receipt, explicit_root.as_deref()));
        }
        drop(client);
        Ok(())
    }
}

fn format_human(receipt: &Receipt, explicit_root: Option<&std::path::Path>) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    let root_flag = root_flag_suffix(explicit_root);
    let mode = match receipt.deployment.mode {
        Mode::OnDemand => "on-demand",
        Mode::Supervised => "supervised",
    };
    let _ = writeln!(out, "Maka Host ready ({mode})");
    let _ = writeln!(out, "  Root ID:   {}", receipt.deployment.root_id);
    let _ = writeln!(
        out,
        "  Root dir:  {}",
        receipt.deployment.root_path.display()
    );
    let _ = writeln!(
        out,
        "  Host:      pid {} · ws://127.0.0.1:{}/runtime-host",
        receipt.host.pid, receipt.host.port
    );
    if let Some(pairing) = &receipt.pairing {
        let _ = writeln!(out, "  Pairing:   credentialId={}", pairing.credential_id);
        let _ = writeln!(out, "  Secret:    {}", pairing.credential);
    }
    let _ = writeln!(out, "Next steps:");
    let _ = writeln!(
        out,
        "  Join a Maka Server:    maka host join --invite-link '<INVITE_LINK>'{root_flag}"
    );
    let _ = writeln!(
        out,
        "  Use a Public Relay:    maka host relay set <RELAY_URL>{root_flag}"
    );
    let _ = writeln!(
        out,
        "  Inspect Host logs:     maka host logs --root-id {}",
        receipt.deployment.root_id
    );
    out
}
