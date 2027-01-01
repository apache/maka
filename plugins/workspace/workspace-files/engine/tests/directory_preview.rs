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

use maka_fs_tools::{
    directory,
    files::{Directory, DirectoryListCursor, FileKind},
    path::{FileReadPath, WorkspacePath},
};
use maka_sandbox::filesystem::{Access, Policy, Rule};
#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};
use std::{fs, path::Path, sync::atomic::AtomicBool};

fn err_code(err: std::io::Error) -> String {
    err.to_string()
}

#[cfg(unix)]
fn is_root_user() -> bool {
    std::process::Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .is_some_and(|uid| uid.trim() == "0")
}

#[test]
fn external_directory_lists_paginates_handles_symlinks_policy_and_excludes_private_roots() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let target = root.join("browse");
    let private_dir = target.join("maka-private");
    let control_dir = target.join("maka-control");
    let policy_denied_dir = target.join("policy-secret");
    let sub_dir = target.join("sub");
    fs::create_dir_all(&private_dir).unwrap();
    fs::create_dir_all(&control_dir).unwrap();
    fs::create_dir_all(&policy_denied_dir).unwrap();
    fs::create_dir_all(&sub_dir).unwrap();
    fs::write(target.join("alpha.txt"), "hello").unwrap();
    fs::write(target.join("deny.key"), "top-secret").unwrap();
    fs::write(private_dir.join("secret.txt"), "secret").unwrap();
    fs::write(policy_denied_dir.join("hidden.txt"), "hidden").unwrap();
    #[cfg(unix)]
    {
        fs::write(target.join(r"reportsdraft.txt"), "posix-backslash").unwrap();
        symlink(&target, target.join("loop_self")).unwrap();
        symlink(target.join("missing_target"), target.join("dangling")).unwrap();
        symlink(&target, root.join("link_to_browse")).unwrap();
        symlink(target.join("alpha.txt"), root.join("link_to_file")).unwrap();
    }

    let cancel = AtomicBool::new(false);
    let excluded = vec![private_dir.clone()];
    let policy = Policy {
        default: Access::Read,
        rules: vec![
            Rule::subtree(&policy_denied_dir, Access::Deny),
            Rule::exact(target.join("deny.key"), Access::Deny),
        ],
        deny_globs: Vec::new(),
    }
    .compile()
    .unwrap();

    for denied in [&private_dir, &control_dir, &policy_denied_dir] {
        let err = Directory::list_external_directory(
            denied,
            None,
            Some(&policy),
            &excluded,
            None,
            &control_dir,
            &cancel,
        )
        .unwrap_err();
        assert_eq!(err_code(err), "files_private", "path={}", denied.display());
    }

    let page = Directory::list_external_directory(
        &target,
        None,
        Some(&policy),
        &excluded,
        None,
        &control_dir,
        &cancel,
    )
    .unwrap();
    assert!(page.next.is_none());
    assert!(!page.has_omitted_entries);
    assert!(!page.workspace_root);
    let (_, expected_identity) = directory::capture(&target).unwrap();
    assert_eq!(page.directory_identity, expected_identity);

    let names: Vec<&str> = page.entries.iter().map(|e| e.name.as_str()).collect();
    assert!(!names.contains(&"maka-private"));
    assert!(!names.contains(&"maka-control"));
    assert!(!names.contains(&"policy-secret"));
    assert!(!names.contains(&"deny.key"));
    assert_eq!(page.entries[0].name, "sub");
    assert_eq!(page.entries[0].kind, FileKind::Directory);
    assert_eq!(
        page.entries[0].path,
        FileReadPath::External {
            absolute: sub_dir.to_str().unwrap().to_owned()
        }
    );
    assert!(names.contains(&"alpha.txt"));
    #[cfg(unix)]
    {
        assert!(
            names.contains(&r"reportsdraft.txt"),
            "POSIX filename with literal backslash must be preserved"
        );
        let loop_entry = page.entries.iter().find(|e| e.name == "loop_self").unwrap();
        assert_eq!(loop_entry.kind, FileKind::Symlink);
        let dangling_entry = page.entries.iter().find(|e| e.name == "dangling").unwrap();
        assert_eq!(dangling_entry.kind, FileKind::Symlink);

        let via_link = Directory::list_external_directory(
            &root.join("link_to_browse"),
            None,
            Some(&policy),
            &excluded,
            None,
            &control_dir,
            &cancel,
        )
        .unwrap();
        assert_eq!(via_link.directory_identity, expected_identity);
        assert_eq!(via_link.entries.len(), page.entries.len());

        let file_link_err = Directory::list_external_directory(
            &root.join("link_to_file"),
            None,
            Some(&policy),
            &excluded,
            None,
            &control_dir,
            &cancel,
        )
        .unwrap_err();
        assert_eq!(err_code(file_link_err), "files_not_directory");
    }

    let managed = private_dir.join("worktree-1");
    fs::create_dir_all(&managed).unwrap();
    fs::write(managed.join("ok.rs"), "fn main() {}").unwrap();
    let managed_page = Directory::list_external_directory(
        &managed,
        None,
        Some(&policy),
        &excluded,
        Some(&managed),
        &control_dir,
        &cancel,
    )
    .unwrap();
    assert_eq!(managed_page.entries.len(), 1);
    assert_eq!(managed_page.entries[0].name, "ok.rs");

    let big = root.join("big");
    fs::create_dir_all(&big).unwrap();
    for idx in 0..70 {
        fs::create_dir(big.join(format!("dir_{idx:03}"))).unwrap();
    }
    for idx in 0..80 {
        fs::write(big.join(format!("file_{idx:03}.txt")), "").unwrap();
    }
    let mut all = Vec::new();
    let mut cursor: Option<DirectoryListCursor> = None;
    let mut pages = 0;
    let mut seen_identity = None;
    loop {
        let p = Directory::list_external_directory(
            &big,
            cursor.as_ref(),
            Some(&policy),
            &excluded,
            None,
            &control_dir,
            &cancel,
        )
        .unwrap();
        if let Some(prev) = &seen_identity {
            assert_eq!(&p.directory_identity, prev);
        } else {
            seen_identity = Some(p.directory_identity.clone());
        }
        pages += 1;
        all.extend(p.entries);
        match p.next {
            Some(next_cursor) => cursor = Some(next_cursor),
            None => break,
        }
    }
    assert_eq!(pages, 2);
    assert_eq!(all.len(), 150);
    assert_eq!(all[0].name, "dir_000");
    assert_eq!(all[69].name, "dir_069");
    assert_eq!(all[70].name, "file_000.txt");
    assert_eq!(all[149].name, "file_079.txt");

    let bad_id_cursor = DirectoryListCursor::External {
        directory_identity: expected_identity,
        is_directory: true,
        after: "dir_000".into(),
    };
    let bad_id_err = Directory::list_external_directory(
        &big,
        Some(&bad_id_cursor),
        Some(&policy),
        &excluded,
        None,
        &control_dir,
        &cancel,
    )
    .unwrap_err();
    assert_eq!(err_code(bad_id_err), "files_invalid_cursor");

    let missing_err = Directory::list_external_directory(
        &root.join("does-not-exist"),
        None,
        Some(&policy),
        &excluded,
        None,
        &control_dir,
        &cancel,
    )
    .unwrap_err();
    assert_eq!(err_code(missing_err), "files_not_found");

    let file_err = Directory::list_external_directory(
        &target.join("alpha.txt"),
        None,
        Some(&policy),
        &excluded,
        None,
        &control_dir,
        &cancel,
    )
    .unwrap_err();
    assert_eq!(err_code(file_err), "files_not_directory");

    let rel_err = Directory::list_external_directory(
        Path::new("relative/dir"),
        None,
        Some(&policy),
        &excluded,
        None,
        &control_dir,
        &cancel,
    )
    .unwrap_err();
    assert_eq!(err_code(rel_err), "files_invalid_path");

    let cursor_err = Directory::list_external_directory(
        &target,
        Some(&DirectoryListCursor::External {
            directory_identity: page.directory_identity.clone(),
            is_directory: false,
            after: "bad/cursor".into(),
        }),
        Some(&policy),
        &excluded,
        None,
        &control_dir,
        &cancel,
    )
    .unwrap_err();
    assert_eq!(err_code(cursor_err), "files_invalid_cursor");

    #[cfg(unix)]
    if !is_root_user() {
        let locked = root.join("locked");
        fs::create_dir_all(&locked).unwrap();
        fs::write(locked.join("hidden.txt"), "x").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let locked_res = Directory::list_external_directory(
            &locked,
            None,
            Some(&policy),
            &excluded,
            None,
            &control_dir,
            &cancel,
        );
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            err_code(locked_res.expect_err("non-root must receive PermissionDenied")),
            "files_permission_denied"
        );
    }
}

