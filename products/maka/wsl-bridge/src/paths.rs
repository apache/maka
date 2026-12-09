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

//! Deterministic bidirectional path translation between Windows and a WSL distro.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathError {
    InvalidDistro,
    NotAbsolute,
    InvalidPath(&'static str),
    ForeignDistro { expected: String, actual: String },
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDistro => write!(f, "invalid WSL distribution name"),
            Self::NotAbsolute => write!(f, "path must be absolute"),
            Self::InvalidPath(reason) => write!(f, "invalid path: {reason}"),
            Self::ForeignDistro { expected, actual } => write!(
                f,
                "selected path belongs to WSL distribution '{actual}', expected '{expected}'"
            ),
        }
    }
}

impl std::error::Error for PathError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TranslatedWindowsPath {
    /// Native Linux filesystem path inside the target WSL distribution.
    NativeLinux(String),
    /// Windows drive path translated to `/mnt/<drive>/...` (cross-filesystem 9P I/O).
    WindowsDrive { linux_path: String, drive: char },
}

impl TranslatedWindowsPath {
    pub fn linux_path(&self) -> &str {
        match self {
            Self::NativeLinux(path) => path,
            Self::WindowsDrive { linux_path, .. } => linux_path,
        }
    }
}

fn validate_distro(distro: &str) -> Result<(), PathError> {
    if distro.is_empty()
        || distro.contains(['/', '\\', '\0'])
        || distro.chars().any(char::is_control)
    {
        return Err(PathError::InvalidDistro);
    }
    Ok(())
}

/// Converts an absolute Linux path inside `distro` to its Windows UNC path
/// (`\\wsl.localhost\<distro>\...`).
pub fn linux_to_unc(distro: &str, linux_path: &str) -> Result<String, PathError> {
    validate_distro(distro)?;
    if !linux_path.starts_with('/') {
        return Err(PathError::NotAbsolute);
    }
    if linux_path.contains(['\0', '\\']) || linux_path.chars().any(char::is_control) {
        return Err(PathError::InvalidPath("disallowed character"));
    }
    let mut segments = Vec::new();
    for part in linux_path.split('/') {
        match part {
            "" | "." => continue,
            ".." => return Err(PathError::InvalidPath("parent traversal not allowed")),
            segment => segments.push(segment),
        }
    }
    if segments.is_empty() {
        return Ok(format!("\\\\wsl.localhost\\{distro}\\"));
    }
    Ok(format!(
        "\\\\wsl.localhost\\{distro}\\{}",
        segments.join("\\")
    ))
}

/// Translates a Windows path (UNC `\\wsl.localhost\<distro>\...`, legacy
/// `\\wsl$\<distro>\...`, or drive path `C:\...`) into a Linux path for `distro`.
pub fn windows_to_linux(
    distro: &str,
    windows_path: &str,
) -> Result<TranslatedWindowsPath, PathError> {
    validate_distro(distro)?;
    if windows_path.is_empty()
        || windows_path.contains('\0')
        || windows_path.chars().any(char::is_control)
    {
        return Err(PathError::InvalidPath("disallowed character"));
    }
    let normalized = windows_path.replace('/', "\\");
    let stripped = if let Some(unc) = normalized.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{unc}")
    } else if let Some(extended) = normalized.strip_prefix("\\\\?\\") {
        extended.to_owned()
    } else {
        normalized
    };

    if let Some(rest) = stripped.strip_prefix("\\\\") {
        let mut parts = rest.splitn(3, '\\');
        let host = parts.next().unwrap_or("");
        if host.eq_ignore_ascii_case("wsl.localhost") || host.eq_ignore_ascii_case("wsl$") {
            let actual_distro = parts.next().unwrap_or("");
            if actual_distro.is_empty() {
                return Err(PathError::InvalidPath(
                    "missing WSL distribution in UNC path",
                ));
            }
            if !actual_distro.eq_ignore_ascii_case(distro) {
                return Err(PathError::ForeignDistro {
                    expected: distro.to_owned(),
                    actual: actual_distro.to_owned(),
                });
            }
            let tail = parts.next().unwrap_or("");
            let linux = join_posix_segments(tail.split('\\'))?;
            return Ok(TranslatedWindowsPath::NativeLinux(linux));
        }
        return Err(PathError::InvalidPath("unsupported UNC host"));
    }

    let bytes = stripped.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let after_drive = &stripped[2..];
        if !after_drive.is_empty() && !after_drive.starts_with('\\') {
            return Err(PathError::NotAbsolute);
        }
        let tail = join_posix_segments(after_drive.split('\\'))?;
        let linux_path = if tail == "/" {
            format!("/mnt/{drive}")
        } else {
            format!("/mnt/{drive}{tail}")
        };
        return Ok(TranslatedWindowsPath::WindowsDrive { linux_path, drive });
    }

    Err(PathError::NotAbsolute)
}

