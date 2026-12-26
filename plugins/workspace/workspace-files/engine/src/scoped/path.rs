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

#[cfg(windows)]
use crate::failed;
use maka_agent_facts::tools::ToolError;
use std::path::{Path, PathBuf};

pub(super) fn candidates<'a>(
    roots: &'a [super::Root],
    absolute: &'a Path,
) -> Vec<(&'a super::Root, &'a Path, usize)> {
    let mut candidates: Vec<_> = roots
        .iter()
        .flat_map(|root| {
            root.aliases.iter().filter_map(move |alias| {
                relative_to(absolute, alias, &root.dir)
                    .map(|relative| (root, relative, alias.components().count()))
            })
        })
        .collect();
    // Narrow roots retain priority, but broader admitted capabilities may
    // authorize a ../ or relative-symlink target outside a narrower root.
    candidates.sort_by_key(|(_, _, length)| std::cmp::Reverse(*length));
    candidates
}

pub(super) fn resolve(cwd: &Path, input: &Path) -> Result<PathBuf, ToolError> {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if let Some(Component::Prefix(prefix)) = input.components().next()
            && (!input.is_absolute()
                || !matches!(
                    prefix.kind(),
                    Prefix::Disk(_)
                        | Prefix::VerbatimDisk(_)
                        | Prefix::UNC(..)
                        | Prefix::VerbatimUNC(..)
                ))
        {
            return Err(failed(
                "filesystem paths cannot use drive-relative or device namespaces",
            ));
        }
        if input.has_root() && !input.is_absolute() {
            let base = if has_parent_dir(input) {
                maka_sandbox::policy_path_from_resolved(cwd)
                    .map_err(|error| failed(error.to_string()))?
            } else {
                std::borrow::Cow::Borrowed(cwd)
            };
            let mut absolute = base.components().next().unwrap().as_os_str().to_owned();
            append_windows_components(&mut absolute, input);
            return Ok(absolute.into());
        }
        if input.is_absolute() {
            if matches!(
                input.components().next(),
                Some(Component::Prefix(prefix))
                    if matches!(prefix.kind(), Prefix::VerbatimDisk(_) | Prefix::VerbatimUNC(..))
            ) {
                return Ok(input.to_owned());
            }
            return Ok(input.components().collect());
        }
        let base = if has_parent_dir(input) {
            maka_sandbox::policy_path_from_resolved(cwd)
                .map_err(|error| failed(error.to_string()))?
        } else {
            std::borrow::Cow::Borrowed(cwd)
        };
        let mut absolute = base.as_os_str().to_owned();
        append_windows_components(&mut absolute, input);
        Ok(absolute.into())
    }
    #[cfg(not(windows))]
    {
        if input.is_absolute() {
            return Ok(normalize_system_alias(input.to_owned()));
        }
        // Retain the requested components for capability lookup and mutation checks.
        let mut absolute = cwd.as_os_str().to_owned();
        absolute.push(std::path::MAIN_SEPARATOR_STR);
        absolute.push(input);
        Ok(normalize_system_alias(absolute.into()))
    }
}

/// On macOS, `/tmp`, `/var`, and `/etc` are OS-level root symlinks to
/// `/private/...`, whereas `O_NOFOLLOW` walks and materialized sandbox rules
/// target `/private/...`. Rewrite only without `..`, and keep bare leaves
/// intact for request paths so writing `/tmp` directly is still rejected.
#[cfg(target_os = "macos")]
fn normalize_system_alias_inner(path: PathBuf, allow_bare_root: bool) -> PathBuf {
    use std::path::Component;
    if has_parent_dir(&path) {
        return path;
    }
    let mut components = path.components();
    let Some(Component::RootDir) = components.next() else {
        return path;
    };
    let Some(Component::Normal(first)) = components.next() else {
        return path;
    };
    let Some(prefix) = (match first.to_str() {
        Some("tmp") => Some("/private/tmp"),
        Some("var") => Some("/private/var"),
        Some("etc") => Some("/private/etc"),
        _ => None,
    }) else {
        return path;
    };
    let mut rest = components.peekable();
    if !allow_bare_root && rest.peek().is_none() {
        return path;
    }
    let mut normalized = PathBuf::from(prefix);
    for component in rest {
        normalized.push(component.as_os_str());
    }
    normalized
}

#[cfg(target_os = "macos")]
pub(crate) fn normalize_system_alias(path: PathBuf) -> PathBuf {
    normalize_system_alias_inner(path, false)
}

