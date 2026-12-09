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

use super::{require_contract, resources};
use base64::Engine as _;
use maka_app_client::Client;
use maka_capabilities::call::Attachments;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const NOTES_ENDPOINT: &str = "notes";
const STREAM_CHUNK_BYTES: usize = 2 * 1024 * 1024;

fn extract_mutation_value(reply: Value) -> Result<Value, String> {
    let receipt = reply
        .get("receipt")
        .and_then(Value::as_object)
        .ok_or_else(|| "Missing settings mutation receipt".to_owned())?;
    match receipt.get("kind").and_then(Value::as_str) {
        Some("unavailable") => Err(receipt
            .get("diagnostic")
            .and_then(Value::as_str)
            .unwrap_or("Settings mutation unavailable")
            .to_owned()),
        Some("recorded") => {
            let outcome = receipt
                .get("outcome")
                .and_then(Value::as_object)
                .ok_or_else(|| "Missing mutation outcome".to_owned())?;
            if outcome.get("kind").and_then(Value::as_str) != Some("returned") {
                return Err("Settings mutation did not return a result".into());
            }
            let result = outcome
                .get("result")
                .and_then(Value::as_object)
                .ok_or_else(|| "Invalid mutation result".to_owned())?;
            match result.get("kind").and_then(Value::as_str) {
                Some("success") => Ok(result.get("value").cloned().unwrap_or(Value::Null)),
                Some("failure") => Err(result
                    .get("diagnostic")
                    .and_then(Value::as_str)
                    .unwrap_or("Notes mutation failed")
                    .to_owned()),
                _ => Err("Invalid mutation result kind".into()),
            }
        }
        _ => Err("Invalid settings receipt kind".into()),
    }
}

async fn notes_mutation(
    client: &Client,
    method: &str,
    input: Value,
    attachments: Attachments,
) -> Result<Value, String> {
    require_contract(
        NOTES_ENDPOINT,
        method,
        &client.describe(NOTES_ENDPOINT).await?.contract,
    )?;
    let mutation = client
        .settings_mutation(Uuid::new_v4(), NOTES_ENDPOINT, method, input, attachments)
        .await?;
    mutation.prepare().await?;
    let reply = mutation.confirm().await?;
    let encoded = serde_json::to_value(reply).map_err(|e| e.to_string())?;
    extract_mutation_value(encoded)
}

fn mime_for_path(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "svg" => Some("image/svg+xml"),
        "avif" => Some("image/avif"),
        "bmp" => Some("image/bmp"),
        "mp4" | "m4v" => Some("video/mp4"),
        "mov" => Some("video/quicktime"),
        "webm" => Some("video/webm"),
        "ogv" => Some("video/ogg"),
        "mkv" => Some("video/x-matroska"),
        "mp3" => Some("audio/mpeg"),
        "wav" => Some("audio/wav"),
        "pdf" => Some("application/pdf"),
        _ => None,
    }
}

fn validate_asset_id(id: &str) -> Result<(), String> {
    let Some((stem, ext)) = id.split_once('.') else {
        return Err(format!("Invalid note asset id: {id}"));
    };
    if stem.len() != 64
        || !stem.bytes().all(|b| b.is_ascii_hexdigit())
        || ext.is_empty()
        || ext.len() > 12
        || !ext.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err(format!("Invalid note asset id: {id}"));
    }
    Ok(())
}

fn file_url_for_path(path: &Path) -> String {
    url::Url::from_file_path(path)
        .map(String::from)
        .unwrap_or_else(|()| file_url_for_raw_path(&path.to_string_lossy()))
}

