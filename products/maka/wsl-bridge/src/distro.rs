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

//! Discovery and parsing of locally installed WSL distributions.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DistroState {
    Running,
    Stopped,
    Installing,
    Unknown(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WslArch {
    X86_64,
    Aarch64,
}

impl WslArch {
    pub const fn platform_key(self) -> &'static str {
        match self {
            Self::X86_64 => "linux-x86_64",
            Self::Aarch64 => "linux-aarch64",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Distro {
    pub name: String,
    pub state: DistroState,
    pub wsl_version: u8,
    pub is_default: bool,
}

impl Distro {
    pub fn is_wsl2(&self) -> bool {
        self.wsl_version == 2
    }
}

/// Decodes raw `wsl.exe` stdout, handling both Windows' default UTF-16LE
/// (with or without BOM) and UTF-8 when `WSL_UTF8=1` is honored.
pub fn decode_wsl_output(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let looks_utf16_le = bytes.starts_with(&[0xFF, 0xFE])
        || (bytes.len() >= 2
            && bytes.len().is_multiple_of(2)
            && bytes.iter().skip(1).step_by(2).take(16).any(|b| *b == 0));
    let decoded = if looks_utf16_le {
        let slice = bytes.strip_prefix(&[0xFF, 0xFE]).unwrap_or(bytes);
        let units: Vec<u16> = slice
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes)
            .trim_start_matches('\u{FEFF}')
            .to_owned()
    };
    decoded.replace('\0', "")
}

/// Filters out internal infrastructure distros (Docker Desktop, Rancher, Podman)
/// that are not user Linux workspaces.
pub fn is_infrastructure_distro(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "docker-desktop" | "docker-desktop-data" | "rancher-desktop" | "rancher-desktop-data"
    ) || lower.starts_with("podman-machine-")
}

/// Parses `wsl.exe --list --verbose` output, excluding infrastructure distros.
pub fn parse_wsl_list_verbose(raw: &str) -> Vec<Distro> {
    let mut distros = Vec::new();
    for line in raw.lines() {
        let line = line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let is_default = trimmed.starts_with('*');
        let rest = if is_default {
            trimmed.trim_start_matches('*').trim()
        } else {
            trimmed
        };
        let Some(version_token) = rest
            .rsplit(char::is_whitespace)
            .next()
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let rest_without_version = rest[..rest.len() - version_token.len()].trim_end();
        let Some(state_token) = rest_without_version
            .rsplit(char::is_whitespace)
            .next()
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let name = rest_without_version[..rest_without_version.len() - state_token.len()].trim();
        if name.is_empty() {
            continue;
        }
        let Ok(wsl_version) = version_token.parse::<u8>() else {
            continue;
        };
        if is_infrastructure_distro(name) {
            continue;
        }
        let state = match state_token.to_ascii_lowercase().as_str() {
            "running" => DistroState::Running,
            "stopped" => DistroState::Stopped,
            "installing" => DistroState::Installing,
            other => DistroState::Unknown(other.to_owned()),
        };
        distros.push(Distro {
            name: name.to_owned(),
            state,
            wsl_version,
            is_default,
        });
    }
    distros
}

/// Maps `uname -m` output from inside WSL to the updater platform key.
pub fn parse_uname_arch(raw: &str) -> Option<WslArch> {
    match raw.trim() {
        "x86_64" | "amd64" => Some(WslArch::X86_64),
        "aarch64" | "arm64" => Some(WslArch::Aarch64),
        _ => None,
    }
}

/// Resolved Windows executable path and working directory for spawning `wsl.exe`.
///
/// `C:\Windows\System32\wsl.exe` is an inbox proxy stub that re-spawns the packaged binary
/// without inheriting `CREATE_NO_WINDOW`, popping up a visible black console window from GUI
/// apps. Explorer/Start Menu launches also inherit `C:\Windows\System32` (or UNC paths), which
/// can make `wsl.exe --exec` fail with `ERROR_DIRECTORY` or DrvFs `ENOENT`.
#[cfg(windows)]
#[derive(Debug, Clone)]
pub struct WslLaunchEnv {
    pub executable: std::path::PathBuf,
    pub cwd: Option<std::path::PathBuf>,
}

#[cfg(windows)]
impl WslLaunchEnv {
    pub fn resolve_blocking() -> Self {
        let executable = ["ProgramFiles", "ProgramW6432"]
            .into_iter()
            .filter_map(|key| std::env::var_os(key).filter(|v| !v.is_empty()))
            .map(|root| std::path::PathBuf::from(root).join("WSL").join("wsl.exe"))
            .find(|path| path.is_file())
            .unwrap_or_else(|| std::path::PathBuf::from("wsl.exe"));

        let cwd = std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_dir())
            .or_else(|| {
                let tmp = std::env::temp_dir();
                tmp.is_dir().then_some(tmp)
            });

        Self { executable, cwd }
    }

    pub async fn resolve() -> Result<Self, String> {
        tokio::task::spawn_blocking(Self::resolve_blocking)
            .await
            .map_err(|error| format!("resolve WSL launch environment: {error}"))
    }

    pub fn std_command(&self) -> std::process::Command {
        let mut cmd = std::process::Command::new(&self.executable);
        if let Some(cwd) = &self.cwd {
            cmd.current_dir(cwd);
        }
        cmd
    }

    pub fn tokio_command(&self) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(&self.executable);
        if let Some(cwd) = &self.cwd {
            cmd.current_dir(cwd);
        }
        cmd
    }
}

