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

#[cfg(target_os = "ios")]
fn main() {
    maka_ios_shell::run();
}

#[cfg(not(target_os = "ios"))]
fn main() {
    eprintln!(
        "maka-ios-shell is the UIKit iOS shell; build with --target aarch64-apple-ios-sim or aarch64-apple-ios"
    );
    std::process::exit(1);
}

#[cfg(target_os = "ios")]
// SAFETY: unique C entry point for the bundled Swift App Intents.
#[unsafe(no_mangle)]
extern "C" fn maka_open_chats(compose: bool) {
    let url = if compose {
        "maka://new-chat"
    } else {
        "maka://chats"
    };
    nsh_platform_ios::deliver_url(url.into());
}
