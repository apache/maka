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

use sha2::{Digest, Sha256};

fn session_operation(session: &str, reference: &[u8]) -> Option<String> {
    let prefix_len = session.rfind('_')? + 1;
    let (prefix, local) = session.split_at(prefix_len);
    if local.len() != 32 || !local.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(operation_id(prefix, reference))
}

/// The Host-owned session namespace prefix already includes its trailing underscore.
pub fn operation_id(prefix: &str, reference: &[u8]) -> String {
    let digest = hex::encode(Sha256::digest(reference));
    format!("{prefix}{}", &digest[..32])
}

pub fn room_post(session: &str, reference: &[u8]) -> Option<String> {
    Some(message_id(&session_operation(session, reference)?))
}

/// Agent sends from the same operation can target different sessions.
pub fn agent_send_key(operation: &str, session: &str) -> String {
    let target = hex::encode(Sha256::digest(session.as_bytes()));
    format!("{operation}_{}", &target[..16])
}

pub fn message_id(key: &str) -> String {
    format!("m_{key}")
}

pub fn agent_message(session: &str, reference: &[u8]) -> Option<String> {
    Some(message_id(&agent_send_key(
        &session_operation(session, reference)?,
        session,
    )))
}
