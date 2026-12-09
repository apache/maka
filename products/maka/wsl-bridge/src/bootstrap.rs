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

//! WSL runtime installation scripts and static-only first-time bootstrap schema.
//!
//! Only static settings (network proxy, API-key / request-header connections,
//! default target if static, chat defaults) are transferred during initial WSL
//! Root creation. Dynamic OAuth tokens are never copied across Roots.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Maximum number of cached WSL runtime versions retained under ~/.maka/wsl-runtime.
pub const MAX_CACHED_VERSIONS: usize = 3;

/// Relative path under WSL $HOME where versioned Linux binaries are cached.
pub const RUNTIME_DIR_REL: &str = ".maka/wsl-runtime";

/// Relative path under WSL $HOME for the default WSL Host State Root.
pub const DEFAULT_HOST_ROOT_REL: &str = ".maka/application/host";

/// Canonical State Root marker filename (matches maka_event_log::root::ROOT_MARKER).
pub const ROOT_MARKER_FILE: &str = ".maka-storage-root.json";

/// Runtime executables installed side by side into each versioned WSL runtime directory.
pub const RUNTIME_BINARIES: &[&str] = &["maka", "maka-python-worker"];

/// Static-only settings payload serialized to JSON and piped to
/// `maka host init --root <root> --settings-stdin` on a fresh WSL Root.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaticBootstrapSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_proxy: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connections: Option<Vec<StaticConnectionSettings>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_target: Option<DefaultTargetSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_defaults: Option<Value>,
}

impl StaticBootstrapSettings {
    pub fn is_empty(&self) -> bool {
        self.network_proxy.is_none()
            && self.proxy_password.is_none()
            && self.connections.as_ref().is_none_or(Vec::is_empty)
            && self.default_target.is_none()
            && self.chat_defaults.is_none()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaticConnectionSettings {
    pub slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_headers: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled_model_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models_fetched_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_overrides: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_body_overlay: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DefaultTargetSettings {
    pub slug: String,
    pub model_id: String,
}

/// Result of probing a WSL distribution before launching or installing Maka.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeProbe {
    pub home: String,
    pub arch: crate::distro::WslArch,
    pub cached_executable: Option<String>,
    pub default_root: String,
    pub root_initialized: bool,
}

/// Validates a version string safe to embed as a single POSIX directory segment.
pub fn validate_version_segment(version: &str) -> Result<(), String> {
    if version.is_empty()
        || version.len() > 128
        || version.starts_with('.')
        || !version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
    {
        return Err(format!("invalid runtime version segment: {version:?}"));
    }
    Ok(())
}

pub fn validate_sha256(sha256: &str) -> Result<(), String> {
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid SHA-256 digest".into());
    }
    Ok(())
}

/// Validates a staging identifier or binary filename safe for a single POSIX path segment.
pub fn validate_stage_segment(segment: &str) -> Result<(), String> {
    if segment.is_empty()
        || segment.len() > 64
        || segment.starts_with('.')
        || !segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(format!("invalid WSL stage segment: {segment:?}"));
    }
    Ok(())
}

/// POSIX `sh` probe executed via
/// `wsl.exe --exec sh -c <script> -- <version> <root_marker> [custom_root] [expected_sha256]`.
/// Emits 4 lines: HOME, uname -m, cached (1|0), root_initialized (1|0).
pub const PROBE_SCRIPT: &str = r#"set -eu
ver="$1"
marker="$2"
custom_root="${3:-}"
expected_sha="${4:-}"
home="${HOME:-}"
if [ -z "$home" ]; then
  echo "missing HOME" >&2
  exit 1
fi
arch="$(uname -m)"
dir="$home/.maka/wsl-runtime/$ver"
cached=0
if [ -x "$dir/maka" ] && [ -x "$dir/maka-python-worker" ] && [ -f "$dir/.sha256" ]; then
  if [ -z "$expected_sha" ] || [ "$(cat "$dir/.sha256")" = "$expected_sha" ]; then
    cached=1
  fi
fi
target_root="${custom_root:-$home/.maka/application/host}"
root_init=0
if [ -f "$target_root/$marker" ]; then
  root_init=1
fi
printf '%s\n%s\n%s\n%s\n' "$home" "$arch" "$cached" "$root_init"
"#;

