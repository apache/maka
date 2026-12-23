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

use super::*;
use maka_agent_authority::setup::{ActualSetupContext, Error, SetupAccess};
use maka_host_runtime::application::{Binding, Context};
use maka_plugin_core::operation::RecoveryRef;
use std::sync::OnceLock;
pub(crate) mod profile;
use maka_process::isolated::{FrozenHome, TaskOwner};
use profile::{PreparedProfile, ProfileBroker, SeededProfile};

#[cfg(windows)]
fn normalize_windows_env_home(raw: &std::ffi::OsStr) -> std::path::PathBuf {
    if let Some(text) = raw.to_str() {
        let bytes = text.as_bytes();
        if bytes.len() >= 2
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && (bytes.len() == 2 || bytes[2] == b'/')
        {
            let drive = (bytes[1] as char).to_ascii_uppercase();
            let rest = text.get(3..).unwrap_or("");
            let mut out = format!("{drive}:\\");
            if !rest.is_empty() {
                out.push_str(&rest.replace('/', "\\"));
            }
            return std::path::PathBuf::from(out);
        }
    }
    std::path::PathBuf::from(raw)
}

fn host_homes_from(
    account_home: std::path::PathBuf,
    extra_homes: impl IntoIterator<Item = std::ffi::OsString>,
) -> std::io::Result<Vec<std::path::PathBuf>> {
    let mut homes = vec![maka_sandbox::canonical_policy_path(account_home)?];
    for home in extra_homes.into_iter().filter(|home| !home.is_empty()) {
        // On Windows, `HOME` is non-authoritative and often set by Git Bash/MSYS2
        // to `/c/Users/...` or a POSIX path like `/home/dev`. Translate MSYS2 drive
        // paths and skip only non-absolute or missing directories; fail closed on
        // PermissionDenied or other I/O/policy errors so deny rules are never dropped.
        #[cfg(windows)]
        let resolved = {
            let candidate = normalize_windows_env_home(&home);
            if !candidate.is_absolute() {
                None
            } else {
                match maka_sandbox::canonical_policy_path(&candidate) {
                    Ok(canonical) => Some(canonical),
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::NotFound
                                | std::io::ErrorKind::NotADirectory
                                | std::io::ErrorKind::InvalidFilename
                                | std::io::ErrorKind::InvalidInput
                        ) =>
                    {
                        None
                    }
                    Err(error) => return Err(error),
                }
            }
        };
        #[cfg(not(windows))]
        let resolved = Some(maka_sandbox::canonical_policy_path(home)?);
        if let Some(home) = resolved
            && !homes.contains(&home)
        {
            homes.push(home);
        }
    }
    Ok(homes)
}

pub(crate) fn host_homes() -> std::io::Result<Vec<std::path::PathBuf>> {
    let extra = [
        std::env::var_os("HOME"),
        #[cfg(windows)]
        std::env::var_os("USERPROFILE"),
    ]
    .into_iter()
    .flatten();
    host_homes_from(maka_sandbox::account_home()?, extra)
}

pub(crate) fn managed_profile_policy() -> std::io::Result<maka_sandbox::filesystem::Policy> {
    use maka_sandbox::filesystem::{Access, Policy, Rule};
    let mut rules = Vec::new();
    for home in host_homes()? {
        for path in [
            ".claude",
            ".codex",
            ".gemini",
            ".config",
            ".local",
            #[cfg(target_os = "macos")]
            "Library/Keychains",
        ] {
            rules.push(Rule::subtree(home.join(path), Access::Deny));
        }
    }
    Ok(Policy {
        default: Access::Write,
        rules,
        deny_globs: vec![],
    })
}

pub(super) enum SetupPurpose {
    Check,
    Authenticate,
}

enum SetupHome {
    Unprepared,
    Preparing,
    Issued {
        profile: SeededProfile,
        // MXC resolves the snapshot source grant again when the provider starts.
        source: tempfile::TempDir,
    },
    Finished,
}

