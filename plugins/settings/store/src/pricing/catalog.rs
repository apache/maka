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

//! Disposable bundled-rate projection. Only overrides and the revision are durable.
use super::{MAX_REVISION, sort_key};
use maka_agent_facts::pricing::Pricing;
use maka_event_log::StoreError;
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

struct Catalog {
    prices: Vec<Pricing>,
    digest: String,
}

static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    let bytes = zstd::decode_all(&include_bytes!(concat!(env!("OUT_DIR"), "/pricing.zst"))[..])
        .expect("bundled pricing frame");
    let digest = hex::encode(Sha256::digest(&bytes));
    let mut prices: Vec<Pricing> = serde_json::from_slice(&bytes).expect("generated model rates");
    for price in &prices {
        price.validate().expect("valid generated model rate");
    }
    prices.sort_by(|a, b| a.model_key.cmp(&b.model_key));
    Catalog { prices, digest }
});

pub(crate) fn lookup(model_key: &str) -> Option<&'static Pricing> {
    let catalog = &*CATALOG;
    catalog
        .prices
        .binary_search_by(|p| p.model_key.as_str().cmp(model_key))
        .ok()
        .map(|idx| &catalog.prices[idx])
}

pub(crate) fn initialize(connection: &Connection) -> Result<(), StoreError> {
    let catalog = &*CATALOG;
    let tx =
        rusqlite::Transaction::new_unchecked(connection, rusqlite::TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TEMP TABLE builtin_pricing (
            model_key TEXT PRIMARY KEY, sort_key BLOB NOT NULL, record_json TEXT NOT NULL
        );
        CREATE TEMP VIEW effective_pricing AS
            SELECT b.model_key, b.sort_key, b.record_json, 0 AS custom, 1 AS builtin
            FROM builtin_pricing b WHERE NOT EXISTS (
                SELECT 1 FROM main.pricing_overrides p WHERE p.model_key = b.model_key
            )
            UNION ALL
            SELECT p.model_key, p.sort_key, p.record_json, 1 AS custom,
                EXISTS(SELECT 1 FROM builtin_pricing b WHERE b.model_key = p.model_key) AS builtin
            FROM main.pricing_overrides p;",
    )?;
    {
        let mut insert = tx.prepare_cached(
            "INSERT INTO builtin_pricing(model_key, sort_key, record_json) VALUES (?, ?, ?)",
        )?;
        for pricing in &catalog.prices {
            insert.execute(rusqlite::params![
                &pricing.model_key,
                sort_key(&pricing.model_key),
                serde_json::to_string(pricing)?
            ])?;
        }
    }
    // An application update can change bundled rates without changing overrides.
    // Invalidate previously issued cursors and distinguish newly captured quotes.
    let changed = tx.execute(
        "UPDATE pricing_authority
         SET revision = revision + CASE WHEN builtin_digest IS NULL THEN 0 ELSE 1 END,
             builtin_digest = ?
         WHERE singleton = 1 AND builtin_digest IS NOT ?
           AND (builtin_digest IS NULL OR revision < ?)",
        rusqlite::params![
            catalog.digest.as_str(),
            catalog.digest.as_str(),
            MAX_REVISION as i64
        ],
    )?;
    if changed == 0 {
        let digest: String = tx
            .prepare_cached("SELECT builtin_digest FROM pricing_authority WHERE singleton = 1")?
            .query_row(rusqlite::params![], |row| row.get(0))?;
        if digest != catalog.digest {
            return Err(StoreError::InvalidTransition(
                "pricing revision exhausted".into(),
            ));
        }
    }
    tx.commit()?;
    Ok(())
}