fn file_url_for_raw_path(raw: &str) -> String {
    let (prefix, path_part) = if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if rest
            .get(..4)
            .is_some_and(|head| head.eq_ignore_ascii_case(r"UNC\"))
        {
            ("file://", rest[4..].replace('\\', "/"))
        } else {
            ("file:///", rest.replace('\\', "/"))
        }
    } else if let Some(rest) = raw.strip_prefix(r"\\") {
        ("file://", rest.replace('\\', "/"))
    } else {
        let normalized = raw.replace('\\', "/");
        if normalized.starts_with('/') {
            ("file://", normalized)
        } else {
            ("file:///", normalized)
        }
    };

    let mut encoded = String::with_capacity(prefix.len() + path_part.len() + 16);
    encoded.push_str(prefix);
    for byte in path_part.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => {
                encoded.push(*byte as char);
            }
            b => {
                encoded.push('%');
                let hex_chars = b"0123456789ABCDEF";
                encoded.push(hex_chars[(b >> 4) as usize] as char);
                encoded.push(hex_chars[(b & 0x0f) as usize] as char);
            }
        }
    }
    encoded
}

/// Stream a local file from the client machine directly into the target Host's
/// Notes asset store using out-of-band binary chunks (works for local & remote Hosts).
pub(super) async fn upload_local_note_asset(
    client: &Client,
    raw_path: String,
) -> Result<Value, String> {
    let (file, mime, filename, total_len) = tokio::task::spawn_blocking(move || {
        let resolved = crate::attachment_paths::resolve(&[raw_path])?
            .into_iter()
            .next()
            .ok_or_else(|| "No local file selected".to_owned())?;
        let meta = fs::metadata(&resolved).map_err(|e| format!("Read file metadata: {e}"))?;
        if !meta.is_file() {
            return Err("Dropped item is not a file".into());
        }
        let len = meta.len();
        if len == 0 {
            return Err("Dropped file is empty".into());
        }
        let mime = mime_for_path(&resolved).unwrap_or("application/octet-stream");
        let filename = resolved
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned);
        let file = fs::File::open(&resolved).map_err(|e| format!("Open local file: {e}"))?;
        Ok::<_, String>((file, mime.to_owned(), filename, len))
    })
    .await
    .map_err(|_| "Local file open task failed".to_owned())??;

    let started = notes_mutation(
        client,
        "beginAssetUpload",
        json!({ "mimeType": mime, "filename": filename }),
        Attachments::new(),
    )
    .await?;
    let upload_id = started
        .get("uploadId")
        .and_then(Value::as_str)
        .ok_or_else(|| "Missing uploadId from beginAssetUpload".to_owned())?
        .to_owned();
    let max_chunk = started
        .get("maxChunkBytes")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).min(STREAM_CHUNK_BYTES))
        .unwrap_or(STREAM_CHUNK_BYTES)
        .max(64 * 1024);

    let cache_setup: Option<(PathBuf, PathBuf, fs::File)> = match cache_dir() {
        Ok(dir) => {
            let tmp_path = dir.join(format!(".up-{}.tmp", Uuid::now_v7().simple()));
            let dir_for_create = dir.clone();
            let tmp_for_create = tmp_path.clone();
            tokio::task::spawn_blocking(move || {
                ensure_private_dir(&dir_for_create)?;
                create_private_file(&tmp_for_create)
            })
            .await
            .ok()
            .and_then(Result::ok)
            .map(|f| (dir, tmp_path, f))
        }
        Err(_) => None,
    };
    let (cache_root, mut cache_tmp_path, mut cache_file) = match cache_setup {
        Some((dir, tmp, f)) => (Some(dir), Some(tmp), Some(f)),
        None => (None, None, None),
    };

    let mut file = Some(file);
    let mut offset = 0u64;
    let stream_res: Result<Value, String> = async {
        while offset < total_len {
            let mut handle = file
                .take()
                .ok_or_else(|| "Upload file handle lost".to_owned())?;
            let mut cache_handle = cache_file.take();
            let to_read = ((total_len - offset) as usize).min(max_chunk);
            let (handle, cache_handle, chunk) = tokio::task::spawn_blocking(move || {
                let mut buf = vec![0u8; to_read];
                let mut filled = 0usize;
                while filled < to_read {
                    let n = handle
                        .read(&mut buf[filled..])
                        .map_err(|e| format!("Read local file chunk: {e}"))?;
                    if n == 0 {
                        break;
                    }
                    filled += n;
                }
                buf.truncate(filled);
                if !buf.is_empty()
                    && let Some(ref mut cached) = cache_handle
                    && cached.write_all(&buf).is_err()
                {
                    cache_handle = None;
                }
                Ok::<_, String>((handle, cache_handle, buf))
            })
            .await
            .map_err(|_| "Local chunk read task failed".to_owned())??;
            file = Some(handle);
            cache_file = cache_handle;
            if chunk.is_empty() {
                break;
            }
            let chunk_len = chunk.len() as u64;
            notes_mutation(
                client,
                "appendAssetChunk",
                json!({ "uploadId": upload_id, "offset": offset }),
                resources::binary("chunk", chunk),
            )
            .await?;
            offset = offset.saturating_add(chunk_len);
        }
        if offset != total_len {
            return Err(format!(
                "Source file changed during upload: expected {total_len} bytes, read {offset}"
            ));
        }
        notes_mutation(
            client,
            "finishAssetUpload",
            json!({ "uploadId": upload_id }),
            Attachments::new(),
        )
        .await
    }
    .await;

    match stream_res {
        Ok(mut finished) => {
            let cached_url = match (
                cache_root,
                cache_tmp_path.take(),
                cache_file.take(),
                finished
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            ) {
                (Some(dir), Some(tmp_path), Some(handle), Some(id))
                    if validate_asset_id(&id).is_ok() =>
                {
                    let final_path = dir.join(&id);
                    let final_for_url = final_path.clone();
                    let committed = tokio::task::spawn_blocking(move || {
                        commit_cached_file(handle, &tmp_path, &final_path)
                    })
                    .await
                    .ok()
                    .and_then(Result::ok);
                    committed.map(|()| file_url_for_path(&final_for_url))
                }
                (_, tmp_path, handle, _) => {
                    drop(handle);
                    if let Some(path) = tmp_path {
                        let _ = fs::remove_file(path);
                    }
                    None
                }
            };
            if let Some(obj) = finished.as_object_mut() {
                match cached_url {
                    Some(url) => {
                        obj.insert("playbackUrl".to_owned(), Value::String(url));
                    }
                    None => {
                        obj.remove("playbackUrl");
                    }
                }
            }
            Ok(finished)
        }
        Err(err) => {
            drop(cache_file);
            if let Some(path) = cache_tmp_path.take() {
                let _ = fs::remove_file(path);
            }
            let _ = notes_mutation(
                client,
                "abortAssetUpload",
                json!({ "uploadId": upload_id }),
                Attachments::new(),
            )
            .await;
            Err(err)
        }
    }
}

