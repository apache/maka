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

use crate::{BinaryFileMetadata, ReadOutput, ReadScope, failed};
#[cfg(unix)]
use cap_std::fs::OpenOptionsExt;
use cap_std::{
    ambient_authority,
    fs::{Dir, File, OpenOptions},
};
use maka_agent_facts::read::ReadRequest;
use maka_agent_facts::tools::ToolError;
use maka_sandbox::filesystem::Compiled;
use std::sync::Arc;
use std::{
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

mod directory;
mod path;
pub(crate) use directory::Directory;
pub(crate) use path::{join_preserving_components, within_canonical_root};

pub fn relative_to_captured<'a>(
    absolute: &'a Path,
    root: &Path,
    directory: &Dir,
) -> Option<&'a Path> {
    path::relative_to(absolute, root, directory)
}

pub fn same_path_spelling(left: &Path, right: &Path) -> bool {
    path::same_spelling(left, right)
}

pub fn normalize_system_alias(path: PathBuf) -> PathBuf {
    path::normalize_system_alias(path)
}

/// Resolve external parent aliases for both approval and execution. Keep the
/// leaf intact so a symlink cannot be mistaken for its target or a new file.
pub fn resolve_external_write_path(absolute: &Path) -> Result<PathBuf, ToolError> {
    if path::has_parent_dir(absolute) {
        return Err(failed("Write does not support parent (..) path components"));
    }
    let name = absolute
        .file_name()
        .ok_or_else(|| failed("Write requires a file name"))?;
    let parent = absolute
        .parent()
        .ok_or_else(|| failed("Write requires a parent directory"))?;
    Ok(parent
        .canonicalize()
        .map_err(crate::write_target::io_error)?
        .join(name))
}

struct Root {
    path: PathBuf,
    aliases: Vec<PathBuf>,
    dir: Dir,
}

pub(crate) struct Authority {
    cwd: PathBuf,
    scope: CapturedScope,
    policy: Option<Arc<Compiled>>,
}

pub(crate) struct Route {
    pub root: Directory,
    pub relative: PathBuf,
}

enum CapturedScope {
    Restricted(Vec<Root>),
    Workspace(Root),
    Unrestricted,
}

impl Authority {
    pub(crate) fn from_directory(
        path: PathBuf,
        dir: Dir,
        policy: Option<Arc<Compiled>>,
    ) -> Result<Self, ToolError> {
        if !path.is_absolute() {
            return Err(failed("Captured directory location must be absolute"));
        }
        let normalized = path::normalize_system_root_alias(path.clone());
        let mut aliases = vec![normalized.clone()];
        if path != normalized {
            aliases.push(path);
        }
        let root = Root {
            aliases,
            path: normalized.clone(),
            dir,
        };
        let scope = if policy.is_some() {
            CapturedScope::Workspace(root)
        } else {
            CapturedScope::Restricted(vec![root])
        };
        Ok(Self {
            cwd: normalized,
            policy,
            scope,
        })
    }

    pub(crate) fn publication_route(&self, relative: &Path) -> Result<Option<Route>, ToolError> {
        let root = match &self.scope {
            CapturedScope::Workspace(root) => root,
            CapturedScope::Restricted(roots) if roots.len() == 1 && roots[0].path == self.cwd => {
                &roots[0]
            }
            _ => return Ok(None),
        };
        // Publication stays within the original selected root. General Write
        // alias routing must not redirect a changed parent into another root.
        Ok(Some(Route {
            root: Directory::new(
                root.dir.try_clone().map_err(io_error)?,
                root.path.clone(),
                self.policy.clone(),
            ),
            relative: relative.to_owned(),
        }))
    }

