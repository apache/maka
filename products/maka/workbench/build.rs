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

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let dictation_source = "src/bindings/dictation.m";
        let cascade_tts_source = "src/bindings/cascade_tts.m";
        println!("cargo:rerun-if-changed={dictation_source}");
        println!("cargo:rerun-if-changed={cascade_tts_source}");
        cc::Build::new()
            .file(dictation_source)
            .file(cascade_tts_source)
            .flag("-fobjc-arc")
            .flag_if_supported("-fno-objc-msgsend-class-selector-stubs")
            .compile("maka_dictation");
        for framework in [
            "ApplicationServices",
            "AVFoundation",
            "AppKit",
            "Carbon",
            "CoreFoundation",
            "Security",
        ] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
    let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("build output"));
    let crate_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if let Ok(os @ ("macos" | "windows")) = std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        embed_app_icons(&crate_dir, &output, os);
    }
    let repo = crate_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let compiler = maka_ui_build::compiler_identity().expect("UI build script identity");
    let manifest_path = repo.join("locales.manifest.json");
    println!("cargo:rerun-if-changed={}", manifest_path.display());
    let manifest: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&manifest_path).expect("read locales.manifest.json"),
    )
    .expect("parse locales.manifest.json");
    let default_locale = manifest["defaultLocale"]
        .as_str()
        .expect("locales.manifest.json defaultLocale");
    let locale_tags: Vec<&str> = manifest["locales"]
        .as_array()
        .expect("locales.manifest.json locales")
        .iter()
        .map(|entry| entry["tag"].as_str().expect("locale tag"))
        .filter(|&tag| tag != default_locale)
        .collect();
    assert!(
        !locale_tags.is_empty(),
        "expected non-default locales in locales.manifest.json"
    );
    for &tag in &locale_tags {
        let source = format!("locales/{tag}.json");
        println!("cargo:rerun-if-changed={source}");
        maka_ui_build::write_if_changed(
            &output.join(format!("locales/{tag}.json.zst")),
            &zstd::stream::compress_file(&source, 9).expect("compress workbench locale"),
        )
        .expect("write workbench locale");
    }
    let mut generated_locales = String::from(
        "pub(crate) fn frame(locale: &str) -> Option<&'static [u8]> {\n    match locale {\n",
    );
    for &tag in &locale_tags {
        generated_locales.push_str(&format!(
            "        {tag:?} => Some(include_bytes!(concat!(env!(\"OUT_DIR\"), \"/locales/{tag}.json.zst\"))),\n"
        ));
    }
    generated_locales.push_str("        _ => None,\n    }\n}\n");
    maka_ui_build::write_if_changed(&output.join("locales.rs"), generated_locales.as_bytes())
        .expect("write generated workbench locales");
    for (entry, name, include_locales) in [
        ("app/Bootstrap.tsx", "bootstrap", true),
        (
            "app/ComputerPermissionSetupEntry.tsx",
            "computer-permission-setup",
            true,
        ),
        ("app/StartupProgressEntry.tsx", "startup-progress", true),
        ("app/mermaid.ts", "mermaid", false),
    ] {
        println!("cargo:rerun-if-changed={entry}");
        let module = maka_ui_build::compile_cached_with_locales(
            std::path::Path::new(entry),
            &output.join(name),
            Some(repo),
            &compiler,
            include_locales,
        )
        .expect("bundle shared UI surface");
        assert!(
            module.assets.is_empty(),
            "UI surface assets belong in ordinary UI packages"
        );
        for input in &module.inputs {
            println!("cargo:rerun-if-changed={}", input.display());
        }
        maka_ui_build::write_if_changed(
            &output.join(format!("{name}.js.zst")),
            &zstd::stream::compress_file(module.module, 9).expect("compress shared UI surface"),
        )
        .expect("write shared UI surface");
    }
    let sdk_gpu_entry = repo.join("packages/plugin-sdk/src/gpu.ts");
    println!("cargo:rerun-if-changed={}", sdk_gpu_entry.display());
    let sdk_gpu = maka_ui_build::compile_cached_with_locales(
        &sdk_gpu_entry,
        &output.join("sdk-gpu"),
        Some(repo),
        &compiler,
        false,
    )
    .expect("compile plugin-sdk gpu.ts for e2e test");
    for input in &sdk_gpu.inputs {
        println!("cargo:rerun-if-changed={}", input.display());
    }
    let sdk_gpu_bytes = std::fs::read(&sdk_gpu.module).expect("read compiled sdk-gpu module");
    maka_ui_build::write_if_changed(&output.join("sdk-gpu.js"), &sdk_gpu_bytes)
        .expect("write sdk-gpu.js");

    if std::env::var_os("CARGO_FEATURE_PDF_VIEWER_ASSETS").is_some() {
        build_pdf_viewer_assets(&crate_dir, &output);
    }
}

