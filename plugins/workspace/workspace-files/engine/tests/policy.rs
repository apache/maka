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

use maka_agent_facts::tools::ToolExecutor;
use maka_fs_tools::{MutationExecutor, ReadExecutor, ReadScope, WriteCoordinator, WriteScope};
use maka_sandbox::filesystem::{Access, Policy, Rule};
use serde_json::json;
use std::{fs, sync::Arc};

#[tokio::test]
async fn read_and_mutations_share_nested_policy_including_missing_targets_and_aliases() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    for dir in ["src", "metadata", "private"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    for (file, content) in [
        ("src/code", "needle public"),
        ("metadata/config", "needle metadata"),
        ("private/token", "needle secret"),
        ("src/key.secret", "needle secret"),
    ] {
        fs::write(root.join(file), content).unwrap();
    }
    fs::hard_link(root.join("private/token"), root.join("src/linked")).unwrap();
    let policy = Arc::new(
        Policy {
            default: Access::Deny,
            rules: vec![
                Rule::subtree(&root, Access::Write),
                Rule::subtree(root.join("metadata"), Access::Read),
                Rule::subtree(root.join("future-metadata"), Access::Read),
                Rule::subtree(root.join("private"), Access::Deny),
            ],
            deny_globs: vec![format!("{}/*.secret", root.join("src").display())],
        }
        .compile()
        .unwrap(),
    );
    let read = ReadExecutor::new(&root, ReadScope::Policy(policy.clone())).unwrap();
    let write = MutationExecutor::new(
        &root,
        WriteScope::Policy(policy),
        Arc::new(WriteCoordinator::default()),
    )
    .unwrap();
    let source = read
        .invoke(
            "Read".into(),
            json!({"path":"src/code"}),
            Default::default(),
        )
        .await
        .unwrap();
    assert!(source.to_string().contains("needle public"));
    for path in ["private/token", "src/key.secret"] {
        assert!(
            read.invoke("Read".into(), json!({"path":path}), Default::default())
                .await
                .is_err()
        );
    }
    for path in [
        "metadata/config",
        "metadata/new",
        "future-metadata",
        "private/token",
        "src/key.secret",
        "src/linked",
    ] {
        assert!(
            write
                .invoke(
                    "Write".into(),
                    json!({"path":path,"content":"changed"}),
                    Default::default()
                )
                .await
                .is_err(),
            "{path}"
        );
    }
    assert!(!root.join("future-metadata").exists());
    assert_eq!(
        fs::read_to_string(root.join("private/token")).unwrap(),
        "needle secret"
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("../private", root.join("src/alias")).unwrap();
        std::os::unix::fs::symlink("src/code", root.join("allowed-alias")).unwrap();
        assert!(
            read.invoke(
                "Read".into(),
                json!({"path":"src/alias/token"}),
                Default::default()
            )
            .await
            .is_err()
        );
        assert!(
            read.invoke(
                "Read".into(),
                json!({"path":"allowed-alias"}),
                Default::default()
            )
            .await
            .is_ok()
        );
    }
    write
        .invoke(
            "Write".into(),
            json!({"path":"src/new","content":"normal"}),
            Default::default(),
        )
        .await
        .unwrap();
    let denied = write
        .invoke(
            "apply_patch".into(),
            json!({"patch": "*** Begin Patch\n*** Delete File: metadata/config\n*** End Patch"}),
            Default::default(),
        )
        .await
        .unwrap_err();
    assert!(
        denied.to_string().contains("filesystem policy denies"),
        "{denied}"
    );
    assert_eq!(
        fs::read_to_string(root.join("metadata/config")).unwrap(),
        "needle metadata"
    );
    assert_eq!(fs::read_to_string(root.join("src/new")).unwrap(), "normal");
}