fn commit_cached_file(handle: fs::File, tmp_path: &Path, final_path: &Path) -> Result<(), String> {
    if let Err(err) = handle.sync_all() {
        drop(handle);
        let _ = fs::remove_file(tmp_path);
        return Err(format!("Sync cached asset: {err}"));
    }
    drop(handle);
    if final_path.is_file() {
        let _ = fs::remove_file(tmp_path);
        return Ok(());
    }
    match fs::rename(tmp_path, final_path) {
        Ok(()) => Ok(()),
        Err(_) if final_path.is_file() => {
            let _ = fs::remove_file(tmp_path);
            Ok(())
        }
        Err(err) => {
            let _ = fs::remove_file(tmp_path);
            Err(format!("Commit cached asset: {err}"))
        }
    }
}

pub(crate) fn cache_dir() -> Result<PathBuf, String> {
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(home).join("Library/Caches/maka/note-assets"));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(xdg).join("maka/note-assets"));
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(home).join(".cache/maka/note-assets"));
        }
    }
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(local).join("maka").join("note-assets"));
    }
    Err("User cache directory unavailable".into())
}

fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder
            .create(dir)
            .map_err(|e| format!("Create asset cache dir: {e}"))?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("Secure asset cache dir: {e}"))?;
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir).map_err(|e| format!("Create asset cache dir: {e}"))?;
    }
    Ok(())
}