    pub(crate) fn publication_source(
        &self,
        expected: &crate::publication::SourceIdentity,
    ) -> Result<crate::publication::SourceCheck, ToolError> {
        use crate::publication::SourceCheck;
        let root = match &self.scope {
            CapturedScope::Workspace(root) => root,
            CapturedScope::Restricted(roots) if roots.len() == 1 && roots[0].path == self.cwd => {
                &roots[0]
            }
            _ => return Ok(SourceCheck::Uncaptured),
        };
        fn identity(dir: &Dir) -> std::io::Result<crate::publication::SourceIdentity> {
            #[cfg(unix)]
            let (device, inode) = {
                use cap_fs_ext::MetadataExt;
                let metadata = dir.dir_metadata()?;
                (metadata.dev(), metadata.ino())
            };
            #[cfg(windows)]
            let (device, inode) = {
                let info = maka_sandbox::windows::file_identity(dir)?;
                (info.VolumeSerialNumber, info.FileId.Identifier)
            };
            Ok(crate::publication::SourceIdentity {
                device,
                inode: inode.into(),
            })
        }
        if identity(&root.dir).map_err(io_error)? != *expected {
            return Ok(SourceCheck::Changed);
        }
        let visible = match Dir::open_ambient_dir(&root.path, ambient_authority())
            .and_then(|dir| identity(&dir))
        {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(SourceCheck::Changed);
            }
            Err(error) => return Err(io_error(error)),
        };
        Ok(if visible == *expected {
            SourceCheck::Matched
        } else {
            SourceCheck::Changed
        })
    }

    pub(crate) fn write_display_path(&self, path: &Path) -> Result<String, ToolError> {
        let absolute = path::resolve(&self.cwd, path)?;
        if path::has_parent_dir(&absolute) {
            return Err(failed("Write does not support parent (..) path components"));
        }
        let normalized: PathBuf = absolute.components().collect();
        let display = maka_sandbox::policy_path_from_resolved(&normalized)
            .map_err(|error| failed(error.to_string()))?;
        display
            .to_str()
            .map(str::to_owned)
            .ok_or_else(|| failed("Write path must be UTF-8"))
    }

    pub(crate) fn routes(&self, path: &Path) -> Result<Vec<Route>, ToolError> {
        self.routes_for(path, false)
    }

    pub(crate) fn read_routes(&self, path: &Path) -> Result<Vec<Route>, ToolError> {
        self.routes_for(path, true)
    }

    fn routes_for(&self, path: &Path, read: bool) -> Result<Vec<Route>, ToolError> {
        let mut absolute = path::resolve(&self.cwd, path)?;
        if let CapturedScope::Workspace(root) = &self.scope {
            // Ordinary workspace operations retain the selected directory even
            // across a rename. External paths are admitted by the same policy.
            if let Some(relative) = path::relative_to(&absolute, &root.path, &root.dir) {
                let parent = relative
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                if !read
                    || root.dir.canonicalize(relative).is_ok()
                    || (root
                        .dir
                        .symlink_metadata(relative)
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                        && root.dir.canonicalize(parent).is_ok())
                {
                    return Ok(vec![Route {
                        root: Directory::new(
                            root.dir.try_clone().map_err(io_error)?,
                            root.path.clone(),
                            self.policy.clone(),
                        ),
                        relative: relative.to_owned(),
                    }]);
                }
            }
            // A fallback through the host namespace must never follow a
            // replacement of the selected workspace after an approval wait.
            use cap_fs_ext::MetadataExt;
            let observed = Dir::open_ambient_dir(&root.path, ambient_authority())
                .and_then(|dir| dir.dir_metadata())
                .map_err(io_error)?;
            let held = root.dir.dir_metadata().map_err(io_error)?;
            if (observed.dev(), observed.ino()) != (held.dev(), held.ino()) {
                return Err(failed(
                    "Selected workspace changed during file authorization",
                ));
            }
        }
        match &self.scope {
            CapturedScope::Unrestricted | CapturedScope::Workspace(_) => {
                if let Some(policy) = &self.policy {
                    if read {
                        let normalized: PathBuf = absolute.components().collect();
                        if !path::has_parent_dir(&absolute) {
                            let policy_path = maka_sandbox::policy_path_from_resolved(&normalized)
                                .map_err(|error| failed(error.to_string()))?;
                            if !policy.access(&policy_path).can_read() {
                                return Err(failed("filesystem policy denies Read access"));
                            }
                        }
                        // Host-root capabilities reject absolute symlinks too.
                        // Resolve the spelling, then authorize and open the
                        // resolved path without following links again.
                        absolute = absolute.canonicalize().map_err(io_error)?;
                    } else if matches!(self.scope, CapturedScope::Workspace(_)) {
                        absolute = resolve_external_write_path(&absolute)?;
                    }
                } else if !read && !path::within_canonical_root(&absolute, &self.cwd) {
                    absolute = resolve_external_write_path(&absolute)?;
                }
                let root = absolute
                    .ancestors()
                    .last()
                    .ok_or_else(|| failed("absolute path required"))?;
                Ok(vec![Route {
                    root: Directory::new(
                        Dir::open_ambient_dir(root, ambient_authority()).map_err(io_error)?,
                        root.to_owned(),
                        self.policy.clone(),
                    ),
                    relative: absolute
                        .strip_prefix(root)
                        .map_err(|_| failed("invalid Write path"))?
                        .to_owned(),
                }])
            }
            CapturedScope::Restricted(roots) => path::candidates(roots, &absolute)
                .into_iter()
                .map(|(root, relative, _)| {
                    Ok(Route {
                        root: Directory::new(
                            root.dir.try_clone().map_err(io_error)?,
                            root.path.clone(),
                            self.policy.clone(),
                        ),
                        relative: relative.to_owned(),
                    })
                })
                .collect(),
        }
    }

    pub(crate) fn new(cwd: &Path, scope: ReadScope) -> Result<Self, ToolError> {
        if !cwd.is_absolute() {
            return Err(failed("Session cwd must be absolute"));
        }
        let cwd = cwd.canonicalize().map_err(io_error)?;
        if !cwd.is_dir() {
            return Err(failed("Session cwd must be a directory"));
        }
        let paths = match scope {
            ReadScope::Policy(policy) => {
                return Ok(Self {
                    cwd,
                    scope: CapturedScope::Unrestricted,
                    policy: Some(policy),
                });
            }
            ReadScope::Restricted { roots } => roots,
            ReadScope::Unrestricted => {
                return Ok(Self {
                    cwd,
                    scope: CapturedScope::Unrestricted,
                    policy: None,
                });
            }
        };
        if paths.is_empty() {
            return Err(failed("Read requires an admitted root"));
        }
        let mut roots: Vec<Root> = Vec::new();
        for path in paths {
            if !path.is_absolute() {
                return Err(failed("Read roots must be absolute"));
            }
            let canonical = path.canonicalize().map_err(io_error)?;
            let alias = path::normalize_system_root_alias(path.clone());
            if let Some(root) = roots.iter_mut().find(|root| root.path == canonical) {
                for candidate in [alias, path] {
                    if !root.aliases.contains(&candidate) {
                        root.aliases.push(candidate);
                    }
                }
                continue;
            }
            let dir = Dir::open_ambient_dir(&canonical, ambient_authority()).map_err(io_error)?;
            let mut aliases = vec![canonical.clone()];
            for candidate in [alias, path] {
                if !aliases.contains(&candidate) {
                    aliases.push(candidate);
                }
            }
            roots.push(Root {
                path: canonical,
                aliases,
                dir,
            });
        }
        Ok(Self {
            cwd,
            scope: CapturedScope::Restricted(roots),
            policy: None,
        })
    }

    fn open(&self, absolute: &Path) -> Result<File, ToolError> {
        if self.policy.is_some() {
            let mut options = OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            options.custom_flags(libc::O_NONBLOCK);
            let mut error = failed("path is outside the admitted Read roots");
            for route in self.read_routes(absolute)? {
                match route.root.open_with(&route.relative, &options) {
                    Ok(file) => return Ok(file),
                    Err(reason) => error = io_error(reason),
                }
            }
            return Err(error);
        }
        let roots = match &self.scope {
            CapturedScope::Restricted(roots) => roots,
            CapturedScope::Workspace(_) => unreachable!("workspace always has a policy"),
            CapturedScope::Unrestricted => {
                let mut options = std::fs::OpenOptions::new();
                options.read(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.custom_flags(libc::O_NONBLOCK);
                }
                return options.open(absolute).map(File::from_std).map_err(io_error);
            }
        };
        let mut options = OpenOptions::new();
        options.read(true);
        // A FIFO must not block before we can inspect the opened file type.
        #[cfg(unix)]
        options.custom_flags(libc::O_NONBLOCK);
        let mut error = failed("path is outside the admitted Read roots");
        for (root, relative, _) in path::candidates(roots, absolute) {
            if relative
                .components()
                .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
            {
                return Err(failed("invalid relative Read path"));
            }
            match root.dir.open_with(relative, &options) {
                Ok(file) => return Ok(file),
                Err(reason) => error = io_error(reason),
            }
        }
        Err(error)
    }

    pub(crate) fn binary_metadata(
        &self,
        path: String,
        cancellation: CancellationToken,
    ) -> Result<BinaryFileMetadata, ToolError> {
        check_cancelled(&cancellation)?;
        let absolute = path::resolve(&self.cwd, Path::new(&path))?;
        let file = self.open(&absolute)?;
        let metadata = file.metadata().map_err(io_error)?;
        if !metadata.is_file() {
            return Err(failed("Read supports only regular files"));
        }
        let name = absolute
            .file_name()
            .ok_or_else(|| failed("Binary Read requires a file name"))?
            .to_string_lossy()
            .into_owned();
        check_cancelled(&cancellation)?;
        Ok(BinaryFileMetadata {
            name,
            bytes: metadata.len(),
            modified: metadata
                .modified()
                .ok()
                .map(cap_std::time::SystemTime::into_std),
        })
    }

    pub(crate) fn copy_binary<W, F>(
        &self,
        path: String,
        create: F,
        cancellation: CancellationToken,
    ) -> Result<W, ToolError>
    where
        W: Write,
        F: FnOnce(BinaryFileMetadata) -> Result<W, ToolError>,
    {
        check_cancelled(&cancellation)?;
        let absolute = path::resolve(&self.cwd, Path::new(&path))?;
        let file = self.open(&absolute)?;
        let name = absolute
            .file_name()
            .ok_or_else(|| failed("Binary Read requires a file name"))?
            .to_string_lossy()
            .into_owned();
        copy_opened_binary(file, name, create, cancellation)
    }

    /// Copy a regular file strictly inside the captured workspace directory
    /// capability, enforcing the filesystem policy without falling back to the
    /// host namespace when a symlink points outside the workspace.
    pub(crate) fn copy_workspace_binary<W, F>(
        &self,
        relative: PathBuf,
        create: F,
        cancellation: CancellationToken,
    ) -> Result<W, ToolError>
    where
        W: Write,
        F: FnOnce(BinaryFileMetadata) -> Result<W, ToolError>,
    {
        check_cancelled(&cancellation)?;
        if relative.is_absolute()
            || relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
        {
            return Err(failed(
                "Workspace Read requires a relative path inside the workspace",
            ));
        }
        let route = self
            .publication_route(&relative)?
            .ok_or_else(|| failed("Workspace Read requires a captured workspace root"))?;
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        options.custom_flags(libc::O_NONBLOCK);
        let file = route
            .root
            .open_with(&route.relative, &options)
            .map_err(io_error)?;
        let name = route
            .relative
            .file_name()
            .ok_or_else(|| failed("Binary Read requires a file name"))?
            .to_string_lossy()
            .into_owned();
        copy_opened_binary(file, name, create, cancellation)
    }

    pub(crate) fn read(
        &self,
        input: ReadRequest,
        page_budget: usize,
        cancellation: CancellationToken,
    ) -> Result<ReadOutput, ToolError> {
        match self.read_with_media(
            input,
            page_budget,
            |_meta, _reader| {
                Err(failed(
                    "Read audio/video requires a durable journal snapshot; use the Host typed Read path",
                ))
            },
            cancellation,
        )? {
            crate::MediaReadOutput::Text(page) => Ok(ReadOutput::Text(page)),
            crate::MediaReadOutput::Image { bytes, mime_type } => {
                Ok(ReadOutput::Image { bytes, mime_type })
            }
            crate::MediaReadOutput::Media(never) => Ok(never),
        }
    }

    pub(crate) fn read_with_media<T, F>(
        &self,
        input: ReadRequest,
        page_budget: usize,
        on_media: F,
        cancellation: CancellationToken,
    ) -> Result<crate::MediaReadOutput<T>, ToolError>
    where
        F: FnOnce(crate::MediaFileMetadata, &mut dyn Read) -> Result<T, ToolError>,
    {
        use std::io::{Seek, SeekFrom};
        check_cancelled(&cancellation)?;
        let path = Path::new(input.path());
        let has_image_ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ["png", "jpg", "jpeg", "gif", "webp"]
                    .iter()
                    .any(|known| ext.eq_ignore_ascii_case(known))
            });
        // Keep parent components intact for capability resolution, so symlink/..
        // semantics cannot be changed by a lexical normalization.
        let absolute = path::resolve(&self.cwd, path)?;
        let mut file = self.open(&absolute)?;
        let metadata = file.metadata().map_err(io_error)?;
        if !metadata.is_file() {
            return Err(failed("Read supports only regular files"));
        }
        let file_len = metadata.len();
        let probed = maka_agent_facts::attachment::probe_media_mime(file_len, |offset, len| {
            file.seek(SeekFrom::Start(offset))?;
            let mut buf = vec![0_u8; len];
            let mut filled = 0;
            while filled < len {
                let n = file.read(&mut buf[filled..])?;
                if n == 0 {
                    break;
                }
                filled += n;
            }
            buf.truncate(filled);
            Ok(buf)
        })
        .map_err(io_error)?;
        file.seek(SeekFrom::Start(0)).map_err(io_error)?;

        let is_native_image = matches!(
            probed,
            Some("image/png" | "image/jpeg" | "image/gif" | "image/webp")
        );
        if is_native_image || has_image_ext {
            let mut bytes = Vec::new();
            let mut chunk = [0_u8; 8192];
            loop {
                check_cancelled(&cancellation)?;
                let count = file.read(&mut chunk).map_err(io_error)?;
                if count == 0 {
                    break;
                }
                bytes
                    .try_reserve(count)
                    .map_err(|error| failed(error.to_string()))?;
                bytes.extend_from_slice(&chunk[..count]);
            }
            check_cancelled(&cancellation)?;
            let mime_type = crate::image::validate(&bytes)?;
            check_cancelled(&cancellation)?;
            return Ok(crate::MediaReadOutput::Image {
                bytes,
                mime_type: mime_type.into(),
            });
        }
        if let Some(mime_type) = probed
            && (mime_type.starts_with("audio/") || mime_type.starts_with("video/"))
        {
            if input.has_explicit_line_range() {
                return Err(failed(
                    "Read does not support line offset or limit on audio or video files",
                ));
            }
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("media")
                .to_owned();
            let result = on_media(
                crate::MediaFileMetadata {
                    name,
                    mime_type: mime_type.to_owned(),
                    bytes: file_len,
                },
                &mut file,
            )?;
            check_cancelled(&cancellation)?;
            return Ok(crate::MediaReadOutput::Media(result));
        }
        let page = text_page(&mut file, &input, page_budget, &cancellation)?;
        check_cancelled(&cancellation)?;
        Ok(crate::MediaReadOutput::Text(page))
    }
}