/// Parses stdout from `PROBE_SCRIPT`.
pub fn parse_probe_output(raw: &str, version: &str) -> Result<RuntimeProbe, String> {
    validate_version_segment(version)?;
    let lines: Vec<&str> = raw.lines().map(|l| l.trim_end_matches('\r')).collect();
    if lines.len() < 4 {
        return Err(format!(
            "incomplete WSL probe output ({} lines)",
            lines.len()
        ));
    }
    let home = lines[0].trim();
    if !home.starts_with('/') {
        return Err(format!("WSL HOME is not an absolute path: {home}"));
    }
    let arch = crate::distro::parse_uname_arch(lines[1])
        .ok_or_else(|| format!("unsupported WSL architecture: {}", lines[1].trim()))?;
    let cached = lines[2].trim() == "1";
    let root_initialized = lines[3].trim() == "1";
    let trimmed_home = home.trim_end_matches('/');
    let cached_executable =
        cached.then(|| format!("{trimmed_home}/{RUNTIME_DIR_REL}/{version}/maka"));
    let default_root = format!("{trimmed_home}/{DEFAULT_HOST_ROOT_REL}");
    Ok(RuntimeProbe {
        home: home.to_owned(),
        arch,
        cached_executable,
        default_root,
        root_initialized,
    })
}

/// POSIX `sh` staging step executed via
/// `wsl.exe --exec sh -c <script> -- <stage_id> <binary_name>`.
/// Streams one binary from stdin into an isolated staging directory without publishing
/// the version directory or writing `.sha256`.
pub const STAGE_BINARY_SCRIPT: &str = r#"set -eu
umask 077
stage_id="$1"
name="$2"
stage="$HOME/.maka/wsl-runtime/.staging-$stage_id"
mkdir -p "$stage"
tmp="$stage/.$name.tmp.$$"
trap 'rm -f "$tmp"' EXIT
cat > "$tmp"
chmod 700 "$tmp"
mv -f "$tmp" "$stage/$name"
trap - EXIT
"#;

/// POSIX `sh` commit step executed via
/// `wsl.exe --exec sh -c <script> -- <stage_id> <version> <sha256> <max_keep>`.
/// Verifies both required binaries exist in the staging directory, writes `.sha256`,
/// atomically publishes the version directory, and prunes older cached versions safely
/// using `cd "$base"` so spaces in `$HOME` never cause word-splitting.
pub const COMMIT_STAGE_SCRIPT: &str = r#"set -eu
umask 077
stage_id="$1"
ver="$2"
sha="$3"
max_keep="$4"
base="$HOME/.maka/wsl-runtime"
stage="$base/.staging-$stage_id"
dir="$base/$ver"
[ -x "$stage/maka" ]
[ -x "$stage/maka-python-worker" ]
printf '%s' "$sha" > "$stage/.sha256"
if [ -e "$dir" ]; then
  old="$base/.old-$stage_id"
  mv -f "$dir" "$old"
  mv -f "$stage" "$dir"
  rm -rf -- "$old"
else
  mv -f "$stage" "$dir"
fi
cd "$base"
count=0
for entry in $(ls -1dt -- * 2>/dev/null || true); do
  [ -d "$entry" ] || continue
  count=$((count + 1))
  if [ "$entry" = "$ver" ]; then
    continue
  fi
  if [ "$count" -gt "$max_keep" ]; then
    rm -rf -- "$entry"
  fi
done
printf '%s\n' "$dir/maka"
"#;

