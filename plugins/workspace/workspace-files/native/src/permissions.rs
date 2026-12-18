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
        let grants = grants
            .into_iter()
            .map(|grant| grant.permissions)
            .collect::<Vec<_>>();
        evaluate_authorization(
            captured,
            grants,
            tool,
            input,
            &AuthorizationContext {
                workspace: &workspace,
                state_root: &state_root,
                floor: &grant_floor,
                can_ask,
            },
        )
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

struct AuthorizationContext<'a> {
    workspace: &'a Workspace,
    state_root: &'a Path,
    floor: &'a Sandbox,
    can_ask: bool,
}

fn evaluate_authorization(
    mut captured: Captured,
    grants: Vec<Permissions>,
    tool: &str,
    input: Value,
    context: &AuthorizationContext<'_>,
) -> Result<(Captured, Permissions), ToolError> {
    for grant in grants {
        captured.sandbox = captured
            .sandbox
            .with_grant(&grant, &captured.ceiling)
            .and_then(|sandbox| sandbox.intersect(context.floor))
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
                context.workspace,
                context.state_root,
                context.can_ask,
            ));
        }
        let (in_workspace, root, directory, relative) =
            match maka_fs_tools::relative_to_captured(&path, &captured.path, &captured.directory) {
                Some(relative) => (
                    true,
                    captured_policy_path.clone(),
                    captured.directory.try_clone().map_err(failed)?,
                    relative.to_owned(),
                ),
                None => {
                    let path = maka_fs_tools::resolve_external_write_path(&path)?;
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
        if in_workspace && let Some(parent) = relative.parent() {
            let mut prefix = PathBuf::new();
            for component in parent.components() {
                if let Component::Normal(name) = component {
                    prefix.push(name);
                    if directory
                        .symlink_metadata(&prefix)
                        .is_ok_and(|metadata| metadata.is_symlink())
                    {
                        return Err(failed("Write does not support symlink targets"));
                    }
                }
            }
        }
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
            Err(error) => {
                if directory
                    .symlink_metadata(&relative)
                    .is_ok_and(|metadata| metadata.is_symlink())
                {
                    return Err(failed("Write does not support symlink targets"));
                }
                return Err(failed(error));
            }
        };
        let resolved: PathBuf = resolved
            .components()
            .filter(|part| *part != Component::CurDir)
            .collect();
        let leaf_symlink = directory
            .symlink_metadata(&relative)
            .is_ok_and(|metadata| metadata.is_symlink());
        if (in_workspace && !maka_fs_tools::same_path_spelling(&resolved, &relative))
            || leaf_symlink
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
                context.workspace,
                context.state_root,
                context.can_ask,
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
    Ok((captured, required))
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            Self::in_dir(&std::env::temp_dir(), label)
        }

        fn in_dir(base: &Path, label: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!(
                "maka-files-native-{label}-{}-{id}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn workspace_at(path: &Path) -> Workspace {
        Workspace {
            worktree: None,
            project_id: None,
            path: path.to_string_lossy().into_owned(),
        }
    }

    #[cfg(unix)]
    #[test]
    fn external_write_checks_both_spellings_and_requests_the_resolved_file() {
        use std::os::unix::fs::symlink;

        let temp = TempDir::new("unix-ext-policy");
        let root = temp.path().canonicalize().unwrap();
        let ws_dir = root.join("workspace");
        let state_root = root.join("state");
        let external = root.join("external");
        for dir in [&ws_dir, &state_root, &external] {
            std::fs::create_dir(dir).unwrap();
        }
        symlink(&external, root.join("alias")).unwrap();
        symlink(&external, state_root.join("out")).unwrap();
        symlink(&state_root, root.join("private")).unwrap();

        let workspace = workspace_at(&ws_dir);
        let floor = Sandbox::Disabled;
        let request = |path: PathBuf| {
            let captured =
                capture(&workspace, WorkspaceAccess::ReadOnly, &state_root, &floor).unwrap();
            evaluate_authorization(
                captured,
                vec![],
                maka_fs_tools::WRITE_NAME,
                json!({"path": path, "content": "hello"}),
                &AuthorizationContext {
                    workspace: &workspace,
                    state_root: &state_root,
                    floor: &floor,
                    can_ask: true,
                },
            )
            .map(|(_, required)| required.filesystem)
        };
        assert_eq!(
            request(root.join("alias/new.txt")).unwrap(),
            [Rule::exact(external.join("new.txt"), Access::Write)]
        );
        for path in [state_root.join("out/new.txt"), root.join("private/new.txt")] {
            let error = request(path).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("Host-private files cannot be granted"),
                "{error}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn external_write_allows_symlinked_ancestor_but_rejects_symlink_leaf() {
        let temp = TempDir::new("unix-ext");
        let root = temp.path().canonicalize().unwrap();
        let ws_dir = root.join("workspace");
        let state_root = root.join("state");
        let external_real = root.join("external_real");
        let external_link = root.join("external_link");
        std::fs::create_dir_all(&ws_dir).unwrap();
        std::fs::create_dir_all(&state_root).unwrap();
        std::fs::create_dir_all(&external_real).unwrap();
        std::fs::write(external_real.join("existing.txt"), "ok").unwrap();
        std::os::unix::fs::symlink(&external_real, &external_link).unwrap();
        std::os::unix::fs::symlink(
            external_real.join("existing.txt"),
            external_real.join("leaf_link.txt"),
        )
        .unwrap();
        std::os::unix::fs::symlink(&external_real, ws_dir.join("dir_link")).unwrap();

        let workspace = workspace_at(&ws_dir);
        let floor = Sandbox::Disabled;
        let external_grant = Permissions {
            filesystem: vec![Rule::subtree(&external_real, Access::Write)],
            network: Network::Denied,
        };
        let context = AuthorizationContext {
            workspace: &workspace,
            state_root: &state_root,
            floor: &floor,
            can_ask: true,
        };

        for target in [
            external_link.join("created.txt"),
            external_link.join("existing.txt"),
        ] {
            let captured = capture(
                &workspace,
                WorkspaceAccess::WorkspaceWrite,
                &state_root,
                &floor,
            )
            .unwrap();
            let (_, required) = evaluate_authorization(
                captured,
                vec![external_grant.clone()],
                maka_fs_tools::WRITE_NAME,
                json!({"path": target, "content": "hello"}),
                &context,
            )
            .unwrap();
            assert!(required.filesystem.is_empty());
        }

        for rejected in [
            external_link.join("leaf_link.txt"),
            ws_dir.join("dir_link/escape.txt"),
        ] {
            let captured = capture(
                &workspace,
                WorkspaceAccess::WorkspaceWrite,
                &state_root,
                &floor,
            )
            .unwrap();
            let error = evaluate_authorization(
                captured,
                vec![external_grant.clone()],
                maka_fs_tools::WRITE_NAME,
                json!({"path": rejected, "content": "hello"}),
                &context,
            )
            .err()
            .unwrap();
            assert!(
                error
                    .to_string()
                    .contains("Write does not support symlink targets"),
                "{error}"
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_aliases_pass_restricted_floor_and_preserve_state_and_workspace_boundaries() {
        use std::os::unix::fs::symlink;

        let tmp_dir = TempDir::in_dir(Path::new("/tmp"), "macos-tmp");
        let ws_alias = tmp_dir.path().join("workspace");
        let external_alias = tmp_dir.path().join("external");
        let var_state_dir = TempDir::new("macos-var");
        let state_alias = var_state_dir.path().join("state");
        for dir in [&ws_alias, &external_alias, &state_alias] {
            std::fs::create_dir(dir).unwrap();
        }
        let ws_canonical = ws_alias.canonicalize().unwrap();
        let state_canonical = state_alias.canonicalize().unwrap();
        let external_canonical = external_alias.canonicalize().unwrap();
        symlink(&external_canonical, ws_canonical.join("dir_link")).unwrap();
        symlink(&external_canonical, state_canonical.join("out")).unwrap();

        let workspace = workspace_at(&ws_canonical);
        // Simulate a subagent/non-interactive WorkspaceWrite floor whose default
        // is Read and whose write rules only list canonical /private/... paths.
        let (floor, _) = maka_workspace_support::sandbox(
            &workspace,
            WorkspaceAccess::WorkspaceWrite,
            &state_canonical,
        )
        .unwrap();
        let context = AuthorizationContext {
            workspace: &workspace,
            state_root: &state_canonical,
            floor: &floor,
            can_ask: false,
        };

        for allowed in [
            external_alias.join("note.txt"),
            var_state_dir.path().join("var-allowed.txt"),
            ws_alias.join("inside.txt"),
        ] {
            let captured = capture(
                &workspace,
                WorkspaceAccess::WorkspaceWrite,
                &state_canonical,
                &floor,
            )
            .unwrap();
            let (_, required) = evaluate_authorization(
                captured,
                vec![],
                maka_fs_tools::WRITE_NAME,
                json!({"path": allowed, "content": "ok"}),
                &context,
            )
            .unwrap();
            assert!(required.filesystem.is_empty());
        }

        let captured = capture(
            &workspace,
            WorkspaceAccess::WorkspaceWrite,
            &state_canonical,
            &floor,
        )
        .unwrap();
        let state_escape = evaluate_authorization(
            captured,
            vec![],
            maka_fs_tools::WRITE_NAME,
            json!({"path": state_alias.join("out/escape.txt"), "content": "no"}),
            &context,
        )
        .err()
        .unwrap();
        assert!(
            state_escape
                .to_string()
                .contains("Host-private files cannot be granted"),
            "{state_escape}"
        );

        let captured = capture(
            &workspace,
            WorkspaceAccess::WorkspaceWrite,
            &state_canonical,
            &floor,
        )
        .unwrap();
        let ws_escape = evaluate_authorization(
            captured,
            vec![],
            maka_fs_tools::WRITE_NAME,
            json!({"path": ws_alias.join("dir_link/escape.txt"), "content": "no"}),
            &context,
        )
        .err()
        .unwrap();
        assert!(
            ws_escape
                .to_string()
                .contains("Write does not support symlink targets"),
            "{ws_escape}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_authorize_allows_mixed_case_and_long_workspace_paths() {
        let temp = TempDir::new("win-auth");
        let root = temp.path().canonicalize().unwrap();
        let state_root = root.join("state");
        std::fs::create_dir_all(&state_root).unwrap();

        let mixed = root.join("MixedCase");
        std::fs::create_dir_all(mixed.join("Sub")).unwrap();
        std::fs::write(mixed.join(r"Sub\Note.txt"), "hello").unwrap();
        let mixed_policy = maka_sandbox::policy_path_from_resolved(&mixed)
            .unwrap()
            .into_owned();
        let mixed_workspace = workspace_at(&mixed_policy);
        let floor = Sandbox::Disabled;
        let state_policy = maka_sandbox::policy_path_from_resolved(&state_root)
            .unwrap()
            .into_owned();
        let captured = capture(
            &mixed_workspace,
            WorkspaceAccess::WorkspaceWrite,
            &state_policy,
            &floor,
        )
        .unwrap();
        let lower_target = mixed_policy
            .join(r"sub\note.txt")
            .to_string_lossy()
            .to_ascii_lowercase();
        let (_, required) = evaluate_authorization(
            captured,
            vec![],
            maka_fs_tools::WRITE_NAME,
            json!({"path": lower_target, "content": "updated"}),
            &AuthorizationContext {
                workspace: &mixed_workspace,
                state_root: &state_policy,
                floor: &floor,
                can_ask: true,
            },
        )
        .unwrap();
        assert!(required.filesystem.is_empty());

        let long_rel = r"segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\deep\sub";
        let long_dir = mixed.join(long_rel);
        std::fs::create_dir_all(&long_dir).unwrap();
        let long_canonical = long_dir.canonicalize().unwrap();
        assert!(long_canonical.as_os_str().len() > 260);
        let long_target_rel = format!("{}/long.txt", long_rel.replace('\\', "/"));

        let captured_write = capture(
            &mixed_workspace,
            WorkspaceAccess::WorkspaceWrite,
            &state_policy,
            &floor,
        )
        .unwrap();
        let (_, required) = evaluate_authorization(
            captured_write,
            vec![],
            maka_fs_tools::WRITE_NAME,
            json!({"path": &long_target_rel, "content": "ok"}),
            &AuthorizationContext {
                workspace: &mixed_workspace,
                state_root: &state_policy,
                floor: &floor,
                can_ask: true,
            },
        )
        .unwrap();
        assert!(required.filesystem.is_empty());

        let captured_ro = capture(
            &mixed_workspace,
            WorkspaceAccess::ReadOnly,
            &state_policy,
            &floor,
        )
        .unwrap();
        let (_, required) = evaluate_authorization(
            captured_ro,
            vec![],
            maka_fs_tools::WRITE_NAME,
            json!({"path": &long_target_rel, "content": "ok"}),
            &AuthorizationContext {
                workspace: &mixed_workspace,
                state_root: &state_policy,
                floor: &floor,
                can_ask: true,
            },
        )
        .unwrap();
        assert_eq!(required.filesystem.len(), 1);
        let requested_path = required.filesystem[0].path.to_string_lossy();
        assert!(!requested_path.starts_with(r"\\?\"));
        assert!(requested_path.len() > 260);

        let long_policy = maka_sandbox::policy_path_from_resolved(&long_canonical)
            .unwrap()
            .into_owned();
        let long_workspace = workspace_at(&long_policy);
        let (sandbox, ceiling) = maka_fs_tools::workspace::permissions::resolve(
            maka_sandbox::Mode::ReadOnly,
            &long_policy,
        )
        .unwrap();
        let captured_long_root = Captured {
            path: long_canonical.clone(),
            directory: cap_std::fs::Dir::open_ambient_dir(
                &long_canonical,
                cap_std::ambient_authority(),
            )
            .unwrap(),
            sandbox,
            ceiling: ceiling.clone(),
            protections: ceiling,
        };
        let (_, required) = evaluate_authorization(
            captured_long_root,
            vec![],
            maka_fs_tools::WRITE_NAME,
            json!({"path": "long-root.txt", "content": "ok"}),
            &AuthorizationContext {
                workspace: &long_workspace,
                state_root: &state_policy,
                floor: &floor,
                can_ask: true,
            },
        )
        .unwrap();
        assert_eq!(required.filesystem.len(), 1);
        assert!(
            !required.filesystem[0]
                .path
                .to_string_lossy()
                .starts_with(r"\\?\")
        );
    }
}
