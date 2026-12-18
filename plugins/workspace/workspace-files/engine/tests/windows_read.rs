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

#![cfg(windows)]

use maka_agent_facts::tools::ToolExecutor;
use maka_fs_tools::{MutationExecutor, ReadExecutor, ReadScope, WriteCoordinator, WriteScope};
use serde_json::json;
use std::{fs, path::Path, sync::Arc};
use tokio_util::sync::CancellationToken;

async fn read(
    executor: &ReadExecutor,
    path: impl AsRef<Path>,
) -> Result<serde_json::Value, maka_agent_facts::tools::ToolError> {
    executor
        .invoke(
            "Read".into(),
            json!({"path":path.as_ref()}),
            CancellationToken::new(),
        )
        .await
}

#[tokio::test]
async fn case_sensitive_sibling_roots_do_not_alias_reads_or_mutations() {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_CASE_SENSITIVE_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
        FileCaseSensitiveInfo, SetFileInformationByHandle,
    };
    let temp = tempfile::tempdir().unwrap();
    let directory = fs::OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(temp.path())
        .unwrap();
    let info = FILE_CASE_SENSITIVE_INFO { Flags: 1 };
    // SAFETY: the handle grants WRITE_ATTRIBUTES; the structure matches the class.
    assert_ne!(
        unsafe {
            SetFileInformationByHandle(
                directory.as_raw_handle(),
                FileCaseSensitiveInfo,
                std::ptr::from_ref(&info).cast(),
                size_of::<FILE_CASE_SENSITIVE_INFO>() as u32,
            )
        },
        0,
        "{}",
        std::io::Error::last_os_error()
    );
    drop(directory);
    let upper = temp.path().join("Repo");
    let lower = temp.path().join("repo");
    fs::create_dir(&upper).unwrap();
    fs::create_dir(&lower).unwrap();
    fs::write(upper.join("file"), "upper").unwrap();
    fs::write(lower.join("file"), "lower").unwrap();
    let reader = ReadExecutor::new(
        &upper,
        ReadScope::Restricted {
            roots: vec![upper.clone()],
        },
    )
    .unwrap();
    assert!(read(&reader, lower.join("file")).await.is_err());
    let writes = Arc::new(WriteCoordinator::default());
    let writer = MutationExecutor::new(
        &upper,
        WriteScope::Restricted {
            roots: vec![upper.clone()],
        },
        writes.clone(),
    )
    .unwrap();
    for (name, input) in [
        (
            "Write",
            json!({"path":lower.join("file"),"content":"wrong"}),
        ),
        (
            "apply_patch",
            json!({"patch": format!("*** Begin Patch\n*** Delete File: {}\n*** End Patch", lower.join("file").display())}),
        ),
    ] {
        assert!(
            writer
                .invoke(name.into(), input, CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(fs::read(upper.join("file")).unwrap(), b"upper");
        assert_eq!(fs::read(lower.join("file")).unwrap(), b"lower");
    }
    let union = MutationExecutor::new(
        &upper,
        WriteScope::Restricted {
            roots: vec![upper.clone(), lower.clone()],
        },
        writes,
    )
    .unwrap();
    union
        .invoke(
            "Write".into(),
            json!({"path":lower.join("file"),"content":"changed"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(fs::read(upper.join("file")).unwrap(), b"upper");
    assert_eq!(fs::read(lower.join("file")).unwrap(), b"changed");
}

#[tokio::test]
async fn windows_path_spellings_preserve_the_captured_scope_and_directory_identity() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Workspace-Ä");
    let outside = temp.path().join("Workspace-Ä-outside");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(root.join("text"), "admitted").unwrap();
    fs::write(outside.join("text"), "outside").unwrap();
    let canonical = root.canonicalize().unwrap();
    let executor = ReadExecutor::new(
        &canonical,
        ReadScope::Restricted {
            roots: vec![canonical.clone()],
        },
    )
    .unwrap();
    for path in [
        root.join("text"),
        canonical.join("text"),
        root.join("text").to_str().unwrap().to_lowercase().into(),
        root.join("text")
            .to_str()
            .unwrap()
            .replace('\\', "/")
            .into(),
        "text".into(),
    ] {
        assert_eq!(
            read(&executor, &path).await.unwrap(),
            json!({"content":"admitted","offset":0,"returnedLines":1,"totalLines":1,"next":null}),
            "{path:?}"
        );
    }
    let rooted = root.join("text");
    let mut components = rooted.components();
    components.next().unwrap();
    assert_eq!(
        read(&executor, components.as_path()).await.unwrap(),
        json!({"content":"admitted","offset":0,"returnedLines":1,"totalLines":1,"next":null})
    );
    for path in [
        outside.join("text"),
        root.join("../Workspace-Ä-outside/text"),
        r"C:text".into(),
        r"\\.\pipe\maka-not-a-filesystem-path".into(),
        r"\\?\GLOBALROOT\Device\Null".into(),
    ] {
        assert!(read(&executor, &path).await.is_err(), "{path:?}");
    }
    let union = ReadExecutor::new(
        &canonical,
        ReadScope::Restricted {
            roots: vec![canonical.clone(), temp.path().to_owned()],
        },
    )
    .unwrap();
    assert_eq!(
        read(&union, "../Workspace-Ä-outside/text").await.unwrap(),
        json!({"content":"outside","offset":0,"returnedLines":1,"totalLines":1,"next":null})
    );
    // cap-std keeps Windows directories unrenameable while their capability is
    // held. Unlike Unix, the attempted replacement itself must fail.
    let moved = temp.path().join("moved");
    assert!(fs::rename(&root, &moved).is_err());
    assert_eq!(
        read(&executor, "text").await.unwrap(),
        json!({"content":"admitted","offset":0,"returnedLines":1,"totalLines":1,"next":null})
    );
    drop(executor);
    drop(union);
    fs::rename(&root, &moved).unwrap();

    let bypass = ReadExecutor::new(&outside, ReadScope::Unrestricted).unwrap();
    assert_eq!(
        read(&bypass, outside.join("text")).await.unwrap(),
        json!({"content":"outside","offset":0,"returnedLines":1,"totalLines":1,"next":null})
    );
}

#[tokio::test]
async fn forward_slash_relative_and_workspace_paths_work_under_policy() {
    use cap_std::{ambient_authority, fs::Dir};
    use maka_sandbox::filesystem::{Access, Policy, Rule};

    let temp = tempfile::tempdir().unwrap();
    let canonical = temp.path().canonicalize().unwrap();
    fs::create_dir_all(canonical.join(".agents")).unwrap();
    fs::create_dir_all(canonical.join(r"src\nested")).unwrap();
    fs::write(canonical.join(".agents/policy.md"), "readonly").unwrap();
    let policy_root = maka_sandbox::policy_path_from_resolved(&canonical)
        .unwrap()
        .into_owned();
    let policy = Arc::new(
        Policy {
            default: Access::Read,
            rules: vec![
                Rule::subtree(&policy_root, Access::Write),
                Rule::subtree(policy_root.join(".agents"), Access::Read),
            ],
            deny_globs: vec![],
        }
        .compile()
        .unwrap(),
    );

    let read_exec = ReadExecutor::from_directory(
        canonical.clone(),
        Dir::open_ambient_dir(&canonical, ambient_authority()).unwrap(),
        Some(policy.clone()),
    )
    .unwrap();
    let write_exec = MutationExecutor::from_directory(
        canonical.clone(),
        Dir::open_ambient_dir(&canonical, ambient_authority()).unwrap(),
        Arc::new(WriteCoordinator::default()),
        Some(policy),
    )
    .unwrap();

    let display = maka_fs_tools::mutation_paths(
        "Write",
        json!({"path": "src/nested/file.txt", "content": "one"}),
        &canonical,
    )
    .unwrap();
    assert_eq!(display, vec![policy_root.join(r"src\nested\file.txt")]);

    write_exec
        .invoke(
            "Write".into(),
            json!({"path": "src/nested/file.txt", "content": "one\n"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let forward_abs = format!("{}/src/nested/file.txt", policy_root.display()).replace('\\', "/");
    write_exec
        .invoke(
            "Edit".into(),
            json!({"path": forward_abs, "old_string": "one", "new_string": "two"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let lower_abs = policy_root
        .join(r"src\nested\file.txt")
        .to_string_lossy()
        .to_ascii_lowercase();
    write_exec
        .invoke(
            "apply_patch".into(),
            json!({
                "patch": format!(
                    "*** Begin Patch\n*** Update File: {lower_abs}\n@@\n-two\n+three\n*** End Patch"
                )
            }),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    for path in ["src/nested/file.txt", &forward_abs, &lower_abs] {
        assert_eq!(
            read(&read_exec, path).await.unwrap(),
            json!({"content":"three\n","offset":0,"returnedLines":2,"totalLines":2,"next":null}),
            "{path}"
        );
    }

    assert!(
        write_exec
            .invoke(
                "Write".into(),
                json!({"path": ".agents/policy.md", "content": "tamper"}),
                CancellationToken::new(),
            )
            .await
            .is_err()
    );
    assert!(
        write_exec
            .invoke(
                "apply_patch".into(),
                json!({"patch": "*** Begin Patch\n*** Update File: .agents/policy.md\n@@\n-readonly\n+tamper\n*** End Patch"}),
                CancellationToken::new(),
            )
            .await
            .is_err()
    );
    let parent_err = write_exec
        .invoke(
            "Write".into(),
            json!({"path": "../outside.txt", "content": "escape"}),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(
        parent_err
            .to_string()
            .contains("Write does not support parent"),
        "{parent_err}"
    );
}

#[tokio::test]
async fn long_windows_paths_exceeding_max_path_still_authorize_under_policy() {
    use cap_std::{ambient_authority, fs::Dir};
    use maka_sandbox::filesystem::{Access, Policy, Rule};

    let temp = tempfile::tempdir().unwrap();
    let canonical = temp.path().canonicalize().unwrap();
    let nested = canonical.join(r"segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789\segment_0123456789");
    fs::create_dir_all(nested.join(r"deep\sub")).unwrap();
    let nested_canonical = nested.canonicalize().unwrap();
    assert!(nested_canonical.as_os_str().len() > 260);
    let policy_root = maka_sandbox::policy_path_from_resolved(&canonical)
        .unwrap()
        .into_owned();
    let policy = Arc::new(
        Policy {
            default: Access::Read,
            rules: vec![Rule::subtree(&policy_root, Access::Write)],
            deny_globs: vec![],
        }
        .compile()
        .unwrap(),
    );

    let read_exec = ReadExecutor::from_directory(
        nested_canonical.clone(),
        Dir::open_ambient_dir(&nested_canonical, ambient_authority()).unwrap(),
        Some(policy.clone()),
    )
    .unwrap();
    let write_exec = MutationExecutor::from_directory(
        nested_canonical.clone(),
        Dir::open_ambient_dir(&nested_canonical, ambient_authority()).unwrap(),
        Arc::new(WriteCoordinator::default()),
        Some(policy),
    )
    .unwrap();

    let write_result = write_exec
        .invoke(
            "Write".into(),
            json!({"path": "deep/sub/long.txt", "content": "long-path-ok"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let returned_path = write_result["path"].as_str().unwrap().to_owned();
    assert!(!returned_path.starts_with(r"\\?\"));
    assert!(returned_path.len() > 260);

    assert_eq!(
        read(&read_exec, "deep/sub/long.txt").await.unwrap(),
        json!({"content":"long-path-ok","offset":0,"returnedLines":1,"totalLines":1,"next":null})
    );
    assert_eq!(
        read(&read_exec, "deep/../deep/sub/long.txt").await.unwrap(),
        json!({"content":"long-path-ok","offset":0,"returnedLines":1,"totalLines":1,"next":null})
    );
    assert_eq!(
        read(&read_exec, &returned_path).await.unwrap(),
        json!({"content":"long-path-ok","offset":0,"returnedLines":1,"totalLines":1,"next":null})
    );

    let sibling = nested_canonical.parent().unwrap().join("sibling.txt");
    fs::write(&sibling, "sibling-ok").unwrap();
    assert_eq!(
        read(&read_exec, "../sibling.txt").await.unwrap(),
        json!({"content":"sibling-ok","offset":0,"returnedLines":1,"totalLines":1,"next":null})
    );

    let rooted_short = canonical.join("rooted.txt");
    fs::write(&rooted_short, "rooted-ok").unwrap();
    fs::create_dir_all(canonical.join("sub")).unwrap();
    let rooted_parent = format!(
        "{}\\sub\\..\\rooted.txt",
        canonical
            .components()
            .skip(1)
            .collect::<std::path::PathBuf>()
            .display()
    );
    assert_eq!(
        read(&read_exec, &rooted_parent).await.unwrap(),
        json!({"content":"rooted-ok","offset":0,"returnedLines":1,"totalLines":1,"next":null})
    );

    write_exec
        .invoke(
            "Edit".into(),
            json!({"path": &returned_path, "old_string": "long-path-ok", "new_string": "long-path-edited"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        read(&read_exec, &returned_path).await.unwrap(),
        json!({"content":"long-path-edited","offset":0,"returnedLines":1,"totalLines":1,"next":null})
    );

    let materialized =
        maka_fs_tools::workspace::permissions::materialize(maka_sandbox::grant::Permissions {
            filesystem: vec![Rule::exact(
                Path::new(&returned_path).with_file_name("new-long.txt"),
                Access::Write,
            )],
            network: maka_sandbox::Network::Denied,
        })
        .unwrap();
    assert_eq!(materialized.filesystem.len(), 1);
    assert!(
        !materialized.filesystem[0]
            .path
            .to_string_lossy()
            .starts_with(r"\\?\")
    );
}
