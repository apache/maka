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

//! Protected Layer-1 storage & compression invariants for `maka-event-log`.
//!
//! Verifies byte-exact roundtrips across all 4 encodings (RAW, ZSTD, ZSTD_SEEKABLE,
//! ZSTD_DICT_V1), random-access range reads across 64 KiB frame boundaries, and
//! content-preserving idempotent legacy recompression inside real SQLite.

use maka_event_log::{
    ROOT_MIGRATIONS,
    content::{
        self, ENCODING_RAW, ENCODING_ZSTD, ENCODING_ZSTD_DICT_V1, ENCODING_ZSTD_SEEKABLE,
        SEEKABLE_FRAME_BYTES,
    },
    migration,
};
use proptest::prelude::*;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn setup_db() -> Connection {
    let conn = Connection::open_in_memory().expect("open in-memory SQLite");
    migration::run(&conn, ROOT_MIGRATIONS).expect("run ROOT_MIGRATIONS");
    conn
}

fn sha256_ref(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn seed_watch(conn: &Connection, package: &str, key: &str, revision: i64, value: &Value) {
    conn.execute(
        "INSERT INTO plugin_data (package_id, scope_id, key, revision, value_json)
         VALUES (?1, 'profile', ?2, ?3, ?4)",
        params![package, key, revision, value.to_string()],
    )
    .expect("seed plugin data");
}

fn watch_value(conn: &Connection, package: &str, key: &str) -> (i64, Value) {
    conn.query_row(
        "SELECT revision, value_json FROM plugin_data WHERE package_id = ?1 AND key = ?2",
        params![package, key],
        |row| {
            let revision: i64 = row.get(0)?;
            let value: String = row.get(1)?;
            Ok((revision, serde_json::from_str(&value).expect("stored JSON")))
        },
    )
    .expect("read plugin data")
}

#[test]
fn bot_watches_migrate_to_the_reported_run_only() {
    let conn = Connection::open_in_memory().expect("open in-memory SQLite");
    let split = ROOT_MIGRATIONS
        .iter()
        .position(|migration| migration.version >= 84)
        .expect("migration 84 registered");
    migration::run(&conn, &ROOT_MIGRATIONS[..split]).expect("run migrations before 84");

    let run = "67e55044-10b1-426f-9247-bb680e5fe0c8";
    let old = json!({
        "model": {"connectionId": "connection", "modelId": "model"},
        "thinkingLevel": null,
        "workspace": {"path": "/tmp/workspace"},
        "binding": {"workspaceId": "workspace", "epoch": 1},
        "notified": run,
    });
    seed_watch(&conn, "maka.bot", "ma_hash_watch/worker-a", 3, &old);
    seed_watch(&conn, "maka.bot", "ma_hash_watch/worker-b", 1, &json!({}));
    seed_watch(
        &conn,
        "maka.bot",
        "ma_hash_watch/worker-c",
        2,
        &json!({"notified": "i_0123456789abcdef"}),
    );
    seed_watch(
        &conn,
        "maka.bot",
        "ma_hash_watch/worker-d",
        5,
        &json!({"notified": 42}),
    );
    seed_watch(
        &conn,
        "maka.bot",
        "ma_hash_watch/worker-e",
        6,
        &json!({"notified": "00000000-0000-0000-0000-000000000000"}),
    );
    seed_watch(&conn, "maka.bot", "bot", 2, &json!({"sessionId": "bot"}));
    seed_watch(&conn, "maka.agent.agent", "ma_hash_watch/worker-a", 4, &old);

    migration::run(&conn, ROOT_MIGRATIONS).expect("run migration 84");

    assert_eq!(
        watch_value(&conn, "maka.bot", "ma_hash_watch/worker-a"),
        (4, json!({"notified": run}))
    );
    assert_eq!(
        watch_value(&conn, "maka.bot", "ma_hash_watch/worker-b"),
        (2, json!({}))
    );
    assert_eq!(
        watch_value(&conn, "maka.bot", "ma_hash_watch/worker-c"),
        (3, json!({}))
    );
    assert_eq!(
        watch_value(&conn, "maka.bot", "ma_hash_watch/worker-d"),
        (6, json!({}))
    );
    assert_eq!(
        watch_value(&conn, "maka.bot", "ma_hash_watch/worker-e"),
        (7, json!({}))
    );
    assert_eq!(
        watch_value(&conn, "maka.bot", "bot"),
        (2, json!({"sessionId": "bot"}))
    );
    assert_eq!(
        watch_value(&conn, "maka.agent.agent", "ma_hash_watch/worker-a"),
        (4, old)
    );
}

fn payload_strategy() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        // Small raw regime (< 128 B)
        prop::collection::vec(any::<u8>(), 0..128),
        // JSON-like dict/zstd regime (128 B..=4 KiB)
        (1usize..60, "[a-z0-9_-]{3,16}").prop_map(|(n, token)| {
            let mut out = String::from("{\"kind\":\"event\",\"items\":[");
            for i in 0..n {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&format!(
                    "{{\"id\":{i},\"role\":\"assistant\",\"token\":\"{token}\"}}"
                ));
            }
            out.push_str("]}");
            out.into_bytes()
        }),
        // Medium compressible & incompressible payloads (256 B..=16 KiB)
        prop::collection::vec(any::<u8>(), 256..4096),
        (2usize..80, "[a-zA-Z0-9 ]{8,32}").prop_map(|(reps, seed)| seed.repeat(reps).into_bytes()),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn encode_decode_roundtrip_and_encoding_contract(bytes in payload_strategy()) {
        let encoded = content::encode(&bytes).expect("encode payload");

        prop_assert!(matches!(
            encoded.encoding,
            ENCODING_RAW | ENCODING_ZSTD | ENCODING_ZSTD_DICT_V1 | ENCODING_ZSTD_SEEKABLE
        ));

        if encoded.encoding == ENCODING_RAW {
            prop_assert_eq!(encoded.logical_bytes, None);
            prop_assert_eq!(encoded.payload.as_ref(), bytes.as_slice());
        } else {
            prop_assert_eq!(encoded.logical_bytes, Some(bytes.len() as i64));
            prop_assert!(
                encoded.payload.len() < bytes.len(),
                "compressed payload ({}) must be strictly smaller than raw ({})",
                encoded.payload.len(),
                bytes.len()
            );
        }

        let decoded = content::decode(
            encoded.payload.into_owned(),
            encoded.encoding,
            encoded.logical_bytes,
        )
        .expect("decode payload");
        prop_assert_eq!(decoded, bytes);
    }

    #[test]
    fn sqlite_put_dedup_and_random_range_reads_match_slice(
        payload in payload_strategy(),
        queries in prop::collection::vec((0usize..8192, 0usize..2048), 1..12),
    ) {
        let conn = setup_db();
        let digest = sha256_ref(&payload);
        let id1 = content::put(&conn, &digest, &payload).expect("put payload");
        let id2 = content::put(&conn, &digest, &payload).expect("dedup put");
        prop_assert_eq!(id1, id2);

        let full = content::read(&conn, &digest)
            .expect("read payload")
            .expect("row must exist");
        prop_assert_eq!(&full, &payload);

        let total = payload.len();
        for (raw_offset, len) in queries {
            let offset = if total == 0 { 0 } else { raw_offset % (total + 1) };
            let got = content::read_range_by_id(&conn, id1, offset as u64, len as u64)
                .expect("read_range_by_id");
            let end = offset.saturating_add(len).min(total);
            prop_assert_eq!(&got, &payload[offset..end]);
        }
    }

    #[test]
    fn seekable_multiframe_range_reads_cross_64kib_boundaries(
        seed in "[a-zA-Z0-9_-]{8,24}",
        extra_bytes in 1usize..4096,
        ranges in prop::collection::vec((0usize..150_000, 0usize..8192), 4..16),
    ) {
        // Construct a > 2 * SEEKABLE_FRAME_BYTES compressible blob to exercise multi-frame seekable zstd.
        let target_len = SEEKABLE_FRAME_BYTES * 2 + extra_bytes;
        let mut blob = Vec::with_capacity(target_len + 64);
        let mut idx = 0usize;
        while blob.len() < target_len {
            blob.extend_from_slice(format!("{seed}-{idx:06}\n").as_bytes());
            idx += 1;
        }
        blob.truncate(target_len);

        let conn = setup_db();
        let digest = sha256_ref(&blob);
        let id = content::put(&conn, &digest, &blob).expect("put seekable blob");
        let encoding: i64 = conn
            .query_row("SELECT encoding FROM contents WHERE id=?", [id], |r| r.get(0))
            .expect("query encoding");
        prop_assert_eq!(encoding, ENCODING_ZSTD_SEEKABLE);

        // Always test exact 64 KiB boundary straddles plus arbitrary proptest ranges.
        let mut all_ranges = vec![
            (0usize, 0usize),
            (SEEKABLE_FRAME_BYTES - 37, 128),
            (SEEKABLE_FRAME_BYTES, 64),
            (SEEKABLE_FRAME_BYTES * 2 - 19, 64),
            (blob.len(), 16),
        ];
        all_ranges.extend(ranges);

        for (raw_off, len) in all_ranges {
            let off = raw_off.min(blob.len());
            let got = content::read_range_by_id(&conn, id, off as u64, len as u64)
                .expect("seekable range read");
            let end = off.saturating_add(len).min(blob.len());
            prop_assert_eq!(&got, &blob[off..end]);
        }
    }

    #[test]
    fn legacy_recompression_preserves_bytes_and_is_idempotent(
        payloads in prop::collection::vec(payload_strategy(), 1..8),
        batch_bytes in 512usize..65536,
    ) {
        let conn = setup_db();
        let mut expected: Vec<(String, Vec<u8>)> = Vec::new();
        for payload in payloads {
            let digest = sha256_ref(&payload);
            if expected.iter().any(|(d, _)| d == &digest) {
                continue;
            }
            conn.execute(
                "INSERT INTO contents(content_sha256, payload, encoding, logical_bytes) VALUES(?1, ?2, 0, NULL)",
                params![&digest, &payload],
            )
            .expect("seed legacy raw row");
            expected.push((digest, payload));
        }

        let max_id: i64 = conn
            .query_row("SELECT COALESCE(MAX(id), 0) FROM contents", [], |r| r.get(0))
            .expect("max id");
        conn.execute(
            "UPDATE content_recompression_state SET cursor_id = 0, target_max_id = ?1 WHERE singleton = 1",
            [max_id],
        )
        .expect("set recompress target");

        let mut passes = 0usize;
        loop {
            passes += 1;
            prop_assert!(passes <= 64, "recompression failed to converge");
            let report = content::recompress_legacy_batch(&conn, batch_bytes)
                .expect("recompress_legacy_batch");
            if report.done {
                break;
            }
        }

        for (digest, original) in &expected {
            let decoded = content::read(&conn, digest)
                .expect("read after recompress")
                .expect("row must remain readable");
            prop_assert_eq!(&decoded, original);
        }

        // Subsequent pass must be an immediate idempotent no-op.
        let noop = content::recompress_legacy_batch(&conn, batch_bytes).expect("idempotent pass");
        prop_assert!(noop.done);
        prop_assert_eq!(noop.recompressed, 0);
    }
}

