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
//! process has exited. A fresh probe can prove the identity is absent from the
//! current local kernel, not that it ended on another machine. A proof says
//! nothing about descendants, pending effects, or root ownership.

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
        start_seconds: u64,
        start_microseconds: u64,
    },
    Windows {
        boot_identifier: [u8; 16],
        creation_time: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LinuxOrigin {
    boot_id: String,
    pid_namespace_device: u64,
    pid_namespace_inode: u64,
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
}

#[derive(Debug)]
pub enum ProcessObservation {
    Alive,
    Gone(ProcessGoneProof),
    Unobservable { diagnostic: String },
}

/// Fresh local kernel evidence for this identity only. Cannot be deserialized
/// or constructed by consumers. Domain code must compare the complete identity.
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

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn observe_in_origin<T: Eq>(
    expected: &T,
    mut read: impl FnMut() -> io::Result<T>,
    same_boot: impl Fn(&T, &T) -> bool,
    same_namespace: impl Fn(&T, &T) -> bool,
    inspect: impl FnOnce() -> io::Result<Status>,
) -> io::Result<Status> {
    let current = read()?;
    let result = if !same_boot(&current, expected) {
        Ok(Status::Gone)
    } else if !same_namespace(&current, expected) {
        return Err(unobservable(
            "process identity belongs to another PID namespace",
        ));
    } else {
        inspect()
    };
    if read()? != current {
        return Err(unobservable("probe origin changed during observation"));
    }
    result
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn valid_boot_uuid(value: &str) -> bool {
    value.len() == 36 && uuid::Uuid::try_parse(value).is_ok_and(|id| !id.is_nil())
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

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests {
    use super::*;

    fn boot(identity: &ProcessIdentity) -> &[u8] {
        match &identity.instance {
            Instance::Linux { origin, .. } => origin.boot_id.as_bytes(),
            Instance::MacOs {
                boot_session_uuid, ..
            } => boot_session_uuid.as_bytes(),
            Instance::Windows {
                boot_identifier, ..
            } => boot_identifier,
        }
    }

    #[test]
    fn boot_token_is_shared_across_processes() {
        const CHILD: &str = "MAKA_TEST_PRINT_PROCESS_IDENTITY";
        let current = ProcessIdentity::current().unwrap();
        if std::env::var_os(CHILD).is_some() {
            println!("identity={}", serde_json::to_string(&current).unwrap());
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "lifetime::tests::boot_token_is_shared_across_processes",
                "--exact",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        let child: ProcessIdentity = serde_json::from_str(
            stdout
                .lines()
                .find_map(|line| line.strip_prefix("identity="))
                .unwrap(),
        )
        .unwrap();
        assert_ne!(current.pid(), child.pid());
        assert_eq!(boot(&current), boot(&child));
    }

    #[test]
    fn pre_patch_identity_from_another_boot_is_gone() {
        #[cfg(target_os = "linux")]
        let raw = r#"{"pid":11,"instance":{"platform":"linux","origin":{"bootId":"11111111-1111-4111-8111-111111111111","pidNamespaceDevice":1,"pidNamespaceInode":2},"start_ticks":42}}"#;
        #[cfg(target_os = "macos")]
        let raw = r#"{"pid":11,"instance":{"platform":"macOs","boot_session_uuid":"11111111-1111-4111-8111-111111111111","start_seconds":42,"start_microseconds":0}}"#;
        #[cfg(windows)]
        let raw = r#"{"pid":11,"instance":{"platform":"windows","boot_identifier":[1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1],"creation_time":42}}"#;
        let original: ProcessIdentity = serde_json::from_str(raw).unwrap();
        assert_eq!(serde_json::to_string(&original).unwrap(), raw);
        assert_ne!(boot(&original), boot(&ProcessIdentity::current().unwrap()));
        let ProcessObservation::Gone(proof) = observe(&original).unwrap() else {
            panic!("the original boot has no process in the local kernel");
        };
        assert_eq!(proof.identity(), &original);
    }

    #[test]
    fn drift_never_issues_gone_evidence() {
        let mut reads = [2, 3].into_iter();
        assert!(
            observe_in_origin(
                &1,
                || Ok(reads.next().unwrap()),
                PartialEq::eq,
                |_, _| true,
                || { panic!("a PID from a different boot must not be inspected") }
            )
            .is_err()
        );
        let mut reads = [1, 2].into_iter();
        assert!(
            observe_in_origin(
                &1,
                || Ok(reads.next().unwrap()),
                PartialEq::eq,
                |_, _| true,
                || Ok(Status::Gone),
            )
            .is_err()
        );
    }

    #[test]
    fn same_boot_still_checks_the_process_start_identity() {
        let mut identity = ProcessIdentity::current().unwrap();
        assert!(matches!(
            observe(&identity).unwrap(),
            ProcessObservation::Alive
        ));
        match &mut identity.instance {
            Instance::Linux { origin, .. } => {
                origin.boot_id = origin.boot_id.to_ascii_uppercase();
                assert!(matches!(
                    observe(&identity).unwrap(),
                    ProcessObservation::Alive
                ));
            }
            Instance::MacOs {
                boot_session_uuid, ..
            } => {
                *boot_session_uuid = boot_session_uuid.to_ascii_lowercase();
                assert!(matches!(
                    observe(&identity).unwrap(),
                    ProcessObservation::Alive
                ));
            }
            Instance::Windows { .. } => {}
        }
        match &mut identity.instance {
            Instance::Linux { start_ticks, .. } => *start_ticks ^= 1,
            Instance::MacOs { start_seconds, .. } => *start_seconds ^= 1,
            Instance::Windows { creation_time, .. } => *creation_time ^= 1,
        }
        assert!(matches!(
            observe(&identity).unwrap(),
            ProcessObservation::Gone(_)
        ));
    }

    #[test]
    fn invalid_recorded_boot_is_unobservable() {
        let mut identity = ProcessIdentity::current().unwrap();
        match &mut identity.instance {
            Instance::Linux { origin, .. } => origin.boot_id.clear(),
            Instance::MacOs {
                boot_session_uuid, ..
            } => boot_session_uuid.clear(),
            Instance::Windows {
                boot_identifier, ..
            } => *boot_identifier = [0; 16],
        }
        assert!(matches!(
            observe(&identity).unwrap(),
            ProcessObservation::Unobservable { .. }
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn same_boot_different_pid_namespace_is_unobservable() {
        let mut identity = ProcessIdentity::current().unwrap();
        let Instance::Linux { origin, .. } = &mut identity.instance else {
            unreachable!();
        };
        origin.pid_namespace_inode ^= 1;
        assert!(matches!(
            observe(&identity).unwrap(),
            ProcessObservation::Unobservable { .. }
        ));
    }
}
