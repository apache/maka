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
        let source = "src/bindings/dictation.m";
        println!("cargo:rerun-if-changed={source}");
        cc::Build::new()
            .file(source)
            .flag("-fobjc-arc")
            .compile("maka_dictation");
        for framework in [
            "ApplicationServices",
            "AVFoundation",
            "AppKit",
            "AudioToolbox",
            "CoreAudio",
            "Security",
        ] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
    let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("build output"));
    let crate_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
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
    let mut generated_locales =
        String::from("#[cfg(test)]\npub(crate) const NON_ENGLISH_TAGS: &[&str] = &[\n");
    for &tag in &locale_tags {
        let source = format!("locales/{tag}.json");
        println!("cargo:rerun-if-changed={source}");
        maka_ui_build::write_if_changed(
            &output.join(format!("locales/{tag}.json.zst")),
            &zstd::stream::compress_file(&source, 9).expect("compress workbench locale"),
        )
        .expect("write workbench locale");
        generated_locales.push_str(&format!("    {tag:?},\n"));
    }
    generated_locales.push_str(
        "];\n\npub(crate) fn frame(locale: &str) -> Option<&'static [u8]> {\n    match locale {\n",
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
        ("app/mermaid.ts", "mermaid", false),
        ("app/spec/coreChunk.ts", "spec-core", false),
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
}
