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

//! Packs external KaTeX math fonts into `OUT_DIR/katex.pack.zst` when the
//! `math` feature is enabled on non-wasm targets.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const KATEX_FONT_NAMES: [&str; 19] = [
    "AMS-Regular",
    "Caligraphic-Regular",
    "Fraktur-Regular",
    "Fraktur-Bold",
    "Main-Bold",
    "Main-BoldItalic",
    "Main-Italic",
    "Main-Regular",
    "Math-BoldItalic",
    "Math-Italic",
    "SansSerif-Bold",
    "SansSerif-Italic",
    "SansSerif-Regular",
    "Script-Regular",
    "Size1-Regular",
    "Size2-Regular",
    "Size3-Regular",
    "Size4-Regular",
    "Typewriter-Regular",
];

fn find_katex_fonts_dir(manifest_dir: &Path) -> Option<PathBuf> {
    if let Some(dir) = env::var_os("KATEX_FONTS")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    for ancestor in manifest_dir.ancestors() {
        let candidate = ancestor
            .join("node_modules")
            .join("katex")
            .join("dist")
            .join("fonts");
        if candidate.is_dir() {
            return Some(candidate);
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-env-changed=KATEX_FONTS");
    if env::var_os("CARGO_FEATURE_MATH").is_none() {
        return;
    }
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        return;
    }

    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let fonts_dir = find_katex_fonts_dir(&manifest_dir).unwrap_or_else(|| {
        panic!(
            "KaTeX fonts directory not found while building nsh-base with feature `math`. \
             Run `just setup` (or `npm ci`) to install the external `katex` package, \
             or set `KATEX_FONTS=/path/to/katex/fonts`."
        )
    });
    println!("cargo:rerun-if-changed={}", fonts_dir.display());

    let mut pack = Vec::new();
    for name in KATEX_FONT_NAMES {
        let font_path = fonts_dir.join(format!("KaTeX_{name}.ttf"));
        println!("cargo:rerun-if-changed={}", font_path.display());
        let bytes = fs::read(&font_path).unwrap_or_else(|err| {
            panic!("failed to read KaTeX font {}: {err}", font_path.display())
        });
        let len = u32::try_from(bytes.len()).expect("KaTeX font exceeds u32::MAX bytes");
        pack.extend_from_slice(&len.to_le_bytes());
        pack.extend_from_slice(&bytes);
    }

    let level = if env::var("PROFILE").as_deref() == Ok("debug") {
        3
    } else {
        19
    };
    let compressed = zstd::encode_all(&pack[..], level).expect("zstd encode katex font pack");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("katex.pack.zst"), compressed).expect("write OUT_DIR/katex.pack.zst");
}
