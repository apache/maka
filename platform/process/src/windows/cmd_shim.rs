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
    ffi::OsString,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

pub const MAX_SHIM_BYTES: u64 = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedCmdShim {
    /// Standard npm/npx Node.js `.cmd` shim (`node.exe [flags...] <script.js|mjs|cjs>`).
    Node { flags: Vec<String>, script: PathBuf },
    /// Standard npm `cmd-shim` native binary shim (`<relative.exe> %*`).
    Executable(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCmdShim {
    pub executable: PathBuf,
    pub prefix_args: Vec<OsString>,
    /// Primary target file (`script.js` for Node shims, or the unwrapped `.exe`).
    pub target: PathBuf,
}

/// Parses a standard Windows npm/npx `.cmd`/`.bat` shim without executing `cmd.exe`.
///
/// Fails closed (returns `None`) on any custom environment mutations, unknown
/// commands, or unsafe target paths. Standard Node-installer `npm.cmd` / `npx.cmd`
/// templates are explicitly allowlisted and unwrap directly to their sibling
/// `npm-cli.js` / `npx-cli.js` entrypoint.
pub fn parse_cmd_shim(shim_path: &Path, contents: &str) -> Option<ParsedCmdShim> {
    let shim_dir = shim_path.parent()?;
    match parse_shim_contents(contents)? {
        ParsedTarget::Node(flags, relative_script) => {
            let script = shim_dir.join(relative_script.replace('/', "\\"));
            let is_js = script.extension().is_some_and(|extension| {
                extension.eq_ignore_ascii_case("js")
                    || extension.eq_ignore_ascii_case("mjs")
                    || extension.eq_ignore_ascii_case("cjs")
            });
            is_js.then_some(ParsedCmdShim::Node { flags, script })
        }
        ParsedTarget::Executable(relative_exe) => {
            let exe = shim_dir.join(relative_exe.replace('/', "\\"));
            let is_exe = exe
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
            is_exe.then_some(ParsedCmdShim::Executable(exe))
        }
    }
}

/// Synchronously reads and unwraps a Windows `.cmd`/`.bat` shim into a direct
/// native executable invocation (`node.exe` + flags/script, or target `.exe`).
///
/// `resolve_node` is invoked only for Node.js shims when no sibling `node.exe`
/// exists beside `shim_path`.
pub fn resolve_cmd_shim<F>(shim_path: &Path, resolve_node: F) -> Option<ResolvedCmdShim>
where
    F: FnOnce() -> Option<PathBuf>,
{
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
    match parse_cmd_shim(shim_path, &contents)? {
        ParsedCmdShim::Executable(exe) => {
            if !exe.is_file() {
                return None;
            }
            Some(ResolvedCmdShim {
                executable: exe.clone(),
                prefix_args: Vec::new(),
                target: exe,
            })
        }
        ParsedCmdShim::Node { flags, script } => {
            if !script.is_file() {
                return None;
            }
            let local_node = shim_dir.join("node.exe");
            let node = if local_node.is_file() {
                local_node
            } else {
                resolve_node()?
            };
            let mut prefix_args: Vec<OsString> = flags.into_iter().map(OsString::from).collect();
            prefix_args.push(script.as_os_str().to_owned());
            Some(ResolvedCmdShim {
                executable: node,
                prefix_args,
                target: script,
            })
        }
    }
}

enum ParsedTarget {
    Node(Vec<String>, String),
    Executable(String),
}

enum ShimCandidate {
    Prog(Vec<String>, String),
    DirectNode(Vec<String>, String),
    NodeExeVar(String),
    DirectExe(String),
}

enum SetStatement<'a> {
    None,
    Dynamic,
    Assignment(&'a str, &'a str),
}

fn parse_shim_contents(contents: &str) -> Option<ParsedTarget> {
    let mut installer_vars: Vec<(String, String)> = Vec::new();
    let mut prog_is_node = false;
    let mut prog_non_node = false;
    let mut node_exe_is_node = false;
    let mut node_exe_non_node = false;
    let mut candidate: Option<ShimCandidate> = None;
    let mut bare_node_fallback: Option<(Vec<String>, String)> = None;
    let mut has_non_boilerplate_for_direct_exe = false;
    let mut launch_lines = 0usize;

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if is_batch_comment_or_empty(line) {
            continue;
        }
        let effective_line = strip_cmd_shim_launch_prefix(line).unwrap_or(line);
        let stripped_v3_prefix = effective_line.len() != line.len();
        if !stripped_v3_prefix {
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
                    if !name.eq_ignore_ascii_case("dp0") {
                        has_non_boilerplate_for_direct_exe = true;
                    }
                    continue;
                }
                SetStatement::None => {}
            }
        }
        if contains_inline_set(effective_line) {
            return None;
        }

        if let Some(node_candidate) = parse_node_launch_line(effective_line) {
            launch_lines += 1;
            has_non_boilerplate_for_direct_exe = true;
            if candidate.is_some() {
                return None;
            }
            candidate = Some(node_candidate);
            continue;
        }

        if !stripped_v3_prefix && let Some(fallback) = parse_bare_node_fallback_line(line) {
            has_non_boilerplate_for_direct_exe = true;
            if bare_node_fallback.is_some() {
                return None;
            }
            bare_node_fallback = Some(fallback);
            continue;
        }

        if let Some(relative_exe) = parse_direct_exe_line(effective_line) {
            launch_lines += 1;
            if candidate.is_some() {
                return None;
            }
            candidate = Some(ShimCandidate::DirectExe(relative_exe));
            continue;
        }

        if !stripped_v3_prefix && is_common_boilerplate(line) {
            continue;
        }
        if !stripped_v3_prefix && is_node_shim_boilerplate(line) {
            has_non_boilerplate_for_direct_exe = true;
            continue;
        }
        return None;
    }

    if launch_lines != 1 {
        return None;
    }

    match candidate? {
        ShimCandidate::Prog(flags, relative)
            if prog_is_node && !prog_non_node && bare_node_fallback.is_none() =>
        {
            Some(ParsedTarget::Node(flags, relative))
        }
        ShimCandidate::DirectNode(flags, relative) => {
            if let Some((fb_flags, fb_relative)) = bare_node_fallback
                && (fb_flags != flags
                    || normalize_relative_for_compare(&fb_relative)
                        != normalize_relative_for_compare(&relative))
            {
                return None;
            }
            Some(ParsedTarget::Node(flags, relative))
        }
        ShimCandidate::NodeExeVar(var_name)
            if node_exe_is_node && !node_exe_non_node && bare_node_fallback.is_none() =>
        {
            installer_vars
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(&var_name))
                .map(|(_, target)| ParsedTarget::Node(Vec::new(), target.clone()))
        }
        ShimCandidate::DirectExe(relative)
            if !has_non_boilerplate_for_direct_exe && bare_node_fallback.is_none() =>
        {
            Some(ParsedTarget::Executable(relative))
        }
        _ => None,
    }
}