#[tokio::test]
async fn write_bytes_and_copy_binary_enforce_policy_and_refuse_symlinks() {
    use cap_std::{ambient_authority, fs::Dir};

    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    for dir in ["assets", ".agents", ".git/hooks", "private"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    fs::write(root.join(".git/hooks/post-checkout"), "original hook").unwrap();
    fs::write(root.join(".agents/policy.md"), "readonly").unwrap();
    fs::write(root.join("private/secret.png"), b"secret-bytes").unwrap();

    let outside = tempfile::tempdir().unwrap();
    let outside_img = dunce::canonicalize(outside.path())
        .unwrap()
        .join("outside.png");
    fs::write(&outside_img, b"outside-secret").unwrap();

    // Even when the policy defaults to Access::Read (like ReadOnly / WorkspaceWrite),
    // copy_workspace_binary must never escape the captured workspace root via symlinks.
    let policy = Arc::new(
        Policy {
            default: Access::Read,
            rules: vec![
                Rule::subtree(&root, Access::Write),
                Rule::subtree(root.join(".git"), Access::Read),
                Rule::subtree(root.join(".agents"), Access::Read),
                Rule::subtree(root.join("private"), Access::Deny),
            ],
            deny_globs: vec![format!("{}/**/*.denied", root.display())],
        }
        .compile()
        .unwrap(),
    );

    let read_dir = Dir::open_ambient_dir(&root, ambient_authority()).unwrap();
    let read = ReadExecutor::from_directory(root.clone(), read_dir, Some(policy.clone())).unwrap();
    let write_dir = Dir::open_ambient_dir(&root, ambient_authority()).unwrap();
    let write = MutationExecutor::from_directory(
        root.clone(),
        write_dir,
        Arc::new(WriteCoordinator::default()),
        Some(policy),
    )
    .unwrap();

    // Writable nested path with missing parent directories succeeds.
    write
        .write_bytes(
            "assets/nested/out.png".into(),
            b"png-bytes".to_vec(),
            true,
            Default::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        fs::read(root.join("assets/nested/out.png")).unwrap(),
        b"png-bytes"
    );

    // copy_workspace_binary reads allowed files and blocks denied subtrees.
    let copied = read
        .copy_workspace_binary(
            "assets/nested/out.png".into(),
            |meta| Ok(Vec::with_capacity(meta.bytes as usize)),
            Default::default(),
        )
        .await
        .unwrap();
    assert_eq!(copied, b"png-bytes");
    assert!(
        read.copy_workspace_binary(
            "private/secret.png".into(),
            |meta| Ok(Vec::with_capacity(meta.bytes as usize)),
            Default::default(),
        )
        .await
        .is_err()
    );

    // Denied target filename must not leave orphaned parent directories behind.
    assert!(
        write
            .write_bytes(
                "assets/orphan-dir/file.denied".into(),
                b"bad".to_vec(),
                true,
                Default::default(),
            )
            .await
            .is_err()
    );
    assert!(!root.join("assets/orphan-dir").exists());

    // Read-only and denied subtrees reject write_bytes (including missing nested parents).
    for denied in [
        ".agents/evil.png",
        ".agents/sub/evil.png",
        ".git/hooks/evil.png",
        "private/evil.png",
    ] {
        assert!(
            write
                .write_bytes(denied.into(), b"bad".to_vec(), true, Default::default())
                .await
                .is_err(),
            "{denied} should be rejected"
        );
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(
            "../.git/hooks/post-checkout",
            root.join("assets/hook-link.png"),
        )
        .unwrap();
        symlink("../.agents", root.join("assets/agents-link")).unwrap();
        symlink("../private/secret.png", root.join("assets/secret-link.png")).unwrap();
        symlink(&outside_img, root.join("assets/outside-link.png")).unwrap();

        assert!(
            write
                .write_bytes(
                    "assets/hook-link.png".into(),
                    b"pwned".to_vec(),
                    true,
                    Default::default(),
                )
                .await
                .is_err()
        );
        assert!(
            write
                .write_bytes(
                    "assets/agents-link/evil.png".into(),
                    b"pwned".to_vec(),
                    true,
                    Default::default(),
                )
                .await
                .is_err()
        );
        assert!(
            read.copy_workspace_binary(
                "assets/secret-link.png".into(),
                |meta| Ok(Vec::with_capacity(meta.bytes as usize)),
                Default::default(),
            )
            .await
            .is_err()
        );
        assert!(
            read.copy_workspace_binary(
                "assets/outside-link.png".into(),
                |meta| Ok(Vec::with_capacity(meta.bytes as usize)),
                Default::default(),
            )
            .await
            .is_err()
        );
        assert_eq!(
            fs::read_to_string(root.join(".git/hooks/post-checkout")).unwrap(),
            "original hook"
        );
        assert!(!root.join(".agents/evil.png").exists());

        let allowed_ext = tempfile::tempdir().unwrap();
        let allowed_ext_real = allowed_ext.path().canonicalize().unwrap();
        let ws_policy = Arc::new(
            Policy {
                default: Access::Read,
                rules: vec![
                    Rule::subtree(&root, Access::Write),
                    Rule::subtree(&allowed_ext_real, Access::Write),
                ],
                deny_globs: vec![],
            }
            .compile()
            .unwrap(),
        );
        symlink(&allowed_ext_real, root.join("escape-dir")).unwrap();
        let ws_writer = MutationExecutor::from_directory(
            root.clone(),
            cap_std::fs::Dir::open_ambient_dir(&root, cap_std::ambient_authority()).unwrap(),
            Arc::new(WriteCoordinator::default()),
            Some(ws_policy),
        )
        .unwrap();
        assert!(
            ws_writer
                .invoke(
                    "Write".into(),
                    json!({"path":"escape-dir/pwn.txt","content":"no"}),
                    Default::default(),
                )
                .await
                .is_err()
        );
        assert!(!allowed_ext_real.join("pwn.txt").exists());
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn macos_system_aliases_work_across_policy_read_write_and_workspace_roots() {
    use std::os::unix::fs::symlink;

    let tmp_dir = tempfile::Builder::new()
        .prefix("maka-policy-tmp-")
        .tempdir_in("/tmp")
        .unwrap();
    let ws_alias = tmp_dir.path().join("ws");
    let external_alias = tmp_dir.path().join("external.txt");
    let var_temp = tempfile::tempdir().unwrap();
    let var_file = var_temp.path().join("var-note.txt");
    fs::create_dir(&ws_alias).unwrap();
    let ws_canonical = ws_alias.canonicalize().unwrap();

    let (sandbox, _) = maka_fs_tools::workspace::permissions::resolve(
        maka_sandbox::Mode::WorkspaceWrite,
        &ws_canonical,
    )
    .unwrap();
    let maka_sandbox::Sandbox::Managed { filesystem, .. } = sandbox else {
        panic!("expected managed sandbox");
    };
    let policy = Arc::new(filesystem.compile().unwrap());
    let policy_writer = MutationExecutor::new(
        &ws_canonical,
        WriteScope::Policy(policy.clone()),
        Arc::new(WriteCoordinator::default()),
    )
    .unwrap();

    for target in [&external_alias, &var_file] {
        policy_writer
            .invoke(
                "Write".into(),
                json!({"path":target,"content":"one"}),
                Default::default(),
            )
            .await
            .unwrap();
        policy_writer
            .invoke(
                "Edit".into(),
                json!({"path":target,"old_string":"one","new_string":"two"}),
                Default::default(),
            )
            .await
            .unwrap();
        assert_eq!(fs::read_to_string(target).unwrap(), "two");
    }

    let deny_default = Arc::new(
        Policy {
            default: Access::Deny,
            rules: vec![Rule::subtree("/private/tmp", Access::Read)],
            deny_globs: vec![],
        }
        .compile()
        .unwrap(),
    );
    let policy_reader = ReadExecutor::new(&ws_canonical, ReadScope::Policy(deny_default)).unwrap();
    let page = policy_reader
        .invoke(
            "Read".into(),
            json!({"path":external_alias}),
            Default::default(),
        )
        .await
        .unwrap();
    assert!(page.to_string().contains("two"));

    let outside_dir = tmp_dir.path().join("outside");
    fs::create_dir(&outside_dir).unwrap();
    symlink(
        outside_dir.canonicalize().unwrap(),
        ws_canonical.join("link-out"),
    )
    .unwrap();
    let ws_writer = MutationExecutor::from_directory(
        ws_canonical.clone(),
        cap_std::fs::Dir::open_ambient_dir(&ws_canonical, cap_std::ambient_authority()).unwrap(),
        Arc::new(WriteCoordinator::default()),
        Some(policy),
    )
    .unwrap();
    ws_writer
        .invoke(
            "Write".into(),
            json!({"path":ws_alias.join("in-ws.txt"),"content":"ok"}),
            Default::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        fs::read_to_string(ws_canonical.join("in-ws.txt")).unwrap(),
        "ok"
    );
    assert!(
        ws_writer
            .invoke(
                "Write".into(),
                json!({"path":ws_alias.join("link-out/escaped.txt"),"content":"no"}),
                Default::default(),
            )
            .await
            .is_err()
    );
    assert!(!outside_dir.join("escaped.txt").exists());
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn macos_captured_from_directory_and_restricted_aliases_match_normalized_requests() {
    use std::os::unix::fs::symlink;

    let tmp_dir = tempfile::Builder::new()
        .prefix("maka-captured-tmp-")
        .tempdir_in("/tmp")
        .unwrap();
    let captured_alias = tmp_dir.path().join("captured");
    let target_dir = tmp_dir.path().join("target");
    let workspace_alias = tmp_dir.path().join("workspace-alias");
    fs::create_dir(&captured_alias).unwrap();
    fs::create_dir(&target_dir).unwrap();
    let target_canonical = target_dir.canonicalize().unwrap();
    symlink(&target_canonical, &workspace_alias).unwrap();

    // 1. Non-canonical /tmp/<dir> passed to from_directory(..., None) supports relative read/write/edit.
    let read_dir =
        cap_std::fs::Dir::open_ambient_dir(&captured_alias, cap_std::ambient_authority()).unwrap();
    let write_dir = read_dir.try_clone().unwrap();
    let from_dir_reader =
        ReadExecutor::from_directory(captured_alias.clone(), read_dir, None).unwrap();
    let from_dir_writer = MutationExecutor::from_directory(
        captured_alias.clone(),
        write_dir,
        Arc::new(WriteCoordinator::default()),
        None,
    )
    .unwrap();
    from_dir_writer
        .invoke(
            "Write".into(),
            json!({"path":"note.txt","content":"first"}),
            Default::default(),
        )
        .await
        .unwrap();
    from_dir_writer
        .invoke(
            "Edit".into(),
            json!({"path":"note.txt","old_string":"first","new_string":"second"}),
            Default::default(),
        )
        .await
        .unwrap();
    let page = from_dir_reader
        .invoke(
            "Read".into(),
            json!({"path":"note.txt"}),
            Default::default(),
        )
        .await
        .unwrap();
    assert!(page.to_string().contains("second"));
    fs::create_dir(captured_alias.join("sub")).unwrap();
    let dotdot_page = from_dir_reader
        .invoke(
            "Read".into(),
            json!({"path":captured_alias.join("sub/../note.txt")}),
            Default::default(),
        )
        .await
        .unwrap();
    assert!(dotdot_page.to_string().contains("second"));
    assert!(
        from_dir_reader
            .invoke(
                "Read".into(),
                json!({"path":captured_alias.join("sub/../../target")}),
                Default::default(),
            )
            .await
            .is_err()
    );

    // Bare /tmp root passed to from_directory(..., None) also aligns with request normalization.
    let tmp_handle =
        cap_std::fs::Dir::open_ambient_dir("/tmp", cap_std::ambient_authority()).unwrap();
    let bare_tmp_reader =
        ReadExecutor::from_directory(std::path::PathBuf::from("/tmp"), tmp_handle, None).unwrap();
    let rel_to_tmp = captured_alias
        .join("note.txt")
        .strip_prefix("/tmp")
        .unwrap()
        .to_owned();
    let bare_page = bare_tmp_reader
        .invoke(
            "Read".into(),
            json!({"path":rel_to_tmp}),
            Default::default(),
        )
        .await
        .unwrap();
    assert!(bare_page.to_string().contains("second"));

    // 2. Restricted explicit /tmp/.../workspace-alias root supports read/write/edit through the alias.
    let restricted_reader = ReadExecutor::new(
        &workspace_alias,
        ReadScope::Restricted {
            roots: vec![workspace_alias.clone()],
        },
    )
    .unwrap();
    let restricted_writer = MutationExecutor::new(
        &workspace_alias,
        WriteScope::Restricted {
            roots: vec![workspace_alias.clone()],
        },
        Arc::new(WriteCoordinator::default()),
    )
    .unwrap();
    let aliased_file = workspace_alias.join("item.txt");
    restricted_writer
        .invoke(
            "Write".into(),
            json!({"path":aliased_file,"content":"alpha"}),
            Default::default(),
        )
        .await
        .unwrap();
    restricted_writer
        .invoke(
            "Edit".into(),
            json!({"path":aliased_file,"old_string":"alpha","new_string":"beta"}),
            Default::default(),
        )
        .await
        .unwrap();
    let aliased_page = restricted_reader
        .invoke(
            "Read".into(),
            json!({"path":aliased_file}),
            Default::default(),
        )
        .await
        .unwrap();
    assert!(aliased_page.to_string().contains("beta"));
    fs::create_dir(target_dir.join("sub")).unwrap();
    let aliased_dotdot = restricted_reader
        .invoke(
            "Read".into(),
            json!({"path":workspace_alias.join("sub/../item.txt")}),
            Default::default(),
        )
        .await
        .unwrap();
    assert!(aliased_dotdot.to_string().contains("beta"));
    assert!(
        restricted_reader
            .invoke(
                "Read".into(),
                json!({"path":workspace_alias.join("sub/../../captured/note.txt")}),
                Default::default(),
            )
            .await
            .is_err()
    );
    assert!(
        restricted_reader
            .invoke(
                "Read".into(),
                json!({"path":captured_alias.join("note.txt")}),
                Default::default(),
            )
            .await
            .is_err()
    );
}

#[test]
fn workspace_permissions_presets_align_network_and_filesystem_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let ws_canonical = workspace.canonicalize().unwrap();
    let ws_policy = maka_sandbox::policy_path_from_resolved(&ws_canonical).unwrap();

    let (ww_base, ww_ceiling) = maka_fs_tools::workspace::permissions::resolve(
        maka_sandbox::Mode::WorkspaceWrite,
        ws_policy.as_ref(),
    )
    .unwrap();
    let maka_sandbox::Sandbox::Managed {
        filesystem: ww_fs,
        network: ww_net,
    } = ww_base
    else {
        panic!("expected managed sandbox for WorkspaceWrite");
    };
    assert_eq!(ww_net, maka_sandbox::Network::Allowed);
    assert_eq!(ww_ceiling.network(), &maka_sandbox::Network::Allowed);
    let ww_compiled = ww_fs.compile().unwrap();
    assert_eq!(
        ww_compiled.access(&ws_policy.join("file.txt")),
        Access::Write
    );
    assert_eq!(
        ww_compiled.access(&ws_policy.join(".git/HEAD")),
        Access::Read
    );
    assert_eq!(
        ww_compiled.access(&ws_policy.join(".maka/config")),
        Access::Read
    );
    assert_eq!(
        ww_compiled.access(&ws_policy.join(".agents/AGENTS.md")),
        Access::Read
    );
    #[cfg(unix)]
    assert_eq!(
        ww_compiled.access(std::path::Path::new("/etc/hosts")),
        Access::Read
    );
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home_path = std::path::PathBuf::from(home);
        if let Ok(home_canonical) = home_path.canonicalize()
            && let Ok(home_policy) = maka_sandbox::policy_path_from_resolved(&home_canonical)
            && !home_policy.starts_with(ws_policy.as_ref())
            && !ws_policy.starts_with(home_policy.as_ref())
        {
            assert_eq!(
                ww_compiled.access(&home_policy.join(".ssh/authorized_keys")),
                Access::Read
            );
        }
    }

    let (ro_base, ro_ceiling) = maka_fs_tools::workspace::permissions::resolve(
        maka_sandbox::Mode::ReadOnly,
        ws_policy.as_ref(),
    )
    .unwrap();
    let maka_sandbox::Sandbox::Managed {
        filesystem: ro_fs,
        network: ro_net,
    } = ro_base
    else {
        panic!("expected managed sandbox for ReadOnly");
    };
    assert_eq!(ro_net, maka_sandbox::Network::Denied);
    assert_eq!(ro_ceiling.network(), &maka_sandbox::Network::Allowed);
    assert_eq!(
        ro_fs.compile().unwrap().access(&ws_policy.join("file.txt")),
        Access::Read
    );

    let (full_base, full_ceiling) = maka_fs_tools::workspace::permissions::resolve(
        maka_sandbox::Mode::DangerFullAccess,
        ws_policy.as_ref(),
    )
    .unwrap();
    assert_eq!(full_base, maka_sandbox::Sandbox::Disabled);
    assert_eq!(full_ceiling, maka_sandbox::Sandbox::Disabled);
}
