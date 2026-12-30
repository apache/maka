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

#[test]
fn streaming_fences_keep_assembly_but_require_the_latest_authorization() {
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
    app.press("role:button[Advance]").unwrap();
    app.press("role:button[Advance]").unwrap();
    app.wait_for("text:fence 22").unwrap();
    second.resolve(page(20, 32768, &png));
    let probe = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(probe.data(), 22, 0);
    assert!(app.shows("inline loading"));
    probe.resolve(page(22, 0, &png));
    app.wait_for("text:inline ready").unwrap();
    assert!(reads.try_recv().is_err());
}

#[test]
fn newer_gallery_reuses_assembly_only_after_its_own_fence_authorizes_it() {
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
    app.press("role:button[Advance]").unwrap();
    app.press("role:button[Open]").unwrap();
    let probe = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(probe.data(), 21, 0);
    probe.resolve(page(21, 0, &png));
    app.wait_for("text:gallery loading").unwrap();
    assert!(app.shows("inline loading"));
    second.resolve(page(20, 32768, &png));
    app.wait_for("text:gallery ready").unwrap();
    app.wait_for("text:inline ready").unwrap();
    assert!(reads.try_recv().is_err());
}

#[test]
fn fullscreen_decode_failure_marks_the_matching_visible_row_failed() {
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
    second.resolve(page(20, 32768, &png));
    app.wait_for("text:inline ready").unwrap();
    app.press("role:button[Open]").unwrap();
    app.wait_for("text:gallery ready").unwrap();
    app.press("role:button[Decode failure]").unwrap();
    app.wait_for("text:gallery failed").unwrap();
    app.wait_for("text:inline failed").unwrap();
    app.press("role:button[Close]").unwrap();
    assert!(app.shows("inline failed"));
    assert!(reads.try_recv().is_err());
}

#[test]
fn old_gallery_decode_failure_does_not_poison_a_new_fence() {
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
    second.resolve(page(20, 32768, &png));
    app.wait_for("text:inline ready").unwrap();
    app.press("role:button[Open]").unwrap();
    app.wait_for("text:gallery ready").unwrap();
    app.press("role:button[Advance]").unwrap();
    app.wait_for("text:fence 21").unwrap();
    app.press("role:button[Decode failure]").unwrap();
    app.wait_for("text:gallery failed").unwrap();
    let first = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(first.data(), 21, 0);
    first.resolve(page(21, 0, &png));
    let second = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(second.data(), 21, 32768);
    second.resolve(page(21, 32768, &png));
    app.wait_for("text:inline ready").unwrap();
    assert!(reads.try_recv().is_err());
}

#[test]
fn newer_gallery_with_changed_digest_downloads_the_authorized_bytes() {
    let host = HostChannel::new();
    let (send, reads) = std::sync::mpsc::channel();
    host.handle("ios.hostQuery", move |call| send.send(call).unwrap());
    let mut app = preview_fixture("tests/historyPreview.tsx", host);
    app.wait_for("role:button[Show]").unwrap();
    let png = image();
    let mut changed = png.clone();
    *changed.last_mut().unwrap() = 1;
    app.press("role:button[Show]").unwrap();
    let first = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(first.data(), 20, 0);
    first.resolve(page(20, 0, &png));
    let old = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(old.data(), 20, 32768);
    app.press("role:button[Advance]").unwrap();
    app.press("role:button[Open]").unwrap();
    let probe = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(probe.data(), 21, 0);
    probe.resolve(page(21, 0, &changed));
    let second = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(second.data(), 21, 32768);
    old.resolve(page(20, 32768, &png));
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(app.shows("gallery loading"));
    assert!(app.shows("inline loading"));
    second.resolve(page(21, 32768, &changed));
    app.wait_for("text:gallery ready").unwrap();
    app.wait_for("text:inline ready").unwrap();
    assert!(reads.try_recv().is_err());
}

fn menu_fixture() -> (
    nsh_testing::Headless,
    std::sync::mpsc::Receiver<nsh_engine::HostCall>,
    nsh_core::NodeId,
) {
    use nsh_core::{MountItem, NodeId, platform::CONTEXT_MENU_COMPONENT};
    use std::sync::{Arc, Mutex};

    let host = HostChannel::new();
    let (send, reads) = std::sync::mpsc::channel();
    host.handle("ios.hostQuery", move |call| send.send(call).unwrap());
    let mut app = super::preview_fixture_platform("tests/historyPreview.tsx", host, true);
    let menu = Arc::new(Mutex::new(None::<NodeId>));
    let observed = menu.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::Component { id, name } = item {
                if &**name == CONTEXT_MENU_COMPONENT {
                    *observed.lock().unwrap() = Some(*id);
                }
            }
        }
    });
    app.wait_for("role:button[Show]").unwrap();

    let id = menu.lock().unwrap().expect("native context menu mounted");
    (app, reads, id)
}

// UIKit's ContextMenu is a zero-size native component, not a hit-testable view.
fn menu_event(app: &mut nsh_testing::Headless, id: nsh_core::NodeId, name: &str, data: Value) {
    app.engine().control().dispatch_event(
        id,
        nsh_core::EventKind::NativeEvent,
        nsh_core::EventPayload::Native {
            name: name.into(),
            data,
        },
    );
    app.settle();
}