/// Lists installed WSL distributions without starting any stopped VM.
#[cfg(windows)]
pub async fn discover_distros() -> Result<Vec<Distro>, String> {
    use std::process::Stdio;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let launch = WslLaunchEnv::resolve().await?;
        let mut cmd = launch.tokio_command();
        cmd.args(["--list", "--verbose"])
            .env("WSL_UTF8", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .kill_on_drop(true);
        cmd.output()
            .await
            .map_err(|error| format!("failed to run wsl.exe: {error}"))
    })
    .await
    .map_err(|_| "timed out querying WSL distributions".to_owned())??;

    if !output.status.success() {
        let stderr = decode_wsl_output(&output.stderr);
        let stdout = decode_wsl_output(&output.stdout);
        let detail = if !stderr.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        if detail
            .to_ascii_lowercase()
            .contains("no installed distributions")
            || detail.contains("没有已安装的分发")
        {
            return Ok(Vec::new());
        }
        return Err(format!(
            "wsl.exe --list --verbose failed ({}): {detail}",
            output.status
        ));
    }
    Ok(parse_wsl_list_verbose(&decode_wsl_output(&output.stdout)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_utf16le_wsl_list_verbose_and_filters_infrastructure_distros() {
        let text = concat!(
            "  NAME                   STATE           VERSION\r\n",
            "* Ubuntu-24.04           Running         2\r\n",
            "  docker-desktop         Stopped         2\r\n",
            "  docker-desktop-data    Stopped         2\r\n",
            "  rancher-desktop        Running         2\r\n",
            "  podman-machine-default Stopped         2\r\n",
            "  Arch Linux             Stopped         2\r\n",
            "  Legacy-Ubuntu          Stopped         1\r\n",
        );
        let mut utf16 = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        let decoded = decode_wsl_output(&utf16);
        let distros = parse_wsl_list_verbose(&decoded);
        assert_eq!(
            distros,
            vec![
                Distro {
                    name: "Ubuntu-24.04".into(),
                    state: DistroState::Running,
                    wsl_version: 2,
                    is_default: true,
                },
                Distro {
                    name: "Arch Linux".into(),
                    state: DistroState::Stopped,
                    wsl_version: 2,
                    is_default: false,
                },
                Distro {
                    name: "Legacy-Ubuntu".into(),
                    state: DistroState::Stopped,
                    wsl_version: 1,
                    is_default: false,
                },
            ]
        );
        assert!(distros[0].is_wsl2());
        assert!(!distros[2].is_wsl2());
    }

    #[test]
    fn parses_utf8_and_localized_header() {
        let text = "  名称                   状态            版本\n* Debian                 Running         2\n";
        let distros = parse_wsl_list_verbose(&decode_wsl_output(text.as_bytes()));
        assert_eq!(distros.len(), 1);
        assert_eq!(distros[0].name, "Debian");
        assert!(distros[0].is_default);
        assert_eq!(distros[0].state, DistroState::Running);
    }

    #[test]
    fn maps_uname_architectures() {
        assert_eq!(parse_uname_arch("x86_64\n"), Some(WslArch::X86_64));
        assert_eq!(parse_uname_arch("aarch64\n"), Some(WslArch::Aarch64));
        assert_eq!(parse_uname_arch("arm64"), Some(WslArch::Aarch64));
        assert_eq!(parse_uname_arch("i686"), None);
    }
}
