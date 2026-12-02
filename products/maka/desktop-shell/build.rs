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
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => {
            let native = "native/key-mapping";
            for file in ["KeyMapping.h", "KeyMapping.c", "KeyboardControls.m"] {
                println!("cargo:rerun-if-changed={native}/{file}");
            }
            cc::Build::new()
                .file(format!("{native}/KeyboardControls.m"))
                .flag("-fobjc-arc")
                .compile("maka_keyboard_controls");
            cc::Build::new()
                .file(format!("{native}/KeyMapping.c"))
                .compile("maka_key_mapping");
            println!("cargo:rustc-link-lib=framework=ApplicationServices");
            println!("cargo:rustc-link-lib=framework=Carbon");
            println!("cargo:rustc-link-arg-bin=maka-desktop-shell=-Wl,-no_exported_symbols");
        }
        Ok("windows") => {
            println!("cargo:rerun-if-changed=maka.ico");
            println!("cargo:rerun-if-changed=windows.rc");
            embed_resource::compile("windows.rc", embed_resource::NONE)
                .manifest_required()
                .expect("compile Windows desktop icon");
        }
        _ => {}
    }
}