#[tokio::test]
async fn sparse_content_packs_repack_reclaims_dead_bytes_and_preserves_live_reads() {
    use maka_event_log::{
        RootStore,
        connection::Query,
        root::{RootNamespaces, RootOwner},
    };
    use sha2::{Digest, Sha256};
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let owner = RootOwner::create(
        &base.join("root"),
        &RootNamespaces {
            ownership: base.join("owners"),
            control: base.join("control"),
        },
    )
    .unwrap();
    let root = Arc::new(
        RootStore::open(Arc::new(owner), maka_event_log::ROOT_MIGRATIONS)
            .await
            .unwrap(),
    );

    let mut blobs = Vec::new();
    let shared_prefix = r#"{"kind":"tool_result","tool":"shell","cwd":"/Users/dev/project","status":"ok","env":{"LANG":"en_US.UTF-8","TERM":"xterm-256color","CARGO_INCREMENTAL":"0"},"headers":{"content-type":"application/json; charset=utf-8","x-trace-schema":"v2","x-runtime":"maka-event-log"},"output":""#;
    for i in 0..64usize {
        let mut raw = format!(r#"{shared_prefix}entry-{i}:"#).into_bytes();
        let mut h = Sha256::digest(format!("seed-{i}").as_bytes()).to_vec();
        for _ in 0..12 {
            raw.extend_from_slice(hex::encode(&h).as_bytes());
            h = Sha256::digest(&h).to_vec();
        }
        raw.extend_from_slice(br#""}"#);
        let digest = format!("sha256:{}", hex::encode(Sha256::digest(&raw)));
        blobs.push((digest, raw));
    }

    let writer = root.data_writer().unwrap();
    struct InsertBlobs(Vec<(String, Vec<u8>)>);
    impl maka_event_log::writeback::Statement for InsertBlobs {
        type Value = Vec<i64>;
        type Output = Vec<i64>;
        fn execute(
            &self,
            c: &rusqlite::Connection,
        ) -> Result<maka_event_log::writeback::Prepared<Self::Value>, maka_event_log::StoreError>
        {
            let mut ids = Vec::with_capacity(self.0.len());
            for (digest, raw) in &self.0 {
                ids.push(content::put(c, digest, raw)?);
            }
            Ok(maka_event_log::writeback::Prepared {
                value: ids,
                notification: Default::default(),
                changed: true,
            })
        }
        fn committed(value: Self::Value) -> Self::Output {
            value
        }
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }
    let ids = writer.write(InsertBlobs(blobs.clone())).await.unwrap();

    // Pack all 48 rows into content_packs.
    root.compact_storage().await.unwrap();

    struct PackStats;
    impl Query for PackStats {
        type Output = (i64, i64, i64);
        fn execute(
            self,
            c: &rusqlite::Connection,
        ) -> Result<Self::Output, maka_event_log::StoreError> {
            let pack_count: i64 = c.query_row(
                "SELECT COUNT(*) FROM content_packs WHERE owned_by_apps = 0",
                [],
                |r| r.get(0),
            )?;
            let pack_bytes: i64 = c.query_row(
                "SELECT COALESCE(SUM(length(payload)), 0) FROM content_packs WHERE owned_by_apps = 0",
                [],
                |r| r.get(0),
            )?;
            let max_pack_id: i64 = c.query_row(
                "SELECT COALESCE(MAX(id), 0) FROM content_packs WHERE owned_by_apps = 0",
                [],
                |r| r.get(0),
            )?;
            Ok((pack_count, pack_bytes, max_pack_id))
        }
    }

    let (packs_before, bytes_before, old_pack_id) = writer.query(PackStats).await.unwrap();
    assert_eq!(packs_before, 1);
    assert!(bytes_before > 10_000);

    // Delete 42 of the 48 packed rows (leaving only 6 live rows = 12.5% live -> triggers repack!).
    struct DeleteIds(Vec<i64>);
    impl maka_event_log::writeback::Statement for DeleteIds {
        type Value = ();
        type Output = ();
        fn execute(
            &self,
            c: &rusqlite::Connection,
        ) -> Result<maka_event_log::writeback::Prepared<()>, maka_event_log::StoreError> {
            for &id in &self.0 {
                c.execute("DELETE FROM contents WHERE id = ?1", [id])?;
            }
            Ok(maka_event_log::writeback::Prepared {
                value: (),
                notification: Default::default(),
                changed: true,
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }
    writer.write(DeleteIds(ids[6..].to_vec())).await.unwrap();

    // compact_storage() must repack the sparse pack into a strictly smaller fresh pack and delete old_pack_id.
    root.compact_storage().await.unwrap();

    let (packs_after, bytes_after, new_pack_id) = writer.query(PackStats).await.unwrap();
    assert_eq!(packs_after, 1);
    assert!(
        new_pack_id > old_pack_id,
        "sparse pack must be replaced by a fresh pack"
    );
    assert!(
        bytes_after * 3 < bytes_before,
        "repacked pack ({bytes_after} B) must be far smaller than fragmented pack ({bytes_before} B)"
    );

    // Every surviving row must still decode bit-for-bit via both content::read and SQL UDF.
    struct VerifyLive(Vec<(String, Vec<u8>)>);
    impl Query for VerifyLive {
        type Output = ();
        fn execute(self, c: &rusqlite::Connection) -> Result<(), maka_event_log::StoreError> {
            for (digest, expected) in &self.0 {
                let via_read = content::read(c, digest)?.expect("surviving content readable");
                assert_eq!(&via_read, expected);
                let via_sql: Vec<u8> = c.query_row(
                    "SELECT maka_content_bytes(payload, encoding) FROM contents WHERE content_sha256 = ?1",
                    [digest],
                    |r| r.get(0),
                )?;
                assert_eq!(&via_sql, expected);
            }
            Ok(())
        }
    }
    writer.query(VerifyLive(blobs[..6].to_vec())).await.unwrap();
}