#[cfg(target_os = "macos")]
pub(crate) fn normalize_system_root_alias(path: PathBuf) -> PathBuf {
    normalize_system_alias_inner(path, true)
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn normalize_system_alias(path: PathBuf) -> PathBuf {
    path
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn normalize_system_root_alias(path: PathBuf) -> PathBuf {
    path
}

pub(crate) fn within_canonical_root(absolute: &Path, root: &Path) -> bool {
    #[cfg(unix)]
    {
        absolute.strip_prefix(root).is_ok()
    }
    #[cfg(windows)]
    {
        use std::path::Component;
        let mut remaining = absolute.components();
        for expected in root.components() {
            let Some(actual) = remaining.next() else {
                return false;
            };
            let equal = match (actual, expected) {
                (Component::Prefix(a), Component::Prefix(b)) => {
                    windows_prefix_equal(a.kind(), b.kind())
                }
                (Component::Normal(a), Component::Normal(b)) => ordinal_equal(a, b),
                _ => actual == expected,
            };
            if !equal {
                return false;
            }
        }
        true
    }
}

pub(super) fn has_parent_dir(path: &Path) -> bool {
    path.components().any(|part| match part {
        std::path::Component::ParentDir => true,
        #[cfg(windows)]
        std::path::Component::Normal(name) => name == "..",
        _ => false,
    })
}

pub(crate) fn join_preserving_components(base: &Path, relative: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let mut joined = base.as_os_str().to_owned();
        append_windows_components(&mut joined, relative);
        joined.into()
    }
    #[cfg(not(windows))]
    {
        base.join(relative).components().collect()
    }
}

#[cfg(windows)]
fn append_windows_components(base: &mut std::ffi::OsString, input: &Path) {
    use std::path::Component;
    for component in input.components() {
        match component {
            Component::Prefix(_) => {
                unreachable!("append_windows_components expects relative or root-relative paths")
            }
            Component::RootDir => {
                if !base.as_encoded_bytes().ends_with(b"\\") {
                    base.push("\\");
                }
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if !base.as_encoded_bytes().ends_with(b"\\") {
                    base.push("\\");
                }
                base.push("..");
            }
            Component::Normal(part) => {
                if !base.as_encoded_bytes().ends_with(b"\\") {
                    base.push("\\");
                }
                base.push(part);
            }
        }
    }
}

#[cfg(unix)]
pub(super) fn relative_to<'a>(
    absolute: &'a Path,
    root: &Path,
    _directory: &cap_std::fs::Dir,
) -> Option<&'a Path> {
    absolute.strip_prefix(root).ok()
}

#[cfg(windows)]
pub(super) fn relative_to<'a>(
    absolute: &'a Path,
    root: &Path,
    directory: &cap_std::fs::Dir,
) -> Option<&'a Path> {
    use std::path::Component;
    let mut remaining = absolute.components();
    let mut verify_alias = false;
    for expected in root.components() {
        let actual = remaining.next()?;
        verify_alias |= actual != expected;
        let equal = match (actual, expected) {
            (Component::Prefix(a), Component::Prefix(b)) => {
                windows_prefix_equal(a.kind(), b.kind())
            }
            (Component::Normal(a), Component::Normal(b)) => ordinal_equal(a, b),
            _ => actual == expected,
        };
        if !equal {
            return None;
        }
    }
    if verify_alias {
        use cap_fs_ext::MetadataExt;
        use cap_std::{ambient_authority, fs::Dir};
        let prefix: PathBuf = absolute
            .components()
            .take(root.components().count())
            .collect();
        // Windows can enable case sensitivity per directory. String folding alone
        // must not route a distinct sibling to this captured capability. Only
        // inspect the requested root prefix; effects never use this ambient path.
        let requested = Dir::open_ambient_dir(prefix, ambient_authority())
            .ok()?
            .dir_metadata()
            .ok()?;
        let captured = directory.dir_metadata().ok()?;
        if (requested.dev(), requested.ino()) != (captured.dev(), captured.ino()) {
            return None;
        }
    }
    Some(remaining.as_path())
}

#[cfg(windows)]
fn ordinal_equal(left: &std::ffi::OsStr, right: &std::ffi::OsStr) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
    if left == right {
        return true;
    }
    let left: Vec<_> = left.encode_wide().collect();
    let right: Vec<_> = right.encode_wide().collect();
    let (Ok(left_len), Ok(right_len)) = (i32::try_from(left.len()), i32::try_from(right.len()))
    else {
        return false;
    };
    // SAFETY: both UTF-16 buffers are live for the exact explicitly supplied lengths.
    unsafe {
        CompareStringOrdinal(left.as_ptr(), left_len, right.as_ptr(), right_len, 1) == CSTR_EQUAL
    }
}

#[cfg(windows)]
fn windows_prefix_equal(left: std::path::Prefix<'_>, right: std::path::Prefix<'_>) -> bool {
    use std::path::Prefix;
    match (left, right) {
        (Prefix::Disk(a) | Prefix::VerbatimDisk(a), Prefix::Disk(b) | Prefix::VerbatimDisk(b)) => {
            a.eq_ignore_ascii_case(&b)
        }
        (
            Prefix::UNC(a, x) | Prefix::VerbatimUNC(a, x),
            Prefix::UNC(b, y) | Prefix::VerbatimUNC(b, y),
        ) => ordinal_equal(a, b) && ordinal_equal(x, y),
        _ => left == right,
    }
}

pub(super) fn same_spelling(left: &Path, right: &Path) -> bool {
    #[cfg(not(windows))]
    {
        left == right
    }
    #[cfg(windows)]
    {
        use std::path::Component;
        let mut left = left.components();
        let mut right = right.components();
        loop {
            match (left.next(), right.next()) {
                (Some(Component::Prefix(a)), Some(Component::Prefix(b))) => {
                    if !windows_prefix_equal(a.kind(), b.kind()) {
                        return false;
                    }
                }
                (Some(Component::Normal(a)), Some(Component::Normal(b))) => {
                    if !ordinal_equal(a, b) {
                        return false;
                    }
                }
                (Some(a), Some(b)) => {
                    if a != b {
                        return false;
                    }
                }
                (None, None) => return true,
                _ => return false,
            }
        }
    }
}
