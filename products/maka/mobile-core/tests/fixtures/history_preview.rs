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

use super::preview_fixture;
use base64::{Engine, engine::general_purpose::STANDARD};
use nsh_engine::HostChannel;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;

fn image() -> Vec<u8> {
    let mut png = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=").unwrap();
    png.resize(32836, 0);
    png
}

fn source(through: u64) -> Value {
    json!({
        "kind":"history", "through":through, "attachmentIndex":0,
        "position":{"kind":"live","sequence":3,"fact":"five","itemIndex":1}
    })
}

fn page(through: u64, offset: usize, png: &[u8]) -> Value {
    let end = (offset + 32768).min(png.len());
    json!({"value":{
        "kind":"ready", "source":source(through), "offset":offset,
        "data":STANDARD.encode(&png[offset..end]), "totalBytes":png.len(),
        "mimeType":"image/png", "digest":format!("sha256:{}", hex::encode(Sha256::digest(png)))
    }})
}

fn assert_request(query: &Value, through: u64, offset: usize) {
    assert_eq!(
        query,
        &json!({
            "rootId":"root", "generation":1, "endpoint":"agent", "method":"attachmentImage",
            "input":{"sessionId":"chat", "source":source(through), "offset":offset}
        })
    );
}

#[test]
fn visible_row_keeps_its_download_when_other_rows_scroll() {
    let host = HostChannel::new();
    let (send, reads) = std::sync::mpsc::channel();
    host.handle("ios.hostQuery", move |call| send.send(call).unwrap());
    let mut app = preview_fixture("tests/historyPreview.tsx", host);
    app.wait_for("role:button[Show]").unwrap();
    let png = image();
    app.press("role:button[Show]").unwrap();
    let first = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(first.data(), 20, 0);
    first.resolve(page(20, 0, &png));
    let second = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(second.data(), 20, 32768);

    app.press("role:button[Scroll]").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(reads.try_recv().is_err(), "scroll restarted the download");
    second.resolve(page(20, 32768, &png));
    app.wait_for("text:inline ready").unwrap();
    assert!(reads.try_recv().is_err());
}

#[test]
fn inline_download_is_handed_to_gallery_and_back() {
    let host = HostChannel::new();
    let (send, reads) = std::sync::mpsc::channel();
    host.handle("ios.hostQuery", move |call| send.send(call).unwrap());
    let mut app = preview_fixture("tests/historyPreview.tsx", host);
    app.wait_for("role:button[Show]").unwrap();
    let png = image();
    app.press("role:button[Show]").unwrap();
    let first = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(first.data(), 20, 0);
    first.resolve(page(20, 0, &png));
    let second = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(second.data(), 20, 32768);
    app.press("role:button[Open]").unwrap();
    app.wait_for("text:gallery loading").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(reads.try_recv().is_err(), "opening restarted the download");
    app.press("role:button[Close]").unwrap();
    app.wait_for("text:gallery closed").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(reads.try_recv().is_err(), "closing restarted the download");
    second.resolve(page(20, 32768, &png));
    app.wait_for("text:inline ready").unwrap();
    assert!(reads.try_recv().is_err());
}

#[test]
fn old_gallery_result_cannot_authorize_a_new_history_fence() {
    let host = HostChannel::new();
    let (send, reads) = std::sync::mpsc::channel();
    host.handle("ios.hostQuery", move |call| send.send(call).unwrap());
    let mut app = preview_fixture("tests/historyPreview.tsx", host);
    app.wait_for("role:button[Show]").unwrap();
    let png = image();
    app.press("role:button[Show]").unwrap();
    let first = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(first.data(), 20, 0);
    first.resolve(page(20, 0, &png));
    let second = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(second.data(), 20, 32768);
    app.press("role:button[Open]").unwrap();
    app.wait_for("text:gallery loading").unwrap();
    assert!(reads.try_recv().is_err());
    app.press("role:button[Advance]").unwrap();
    app.wait_for("text:fence 21").unwrap();
    second.resolve(page(20, 32768, &png));
    app.wait_for("text:gallery ready").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(app.shows("new fence clean"));
    assert!(app.shows("inline loading"));

    app.press("role:button[Close]").unwrap();
    let next = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(next.data(), 21, 0);
    next.resolve(json!({"value":{"kind":"missing"}}));
    app.wait_for("text:inline failed").unwrap();
    assert!(app.shows("new fence clean"));
    assert!(reads.try_recv().is_err());
}

#[test]
fn gallery_download_is_handed_to_a_newly_visible_history_row() {
    let host = HostChannel::new();
    let (send, reads) = std::sync::mpsc::channel();
    host.handle("ios.hostQuery", move |call| send.send(call).unwrap());
    let mut app = preview_fixture("tests/historyPreview.tsx", host);
    app.wait_for("role:button[Show]").unwrap();
    let png = image();
    app.press("role:button[Open]").unwrap();
    let first = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(first.data(), 20, 0);
    first.resolve(page(20, 0, &png));
    let second = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(second.data(), 20, 32768);
    app.press("role:button[Show]").unwrap();
    app.press("role:button[Close]").unwrap();
    app.wait_for("text:gallery closed").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(reads.try_recv().is_err(), "closing restarted the download");
    second.resolve(page(20, 32768, &png));
    app.wait_for("text:inline ready").unwrap();
    assert!(reads.try_recv().is_err());
}

#[test]
fn opening_a_new_fence_does_not_adopt_the_old_fences_inflight_read() {
    let host = HostChannel::new();
    let (send, reads) = std::sync::mpsc::channel();
    host.handle("ios.hostQuery", move |call| send.send(call).unwrap());
    let mut app = preview_fixture("tests/historyPreview.tsx", host);
    app.wait_for("role:button[Show]").unwrap();
    let png = image();
    app.press("role:button[Show]").unwrap();
    let first = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(first.data(), 20, 0);
    first.resolve(page(20, 0, &png));
    let old = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(old.data(), 20, 32768);
    app.press("role:button[Advance]").unwrap();
    app.wait_for("text:fence 21").unwrap();
    app.press("role:button[Open]").unwrap();
    let next = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(next.data(), 21, 0);
    next.resolve(json!({"value":{"kind":"missing"}}));
    app.wait_for("text:gallery failed").unwrap();
    app.wait_for("text:inline failed").unwrap();
    old.resolve(page(20, 32768, &png));
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(app.shows("gallery failed"));
    assert!(app.shows("inline failed"));
    assert!(app.shows("new fence clean"));
    assert!(reads.try_recv().is_err());
}
