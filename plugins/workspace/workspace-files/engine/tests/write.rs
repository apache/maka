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

use cap_fs_ext::MetadataExt;
use cap_std::fs::File;
use maka_agent_facts::tools::ToolError;
use maka_agent_facts::tools::ToolExecutor;
use maka_fs_tools::{MutationExecutor, WriteCoordinator, WriteScope};
use serde_json::json;
#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};
use std::{fs, sync::Arc};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn write_contract_authority_bounds_and_inode() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    // Ordinary fixture paths use the same spelling as Node realpath on Windows.
    #[cfg(windows)]
    let root = std::path::PathBuf::from(root.to_str().unwrap().strip_prefix(r"\\?\").unwrap());
    let coordinator = Arc::new(WriteCoordinator::default());
    let executor = MutationExecutor::new(
        &root,
        WriteScope::Restricted {
            roots: vec![root.clone()],
        },
        coordinator.clone(),
    )
    .unwrap();
    fs::write(root.join("text"), "old content").unwrap();
    #[cfg(unix)]
    fs::set_permissions(root.join("text"), fs::Permissions::from_mode(0o640)).unwrap();
    fs::hard_link(root.join("text"), root.join("hard")).unwrap();
    let before = File::from_std(fs::File::open(root.join("text")).unwrap())
        .metadata()
        .unwrap();
    let result = executor
        .invoke(
            "Write".into(),
            json!({"path":"text","content":"零"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        result,
        json!({"kind":"file_write","path":root.join("text"),"bytes":3,"previousContent":"old content"})
    );
    assert_eq!(fs::read(root.join("hard")).unwrap(), "零".as_bytes());
    let after = File::from_std(fs::File::open(root.join("text")).unwrap())
        .metadata()
        .unwrap();
    assert_eq!(
        (before.dev(), before.ino(), before.permissions()),
        (after.dev(), after.ino(), after.permissions())
    );
    let created = executor
        .invoke(
            "Write".into(),
            json!({"path":"new","content":""}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(fs::read(root.join("new")).unwrap(), b"");
    assert_eq!(created["previousContent"], "");
    for previous in [vec![0xff, 0x00], vec![b'x'; 8193]] {
        fs::write(root.join("new"), &previous).unwrap();
        let result = executor
            .invoke(
                "Write".into(),
                json!({"path":"new", "content":"replacement"}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        if let Ok(text) = std::str::from_utf8(&previous) {
            assert_eq!(result["previousContent"], text);
        } else {
            assert!(result.get("previousContent").is_none());
        }
        assert_eq!(fs::read(root.join("new")).unwrap(), b"replacement");
    }
    fs::create_dir(root.join("dir")).unwrap();
    #[cfg(unix)]
    {
        symlink("text", root.join("link")).unwrap();
        symlink("dir", root.join("dir-link")).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(root.join("fifo"))
                .status()
                .unwrap()
                .success()
        );
    }
    for input in [
        json!({"path":"x".repeat(4097),"content":"x"}),
        json!({"path":"text","content":"x","extra":1}),
        #[cfg(unix)]
        json!({"path":"link","content":"x"}),
        json!({"path":"dir","content":"x"}),
        #[cfg(unix)]
        json!({"path":"dir-link/file","content":"x"}),
        #[cfg(unix)]
        json!({"path":"fifo","content":"x"}),
        json!({"path":"missing/child","content":"x"}),
        json!({"path":"../outside","content":"x"}),
    ] {
        assert!(matches!(
            executor
                .invoke("Write".into(), input, CancellationToken::new())
                .await,
            Err(ToolError::Failed(_) | ToolError::Io { .. })
        ));
    }
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(
        executor
            .invoke(
                "Write".into(),
                json!({"path":"text","content":"x"}),
                cancelled
            )
            .await
            .is_err()
    );
    let disabled = MutationExecutor::new(&root, WriteScope::Disabled, coordinator.clone()).unwrap();
    assert!(disabled.names().is_empty());
    assert!(
        disabled
            .invoke(
                "Write".into(),
                json!({"path":"text","content":"x"}),
                CancellationToken::new()
            )
            .await
            .is_err()
    );
    assert_eq!(fs::read(root.join("text")).unwrap(), "零".as_bytes());
    let outside = tempfile::NamedTempFile::new().unwrap();
    assert!(
        executor
            .invoke(
                "Write".into(),
                json!({"path":outside.path(),"content":"x"}),
                CancellationToken::new()
            )
            .await
            .is_err()
    );
    let bypass = MutationExecutor::new(&root, WriteScope::Unrestricted, coordinator).unwrap();
    bypass
        .invoke(
            "Write".into(),
            json!({"path":outside.path(),"content":"bypass"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(fs::read(outside.path()).unwrap(), b"bypass");
    bypass
        .invoke(
            "Edit".into(),
            json!({"path":outside.path(),"old_string":"bypass","new_string":"edited"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(fs::read(outside.path()).unwrap(), b"edited");

    #[cfg(unix)]
    {
        let ext = tempfile::tempdir().unwrap();
        let ext_real = ext.path().canonicalize().unwrap().join("real");
        let ext_link = ext.path().canonicalize().unwrap().join("link");
        fs::create_dir(&ext_real).unwrap();
        symlink(&ext_real, &ext_link).unwrap();
        let ext_target = ext_link.join("note.txt");
        bypass
            .invoke(
                "Write".into(),
                json!({"path":ext_target,"content":"hello"}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        bypass
            .invoke(
                "Edit".into(),
                json!({"path":ext_target,"old_string":"hello","new_string":"world"}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            fs::read_to_string(ext_real.join("note.txt")).unwrap(),
            "world"
        );

        symlink(ext_real.join("note.txt"), ext_real.join("leaf-link.txt")).unwrap();
        for rejected in [
            json!({"path":ext_link.join("leaf-link.txt"),"content":"no"}),
            json!({"path":"dir-link/file","content":"no"}),
            json!({"path":"../outside","content":"no"}),
        ] {
            assert!(
                bypass
                    .invoke("Write".into(), rejected, CancellationToken::new())
                    .await
                    .is_err()
            );
        }
    }

    #[cfg(target_os = "macos")]
    {
        let tmp_dir = tempfile::Builder::new()
            .prefix("maka-unrestricted-tmp-")
            .tempdir_in("/tmp")
            .unwrap();
        let tmp_file = tmp_dir.path().join("sample.txt");
        bypass
            .invoke(
                "Write".into(),
                json!({"path":tmp_file,"content":"alpha\n"}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        bypass
            .invoke(
                "Edit".into(),
                json!({"path":tmp_file,"old_string":"alpha","new_string":"beta"}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        bypass
            .invoke(
                "apply_patch".into(),
                json!({"patch": format!(
                    "*** Begin Patch\n*** Update File: {}\n@@\n-beta\n+gamma\n*** End Patch",
                    tmp_file.display()
                )}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(fs::read_to_string(&tmp_file).unwrap(), "gamma\n");
        assert!(
            bypass
                .invoke(
                    "Write".into(),
                    json!({"path":"/tmp","content":"no"}),
                    CancellationToken::new()
                )
                .await
                .is_err()
        );
    }
}

#[test]
fn editor_saves_the_opened_version_and_rejects_stale_writers() {
    use maka_fs_tools::{
        directory,
        files::{Directory, FileCapture},
        path::WorkspacePath,
    };
    use std::sync::atomic::AtomicBool;
    let f = tempfile::tempdir().unwrap();
    let (workspace, identity) = directory::capture(f.path()).unwrap();
    fs::create_dir(workspace.join("private")).unwrap();
    fs::create_dir(workspace.join("control")).unwrap();
    let root = Directory::open(
        &workspace,
        &identity,
        &workspace.join("private"),
        &workspace.join("control"),
        None,
        None,
        &AtomicBool::new(false),
    )
    .unwrap();
    let path = WorkspacePath::from_bytes(b"README.md").unwrap();
    let file = workspace.join("README.md");
    let cancel = AtomicBool::new(false);
    let bytes = "# 标题\r\n\r\n- one\r\n";
    fs::write(&file, bytes).unwrap();
    let FileCapture::Ready(before) = root.read_file(&path, None, &cancel).unwrap() else {
        panic!("text")
    };
    let edited = format!("{bytes}{}", "追加\r\n".repeat(300_000));
    let version = root
        .save_text(&path, &before.version, &edited, None, &cancel)
        .unwrap()
        .unwrap();
    assert!(matches!(
        root.read_file(&path, Some(&version), &cancel).unwrap(),
        FileCapture::Ready(_)
    ));
    assert_eq!(fs::read_to_string(&file).unwrap(), edited);
    assert_eq!(
        root.save_text(&path, &before.version, "stale", None, &cancel)
            .unwrap(),
        None
    );
    let version = root
        .save_text(&path, &version, "smaller", None, &cancel)
        .unwrap()
        .unwrap();
    fs::hard_link(&file, workspace.join("alias.md")).unwrap();
    assert_eq!(
        root.save_text(&path, &version, "draft", None, &cancel)
            .unwrap_err()
            .to_string(),
        "files_hard_link"
    );
    assert_eq!(
        fs::read_to_string(workspace.join("alias.md")).unwrap(),
        "smaller"
    );
    fs::remove_file(workspace.join("alias.md")).unwrap();
    fs::write(&file, "agent").unwrap();
    assert_eq!(
        root.save_text(&path, &version, "draft", None, &cancel)
            .unwrap(),
        None
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "agent");
}
