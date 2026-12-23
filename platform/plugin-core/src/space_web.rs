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

//! Multi-file WebView Room Space asset routing (`maka-space://<spaceId>/...`),
//! strict path-traversal rejection, and MIME resolution.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        Mutex, OnceLock, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

/// Custom URL scheme served to WebView Room Space plugins.
pub const SPACE_WEB_SCHEME: &str = "maka-space";

/// Returns whether a Room Space package ID belongs to a non-built-in community plugin.
pub fn is_community_space_package(package_id: &str) -> bool {
    !package_id.starts_with("maka.")
}

/// Normalizes a relative WebView asset path and rejects any path traversal or escape attempt.
///
/// Rejects NUL bytes, backslashes, percent-encoded dot/slash/backslash sequences,
/// leading slashes/drive prefixes, `.`, and `..` segments.
pub fn normalize_space_asset_path(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("space asset path must not be empty".into());
    }
    if raw.contains('\0') || raw.contains('\\') {
        return Err("space asset path contains forbidden characters".into());
    }
    let decoded = percent_decode_strict(raw)?;
    if decoded.contains('\0') || decoded.contains('\\') {
        return Err("space asset path contains encoded forbidden characters".into());
    }
    let trimmed = decoded.strip_prefix('/').unwrap_or(&decoded);
    if trimmed.is_empty() {
        return Err("space asset path must not be empty".into());
    }
    if trimmed.starts_with('/') || trimmed.contains(':') {
        return Err("space asset path must be relative to the plugin asset root".into());
    }

    let mut parts = Vec::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(format!("illegal path segment in space asset path: {raw}"));
        }
        parts.push(segment);
    }
    if parts.is_empty() {
        return Err("space asset path must not be empty".into());
    }
    Ok(parts.join("/"))
}

/// Validates a `spaceId` host segment used in `maka-space://<spaceId>/...`.
pub fn validate_space_web_id(space_id: &str) -> Result<&str, String> {
    if space_id.is_empty()
        || space_id.len() > 128
        || space_id == "."
        || space_id == ".."
        || !space_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(format!("invalid space web identifier: {space_id}"));
    }
    Ok(space_id)
}

/// Computes the asset root prefix and relative entry path from a manifest `uiEntry`.
///
/// For example, `"web/index.html"` yields `("web/", "index.html")` and
/// `"index.html"` yields `("", "index.html")`.
pub fn split_web_entry_root(ui_entry: &str) -> Result<(String, String), String> {
    let normalized = normalize_space_asset_path(ui_entry)?;
    if let Some((dir, file)) = normalized.rsplit_once('/') {
        Ok((format!("{dir}/"), file.to_owned()))
    } else {
        Ok((String::new(), normalized))
    }
}

/// Parses `maka-space://<spaceId>/<path>` into `(space_id, normalized_relative_path)`.
///
/// Query strings and URL fragments are stripped before path validation. When
/// `<path>` is empty (for example `maka-space://chess/`), `None` is returned
/// so the caller can fall back to the space's declared entry document.
pub fn parse_space_web_url(url: &str) -> Result<(String, Option<String>), String> {
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(format!("missing URL scheme: {url}"));
    };
    if !scheme.eq_ignore_ascii_case(SPACE_WEB_SCHEME) {
        return Err(format!("unexpected URL scheme: {scheme}"));
    }
    let without_fragment = rest.split('#').next().unwrap_or(rest);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);

    let (host, path) = match without_query.split_once('/') {
        Some((h, p)) => (h, p),
        None => (without_query, ""),
    };
    let space_id = validate_space_web_id(host)?.to_owned();
    if path.is_empty() {
        return Ok((space_id, None));
    }
    let normalized = normalize_space_asset_path(path)?;
    Ok((space_id, Some(normalized)))
}

/// Returns the HTTP `Content-Type` MIME string for a WebView plugin asset path.
pub fn mime_type_for_path(path: &str) -> &'static str {
    let ext = path
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase());
    match ext.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs" | "cjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("glb") => "model/gltf-binary",
        Some("gltf") => "model/gltf+json",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("ico") => "image/x-icon",
        Some("json" | "map") => "application/json; charset=utf-8",
        Some("wgsl" | "glsl" | "txt") => "text/plain; charset=utf-8",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("mp3") => "audio/mpeg",
        Some("ogg") => "audio/ogg",
        Some("wav") => "audio/wav",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        _ => "application/octet-stream",
    }
}

