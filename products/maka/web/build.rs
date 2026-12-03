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

    println!("cargo:rerun-if-env-changed=MAKA_JS_DEPS");
    let deps_root = env::var_os("MAKA_JS_DEPS")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo_root.to_owned());

    watch_path(&repo_root.join("package.json"));
    watch_path(&repo_root.join("package-lock.json"));
    watch_path(&deps_root.join("node_modules/.package-lock.json"));
    watch_path(&crate_dir.join("index.html"));
    watch_path(&crate_dir.join("package.json"));
    watch_path(&crate_dir.join("tsconfig.json"));
    watch_path(&crate_dir.join("vite.config.ts"));
    watch_path(&crate_dir.join("scripts/build.mjs"));
    watch_tree(&crate_dir.join("src"));
    watch_tree(&crate_dir.join("locales"));
    watch_path(&repo_root.join("plugins/shared/makaServer.ts"));
    watch_path(&repo_root.join("packages/plugin-sdk/src/i18n.ts"));

    let vite_bin = deps_root.join("node_modules/vite/bin/vite.js");
    assert!(
        vite_bin.exists(),
        "missing {}; run `npm install` at the repository root (or set MAKA_JS_DEPS)",
        vite_bin.display()
    );

    let dist_dir = out_dir.join("dist");
    let status = Command::new("node")
        .stdin(Stdio::null())
        .arg(crate_dir.join("scripts/build.mjs"))
        .arg("--outDir")
        .arg(&dist_dir)
        .current_dir(&crate_dir)
        .status()
        .expect("run web build for maka-server-web");
    assert!(status.success(), "web build failed with status {status}");

    let mut files = Vec::new();
    collect_files(&dist_dir, &dist_dir, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut generated = String::from(
        "pub const ASSETS: &[StaticAsset] = &[
",
    );
    for (route, file_path) in files {
        let content_type = content_type_for(&file_path);
        let immutable = route.starts_with("/assets/");
        let abs = file_path
            .canonicalize()
            .expect("canonicalize built web asset");
        generated.push_str(&format!(
            "    StaticAsset {{
        path: {:?},
        content_type: {:?},
        bytes: include_bytes!({:?}),
        immutable: {},
    }},
",
            route,
            content_type,
            abs.to_string_lossy(),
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
    match path.extension().and_then(|ext| ext.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("json") => "application/json; charset=utf-8",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