fn normalize_relative_for_compare(value: &str) -> PathBuf {
    Path::new(&value.replace('/', "\\")).components().collect()
}

fn parse_node_launch_line(line: &str) -> Option<ShimCandidate> {
    let trimmed = line.trim_start_matches('@').trim();
    if let Some(tail) = strip_prefix_ignore_case(trimmed, "\"%_prog%\"") {
        let (flags, relative) = parse_shim_tail(tail.trim())?;
        return Some(ShimCandidate::Prog(flags, relative));
    }
    if let Some(tail) = strip_prefix_ignore_case(trimmed, "\"%~dp0\\node.exe\"")
        .or_else(|| strip_prefix_ignore_case(trimmed, "\"%dp0%\\node.exe\""))
    {
        let (flags, relative) = parse_shim_tail(tail.trim())?;
        return Some(ShimCandidate::DirectNode(flags, relative));
    }
    if let Some(tail) = strip_prefix_ignore_case(trimmed, "\"%NODE_EXE%\"") {
        let body = tail.trim().strip_suffix("%*").map(str::trim)?;
        if body.starts_with("\"%") && body.ends_with("%\"") && body.len() > 4 {
            let var_name = &body[2..body.len() - 2];
            return Some(ShimCandidate::NodeExeVar(var_name.to_owned()));
        }
    }
    None
}

fn parse_bare_node_fallback_line(line: &str) -> Option<(Vec<String>, String)> {
    let trimmed = line.trim_start_matches('@').trim();
    let tail = strip_prefix_ignore_case(trimmed, "node")
        .filter(|rest| rest.starts_with(|ch: char| ch.is_ascii_whitespace()))?;
    parse_shim_tail(tail.trim())
}

