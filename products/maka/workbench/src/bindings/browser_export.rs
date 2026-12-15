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

use regex::Regex;
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::LazyLock,
    time::Duration,
};
use tokio::io::AsyncReadExt as _;

const MAX_CAPTURED_STDOUT_BYTES: usize = 8 * 1024 * 1024;
const MAX_CAPTURED_STDERR_BYTES: usize = 64 * 1024;

static META_CSP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?is)<meta\b[^>]*\bhttp-equiv\s*=\s*(?:"content-security-policy"|'content-security-policy'|content-security-policy)[^>]*>"#,
    )
    .expect("valid CSP meta regex")
});

static HEAD_OPEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<head\b[^>]*>").expect("valid head regex"));

pub(super) fn file_url_for_path(path: &Path) -> Result<String, String> {
    url::Url::from_file_path(path)
        .map(String::from)
        .map_err(|()| format!("Invalid local file URL path: {}", path.display()))
}

pub(super) fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder
            .create(dir)
            .map_err(|e| format!("Create export directory: {e}"))?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("Secure export directory: {e}"))?;
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir).map_err(|e| format!("Create export directory: {e}"))?;
    }
    Ok(())
}

pub(super) fn create_private_file(path: &Path) -> Result<fs::File, String> {
    let mut opts = fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    opts.open(path)
        .map_err(|e| format!("Create private temp file: {e}"))
}

fn remove_dir_all_with_retry(path: &Path) {
    // Windows Chromium child processes can briefly retain handles on profile files after exit.
    const BACKOFF_MS: [u64; 3] = [25, 50, 100];
    for delay in BACKOFF_MS {
        if fs::remove_dir_all(path).is_ok() || !path.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(delay));
    }
    let _ = fs::remove_dir_all(path);
}

pub(super) struct TempFileGuard(Option<PathBuf>);

impl TempFileGuard {
    pub(super) fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let Some(path) = self.0.take() else {
            return;
        };
        let cleanup = move || {
            let _ = fs::remove_file(path);
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(cleanup);
        } else {
            cleanup();
        }
    }
}

pub(super) struct TempDirGuard(Option<PathBuf>);

impl TempDirGuard {
    pub(super) fn create_private(path: PathBuf) -> Result<Self, String> {
        ensure_private_dir(&path)?;
        Ok(Self(Some(path)))
    }

    pub(super) async fn remove(mut self) {
        let Some(path) = self.0.take() else {
            return;
        };
        let _ = tokio::task::spawn_blocking(move || remove_dir_all_with_retry(&path)).await;
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let Some(path) = self.0.take() else {
            return;
        };
        let cleanup = move || remove_dir_all_with_retry(&path);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(cleanup);
        } else {
            cleanup();
        }
    }
}

pub(super) fn sweep_stale_export_previews(dir: &Path) {
    let cutoff = std::time::SystemTime::now()
        .checked_sub(Duration::from_secs(60 * 60))
        .unwrap_or(std::time::UNIX_EPOCH);
    sweep_stale_export_previews_before(dir, cutoff);
}

pub(super) fn sweep_stale_export_previews_before(dir: &Path, cutoff: std::time::SystemTime) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("html") {
            continue;
        }
        if let Ok(meta) = fs::metadata(&path)
            && meta.is_file()
            && meta.modified().is_ok_and(|m| m < cutoff)
        {
            let _ = fs::remove_file(&path);
        }
    }
}

fn is_windows_reserved_device_name(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    let base = upper.split('.').next().unwrap_or("");
    matches!(
        base,
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub(super) fn sanitize_export_stem(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c == '/'
                || c == '\\'
                || c == ':'
                || c == '*'
                || c == '?'
                || c == '"'
                || c == '<'
                || c == '>'
                || c == '|'
                || c.is_control()
            {
                '-'
            } else {
                c
            }
        })
        .collect();
    let collapsed: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated: String = collapsed
        .trim()
        .trim_matches('.')
        .chars()
        .take(80)
        .collect();
    // Re-trim after truncation so Windows file creation never sees trailing spaces or dots.
    let final_stem = truncated.trim().trim_matches('.');
    if final_stem.is_empty() || is_windows_reserved_device_name(final_stem) {
        fallback.to_owned()
    } else {
        final_stem.to_owned()
    }
}