/// Best-effort cleanup of an abandoned staging directory if streaming fails mid-transfer.
pub const CLEANUP_STAGE_SCRIPT: &str = r#"set -eu
stage_id="$1"
rm -rf -- "$HOME/.maka/wsl-runtime/.staging-$stage_id"
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distro::WslArch;

    #[test]
    fn parses_probe_output_for_cached_and_uncached_states() {
        let out = "/home/alice\nx86_64\n1\n0\n";
        let probe = parse_probe_output(out, "0.3.0").unwrap();
        assert_eq!(probe.home, "/home/alice");
        assert_eq!(probe.arch, WslArch::X86_64);
        assert_eq!(
            probe.cached_executable.as_deref(),
            Some("/home/alice/.maka/wsl-runtime/0.3.0/maka")
        );
        assert_eq!(probe.default_root, "/home/alice/.maka/application/host");
        assert!(!probe.root_initialized);

        let uncached = "/home/bob\r\naarch64\r\n0\r\n1\r\n";
        let probe = parse_probe_output(uncached, "0.3.0-nightly.20261209.1").unwrap();
        assert_eq!(probe.arch, WslArch::Aarch64);
        assert_eq!(probe.cached_executable, None);
        assert!(probe.root_initialized);
    }

    #[test]
    fn validates_version_segments_stage_segments_and_sha256() {
        assert!(validate_version_segment("0.3.0-nightly.20261209.1").is_ok());
        assert!(validate_version_segment("../escape").is_err());
        assert!(validate_version_segment("0.3.0; rm -rf /").is_err());
        assert!(validate_stage_segment("maka-python-worker").is_ok());
        assert!(validate_stage_segment("../bad").is_err());
        assert!(validate_sha256(&"a".repeat(64)).is_ok());
        assert!(validate_sha256("not-a-hash").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn probe_and_atomic_stage_commit_scripts_work_with_spaces_in_home() {
        use std::process::{Command, Stdio};

        let base = std::env::temp_dir().join(format!("maka-wsl-probe-{}", uuid::Uuid::new_v4()));
        let home = base.join("alice smith");
        let root_dir = home.join(DEFAULT_HOST_ROOT_REL);
        std::fs::create_dir_all(&root_dir).unwrap();
        std::fs::write(root_dir.join(ROOT_MARKER_FILE), "{}").unwrap();

        let probe_before = Command::new("sh")
            .env("HOME", &home)
            .args(["-c", PROBE_SCRIPT, "--", "0.3.0", ROOT_MARKER_FILE, "", ""])
            .output()
            .unwrap();
        assert!(probe_before.status.success());
        let parsed =
            parse_probe_output(&String::from_utf8_lossy(&probe_before.stdout), "0.3.0").unwrap();
        assert!(parsed.root_initialized);
        assert!(parsed.cached_executable.is_none());

        // Stage both binaries and commit atomically
        let stage_id = "stage123";
        for (bin, content) in [
            ("maka", b"#!/bin/sh\necho maka\n".as_slice()),
            ("maka-python-worker", b"#!/bin/sh\necho py\n".as_slice()),
        ] {
            let mut child = Command::new("sh")
                .env("HOME", &home)
                .args(["-c", STAGE_BINARY_SCRIPT, "--", stage_id, bin])
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            use std::io::Write;
            child.stdin.take().unwrap().write_all(content).unwrap();
            assert!(child.wait().unwrap().success());
        }

        // Before commit, probe still reports uncached!
        let probe_mid = Command::new("sh")
            .env("HOME", &home)
            .args(["-c", PROBE_SCRIPT, "--", "0.3.0", ROOT_MARKER_FILE, "", ""])
            .output()
            .unwrap();
        let parsed_mid =
            parse_probe_output(&String::from_utf8_lossy(&probe_mid.stdout), "0.3.0").unwrap();
        assert!(parsed_mid.cached_executable.is_none());

        let sha = "a".repeat(64);
        let commit = Command::new("sh")
            .env("HOME", &home)
            .args([
                "-c",
                COMMIT_STAGE_SCRIPT,
                "--",
                stage_id,
                "0.3.0",
                &sha,
                "3",
            ])
            .output()
            .unwrap();
        assert!(
            commit.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&commit.stderr)
        );

        let probe_after = Command::new("sh")
            .env("HOME", &home)
            .args([
                "-c",
                PROBE_SCRIPT,
                "--",
                "0.3.0",
                ROOT_MARKER_FILE,
                "",
                &sha,
            ])
            .output()
            .unwrap();
        let parsed_after =
            parse_probe_output(&String::from_utf8_lossy(&probe_after.stdout), "0.3.0").unwrap();
        assert!(parsed_after.cached_executable.is_some());
        assert!(parsed_after.root_initialized);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn static_bootstrap_settings_serializes_matching_init_schema() {
        let settings = StaticBootstrapSettings {
            network_proxy: Some(serde_json::json!({ "mode": "direct" })),
            proxy_password: None,
            connections: Some(vec![StaticConnectionSettings {
                slug: "openai".into(),
                name: Some("OpenAI".into()),
                provider: "openai".into(),
                configuration: Some(serde_json::json!({})),
                api_key: Some("sk-test".into()),
                request_headers: None,
                enabled: Some(true),
                enabled_model_ids: vec!["gpt-5".into()],
                models: vec![serde_json::json!({ "id": "gpt-5", "thinkingLevels": ["high"] })],
                models_fetched_at: Some(1_700_000_000),
                model_overrides: None,
                request_body_overlay: None,
            }]),
            default_target: Some(DefaultTargetSettings {
                slug: "openai".into(),
                model_id: "gpt-5".into(),
            }),
            chat_defaults: None,
        };
        let value = serde_json::to_value(&settings).unwrap();
        assert_eq!(value["defaultTarget"]["slug"], "openai");
        assert_eq!(value["connections"][0]["apiKey"], "sk-test");
        assert!(value.get("proxyPassword").is_none());
    }
}
