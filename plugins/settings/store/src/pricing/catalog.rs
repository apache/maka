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

//! Bundled rates. Only overrides and the revision are durable.
use super::MAX_REVISION;
use maka_agent_facts::pricing::Pricing;
use maka_event_log::StoreError;
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

fn frame() -> Vec<u8> {
    zstd::decode_all(&include_bytes!(concat!(env!("OUT_DIR"), "/pricing.zst"))[..])
        .expect("bundled pricing frame")
}

static PRICES: LazyLock<Vec<Pricing>> = LazyLock::new(|| {
    let mut prices: Vec<Pricing> = serde_json::from_slice(&frame()).expect("generated model rates");
    for price in &prices {
        price.validate().expect("valid generated model rate");
    }
    prices.sort_by(|a, b| a.model_key.cmp(&b.model_key));
    prices
});

pub(crate) fn prices() -> &'static [Pricing] {
    &PRICES
}

pub(crate) fn lookup(model_key: &str) -> Option<&'static Pricing> {
    PRICES
        .binary_search_by(|p| p.model_key.as_str().cmp(model_key))
        .ok()
        .map(|idx| &PRICES[idx])
}

pub(crate) fn initialize(connection: &Connection) -> Result<(), StoreError> {
    let expected = hex::encode(Sha256::digest(frame()));
    let tx =
        rusqlite::Transaction::new_unchecked(connection, rusqlite::TransactionBehavior::Immediate)?;
    // An application update can change bundled rates without changing overrides.
    // Invalidate previously issued cursors and distinguish newly captured quotes.
    let changed = tx.execute(
        "UPDATE pricing_authority
         SET revision = revision + CASE WHEN builtin_digest IS NULL THEN 0 ELSE 1 END,
             builtin_digest = ?
         WHERE singleton = 1 AND builtin_digest IS NOT ?
           AND (builtin_digest IS NULL OR revision < ?)",
        rusqlite::params![expected, expected, MAX_REVISION as i64],
    )?;
    if changed == 0 {
        let digest: String = tx
            .prepare_cached("SELECT builtin_digest FROM pricing_authority WHERE singleton = 1")?
            .query_row(rusqlite::params![], |row| row.get(0))?;
        if digest != expected {
            return Err(StoreError::InvalidTransition(
                "pricing revision exhausted".into(),
            ));
        }
    }
    tx.commit()?;
    Ok(())
}