fn parse_direct_exe_line(line: &str) -> Option<String> {
    let trimmed = line.trim_start_matches('@').trim();
    let body = trimmed.strip_suffix("%*")?.trim();
    let tokens = split_cmd_tokens(body)?;
    if tokens.len() != 1 {
        return None;
    }
    let relative = strip_dp0_prefix(&tokens[0])?;
    if !is_safe_relative_script(relative) {
        return None;
    }
    Path::new(relative)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        .then(|| relative.to_owned())
}

/// Strips the fixed `cmd-shim` v3 / v9.0.2 (npm 12+) launch prefix:
/// `endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% &`
/// optionally followed by `set PATHEXT=%PATHEXT:;.JS;=;% &`.
fn strip_cmd_shim_launch_prefix(line: &str) -> Option<&str> {
    const BASE: &str = "endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% &";
    const PATHEXT_9_0_2: &str = "set PATHEXT=%PATHEXT:;.JS;=;% &";
    let after_base = strip_prefix_ignore_case(line, BASE)?.trim_start();
    if let Some(after_pathext) = strip_prefix_ignore_case(after_base, PATHEXT_9_0_2) {
        Some(after_pathext.trim_start())
    } else {
        Some(after_base)
    }
}

fn is_common_boilerplate(line: &str) -> bool {
    let trimmed = line.trim_start_matches('@').trim();
    if trimmed.eq_ignore_ascii_case("SETLOCAL")
        || trimmed.eq_ignore_ascii_case("ENDLOCAL")
        || is_safe_label_def(trimmed)
    {
        return true;
    }
    let mut parts = trimmed.split_ascii_whitespace();
    let Some(cmd) = parts.next() else {
        return false;
    };
    let Some(arg) = parts.next() else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    if cmd.eq_ignore_ascii_case("ECHO") {
        return arg.eq_ignore_ascii_case("off");
    }
    if cmd.eq_ignore_ascii_case("EXIT") {
        return arg.eq_ignore_ascii_case("/b");
    }
    if cmd.eq_ignore_ascii_case("GOTO") {
        return is_safe_label_name(arg.strip_prefix(':').unwrap_or(arg));
    }
    if cmd.eq_ignore_ascii_case("CALL") {
        return arg.strip_prefix(':').is_some_and(is_safe_label_name);
    }
    false
}

/// Allowlist for standard `cmd-shim` v2/v3/v9.0.2 and Node-installer `npm.cmd` / `npx.cmd`
/// control-flow lines. Any other command fails closed.
fn is_node_shim_boilerplate(line: &str) -> bool {
    let trimmed = line.trim_start_matches('@').trim();
    let collapsed: String = trimmed
        .split_ascii_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    [
        ")",
        ") ELSE (",
        "IF EXIST \"%dp0%\\node.exe\" (",
        "IF EXIST \"%~dp0\\node.exe\" (",
        "IF NOT EXIST \"%NODE_EXE%\" (",
        "IF EXIST \"%NPM_PREFIX_NPX_CLI_JS%\" (",
        "IF EXIST \"%NPM_PREFIX_NPM_CLI_JS%\" (",
        "FOR /F \"delims=\" %%F IN ('CALL \"%NODE_EXE%\" \"%NPM_CLI_JS%\" prefix -g') DO (",
    ]
    .iter()
    .any(|allowed| collapsed.eq_ignore_ascii_case(allowed))
}

fn is_safe_label_def(line: &str) -> bool {
    line.strip_prefix(':').is_some_and(is_safe_label_name)
}

fn is_safe_label_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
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
        if let Some(rest) = strip_prefix_ignore_case(value, prefix) {
            let rest = rest.trim_start_matches(['\\', '/']);
            return (!rest.is_empty()).then_some(rest);
        }
    }
    None
}

fn strip_prefix_ignore_case<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    value
        .get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &value[prefix.len()..])
}