pub(super) fn enforce_export_html_csp(
    raw_html: &str,
    extra_directives: &str,
) -> Result<String, String> {
    let stripped = META_CSP_RE.replace_all(raw_html, "");
    let Some(head_match) = HEAD_OPEN_RE.find(&stripped) else {
        return Err("Export HTML is missing a <head> element".to_owned());
    };
    let meta = format!(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none';{extra_directives} style-src 'unsafe-inline'; img-src data:;\" />"
    );
    let insert_at = head_match.end();
    let mut out = String::with_capacity(stripped.len() + meta.len() + 1);
    out.push_str(&stripped[..insert_at]);
    out.push_str(&meta);
    out.push_str(&stripped[insert_at..]);
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HeadlessNetworkPolicy {
    Isolated,
    Standard,
}

pub(super) fn headless_browser_args(
    profile_dir: &Path,
    network: HeadlessNetworkPolicy,
) -> Vec<OsString> {
    let mut profile_arg = OsString::from("--user-data-dir=");
    profile_arg.push(profile_dir.as_os_str());
    let mut args = vec![
        OsString::from("--headless=new"),
        OsString::from("--disable-gpu"),
        OsString::from("--no-first-run"),
        OsString::from("--no-default-browser-check"),
        OsString::from("--disable-extensions"),
        OsString::from("--disable-background-networking"),
        OsString::from("--hide-scrollbars"),
    ];
    if network == HeadlessNetworkPolicy::Isolated {
        // Fail-closed process-level network isolation so untrusted HTML cannot reach remote or loopback hosts.
        args.push(OsString::from("--host-resolver-rules=MAP * ~NOTFOUND"));
        args.push(OsString::from("--proxy-server=http://127.0.0.1:0"));
        args.push(OsString::from("--proxy-bypass-list=<-loopback>"));
    }
    args.push(profile_arg);
    args
}

fn find_first_existing(candidates: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    candidates.into_iter().find(|path| path.is_file())
}

pub(super) fn find_headless_browser() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "macos")]
    {
        let app_paths = [
            "Google Chrome.app/Contents/MacOS/Google Chrome",
            "Chromium.app/Contents/MacOS/Chromium",
            "Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "Brave Browser.app/Contents/MacOS/Brave Browser",
        ];
        for rel in app_paths {
            candidates.push(PathBuf::from("/Applications").join(rel));
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            let user_apps = PathBuf::from(home).join("Applications");
            for rel in app_paths {
                candidates.push(user_apps.join(rel));
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        for p in [
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/bin/microsoft-edge",
            "/usr/bin/brave-browser",
            "/snap/bin/chromium",
        ] {
            candidates.push(PathBuf::from(p));
        }
        if let Some(path_env) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_env) {
                for bin in [
                    "google-chrome",
                    "google-chrome-stable",
                    "chromium",
                    "chromium-browser",
                    "microsoft-edge",
                    "brave-browser",
                ] {
                    candidates.push(dir.join(bin));
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        for env_key in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Some(root) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
                let base = PathBuf::from(root);
                candidates.push(
                    base.join("Google")
                        .join("Chrome")
                        .join("Application")
                        .join("chrome.exe"),
                );
                candidates.push(
                    base.join("Microsoft")
                        .join("Edge")
                        .join("Application")
                        .join("msedge.exe"),
                );
                candidates.push(
                    base.join("BraveSoftware")
                        .join("Brave-Browser")
                        .join("Application")
                        .join("brave.exe"),
                );
            }
        }
    }
    find_first_existing(candidates)
}

pub(super) struct HeadlessOutput {
    pub(super) status: std::process::ExitStatus,
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
}

async fn read_bounded<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        if buf.len() < limit {
            let take = (limit - buf.len()).min(n);
            buf.extend_from_slice(&chunk[..take]);
        }
    }
    Ok(buf)
}