#[test]
fn menu_preview_uses_the_current_fence_after_native_dismissal() {
    let (mut app, reads, menu) = menu_fixture();
    app.press("role:button[Show]").unwrap();
    let old = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(old.data(), 20, 0);

    menu_event(&mut app, menu, "open", json!("touch"));
    app.send_host_event("test.advance", json!(null)).unwrap();
    app.wait_for("text:fence 21").unwrap();
    menu_event(&mut app, menu, "close", json!(null));
    menu_event(&mut app, menu, "select", json!("open"));
    let current = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(current.data(), 21, 0);
    current.resolve(json!({"value":{"kind":"missing"}}));
    app.wait_for("text:gallery failed").unwrap();
    old.resolve(page(20, 0, &image()));
    assert!(reads.try_recv().is_err());
}

#[test]
fn loaded_history_is_not_exposed_if_the_new_fence_fails_revalidation() {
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
    second.resolve(page(20, 32768, &png));
    app.wait_for("text:inline ready").unwrap();
    app.press("role:button[Advance]").unwrap();
    app.wait_for("text:fence 21").unwrap();
    let probe = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(probe.data(), 21, 0);
    app.wait_for("text:inline loading").unwrap();
    probe.resolve(json!({"value":{"kind":"missing"}}));
    app.wait_for("text:inline failed").unwrap();
    assert!(reads.try_recv().is_err());
    // A stale gallery can still evict its own URL after the current row failed.
    app.press("role:button[Original]").unwrap();
    app.wait_for("text:gallery ready").unwrap();
    app.press("role:button[Decode failure]").unwrap();
    app.wait_for("text:gallery failed").unwrap();
    assert!(app.shows("inline failed"));
    assert!(reads.try_recv().is_err());
}

#[test]
fn reopening_while_the_previous_gallery_probe_is_pending_uses_the_new_probe() {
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
    app.press("role:button[Advance]").unwrap();
    app.press("role:button[Open]").unwrap();
    let stale = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(stale.data(), 21, 0);
    second.resolve(page(20, 32768, &png));
    app.wait_for("role:button[Original]").unwrap();
    assert!(app.shows("gallery loading"));
    app.press("role:button[Close]").unwrap();
    app.press("role:button[Open]").unwrap();
    let current = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(current.data(), 21, 0);
    stale.resolve(json!({"value":{"kind":"missing"}}));
    app.wait_for("text:gallery loading").unwrap();
    current.resolve(page(21, 0, &png));
    app.wait_for("text:gallery ready").unwrap();
    app.wait_for("text:inline ready").unwrap();
    assert!(reads.try_recv().is_err());
}

#[test]
fn closing_after_a_fence_advance_keeps_the_partial_image_for_the_bubble() {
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
    app.press("role:button[Advance]").unwrap();
    app.press("role:button[Close]").unwrap();
    app.wait_for("text:gallery closed").unwrap();
    assert!(reads.try_recv().is_err(), "closing restarted the read");
    second.resolve(page(20, 32768, &png));
    let probe = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(probe.data(), 21, 0);
    assert!(app.shows("inline loading"));
    probe.resolve(page(21, 0, &png));
    app.wait_for("text:inline ready").unwrap();
    assert!(reads.try_recv().is_err());
}

#[test]
fn menu_share_requires_the_current_fence_and_survives_a_fence_bump() {
    let (mut app, reads, menu) = menu_fixture();
    app.call_fake("nsh-extra/share", "hold", &[]).unwrap();
    let png = image();
    app.press("role:button[Show]").unwrap();
    let first = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(first.data(), 20, 0);
    first.resolve(page(20, 0, &png));
    let second = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(second.data(), 20, 32768);
    second.resolve(page(20, 32768, &png));
    app.wait_for("text:inline ready").unwrap();

    menu_event(&mut app, menu, "open", json!("touch"));
    app.send_host_event("test.advance", json!(null)).unwrap();
    app.wait_for("text:fence 21").unwrap();
    let probe = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(probe.data(), 21, 0);
    menu_event(&mut app, menu, "close", json!(null));
    menu_event(&mut app, menu, "select", json!("share"));
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(
        app.call_fake("nsh-extra/share", "shares", &[]).unwrap(),
        json!([])
    );
    probe.resolve(page(21, 0, &png));
    app.wait_for("text:inline ready").unwrap();

    menu_event(&mut app, menu, "open", json!("touch"));
    app.send_host_event("test.advance", json!(null)).unwrap();
    app.wait_for("text:fence 22").unwrap();
    let probe = reads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_request(probe.data(), 22, 0);
    probe.resolve(page(22, 0, &png));
    app.wait_for("text:inline ready").unwrap();
    menu_event(&mut app, menu, "close", json!(null));
    menu_event(&mut app, menu, "select", json!("share"));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let shares = app.call_fake("nsh-extra/share", "shares", &[]).unwrap();
        if shares.as_array().unwrap().len() == 1 {
            let file = shares[0]["files"][0].as_str().unwrap();
            assert_eq!(std::fs::read(file).unwrap(), png);
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "share not presented: {shares}"
        );
        app.wait(Duration::from_millis(10)).unwrap();
    }
    assert!(reads.try_recv().is_err());
}