#[test]
fn workspace_and_external_enforce_identical_policy_and_filter_before_paging() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let workspace = root.join("ws");
    let private_root = root.join("private");
    let control = root.join("control");
    fs::create_dir_all(workspace.join("visible")).unwrap();
    fs::create_dir_all(workspace.join("blocked")).unwrap();
    fs::create_dir_all(&private_root).unwrap();
    fs::create_dir_all(&control).unwrap();
    fs::write(workspace.join("visible/a.txt"), "a").unwrap();
    fs::write(workspace.join("visible/secret.env"), "s").unwrap();
    fs::write(workspace.join("blocked/x.txt"), "x").unwrap();

    let (_, identity) = directory::capture(&workspace).unwrap();
    let cancel = AtomicBool::new(false);

    let policy = Policy {
        default: Access::Deny,
        rules: vec![
            Rule::subtree(&workspace, Access::Read),
            Rule::subtree(workspace.join("blocked"), Access::Deny),
            Rule::exact(workspace.join("visible/secret.env"), Access::Deny),
        ],
        deny_globs: Vec::new(),
    }
    .compile()
    .unwrap();

    let visible_dir = Directory::open(
        &workspace,
        &identity,
        &private_root,
        &control,
        None,
        Some(&WorkspacePath::from_bytes(b"visible").unwrap()),
        &cancel,
    )
    .unwrap();
    let ws_page = visible_dir
        .list_permitted(None, Some(&policy), &cancel)
        .unwrap();
    let ext_page = Directory::list_external_directory(
        &workspace.join("visible"),
        None,
        Some(&policy),
        std::slice::from_ref(&private_root),
        None,
        &control,
        &cancel,
    )
    .unwrap();

    let ws_names: Vec<&str> = ws_page.entries.iter().map(|e| e.name.as_str()).collect();
    let ext_names: Vec<&str> = ext_page.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(ws_names, vec!["a.txt"]);
    assert_eq!(ext_names, ws_names);
    assert_eq!(ws_page.directory_identity, ext_page.directory_identity);
    assert!(matches!(
        ws_page.entries[0].path,
        FileReadPath::Workspace(_)
    ));

    let blocked_dir = Directory::open(
        &workspace,
        &identity,
        &private_root,
        &control,
        None,
        Some(&WorkspacePath::from_bytes(b"blocked").unwrap()),
        &cancel,
    )
    .unwrap();
    let ws_err = blocked_dir
        .list_permitted(None, Some(&policy), &cancel)
        .unwrap_err();
    let ext_err = Directory::list_external_directory(
        &workspace.join("blocked"),
        None,
        Some(&policy),
        std::slice::from_ref(&private_root),
        None,
        &control,
        &cancel,
    )
    .unwrap_err();
    assert_eq!(err_code(ws_err), "files_private");
    assert_eq!(err_code(ext_err), "files_private");
}

