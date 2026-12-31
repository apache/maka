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

use std::{path::Path, time::Duration};

use nsh_core::{
    Size,
    element::Instance,
    geometry::{Point, px},
    platform::{ColorScheme, Environment, Idiom, Os},
};

const GUEST_SESSION_ID: &str = "maka://root/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/session/guest-room";

#[nsh_core::element::class]
struct RoomSwitchPerfFixtureHost;

#[nsh_core::element::class]
impl RoomSwitchPerfFixtureHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start_fixture(color_scheme: ColorScheme) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(RoomSwitchPerfFixtureHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/room-switch-perf.tsx")
            .canonicalize()
            .unwrap(),
        minify: false,
        split: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(manifest_dir.join("../../..")),
        ..Default::default()
    })
    .unwrap();
    nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport: Size::new(px(1120.0), px(720.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            color_scheme,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

fn metrics_text(app: &nsh_testing::Headless) -> String {
    app.screen()
        .match_texts("id:room-metrics")
        .unwrap_or_default()
        .join(" ")
}

fn metric_value(metrics: &str, key: &str) -> String {
    let prefix = format!("{key}=");
    metrics
        .split_whitespace()
        .find_map(|part| part.strip_prefix(&prefix))
        .unwrap_or("")
        .to_string()
}

#[test]
fn hot_pool_keeps_room_timeline_alive_across_switches() {
    let mut app = start_fixture(ColorScheme::Dark);
    app.wait_for("text:Alpha message 60 replying to 18")
        .unwrap();
    app.wait_for(r"text:/alpha:w=1/0/").unwrap();

    app.press("role:button[Room Beta]").unwrap();
    app.wait_for("text:Beta latest update").unwrap();

    app.press("role:button[Room Alpha]").unwrap();
    app.wait_for("text:Alpha message 60 replying to 18")
        .unwrap();
    let metrics = metrics_text(&app);
    assert!(
        metrics.contains("alpha:w=1/0"),
        "expected Room Alpha to stay mounted in hot pool without tearing down watch, got: {metrics}"
    );
    assert!(
        metrics.contains("saves=0"),
        "expected room switch without dirty draft to avoid redundant flushes, got: {metrics}"
    );
}

#[test]
fn split_takeover_evicts_hidden_hot_pool_room() {
    let mut app = start_fixture(ColorScheme::Dark);
    app.wait_for("text:Alpha message 60 replying to 18")
        .unwrap();
    app.wait_for(r"text:/alpha:w=1/0/").unwrap();

    app.press("role:button[Room Beta]").unwrap();
    app.wait_for("text:Beta latest update").unwrap();
    assert!(
        metrics_text(&app).contains("alpha:w=1/0"),
        "Room Alpha should remain hot while Room Beta is active"
    );

    // Opening Room Alpha in a split pane must evict its hidden hot-pool instance immediately.
    app.send_host_event("open-split", "room-alpha".into())
        .unwrap();
    app.wait_for(r"text:/alpha:w=1/1/").unwrap();
}

#[test]
fn sidebar_hover_prefetches_room_tail_before_click() {
    let mut app = start_fixture(ColorScheme::Light);
    app.wait_for("text:Alpha message 60 replying to 18")
        .unwrap();
    let before = metrics_text(&app);
    assert!(
        before.contains("gamma:h=0"),
        "expected Room Gamma history not yet fetched before hover, got: {before}"
    );

    app.hover("role:button[Room Gamma]").unwrap();
    app.wait_for_within("text:/gamma:h=1/", Duration::from_secs(2))
        .unwrap();

    app.press("role:button[Room Gamma]").unwrap();
    app.wait_for("text:Gamma prefetched tail").unwrap();
}

#[test]
fn initial_load_runs_concurrently_without_blocking_on_first_watch_frame_and_catches_edits() {
    let mut app = start_fixture(ColorScheme::Dark);
    app.wait_for("text:Alpha message 60 replying to 18")
        .unwrap();

    // Open directly via host event to measure cold concurrent startup without press-down prefetch.
    app.send_host_event("open-room", "room-slow".into())
        .unwrap();
    // Watch first frame is intentionally held; history, roomState, and observe must still complete
    // concurrently and paint the initial timeline.
    app.wait_for("text:Slow room initial message").unwrap();
    let metrics = metrics_text(&app);
    assert!(
        metrics.contains("slow:h=1")
            && metrics.contains("slow:s=1")
            && metrics.contains("slow:o=1"),
        "expected concurrent history, roomState, and observe before watch frame, got: {metrics}"
    );

    // Simulate an in-window edit (same through, bumped revision) arriving on the first watch frame.
    app.send_host_event("release-slow-watch", "edit".into())
        .unwrap();
    app.wait_for("text:Slow room edited message").unwrap();
}

#[test]
fn swr_preview_defers_unread_settlement_and_mark_read_until_authoritative_load() {
    let mut app = start_fixture(ColorScheme::Dark);
    app.wait_for("text:Alpha message 60 replying to 18")
        .unwrap();

    app.wait_for("role:button[Room SwrUnread]").unwrap();
    // Hover to populate Room SwrUnread stale tail cache (only swr-1).
    app.hover("role:button[Room SwrUnread]").unwrap();
    app.wait_for_within("text:/swr:h=1/", Duration::from_secs(2))
        .unwrap();

    // Arm unread arrival on observe while holding authoritative history(tail).
    app.send_host_event("arm-swr-unread", "".into()).unwrap();
    app.send_host_event("open-room", "room-swr".into()).unwrap();

    // SWR paints the cached message immediately, but must not settle unread or call markRead yet.
    app.wait_for("text:SWR cached message 1").unwrap();
    let metrics = metrics_text(&app);
    assert!(
        metrics.contains("swr:mr=0"),
        "SWR preview must not advance markRead before authoritative history loads, got: {metrics}"
    );

    app.send_host_event("release-swr-history", "".into())
        .unwrap();
    app.wait_for("text:SWR fresh unread message 2").unwrap();
    app.wait_for("text:/swr:mr=1/").unwrap();
}

#[test]
fn cold_room_with_unknown_saved_reading_position_restores_anchor_without_clearing_storage() {
    let mut app = start_fixture(ColorScheme::Dark);
    app.wait_for("text:Alpha message 60 replying to 18")
        .unwrap();

    // Seed a saved anchor directly in Storage without warming in-memory cache via hover/peek.
    app.send_host_event("seed-saved-position", "".into())
        .unwrap();
    app.wait_for("text:/saved=seeded/").unwrap();

    app.send_host_event("open-room", "room-saved".into())
        .unwrap();
    app.wait_for("text:Saved room message 10").unwrap();
    assert!(
        !app.screen().shows("Saved room message 48"),
        "cold open with a persisted anchor must restore the saved span instead of jumping to tail"
    );

    app.send_host_event("check-saved-position", "".into())
        .unwrap();
    app.wait_for("text:/saved=present/").unwrap();
}

#[test]
fn guest_membership_change_remounts_timeline_and_keeps_active_composer_handle() {
    let mut app = start_fixture(ColorScheme::Dark);
    app.wait_for("text:Alpha message 60 replying to 18")
        .unwrap();

    app.send_host_event("open-room", GUEST_SESSION_ID.into())
        .unwrap();
    app.wait_for("text:Guest room message 1").unwrap();
    app.wait_for(r"text:/guest:w=1/0/").unwrap();

    app.send_host_event("rejoin-guest", "".into()).unwrap();
    app.wait_for(r"text:/guest:w=2/1/").unwrap();
    app.wait_for("text:Guest room message 1").unwrap();

    // Typing and flushing verifies the remounted mem-2 composer handle owns activeComposer()
    // and persists to mem-2 rather than being wiped by the unmounted mem-1 cleanup.
    app.type_text("label:Message room", "guest draft mem2")
        .unwrap();
    app.send_host_event("probe-guest-flush", "".into()).unwrap();
    app.wait_for("text:/deliv=ok/").unwrap();
}

#[test]
fn hidden_hot_pool_room_defers_watch_metadata_refreshes_until_revealed() {
    let mut app = start_fixture(ColorScheme::Dark);
    app.wait_for("text:Alpha message 60 replying to 18")
        .unwrap();

    // Switch away so Room Alpha stays hidden in the hot pool.
    app.press("role:button[Room Beta]").unwrap();
    app.wait_for("text:Beta latest update").unwrap();

    let baseline = metrics_text(&app);
    let hist_before = metric_value(&baseline, "alpha:h");
    let state_before = metric_value(&baseline, "alpha:s");

    // Push multiple revision updates + a new message while Room Alpha is hidden.
    app.send_host_event("push-alpha-hidden-updates", "".into())
        .unwrap();
    std::thread::sleep(Duration::from_millis(120));
    let during_hidden = metrics_text(&app);
    assert_eq!(
        metric_value(&during_hidden, "alpha:h"),
        hist_before,
        "hidden hot-pool room must not fire background history reads: {during_hidden}"
    );
    assert_eq!(
        metric_value(&during_hidden, "alpha:s"),
        state_before,
        "hidden hot-pool room must not fire background roomState reads: {during_hidden}"
    );

    // Switching back to Room Alpha catches up on demand and shows the new message.
    app.press("role:button[Room Alpha]").unwrap();
    app.wait_for("text:Alpha message 61 arrived while hidden")
        .unwrap();
}

#[test]
fn virtualized_list_recycles_attachments_cleanly_supports_earlier_and_offscreen_reply_jump() {
    let mut app = start_fixture(ColorScheme::Dark);
    app.wait_for("text:Alpha message 60 replying to 18")
        .unwrap();
    // Tail attachment opens with m58 identity.
    app.wait_for("text:tail-report.pdf").unwrap();
    app.press("text:tail-report.pdf").unwrap();
    app.wait_for(r"text:/att=m58:tail-report\.pdf/").unwrap();

    // Virtualization check: m18's neighbor m17 is off-screen while scrolled to tail.
    assert!(
        !app.screen().shows("Alpha message 17"),
        "expected virtualized List not to mount off-screen early rows while scrolled to tail"
    );

    // Cross-viewport reply jump: m60 replies to off-screen m18; clicking the quote scrolls up to m18.
    app.press("role:button[View replied message]").unwrap();
    app.wait_for("text:Alpha message 17").unwrap();
    app.wait_for("text:Alpha target message 18").unwrap();

    // Scroll to the top of the list so m14 (with index-0 attachment early-spec.pdf) recycles cells.
    for _ in 0..10 {
        app.scroll("label:Room messages", px(-600.0)).unwrap();
        if app.screen().shows("Alpha message 13") {
            break;
        }
    }
    app.wait_for("text:Alpha message 13").unwrap();
    app.wait_for("text:early-spec.pdf").unwrap();
    assert!(
        !app.screen().shows("tail-report.pdf"),
        "recycled attachment cell must not leak tail-report.pdf into m14"
    );
    app.press("text:early-spec.pdf").unwrap();
    app.wait_for(r"text:/att=m14:early-spec\.pdf/").unwrap();

    app.wait_for("role:button[Earlier messages]").unwrap();
    app.press("role:button[Earlier messages]").unwrap();
    app.wait_for("text:/alpha:b=1/").unwrap();
    // Prepending earlier messages keeps the current anchor visible instead of jumping back to tail.
    assert!(
        app.screen().shows("Alpha message 13"),
        "expected maintainVisibleContentPosition to keep Alpha message 13 anchored after earlier()"
    );
    assert!(
        !app.screen().shows("Alpha message 60 replying to 18"),
        "expected earlier() not to snap viewport back to tail"
    );
    // Scroll up into the newly prepended earlier page.
    for _ in 0..8 {
        app.scroll("label:Room messages", px(-600.0)).unwrap();
        if app.screen().shows("Alpha message 1") {
            break;
        }
    }
    app.wait_for("text:Alpha message 1").unwrap();
}

#[test]
fn cold_open_without_saved_position_preserves_long_unread_line_instead_of_marking_all_read() {
    let mut app = start_fixture(ColorScheme::Dark);
    app.wait_for("text:Alpha message 60 replying to 18")
        .unwrap();

    // Open room-unread cold (readingPositionKnown == false, Storage empty, 43 unread messages).
    app.send_host_event("open-room", "room-unread".into())
        .unwrap();
    app.wait_for("text:Unread room message 6").unwrap();
    assert!(
        !app.screen().shows("Unread room message 48"),
        "cold open with long unread span must jump to the first unread message instead of scrolling to tail"
    );
    let metrics = metrics_text(&app);
    assert!(
        metrics.contains("unread:mr=0"),
        "cold open landed at unread divider must not mark tail as read, got: {metrics}"
    );
}

#[test]
fn concurrent_stale_room_state_is_calibrated_even_when_history_starts_after_watch() {
    let mut app = start_fixture(ColorScheme::Dark);
    app.wait_for("text:Alpha message 60 replying to 18")
        .unwrap();

    // room-stale-state opens cold (Storage await delays history until after watch first frame),
    // while concurrent roomState returns stale topic/pins before watch first frame.
    app.send_host_event("open-room", "room-stale-state".into())
        .unwrap();
    app.wait_for("text:Stale state room message 1").unwrap();
    app.wait_for("text:Fresh calibrated topic").unwrap();
}

#[test]
fn reused_inflight_prefetch_defers_unread_settlement_and_invalidates_stale_cache() {
    let mut app = start_fixture(ColorScheme::Dark);
    app.wait_for("text:Alpha message 60 replying to 18")
        .unwrap();

    app.wait_for("role:button[Room Inflight]").unwrap();

    // Start an in-flight hover prefetch that will resolve with stale tail inf-1..inf-10.
    app.send_host_event("arm-inflight-prefetch", "".into())
        .unwrap();
    app.hover("role:button[Room Inflight]").unwrap();
    std::thread::sleep(Duration::from_millis(120));

    // Open Room Inflight while prefetch is still in flight; watch first frame (through: 48) is held.
    app.send_host_event("open-room", "room-inflight".into())
        .unwrap();
    app.send_host_event("release-inflight-prefetch", "".into())
        .unwrap();

    // Reused stale prefetch paints immediately, but must not settle unread or call markRead yet.
    app.wait_for("text:Inflight room message 10").unwrap();
    let before_watch = metrics_text(&app);
    assert!(
        before_watch.contains("inf:mr=0"),
        "reused in-flight prefetch must not markRead before watch catches up, got: {before_watch}"
    );

    // Release watch first frame (through: 48); room catches up and settles at first unread (inf-6).
    app.send_host_event("release-inflight-watch", "".into())
        .unwrap();
    app.wait_for("text:Inflight room message 6").unwrap();
    let after_watch = metrics_text(&app);
    assert!(
        after_watch.contains("inf:mr=0"),
        "long unread span after in-flight prefetch catchup must land at inf-6 without marking tail read, got: {after_watch}"
    );
}

#[test]
fn hiding_room_mid_metadata_pagination_aborts_background_scan_and_resumes_on_reveal() {
    let mut app = start_fixture(ColorScheme::Dark);
    app.wait_for("text:Alpha message 60 replying to 18")
        .unwrap();

    // Load the earlier page so Room Alpha spans 2 pages (m1..m12 + m13..m60).
    for _ in 0..20 {
        app.scroll("label:Room messages", px(-600.0)).unwrap();
        if app.screen().shows("Alpha message 13") {
            break;
        }
    }
    app.wait_for("role:button[Earlier messages]").unwrap();
    app.press("role:button[Earlier messages]").unwrap();
    app.wait_for("text:/alpha:b=1/").unwrap();

    // Hide Room Alpha and push a revision edit while holding the first metadata page read.
    app.press("role:button[Room Beta]").unwrap();
    app.wait_for("text:Beta latest update").unwrap();
    app.send_host_event("push-alpha-hidden-edit-held", "".into())
        .unwrap();
    std::thread::sleep(Duration::from_millis(80));
    assert!(
        metrics_text(&app).contains("ameta=0"),
        "hidden room must not begin metadata pagination before reveal"
    );

    // Reveal Room Alpha to start page 1, then immediately hide back to Room Beta before releasing.
    app.press("role:button[Room Alpha]").unwrap();
    app.wait_for("text:/ameta=1/").unwrap();
    app.press("role:button[Room Beta]").unwrap();
    app.wait_for("text:Beta latest update").unwrap();
    app.send_host_event("release-alpha-meta-page", "".into())
        .unwrap();
    std::thread::sleep(Duration::from_millis(120));
    assert!(
        metrics_text(&app).contains("ameta=1"),
        "re-hiding room mid-pagination must stop before scanning page 2, got: {}",
        metrics_text(&app)
    );

    // Reveal Room Alpha again; deferred watch resumes and applies the edited message.
    app.press("role:button[Room Alpha]").unwrap();
    for _ in 0..8 {
        app.scroll("label:Room messages", px(-600.0)).unwrap();
        if app.screen().shows("Alpha edited after hidden") {
            break;
        }
    }
    app.wait_for("text:Alpha edited after hidden").unwrap();
}

#[test]
fn reaction_burst_is_consumed_on_start_and_never_replays_after_cell_recycle() {
    let mut app = start_fixture(ColorScheme::Dark);
    app.wait_for("text:Alpha message 60 replying to 18")
        .unwrap();

    // Mount probe with burstTick=1; consumption must clear parent burst immediately before 420ms.
    app.send_host_event("burst-probe", "trigger".into())
        .unwrap();
    app.wait_for("text:/bclear=1/").unwrap();

    // Unmount (simulate <List> cell recycle well within 420ms) and remount.
    app.send_host_event("burst-probe", "unmount".into())
        .unwrap();
    app.send_host_event("burst-probe", "remount".into())
        .unwrap();
    std::thread::sleep(Duration::from_millis(80));
    assert!(
        metrics_text(&app).contains("bclear=1"),
        "recycling reaction pill cell must not replay consumed burst, got: {}",
        metrics_text(&app)
    );
}

#[test]
fn hidden_room_keeps_smaller_newer_revision_fingerprint_and_refreshes_edit() {
    let mut app = start_fixture(ColorScheme::Dark);
    app.wait_for("text:Alpha message 60 replying to 18")
        .unwrap();

    // Advance Room Alpha's watchState.revision to a high 53-bit fingerprint first.
    let state_before: usize = metric_value(&metrics_text(&app), "alpha:s")
        .parse()
        .unwrap();
    app.send_host_event("push-alpha-high-rev", "".into())
        .unwrap();
    let expected_state = format!("text:/alpha:s={}/", state_before + 1);
    app.wait_for(&expected_state).unwrap();

    // Hide Room Alpha, then push a new message at the high fingerprint followed by an edit to m60
    // whose 53-bit fingerprint is numerically smaller than the previous revision.
    app.press("role:button[Room Beta]").unwrap();
    app.wait_for("text:Beta latest update").unwrap();
    app.send_host_event("push-alpha-smaller-rev-edit", "".into())
        .unwrap();
    std::thread::sleep(Duration::from_millis(80));

    // Reveal Room Alpha; the smaller newer fingerprint must not be dropped by Math.max and must
    // trigger metadata refresh so the edited m60 text renders alongside m61.
    app.press("role:button[Room Alpha]").unwrap();
    app.wait_for("text:Alpha message 61 arrived while hidden")
        .unwrap();
    app.wait_for("text:Alpha m60 edited at smaller fingerprint")
        .unwrap();
}

#[test]
fn hiding_room_mid_multipage_append_resumes_all_pages_without_unseen() {
    let mut app = start_fixture(ColorScheme::Dark);
    app.wait_for("text:Alpha message 60 replying to 18")
        .unwrap();

    // Hide Room Alpha and queue a 2-page catch-up (m61..m108, then m109..m160) with page 1 held.
    app.press("role:button[Room Beta]").unwrap();
    app.wait_for("text:Beta latest update").unwrap();
    app.send_host_event("push-alpha-multipage-append", "".into())
        .unwrap();
    std::thread::sleep(Duration::from_millis(80));

    // Reveal Room Alpha so page 1 starts, then hide back to Room Beta before releasing page 1.
    app.press("role:button[Room Alpha]").unwrap();
    app.wait_for("text:/aapp=1/").unwrap();
    app.press("role:button[Room Beta]").unwrap();
    app.wait_for("text:Beta latest update").unwrap();
    app.send_host_event("release-alpha-append-page1", "".into())
        .unwrap();
    std::thread::sleep(Duration::from_millis(120));
    assert!(
        metrics_text(&app).contains("aapp=1"),
        "hiding after page 1 must abort before fetching page 2 in background, got: {}",
        metrics_text(&app)
    );

    // Reveal Room Alpha again; catch-up must continue from m108 to m160 without getting stuck
    // on an intermediate after cursor or accumulating unseen count.
    app.press("role:button[Room Alpha]").unwrap();
    app.wait_for("text:/aapp=2/").unwrap();
    app.wait_for("text:Alpha message 160").unwrap();
    assert!(
        !app.screen().shows("Newer messages"),
        "resumed multi-page tail catch-up must leave after() null without showing Newer messages"
    );
    assert!(
        !app.screen().shows("100"),
        "resumed multi-page tail catch-up must finish with unseen === 0"
    );
}

#[test]
fn room_list_reveals_rooms_opened_elsewhere_and_marks_the_unread_out_of_sight() {
    const HIDDEN: &str = "id:sidebar-rooms-hidden-mark";
    const UNSEEN: &str = "role:button[Room Unseen, unread]";
    const GUEST: &str = "role:button[Guest Room on Remote Mac]";
    let top = |app: &nsh_testing::Headless, row: &str| {
        app.screen().layout(row).unwrap().unwrap().bounds.origin.y
    };

    let mut app = start_fixture(ColorScheme::Light);
    app.wait_for(GUEST).unwrap();
    // Four 32 pt rows out of eleven; the unread room is the ninth.
    app.send_host_event("limit-rooms-height", 128.into())
        .unwrap();
    app.wait_for(HIDDEN).unwrap();

    // Half of the unread row lies below the edge: it is not readable yet.
    app.wheel("role:button[Room Alpha]", Point::new(px(0.0), px(144.0)))
        .unwrap();
    app.settle().unwrap();
    assert!(app.screen().layout(UNSEEN).unwrap().unwrap().clipped);
    assert!(app.screen().matches(HIDDEN).unwrap());

    // A pressed row stays where it is, even a clipped one.
    let before = top(&app, UNSEEN);
    app.press(UNSEEN).unwrap();
    app.settle().unwrap();
    assert_eq!(top(&app, "role:button[Room Unseen]"), before);

    // A room opened from elsewhere unfolds the list and comes into sight.
    app.press("role:button[Rooms]").unwrap();
    app.wait_for_gone(GUEST, Duration::from_secs(2)).unwrap();
    app.send_host_event("open-room", GUEST_SESSION_ID.into())
        .unwrap();
    app.wait_for(GUEST).unwrap();
    app.settle().unwrap();
    assert!(!app.screen().layout(GUEST).unwrap().unwrap().clipped);
    // The list ends there, so the unread room two rows above is in sight too.
    assert!(!app.screen().matches(HIDDEN).unwrap());
}
