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

use super::{DbResult, Error, Principal, TokenHash, authenticate, peer_id};
use crate::maka_server::wire::{
    CallerRole, RegisteredRootId, ServerDeviceRole, ServerPeerId, WebPrincipal,
};
use rusqlite::{Connection, OptionalExtension};

pub(in crate::maka_server) fn whoami(
    db: &Connection,
    token: TokenHash,
) -> DbResult<(CallerRole, Option<ServerPeerId>, Option<String>)> {
    match authenticate(db, token)? {
        Principal::Admin => Ok((CallerRole::Admin, None, None)),
        Principal::Host(_) => Err(Error::Forbidden),
        Principal::Device(role, _) => {
            let (peer, display_name) = db.query_row(
                "SELECT peer_id, display_name FROM devices WHERE token_hash = ?1",
                [token.bytes()],
                |row| Ok((peer_id(row, 0)?, row.get::<_, String>(1)?)),
            )?;
            let caller = match role {
                ServerDeviceRole::Control => CallerRole::Control,
                ServerDeviceRole::Device => CallerRole::Device,
            };
            Ok((caller, Some(peer), Some(display_name)))
        }
    }
}

pub(in crate::maka_server) fn authorize(
    db: &Connection,
    token: TokenHash,
    root: &RegisteredRootId,
) -> DbResult<(WebPrincipal, bool)> {
    let principal = match authenticate(db, token)? {
        Principal::Admin => WebPrincipal::Admin,
        Principal::Host(_) => return Err(Error::Forbidden),
        Principal::Device(..) => WebPrincipal::Device {
            peer_id: db.query_row(
                "SELECT peer_id FROM devices WHERE token_hash = ?1",
                [token.bytes()],
                |row| peer_id(row, 0),
            )?,
        },
    };
    Ok((principal, host_active(db, root)?))
}

pub(in crate::maka_server) fn host_active(
    db: &Connection,
    root: &RegisteredRootId,
) -> DbResult<bool> {
    db.query_row(
        "SELECT revoked_at_ms IS NULL FROM hosts WHERE root_id = ?1",
        [root.as_str()],
        |row| row.get(0),
    )
    .optional()?
    .ok_or(Error::Invalid("unknown Host rootId"))
}
