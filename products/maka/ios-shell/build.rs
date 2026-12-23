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
        compile_shortcuts(&output, &crate_dir.join("src/MakaShortcuts.swift"));
        let source = "src/attachments/document_scan.m";
        println!("cargo:rerun-if-changed=src/refresh.m");
        println!("cargo:rustc-link-lib=framework=BackgroundTasks");
        println!("cargo:rerun-if-changed={source}");
        cc::Build::new()
            .file(source)
            .file("src/refresh.m")
            .flag("-fobjc-arc")
            .compile("maka_document_scan");
        println!("cargo:rustc-link-lib=framework=VisionKit");
    }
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

fn compile_shortcuts(output: &std::path::Path, source: &std::path::Path) {
    use std::process::Command;

    println!("cargo:rerun-if-changed={}", source.display());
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
    let header = output.join("MakaShortcuts.h");
    std::fs::write(&header, "void maka_open_chats(_Bool compose);\n").unwrap();
    let protocols = output.join("protocols.json");
    let object = output.join("MakaShortcuts.o");
    let values = output.join("MakaShortcuts.swiftconstvalues");
    std::fs::write(&protocols, r#"["AppIntent","AppShortcutsProvider"]"#).unwrap();
    let status = Command::new("xcrun")
        .args([
            "--sdk",
            sdk,
            "swiftc",
            "-target",
            &triple,
            "-module-name",
            "Maka",
            "-parse-as-library",
            "-O",
            "-c",
        ])
        .arg("-import-objc-header")
        .arg(header)
        .arg(source)
        .arg("-o")
        .arg(&object)
        .arg("-const-gather-protocols-list")
        .arg(protocols)
        .arg("-emit-const-values-path")
        .arg(&values)
        .status()
        .expect("run swiftc");
    assert!(status.success(), "compile Maka App Shortcuts");
    std::fs::write(
        output.join("shortcuts.sources"),
        source.as_os_str().as_encoded_bytes(),
    )
    .unwrap();
    std::fs::write(
        output.join("shortcuts.values"),
        values.as_os_str().as_encoded_bytes(),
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