/// A resolved multi-file WebView asset ready for `WebResource`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedSpaceWebAsset {
    pub path: String,
    pub mime_type: &'static str,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
struct SpaceWebBundle {
    entry_path: String,
    files: BTreeMap<String, Vec<u8>>,
}

/// In-memory content-addressed asset router backing `maka-space://<mountId>/...`.
#[derive(Default)]
pub struct SpaceWebAssetStore {
    next_mount_seq: AtomicU64,
    bundles: RwLock<HashMap<String, SpaceWebBundle>>,
}

impl SpaceWebAssetStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn allocate_mount_id(&self, space_id: &str) -> String {
        let seq = self.next_mount_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let sanitized: String = space_id
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                    ch
                } else {
                    '-'
                }
            })
            .collect();
        let trimmed = sanitized.trim_matches('-');
        let suffix = if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
            "space"
        } else {
            &trimmed[..trimmed.len().min(96)]
        };
        format!("wvm-{seq}-{suffix}")
    }

    /// Allocates a process-unique `mount_id` and registers the WebView asset bundle under it.
    pub fn register_mount(
        &self,
        space_id: &str,
        entry_path: &str,
        files: BTreeMap<String, Vec<u8>>,
    ) -> Result<String, String> {
        let mount_id = self.allocate_mount_id(space_id);
        self.register(&mount_id, entry_path, files)?;
        Ok(mount_id)
    }

    /// Registers (or replaces) a WebView space's asset bundle under an explicit `mount_id`.
    pub fn register(
        &self,
        mount_id: &str,
        entry_path: &str,
        files: BTreeMap<String, Vec<u8>>,
    ) -> Result<(), String> {
        let mount_id = validate_space_web_id(mount_id)?.to_owned();
        let normalized_entry = normalize_space_asset_path(entry_path)?;
        let mut normalized_files = BTreeMap::new();
        for (raw_path, bytes) in files {
            let norm = normalize_space_asset_path(&raw_path)?;
            normalized_files.insert(norm, bytes);
        }
        if !normalized_files.contains_key(&normalized_entry) {
            return Err(format!(
                "web space entry \"{normalized_entry}\" missing from asset bundle"
            ));
        }
        self.bundles
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                mount_id,
                SpaceWebBundle {
                    entry_path: normalized_entry,
                    files: normalized_files,
                },
            );
        Ok(())
    }

    /// Removes a WebView asset bundle by its `mount_id`.
    pub fn unregister(&self, mount_id: &str) {
        self.bundles
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(mount_id);
    }

    /// Resolves a `maka-space://<spaceId>/<path>` URL against registered assets.
    pub fn resolve_url(&self, url: &str) -> Result<ResolvedSpaceWebAsset, String> {
        let (space_id, rel_path) = parse_space_web_url(url)?;
        let bundles = self.bundles.read().unwrap_or_else(|e| e.into_inner());
        let bundle = bundles
            .get(&space_id)
            .ok_or_else(|| format!("unknown web space: {space_id}"))?;
        let target = rel_path.unwrap_or_else(|| bundle.entry_path.clone());
        let bytes = bundle
            .files
            .get(&target)
            .ok_or_else(|| format!("space asset not found: {space_id}/{target}"))?
            .clone();
        Ok(ResolvedSpaceWebAsset {
            mime_type: mime_type_for_path(&target),
            path: target,
            bytes,
        })
    }
}

/// Process-wide store used by desktop and mobile `maka-space://` URL scheme handlers.
pub fn global_space_web_assets() -> &'static SpaceWebAssetStore {
    static STORE: OnceLock<SpaceWebAssetStore> = OnceLock::new();
    STORE.get_or_init(SpaceWebAssetStore::new)
}

/// VM-owned lifecycle guard for registered WebView space mounts.
/// Unregisters every mount allocated through this scope when the VM owner drops or reloads.
pub struct SpaceWebMountScope<'a> {
    store: &'a SpaceWebAssetStore,
    mounts: Mutex<HashSet<String>>,
}

