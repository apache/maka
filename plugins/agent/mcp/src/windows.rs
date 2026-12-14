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
    path::{Path, PathBuf},
};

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

    if let Some(shim) = resolve_cmd_shim(&executable, cwd, env) {
        let mut plan = maka_process::Command::new(shim.executable, cwd);
        for arg in shim.prefix_args {
            plan.arg(arg);
        }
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

fn resolve_cmd_shim(
    shim_path: &Path,
    cwd: &str,
    env: &BTreeMap<String, String>,
) -> Option<maka_process::cmd_shim::ResolvedCmdShim> {
    maka_process::cmd_shim::resolve_cmd_shim(shim_path, || {
        crate::resolve_executable("node", cwd, env).ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Connection, ServerConfiguration, TransportConfiguration};
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };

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
                "v9.0.2.cmd",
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
                 endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & set PATHEXT=%PATHEXT:;.JS;=;% & \"%_prog%\" --no-deprecation \"%dp0%/node_modules/pkg/cli.js\" %*\r\n",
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
                resolve_cmd_shim(&path, bin.to_str().unwrap(), &BTreeMap::new()).expect(name);
            assert_eq!(resolved.executable, node, "{name}");
            assert_eq!(resolved.target, *expected_script, "{name}");
            let mut expected_prefix: Vec<OsString> =
                expected_flags.into_iter().map(OsString::from).collect();
            expected_prefix.push(expected_script.as_os_str().to_owned());
            assert_eq!(resolved.prefix_args, expected_prefix, "{name}");
        }

        let native_target = bin.join(r"node_modules\pkg\bin\tool.exe");
        fs::create_dir_all(native_target.parent().unwrap()).unwrap();
        fs::write(&native_target, b"").unwrap();
        let native_shim = bin.join("native.cmd");
        fs::write(
            &native_shim,
            "@ECHO off\r\n\
             GOTO start\r\n\
             :find_dp0\r\n\
             SET dp0=%~dp0\r\n\
             EXIT /b\r\n\
             :start\r\n\
             SETLOCAL\r\n\
             CALL :find_dp0\r\n\
             \"%dp0%\\node_modules\\pkg\\bin\\tool.exe\"   %*\r\n",
        )
        .unwrap();
        let resolved_native =
            resolve_cmd_shim(&native_shim, bin.to_str().unwrap(), &BTreeMap::new())
                .expect("native.cmd");
        assert_eq!(resolved_native.executable, native_target);
        assert!(resolved_native.prefix_args.is_empty());
        assert_eq!(resolved_native.target, native_target);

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
            (
                "custom-cd-wrapper.cmd",
                "@ECHO off\r\n\
                 SET \"_prog=node\"\r\n\
                 cd /d \"%~dp0\"\r\n\
                 \"%_prog%\" \"%~dp0\\node_modules\\pkg\\cli.js\" %*\r\n",
            ),
        ];

        for (name, content) in fallback_shims {
            let path = bin.join(name);
            fs::write(&path, content).unwrap();
            assert!(
                resolve_cmd_shim(&path, bin.to_str().unwrap(), &BTreeMap::new()).is_none(),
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
            resolve_cmd_shim(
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
