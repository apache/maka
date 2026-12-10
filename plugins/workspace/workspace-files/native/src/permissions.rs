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
use maka_agent_facts::interaction::{PermissionRequest, PermissionSource};
use std::path::Component;

pub(super) async fn authorize(
    access: &dyn NativeCallAccess,
    captured: Captured,
    configuration: &ResolvedConfiguration,
    state_root: &Path,
    tool: &'static str,
    input: &Value,
    scope: &maka_capabilities::call::Scope,
) -> Result<Captured, ToolError> {
    if matches!(captured.sandbox, Sandbox::Disabled) {
        return Ok(captured);
    }
    let grants = access
        .permission_grants(
            access.target(),
            &configuration.permission_basis(),
            PermissionSource::Files,
        )
        .await?;
    let cancellation = &scope.cancellation;
    let floor = scope.sandbox_floor().clone();
    let grant_floor = floor.clone();
    let input = input.clone();
    let workspace = configuration.workspace.clone();
    let state_root = state_root.to_owned();
    let can_ask = configuration.permissions.request_permissions;
    let (mut captured, required) = tokio::task::spawn_blocking(move || {
        let mut captured = captured;
        for grant in grants {
            captured.sandbox = captured
                .sandbox
                .with_grant(&grant.permissions, &captured.ceiling)
                .and_then(|sandbox| sandbox.intersect(&grant_floor))
                .map_err(failed)?;
        }
        let captured_policy_path = maka_sandbox::policy_path_from_resolved(&captured.path)
            .map_err(failed)?
            .into_owned();
        let paths = maka_fs_tools::mutation_paths(tool, input, &captured.path)?;
        let mut requested = Vec::new();
        for path in paths {
            let lexical = Permissions {
                filesystem: vec![Rule::exact(&path, Access::Write)],
                network: Network::Denied,
            };
            if !captured.ceiling.permits(&lexical).map_err(failed)? {
                return Err(ungrantable(
                    &captured,
                    &lexical,
                    &workspace,
                    &state_root,
                    can_ask,
                ));
            }
            let (in_workspace, root, directory, relative) =
                match maka_fs_tools::relative_to_captured(
                    &path,
                    &captured.path,
                    &captured.directory,
                ) {
                    Some(relative) => (
                        true,
                        captured_policy_path.clone(),
                        captured.directory.try_clone().map_err(failed)?,
                        relative.to_owned(),
                    ),
                    None => {
                        let root = path
                            .ancestors()
                            .last()
                            .ok_or_else(|| failed("Absolute file path required"))?;
                        let directory =
                            cap_std::fs::Dir::open_ambient_dir(root, cap_std::ambient_authority())
                                .map_err(failed)?;
                        (
                            false,
                            root.to_owned(),
                            directory,
                            path.strip_prefix(root).map_err(failed)?.to_owned(),
                        )
                    }
                };
            if relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
            {
                return Err(failed("Write does not support parent path components"));
            }
            let relative: PathBuf = relative
                .components()
                .filter(|part| *part != Component::CurDir)
                .collect();
            let resolved = match directory.canonicalize(&relative) {
                Ok(path) => path,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    // A missing leaf is allowed; dangling links and absent parents are not.
                    match directory.symlink_metadata(&relative) {
                        Ok(_) => return Err(failed("Write target is a dangling link")),
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => return Err(failed(error)),
                    }
                    let name = relative
                        .file_name()
                        .ok_or_else(|| failed("Write requires a file name"))?;
                    let parent = relative
                        .parent()
                        .filter(|path| !path.as_os_str().is_empty())
                        .unwrap_or(Path::new("."));
                    directory.canonicalize(parent).map_err(failed)?.join(name)
                }
                Err(error) => return Err(failed(error)),
            };
            let resolved: PathBuf = resolved
                .components()
                .filter(|part| *part != Component::CurDir)
                .collect();
            let mut prefix = PathBuf::new();
            let mut symlink_component = false;
            for component in relative.components() {
                if let Component::Normal(name) = component {
                    prefix.push(name);
                    if directory
                        .symlink_metadata(&prefix)
                        .is_ok_and(|m| m.is_symlink())
                    {
                        symlink_component = true;
                        break;
                    }
                }
            }
            if (in_workspace && !maka_fs_tools::same_path_spelling(&resolved, &relative))
                || symlink_component
            {
                return Err(failed("Write does not support symlink targets"));
            }
            let target = maka_sandbox::policy_path_from_resolved(&root.join(&resolved))
                .map_err(failed)?
                .into_owned();
            let permissions = Permissions {
                filesystem: vec![Rule::exact(target, Access::Write)],
                network: Network::Denied,
            };
            if !captured.ceiling.permits(&permissions).map_err(failed)? {
                return Err(ungrantable(
                    &captured,
                    &permissions,
                    &workspace,
                    &state_root,
                    can_ask,
                ));
            }
            if !captured.sandbox.permits(&permissions).map_err(failed)? {
                requested.extend(permissions.filesystem);
            }
        }
        let required = Permissions {
            filesystem: requested,
            network: Network::Denied,
        };
        required.validate().map_err(failed)?;
        Ok::<_, ToolError>((captured, required))
    })
    .await
    .map_err(failed)??;
    cancelled(cancellation)?;
    if required.filesystem.is_empty() {
        return Ok(captured);
    }
    let grant = maka_agent_authority::permissions::request(
        access,
        PermissionRequest {
            reason: format!("{tool} needs write access to these files."),
            command: None,
            permissions: required.clone(),
            source: PermissionSource::Files,
        },
        access.target(),
        cancellation,
    )
    .await?;
    captured.sandbox = captured
        .sandbox
        .with_grant(&grant.permissions, &captured.ceiling)
        .and_then(|sandbox| sandbox.intersect(&floor))
        .map_err(failed)?;
    if !captured.sandbox.permits(&required).map_err(failed)? {
        return Err(failed(
            "Not all target files were approved; no files were changed",
        ));
    }
    Ok(captured)
}

/// Why a write is beyond what can be granted: Maka protects the path, the
/// conversation cannot ask, or its caller does not hold that access.
fn ungrantable(
    captured: &Captured,
    permissions: &Permissions,
    workspace: &Workspace,
    state_root: &Path,
    can_ask: bool,
) -> ToolError {
    let protected = maka_workspace_support::reserved(workspace, state_root).and_then(|reserved| {
        captured
            .protections
            .intersect(&reserved)
            .and_then(|protections| protections.permits(permissions))
            .map(|permitted| !permitted)
            .map_err(|error| error.to_string())
    });
    match protected {
        Ok(true) => failed("Workspace metadata or Host-private files cannot be granted"),
        Ok(false) if !can_ask => failed(maka_agent_authority::permissions::REQUESTS_DISABLED),
        Ok(false) => failed(
            "These files are beyond what this conversation's caller can write, so they cannot be granted",
        ),
        Err(error) => failed(error),
    }
}
