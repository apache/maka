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
    path::{Component, Path, PathBuf},
};

const MAX_SHIM_BYTES: u64 = 16 * 1024;

pub(crate) fn build_stdio_command(
    command: &str,
    args: &[String],
    cwd: &str,
    env: &BTreeMap<String, String>,
) -> Result<maka_process::Command, String> {
    let executable = crate::resolve_executable(command, cwd, env)?;
    if !is_batch_file(&executable) {
        let mut plan = maka_process::Command::new(executable, cwd);
        for arg in args {
            plan.arg(arg);
        }
        return Ok(plan);
    }

    if let Some(shim) = resolve_node_cmd_shim(&executable, cwd, env) {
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
    parts.push(quote_cmd_token(executable, true, "path")?);
    for arg in args {
        parts.push(quote_cmd_token(arg, false, "arguments")?);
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

fn is_batch_file(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
    })
}

fn resolve_cmd_exe() -> PathBuf {
    let system_root =
        std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from(r"C:\Windows"));
    PathBuf::from(system_root).join(r"System32\cmd.exe")
}

fn quote_cmd_token(value: &str, always_quote: bool, subject: &str) -> Result<String, String> {
    if value.contains(['\0', '\r', '\n', '%', '"']) {
        return Err(format!(
            "Windows batch MCP wrapper {subject} cannot contain '%', '\"', or line breaks; configure a native executable or Node.js entrypoint directly"
        ));
    }
    let needs_quotes = always_quote
        || value.is_empty()
        || value.chars().any(|ch| {
            ch.is_ascii_whitespace()
                || matches!(
                    ch,
                    '&' | '|' | '<' | '>' | '(' | ')' | '^' | ';' | ',' | '=' | '!'
                )
        });
    if !needs_quotes {
        return Ok(value.to_owned());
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
) -> Option<NodeShim> {
    let shim_dir = shim_path.parent()?;
    let file = fs::File::open(shim_path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_SHIM_BYTES {
        return None;
    }
    let mut contents = String::new();
    if file
        .take(MAX_SHIM_BYTES + 1)
        .read_to_string(&mut contents)
        .is_err()
        || contents.len() as u64 > MAX_SHIM_BYTES
    {
        return None;
    }
    let (flags, relative_script) = parse_node_shim(&contents)?;
    let script = shim_dir.join(relative_script);
    let is_js = script.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("js")
            || extension.eq_ignore_ascii_case("mjs")
            || extension.eq_ignore_ascii_case("cjs")
    });
    if !is_js || !script.is_file() {
        return None;
    }
    let local_node = shim_dir.join("node.exe");
    let node = if local_node.is_file() {
        local_node
    } else {
        crate::resolve_executable("node", cwd, env).ok()?
    };
    Some(NodeShim {
        node,
        flags,
        script,
    })
}

enum ShimCandidate {
    Prog(Vec<String>, String),
    DirectNode(Vec<String>, String),
    NodeExeVar(String),
}

enum SetStatement<'a> {
    None,
    Dynamic,
    Assignment(&'a str, &'a str),
}