/// Converts a Windows drive path (such as `C:\Users\alice\maka.exe`) into
/// its WSL `/mnt/<drive>/...` equivalent for interop invocation (e.g. CUA).
pub fn windows_exe_to_wsl_mnt(windows_path: &str) -> Option<String> {
    let normalized = windows_path.replace('/', "\\");
    let stripped = normalized.strip_prefix("\\\\?\\").unwrap_or(&normalized);
    let bytes = stripped.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return None;
    }
    let drive = (bytes[0] as char).to_ascii_lowercase();
    let tail = join_posix_segments(stripped[2..].split('\\')).ok()?;
    if tail == "/" {
        return None;
    }
    Some(format!("/mnt/{drive}{tail}"))
}

fn join_posix_segments<'a>(parts: impl Iterator<Item = &'a str>) -> Result<String, PathError> {
    let mut segments = Vec::new();
    for part in parts {
        match part {
            "" | "." => continue,
            ".." => return Err(PathError::InvalidPath("parent traversal not allowed")),
            segment => segments.push(segment),
        }
    }
    if segments.is_empty() {
        Ok("/".to_owned())
    } else {
        Ok(format!("/{}", segments.join("/")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_linux_paths_to_wsl_localhost_unc() {
        assert_eq!(
            linux_to_unc("Ubuntu-24.04", "/home/alice/my repo/中文").unwrap(),
            r"\\wsl.localhost\Ubuntu-24.04\home\alice\my repo\中文"
        );
        assert_eq!(
            linux_to_unc("Ubuntu-24.04", "/").unwrap(),
            r"\\wsl.localhost\Ubuntu-24.04\"
        );
        assert!(linux_to_unc("Ubuntu-24.04", "relative/path").is_err());
        assert!(linux_to_unc("Ubuntu-24.04", "/home/../etc").is_err());
        assert!(linux_to_unc("bad/name", "/home").is_err());
    }

    #[test]
    fn translates_wsl_unc_and_drive_paths_to_linux() {
        assert_eq!(
            windows_to_linux(
                "Ubuntu-24.04",
                r"\\wsl.localhost\ubuntu-24.04\home\alice\src"
            )
            .unwrap(),
            TranslatedWindowsPath::NativeLinux("/home/alice/src".into())
        );
        assert_eq!(
            windows_to_linux("Ubuntu-24.04", r"\\wsl$\Ubuntu-24.04\").unwrap(),
            TranslatedWindowsPath::NativeLinux("/".into())
        );
        assert_eq!(
            windows_to_linux("Ubuntu-24.04", r"\\?\UNC\wsl.localhost\Ubuntu-24.04\tmp\a").unwrap(),
            TranslatedWindowsPath::NativeLinux("/tmp/a".into())
        );
        assert_eq!(
            windows_to_linux("Ubuntu-24.04", r"D:\Work\my project").unwrap(),
            TranslatedWindowsPath::WindowsDrive {
                linux_path: "/mnt/d/Work/my project".into(),
                drive: 'd',
            }
        );
        assert_eq!(
            windows_to_linux("Ubuntu-24.04", r"\\?\C:\Users\alice").unwrap(),
            TranslatedWindowsPath::WindowsDrive {
                linux_path: "/mnt/c/Users/alice".into(),
                drive: 'c',
            }
        );
    }

    #[test]
    fn rejects_foreign_distro_and_traversal() {
        assert_eq!(
            windows_to_linux("Ubuntu-24.04", r"\\wsl.localhost\Debian\home\bob"),
            Err(PathError::ForeignDistro {
                expected: "Ubuntu-24.04".into(),
                actual: "Debian".into(),
            })
        );
        assert!(windows_to_linux("Ubuntu-24.04", r"\\server\share\file").is_err());
        assert!(windows_to_linux("Ubuntu-24.04", r"C:relative\path").is_err());
        assert!(windows_to_linux("Ubuntu-24.04", r"C:\foo\..\bar").is_err());
    }

    #[test]
    fn converts_windows_executable_to_wsl_mnt() {
        assert_eq!(
            windows_exe_to_wsl_mnt(r"\\?\C:\Program Files\Maka\maka.exe").as_deref(),
            Some("/mnt/c/Program Files/Maka/maka.exe")
        );
        assert_eq!(windows_exe_to_wsl_mnt(r"\\server\share\maka.exe"), None);
    }
}
