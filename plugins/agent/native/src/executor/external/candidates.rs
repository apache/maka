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

use super::*;
use futures_util::stream::{self, StreamExt};
use maka_agent_api::external::ExternalAcpCandidate;
use std::{
    ffi::{OsStr, OsString},
    path::PathBuf,
};

const PROBE_CONCURRENCY: usize = 4;

struct KnownAgent {
    name: &'static str,
    binary: &'static str,
    args: &'static [&'static str],
}

#[rustfmt::skip]
const KNOWN_AGENTS: &[KnownAgent] = &[
    KnownAgent { name: "Gemini CLI", binary: "gemini", args: &["--acp"] },
    KnownAgent { name: "Claude Agent", binary: "claude-agent-acp", args: &[] },
    KnownAgent { name: "Codex ACP", binary: "codex-acp", args: &[] },
    KnownAgent { name: "GitHub Copilot", binary: "copilot", args: &["--acp"] },
    KnownAgent { name: "OpenCode", binary: "opencode", args: &["acp"] },
    KnownAgent { name: "Qwen Code", binary: "qwen", args: &["--acp"] },
    KnownAgent { name: "Kimi", binary: "kimi", args: &["acp"] },
    KnownAgent { name: "Cursor", binary: "cursor-agent", args: &["acp"] },
    KnownAgent { name: "Auggie CLI", binary: "auggie", args: &["--acp"] },
    KnownAgent { name: "Factory Droid", binary: "droid", args: &["exec", "--output-format", "acp-daemon"] },
    KnownAgent { name: "Mistral Vibe", binary: "vibe-acp", args: &[] },
    KnownAgent { name: "goose", binary: "goose", args: &["acp"] },
    KnownAgent { name: "Cline", binary: "cline", args: &["--acp"] },
    KnownAgent { name: "Kilo", binary: "kilo", args: &["acp"] },
    KnownAgent { name: "Amp", binary: "amp-acp", args: &[] },
    KnownAgent { name: "Autohand Code", binary: "autohand", args: &["--acp"] },
    KnownAgent { name: "Qoder CLI", binary: "qodercli", args: &["--acp"] },
    KnownAgent { name: "Codebuddy Code", binary: "codebuddy", args: &["--acp"] },
    KnownAgent { name: "Kiro CLI", binary: "kiro-cli", args: &["acp"] },
    KnownAgent { name: "DeepAgents", binary: "deepagents-acp", args: &[] },
    KnownAgent { name: "pi ACP", binary: "pi-acp", args: &[] },
    KnownAgent { name: "GLM Agent", binary: "glm-acp-agent", args: &[] },
    KnownAgent { name: "MiniMax Code", binary: "code-acp", args: &["acp"] },
];

struct Detected {
    name: String,
    command: NativeCommand,
}

pub(crate) async fn acp_candidates(
    cwd: String,
    cancellation: CancellationToken,
) -> Result<Vec<ExternalAcpCandidate>, Error> {
    discover_in(KNOWN_AGENTS, cwd, &search_path(), cancellation).await
}

