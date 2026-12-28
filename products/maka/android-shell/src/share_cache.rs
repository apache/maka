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

use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

pub(super) enum ShareSource {
    Retained,
    WorkspaceExport,
}

impl ShareSource {
    pub(super) fn persist(
        self,
        root: &Path,
        name: Option<&str>,
        from: &Path,
    ) -> io::Result<PathBuf> {
        let name = name.map(Path::new).unwrap_or(from);
        persist(root, name, |to| match self {
            // TMPDIR and maka-share are siblings in the app cache.
            Self::WorkspaceExport => fs::rename(from, to),
            Self::Retained => fs::copy(from, to).map(drop),
        })
    }
}

pub(super) fn persist(
    root: &Path,
    name: &Path,
    write: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    let dir = tempfile::Builder::new().prefix("share-").tempdir_in(root)?;
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
    let path = dir.path().join(sanitize_share_name(name));
    write(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    // FileProvider opens this later; only completed shares survive until pruning.
    let _ = dir.keep();
    Ok(path)
}

fn sanitize_share_name(name: &Path) -> &str {
    let base = name
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment.bin");
    if base.is_empty()
        || base == "."
        || base == ".."
        || base.contains(['\\', ':', '/'])
        || base.chars().any(char::is_control)
    {
        "attachment.bin"
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_mobile_core::media::StagedFile;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn workspace_export_moves_the_staged_file_but_retained_shares_copy_it() {
        let root = tempfile::tempdir().unwrap();
        let file = StagedFile::new("report.csv").unwrap();
        fs::write(file.path(), b"original").unwrap();
        let inode = fs::metadata(file.path()).unwrap().ino();
        let copy = ShareSource::Retained
            .persist(root.path(), Some("copy.csv"), file.path())
            .unwrap();
        assert_eq!(copy.file_name().unwrap(), "copy.csv");
        assert_ne!(fs::metadata(&copy).unwrap().ino(), inode);
        assert_eq!(fs::read(&copy).unwrap(), b"original");

        let moved = ShareSource::WorkspaceExport
            .persist(root.path(), None, file.path())
            .unwrap();
        assert_eq!(moved.file_name().unwrap(), "report.csv");
        assert!(!file.path().try_exists().unwrap());
        drop(file);
        assert_eq!(fs::metadata(&moved).unwrap().ino(), inode);
        assert_eq!(fs::read(moved).unwrap(), b"original");
    }

    #[test]
    fn failed_share_removes_partial_output_and_only_its_own_directory() {
        let root = tempfile::tempdir().unwrap();
        let earlier = persist(root.path(), Path::new("report.csv"), |path| {
            fs::write(path, b"ok")
        })
        .unwrap();
        let err = persist(root.path(), Path::new("report.csv"), |path| {
            fs::write(path, b"partial")?;
            fs::File::create_new(path).map(drop)
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        let missing = root.path().join("missing.csv");
        let err = ShareSource::WorkspaceExport
            .persist(root.path(), None, &missing)
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert_eq!(fs::read(earlier).unwrap(), b"ok");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}
