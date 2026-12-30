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
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn main() {
    let crate_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let repo_root = crate_dir
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("repo root");
    let web_nsh_dir = repo_root.join("products/maka/web-nsh");

    println!("cargo:rerun-if-env-changed=MAKA_JS_DEPS");
    println!("cargo:rerun-if-env-changed=MAKA_NSH_TARGET_DIR");
    println!("cargo:rerun-if-env-changed=NSH_BIN");
    println!("cargo:rerun-if-env-changed=NSH_RUNTIME");
    println!("cargo:rerun-if-env-changed=KATEX_FONTS");

    watch_path(&repo_root.join("package.json"));
    watch_path(&repo_root.join("package-lock.json"));
    watch_path(&web_nsh_dir.join("nsh.json"));
    watch_path(&web_nsh_dir.join("App.tsx"));
    watch_path(&web_nsh_dir.join("host.js"));
    watch_path(&web_nsh_dir.join("scripts/build.mjs"));
    watch_tree(&repo_root.join("products/maka/workbench/app/assets"));
    watch_path(&repo_root.join("products/maka/workbench/scripts/build-pdf-viewer.mjs"));
    watch_path(&repo_root.join("products/maka/workbench/app/viewers/pdfViewerClient.ts"));
    watch_path(&repo_root.join("products/maka/workbench/app/viewers/pdfViewer.css"));
    watch_path(&repo_root.join("third-party/nsh/Cargo.toml"));
    watch_path(&repo_root.join("third-party/nsh/Cargo.lock"));
    watch_path(&repo_root.join("third-party/nsh/crates/nsh-platform-web/Cargo.toml"));
    watch_path(&repo_root.join("third-party/nsh/crates/nsh-platform-web/build.rs"));
    watch_tree(&repo_root.join("third-party/nsh/crates/nsh-platform-web/src"));
    watch_tree(&repo_root.join("third-party/nsh/crates/nsh-platform-web/web"));
    watch_path(&repo_root.join("third-party/nsh/crates/nsh-core/Cargo.toml"));
    watch_tree(&repo_root.join("third-party/nsh/crates/nsh-core/src"));
    watch_path(&repo_root.join("third-party/nsh/crates/nsh-engine/Cargo.toml"));
    watch_tree(&repo_root.join("third-party/nsh/crates/nsh-engine/src"));
    watch_path(&repo_root.join("third-party/nsh/crates/nsh-base/Cargo.toml"));
    watch_path(&repo_root.join("third-party/nsh/crates/nsh-base/build.rs"));
    watch_tree(&repo_root.join("third-party/nsh/crates/nsh-base/src"));
    watch_katex_fonts(repo_root);
    watch_tree(&repo_root.join("third-party/nsh/crates/nsh-cli/src"));

    let dist_dir = out_dir.join("dist");
    let watch_out = out_dir.join("bundle-watch-files.txt");
    let status = Command::new("node")
        .stdin(Stdio::null())
        .arg(web_nsh_dir.join("scripts/build.mjs"))
        .arg("--outDir")
        .arg(&dist_dir)
        .arg("--watchOut")
        .arg(&watch_out)
        .current_dir(&web_nsh_dir)
        .status()
        .expect("run NSH Web build for maka-server-web");
    assert!(
        status.success(),
        "NSH Web build failed with status {status}"
    );
    if let Ok(contents) = fs::read_to_string(&watch_out) {
        for line in contents.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                println!("cargo:rerun-if-changed={trimmed}");
            }
        }
    }

    let bundle_dir = dist_dir.join("Maka");
    let asset_root = if bundle_dir.is_dir() {
        bundle_dir
    } else {
        dist_dir
    };

    let mut files = Vec::new();
    collect_files(&asset_root, &asset_root, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut generated = String::from(
        "pub const ASSETS: &[StaticAsset] = &[
",
    );
    for (route, file_path) in files {
        // Embed one canonical representation per asset: prefer the precompressed
        // .gz sidecar when smaller (served zero-copy to browsers, decompressed on
        // demand for non-gzip clients) instead of tripling binary size with raw,
        // .gz, and .br copies.
        if route.ends_with(".br") || route.ends_with(".gz") {
            continue;
        }
        let content_type = content_type_for(&file_path);
        let immutable = route != "/index.html" && !route.starts_with("/pdf-viewer/");
        let mut gz_os = file_path.as_os_str().to_os_string();
        gz_os.push(".gz");
        let gz_path = PathBuf::from(gz_os);
        let raw_len = fs::metadata(&file_path)
            .expect("stat built web asset")
            .len();
        let (embed_path, gzipped) = match fs::metadata(&gz_path) {
            Ok(meta) if meta.is_file() && meta.len() < raw_len => (gz_path, true),
            _ => (file_path, false),
        };
        let abs = embed_path
            .canonicalize()
            .expect("canonicalize built web asset");
        generated.push_str(&format!(
            "    StaticAsset {{
        path: {:?},
        content_type: {:?},
        bytes: include_bytes!({:?}),
        gzipped: {},
        immutable: {},
    }},
",
            route,
            content_type,
            abs.to_string_lossy(),
            gzipped,
            immutable,
        ));
    }
    generated.push_str(
        "];
",
    );

    let target = out_dir.join("web_assets.rs");
    let existing = fs::read_to_string(&target).ok();
    if existing.as_deref() != Some(generated.as_str()) {
        fs::write(&target, generated).expect("write generated web_assets.rs");
    }
}

fn watch_path(path: &Path) {
    println!("cargo:rerun-if-changed={}", path.display());
}

fn watch_katex_fonts(repo_root: &Path) {
    let dir = match env::var_os("KATEX_FONTS") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => repo_root.join("node_modules/katex/dist/fonts"),
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        watch_path(&dir);
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("ttf"))
        .collect();
    paths.sort();
    for path in paths {
        watch_path(&path);
    }
}

fn watch_tree(dir: &Path) {
    watch_path(dir);
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            watch_tree(&path);
        } else {
            watch_path(&path);
        }
    }
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let entries = fs::read_dir(dir).expect("read built dist directory");
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(root, &path, out);
        } else {
            let rel = path
                .strip_prefix(root)
                .expect("relative asset path")
                .to_string_lossy()
                .replace('\\', "/");
            out.push((format!("/{rel}"), path));
        }
    }
}

fn content_type_for(path: &Path) -> &'static str {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let ext = name.rsplit_once('.').map(|(_, ext)| ext);
    match ext {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("json") => "application/json; charset=utf-8",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