fn is_safe_relative_script(value: &str) -> bool {
    if value.is_empty() || value.contains(['\0', '\r', '\n', '"', '%', '!']) {
        return false;
    }
    !Path::new(value)
        .components()
        .any(|component| matches!(component, Component::Prefix(_) | Component::RootDir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwraps_native_exe_shim_and_cmd_shim_9_0_2_and_rejects_extra_commands() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path();
        let node = bin.join("node.exe");
        let target_js = bin.join(r"node_modules\@openai\codex\bin\codex.js");
        let target_exe = bin.join(r"node_modules\@anthropic-ai\claude-code\bin\claude.exe");
        fs::create_dir_all(target_js.parent().unwrap()).unwrap();
        fs::create_dir_all(target_exe.parent().unwrap()).unwrap();
        fs::write(&node, b"").unwrap();
        fs::write(&target_js, b"console.log('ok');\n").unwrap();
        fs::write(&target_exe, b"").unwrap();

        // npm 12+ / cmd-shim 9.0.2 template with inline `set PATHEXT=...` on the final line.
        let npm12_shim = bin.join("codex-902.cmd");
        fs::write(
            &npm12_shim,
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
             )\r\n\
             endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & set PATHEXT=%PATHEXT:;.JS;=;% & \"%_prog%\" --no-deprecation \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n",
        )
        .unwrap();
        let resolved_902 = resolve_cmd_shim(&npm12_shim, || None).expect("cmd-shim 9.0.2");
        assert_eq!(resolved_902.executable, node);
        assert_eq!(resolved_902.target, target_js);
        assert_eq!(
            resolved_902.prefix_args,
            vec![
                OsString::from("--no-deprecation"),
                target_js.as_os_str().to_owned()
            ]
        );

        let claude_shim = bin.join("claude.cmd");
        fs::write(
            &claude_shim,
            "@ECHO off\r\n\
             GOTO start\r\n\
             :find_dp0\r\n\
             SET dp0=%~dp0\r\n\
             EXIT /b\r\n\
             :start\r\n\
             SETLOCAL\r\n\
             CALL :find_dp0\r\n\
             \"%dp0%\\node_modules\\@anthropic-ai\\claude-code\\bin\\claude.exe\"   %*\r\n",
        )
        .unwrap();

        let resolved = resolve_cmd_shim(&claude_shim, || None).expect("claude.cmd");
        assert_eq!(resolved.executable, target_exe);
        assert!(resolved.prefix_args.is_empty());
        assert_eq!(resolved.target, target_exe);

        // Simple one-line %~dp0 binary shim also unwraps.
        let simple_shim = bin.join("simple.cmd");
        fs::write(
            &simple_shim,
            "@\"%~dp0\\node_modules\\@anthropic-ai\\claude-code\\bin\\claude.exe\" %*\r\n",
        )
        .unwrap();
        let resolved_simple = resolve_cmd_shim(&simple_shim, || None).expect("simple.cmd");
        assert_eq!(resolved_simple.executable, target_exe);

        // Arbitrary extra non-SET commands must be rejected on both Node and DirectExe branches.
        for (name, content) in [
            (
                "node-cd.cmd",
                "@ECHO off\r\n\
                 SET \"_prog=node\"\r\n\
                 cd /d \"%~dp0\"\r\n\
                 \"%_prog%\" \"%~dp0\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n",
            ),
            (
                "node-call-script.cmd",
                "@ECHO off\r\n\
                 SET \"_prog=node\"\r\n\
                 call setup.cmd\r\n\
                 \"%_prog%\" \"%~dp0\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n",
            ),
            (
                "node-if-arg.cmd",
                "@ECHO off\r\n\
                 SET \"_prog=node\"\r\n\
                 if \"%1\"==\"--special\" echo special\r\n\
                 \"%_prog%\" \"%~dp0\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n",
            ),
            (
                "node-echo.cmd",
                "@ECHO off\r\n\
                 SET \"_prog=node\"\r\n\
                 echo launching\r\n\
                 \"%_prog%\" \"%~dp0\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n",
            ),
            (
                "node-v2-mismatched-else.cmd",
                "@IF EXIST \"%~dp0\\node.exe\" (\r\n\
                   \"%~dp0\\node.exe\" \"%~dp0\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n\
                 ) ELSE (\r\n\
                   node --inspect \"%~dp0\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n\
                 )\r\n",
            ),
            (
                "exe-side-effect.cmd",
                "@ECHO off\r\n\
                 echo running\r\n\
                 \"%~dp0\\node_modules\\@anthropic-ai\\claude-code\\bin\\claude.exe\" %*\r\n",
            ),
        ] {
            let path = bin.join(name);
            fs::write(&path, content).unwrap();
            assert!(
                resolve_cmd_shim(&path, || None).is_none(),
                "expected {name} to fail closed"
            );
        }

        // Non-.exe direct target (.bat/.cmd) must be rejected.
        let nested_bat = bin.join("nested.bat");
        fs::write(&nested_bat, b"@echo off\r\n").unwrap();
        let chain_shim = bin.join("chain.cmd");
        fs::write(&chain_shim, "@\"%~dp0\\nested.bat\" %*\r\n").unwrap();
        assert!(resolve_cmd_shim(&chain_shim, || None).is_none());
    }
}