fn text_page(
    file: &mut impl Read,
    input: &ReadRequest,
    page_budget: usize,
    cancellation: &CancellationToken,
) -> Result<maka_agent_facts::read::ReadPage, ToolError> {
    let mut scan = input.scan_with_budget(page_budget);
    let mut buffer = [0_u8; 8192 + 3];
    let mut carry = 0;
    let mut binary = false;
    loop {
        check_cancelled(cancellation)?;
        let count = file
            .read(&mut buffer[carry..carry + 8192])
            .map_err(io_error)?;
        if count == 0 {
            break;
        }
        let length = carry + count;
        let text = match std::str::from_utf8(&buffer[..length]) {
            Ok(text) => text,
            Err(error) if error.error_len().is_none() => {
                std::str::from_utf8(&buffer[..error.valid_up_to()]).expect("validated UTF-8 prefix")
            }
            Err(_) => return Err(failed("Read requires UTF-8 text")),
        };
        let valid = text.len();
        binary |= text.contains('\0');
        scan.push(text);
        carry = length - valid;
        buffer.copy_within(valid..length, 0);
    }
    check_cancelled(cancellation)?;
    if carry != 0 {
        return Err(failed("Read requires UTF-8 text"));
    }
    if binary {
        return Err(failed("Read does not support binary files"));
    }
    scan.finish().map_err(|error| failed(error.to_string()))
}