fn parse_node_shim(contents: &str) -> Option<(Vec<String>, String)> {
    let mut installer_vars: Vec<(String, String)> = Vec::new();
    let mut prog_is_node = false;
    let mut prog_non_node = false;
    let mut node_exe_is_node = false;
    let mut node_exe_non_node = false;
    let mut candidate: Option<ShimCandidate> = None;

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if is_batch_comment_or_empty(line) {
            continue;
        }
        match parse_set_statement(line) {
            SetStatement::Dynamic => return None,
            SetStatement::Assignment(name, value) => {
                if !record_shim_set(
                    name,
                    value,
                    &mut installer_vars,
                    &mut prog_is_node,
                    &mut prog_non_node,
                    &mut node_exe_is_node,
                    &mut node_exe_non_node,
                ) {
                    return None;
                }
                continue;
            }
            SetStatement::None => {
                if contains_inline_set(line) {
                    return None;
                }
            }
        }
        if candidate.is_none() {
            if let Some(index) = find_ascii_ignore_case(line, "\"%_prog%\"") {
                let tail = line[index + "\"%_prog%\"".len()..].trim();
                if let Some((flags, relative)) = parse_shim_tail(tail) {
                    candidate = Some(ShimCandidate::Prog(flags, relative));
                }
            } else if let Some(index) = find_ascii_ignore_case(line, "\"%~dp0\\node.exe\"") {
                let tail = line[index + "\"%~dp0\\node.exe\"".len()..].trim();
                if let Some((flags, relative)) = parse_shim_tail(tail) {
                    candidate = Some(ShimCandidate::DirectNode(flags, relative));
                }
            } else if let Some(index) = find_ascii_ignore_case(line, "\"%NODE_EXE%\"") {
                let tail = line[index + "\"%NODE_EXE%\"".len()..].trim();
                if let Some(body) = tail.strip_suffix("%*").map(str::trim)
                    && body.starts_with("\"%")
                    && body.ends_with("%\"")
                    && body.len() > 4
                {
                    let var_name = &body[2..body.len() - 2];
                    candidate = Some(ShimCandidate::NodeExeVar(var_name.to_owned()));
                }
            }
        }
    }

    match candidate? {
        ShimCandidate::Prog(flags, relative) if prog_is_node && !prog_non_node => {
            Some((flags, relative))
        }
        ShimCandidate::DirectNode(flags, relative) => Some((flags, relative)),
        ShimCandidate::NodeExeVar(var_name) if node_exe_is_node && !node_exe_non_node => {
            installer_vars
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(&var_name))
                .map(|(_, target)| (Vec::new(), target.clone()))
        }
        _ => None,
    }
}

fn is_batch_comment_or_empty(line: &str) -> bool {
    let trimmed = line.trim_start_matches('@').trim_start();
    if trimmed.is_empty() || trimmed.starts_with("::") {
        return true;
    }
    trimmed
        .get(..3)
        .is_some_and(|head| head.eq_ignore_ascii_case("REM"))
        && trimmed[3..]
            .chars()
            .next()
            .is_none_or(|ch| ch.is_ascii_whitespace())
}

fn parse_set_statement(line: &str) -> SetStatement<'_> {
    let trimmed = line.trim_start_matches('@').trim_start();
    let Some(head) = trimmed.get(..3) else {
        return SetStatement::None;
    };
    if !head.eq_ignore_ascii_case("SET") {
        return SetStatement::None;
    }
    let rest = &trimmed[3..];
    if !rest.starts_with(|ch: char| ch.is_ascii_whitespace()) {
        return SetStatement::None;
    }
    let rest = rest.trim();
    if rest.is_empty() || rest.starts_with('/') {
        return SetStatement::Dynamic;
    }
    let unwrapped = rest
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(rest);
    let Some((name, value)) = unwrapped.split_once('=') else {
        return SetStatement::Dynamic;
    };
    let name = name.trim();
    if name.is_empty() || name.contains([' ', '\t', '"', '&', '|']) {
        return SetStatement::Dynamic;
    }
    SetStatement::Assignment(name, value.trim())
}

fn contains_inline_set(line: &str) -> bool {
    let bytes = line.as_bytes();
    for index in 0..bytes.len() {
        let Some(slice) = bytes.get(index..index + 3) else {
            break;
        };
        if !slice.eq_ignore_ascii_case(b"SET") {
            continue;
        }
        let boundary_before = index == 0
            || matches!(
                bytes[index - 1],
                b' ' | b'\t' | b'@' | b'&' | b'|' | b'(' | b')'
            );
        let space_after = bytes
            .get(index + 3)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t'));
        if boundary_before && space_after {
            return true;
        }
    }
    false
}

