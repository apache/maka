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

#![cfg(target_os = "macos")]

use std::{path::Path, process::Command};

#[test]
fn mapping_lifecycle_with_synthetic_events() {
    run_native_test(
        "KeyMappingTest.c",
        &["-framework", "Carbon", "-framework", "ApplicationServices"],
    );
}

#[test]
fn remapping_survives_review_close_and_ends_with_lease() {
    run_native_test(
        "LeaseTest.m",
        &[
            "-fobjc-arc",
            "-framework",
            "AppKit",
            "-framework",
            "Foundation",
        ],
    );
}

fn run_native_test(source: &str, flags: &[&str]) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let temp = tempfile::tempdir().unwrap();
    let program = temp.path().join("key-mapping-test");
    assert!(
        Command::new("xcrun")
            .args(["clang", "-Wall", "-Wextra", "-Werror"])
            .args(flags)
            .arg(root.join("native/key-mapping/tests").join(source))
            .arg("-o")
            .arg(&program)
            .status()
            .unwrap()
            .success()
    );
    assert!(Command::new(program).status().unwrap().success());
}