#[test]
fn directory_page_trims_to_512kib_wire_budget_and_resumes_cursor() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    // Create a deep base path + long filenames so 128 entries exceed 512 KiB JSON if untrimmed.
    let mut deep = root.join("budget");
    for idx in 0..80 {
        deep = deep.join(format!(
            "s{idx:02}_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        ));
    }
    if fs::create_dir_all(&deep).is_err() {
        // Fallback within OS PATH_MAX while still producing >128 long-named files.
        deep = root.join("budget_fallback");
        for idx in 0..16 {
            deep = deep.join(format!("seg_{idx:02}_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
        }
        fs::create_dir_all(&deep).unwrap();
    }
    let total_entries = 128;
    for idx in 0..total_entries {
        let name = format!("f_{idx:03}_{}.txt", "x".repeat(180));
        fs::write(deep.join(name), "").unwrap();
    }

    let cancel = AtomicBool::new(false);
    let control = root.join("control");
    fs::create_dir_all(&control).unwrap();

    let mut collected = Vec::new();
    let mut cursor: Option<DirectoryListCursor> = None;
    loop {
        let page = Directory::list_external_directory(
            &deep,
            cursor.as_ref(),
            None,
            &[],
            None,
            &control,
            &cancel,
        )
        .unwrap();
        let wire_bytes = serde_json::to_vec(&page).unwrap().len();
        assert!(
            wire_bytes <= 512 * 1024,
            "wire payload {wire_bytes} exceeded 512 KiB budget"
        );
        collected.extend(page.entries.into_iter().map(|e| e.name));
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert_eq!(collected.len(), total_entries);
}

#[cfg(unix)]
#[test]
fn directory_preview_marks_non_utf8_entries_as_omitted() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path().join("non_utf8");
    fs::create_dir(&dir).expect("create dir");
    let bad_path = dir.join(OsStr::from_bytes(b"bad\xffname.txt"));
    // APFS rejects invalid UTF-8 filenames with EILSEQ; run when the filesystem accepts them.
    let control = temp.path().join("control");
    fs::create_dir_all(&control).expect("create control");
    let cancel = AtomicBool::new(false);
    if fs::write(&bad_path, b"x").is_ok() {
        let page =
            Directory::list_external_directory(&dir, None, None, &[], None, &control, &cancel)
                .expect("list non-utf8 dir");
        assert!(page.entries.is_empty());
        assert!(page.has_omitted_entries);
    }
}