fn record_shim_set(
    name: &str,
    value: &str,
    installer_vars: &mut Vec<(String, String)>,
    prog_is_node: &mut bool,
    prog_non_node: &mut bool,
    node_exe_is_node: &mut bool,
    node_exe_non_node: &mut bool,
) -> bool {
    if name.eq_ignore_ascii_case("_prog") {
        if is_node_interpreter_target(value) {
            *prog_is_node = true;
        } else {
            *prog_non_node = true;
        }
        return true;
    }
    if name.eq_ignore_ascii_case("NODE_EXE") {
        if is_node_interpreter_target(value) {
            *node_exe_is_node = true;
        } else {
            *node_exe_non_node = true;
        }
        return true;
    }
    if name.eq_ignore_ascii_case("NPX_CLI_JS") || name.eq_ignore_ascii_case("NPM_CLI_JS") {
        if let Some(relative) = strip_dp0_prefix(value)
            && is_safe_relative_script(relative)
        {
            installer_vars.push((name.to_owned(), relative.to_owned()));
            return true;
        }
        return value.eq_ignore_ascii_case("%NPM_PREFIX_NPX_CLI_JS%")
            || value.eq_ignore_ascii_case("%NPM_PREFIX_NPM_CLI_JS%");
    }
    [
        "dp0",
        "PATHEXT",
        "NPM_PREFIX_JS",
        "NPM_PREFIX_NPM_CLI_JS",
        "NPM_PREFIX_NPX_CLI_JS",
    ]
    .iter()
    .any(|allowed| name.eq_ignore_ascii_case(allowed))
}

fn is_node_interpreter_target(value: &str) -> bool {
    let trimmed = value
        .trim()
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .unwrap_or(value.trim());
    if trimmed.eq_ignore_ascii_case("node") || trimmed.eq_ignore_ascii_case("node.exe") {
        return true;
    }
    strip_dp0_prefix(trimmed).is_some_and(|rest| {
        rest.eq_ignore_ascii_case("node") || rest.eq_ignore_ascii_case("node.exe")
    })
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
    for prefix in ["%dp0%", "%~dp0"] {
        if value
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        {
            let rest = value[prefix.len()..].trim_start_matches(['\\', '/']);
            return (!rest.is_empty()).then_some(rest);
        }
    }
    None
}