async fn discover_in(
    catalog: &[KnownAgent],
    cwd: String,
    search_path: &OsStr,
    cancellation: CancellationToken,
) -> Result<Vec<ExternalAcpCandidate>, Error> {
    if cancellation.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let mut detected = Vec::new();
    for agent in catalog {
        if cancellation.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if let Some(entry) = detect(agent, &cwd, search_path).await {
            detected.push(entry);
        }
    }
    let mut results = stream::iter(detected.into_iter().enumerate())
        .map(|(index, entry)| {
            let cancellation = cancellation.clone();
            let cwd = cwd.clone();
            async move {
                let verified = custom_acp::probe(&entry.command, &cwd, cancellation).await;
                (index, entry, verified)
            }
        })
        .buffer_unordered(PROBE_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;
    if cancellation.is_cancelled() {
        return Err(Error::Cancelled);
    }
    results.sort_by_key(|(index, _, _)| *index);
    let mut candidates = Vec::new();
    for (_, entry, verified) in results {
        if verified? {
            candidates.push(ExternalAcpCandidate {
                name: entry.name,
                executable: entry.command.executable,
                args: entry.command.args,
            });
        }
    }
    Ok(candidates)
}

async fn detect(agent: &KnownAgent, cwd: &str, search_path: &OsStr) -> Option<Detected> {
    let config = NativeCommand {
        executable: agent.binary.to_owned(),
        args: agent.args.iter().map(|arg| (*arg).to_owned()).collect(),
        env: BTreeMap::from([(
            "PATH".to_owned(),
            search_path.to_string_lossy().into_owned(),
        )]),
    };
    let runtime::Resolution::Native(resolved) = runtime::resolve(&config, cwd).await else {
        return None;
    };
    Some(Detected {
        name: agent.name.to_owned(),
        command: NativeCommand {
            executable: resolved.executable.to_string_lossy().into_owned(),
            args: resolved.args(),
            env: config.env,
        },
    })
}

fn search_path() -> OsString {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    for dir in common_bin_dirs() {
        if dir.is_dir() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).unwrap_or_default()
}

fn common_bin_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let mut dirs = Vec::new();
    if let Some(home) = &home {
        for relative in [
            ".local/bin",
            ".npm-global/bin",
            ".cargo/bin",
            ".bun/bin",
            ".volta/bin",
        ] {
            dirs.push(home.join(relative));
        }
    }
    if let Some(prefix) = std::env::var_os("NPM_CONFIG_PREFIX") {
        let prefix = PathBuf::from(prefix);
        dirs.push(if cfg!(windows) {
            prefix
        } else {
            prefix.join("bin")
        });
    }
    if let Some(dir) = std::env::var_os("PNPM_HOME") {
        dirs.push(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::var_os("CARGO_HOME") {
        dirs.push(PathBuf::from(dir).join("bin"));
    }
    if let Some(dir) = std::env::var_os("BUN_INSTALL") {
        dirs.push(PathBuf::from(dir).join("bin"));
    }
    if let Some(dir) = std::env::var_os("VOLTA_HOME") {
        dirs.push(PathBuf::from(dir).join("bin"));
    }
    if let Some(dir) = std::env::var_os("NVM_BIN") {
        dirs.push(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::var_os("FNM_MULTISHELL_PATH") {
        dirs.push(PathBuf::from(dir));
    }
    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        if let Some(home) = &home {
            dirs.push(home.join("Library/pnpm"));
        }
    }
    #[cfg(target_os = "linux")]
    {
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.push(PathBuf::from("/home/linuxbrew/.linuxbrew/bin"));
        if let Some(home) = &home {
            dirs.push(home.join(".local/share/pnpm"));
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            dirs.push(PathBuf::from(appdata).join("npm"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local).join("pnpm"));
        }
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn write_executable(path: &std::path::Path, contents: &str) {
        std::fs::write(path, contents).expect("write executable");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(path, permissions).expect("chmod");
        }
    }

    #[tokio::test]
    async fn detects_known_agent_on_search_path() {
        let dir = TempDir::new().expect("temp dir");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin dir");
        let file = if cfg!(windows) {
            bin.join("gemini.exe")
        } else {
            bin.join("gemini")
        };
        write_executable(&file, "");
        let agent = KnownAgent {
            name: "Gemini CLI",
            binary: "gemini",
            args: &["--acp"],
        };
        let search = OsString::from(bin.to_string_lossy().into_owned());
        let detected = detect(&agent, dir.path().to_str().expect("cwd"), &search)
            .await
            .expect("detected");
        assert_eq!(detected.name, "Gemini CLI");
        assert_eq!(
            detected.command.executable,
            file.to_string_lossy().into_owned()
        );
        assert_eq!(detected.command.args, vec!["--acp".to_owned()]);
    }

    #[cfg(unix)]
    fn test_search_path(bin: &std::path::Path) -> OsString {
        let mut dirs = vec![bin.to_path_buf()];
        if let Some(path) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&path));
        }
        std::env::join_paths(dirs).expect("search path")
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn keeps_only_candidates_that_complete_the_acp_handshake() {
        let dir = TempDir::new().expect("temp dir");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin dir");
        let acp_script = r#"#!/usr/bin/env node
const readline = require('readline');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
function send(msg) { process.stdout.write(JSON.stringify(msg) + '\n'); }
rl.on('line', (line) => {
  if (!line.trim()) return;
  const { id, method } = JSON.parse(line);
  if (method === 'initialize') {
    send({ jsonrpc: '2.0', id, result: { protocolVersion: 2, info: { name: 'mock', version: '1.0' }, capabilities: {}, authMethods: [] } });
  }
});
"#;
        write_executable(&bin.join("maka-mock-acp"), acp_script);
        write_executable(&bin.join("maka-mock-plain"), "#!/bin/sh\nexit 1\n");
        let catalog = [
            KnownAgent {
                name: "Mock ACP",
                binary: "maka-mock-acp",
                args: &[],
            },
            KnownAgent {
                name: "Mock Plain",
                binary: "maka-mock-plain",
                args: &[],
            },
        ];
        let cwd = dir.path().to_string_lossy().into_owned();
        let candidates = discover_in(
            &catalog,
            cwd,
            &test_search_path(&bin),
            CancellationToken::new(),
        )
        .await
        .expect("discover candidates");
        assert_eq!(
            candidates,
            vec![ExternalAcpCandidate {
                name: "Mock ACP".into(),
                executable: bin.join("maka-mock-acp").to_string_lossy().into_owned(),
                args: Vec::new(),
            }]
        );
    }
}
