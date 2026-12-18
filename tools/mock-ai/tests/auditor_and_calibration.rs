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

//! Verification tests for `RuntimeAuditor`, `DiagnosticBundle`, and cassette calibration.

use maka_mock_ai::{
    AuditCategory, DIAGNOSTIC_LINE_PREFIX, DIAGNOSTIC_SCHEMA_VERSION, DiagnosticBundle,
    RuntimeAuditConfig, RuntimeAuditor, ViolationKind, WatchdogSnapshot,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;

#[test]
fn runtime_auditor_flags_watchdog_storage_resource_and_custom_violations() {
    let dir = std::env::temp_dir().join(format!("maka-auditor-test-{}", fastrand::u64(..)));
    std::fs::create_dir_all(&dir).unwrap();
    let bad_db = dir.join("corrupt.sqlite");
    std::fs::write(&bad_db, b"not a sqlite file at all").unwrap();

    let good_db = dir.join("good.sqlite");
    let mut good_bytes = b"SQLite format 3\0".to_vec();
    good_bytes.resize(4096, 0);
    std::fs::write(&good_db, &good_bytes).unwrap();
    let wal = dir.join("good.sqlite-wal");
    std::fs::write(&wal, b"uncheckpointed wal bytes").unwrap();

    let mut by_kind = HashMap::new();
    by_kind.insert(ViolationKind::DuplicateToolResult, 2);
    let snapshot = WatchdogSnapshot {
        total_violations: 2,
        by_kind,
        recent: Vec::new(),
    };

    let mut auditor = RuntimeAuditor::new(RuntimeAuditConfig {
        require_zero_watchdog_violations: true,
        allowed_watchdog_kinds: Vec::new(),
        max_rss_kib: Some(100_000),
        max_fd_delta: Some(4),
        max_shutdown_ms: Some(500),
        require_valid_sqlite_headers: true,
        require_clean_wal_checkpoint: true,
    });
    auditor
        .audit_watchdog(snapshot)
        .audit_sqlite_file(&bad_db)
        .audit_sqlite_file(&good_db)
        .audit_rss_kib(150_000)
        .audit_fd_delta(9)
        .audit_shutdown_latency(Duration::from_millis(850))
        .record_check(
            "event_log_monotonic",
            false,
            "sequence regressed",
            json!({"seq": 4}),
        );

    let report = auditor.finish();
    assert!(!report.passed);
    assert_eq!(report.error_count(), 7);
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.category == AuditCategory::Protocol)
    );
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.code == "storage::invalid_sqlite_header")
    );
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.code == "storage::uncheckpointed_sidecar")
    );
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.code == "resources::rss_ceiling_exceeded")
    );
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.code == "resources::fd_leak")
    );
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.code == "processes::shutdown_timeout")
    );
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.code == "invariant::event_log_monotonic")
    );

    let bundle = DiagnosticBundle::from_audit("micro_chaos_demo", Some(42), report);
    assert_eq!(bundle.schema_version, DIAGNOSTIC_SCHEMA_VERSION);
    assert_eq!(bundle.seed, Some(42));
    assert!(!bundle.shrunk_event_sequence.is_empty());

    let line = bundle.to_json_line().unwrap();
    assert!(line.starts_with(DIAGNOSTIC_LINE_PREFIX));
    let parsed: Value = serde_json::from_str(&line[DIAGNOSTIC_LINE_PREFIX.len()..]).unwrap();
    assert_eq!(parsed["scenario"], "micro_chaos_demo");
    assert_eq!(parsed["seed"], 42);

    let out_dir = dir.join("diag");
    let written_a = bundle.write_to_dir(&out_dir).unwrap();
    let written_b = bundle.write_to_dir(&out_dir).unwrap();
    assert!(written_a.is_file());
    assert!(written_b.is_file());
    assert_ne!(
        written_a, written_b,
        "back-to-back diagnostic bundles must not overwrite each other"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn runtime_auditor_strict_fails_closed_on_missing_or_empty_state_root_and_uncheckpointed_wal() {
    let base = std::env::temp_dir().join(format!("maka-auditor-strict-{}", fastrand::u64(..)));
    let missing = base.join("does-not-exist");
    let mut a1 = RuntimeAuditor::strict();
    a1.audit_state_root_dir(&missing);
    let r1 = a1.finish();
    assert!(!r1.passed);
    assert!(
        r1.findings
            .iter()
            .any(|f| f.code == "storage::missing_state_root")
    );

    let empty = base.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let mut a2 = RuntimeAuditor::strict();
    a2.audit_state_root_dir(&empty);
    let r2 = a2.finish();
    assert!(!r2.passed);
    assert!(
        r2.findings
            .iter()
            .any(|f| f.code == "storage::no_sqlite_files_found")
    );

    let dirty = base.join("dirty");
    std::fs::create_dir_all(&dirty).unwrap();
    let mut good_bytes = b"SQLite format 3\0".to_vec();
    good_bytes.resize(4096, 0);
    std::fs::write(dirty.join("state.sqlite"), &good_bytes).unwrap();
    std::fs::write(dirty.join("state.sqlite-wal"), b"dirty wal").unwrap();
    let mut a3 = RuntimeAuditor::strict();
    a3.audit_state_root_dir(&dirty)
        .audit_shutdown_latency(Duration::from_secs(45));
    let r3 = a3.finish();
    assert!(!r3.passed);
    assert!(
        r3.findings
            .iter()
            .any(|f| f.code == "storage::uncheckpointed_sidecar")
    );
    assert!(
        r3.findings
            .iter()
            .any(|f| f.code == "processes::shutdown_timeout")
    );
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn runtime_auditor_passes_clean_run_with_allowlisted_fault() {
    let mut by_kind = HashMap::new();
    by_kind.insert(ViolationKind::AbandonedStream, 1);
    let snapshot = WatchdogSnapshot {
        total_violations: 1,
        by_kind,
        recent: Vec::new(),
    };
    let mut auditor = RuntimeAuditor::new(RuntimeAuditConfig {
        allowed_watchdog_kinds: vec![ViolationKind::AbandonedStream],
        max_rss_kib: Some(256_000),
        max_fd_delta: Some(8),
        max_shutdown_ms: Some(1_000),
        ..Default::default()
    });
    auditor
        .audit_watchdog(snapshot)
        .audit_rss_kib(120_000)
        .audit_fd_delta(2)
        .audit_shutdown_latency(Duration::from_millis(120))
        .record_check("sqlite_quick_check", true, "ok", json!({}));

    let report = auditor.finish();
    assert!(report.passed);
    assert_eq!(report.error_count(), 0);
}

#[cfg(feature = "proxy")]
#[test]
fn cassette_calibration_passes_valid_exchanges_and_catches_wire_drift() {
    use maka_mock_ai::Protocol;
    use maka_mock_ai::proxy::{
        ExchangeKind, ExchangeOutcome, RecordedExchange, TimedChunk, calibrate_exchanges,
    };
    use std::collections::BTreeMap;

    let sse_headers = BTreeMap::from([("content-type".into(), "text/event-stream".into())]);
    let json_headers = BTreeMap::from([("content-type".into(), "application/json".into())]);
    let valid_exchanges = vec![
        RecordedExchange {
            kind: ExchangeKind::Http,
            fingerprint: "fp1".into(),
            fingerprint_version: 2,
            method: "POST".into(),
            path: "/v1/chat/completions".into(),
            protocol: Some(Protocol::OpenaiChatCompletions),
            scope_lane: None,
            model: "gpt-4.1".into(),
            request_headers: BTreeMap::new(),
            request_body: json!({
                "model": "gpt-4.1",
                "stream": true,
                "messages": [{ "role": "user", "content": "hi" }]
            }),
            status: 200,
            outcome: ExchangeOutcome::Completed,
            response_headers: sse_headers.clone(),
            chunks: vec![
                TimedChunk::from_bytes(
                    0,
                    b"data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-4.1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"}}]}\n\n",
                ),
                TimedChunk::from_bytes(
                    5,
                    b"data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-4.1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                ),
            ],
        },
        RecordedExchange {
            kind: ExchangeKind::Http,
            fingerprint: "fp2".into(),
            fingerprint_version: 2,
            method: "POST".into(),
            path: "/v1/messages".into(),
            protocol: Some(Protocol::AnthropicMessages),
            scope_lane: None,
            model: "claude-sonnet-4-5".into(),
            request_headers: BTreeMap::new(),
            request_body: json!({
                "model": "claude-sonnet-4-5",
                "stream": true,
                "messages": [{ "role": "user", "content": "hi" }]
            }),
            status: 200,
            outcome: ExchangeOutcome::Completed,
            response_headers: sse_headers.clone(),
            chunks: vec![TimedChunk::from_bytes(
                0,
                b"data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-sonnet-4-5\",\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\ndata: {\"type\":\"message_stop\"}\n\n",
            )],
        },
        RecordedExchange {
            kind: ExchangeKind::Http,
            fingerprint: "fp3".into(),
            fingerprint_version: 2,
            method: "POST".into(),
            path: "/v1/responses".into(),
            protocol: Some(Protocol::OpenaiResponsesHttp),
            scope_lane: None,
            model: "gpt-4.1".into(),
            request_headers: BTreeMap::new(),
            request_body: json!({
                "model": "gpt-4.1",
                "stream": true,
                "input": [{ "role": "user", "content": "hi" }]
            }),
            status: 200,
            outcome: ExchangeOutcome::Completed,
            response_headers: sse_headers.clone(),
            chunks: vec![TimedChunk::from_bytes(
                0,
                b"data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"model\":\"gpt-4.1\",\"created_at\":1700000000}}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"usage\":{\"input_tokens\":5,\"output_tokens\":2}}}\n\n",
            )],
        },
        RecordedExchange {
            kind: ExchangeKind::Http,
            fingerprint: "fp4".into(),
            fingerprint_version: 2,
            method: "POST".into(),
            path: "/v1/responses".into(),
            protocol: Some(Protocol::OpenaiResponsesHttp),
            scope_lane: None,
            model: "gpt-4.1".into(),
            request_headers: BTreeMap::new(),
            request_body: json!({
                "model": "gpt-4.1",
                "stream": true,
                "input": [{ "role": "user", "content": "hi" }]
            }),
            status: 429,
            outcome: ExchangeOutcome::Completed,
            response_headers: json_headers,
            chunks: vec![TimedChunk::from_bytes(
                0,
                b"{\"error\":{\"message\":\"rate limited\",\"type\":\"rate_limit_error\"}}",
            )],
        },
    ];

    let clean = calibrate_exchanges("valid.ndjson", &valid_exchanges);
    assert!(clean.passed(), "expected zero drifts: {:?}", clean.drifts);
    assert_eq!(clean.calibrated, 4);

    // Regression test 1: Chat Completions HTTP 200 SSE stream with text delta but missing finish_reason
    // emits Ok([Event::Error, Event::Finish(Stop::Error)]) on EOF and MUST fail calibration.
    let mut missing_finish = valid_exchanges[0].clone();
    missing_finish.chunks = vec![TimedChunk::from_bytes(
        0,
        b"data: {\"id\":\"chatcmpl-trunc\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-4.1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"}}]}\n\n",
    )];
    let trunc_report = calibrate_exchanges("missing_finish.ndjson", &[missing_finish]);
    assert!(
        !trunc_report.passed(),
        "Chat Completions stream missing finish_reason must be flagged as drift"
    );
    assert!(
        trunc_report
            .drifts
            .iter()
            .any(|d| d.kind == "sse_protocol_error_event"),
        "expected sse_protocol_error_event, got: {:?}",
        trunc_report.drifts
    );

    // Regression test 2: Anthropic HTTP 200 SSE premature EOF after message_start only (no message_stop)
    // must fail calibration with sse_protocol_missing_finish.
    let mut anthropic_start_only = valid_exchanges[1].clone();
    anthropic_start_only.chunks = vec![TimedChunk::from_bytes(
        0,
        b"data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_eof1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-sonnet-4-5\",\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\n",
    )];
    let ant_start_report =
        calibrate_exchanges("anthropic_start_only.ndjson", &[anthropic_start_only]);
    assert!(
        !ant_start_report.passed(),
        "Anthropic stream with message_start only must fail calibration"
    );
    assert!(
        ant_start_report
            .drifts
            .iter()
            .any(|d| d.kind == "sse_protocol_missing_finish"),
        "expected sse_protocol_missing_finish, got: {:?}",
        ant_start_report.drifts
    );

    // Regression test 3: Anthropic HTTP 200 SSE premature EOF after text delta (no message_stop)
    // synthesizes Stop::Interrupted in stream.finish() and must fail calibration.
    let mut anthropic_interrupted = valid_exchanges[1].clone();
    anthropic_interrupted.chunks = vec![TimedChunk::from_bytes(
        0,
        b"data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_eof2\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-sonnet-4-5\",\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}\n\n",
    )];
    let ant_int_report =
        calibrate_exchanges("anthropic_interrupted.ndjson", &[anthropic_interrupted]);
    assert!(
        !ant_int_report.passed(),
        "Anthropic stream cut off mid-text without message_stop must fail calibration"
    );
    assert!(
        ant_int_report
            .drifts
            .iter()
            .any(|d| d.kind == "sse_protocol_error_event"),
        "expected sse_protocol_error_event for Stop::Interrupted, got: {:?}",
        ant_int_report.drifts
    );

    // Regression test 4: Completed HTTP 200 inference response returning HTML (e.g. proxy login page)
    // must fail calibration instead of skipping SSE/JSON decoding silently.
    let mut html_login_page = valid_exchanges[2].clone();
    html_login_page.response_headers =
        BTreeMap::from([("content-type".into(), "text/html; charset=utf-8".into())]);
    html_login_page.chunks = vec![TimedChunk::from_bytes(
        0,
        b"<!doctype html><html><body>Sign in</body></html>",
    )];
    let html_report = calibrate_exchanges("html_login.ndjson", &[html_login_page]);
    assert!(
        !html_report.passed(),
        "Completed HTTP 200 text/html inference response must fail calibration"
    );
    assert!(
        html_report
            .drifts
            .iter()
            .any(|d| d.kind == "unsupported_response_content_type"),
        "expected unsupported_response_content_type, got: {:?}",
        html_report.drifts
    );

    let mut drifted = valid_exchanges;
    drifted[0].chunks = vec![TimedChunk::from_bytes(
        0,
        b"data: {\"unexpected_upstream_schema\":true}\n\n",
    )];
    drifted[2].chunks = vec![TimedChunk::from_bytes(
        0,
        b"data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"model\":\"gpt-4.1\"}}\n\n",
    )];
    drifted[3].chunks = vec![TimedChunk::from_bytes(0, b"{\"weird\":123}")];
    let bad = calibrate_exchanges("drifted.ndjson", &drifted);
    assert!(!bad.passed());
    assert!(bad.drifts.iter().any(|d| d.kind == "sse_event_shape_drift"));
    assert!(
        bad.drifts
            .iter()
            .any(|d| d.kind == "sse_protocol_decode_drift"),
        "expected Responses truncated stream to fail real decoder: {:?}",
        bad.drifts
    );
    assert!(
        bad.drifts
            .iter()
            .any(|d| d.kind == "error_response_shape_drift"),
        "expected malformed 429 error envelope to be flagged: {:?}",
        bad.drifts
    );
}
