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
    }
}