fn create_private_file(path: &Path) -> Result<fs::File, String> {
    let mut opts = fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    opts.open(path)
        .map_err(|e| format!("Create cached asset temp file: {e}"))
}

/// Stream a content-addressed Note asset from any Host (local or remote) into
/// a local user-private immutable cache file and return its native `file://` URL for media playback.
pub(super) async fn materialize_note_asset(
    client: &Client,
    raw_id: String,
) -> Result<String, String> {
    let clean = raw_id
        .trim()
        .strip_prefix("note-asset://")
        .unwrap_or(raw_id.trim())
        .to_owned();
    validate_asset_id(&clean)?;

    let dir = cache_dir()?;
    let final_path = dir.join(&clean);
    if fs::metadata(&final_path).is_ok_and(|m| m.is_file() && m.len() > 0) {
        return Ok(file_url_for_path(&final_path));
    }

    require_contract(
        NOTES_ENDPOINT,
        "readAssetChunk",
        &client.describe(NOTES_ENDPOINT).await?.contract,
    )?;

    let tmp_path = dir.join(format!(".dl-{}.tmp", Uuid::now_v7().simple()));
    let tmp_for_create = tmp_path.clone();
    let dir_for_create = dir.clone();
    let mut file = Some(
        tokio::task::spawn_blocking(move || {
            ensure_private_dir(&dir_for_create)?;
            create_private_file(&tmp_for_create)
        })
        .await
        .map_err(|_| "Asset cache init task failed".to_owned())??,
    );

    let mut offset = 0u64;
    let download_res: Result<(), String> = async {
        loop {
            let chunk_val = client
                .query(
                    NOTES_ENDPOINT,
                    "readAssetChunk",
                    json!({
                        "id": clean,
                        "offset": offset,
                        "length": STREAM_CHUNK_BYTES,
                    }),
                )
                .await?;
            let data_b64 = chunk_val
                .get("dataBase64")
                .and_then(Value::as_str)
                .ok_or_else(|| "Invalid readAssetChunk response".to_owned())?;
            let eof = chunk_val
                .get("eof")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data_b64)
                .map_err(|e| format!("Decode asset chunk: {e}"))?;
            let len = bytes.len() as u64;
            if len > 0 {
                let mut handle = file
                    .take()
                    .ok_or_else(|| "Cache file handle lost".to_owned())?;
                let handle = tokio::task::spawn_blocking(move || {
                    handle
                        .write_all(&bytes)
                        .map_err(|e| format!("Write cached asset chunk: {e}"))?;
                    Ok::<_, String>(handle)
                })
                .await
                .map_err(|_| "Asset cache write task failed".to_owned())??;
                file = Some(handle);
                offset = offset.saturating_add(len);
            }
            if eof || len == 0 {
                break;
            }
        }
        let handle = file
            .take()
            .ok_or_else(|| "Cache file handle lost".to_owned())?;
        let tmp_finish = tmp_path.clone();
        let final_finish = final_path.clone();
        tokio::task::spawn_blocking(move || commit_cached_file(handle, &tmp_finish, &final_finish))
            .await
            .map_err(|_| "Asset cache commit task failed".to_owned())??;
        Ok(())
    }
    .await;

    if let Err(err) = download_res {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(file_url_for_path(&final_path))
}

fn find_headless_browser() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "macos")]
    {
        for p in [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        ] {
            candidates.push(PathBuf::from(p));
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
        ] {
            candidates.push(PathBuf::from(p));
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
            }
        }
    }
    candidates.into_iter().find(|path| path.is_file())
}

struct TempFileGuard(Option<PathBuf>);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

fn sweep_stale_export_previews(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let cutoff = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(60 * 60))
        .unwrap_or(std::time::UNIX_EPOCH);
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

fn sanitize_export_stem(raw: &str) -> String {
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
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "note".to_owned()
    } else {
        trimmed.chars().take(80).collect()
    }
}

