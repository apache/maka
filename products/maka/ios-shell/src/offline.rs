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

use crate::ios_platform::{IosPlatform, protect_directory};
use maka_mobile_core::offline::DeviceKeys;
use security_framework::{
    access_control::{ProtectionMode, SecAccessControl},
    passwords::{
        PasswordOptions, delete_generic_password_options, generic_password,
        set_generic_password_options,
    },
};
use security_framework_sys::base::errSecItemNotFound;
use std::path::Path;
use zeroize::Zeroizing;

fn query(id: &str) -> PasswordOptions {
    let mut options = PasswordOptions::new_generic_password("org.apache.maka.offline.v1", id);
    options.set_access_synchronized(Some(false));
    options
}

impl DeviceKeys for IosPlatform {
    fn protect(&self, dir: &Path, complete: bool) -> Result<(), String> {
        protect_directory(dir, complete)
    }

    fn load(&self, id: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        match generic_password(query(id)) {
            Ok(key) => Ok(Some(Zeroizing::new(key))),
            Err(e) if e.code() == errSecItemNotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn create(&self, id: &str, bytes: &[u8]) -> Result<(), String> {
        let mut options = query(id);
        options.set_access_control(
            SecAccessControl::create_with_protection(
                Some(ProtectionMode::AccessibleWhenUnlockedThisDeviceOnly),
                0,
            )
            .map_err(|e| e.to_string())?,
        );
        set_generic_password_options(bytes, options).map_err(|e| e.to_string())
    }

    fn destroy(&self, id: &str) -> Result<(), String> {
        match delete_generic_password_options(query(id)) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == errSecItemNotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}
