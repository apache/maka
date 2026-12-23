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

use std::{env, path::PathBuf, process::Command};

fn xcrun(args: &[&str]) -> PathBuf {
    let output = Command::new("xcrun")
        .args(args)
        .output()
        .expect("run xcrun");
    assert!(
        output.status.success(),
        "xcrun {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("Apple toolchain path")
        .trim()
        .into()
}

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        arch => panic!("unsupported macOS architecture {arch}"),
    };
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let swiftc = xcrun(&["--find", "swiftc"]);
    let sdk = xcrun(&["--sdk", "macosx", "--show-sdk-path"]);
    println!("cargo:rerun-if-changed=src/Devices.swift");
    let status = Command::new(&swiftc)
        .args([
            "-parse-as-library",
            "-emit-library",
            "-static",
            "-O",
            "-target",
        ])
        .arg(format!("{arch}-apple-macosx11.0"))
        .arg("-sdk")
        .arg(&sdk)
        .args(["-module-name", "MakaRoomDevices", "src/Devices.swift", "-o"])
        .arg(out.join("libMakaRoomDevices.a"))
        .status()
        .expect("compile room devices with swiftc");
    assert!(status.success(), "swiftc failed with {status}");
    let toolchain = swiftc.parent().unwrap().parent().unwrap();
    println!("cargo:rustc-link-search=native={}", out.display());
    println!(
        "cargo:rustc-link-search=native={}/lib/swift/macosx",
        toolchain.display()
    );
    println!(
        "cargo:rustc-link-search=native={}/usr/lib/swift",
        sdk.display()
    );
    println!("cargo:rustc-link-lib=static=MakaRoomDevices");
}
