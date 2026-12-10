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
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const MAX_SHIM_BYTES: u64 = 16 * 1024;

pub(crate) fn build_stdio_command(
    command: &str,
    args: &[String],
    cwd: &str,
    env: &BTreeMap<String, String>,
) -> Result<maka_process::Command, String> {
    let executable = resolve_executable(command, cwd, env)?;
    if !is_batch_file(&executable) {
        let mut plan = maka_process::Command::new(executable, cwd);
        for arg in args {
            plan.arg(arg);
        }
        return Ok(plan);
    }

    if let Some(shim) = resolve_node_cmd_shim(&executable, cwd, env)? {
        let mut plan = maka_process::Command::new(shim.node, cwd);
        for flag in shim.flags {
            plan.arg(flag);
        }
        plan.arg(shim.script);
        for arg in args {
            plan.arg(arg);
        }
        return Ok(plan);
    }

    let executable = executable
        .to_str()
        .ok_or_else(|| "MCP executable path must be UTF-8".to_owned())?;
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(quote_cmd_arg(executable)?);
    for arg in args {
        parts.push(quote_cmd_arg(arg)?);
    }
    let line = parts.join(" ");
    let mut plan = maka_process::Command::new(resolve_cmd_exe(), cwd);
    plan.raw_arg("/d")
        .raw_arg("/v:off")
        .raw_arg("/s")
        .raw_arg("/c")
        .raw_arg(format!("\"{line}\""));
    Ok(plan)
}

fn resolve_executable(
    command: &str,
    cwd: &str,
    env: &BTreeMap<String, String>,
) -> Result<PathBuf, String> {
    let configured_path = env.get("PATH").or_else(|| {
        env.iter()
            .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
            .map(|(_, value)| value)
    });
    let search_path = configured_path
        .map(OsString::from)
        .or_else(|| std::env::var_os("PATH"));
    which::which_in(command, search_path, cwd)
        .map_err(|_| "MCP executable is unavailable".to_owned())
}

fn is_batch_file(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
    })
}

fn resolve_cmd_exe() -> PathBuf {
    if let Some(comspec) = std::env::var_os("COMSPEC") {
        let path = PathBuf::from(&comspec);
        if path.is_file() {
            return path;
        }
    }
    let system_root =
        std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from(r"C:\Windows"));
    PathBuf::from(system_root).join(r"System32\cmd.exe")
}

fn quote_cmd_arg(value: &str) -> Result<String, String> {
    if value.contains(['\0', '\r', '\n', '%', '"']) {
        return Err(
            "Windows batch MCP wrapper arguments cannot contain '%', '\"', or line breaks; configure a native executable or Node.js entrypoint directly"
                .to_owned(),
        );
    }
    let trailing_slashes = value.chars().rev().take_while(|&ch| ch == '\\').count();
    let mut quoted = String::with_capacity(value.len() + trailing_slashes + 2);
    quoted.push('"');
    quoted.push_str(value);
    for _ in 0..trailing_slashes {
        quoted.push('\\');
    }
    quoted.push('"');
    Ok(quoted)
}

struct NodeShim {
    node: PathBuf,
    flags: Vec<String>,
    script: PathBuf,
}

fn resolve_node_cmd_shim(
    shim_path: &Path,
    cwd: &str,
    env: &BTreeMap<String, String>,
) -> Result<Option<NodeShim>, String> {
    let Some(shim_dir) = shim_path.parent() else {
        return Ok(None);
    };
    let Ok(file) = fs::File::open(shim_path) else {
        return Ok(None);
    };
    let Ok(metadata) = file.metadata() else {
        return Ok(None);
    };
    if !metadata.is_file() || metadata.len() > MAX_SHIM_BYTES {
        return Ok(None);
    }
    let mut contents = String::new();
    if file
        .take(MAX_SHIM_BYTES + 1)
        .read_to_string(&mut contents)
        .is_err()
        || contents.len() as u64 > MAX_SHIM_BYTES
    {
        return Ok(None);
    }
    let Some((flags, relative_script)) = parse_node_shim(&contents) else {
        return Ok(None);
    };
    let script = shim_dir.join(relative_script);
    let is_js = script.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("js")
            || extension.eq_ignore_ascii_case("mjs")
            || extension.eq_ignore_ascii_case("cjs")
    });
    if !is_js || !script.is_file() {
        return Ok(None);
    }
    let local_node = shim_dir.join("node.exe");
    let node = if local_node.is_file() {
        local_node
    } else {
        resolve_executable("node", cwd, env)?
    };
    Ok(Some(NodeShim {
        node,
        flags,
        script,
    }))
}

