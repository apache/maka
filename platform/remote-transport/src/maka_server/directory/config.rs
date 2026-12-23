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

use super::{DbResult, Error, Principal, TokenHash, authenticate};
use crate::maka_server::wire::*;
use rusqlite::{Connection, OptionalExtension, params};

pub(in crate::maka_server) fn publish(
    db: &Connection,
    token: TokenHash,
    request: PublishConfig,
) -> DbResult<ConfigRevision> {
    if !matches!(
        authenticate(db, token)?,
        Principal::Admin | Principal::Device(ServerDeviceRole::Control, _)
    ) {
        return Err(Error::Forbidden);
    }
    let current = db
        .query_row("SELECT revision FROM shared_config", [], |row| row.get(0))
        .optional()?
        .unwrap_or(0);
    if current != request.expected_revision {
        return Err(Error::ConfigConflict { actual: current });
    }
    let revision = current + 1;
    if revision > MAX_CONFIG_REVISION {
        return Err(Error::Conflict("shared configuration revision exhausted"));
    }
    let document = serde_json::to_string(&request.config)?;
    db.execute(
        "INSERT INTO shared_config (singleton, revision, document) VALUES (1, ?1, ?2)
         ON CONFLICT(singleton) DO UPDATE SET revision = excluded.revision, document = excluded.document",
        params![revision, document],
    )?;
    Ok(ConfigRevision { revision })
}

pub(in crate::maka_server) fn latest(
    db: &Connection,
    token: TokenHash,
    since: Option<u64>,
) -> DbResult<Option<SharedConfigSnapshot>> {
    authenticate(db, token)?;
    let since = since.unwrap_or(0).min(MAX_CONFIG_REVISION);
    let row: Option<(u64, String)> = db
        .query_row(
            "SELECT revision, document FROM shared_config WHERE revision > ?1",
            [since],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    row.map(|(revision, document)| {
        Ok(SharedConfigSnapshot {
            revision,
            config: serde_json::from_str(&document)?,
        })
    })
    .transpose()
}
