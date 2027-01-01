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
    let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("build output"));
    let crate_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("ios") {
        compile_shortcuts(&output, &crate_dir);
        println!("cargo:rerun-if-changed=src/attachments/drag.m");
        let source = "src/attachments/document_scan.m";
        println!("cargo:rerun-if-changed=src/refresh.m");
        println!("cargo:rerun-if-changed=src/network_diagnostics.m");
        println!("cargo:rustc-link-lib=framework=Network");
        println!("cargo:rerun-if-changed=src/rotors.m");
        println!("cargo:rerun-if-changed=src/paste.m");
        println!("cargo:rerun-if-changed=src/login_qr.m");
        println!("cargo:rustc-link-lib=framework=CoreImage");
        println!("cargo:rerun-if-changed=src/symbols.m");
        println!("cargo:rustc-link-lib=framework=Symbols");
        println!("cargo:rerun-if-changed=src/catalog_search.m");
        println!("cargo:rustc-link-lib=framework=UserNotifications");
        println!("cargo:rustc-link-lib=framework=BackgroundTasks");
        println!("cargo:rerun-if-changed={source}");
        println!("cargo:rerun-if-changed=src/live_activity.m");
        cc::Build::new()
            .object(live_text())
            .file("src/attachments/drag.m")
            .file(source)
            .file("src/refresh.m")
            .file("src/network_diagnostics.m")
            .file("src/rotors.m")
            .file("src/paste.m")
            .file("src/login_qr.m")
            .file("src/symbols.m")
            .file("src/catalog_search.m")
            .file("src/live_activity.m")
            .flag("-fobjc-arc")
            .compile("maka_document_scan");
        println!("cargo:rustc-link-lib=framework=VisionKit");
    }
    let _ = (output, crate_dir);
}