fn parse_node_shim(contents: &str) -> Option<(Vec<String>, String)> {
    let mut installer_vars: Vec<(String, String)> = Vec::new();
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((name, target)) = parse_set_dp0_line(line) {
            installer_vars.push((name.to_owned(), target.to_owned()));
        }
        for marker in ["\"%_prog%\"", "\"%~dp0\\node.exe\""] {
            if let Some(index) = find_ascii_ignore_case(line, marker) {
                let tail = line[index + marker.len()..].trim();
                if let Some(parsed) = parse_shim_tail(tail) {
                    return Some(parsed);
                }
            }
        }
        if let Some(index) = find_ascii_ignore_case(line, "\"%NODE_EXE%\"") {
            let tail = line[index + "\"%NODE_EXE%\"".len()..].trim();
            if let Some(body) = tail.strip_suffix("%*").map(str::trim)
                && body.starts_with("\"%")
                && body.ends_with("%\"")
            {
                let var_name = &body[2..body.len() - 2];
                if let Some((_, target)) = installer_vars
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(var_name))
                {
                    return Some((Vec::new(), target.clone()));
                }
            }
        }
    }
    None
}

fn parse_set_dp0_line(line: &str) -> Option<(&str, &str)> {
    let rest = if let Some(prefix) = line.get(..4)
        && prefix.eq_ignore_ascii_case("SET ")
    {
        line[4..].trim()
    } else {
        return None;
    };
    let unwrapped = rest
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(rest);
    let (name, value) = unwrapped.split_once('=')?;
    if !(name.eq_ignore_ascii_case("NPX_CLI_JS") || name.eq_ignore_ascii_case("NPM_CLI_JS")) {
        return None;
    }
    let relative = strip_dp0_prefix(value)?;
    is_safe_relative_script(relative).then_some((name, relative))
}

fn parse_shim_tail(tail: &str) -> Option<(Vec<String>, String)> {
    let body = tail.strip_suffix("%*")?.trim();
    let tokens = split_cmd_tokens(body)?;
    let (last, rest) = tokens.split_last()?;
    let mut flags = Vec::with_capacity(rest.len());
    for token in rest {
        if !token.starts_with('-')
            || token.contains(['\0', '\r', '\n', '"', '%', '!', '&', '|', '<', '>', '^'])
        {
            return None;
        }
        flags.push(token.clone());
    }
    let relative = strip_dp0_prefix(last)?;
    is_safe_relative_script(relative).then(|| (flags, relative.to_owned()))
}

fn split_cmd_tokens(input: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut chars = input.char_indices().peekable();
    while let Some((_, ch)) = chars.peek().copied() {
        if ch.is_ascii_whitespace() {
            chars.next();
            continue;
        }
        if ch == '"' {
            chars.next();
            let start = chars.peek()?.0;
            let mut end = None;
            for (index, inner) in chars.by_ref() {
                if inner == '"' {
                    end = Some(index);
                    break;
                }
            }
            let end = end?;
            tokens.push(input[start..end].to_owned());
        } else {
            let start = chars.peek()?.0;
            let mut end = input.len();
            while let Some((index, inner)) = chars.peek().copied() {
                if inner.is_ascii_whitespace() {
                    end = index;
                    break;
                }
                if inner == '"' {
                    return None;
                }
                chars.next();
            }
            tokens.push(input[start..end].to_owned());
        }
    }
    Some(tokens)
}

fn strip_dp0_prefix(value: &str) -> Option<&str> {
    for prefix in ["%dp0%\\", "%~dp0\\", "%dp0%", "%~dp0"] {
        if value
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        {
            return Some(&value[prefix.len()..]);
        }
    }
    None
}

fn is_safe_relative_script(value: &str) -> bool {
    !value.is_empty() && !value.contains(['\0', '\r', '\n', '"', '%', '!'])
}