struct SetupSource {
    owner: Arc<Owner>,
    top: Arc<Context>,
    binding: Binding,
    purpose: SetupPurpose,
    original: OnceLock<RecoveryRef>,
    broker: ProfileBroker,
    home: Mutex<SetupHome>,
    prepared: Mutex<Option<PreparedProfile>>,
}
impl Owner {
    pub(super) fn setup_source(
        self: &Arc<Self>,
        top: Arc<Context>,
        binding: Binding,
        purpose: SetupPurpose,
    ) -> Result<Arc<ActualSetupContext>, String> {
        let original = top.operation().ok_or("executor_setup_requires_mutation")?;
        let dispatch = top
            .operation_scope()
            .ok_or("executor_setup_requires_original_dispatch")?;
        if !matches!(
            top.scope().identity,
            maka_capabilities::call::Identity::Remote { .. }
        ) || top.work_custody().is_some()
            || dispatch.reference() != original
            || original.namespace != self.data_source.namespace
            || original.source.deployment != self.run_owner().deployment
            || original.method != "executorSetup"
        {
            return Err("executor_setup_requires_actual_top_level_source".into());
        }
        if self.stop.is_cancelled() || top.scope().cancellation.is_cancelled() {
            return Err("agent_closed".into());
        }
        let broker = ProfileBroker::new(self, &binding).map_err(|error| error.to_string())?;
        Ok(Arc::new(ActualSetupContext(Arc::new(SetupSource {
            owner: self.clone(),
            top,
            binding,
            purpose,
            original: OnceLock::new(),
            broker,
            home: Mutex::new(SetupHome::Unprepared),
            prepared: Mutex::new(None),
        }))))
    }
}
impl SetupAccess for SetupSource {
    fn validate<'a>(&'a self, context: &'a Context) -> BoxFuture<'a, Result<(), Error>> {
        Box::pin(async move {
            let actual = context
                .native_context::<ActualSetupContext>()
                .ok_or_else(|| Error::Invalid("original setup source is unavailable".into()))?;
            if !std::ptr::addr_eq(Arc::as_ptr(&actual.0), self as *const Self)
                || context.work_custody().is_some()
                || !matches!(context.scope().identity, maka_capabilities::call::Identity::Remote { request_id } if request_id == self.top.operation().expect("captured original operation").operation)
                || (context.requester() != self.binding.consumer()
                    && context.requester() != self.binding.provider())
            {
                return Err(Error::Invalid(
                    "setup call does not hold its original source".into(),
                ));
            }
            if self.owner.stop.is_cancelled() {
                return Err(Error::Retired);
            }
            if !self
                .top
                .scope()
                .sandbox_floor()
                .contains(context.scope().sandbox_floor())
                .map_err(|error| Error::Invalid(error.to_string()))?
            {
                return Err(Error::Invalid(
                    "setup scope widened the original caller restrictions".into(),
                ));
            }
            if self.top.scope().cancellation.is_cancelled()
                || context.scope().cancellation.is_cancelled()
            {
                return Err(Error::Cancelled);
            }
            Ok(())
        })
    }
    fn bind_original<'a>(
        &'a self,
        context: &'a Context,
    ) -> BoxFuture<'a, Result<RecoveryRef, Error>> {
        Box::pin(async move {
            self.validate(context).await?;
            let reference = context
                .operation()
                .ok_or_else(|| Error::Invalid("setup mutation is required".into()))?;
            let scope = context
                .operation_scope()
                .ok_or_else(|| Error::Invalid("original setup dispatch is required".into()))?;
            if scope.reference() != reference
                || context.requester() != self.binding.consumer()
                || reference.source
                    != self
                        .top
                        .operation()
                        .expect("captured original operation")
                        .source
                || &reference.namespace != self.binding.provider().instance()
                || reference.export != self.binding.export()
                || reference.method != "setup"
                || reference.operation
                    != self
                        .top
                        .operation()
                        .expect("captured original operation")
                        .operation
            {
                return Err(Error::Invalid(
                    "setup dispatch changed its original selected provider".into(),
                ));
            }
            let original = self.original.get_or_init(|| reference.clone());
            if original != reference {
                return Err(Error::Invalid(
                    "setup source was already bound to a different original operation".into(),
                ));
            }
            Ok(original.clone())
        })
    }
    fn prepare_private_process<'a>(
        &'a self,
        context: &'a Context,
        selected: &'a mut maka_process::Command,
    ) -> BoxFuture<'a, Result<TaskOwner, Error>> {
        Box::pin(async move {
            self.validate(context).await?;
            if self.original.get().is_none() {
                return Err(Error::Invalid(
                    "original setup dispatch was not bound".into(),
                ));
            }
            {
                let mut home = self.home.lock().await;
                if !matches!(&*home, SetupHome::Unprepared) {
                    return Err(Error::Invalid(
                        "original setup private process preparation was already started".into(),
                    ));
                }
                *home = SetupHome::Preparing;
            }
            let root = self
                .owner
                .store
                .owned_root()
                .map_err(|error| Error::Invalid(error.to_string()))?
                .canonical_path()
                .to_path_buf();
            let source = tokio::task::spawn_blocking(tempfile::tempdir)
                .await
                .map_err(|error| Error::Provider(error.to_string()))?
                .map_err(|error| Error::Provider(error.to_string()))?;
            let root_policy = root.clone();
            let setup_source = source.path().to_owned();
            let privacy = tokio::task::spawn_blocking(move || {
                use maka_sandbox::filesystem::{Access, Policy, Rule};
                let mut rules = vec![Rule::subtree(
                    maka_sandbox::policy_path_from_resolved(&root_policy)
                        .map_err(|error| Error::Provider(error.to_string()))?,
                    Access::Deny,
                )];
                rules.extend(
                    host_homes()
                        .map_err(|error| Error::Provider(error.to_string()))?
                        .into_iter()
                        .map(|home| Rule::subtree(home, Access::Deny)),
                );
                // TMPDIR can be inside a denied HOME. Grant only the fresh empty source.
                rules.push(Rule::subtree(
                    maka_sandbox::canonical_policy_path(&setup_source)
                        .map_err(|error| Error::Provider(error.to_string()))?,
                    Access::Read,
                ));
                Ok::<_, Error>(Policy {
                    default: Access::Read,
                    rules,
                    deny_globs: vec![],
                })
            })
            .await
            .map_err(|error| Error::Provider(error.to_string()))??;
            let caller = self
                .top
                .scope()
                .sandbox_floor()
                .intersect(context.scope().sandbox_floor())
                .map_err(|error| Error::Invalid(error.to_string()))?;
            let mut task = TaskOwner::prepare(
                source.path(),
                &root,
                &self.owner.helper,
                &caller,
                &privacy,
                &self.owner.isolated_runtime(&root),
                context.scope().cancellation.child_token(),
            )
            .await
            .map_err(|error| Error::Provider(error.to_string()))?;
            maka_agent_authority::executor::bind_program(&mut task, selected, &caller, context)
                .await
                .map_err(|error| Error::Provider(error.to_string()))?;
            let (task, seeded) = self.broker.seed_setup_profile(task).await?;
            *self.home.lock().await = SetupHome::Issued {
                profile: seeded,
                source,
            };
            self.validate(context).await?;
            Ok(task)
        })
    }
    fn stage_home<'a>(
        &'a self,
        context: &'a Context,
        frozen: FrozenHome,
    ) -> BoxFuture<'a, Result<(), Error>> {
        Box::pin(async move {
            self.validate(context).await?;
            if self.original.get().is_none() {
                return Err(Error::Invalid(
                    "original setup dispatch was not bound".into(),
                ));
            }
            let (seeded, source) = {
                let mut home = self.home.lock().await;
                let SetupHome::Issued { profile, .. } = &*home else {
                    return Err(Error::Invalid(
                        "original setup HOME was not issued or was already completed".into(),
                    ));
                };
                if !profile.owns(&frozen) {
                    return Err(Error::Invalid(
                        "setup HOME does not belong to the original issued process".into(),
                    ));
                }
                let SetupHome::Issued { profile, source } =
                    std::mem::replace(&mut *home, SetupHome::Finished)
                else {
                    unreachable!()
                };
                (profile, source)
            };
            tokio::task::spawn_blocking(move || source.close())
                .await
                .map_err(|error| Error::Provider(error.to_string()))?
                .map_err(|error| Error::Provider(error.to_string()))?;
            if matches!(self.purpose, SetupPurpose::Check) {
                return Ok(());
            }
            let prepared = self
                .broker
                .stage_frozen_home(&self.top, &seeded, frozen)
                .await?;
            *self.prepared.lock().await = Some(prepared);
            Ok(())
        })
    }
    fn prepare_profile<'a>(
        &'a self,
        context: &'a Context,
    ) -> BoxFuture<'a, Result<Option<maka_host_runtime::storage::StateChange>, Error>> {
        Box::pin(async move {
            if context.operation() != self.top.operation()
                || !Arc::ptr_eq(&context.scope().resources, &self.top.scope().resources)
                || context
                    .operation_scope()
                    .is_none_or(|scope| Some(scope.reference()) != self.top.operation())
                || context.work_custody().is_some()
            {
                return Err(Error::Invalid(
                    "profile publication requires the original top-level setup dispatch".into(),
                ));
            }
            if self.owner.stop.is_cancelled() {
                return Err(Error::Retired);
            }
            let Some(prepared) = self.prepared.lock().await.take() else {
                return Ok(None);
            };
            self.broker.prepare_selector(context, prepared).map(Some)
        })
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn host_homes_handles_msys_posix_and_missing_windows_env_homes() {
        let account = tempfile::tempdir().unwrap();
        let alt = tempfile::tempdir().unwrap();
        let msys_alt = tempfile::tempdir().unwrap();
        let missing = account.path().join("does-not-exist");

        let msys_str = {
            let p = maka_sandbox::canonical_policy_path(msys_alt.path()).unwrap();
            let s = p.to_str().unwrap();
            let drive = s.as_bytes()[0].to_ascii_lowercase() as char;
            let rest = s[3..].replace('\\', "/");
            format!("/{drive}/{rest}")
        };

        let homes = host_homes_from(
            account.path().to_path_buf(),
            [
                OsString::from("/home/dev"),
                missing.into_os_string(),
                OsString::from(msys_str),
                alt.path().as_os_str().to_os_string(),
                account.path().as_os_str().to_os_string(),
            ],
        )
        .unwrap();

        let expected_account = maka_sandbox::canonical_policy_path(account.path()).unwrap();
        let expected_msys_alt = maka_sandbox::canonical_policy_path(msys_alt.path()).unwrap();
        let expected_alt = maka_sandbox::canonical_policy_path(alt.path()).unwrap();
        assert_eq!(
            homes,
            vec![expected_account, expected_msys_alt, expected_alt]
        );
    }
}
