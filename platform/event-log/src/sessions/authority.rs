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

//! Same-transaction domain revocation when the Host changes Session authority.

use crate::StoreError;
use rusqlite::Connection;
use serde_json::Value;

pub enum AuthorityChange<'a> {
    Configuration {
        session: &'a str,
        previous: &'a Value,
        current: &'a Value,
    },
    SessionUnavailable(&'a str),
    WorkspaceBinding(uuid::Uuid),
}

type Revoke = fn(&Connection, AuthorityChange<'_>) -> Result<(), StoreError>;
const KEY: &std::ffi::CStr = c"maka.session_authority.revocation";

/// Install the domain revocation function when configuring the Root writer.
pub fn register_revocation(connection: &Connection, revoke: Revoke) -> Result<(), StoreError> {
    // SAFETY: This module owns KEY and only stores Revoke function pointers there.
    unsafe { connection.set_clientdata(KEY, Some(revoke))? };
    Ok(())
}

pub(crate) fn revoke(
    connection: &Connection,
    change: AuthorityChange<'_>,
) -> Result<(), StoreError> {
    // SAFETY: register_revocation owns this key. Copy the function before invoking it.
    let revoke = unsafe { connection.get_clientdata::<Revoke, _>(KEY)? }.copied();
    if let Some(revoke) = revoke {
        revoke(connection, change)?;
    }
    Ok(())
}
