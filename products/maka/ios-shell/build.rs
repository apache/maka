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
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("ios") {
        println!("cargo:rerun-if-changed=src/attachments/drag.m");
        let source = "src/attachments/document_scan.m";
        println!("cargo:rerun-if-changed=src/refresh.m");
        println!("cargo:rerun-if-changed=src/rotors.m");
        println!("cargo:rerun-if-changed=src/paste.m");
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
            .file("src/rotors.m")
            .file("src/paste.m")
            .file("src/symbols.m")
            .file("src/catalog_search.m")
            .file("src/live_activity.m")
            .flag("-fobjc-arc")
            .compile("maka_document_scan");
        println!("cargo:rustc-link-lib=framework=VisionKit");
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
    let entries = [("app/Entry.tsx", "ios-shell")];
    for (entry, name) in entries {
        println!("cargo:rerun-if-changed={entry}");
        let mut ios = nsh_core::element::Registry::ui_set("maka/ios");
        ios.native_values(&["iosDictation"]);
        let module = maka_ui_build::compile_cached_with_modules(
            std::path::Path::new(entry),
            &output.join(name),
            Some(repo),
            &compiler,
            vec![
                nsh_system_controls::registry().into(),
                nsh_extra::registry().into(),
                ios.into(),
            ],
        )
        .unwrap_or_else(|error| panic!("bundle {entry}: {error}"));
        for input in &module.inputs {
            println!("cargo:rerun-if-changed={}", input.display());
        }
        maka_ui_build::write_if_changed(
            &output.join(format!("{name}.js")),
            &std::fs::read(module.module).expect("read compiled iOS shell UI"),
        )
        .expect("write compiled iOS shell UI");
    }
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