pub(super) async fn run_headless_command(
    browser: &Path,
    args: &[OsString],
    timeout: Duration,
    capture_stdout: bool,
    label: &str,
) -> Result<HeadlessOutput, String> {
    let mut cmd = tokio::process::Command::new(browser);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(if capture_stdout {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    // Suppress transient console window flashes when launching headless Chromium on Windows.
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().map_err(|e| format!("Start {label}: {e}"))?;
    let stdout_handle = child.stdout.take();
    let stderr_handle = child.stderr.take();

    let run_future = async {
        let out_fut = async move {
            match stdout_handle {
                Some(r) => read_bounded(r, MAX_CAPTURED_STDOUT_BYTES)
                    .await
                    .unwrap_or_default(),
                None => Vec::new(),
            }
        };
        let err_fut = async move {
            match stderr_handle {
                Some(r) => read_bounded(r, MAX_CAPTURED_STDERR_BYTES)
                    .await
                    .unwrap_or_default(),
                None => Vec::new(),
            }
        };
        let (status, stdout, stderr) = tokio::join!(child.wait(), out_fut, err_fut);
        let status = status.map_err(|e| format!("Wait for {label}: {e}"))?;
        Ok::<_, String>(HeadlessOutput {
            status,
            stdout,
            stderr,
        })
    };

    match tokio::time::timeout(timeout, run_future).await {
        Ok(result) => result,
        Err(_) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            Err(format!("{label} timed out after {}s", timeout.as_secs()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn sanitize_export_stem_strips_illegal_chars_reserved_names_and_post_truncation_dots() {
        assert_eq!(
            sanitize_export_stem("  Hello / World: *?  ", "msg"),
            "Hello - World- --"
        );
        assert_eq!(sanitize_export_stem("...", "maka-message"), "maka-message");
        assert_eq!(sanitize_export_stem("   ", "maka-message"), "maka-message");
        assert_eq!(sanitize_export_stem("CON", "maka-message"), "maka-message");
        assert_eq!(
            sanitize_export_stem("nul.txt", "maka-message"),
            "maka-message"
        );
        assert_eq!(sanitize_export_stem("com1", "maka-message"), "maka-message");
        assert_eq!(
            sanitize_export_stem("会议纪要 2026", "maka-message"),
            "会议纪要 2026"
        );

        let long_title = "测".repeat(120);
        let truncated = sanitize_export_stem(&long_title, "maka-message");
        assert_eq!(truncated.chars().count(), 80);

        let boundary_dot = format!("{}.tail", "a".repeat(79));
        let cleaned_dot = sanitize_export_stem(&boundary_dot, "maka-message");
        assert!(!cleaned_dot.ends_with('.'));
        assert_eq!(cleaned_dot.len(), 79);

        let boundary_space = format!("{} tail", "b".repeat(79));
        let cleaned_space = sanitize_export_stem(&boundary_space, "maka-message");
        assert!(!cleaned_space.ends_with(' '));
        assert_eq!(cleaned_space.len(), 79);
    }

    #[test]
    fn headless_browser_args_applies_network_isolation_only_when_requested() {
        let profile = PathBuf::from("/tmp/maka-profile");
        let isolated: Vec<String> =
            headless_browser_args(&profile, HeadlessNetworkPolicy::Isolated)
                .into_iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect();
        assert!(
            isolated
                .iter()
                .any(|a| a == "--host-resolver-rules=MAP * ~NOTFOUND")
        );
        assert!(
            isolated
                .iter()
                .any(|a| a == "--proxy-server=http://127.0.0.1:0")
        );
        assert!(
            isolated
                .iter()
                .any(|a| a == "--proxy-bypass-list=<-loopback>")
        );

        let standard: Vec<String> =
            headless_browser_args(&profile, HeadlessNetworkPolicy::Standard)
                .into_iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect();
        assert!(
            !standard
                .iter()
                .any(|a| a.starts_with("--host-resolver-rules="))
        );
        assert!(!standard.iter().any(|a| a.starts_with("--proxy-server=")));
        assert!(
            !standard
                .iter()
                .any(|a| a.starts_with("--proxy-bypass-list="))
        );
    }

    #[test]
    fn enforce_export_html_csp_replaces_untrusted_csp_and_fails_closed_without_head() {
        let untrusted = r#"<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="default-src * 'unsafe-inline'" /></head><body>hi</body></html>"#;
        let hardened = enforce_export_html_csp(untrusted, "").expect("hardened html");
        assert!(!hardened.contains("default-src *"));
        assert!(hardened.contains(
            r#"<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:;" />"#
        ));
        assert!(enforce_export_html_csp("<html><body>no head</body></html>", "").is_err());
    }

    #[test]
    fn temp_dir_guard_removes_directory_and_nested_files_on_drop() {
        let dir = std::env::temp_dir().join(format!(
            "maka-browser-export-guard-{}",
            Uuid::now_v7().simple()
        ));
        {
            let _guard = TempDirGuard::create_private(dir.clone()).expect("create temp dir");
            let nested = dir.join("sub");
            fs::create_dir_all(&nested).unwrap();
            fs::write(nested.join("card.html"), b"<html></html>").unwrap();
            assert!(dir.exists());
        }
        assert!(!dir.exists());
    }

    #[tokio::test]
    async fn temp_dir_guard_async_remove_cleans_up_immediately() {
        let dir = std::env::temp_dir().join(format!(
            "maka-browser-export-async-guard-{}",
            Uuid::now_v7().simple()
        ));
        let guard = TempDirGuard::create_private(dir.clone()).expect("create temp dir");
        fs::write(dir.join("probe.txt"), b"ok").unwrap();
        assert!(dir.exists());
        guard.remove().await;
        assert!(!dir.exists());
    }

    #[tokio::test]
    async fn run_headless_command_kills_and_reaps_timed_out_child() {
        #[cfg(unix)]
        let (bin, args) = (PathBuf::from("/bin/sleep"), vec![OsString::from("10")]);
        #[cfg(windows)]
        let (bin, args) = (
            PathBuf::from("cmd"),
            vec![
                OsString::from("/C"),
                OsString::from("ping -n 10 127.0.0.1 >nul"),
            ],
        );

        let started = std::time::Instant::now();
        let err = run_headless_command(
            &bin,
            &args,
            Duration::from_millis(150),
            false,
            "timeout probe",
        )
        .await
        .err()
        .expect("slow child should time out");
        assert!(err.contains("timed out"), "unexpected error: {err}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "timed-out child was not killed promptly"
        );
    }
}
