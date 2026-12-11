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

use clap::Args as ClapArgs;
use maka_agent_facts::{
    cells::{CellId, CellVmBinding},
    durable::{LocalProcessTarget, ModelAttemptId, RunId, UnixMillis},
};
use maka_agent_state::{DriverDomain, Store};
use maka_event_log::root::{RootNamespaces, RootOwner};
use maka_host_runtime::HostError;
use maka_process::lifetime::{ProcessIdentity, ProcessObservation, observe};
use serde_json::Value;
use std::{sync::Arc, time::SystemTime};
use uuid::Uuid;

#[derive(ClapArgs)]
#[command(group(clap::ArgGroup::new("target").required(true).args(["attempt", "cell"])))]
#[command(
    long_about = "Record an operator disposition for one original ModelReader or Cell VM whose persisted process identity predates host evidence. The Root must already be stopped and have the current database schema. No Host is started or stopped, and no remote outcome is recorded."
)]
pub(super) struct Args {
    #[arg(long)]
    root: std::path::PathBuf,
    #[arg(long)]
    root_id: String,
    #[arg(long)]
    session: String,
    #[arg(long)]
    run: Uuid,
    #[arg(long)]
    attempt: Option<Uuid>,
    #[arg(long)]
    cell: Option<Uuid>,
    /// Attest that the selected original local process no longer runs. This is not evidence of a remote outcome.
    #[arg(long, required = true, action = clap::ArgAction::SetTrue)]
    confirm_local_process_stopped: bool,
}

impl Args {
    pub(super) async fn run(self) -> Result<(), HostError> {
        let run = RunId::try_from(self.run)?;
        let target = match (self.attempt, self.cell) {
            (Some(attempt), None) => LocalProcessTarget::ModelReader {
                attempt: ModelAttemptId::try_from(attempt)?,
            },
            (None, Some(cell)) => LocalProcessTarget::CellVm {
                cell: CellId::try_from(cell)?,
            },
            _ => return Err("specify exactly one original --attempt or --cell".into()),
        };
        if !self.confirm_local_process_stopped {
            return Err("explicit local process confirmation is required".into());
        }
        let owner = tokio::task::spawn_blocking(move || {
            let owner =
                RootOwner::open_existing(&self.root, &RootNamespaces::for_current_account()?)?;
            if owner.root_id() != self.root_id {
                return Err(std::io::Error::other("State Root identity mismatch"));
            }
            Ok(Arc::new(owner))
        })
        .await??;
        let root =
            maka_transport::open_offline_store(owner, &maka_product_native::root_migrations())
                .await?;
        let result = async {
            let data = root.data_writer()?;
            let store = Store::new(data.clone(), DriverDomain::new(data)?)?;
            let at = UnixMillis(i64::try_from(
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)?
                    .as_millis(),
            )?);
            let changed = store
                .dispose_local_process(&root, self.session, run, target, at, legacy_identity)
                .await?;
            Ok::<_, HostError>(changed)
        }
        .await;
        let closed = root.close().await;
        let changed = result?;
        closed?;
        println!(
            "{}",
            if changed {
                "recorded local disposition"
            } else {
                "local disposition already recorded"
            }
        );
        Ok(())
    }
}

fn legacy_identity(vm: Option<&CellVmBinding>, descriptor: &Value) -> bool {
    let identity = if let Some(vm) = vm {
        if vm.version != maka_code_runtime::VM_BINDING_VERSION
            || !matches!(
                vm.runtime.as_str(),
                maka_code_runtime::JAVASCRIPT_VM | maka_code_runtime::PYTHON_VM
            )
            || !serde_json::from_value::<Uuid>(descriptor["job_nonce"].clone())
                .is_ok_and(|nonce| !nonce.is_nil())
        {
            return false;
        }
        &descriptor["process"]
    } else {
        descriptor
    };
    serde_json::from_value::<ProcessIdentity>(identity.clone()).is_ok_and(|process| {
        !process.has_persistent_host_identity()
            && matches!(
                observe(&process),
                Ok(ProcessObservation::Gone(_) | ProcessObservation::Unobservable { .. })
            )
    })
}