/// Export a compiled self-contained Note HTML document as either `.html` or `.pdf`
/// using the native OS Save dialog.
pub(super) async fn export_note_document(
    format: String,
    suggested_title: String,
    html: String,
) -> Result<Value, String> {
    use nsh_core::file_dialog::{FileFilter, SaveDialog};

    let stem = sanitize_export_stem(&suggested_title);
    let is_pdf = format.eq_ignore_ascii_case("pdf");
    let ext = if is_pdf { "pdf" } else { "html" };
    let filter_name = if is_pdf {
        "PDF Document"
    } else {
        "HTML Document"
    };

    let chosen = nsh_core::element::pick_save_path(
        SaveDialog::new()
            .file_name(format!("{stem}.{ext}"))
            .filter(FileFilter::new(filter_name, [ext])),
    )
    .await?;

    let Some(target_path) = chosen else {
        return Ok(json!({ "saved": false }));
    };

    if !is_pdf {
        let out_path = target_path.clone();
        tokio::task::spawn_blocking(move || {
            fs::write(&out_path, html.as_bytes()).map_err(|e| format!("Write HTML export: {e}"))
        })
        .await
        .map_err(|_| "HTML export task failed".to_owned())??;
        return Ok(json!({
            "saved": true,
            "path": target_path.to_string_lossy(),
            "mode": "html",
        }));
    }

    let browser = find_headless_browser();
    let export_dir = cache_dir()?.join("exports");
    let tmp_html = export_dir.join(format!("maka-export-{}.html", Uuid::now_v7().simple()));
    let tmp_write = tmp_html.clone();
    let export_dir_write = export_dir.clone();
    tokio::task::spawn_blocking(move || {
        ensure_private_dir(&export_dir_write)?;
        sweep_stale_export_previews(&export_dir_write);
        let mut f = create_private_file(&tmp_write)?;
        f.write_all(html.as_bytes())
            .map_err(|e| format!("Write temporary HTML: {e}"))
    })
    .await
    .map_err(|_| "Prepare PDF export failed".to_owned())??;

    if let Some(chrome) = browser {
        let _cleanup = TempFileGuard(Some(tmp_html.clone()));
        let pdf_arg = format!("--print-to-pdf={}", target_path.to_string_lossy());
        let url_arg = file_url_for_path(&tmp_html);
        let status = tokio::process::Command::new(&chrome)
            .args([
                "--headless=new",
                "--disable-gpu",
                "--no-pdf-header-footer",
                &pdf_arg,
                &url_arg,
            ])
            .status()
            .await
            .map_err(|e| format!("Run headless PDF renderer: {e}"))?;
        if !status.success() {
            return Err("PDF rendering failed".into());
        }
        return Ok(json!({
            "saved": true,
            "path": target_path.to_string_lossy(),
            "mode": "pdf",
        }));
    }

    // Fallback when no headless Chromium/Edge binary is installed: open print-ready HTML in default browser.
    if let Err(err) = open::that(&tmp_html) {
        let _ = fs::remove_file(&tmp_html);
        return Err(format!("Open print preview in browser: {err}"));
    }
    Ok(json!({
        "saved": false,
        "openedPrintPreview": true,
        "path": tmp_html.to_string_lossy(),
        "mode": "browser_print",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_url_normalizes_windows_verbatim_unc_and_unix_paths() {
        assert_eq!(
            file_url_for_raw_path(r"\\?\C:\Users\m4n5t\AppData\Local\maka\note-assets\clip 1.mp4"),
            "file:///C:/Users/m4n5t/AppData/Local/maka/note-assets/clip%201.mp4"
        );
        assert_eq!(
            file_url_for_raw_path(r"\\?\UNC\server\share\notes\clip #2.mp4"),
            "file://server/share/notes/clip%20%232.mp4"
        );
        assert_eq!(
            file_url_for_path(Path::new("/tmp/maka/note assets/demo.mp4")),
            "file:///tmp/maka/note%20assets/demo.mp4"
        );
    }
}