fn build_pdf_viewer_assets(crate_dir: &std::path::Path, output: &std::path::Path) {
    println!("cargo:rerun-if-env-changed=MAKA_JS_DEPS");
    let script = crate_dir.join("scripts/build-pdf-viewer.mjs");
    println!("cargo:rerun-if-changed={}", script.display());
    let raw_dir = output.join("pdf-viewer-raw");
    let inputs_path = output.join("pdf-viewer-inputs.json");
    let status = std::process::Command::new("node")
        .stdin(std::process::Stdio::null())
        .arg(&script)
        .arg("--outDir")
        .arg(&raw_dir)
        .arg("--includeHtml")
        .arg("--includeModuleWorker")
        .arg("--inputsOut")
        .arg(&inputs_path)
        .status()
        .expect("run build-pdf-viewer.mjs");
    assert!(
        status.success(),
        "build-pdf-viewer.mjs failed with status {status}"
    );
    let inputs: Vec<String> = serde_json::from_str(
        &std::fs::read_to_string(&inputs_path).expect("read pdf-viewer-inputs.json"),
    )
    .expect("parse pdf-viewer-inputs.json");
    for input in inputs {
        println!("cargo:rerun-if-changed={input}");
    }
    let out_zst_dir = output.join("pdf-viewer");
    std::fs::create_dir_all(&out_zst_dir).expect("create pdf-viewer zst dir");
    for name in ["index.html", "viewer.js", "pdf.worker.mjs", "viewer.css"] {
        let compressed =
            zstd::stream::compress_file(raw_dir.join(name), 9).expect("compress pdf viewer asset");
        maka_ui_build::write_if_changed(&out_zst_dir.join(format!("{name}.zst")), &compressed)
            .expect("write compressed pdf viewer asset");
    }
}

const WIN_ICON_CANVAS: u32 = 256;
const WIN_ICON_MARGIN: u32 = 6;

fn embed_app_icons(crate_dir: &std::path::Path, output: &std::path::Path, os: &str) {
    let build_script = crate_dir.join("build.rs");
    let directory = crate_dir.join("assets/app-icons");
    println!("cargo:rerun-if-changed={}", directory.display());
    let mut icons: Vec<_> = std::fs::read_dir(directory)
        .expect("official app icons")
        .map(|entry| entry.expect("app icon entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "png"))
        .collect();
    icons.sort_by_cached_key(|path| (path.file_stem().unwrap() != "default", path.clone()));
    let mut catalog = String::from("&[\n");
    for path in icons {
        println!("cargo:rerun-if-changed={}", path.display());
        let id = path.file_stem().unwrap().to_str().unwrap();
        let thumb = output.join(format!("app-icon-{id}.png"));
        let win_native = output.join(format!(
            "app-icon-{id}-win-{WIN_ICON_CANVAS}-m{WIN_ICON_MARGIN}.png"
        ));
        let sources = [path.as_path(), build_script.as_path()];
        let need_thumb = !is_up_to_date(&sources, &thumb);
        let need_win = os == "windows" && !is_up_to_date(&sources, &win_native);
        if need_thumb || need_win {
            let source = image::open(&path).expect("valid app icon");
            if need_thumb {
                source
                    .thumbnail(96, 96)
                    .save(&thumb)
                    .expect("write app icon preview");
            }
            if need_win {
                write_windows_app_icon(&source, &win_native);
            }
        }
        // Win32 taskbar icons do not use macOS's 10% transparent margin; use a
        // cropped 256px frame so Windows icons match normal taskbar sizing.
        let native = if os == "windows" { &win_native } else { &path };
        catalog.push_str(&format!(
            "({id:?}, include_bytes!({native:?}), include_bytes!({thumb:?})),\n"
        ));
    }
    catalog.push(']');
    maka_ui_build::write_if_changed(&output.join("app-icons.rs"), catalog.as_bytes())
        .expect("write app icon catalog");
}

fn write_windows_app_icon(source: &image::DynamicImage, target: &std::path::Path) {
    use image::{ImageBuffer, Rgba, imageops};
    const INNER: u32 = WIN_ICON_CANVAS - 2 * WIN_ICON_MARGIN;

    let rgba = source.to_rgba8();
    let (width, height) = rgba.dimensions();
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (width, height, 0u32, 0u32);
    for (x, y, pixel) in rgba.enumerate_pixels() {
        if pixel[3] > 0 {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    let cropped = if min_x <= max_x && min_y <= max_y {
        let bw = max_x - min_x + 1;
        let bh = max_y - min_y + 1;
        let side = bw.max(bh).min(width).min(height);
        let cx = min_x + bw / 2;
        let cy = min_y + bh / 2;
        let left = cx.saturating_sub(side / 2).min(width - side);
        let top = cy.saturating_sub(side / 2).min(height - side);
        imageops::crop_imm(&rgba, left, top, side, side).to_image()
    } else {
        rgba
    };
    let resized = imageops::resize(&cropped, INNER, INNER, imageops::FilterType::Lanczos3);
    let mut canvas = ImageBuffer::from_pixel(WIN_ICON_CANVAS, WIN_ICON_CANVAS, Rgba([0, 0, 0, 0]));
    imageops::overlay(
        &mut canvas,
        &resized,
        i64::from(WIN_ICON_MARGIN),
        i64::from(WIN_ICON_MARGIN),
    );
    canvas.save(target).expect("write Windows app icon");
}

fn is_up_to_date(sources: &[&std::path::Path], target: &std::path::Path) -> bool {
    let Ok(dst_meta) = std::fs::metadata(target) else {
        return false;
    };
    let Ok(dst_mtime) = dst_meta.modified() else {
        return false;
    };
    dst_meta.len() > 0
        && sources.iter().all(|source| {
            std::fs::metadata(source)
                .and_then(|meta| meta.modified())
                .is_ok_and(|src_mtime| dst_mtime >= src_mtime)
        })
}