fn compile_shortcuts(output: &std::path::Path, crate_dir: &std::path::Path) {
    use std::process::Command;

    let sources = [
        crate_dir.join("src/MakaShortcuts.swift"),
        crate_dir.join("src/intents/MakaAppIntents.swift"),
    ];
    for source in &sources {
        println!("cargo:rerun-if-changed={}", source.display());
    }
    let header = output.join("MakaShortcuts.h");
    std::fs::write(
        &header,
        concat!(
            "#include <stdbool.h>\n",
            "#include <stdint.h>\n",
            "void maka_open_chats(bool compose);\n",
            "typedef void (*MakaIntentCallback)(void * _Nullable context, const char * _Nonnull json_utf8);\n",
            "void maka_intents_ask_baka(const char * _Nonnull request_json_utf8, uint32_t fast_timeout_ms, void * _Nullable context, MakaIntentCallback _Nonnull callback);\n",
            "void maka_intents_list_sessions(const char * _Nullable query_utf8, void * _Nullable context, MakaIntentCallback _Nonnull callback);\n",
            "void maka_intents_resolve_sessions(const char * _Nonnull ids_json_utf8, void * _Nullable context, MakaIntentCallback _Nonnull callback);\n",
        ),
    )
    .unwrap();
    println!("cargo:rerun-if-env-changed=IPHONEOS_DEPLOYMENT_TARGET");
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let arch = if arch == "aarch64" { "arm64" } else { &arch };
    let simulator = std::env::var("CARGO_CFG_TARGET_ABI").unwrap() == "sim";
    let (sdk, suffix) = if simulator {
        ("iphonesimulator", "-simulator")
    } else {
        ("iphoneos", "")
    };
    let version = std::env::var("IPHONEOS_DEPLOYMENT_TARGET").unwrap_or_else(|_| "15.0".into());
    let triple = format!("{arch}-apple-ios{version}{suffix}");
    let protocols = output.join("protocols.json");
    let object = output.join("MakaShortcuts.o");
    let values = output.join("MakaShortcuts.swiftconstvalues");
    std::fs::write(
        &protocols,
        r#"["AppIntent","AppEntity","EntityQuery","EntityStringQuery","AppShortcutsProvider"]"#,
    )
    .unwrap();
    let mut cmd = Command::new("xcrun");
    cmd.args([
        "--sdk",
        sdk,
        "swiftc",
        "-target",
        &triple,
        "-module-name",
        "Maka",
        "-parse-as-library",
        "-whole-module-optimization",
        "-O",
        "-c",
    ])
    .arg("-import-objc-header")
    .arg(&header);
    for source in &sources {
        cmd.arg(source);
    }
    let status = cmd
        .arg("-o")
        .arg(&object)
        .args(["-Xfrontend", "-const-gather-protocols-file", "-Xfrontend"])
        .arg(protocols)
        .arg("-emit-const-values-path")
        .arg(&values)
        .status()
        .expect("run swiftc");
    assert!(status.success(), "compile Maka App Shortcuts");
    let source_list = sources
        .iter()
        .map(|path| path.to_str().expect("UTF-8 Swift source path"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(output.join("shortcuts.sources"), format!("{source_list}\n")).unwrap();
    std::fs::write(
        output.join("shortcuts.values"),
        format!("{}\n", values.to_str().expect("UTF-8 constvalues path")),
    )
    .unwrap();

    let xcrun = |args: &[&str]| {
        let result = Command::new("xcrun").args(args).output().unwrap();
        assert!(
            result.status.success(),
            "xcrun {args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    let sdk_root = xcrun(&["--sdk", sdk, "--show-sdk-path"]);
    let path = xcrun(&["--find", "swiftc"]);
    let usr = std::path::Path::new(path.trim())
        .ancestors()
        .nth(2)
        .unwrap();
    println!("cargo:rustc-link-arg-bin=maka-ios-shell=-L{sdk_root}/usr/lib/swift");
    println!(
        "cargo:rustc-link-arg-bin=maka-ios-shell=-L{}/lib/swift/{sdk}",
        usr.display()
    );
    println!(
        "cargo:rustc-link-arg-bin=maka-ios-shell={}",
        object.display()
    );
}

fn live_text() -> std::path::PathBuf {
    use std::{env, path::PathBuf, process::Command};

    let source = "src/attachments/LiveText.swift";
    println!("cargo:rerun-if-changed={source}");
    println!("cargo:rerun-if-env-changed=IPHONEOS_DEPLOYMENT_TARGET");
    println!("cargo:rerun-if-env-changed=OPT_LEVEL");
    let minimum = env::var("IPHONEOS_DEPLOYMENT_TARGET").unwrap_or_else(|_| "15.0".into());
    let (sdk, target) = match env::var("TARGET").unwrap().as_str() {
        "aarch64-apple-ios" => ("iphoneos", format!("arm64-apple-ios{minimum}")),
        "aarch64-apple-ios-sim" => (
            "iphonesimulator",
            format!("arm64-apple-ios{minimum}-simulator"),
        ),
        "x86_64-apple-ios" => (
            "iphonesimulator",
            format!("x86_64-apple-ios{minimum}-simulator"),
        ),
        target => panic!("unsupported iOS target {target}"),
    };
    let object = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("LiveText.o");
    let mut swiftc = Command::new("xcrun");
    swiftc.args([
        "--sdk",
        sdk,
        "swiftc",
        "-target",
        &target,
        "-module-name",
        "MakaLiveText",
    ]);
    if env::var("OPT_LEVEL").unwrap() != "0" {
        swiftc.arg("-O");
    }
    let status = swiftc
        .args(["-parse-as-library", "-emit-object", source, "-o"])
        .arg(&object)
        .status()
        .expect("compile Live Text");
    assert!(status.success(), "swiftc failed: {status}");

    let swift = Command::new("xcrun")
        .args(["--find", "swiftc"])
        .output()
        .unwrap();
    assert!(swift.status.success(), "could not locate Swift toolchain");
    let swift = PathBuf::from(String::from_utf8(swift.stdout).unwrap().trim());
    let runtime = swift.parent().unwrap().join("../lib/swift").join(sdk);
    println!("cargo:rustc-link-search=native={}", runtime.display());
    object
}
