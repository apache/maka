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
mod product;

fn main() {
    product::bundle();
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Windows MSVC defaults to a 1 MiB main-thread stack (vs 8 MiB on Linux/macOS),
        // which unoptimized debug CLI async call chains can exhaust.
        println!("cargo:rustc-link-arg-bin=maka=/STACK:8388608");
        println!("cargo:rustc-link-arg-tests=/STACK:8388608");
    }
    println!("cargo:rerun-if-env-changed=MAKA_NATIVE_PACKAGE_VERSION");
    if let Ok(version) = std::env::var("MAKA_NATIVE_PACKAGE_VERSION") {
        assert!(
            !version.is_empty()
                && version.len() <= 256
                && version
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-')),
            "invalid native package version"
        );
        println!("cargo:rustc-env=MAKA_NATIVE_PACKAGE_VERSION={version}");
    }
}
