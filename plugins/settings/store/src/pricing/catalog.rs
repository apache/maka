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

const PRICING_FRAME: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pricing.zst"));

static CATALOG_DIGEST: LazyLock<String> = LazyLock::new(|| {
    let bytes = zstd::decode_all(PRICING_FRAME).expect("bundled pricing frame");
    hex::encode(Sha256::digest(&bytes))
});

static CATALOG_PRICES: LazyLock<Vec<Pricing>> = LazyLock::new(|| {
    let bytes = zstd::decode_all(PRICING_FRAME).expect("bundled pricing frame");
    let prices: Vec<Pricing> = serde_json::from_slice(&bytes).expect("generated model rates");
    for price in &prices {
        price.validate().expect("valid generated model rate");
    }
    prices
});

pub(crate) fn initialize(connection: &Connection) -> Result<(), StoreError> {
    let expected_digest = CATALOG_DIGEST.as_str();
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
        rusqlite::params![expected_digest, expected_digest, MAX_REVISION as i64],
    )?;
    if changed == 0 {
        let digest: String = tx
            .prepare_cached("SELECT builtin_digest FROM pricing_authority WHERE singleton = 1")?
            .query_row(rusqlite::params![], |row| row.get(0))?;
        if digest != expected_digest {
            return Err(StoreError::InvalidTransition(
                "pricing revision exhausted".into(),
            ));
        }
    }
    tx.commit()?;
    Ok(())
}

pub(crate) fn ensure_loaded(connection: &Connection) -> Result<(), StoreError> {
    let loaded: bool = connection
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM sqlite_temp_master WHERE type = 'table' AND name = 'builtin_pricing')",
        )?
        .query_row(rusqlite::params![], |row| row.get(0))?;
    if loaded {
        return Ok(());
    }
    let prices = &*CATALOG_PRICES;
    connection.execute_batch("SAVEPOINT builtin_pricing_init;")?;
    let populate = (|| -> Result<(), StoreError> {
        connection.execute_batch(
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
        let mut insert = connection.prepare_cached(
            "INSERT INTO builtin_pricing(model_key, sort_key, record_json) VALUES (?, ?, ?)",
        )?;
        for pricing in prices {
            insert.execute(rusqlite::params![
                &pricing.model_key,
                sort_key(&pricing.model_key),
                serde_json::to_string(pricing)?
            ])?;
        }
        Ok(())
    })();
    match populate {
        Ok(()) => {
            connection.execute_batch("RELEASE SAVEPOINT builtin_pricing_init;")?;
            Ok(())
        }
        Err(error) => {
            let _ = connection.execute_batch(
                "ROLLBACK TO SAVEPOINT builtin_pricing_init; RELEASE SAVEPOINT builtin_pricing_init;",
            );
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_pricing_table_is_materialized_lazily_on_first_query() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE pricing_authority (singleton INTEGER PRIMARY KEY, revision INTEGER NOT NULL, builtin_digest TEXT);
                 INSERT INTO pricing_authority (singleton, revision, builtin_digest) VALUES (1, 0, NULL);
                 CREATE TABLE pricing_overrides (model_key TEXT PRIMARY KEY, sort_key BLOB NOT NULL, record_json TEXT NOT NULL);",
            )
            .unwrap();
        initialize(&connection).unwrap();
        let exists_after_init: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_temp_master WHERE type = 'table' AND name = 'builtin_pricing')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!exists_after_init);

        ensure_loaded(&connection).unwrap();
        ensure_loaded(&connection).unwrap();
        let count: i64 = connection
            .query_row("SELECT COUNT(*) FROM effective_pricing", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert!(count > 0);
    }
}