fn find_ascii_ignore_case(haystack: &str, needle: &str) -> Option<usize> {
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Connection, ServerConfiguration, TransportConfiguration};
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("maka-mcp-{prefix}-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn real_node() -> PathBuf {
        which::which("node").expect("node executable must be on PATH for MCP stdio tests")
    }

    #[test]
    fn node_cmd_shim_unwraps_all_standard_formats() {
        let dir = TempDir::new("unwrap");
        let bin = dir.path();
        let node = bin.join("node.exe");
        let script = bin.join(r"node_modules\pkg\cli.js");
        fs::create_dir_all(script.parent().unwrap()).unwrap();
        fs::write(&node, b"").unwrap();
        fs::write(&script, b"console.log('ok');\n").unwrap();

        let shims = [
            (
                "v3.cmd",
                "@ECHO off\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\" --no-deprecation \"%dp0%\\node_modules\\pkg\\cli.js\" %*\r\n",
                vec!["--no-deprecation"],
            ),
            (
                "v2.cmd",
                "@IF EXIST \"%~dp0\\node.exe\" (\r\n  \"%~dp0\\node.exe\"  \"%~dp0\\node_modules\\pkg\\cli.js\" %*\r\n)\r\n",
                vec![],
            ),
            (
                "installer.cmd",
                "SET \"NPX_CLI_JS=%~dp0\\node_modules\\pkg\\cli.js\"\r\n\"%NODE_EXE%\" \"%NPX_CLI_JS%\" %*\r\n",
                vec![],
            ),
        ];

        for (name, content, expected_flags) in shims {
            let path = bin.join(name);
            fs::write(&path, content).unwrap();
            let resolved = resolve_node_cmd_shim(&path, bin.to_str().unwrap(), &BTreeMap::new())
                .unwrap()
                .expect(name);
            assert_eq!(resolved.node, node);
            assert_eq!(resolved.script, script);
            assert_eq!(
                resolved.flags,
                expected_flags
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn batch_wrapper_rejects_shell_metachar_hazards_while_node_shim_allows_literal_args() {
        let dir = TempDir::new("quoting");
        let bin = dir.path();
        fs::write(bin.join("node.exe"), b"").unwrap();
        fs::create_dir_all(bin.join("app")).unwrap();
        fs::write(bin.join(r"app\cli.mjs"), b"").unwrap();
        fs::write(
            bin.join("shim.cmd"),
            "@ECHO off\r\n\"%_prog%\" \"%dp0%\\app\\cli.mjs\" %*\r\n",
        )
        .unwrap();
        fs::write(bin.join("custom.cmd"), "@echo off\r\necho custom\r\n").unwrap();

        let cwd = bin.to_str().unwrap();
        let env = BTreeMap::from([("Path".to_owned(), cwd.to_owned())]);

        assert!(
            build_stdio_command(
                "shim",
                &["{\"percent\":\"100%\",\"quote\":\"x\"}".into()],
                cwd,
                &env
            )
            .is_ok()
        );
        for hazard in ["100%", "a\"b", "line1\nline2", "line1\rline2"] {
            assert!(
                build_stdio_command("custom", &[hazard.to_owned()], cwd, &env).is_err(),
                "expected fallback batch wrapper to reject {hazard:?}"
            );
        }
    }

    #[tokio::test]
    async fn stdio_mcp_connects_through_node_cmd_shim_and_custom_batch_wrapper() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/server.mjs");
        assert!(fixture.is_file());
        let node = real_node();

        let dir = TempDir::new("live");
        let bin = dir.path();
        fs::copy(&fixture, bin.join("server.mjs")).unwrap();
        fs::write(
            bin.join("shim-mcp.cmd"),
            "@ECHO off\r\n\"%_prog%\" \"%dp0%\\server.mjs\" %*\r\n",
        )
        .unwrap();
        fs::write(
            bin.join("batch-mcp.cmd"),
            format!(
                "@ECHO off\r\n\"{}\" \"%~dp0server.mjs\" %*\r\n",
                node.display()
            ),
        )
        .unwrap();

        let cwd = bin.to_str().unwrap().to_owned();
        let path_value = format!("{};{}", bin.display(), node.parent().unwrap().display());
        let shim_record = bin.join("shim-record.jsonl");
        let shim_config = ServerConfiguration::new(
            "shim".into(),
            TransportConfiguration::Stdio {
                command: "shim-mcp".into(),
                args: vec![
                    "environment".into(),
                    shim_record.to_str().unwrap().to_owned(),
                ],
                cwd: cwd.clone(),
                env: BTreeMap::from([
                    ("Path".into(), path_value.clone()),
                    ("MCP_EXPLICIT".into(), "100% literal".into()),
                ]),
                pass_env: Vec::new(),
            },
        );
        let connection = Connection::connect(shim_config, maka_network::Policy::default())
            .await
            .unwrap();
        assert!(connection.tools().iter().any(|t| t.remote_name == "echo"));
        let result = connection
            .call(
                "echo".into(),
                serde_json::json!({"ok": "shim%"}),
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .unwrap();
        let output = format!("{result:?}");
        assert!(output.contains("shim%"), "{output}");
        connection.close().await.unwrap();

        let recorded = fs::read_to_string(&shim_record).unwrap();
        assert!(recorded.contains("\"path\":true"), "{recorded}");
        assert!(
            recorded.contains("\"explicit\":\"100% literal\""),
            "{recorded}"
        );
        assert!(recorded.contains("\"database\":null"), "{recorded}");

        let batch_record = bin.join("batch-record.jsonl");
        let batch_config = ServerConfiguration::new(
            "batch".into(),
            TransportConfiguration::Stdio {
                command: "batch-mcp".into(),
                args: vec![
                    "environment".into(),
                    batch_record.to_str().unwrap().to_owned(),
                ],
                cwd,
                env: BTreeMap::from([("Path".into(), path_value)]),
                pass_env: Vec::new(),
            },
        );
        let batch_conn = Connection::connect(batch_config, maka_network::Policy::default())
            .await
            .unwrap();
        assert!(batch_conn.tools().iter().any(|t| t.remote_name == "echo"));
        let batch_result = batch_conn
            .call(
                "echo".into(),
                serde_json::json!({"ok": "batch"}),
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(format!("{batch_result:?}").contains("batch"));
        batch_conn.close().await.unwrap();
    }
}
