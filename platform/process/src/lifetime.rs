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

//! Read-only observations of a particular kernel process lifetime.
//!
//! Serialized identities are observation data, not grants or evidence that a
//! process has exited. Only a fresh kernel probe can issue a gone proof, either
//! on the same boot via PID observation or on a subsequent boot of the same
//! verified OS host identity. A proof says nothing about descendants, pending
//! effects, or root ownership.

use serde::{Deserialize, Serialize};
use std::io;

#[cfg(target_os = "linux")]
#[path = "lifetime/linux.rs"]
mod native;
#[cfg(target_os = "macos")]
#[path = "lifetime/macos.rs"]
mod native;
#[cfg(windows)]
#[path = "lifetime/windows.rs"]
mod native;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
#[path = "lifetime/unsupported.rs"]
mod native;

/// A PID, its kernel start identity, and the kernel origin of that observation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProcessIdentity {
    pid: u32,
    instance: Instance,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "platform", rename_all = "camelCase", deny_unknown_fields)]
enum Instance {
    Linux {
        origin: LinuxOrigin,
        start_ticks: u64,
    },
    MacOs {
        boot_session_uuid: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_uuid: Option<String>,
        start_seconds: u64,
        start_microseconds: u64,
    },
    Windows {
        boot_identifier: [u8; 16],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine_guid: Option<String>,
        creation_time: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LinuxOrigin {
    boot_id: String,
    pid_namespace_device: u64,
    pid_namespace_inode: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host: Option<LinuxHostIdentity>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LinuxHostIdentity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    machine_id: Option<String>,
    filesystem_type: u64,
    volume_id: String,
}

impl ProcessIdentity {
    pub fn current() -> io::Result<Self> {
        Self::capture(std::process::id())
    }

    /// Query an existing process. Does not spawn, signal, or take ownership of it.
    /// These synchronous kernel reads belong off an async executor's hot path.
    pub fn capture(pid: u32) -> io::Result<Self> {
        validate_pid(pid)?;
        native::capture(pid)
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn has_persistent_host_identity(&self) -> bool {
        match &self.instance {
            Instance::Linux { origin, .. } => origin.host.is_some(),
            Instance::MacOs { host_uuid, .. } => host_uuid.is_some(),
            Instance::Windows { machine_guid, .. } => machine_guid.is_some(),
        }
    }
}

#[derive(Debug)]
pub enum ProcessObservation {
    Alive,
    Gone(ProcessGoneProof),
    Unobservable { diagnostic: String },
}

/// Fresh kernel evidence for this identity only. Cannot be deserialized or
/// constructed by consumers. Domain code must compare the complete identity.
#[derive(Debug)]
pub struct ProcessGoneProof {
    identity: ProcessIdentity,
}

impl ProcessGoneProof {
    pub fn identity(&self) -> &ProcessIdentity {
        &self.identity
    }
}

pub fn observe(identity: &ProcessIdentity) -> io::Result<ProcessObservation> {
    validate_pid(identity.pid)?;
    Ok(match native::observe(identity) {
        Ok(Status::Alive) => ProcessObservation::Alive,
        Ok(Status::Gone) => ProcessObservation::Gone(ProcessGoneProof {
            identity: identity.clone(),
        }),
        Err(error) => ProcessObservation::Unobservable {
            diagnostic: error.to_string(),
        },
    })
}

enum Status {
    Alive,
    Gone,
}

fn validate_pid(pid: u32) -> io::Result<()> {
    if pid == 0 || (cfg!(unix) && pid > i32::MAX as u32) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid process ID",
        ));
    }
    Ok(())
}