fn copy_opened_binary<W, F>(
    mut file: File,
    name: String,
    create: F,
    cancellation: CancellationToken,
) -> Result<W, ToolError>
where
    W: Write,
    F: FnOnce(BinaryFileMetadata) -> Result<W, ToolError>,
{
    let before = file.metadata().map_err(io_error)?;
    if !before.is_file() {
        return Err(failed("Read supports only regular files"));
    }
    check_cancelled(&cancellation)?;
    let mut writer = create(BinaryFileMetadata {
        name,
        bytes: before.len(),
        modified: before
            .modified()
            .ok()
            .map(cap_std::time::SystemTime::into_std),
    })?;
    let mut copied = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        check_cancelled(&cancellation)?;
        let count = file.read(&mut buffer).map_err(io_error)?;
        if count == 0 {
            break;
        }
        copied = copied
            .checked_add(count as u64)
            .filter(|&length| length <= before.len())
            .ok_or_else(|| failed("Read file changed during binary copy"))?;
        check_cancelled(&cancellation)?;
        writer.write_all(&buffer[..count]).map_err(io_error)?;
    }
    check_cancelled(&cancellation)?;
    let after = file.metadata().map_err(io_error)?;
    if copied != before.len()
        || after.len() != before.len()
        || after.modified().ok() != before.modified().ok()
    {
        return Err(failed("Read file changed during binary copy"));
    }
    check_cancelled(&cancellation)?;
    Ok(writer)
}

fn check_cancelled(token: &CancellationToken) -> Result<(), ToolError> {
    if token.is_cancelled() {
        Err(failed("Read cancelled"))
    } else {
        Ok(())
    }
}

fn io_error(error: std::io::Error) -> ToolError {
    ToolError::Io {
        kind: error.kind(),
        message: format!("Read filesystem error: {error}"),
    }
}