impl SpaceWebMountScope<'static> {
    pub fn global() -> Self {
        Self::new(global_space_web_assets())
    }
}

impl<'a> SpaceWebMountScope<'a> {
    pub fn new(store: &'a SpaceWebAssetStore) -> Self {
        Self {
            store,
            mounts: Mutex::new(HashSet::new()),
        }
    }

    pub fn register(
        &self,
        space_id: &str,
        entry_path: &str,
        files: BTreeMap<String, Vec<u8>>,
    ) -> Result<String, String> {
        let mount_id = self.store.register_mount(space_id, entry_path, files)?;
        self.mounts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(mount_id.clone());
        Ok(mount_id)
    }

    pub fn unregister(&self, mount_id: &str) {
        let owned = self
            .mounts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(mount_id);
        if owned {
            self.store.unregister(mount_id);
        }
    }

    pub fn clear(&self) {
        let ids: Vec<String> = self
            .mounts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .collect();
        for id in ids {
            self.store.unregister(&id);
        }
    }
}

impl Drop for SpaceWebMountScope<'_> {
    fn drop(&mut self) {
        self.clear();
    }
}

fn percent_decode_strict(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(format!("truncated percent encoding in path: {input}"));
            }
            let hi = hex_nibble(bytes[i + 1])
                .ok_or_else(|| format!("invalid percent encoding in path: {input}"))?;
            let lo = hex_nibble(bytes[i + 2])
                .ok_or_else(|| format!("invalid percent encoding in path: {input}"))?;
            let val = (hi << 4) | lo;
            // Reject percent-encoded directory separators or NUL outright.
            if matches!(val, 0 | b'/' | b'\\') {
                return Err(format!("encoded separator rejected in path: {input}"));
            }
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| format!("invalid UTF-8 in space asset path: {input}"))
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_multi_file_web_space_assets_with_correct_mimes() {
        let store = SpaceWebAssetStore::new();
        let files = BTreeMap::from([
            ("index.html".into(), b"<!doctype html><h1>ok</h1>".to_vec()),
            ("app.mjs".into(), b"export const x = 1;".to_vec()),
            ("styles/main.css".into(), b"body{}".to_vec()),
            ("bin/game.wasm".into(), vec![0x00, 0x61, 0x73, 0x6d]),
            ("models/hero.glb".into(), b"glTF".to_vec()),
            ("img/sprite.png".into(), vec![0x89, b'P', b'N', b'G']),
            ("img/icon.svg".into(), b"<svg/>".to_vec()),
        ]);
        store.register("arena-1", "index.html", files).unwrap();

        let root_doc = store.resolve_url("maka-space://arena-1/").unwrap();
        assert_eq!(root_doc.path, "index.html");
        assert_eq!(root_doc.mime_type, "text/html; charset=utf-8");

        let mjs = store
            .resolve_url("maka-space://arena-1/app.mjs?v=2#boot")
            .unwrap();
        assert_eq!(mjs.mime_type, "text/javascript; charset=utf-8");

        let css = store
            .resolve_url("maka-space://arena-1/styles/main.css")
            .unwrap();
        assert_eq!(css.mime_type, "text/css; charset=utf-8");

        let wasm = store
            .resolve_url("maka-space://arena-1/bin/game.wasm")
            .unwrap();
        assert_eq!(wasm.mime_type, "application/wasm");
        assert_eq!(wasm.bytes, vec![0x00, 0x61, 0x73, 0x6d]);

        let glb = store
            .resolve_url("maka-space://arena-1/models/hero.glb")
            .unwrap();
        assert_eq!(glb.mime_type, "model/gltf-binary");

        let png = store
            .resolve_url("maka-space://arena-1/img/sprite.png")
            .unwrap();
        assert_eq!(png.mime_type, "image/png");

        let svg = store
            .resolve_url("maka-space://arena-1/img/icon.svg")
            .unwrap();
        assert_eq!(svg.mime_type, "image/svg+xml");
    }

    #[test]
    fn rejects_all_path_traversal_and_cross_space_escapes() {
        let store = SpaceWebAssetStore::new();
        store
            .register(
                "room-a",
                "index.html",
                BTreeMap::from([("index.html".into(), b"ok".to_vec())]),
            )
            .unwrap();

        let attacks = [
            "maka-space://room-a/../etc/passwd",
            "maka-space://room-a/sub/../../etc/passwd",
            "maka-space://room-a/%2e%2e/etc/passwd",
            "maka-space://room-a/%2e%2e%2fetc/passwd",
            "maka-space://room-a/..%5csecret",
            "maka-space://room-a/a\\..\\b",
            "maka-space://room-a/index.html%00.png",
            "maka-space://room-a//etc/passwd",
            "maka-space://room-a/./index.html",
            "maka-space://../index.html",
            "maka-space://room-b/index.html",
            "https://room-a/index.html",
        ];
        for url in attacks {
            assert!(
                store.resolve_url(url).is_err(),
                "expected traversal/escape URL to be rejected: {url}"
            );
        }
    }

    #[test]
    fn two_mounts_of_same_space_id_are_isolated_by_mount_id() {
        let store = SpaceWebAssetStore::new();
        store
            .register(
                "wvm-1-arena",
                "index.html",
                BTreeMap::from([("index.html".into(), b"room-one".to_vec())]),
            )
            .unwrap();
        store
            .register(
                "wvm-2-arena",
                "index.html",
                BTreeMap::from([("index.html".into(), b"room-two".to_vec())]),
            )
            .unwrap();

        assert_eq!(
            store
                .resolve_url("maka-space://wvm-1-arena/index.html")
                .unwrap()
                .bytes,
            b"room-one"
        );
        assert_eq!(
            store
                .resolve_url("maka-space://wvm-2-arena/index.html")
                .unwrap()
                .bytes,
            b"room-two"
        );

        store.unregister("wvm-1-arena");
        assert!(
            store
                .resolve_url("maka-space://wvm-1-arena/index.html")
                .is_err()
        );
        assert_eq!(
            store
                .resolve_url("maka-space://wvm-2-arena/index.html")
                .unwrap()
                .bytes,
            b"room-two"
        );
    }

    #[test]
    fn mount_scope_allocates_unique_ids_and_unregisters_all_on_drop() {
        let store = SpaceWebAssetStore::new();
        let vm_b = SpaceWebMountScope::new(&store);
        let id_b = vm_b
            .register(
                "arena",
                "index.html",
                BTreeMap::from([("index.html".into(), b"vm-b".to_vec())]),
            )
            .unwrap();

        let id_a1;
        let id_a2;
        {
            let vm_a = SpaceWebMountScope::new(&store);
            id_a1 = vm_a
                .register(
                    "arena",
                    "index.html",
                    BTreeMap::from([("index.html".into(), b"vm-a1".to_vec())]),
                )
                .unwrap();
            id_a2 = vm_a
                .register(
                    "arena",
                    "index.html",
                    BTreeMap::from([("index.html".into(), b"vm-a2".to_vec())]),
                )
                .unwrap();

            assert_ne!(id_a1, id_b);
            assert_ne!(id_a1, id_a2);
            assert_eq!(
                store
                    .resolve_url(&format!("maka-space://{id_a1}/index.html"))
                    .unwrap()
                    .bytes,
                b"vm-a1"
            );
            // Unregistering another VM's mount id must be ignored.
            vm_a.unregister(&id_b);
            assert_eq!(
                store
                    .resolve_url(&format!("maka-space://{id_b}/index.html"))
                    .unwrap()
                    .bytes,
                b"vm-b"
            );
        }

        // Dropping vm_a (simulating Workbench VM reload/stop without JS cleanup) removes all of vm_a's mounts.
        assert!(
            store
                .resolve_url(&format!("maka-space://{id_a1}/index.html"))
                .is_err()
        );
        assert!(
            store
                .resolve_url(&format!("maka-space://{id_a2}/index.html"))
                .is_err()
        );
        // vm_b remains intact.
        assert_eq!(
            store
                .resolve_url(&format!("maka-space://{id_b}/index.html"))
                .unwrap()
                .bytes,
            b"vm-b"
        );
    }

    #[test]
    fn distinguishes_builtin_and_community_packages() {
        assert!(!is_community_space_package("maka.room.chat"));
        assert!(!is_community_space_package("maka.agent"));
        assert!(is_community_space_package("maka-room-poker"));
        assert!(is_community_space_package("community.three-arena"));
    }
}
