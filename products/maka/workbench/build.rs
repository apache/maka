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
    for tag in [
        "zh-CN", "zh-TW", "zh-HK", "ja", "ko", "es", "fr", "de", "pt-BR", "ru", "it",
    ] {
        let source = format!("locales/{tag}.json");
        println!("cargo:rerun-if-changed={source}");
        maka_ui_build::write_if_changed(
            &output.join(format!("locales/{tag}.json.zst")),
            &zstd::stream::compress_file(&source, 9).expect("compress workbench locale"),
        )
        .expect("write workbench locale");
    }
    for (entry, name, include_locales) in [
        ("app/Bootstrap.tsx", "bootstrap", true),
        (
            "app/ComputerPermissionSetupEntry.tsx",
            "computer-permission-setup",
            true,
        ),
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
}