fn unobservable(message: &str) -> io::Error {
    io::Error::other(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_process_is_observed_alive() {
        let identity = ProcessIdentity::current().expect("capture current process");
        assert!(matches!(
            observe(&identity).expect("observe current process"),
            ProcessObservation::Alive
        ));
    }

    #[test]
    fn cross_boot_observation_requires_matching_host_identity() {
        let current = ProcessIdentity::current().expect("capture current process");
        let original = serde_json::to_value(&current).expect("serialize ProcessIdentity");

        let mut rebooted = original.clone();
        let has_host_identity = match &current.instance {
            Instance::Linux { origin, .. } => {
                rebooted["instance"]["origin"]["bootId"] =
                    serde_json::json!("00000000-0000-0000-0000-000000000001");
                origin.host.is_some()
            }
            Instance::MacOs { host_uuid, .. } => {
                assert!(host_uuid.is_some(), "macOS host_uuid must be captured");
                rebooted["instance"]["boot_session_uuid"] =
                    serde_json::json!("00000000-0000-0000-0000-000000000001");
                true
            }
            Instance::Windows {
                boot_identifier,
                machine_guid,
                ..
            } => {
                assert!(
                    machine_guid.is_some(),
                    "Windows MachineGuid must be captured"
                );
                let mut boot = *boot_identifier;
                boot[0] ^= 1;
                rebooted["instance"]["boot_identifier"] = serde_json::json!(boot);
                true
            }
        };

        let rebooted_id: ProcessIdentity =
            serde_json::from_value(rebooted.clone()).expect("deserialize rebooted identity");
        if has_host_identity {
            match observe(&rebooted_id).expect("observe rebooted identity") {
                ProcessObservation::Gone(proof) => assert_eq!(proof.identity(), &rebooted_id),
                other => panic!("expected Gone on same-host reboot, got {other:?}"),
            }

            let mut foreign_host = rebooted.clone();
            match &current.instance {
                Instance::Linux { .. } => {
                    foreign_host["instance"]["origin"]["host"]["volumeId"] =
                        serde_json::json!("fsid:000f423f:000d9038");
                }
                Instance::MacOs { .. } => {
                    foreign_host["instance"]["host_uuid"] =
                        serde_json::json!("ffffffff-ffff-4fff-8fff-ffffffffffff");
                }
                Instance::Windows { .. } => {
                    foreign_host["instance"]["machine_guid"] =
                        serde_json::json!("ffffffff-ffff-4fff-8fff-ffffffffffff");
                }
            }
            let foreign_id: ProcessIdentity =
                serde_json::from_value(foreign_host).expect("deserialize foreign host identity");
            assert!(matches!(
                observe(&foreign_id).expect("observe foreign host identity"),
                ProcessObservation::Unobservable { .. }
            ));
        }

        let mut without_host = rebooted.clone();
        match &current.instance {
            Instance::Linux { .. } => {
                without_host["instance"]["origin"]
                    .as_object_mut()
                    .unwrap()
                    .remove("host");
            }
            Instance::MacOs { .. } => {
                without_host["instance"]
                    .as_object_mut()
                    .unwrap()
                    .remove("host_uuid");
            }
            Instance::Windows { .. } => {
                without_host["instance"]
                    .as_object_mut()
                    .unwrap()
                    .remove("machine_guid");
            }
        }
        let legacy_id: ProcessIdentity =
            serde_json::from_value(without_host).expect("deserialize pre-host identity");
        assert!(matches!(
            observe(&legacy_id).expect("observe legacy identity"),
            ProcessObservation::Unobservable { .. }
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_same_boot_rejects_foreign_pid_namespace_and_import_clone() {
        let current = ProcessIdentity::current().expect("capture current process");
        let original = serde_json::to_value(&current).expect("serialize ProcessIdentity");

        let mut foreign_ns = original.clone();
        let old_inode = foreign_ns["instance"]["origin"]["pidNamespaceInode"]
            .as_u64()
            .unwrap();
        foreign_ns["instance"]["origin"]["pidNamespaceInode"] =
            serde_json::json!(old_inode.wrapping_add(1));
        let foreign_ns_id: ProcessIdentity =
            serde_json::from_value(foreign_ns).expect("deserialize foreign namespace");
        assert!(matches!(
            observe(&foreign_ns_id).expect("observe foreign namespace"),
            ProcessObservation::Unobservable { .. }
        ));

        let mut imported = original;
        imported["instance"]["origin"]["bootId"] =
            serde_json::json!("00000000-0000-0000-0000-000000000001");
        if imported["instance"]["origin"].get("host").is_none() {
            imported["instance"]["origin"]["host"] = serde_json::json!({
                "machineId": "0123456789abcdef0123456789abcdef",
                "filesystemType": 0xef53_u64,
                "volumeId": "fsid:00003039:00010932",
            });
        } else {
            imported["instance"]["origin"]["host"]["volumeId"] =
                serde_json::json!("fsid:00003039:00010932");
        }
        let imported_id: ProcessIdentity =
            serde_json::from_value(imported).expect("deserialize imported instance");
        assert!(matches!(
            observe(&imported_id).expect("observe imported instance"),
            ProcessObservation::Unobservable { .. }
        ));
    }
}