fn is_safe_relative_script(value: &str) -> bool {
    if value.is_empty() || value.contains(['\0', '\r', '\n', '"', '%', '!']) {
        return false;
    }
    !Path::new(value)
        .components()
        .any(|component| matches!(component, Component::Prefix(_) | Component::RootDir))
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
    fn node_cmd_shim_unwraps_realistic_templates_and_rejects_unsafe_or_non_node_shims() {
        let dir = TempDir::new("unwrap");
        let bin = dir.path();
        let node = bin.join("node.exe");
        let script = bin.join(r"node_modules\pkg\cli.js");
        let npm_cli = bin.join(r"node_modules\npm\bin\npm-cli.js");
        let npx_cli = bin.join(r"node_modules\npm\bin\npx-cli.js");
        fs::create_dir_all(script.parent().unwrap()).unwrap();
        fs::create_dir_all(npx_cli.parent().unwrap()).unwrap();
        fs::write(&node, b"").unwrap();
        fs::write(&script, b"console.log('ok');\n").unwrap();
        fs::write(&npm_cli, b"console.log('npm');\n").unwrap();
        fs::write(&npx_cli, b"console.log('npx');\n").unwrap();

        let valid_shims = [
            (
                "v3.cmd",
                "@ECHO off\r\n\
                 GOTO start\r\n\
                 :find_dp0\r\n\
                 SET dp0=%~dp0\r\n\
                 EXIT /b\r\n\
                 :start\r\n\
                 SETLOCAL\r\n\
                 CALL :find_dp0\r\n\
                 IF EXIST \"%dp0%\\node.exe\" (\r\n\
                   SET \"_prog=%dp0%\\node.exe\"\r\n\
                 ) ELSE (\r\n\
                   SET \"_prog=node\"\r\n\
                   SET PATHEXT=%PATHEXT:;.JS;=;%\r\n\
                 )\r\n\
                 endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\" --no-deprecation \"%dp0%/node_modules/pkg/cli.js\" %*\r\n",
                vec!["--no-deprecation"],
                &script,
            ),
            (
                "v2.cmd",
                "@IF EXIST \"%~dp0\\node.exe\" (\r\n\
                   \"%~dp0\\node.exe\"  \"%~dp0\\\\node_modules\\pkg\\cli.js\" %*\r\n\
                 ) ELSE (\r\n\
                   @SETLOCAL\r\n\
                   @SET PATHEXT=%PATHEXT:;.JS;=;%\r\n\
                   node  \"%~dp0\\node_modules\\pkg\\cli.js\" %*\r\n\
                 )\r\n",
                vec![],
                &script,
            ),
            (
                "npx.cmd",
                ":: Created by npm, please don't edit manually.\r\n\
                 @ECHO OFF\r\n\
                 SETLOCAL\r\n\
                 SET \"NODE_EXE=%~dp0\\node.exe\"\r\n\
                 IF NOT EXIST \"%NODE_EXE%\" (\r\n\
                   SET \"NODE_EXE=node\"\r\n\
                 )\r\n\
                 SET \"NPM_CLI_JS=%~dp0\\node_modules\\npm\\bin\\npm-cli.js\"\r\n\
                 SET \"NPX_CLI_JS=%~dp0\\node_modules\\npm\\bin\\npx-cli.js\"\r\n\
                 FOR /F \"delims=\" %%F IN ('CALL \"%NODE_EXE%\" \"%NPM_CLI_JS%\" prefix -g') DO (\r\n\
                   SET \"NPM_PREFIX_NPX_CLI_JS=%%F\\node_modules\\npm\\bin\\npx-cli.js\"\r\n\
                 )\r\n\
                 IF EXIST \"%NPM_PREFIX_NPX_CLI_JS%\" (\r\n\
                   SET \"NPX_CLI_JS=%NPM_PREFIX_NPX_CLI_JS%\"\r\n\
                 )\r\n\
                 \"%NODE_EXE%\" \"%NPX_CLI_JS%\" %*\r\n",
                vec![],
                &npx_cli,
            ),
        ];

        for (name, content, expected_flags, expected_script) in valid_shims {
            let path = bin.join(name);
            fs::write(&path, content).unwrap();
            let resolved =
                resolve_node_cmd_shim(&path, bin.to_str().unwrap(), &BTreeMap::new()).expect(name);
            assert_eq!(resolved.node, node, "{name}");
            assert_eq!(resolved.script, *expected_script, "{name}");
            assert_eq!(
                resolved.flags,
                expected_flags
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<Vec<_>>(),
                "{name}"
            );
        }

        let fallback_shims = [
            (
                "pnpm.cmd",
                "@SETLOCAL\r\n\
                 @SET \"NODE_PATH=%~dp0\\node_modules\\.pnpm\\node_modules\"\r\n\
                 @IF EXIST \"%~dp0\\node.exe\" (\r\n\
                   \"%~dp0\\node.exe\" \"%~dp0\\node_modules\\pkg\\cli.js\" %*\r\n\
                 )\r\n",
            ),
            (
                "shebang-env.cmd",
                "@ECHO off\r\n\
                 SET \"_prog=node\"\r\n\
                 SET \"CUSTOM_ENV=1\"\r\n\
                 \"%_prog%\" \"%dp0%\\node_modules\\pkg\\cli.js\" %*\r\n",
            ),
            (
                "bun-shim.cmd",
                "@ECHO off\r\n\
                 SET \"_prog=bun\"\r\n\
                 \"%_prog%\" \"%dp0%\\node_modules\\pkg\\cli.js\" %*\r\n",
            ),
            (
                "comment-only.cmd",
                "@ECHO off\r\n\
                 REM \"%~dp0\\node.exe\" \"%~dp0\\node_modules\\pkg\\cli.js\" %*\r\n\
                 :: \"%~dp0\\node.exe\" \"%~dp0\\node_modules\\pkg\\cli.js\" %*\r\n",
            ),
            (
                "drive-escape.cmd",
                "@ECHO off\r\n\
                 SET \"_prog=node\"\r\n\
                 \"%_prog%\" \"%~dp0C:\\Windows\\cli.js\" %*\r\n",
            ),
            (
                "utf8-inline-set.cmd",
                "@ECHO off\r\n\
                 IF EXIST \"%~dp0\\中文目录\" SET \"NODE_PATH=%~dp0\\deps\"\r\n\
                 \"%~dp0\\node.exe\" \"%~dp0\\node_modules\\pkg\\cli.js\" %*\r\n",
            ),
        ];

        for (name, content) in fallback_shims {
            let path = bin.join(name);
            fs::write(&path, content).unwrap();
            assert!(
                resolve_node_cmd_shim(&path, bin.to_str().unwrap(), &BTreeMap::new()).is_none(),
                "expected {name} to fall back to cmd.exe"
            );
        }

        let missing_node_dir = TempDir::new("missing-node");
        let missing_script = missing_node_dir.path().join("cli.js");
        fs::write(&missing_script, b"").unwrap();
        let missing_shim = missing_node_dir.path().join("shim.cmd");
        fs::write(
            &missing_shim,
            "@ECHO off\r\nSET \"_prog=node\"\r\n\"%_prog%\" \"%dp0%\\cli.js\" %*\r\n",
        )
        .unwrap();
        let empty_path_env = BTreeMap::from([("PATH".to_owned(), String::new())]);
        assert!(
            resolve_node_cmd_shim(
                &missing_shim,
                missing_node_dir.path().to_str().unwrap(),
                &empty_path_env
            )
            .is_none()
        );
    }

    #[test]
    fn batch_wrapper_quoting_preserves_plain_flags_and_rejects_hazards() {
        assert_eq!(
            quote_cmd_token("--stdio", false, "arguments").unwrap(),
            "--stdio"
        );
        assert_eq!(
            quote_cmd_token("hello world", false, "arguments").unwrap(),
            "\"hello world\""
        );
        assert_eq!(
            quote_cmd_token("a&b", false, "arguments").unwrap(),
            "\"a&b\""
        );
        assert_eq!(quote_cmd_token("", false, "arguments").unwrap(), "\"\"");
        assert_eq!(
            quote_cmd_token(r"C:\bin\mcp.cmd", true, "path").unwrap(),
            "\"C:\\bin\\mcp.cmd\""
        );
        assert!(
            quote_cmd_token(r"C:\100%\mcp.cmd", true, "path")
                .unwrap_err()
                .contains("wrapper path")
        );

        let dir = TempDir::new("quoting");
        let bin = dir.path();
        fs::write(bin.join("node.exe"), b"").unwrap();
        fs::create_dir_all(bin.join("app")).unwrap();
        fs::write(bin.join(r"app\cli.mjs"), b"").unwrap();
        fs::write(
            bin.join("shim.cmd"),
            "@ECHO off\r\nSET \"_prog=%dp0%\\node.exe\"\r\n\"%_prog%\" \"%dp0%\\app\\cli.mjs\" %*\r\n",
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
            "@ECHO off\r\n\
             SET \"_prog=node\"\r\n\
             \"%_prog%\" \"%dp0%\\server.mjs\" %*\r\n",
        )
        .unwrap();
        fs::write(
            bin.join("batch-mcp.cmd"),
            format!(
                "@ECHO off\r\nIF \"%1\"==\"environment\" (\r\n  \"{}\" \"%~dp0server.mjs\" %*\r\n)\r\n",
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
