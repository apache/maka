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

use std::time::Duration;

use nsh_core::{
    Size,
    platform::{Environment, Idiom, Os},
    prelude::{point, px},
};

use super::quick_settings_navigation::{fixture_app, fixture_app_with};

fn workbench() -> nsh_testing::Headless {
    workbench_on(Os::MacOs)
}

fn workbench_on(os: Os) -> nsh_testing::Headless {
    fixture_app_with(
        "tests/fixtures/baka-workbench.tsx",
        Size::new(px(1280.0), px(800.0)),
        Environment {
            os,
            idiom: Idiom::Desktop,
            reduce_motion: true,
            ..Environment::default()
        },
        false,
    )
}

const BAKA: &str = "role:button[Baka · Waiting for you]";
const BOARD: &str = "role:button[Toggle right panel]";
const CHAT: &str = "role:button[Open conversation Main task]";
const WAITING: &str = "id:navigation >> role:button[Deploy staging, Needs you]";
const NOTES: &str = "id:navigation >> role:button[Release notes, In progress]";
const BACK: &str = "role:button[Back to Baka]";
const INBOX: &str = "id:main >> text:Baka inbox";
const TAKE: &str = "id:main >> role:button[Take over]";
const HAND_BACK: &str = "id:main >> role:button[Hand back to Baka]";
const DEPLOY: &str = "id:main >> role:button[Record for Deploy staging · Waiting]";
const PREP: &str = "id:main >> role:button[Record for staging setup · Working]";

#[test]
fn reading_keeps_the_capsule_and_panel_toggle_in_place() {
    let mut app = workbench();
    app.wait_for(INBOX).unwrap();
    app.send_host_event("baka-capsule", serde_json::json!(true))
        .unwrap();
    app.wait_for("id:baka-capsule").unwrap();
    let chrome = |app: &nsh_testing::Headless| {
        ["id:baka-capsule", BOARD].map(|selector| {
            (
                app.screen().id(selector).unwrap(),
                app.screen().layout(selector).unwrap().unwrap().bounds,
            )
        })
    };
    let start = chrome(&app);
    app.press("id:baka-capsule").unwrap();
    app.press("role:button[Trajectory]").unwrap();
    app.wait_for(BACK).unwrap();
    assert_eq!(chrome(&app), start);
    let back = app.screen().layout(BACK).unwrap().unwrap().bounds;
    assert!(back.right() < start[0].1.left());
    assert!((back.center().y.0 - start[1].1.center().y.0).abs() < 1.);
    app.press(BACK).unwrap();
    app.wait_for_gone(BACK, Duration::from_secs(1)).unwrap();
    assert_eq!(chrome(&app), start);
}

#[test]
fn floating_panel_clears_the_sidebar_and_leaves_the_conversation_in_place() {
    let mut app = workbench();
    app.set_viewport(Size::new(px(804.), px(820.))).unwrap();
    app.wait_for(BOARD).unwrap();
    let conversation =
        |app: &nsh_testing::Headless| app.screen().layout("id:main").unwrap().unwrap().bounds;
    let before = conversation(&app);
    app.press(BOARD).unwrap();
    app.wait_for("id:baka-panel-tasks").unwrap();
    let panel = app.screen().layout("id:board").unwrap().unwrap().bounds;
    assert!(panel.left() > before.left());
    assert_eq!(panel.right(), before.right());
    assert!((px(318.)..=px(320.)).contains(&panel.size.width));
    app.press("id:board >> role:button[Close]").unwrap();
    app.wait_for_gone("id:board", Duration::from_secs(1))
        .unwrap();
    assert_eq!(conversation(&app), before);
}

#[test]
fn opening_tasks_from_fullscreen_restores_the_conversation_and_navigation() {
    let mut app = workbench();
    app.wait_for(BOARD).unwrap();
    app.press(BOARD).unwrap();
    app.press("id:baka-panel-stage").unwrap();
    app.press("role:button[Enter fullscreen]").unwrap();
    app.wait_for_gone("id:baka-panel-tasks", Duration::from_secs(1))
        .unwrap();
    assert!(app.shows("Stage content"));
    app.press("id:navigation >> role:button[Open task board]")
        .unwrap();
    app.wait_for("id:board >> role:button[New task]").unwrap();
    app.wait_for(INBOX).unwrap();
    app.press("id:baka-panel-details").unwrap();
    app.wait_for("text:Session assets").unwrap();
}

#[test]
fn reversing_panel_exit_keeps_the_page_and_reduced_motion_closes_immediately() {
    let mut app = fixture_app_with(
        "tests/fixtures/baka-workbench.tsx",
        Size::new(px(1280.), px(800.)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            reduce_motion: false,
            ..Environment::default()
        },
        true,
    );
    app.wait_for(BOARD).unwrap();
    app.press(BOARD).unwrap();
    app.run_for(Duration::from_millis(400)).unwrap();
    let nav = |app: &nsh_testing::Headless| {
        ["tasks", "discovery", "stage", "details"].map(|id| {
            let selector = format!("id:baka-panel-{id}");
            let bounds = app.screen().layout(&selector).unwrap().unwrap().bounds;
            assert_eq!(bounds.size, Size::new(px(28.), px(28.)));
            (app.screen().id(&selector).unwrap(), bounds.origin)
        })
    };
    let first = nav(&app);
    app.pause_clock().unwrap();
    app.press("id:baka-panel-stage").unwrap();
    app.wait_for("text:Stage content").unwrap();
    let stage = app.screen().id("id:fixture-stage").unwrap();
    app.press("id:baka-panel-details").unwrap();
    app.wait_for("text:Session assets").unwrap();
    assert_eq!(nav(&app), first);
    app.press(BOARD).unwrap();
    app.run_for(Duration::from_millis(48)).unwrap();
    app.press(BOARD).unwrap();
    app.run_for(Duration::from_millis(400)).unwrap();
    assert_eq!(nav(&app), first);
    assert!(app.shows("Session assets"));
    app.press("id:baka-panel-stage").unwrap();
    assert_eq!(app.screen().id("id:fixture-stage").unwrap(), stage);
    app.set_environment("reduce motion", |env| env.reduce_motion = true)
        .unwrap();
    app.press(BOARD).unwrap();
    assert!(!app.screen().matches("id:board").unwrap());
    app.press(BOARD).unwrap();
    assert!(app.shows("Stage content"));
    assert_ne!(app.screen().id("id:fixture-stage").unwrap(), stage);
}

#[test]
fn dragging_the_capsule_does_not_open_its_menu() {
    let mut app = workbench();
    app.wait_for(INBOX).unwrap();
    app.send_host_event("baka-capsule", serde_json::json!(true))
        .unwrap();
    let capsule = "id:baka-capsule";
    app.wait_for(capsule).unwrap();
    app.drag(capsule, point(px(90.0), px(160.0)), Default::default())
        .unwrap();
    assert!(!app.screen().matches("role:button[Trajectory]").unwrap());
    app.press(capsule).unwrap();
    app.wait_for("role:button[Trajectory]").unwrap();
}

#[test]
fn baka_capsule_saves_the_selected_shape_and_color_for_its_host() {
    let mut app = workbench();
    app.wait_for("id:main >> text:Baka inbox").unwrap();
    app.send_host_event("baka-capsule", serde_json::json!(true))
        .unwrap();
    let toggle = "role:switch[Show avatar in capsule]";
    let height = |app: &nsh_testing::Headless| {
        app.screen()
            .layout("id:baka-capsule")
            .unwrap()
            .unwrap()
            .bounds
            .size
            .height
    };
    for edit in [true, false] {
        app.wait_for("id:baka-capsule").unwrap();
        assert_eq!(height(&app), if edit { px(64.0) } else { px(32.0) });
        if edit {
            let bounds = |id| app.screen().layout(id).unwrap().unwrap().bounds;
            let avatar = bounds("id:baka-capsule-avatar");
            let body = bounds("id:baka-capsule-body");
            assert!((avatar.center().x.0 - body.center().x.0).abs() <= 0.5);
            assert!(avatar.center().y < body.origin.y);
            assert_eq!(
                avatar.origin.y + avatar.size.height - body.origin.y,
                px(6.0)
            );
        }
        app.press("id:baka-capsule").unwrap();
        app.wait_for("role:button[Appearance…]").unwrap();
        assert!(!app.screen().matches("text:Fixture Runtime").unwrap());
        app.press("role:button[Appearance…]").unwrap();
        app.wait_for("role:button[Cat]").unwrap();
        assert_eq!(
            app.screen().accessibility_state(toggle).unwrap().checked,
            Some(if edit {
                nsh_core::Checked::True
            } else {
                nsh_core::Checked::False
            })
        );
        if edit {
            app.press(toggle).unwrap();
            app.wait_for_gone("id:baka-capsule-avatar", Duration::from_secs(2))
                .unwrap();
            assert_eq!(height(&app), px(32.0));
        }
        for option in ["role:button[Cat]", "role:button[Mint green]"] {
            if edit {
                app.press(option).unwrap();
            }
            assert!(app.screen().selected(option).unwrap());
        }
        app.press(if edit {
            "role:button[Save]"
        } else {
            "role:button[Cancel]"
        })
        .unwrap();
    }
}

#[test]
fn baka_and_conversations_share_one_sidebar() {
    let mut app = workbench();
    app.wait_for(WAITING).unwrap();
    app.wait_for(INBOX).unwrap();
    app.wait_for(CHAT).unwrap();
    app.wait_for("role:button[Open conversation Pending approval · Waiting for you]")
        .unwrap();
    app.wait_for(BOARD).unwrap();
    assert_eq!(app.screen().count(BAKA).unwrap(), 1);
    assert_eq!(app.screen().count("text:Baka").unwrap(), 1);
    assert!(
        !app.screen()
            .matches("role:button[Proactive discovery]")
            .unwrap()
    );
    assert!(!app.screen().matches(BACK).unwrap());
    assert!(!app.screen().matches("text:/^Record for/").unwrap());
    let running = "id:navigation >> role:button[Build package, In progress]";
    assert!(!app.shows("Publish docs"));
    app.wait_for(running).unwrap();

    app.wait_for("role:button[Release room]").unwrap();
    let navigation = app.screen().id("id:navigation").unwrap();
    let bounds = |selector| app.screen().layout(selector).unwrap().unwrap().bounds;
    assert_eq!(bounds("id:navigation").size.width, px(240.0));
    let search = "role:button[Search conversations]";
    let room = "role:button[Release room]";
    assert!(bounds(search).origin.y < bounds(BAKA).origin.y);
    assert!(bounds(BAKA).origin.y < bounds(WAITING).origin.y);
    assert!(bounds(WAITING).origin.y < bounds(NOTES).origin.y);
    assert!(bounds(NOTES).origin.y < bounds(running).origin.y);
    assert!(bounds(running).origin.y < bounds(room).origin.y);
    assert!(bounds(room).origin.y < bounds(CHAT).origin.y);
    assert!(bounds(CHAT).origin.y < bounds("role:button[Automations]").origin.y);
    assert!(bounds(CHAT).origin.y < bounds("role:button[Open settings]").origin.y);

    app.press(search).unwrap();
    app.wait_for("text:Opened search").unwrap();
    app.press(CHAT).unwrap();
    app.wait_for("id:main >> text:Main task").unwrap();
    assert!(app.screen().selected(CHAT).unwrap());
    app.press(room).unwrap();
    app.wait_for("id:main >> text:Release room").unwrap();
    assert!(!app.screen().selected(CHAT).unwrap());
    assert!(app.screen().selected(room).unwrap());
    app.wait_for(WAITING).unwrap();
    assert!(!app.screen().matches(BOARD).unwrap());
    app.press(BAKA).unwrap();
    app.wait_for(INBOX).unwrap();
    assert_eq!(app.screen().id("id:navigation").unwrap(), navigation);
    app.wait_for(CHAT).unwrap();

    app.press("role:button[Automations]").unwrap();
    app.wait_for("text:Opened automations").unwrap();
}

#[test]
fn baka_status_stays_live_across_rooms_and_conversations() {
    let mut app = workbench();
    app.wait_for(BAKA).unwrap();
    app.wait_for(CHAT).unwrap();
    app.press(CHAT).unwrap();
    app.wait_for("id:main >> text:Main task").unwrap();
    for (event, label, target, title) in [
        (
            "working",
            "Thinking",
            "role:button[Release room]",
            "Release room",
        ),
        ("unread", "New messages", CHAT, "Main task"),
        ("idle", "Ready", "role:button[Release room]", "Release room"),
    ] {
        app.send_host_event("baka-status", serde_json::json!(event))
            .unwrap();
        let status = format!("role:button[Baka · {label}]");
        app.wait_for(&status).unwrap();
        assert!(!app.screen().matches(WAITING).unwrap());
        app.press(target).unwrap();
        app.wait_for(&format!("id:main >> text:{title}")).unwrap();
        app.wait_for(&status).unwrap();
    }
}

#[test]
fn conversation_header_collapses_and_opens_the_archive_without_hiding_rooms() {
    let mut app = workbench();
    let collapse = "role:button[Collapse Conversations]";
    let room = "role:button[Release room]";
    let archive = "role:menuitem[Show archived conversations]";
    app.wait_for(CHAT).unwrap();
    app.wait_for(room).unwrap();
    assert!(
        !app.screen()
            .matches("role:button[Show archived conversations]")
            .unwrap()
    );
    app.press(collapse).unwrap();
    app.wait_for_gone(CHAT, Duration::from_secs(2)).unwrap();
    app.wait_for(room).unwrap();
    app.wait_for(WAITING).unwrap();
    app.press("role:button[Expand Conversations]").unwrap();
    app.wait_for(CHAT).unwrap();
    app.right_click(collapse).unwrap();
    app.wait_for(archive).unwrap();
    app.press(archive).unwrap();
    app.wait_for("role:button[Show active conversations]")
        .unwrap();
    app.wait_for("role:button[Open conversation Record for Publish docs]")
        .unwrap();
    assert!(!app.screen().matches(CHAT).unwrap());
    app.wait_for(room).unwrap();
    app.press("role:button[Show active conversations]").unwrap();
    app.wait_for(CHAT).unwrap();
    app.press("role:button[New conversation]").unwrap();
    app.wait_for("id:main >> text:New conversation").unwrap();
}

#[test]
fn task_board_opens_beside_baka_and_keeps_the_sidebar_in_place() {
    let mut app = workbench();
    app.wait_for(BOARD).unwrap();
    app.wait_for("id:baka-panel-dot").unwrap();
    let sidebar = app
        .screen()
        .layout("id:navigation")
        .unwrap()
        .unwrap()
        .bounds;
    app.press(BOARD).unwrap();
    app.wait_for("role:tab[Tasks]").unwrap();
    assert!(!app.screen().matches("id:baka-panel-dot").unwrap());
    assert!(
        app.screen()
            .matches("id:baka-panel-tasks >> text:1")
            .unwrap()
    );
    let card = app.screen().layout("id:board").unwrap().unwrap().bounds;
    let main = app.screen().layout("id:main").unwrap().unwrap().bounds;
    assert!(card.origin.x >= main.origin.x + main.size.width);
    assert!(main.size.width >= px(560.0));
    assert!((px(318.0)..=px(320.0)).contains(&card.size.width));
    assert_eq!(
        app.screen()
            .layout("id:navigation")
            .unwrap()
            .unwrap()
            .bounds,
        sidebar
    );
    assert!(app.screen().selected("role:tab[Tasks]").unwrap());
    app.press("role:tab[Proactive discovery]").unwrap();
    app.wait_for("id:board >> text:Discovery plans").unwrap();
    assert!(app.screen().matches("id:baka-panel-dot").unwrap());
    assert!(!app.screen().matches("role:button[New task]").unwrap());
    assert!(
        app.screen()
            .selected("role:tab[Proactive discovery]")
            .unwrap()
    );
    app.press("role:tab[Tasks]").unwrap();
    app.wait_for("id:board >> role:button[Done (1)]").unwrap();
    assert!(
        !app.screen()
            .matches("id:board >> role:button[Close]")
            .unwrap()
    );
    app.press(BOARD).unwrap();
    app.wait_for_gone("id:board", Duration::from_secs(2))
        .unwrap();
    app.wait_for(INBOX).unwrap();
    app.press("id:navigation >> role:button[Open task board]")
        .unwrap();
    app.wait_for("id:board >> role:button[Build package, In progress]")
        .unwrap();
}

#[test]
fn long_task_titles_wrap_only_on_the_board() {
    let mut app = workbench();
    app.wait_for(BOARD).unwrap();
    app.press(BOARD).unwrap();
    let heights = |app: &mut nsh_testing::Headless, title: &str| {
        ["navigation", "board"].map(|pane| {
            let selector = format!("id:{pane} >> text:{title}");
            app.wait_for(&selector).unwrap();
            app.screen()
                .layout(&selector)
                .unwrap()
                .unwrap()
                .bounds
                .size
                .height
        })
    };
    let [sidebar, board] = heights(&mut app, "Build package");
    let title = "Check the release package and signing permissions on all staging computers before publishing the next application build";
    app.send_host_event("task-title", serde_json::json!(title))
        .unwrap();
    let [compact, expanded] = heights(&mut app, title);
    assert_eq!(compact, sidebar);
    assert!(
        (expanded.0 - 2.0 * board.0).abs() <= 1.0,
        "{expanded:?} vs {board:?}"
    );
}

#[test]
fn task_board_sections_collapse_and_expand_independently() {
    let mut app = workbench();
    app.wait_for(BOARD).unwrap();
    app.press(BOARD).unwrap();

    let needs_you_header = "id:board >> role:button[Needs you (1)]";
    let in_progress_header = "id:board >> role:button[In progress (2)]";
    let done_header = "id:board >> role:button[Done (1)]";

    let needs_you_row = "id:board >> role:button[Deploy staging, Needs you]";
    let in_progress_row = "id:board >> role:button[Build package, In progress]";
    let done_row = "id:board >> role:button[Publish docs, Done]";

    app.wait_for(needs_you_header).unwrap();
    app.wait_for(needs_you_row).unwrap();
    app.wait_for(in_progress_row).unwrap();
    assert!(!app.screen().matches(done_row).unwrap());

    assert_eq!(
        app.screen()
            .accessibility_state(needs_you_header)
            .unwrap()
            .expanded,
        Some(true)
    );
    assert_eq!(
        app.screen()
            .accessibility_state(in_progress_header)
            .unwrap()
            .expanded,
        Some(true)
    );
    assert_eq!(
        app.screen()
            .accessibility_state(done_header)
            .unwrap()
            .expanded,
        Some(false)
    );

    let in_progress_before = app
        .screen()
        .layout(in_progress_header)
        .unwrap()
        .unwrap()
        .bounds
        .origin
        .y;

    app.press(needs_you_header).unwrap();
    app.wait_for_gone(needs_you_row, Duration::from_secs(2))
        .unwrap();
    assert!(app.screen().matches(needs_you_header).unwrap());
    assert_eq!(
        app.screen()
            .accessibility_state(needs_you_header)
            .unwrap()
            .expanded,
        Some(false)
    );
    assert!(app.screen().matches(in_progress_row).unwrap());
    let in_progress_after = app
        .screen()
        .layout(in_progress_header)
        .unwrap()
        .unwrap()
        .bounds
        .origin
        .y;
    assert!(in_progress_after < in_progress_before);

    app.press(done_header).unwrap();
    app.wait_for(done_row).unwrap();
    assert_eq!(
        app.screen()
            .accessibility_state(done_header)
            .unwrap()
            .expanded,
        Some(true)
    );
    assert!(!app.screen().matches(needs_you_row).unwrap());

    app.press(needs_you_header).unwrap();
    app.wait_for(needs_you_row).unwrap();
    assert_eq!(
        app.screen()
            .accessibility_state(needs_you_header)
            .unwrap()
            .expanded,
        Some(true)
    );
    assert!(app.screen().matches(done_row).unwrap());

    app.press("role:tab[Proactive discovery]").unwrap();
    app.wait_for("id:board >> text:Discovery plans").unwrap();
    app.press("role:tab[Tasks]").unwrap();
    app.wait_for(needs_you_row).unwrap();
    assert!(app.screen().matches(done_row).unwrap());

    app.press(BOARD).unwrap();
    app.wait_for_gone("id:board", Duration::from_secs(2))
        .unwrap();
    app.press(BOARD).unwrap();
    app.wait_for(needs_you_row).unwrap();
    assert!(app.screen().matches(done_row).unwrap());
}

#[test]
fn sidebar_running_tasks_fold_past_two_and_tighten_immediately_while_hovered() {
    let mut app = workbench();
    let running_row = "id:navigation >> role:button[Build package, In progress]";
    let remote = "id:navigation >> role:button[Check build on Studio, In progress]";
    let fold = "id:navigation >> role:button[3 in progress]";
    let height = |app: &nsh_testing::Headless, selector: &str| {
        app.screen()
            .layout(selector)
            .unwrap()
            .unwrap()
            .bounds
            .size
            .height
    };
    let bottom = |app: &nsh_testing::Headless, selector: &str| {
        let bounds = app.screen().layout(selector).unwrap().unwrap().bounds;
        bounds.origin.y + bounds.size.height
    };

    app.wait_for(WAITING).unwrap();
    app.wait_for(NOTES).unwrap();
    app.wait_for(running_row).unwrap();
    assert!(!app.screen().matches("id:sidebar-tasks-running").unwrap());

    // Even while the pointer hovers over the sidebar, a third running task folds immediately.
    app.hover(running_row).unwrap();
    app.send_host_event("remote-task", serde_json::json!(true))
        .unwrap();
    app.wait_for("id:computer-filter-trigger").unwrap();
    app.wait_for(fold).unwrap();
    app.wait_for_gone(running_row, Duration::from_secs(2))
        .unwrap();
    assert!(app.screen().matches(WAITING).unwrap());

    app.press(fold).unwrap();
    app.wait_for(remote).unwrap();
    app.wait_for(running_row).unwrap();
    assert_eq!(
        app.screen().accessibility_state(fold).unwrap().expanded,
        Some(true)
    );

    let top = |app: &nsh_testing::Headless, selector: &str| {
        app.screen()
            .layout(selector)
            .unwrap()
            .unwrap()
            .bounds
            .origin
            .y
    };
    let rooms_header = "id:navigation >> role:button[Rooms]";

    // Finishing a task while still hovered removes the row and tightens the card immediately without blank placeholders.
    app.hover(running_row).unwrap();
    let list_before = height(&app, "id:sidebar-tasks-list");
    let card_before = height(&app, "id:sidebar-baka");
    let section_gap_before = top(&app, rooms_header).0 - bottom(&app, "id:sidebar-baka").0;
    app.send_host_event("finish-task", serde_json::json!("remote"))
        .unwrap();
    app.wait_for_gone(remote, Duration::from_secs(2)).unwrap();
    app.wait_for_gone(fold, Duration::from_secs(2)).unwrap();
    let list_after_one = height(&app, "id:sidebar-tasks-list");
    let card_after_one = height(&app, "id:sidebar-baka");
    assert!(
        list_after_one < list_before,
        "sidebar-tasks-list must shrink immediately on task completion (before={list_before:?}, after={list_after_one:?})"
    );
    assert!(
        card_after_one < card_before,
        "sidebar-baka card must tighten immediately on task completion (before={card_before:?}, after={card_after_one:?})"
    );
    assert!(
        (bottom(&app, "id:sidebar-baka").0 - bottom(&app, running_row).0).abs() <= 2.0,
        "card bottom must stay flush with the last remaining row with no blank placeholder gap"
    );
    let section_gap_after_one = top(&app, rooms_header).0 - bottom(&app, "id:sidebar-baka").0;
    assert!(
        (section_gap_after_one - section_gap_before).abs() <= 0.5,
        "outer gap between Baka card and Rooms must stay unchanged (before={section_gap_before}, after={section_gap_after_one})"
    );

    // Finishing one more task while hovered tightens the card by another row immediately.
    app.hover(NOTES).unwrap();
    app.send_host_event("finish-task", serde_json::json!("build"))
        .unwrap();
    app.wait_for_gone(running_row, Duration::from_secs(2))
        .unwrap();
    let list_after_two = height(&app, "id:sidebar-tasks-list");
    let card_after_two = height(&app, "id:sidebar-baka");
    assert!(
        list_after_two < list_after_one,
        "sidebar-tasks-list must shrink again when a second running task ends (prev={list_after_one:?}, next={list_after_two:?})"
    );
    assert!(
        card_after_two < card_after_one,
        "sidebar-baka card must tighten again when a second running task ends (prev={card_after_one:?}, next={card_after_two:?})"
    );
    assert!(
        (bottom(&app, "id:sidebar-baka").0 - bottom(&app, NOTES).0).abs() <= 2.0,
        "card bottom must remain flush with the last row after another task finishes"
    );

    // Clearing all remaining tasks while still hovered removes the list immediately.
    app.send_host_event("work-finished", serde_json::json!(true))
        .unwrap();
    app.wait_for_gone("id:sidebar-tasks-list", Duration::from_secs(2))
        .unwrap();
}

#[test]
fn room_view_plugin_wires_navigation_height_into_sidebar() {
    let mut app = super::stage_session_isolation::session_app("room-sidebar-wiring.tsx");
    let room_row = "id:navigation >> role:button[Production room]";
    app.wait_for(room_row).unwrap();
    let row_height = app
        .screen()
        .layout(room_row)
        .unwrap()
        .unwrap()
        .bounds
        .size
        .height;
    assert!(
        row_height > px(0.0),
        "Production RoomView row must be visible with non-zero height"
    );
    app.press("id:navigation >> role:button[Rooms]").unwrap();
    app.wait_for_gone(room_row, Duration::from_secs(2)).unwrap();
    app.press("id:navigation >> role:button[Rooms]").unwrap();
    app.wait_for(room_row).unwrap();
}

#[test]
fn pressing_a_sidebar_section_name_twice_undoes_it_in_place() {
    let mut app = workbench();
    app.wait_for(WAITING).unwrap();
    app.send_host_event("many-tasks", serde_json::json!(true))
        .unwrap();
    app.wait_for("id:navigation >> role:button[Waiting task 8, Needs you]")
        .unwrap();
    let y = |app: &nsh_testing::Headless, selector| {
        app.screen()
            .layout(selector)
            .unwrap()
            .unwrap()
            .bounds
            .origin
            .y
    };
    let (open, closed) = (
        "role:button[Collapse Conversations]",
        "role:button[Expand Conversations]",
    );
    app.hover(open).unwrap();
    let at = y(&app, open);
    app.press(open).unwrap();
    app.wait_for(closed).unwrap();
    assert_eq!(y(&app, closed), at);
    app.press(closed).unwrap();
    app.wait_for(open).unwrap();
    assert_eq!(y(&app, open), at);
}

#[test]
fn sidebar_tasks_expand_to_fill_height_when_rooms_and_chats_collapse() {
    let mut app = workbench();
    app.wait_for(WAITING).unwrap();
    app.send_host_event("many-tasks", serde_json::json!(true))
        .unwrap();
    app.wait_for("id:navigation >> role:button[Waiting task 8, Needs you]")
        .unwrap();

    let height = |app: &nsh_testing::Headless, selector: &str| {
        app.screen()
            .layout(selector)
            .unwrap()
            .unwrap()
            .bounds
            .size
            .height
    };
    let sections_height = height(&app, "id:sidebar-sections");
    let before = height(&app, "id:sidebar-tasks-list");
    assert!(height(&app, "id:sidebar-chats-section") >= px(120.0));

    app.press("id:navigation >> role:button[Rooms]").unwrap();
    app.wait_for_gone("role:button[Release room]", Duration::from_secs(2))
        .unwrap();
    app.press("role:button[Collapse Conversations]").unwrap();
    app.wait_for_gone(CHAT, Duration::from_secs(2)).unwrap();

    let after = height(&app, "id:sidebar-tasks-list");
    assert!(after > before + px(120.0));
    let expected_max = sections_height - px(36.0 + 32.0 * 2.0 + 24.0 * 2.0);
    assert!((after.0 - expected_max.0).abs() <= 2.0);
}

#[test]
fn work_buckets_open_their_conversations_in_the_main_pane() {
    let mut app = workbench();
    app.wait_for(WAITING).unwrap();
    let mut previous = None;
    for (heading, title) in [
        ("Needs you", "Deploy staging"),
        ("In progress", "Build package"),
        ("Done", "Publish docs"),
    ] {
        app.wait_for(BOARD).unwrap();
        app.press(BOARD).unwrap();
        let row = format!("id:board >> role:button[{title}, {heading}]");
        if heading == "Done" {
            app.wait_for("id:board >> role:button[Done (1)]").unwrap();
            assert!(!app.shows("Publish docs"));
            app.press("id:board >> role:button[Done (1)]").unwrap();
        }
        app.wait_for(&row).unwrap();
        let section = app
            .screen()
            .layout(&format!("id:board >> text:{heading}"))
            .unwrap()
            .unwrap()
            .bounds;
        let button = app.screen().layout(&row).unwrap().unwrap().bounds;
        assert!(previous.is_none_or(|y| y < section.origin.y));
        assert!(
            section.origin.y < button.origin.y,
            "{title} belongs under {heading}"
        );
        previous = Some(button.origin.y);
        if heading == "Done" {
            app.right_click(&row).unwrap();
            app.wait_for("role:menuitem[Open beside]").unwrap();
            assert!(
                !app.screen()
                    .matches("role:menuitem[Move to Chats]")
                    .unwrap()
            );
            assert!(!app.screen().matches("role:menuitem[Archive]").unwrap());
            app.press_key("escape").unwrap();
        }

        app.press(&row).unwrap();
        app.wait_for(&format!("id:main >> text:{title}")).unwrap();
        let pane = format!("id:record >> text:Record for {title}");
        app.wait_for(&pane).unwrap();
        app.wait_for_gone("id:board", Duration::from_secs(2))
            .unwrap();
        let content = app.screen().layout(&pane).unwrap().unwrap().bounds;
        assert!(content.origin.x < button.origin.x);
        app.wait_for(BACK).unwrap();
        if heading == "Done" {
            assert!(!app.screen().matches(TAKE).unwrap());
            assert!(!app.screen().matches(HAND_BACK).unwrap());
        }
        if matches!(heading, "Needs you" | "In progress") {
            assert!(
                app.screen()
                    .selected(&format!("id:navigation >> role:button[{title}, {heading}]"))
                    .unwrap()
            );
        }
        app.press(BACK).unwrap();
        app.wait_for(INBOX).unwrap();
        assert!(!app.screen().matches(BACK).unwrap());
    }
    app.press(WAITING).unwrap();
    app.wait_for(BACK).unwrap();
    app.press(BAKA).unwrap();
    app.wait_for(INBOX).unwrap();
    assert!(!app.screen().selected(WAITING).unwrap());
    assert!(!app.screen().matches(BACK).unwrap());
}

#[test]
fn task_header_switches_members_and_hides_the_strip_for_a_single_chat() {
    let mut app = workbench();
    app.wait_for(WAITING).unwrap();
    app.press(WAITING).unwrap();
    app.wait_for(DEPLOY).unwrap();
    assert!(app.screen().selected(DEPLOY).unwrap());
    assert!(!app.screen().selected(PREP).unwrap());
    assert!(
        !app.screen()
            .matches("id:main >> role:button[Done]")
            .unwrap()
    );

    app.press(PREP).unwrap();
    app.wait_for("id:record >> text:Record for staging setup")
        .unwrap();
    assert!(app.screen().selected(PREP).unwrap());
    assert!(!app.screen().selected(DEPLOY).unwrap());
    assert!(app.screen().selected(WAITING).unwrap());
    app.press(DEPLOY).unwrap();
    app.wait_for("id:record >> text:Record for Deploy staging")
        .unwrap();
    assert!(app.screen().selected(DEPLOY).unwrap());
    assert!(!app.screen().selected(PREP).unwrap());

    let build = "id:navigation >> role:button[Build package, In progress]";
    app.wait_for(build).unwrap();
    app.press(build).unwrap();
    app.wait_for("id:record >> text:Record for Build package")
        .unwrap();
    assert!(
        !app.screen()
            .matches("id:main >> role:button[/^Record for/]")
            .unwrap()
    );
    assert!(app.screen().matches(TAKE).unwrap());
}

#[test]
fn header_hands_control_back() {
    let mut app = workbench();
    app.wait_for(NOTES).unwrap();
    app.press(NOTES).unwrap();
    app.wait_for(TAKE).unwrap();
    assert!(
        !app.screen()
            .matches("id:main >> role:button[Done]")
            .unwrap()
    );
    let chat = "role:button[Open conversation Record for Release notes · Working]";
    app.press(TAKE).unwrap();
    app.wait_for(HAND_BACK).unwrap();
    app.wait_for(chat).unwrap();
    assert!(app.screen().matches("id:main >> text:Manual").unwrap());
    assert!(!app.screen().matches(TAKE).unwrap());
    assert!(app.screen().selected(NOTES).unwrap());
    app.press(HAND_BACK).unwrap();
    app.wait_for(TAKE).unwrap();
    app.wait_for_gone(chat, Duration::from_secs(2)).unwrap();
    assert!(!app.screen().matches(HAND_BACK).unwrap());
    assert!(!app.shows("Manual"));
}

#[test]
fn sidebar_and_board_menus_switch_the_same_task_without_opening_it() {
    let mut app = workbench();
    let take = "role:menuitem[Take over]";
    let hand_back = "role:menuitem[Hand back to Baka]";
    let task = "id:board >> role:button[Deploy staging, Needs you]";
    let sidebar_manual = "id:navigation >> role:button[Deploy staging, Needs you] >> text:Manual";
    let manual = "id:board >> role:button[Deploy staging, Needs you] >> text:Manual";
    app.wait_for(WAITING).unwrap();
    assert!(!app.screen().matches(sidebar_manual).unwrap());
    app.right_click(WAITING).unwrap();
    app.wait_for(take).unwrap();
    app.press(take).unwrap();
    app.wait_for_gone(take, Duration::from_secs(2)).unwrap();
    app.wait_for(sidebar_manual).unwrap();
    assert!(app.screen().matches(INBOX).unwrap());
    assert!(!app.screen().selected(WAITING).unwrap());

    app.press(BOARD).unwrap();
    app.wait_for(manual).unwrap();
    app.right_click(task).unwrap();
    app.wait_for(hand_back).unwrap();
    assert!(!app.screen().matches(take).unwrap());
    app.press(hand_back).unwrap();
    app.wait_for_gone(manual, Duration::from_secs(2)).unwrap();
    assert!(!app.screen().matches(sidebar_manual).unwrap());
    assert!(app.screen().matches(INBOX).unwrap());
    assert!(!app.screen().selected(task).unwrap());
    app.press(WAITING).unwrap();
    app.wait_for(TAKE).unwrap();
}

#[test]
fn direct_work_item_shows_manual_in_sidebar_and_tooltips() {
    let mut app = fixture_app_with(
        "tests/fixtures/baka-workbench.tsx",
        Size::new(px(1280.0), px(800.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            reduce_motion: true,
            ..Environment::default()
        },
        true,
    );
    let hand_to_baka = "role:menuitem[Hand to Baka]";
    let take = "role:menuitem[Take over]";
    let hand_back = "role:menuitem[Hand back to Baka]";
    let build_row = "id:navigation >> role:button[Build package, In progress]";
    let build_manual = "id:navigation >> role:button[Build package, In progress] >> text:Manual";

    app.wait_for(CHAT).unwrap();
    app.wait_for(build_row).unwrap();
    app.send_host_event("status-dot-scenario", serde_json::json!(true))
        .unwrap();
    app.wait_for("id:navigation >> role:button[Fix migration, Needs you]")
        .unwrap();

    let height_before = app
        .screen()
        .layout(build_row)
        .unwrap()
        .unwrap()
        .bounds
        .size
        .height;
    assert!(!app.screen().matches(build_manual).unwrap());

    app.right_click(build_row).unwrap();
    app.wait_for(take).unwrap();
    app.press(take).unwrap();
    app.wait_for_gone(take, Duration::from_secs(2)).unwrap();
    app.wait_for(build_manual).unwrap();
    assert_eq!(
        app.screen()
            .layout(build_row)
            .unwrap()
            .unwrap()
            .bounds
            .size
            .height,
        height_before,
    );

    app.hover(build_row).unwrap();
    app.run_for(Duration::from_millis(200)).unwrap();
    app.wait_for("text:Manual · Running cargo test --workspace")
        .unwrap();

    app.hover("id:main").unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    app.right_click(CHAT).unwrap();
    app.wait_for(hand_to_baka).unwrap();
    app.press(hand_to_baka).unwrap();
    app.wait_for_gone(hand_to_baka, Duration::from_secs(2))
        .unwrap();

    app.hover(CHAT).unwrap();
    app.run_for(Duration::from_millis(200)).unwrap();
    app.wait_for("text:/Managed by Baka/").unwrap();

    app.right_click(CHAT).unwrap();
    app.wait_for(take).unwrap();
    app.press(take).unwrap();
    app.wait_for_gone(take, Duration::from_secs(2)).unwrap();

    app.hover("id:main").unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    app.hover(CHAT).unwrap();
    app.run_for(Duration::from_millis(500)).unwrap();
    app.wait_for("text:/Main task\nManual ·/").unwrap();
    assert!(!app.screen().matches("text:/Managed by Baka/").unwrap());

    app.right_click(CHAT).unwrap();
    app.wait_for(hand_back).unwrap();
    app.press(hand_back).unwrap();
    app.wait_for_gone(hand_back, Duration::from_secs(2))
        .unwrap();

    app.hover("id:main").unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    app.hover(CHAT).unwrap();
    app.run_for(Duration::from_millis(500)).unwrap();
    app.wait_for("text:/Managed by Baka/").unwrap();
}

#[test]
fn handoff_card_opens_the_named_member_in_place_or_beside_the_inbox() {
    let mut app = workbench();
    let open = "id:main >> role:button[Open chat]";
    let split = "id:main >> role:button[Open beside]";
    let prep = "id:side >> text:Record for staging setup";
    app.wait_for(INBOX).unwrap();
    app.wait_for(WAITING).unwrap();
    app.send_host_event("baka-handoff", serde_json::json!(null))
        .unwrap();
    app.wait_for(open).unwrap();
    assert!(app.shows("Staging setup"));
    assert!(app.shows("Review the staging configuration"));

    app.press(split).unwrap();
    app.wait_for(prep).unwrap();
    let main = app.screen().layout("id:main").unwrap().unwrap().bounds;
    let side = app.screen().layout(prep).unwrap().unwrap().bounds;
    assert!(side.origin.x >= main.origin.x + main.size.width);
    assert!(app.screen().matches(INBOX).unwrap());
    assert!(!app.screen().matches(split).unwrap());
    app.set_viewport(Size::new(px(1600.), px(800.))).unwrap();
    let record = app.screen().id(prep).unwrap();
    app.press(BOARD).unwrap();
    app.wait_for("id:baka-panel-tasks").unwrap();
    assert_eq!(app.screen().id(prep).unwrap(), record);
    app.press("id:baka-panel-details").unwrap();
    app.press(BOARD).unwrap();
    app.press(BOARD).unwrap();
    app.wait_for("text:Session assets").unwrap();
    assert_eq!(app.screen().id(prep).unwrap(), record);
    app.press(BOARD).unwrap();
    app.press("id:side >> role:button[Close side pane]")
        .unwrap();
    app.wait_for(split).unwrap();
    assert!(!app.screen().matches(prep).unwrap());

    app.press(open).unwrap();
    app.wait_for(PREP).unwrap();
    app.wait_for("id:record >> text:Record for staging setup")
        .unwrap();
    assert!(app.screen().selected(PREP).unwrap());
    assert!(app.screen().selected(WAITING).unwrap());
    assert!(!app.screen().matches(INBOX).unwrap());
    app.press(BACK).unwrap();
    app.wait_for(INBOX).unwrap();
    app.wait_for(open).unwrap();
}

#[test]
fn handoff_and_member_strip_distinguish_same_id_on_another_computer() {
    let mut app = workbench();
    let open = "id:main >> role:button[Open chat]";
    let split = "id:main >> role:button[Open beside]";
    let peer = "id:main >> role:button[Studio setup on Studio · Working]";
    let offline = "id:main >> role:button[Studio setup on Studio · Offline]";
    app.wait_for(INBOX).unwrap();
    app.wait_for(WAITING).unwrap();
    app.send_host_event("remote-task", serde_json::json!(false))
        .unwrap();
    app.wait_for("id:navigation >> role:button[3 in progress]")
        .unwrap();
    app.send_host_event("baka-handoff", serde_json::json!("remote"))
        .unwrap();
    app.wait_for("id:main >> text:Studio is offline").unwrap();
    assert!(!app.screen().enabled(open).unwrap());
    assert!(!app.screen().matches(split).unwrap());

    app.send_host_event("remote-task", serde_json::json!(true))
        .unwrap();
    app.wait_for(split).unwrap();
    app.press(split).unwrap();
    app.wait_for("id:side >> text:Studio setup").unwrap();
    app.press(open).unwrap();
    app.wait_for("id:record >> text:Studio setup").unwrap();
    assert!(app.screen().selected(peer).unwrap());
    assert!(!app.screen().selected(PREP).unwrap());
    app.press(PREP).unwrap();
    app.wait_for("id:record >> text:Record for staging setup")
        .unwrap();
    assert!(!app.screen().selected(peer).unwrap());
    assert!(app.screen().selected(PREP).unwrap());
    app.send_host_event("remote-task", serde_json::json!(false))
        .unwrap();
    app.wait_for(offline).unwrap();
    assert!(!app.screen().enabled(offline).unwrap());
    assert!(!app.screen().enabled(TAKE).unwrap());
    app.press(BACK).unwrap();
    app.wait_for(INBOX).unwrap();
}

#[test]
fn new_task_from_the_board_returns_to_baka_unlike_a_regular_draft() {
    let mut app = workbench();
    let new_task = "id:board >> role:button[New task]";
    app.wait_for(INBOX).unwrap();
    app.wait_for(BOARD).unwrap();
    assert!(!app.screen().matches("role:button[New task]").unwrap());
    app.press(BOARD).unwrap();
    app.wait_for(new_task).unwrap();
    app.press(new_task).unwrap();
    app.wait_for("id:main >> text:New task").unwrap();
    app.wait_for(BACK).unwrap();
    assert!(!app.screen().matches("id:board").unwrap());
    assert!(!app.screen().matches(INBOX).unwrap());
    assert!(!app.screen().matches(TAKE).unwrap());
    assert!(!app.screen().matches(HAND_BACK).unwrap());
    assert!(app.screen().matches(CHAT).unwrap());
    app.press(BACK).unwrap();
    app.wait_for(INBOX).unwrap();
    assert!(!app.screen().matches(BACK).unwrap());
    app.press("role:button[New conversation]").unwrap();
    app.wait_for("id:main >> text:New conversation").unwrap();
    assert!(!app.screen().matches("role:button[New task]").unwrap());
    assert!(!app.screen().matches(BACK).unwrap());
}

#[test]
fn handing_a_chat_to_baka_keeps_the_chat_and_opens_the_same_conversation() {
    let mut app = workbench();
    let handoff = "role:menuitem[Hand to Baka]";
    let task = "id:navigation >> role:button[Main task, In progress]";
    app.wait_for(WAITING).unwrap();
    app.wait_for(CHAT).unwrap();
    app.hover(CHAT).unwrap();
    app.press("role:button[Actions for Main task]").unwrap();
    app.wait_for(handoff).unwrap();
    app.press(handoff).unwrap();
    app.wait_for_gone(handoff, Duration::from_secs(2)).unwrap();
    assert!(!app.screen().matches(task).unwrap());
    app.hover("id:main").unwrap();
    app.press("id:navigation >> role:button[3 in progress]")
        .unwrap();
    app.wait_for(task).unwrap();
    app.wait_for(CHAT).unwrap();
    app.press(task).unwrap();
    app.wait_for("id:main >> text:Main task").unwrap();
    assert!(app.screen().selected(task).unwrap());
    assert!(!app.screen().selected(CHAT).unwrap());
    app.wait_for("id:record >> text:Main task").unwrap();
    app.wait_for(BACK).unwrap();
}

#[test]
fn outbox_only_computer_keeps_its_baka_and_appearance_without_a_work_watch() {
    let mut app = workbench();
    app.wait_for(INBOX).unwrap();
    app.send_host_event("remote-task", serde_json::json!(true))
        .unwrap();
    app.send_host_event("baka-capsule", serde_json::json!(true))
        .unwrap();
    app.wait_for("id:baka-capsule").unwrap();
    app.press("id:baka-capsule").unwrap();
    let studio = "role:button[Studio · Online]";
    app.wait_for(studio).unwrap();
    app.press(studio).unwrap();
    app.wait_for("id:baka-capsule >> text:Nova").unwrap();
    assert!(
        !app.screen()
            .matches("text:/^Could not load Baka tasks/")
            .unwrap()
    );
}

#[test]
fn remote_task_keeps_its_computer_and_does_not_select_or_archive_the_local_twin() {
    let mut app = workbench();
    app.wait_for(NOTES).unwrap();
    app.press(NOTES).unwrap();
    app.wait_for(BACK).unwrap();
    app.hover("id:main").unwrap();
    app.send_host_event("remote-task", serde_json::json!(false))
        .unwrap();
    let offline = "id:navigation >> role:button[Check build on Studio · Offline, In progress]";
    let fold = "id:navigation >> role:button[3 in progress]";
    app.wait_for(fold).unwrap();
    assert!(app.screen().selected(NOTES).unwrap());
    assert!(!app.screen().matches(offline).unwrap());
    app.press(fold).unwrap();
    app.wait_for(offline).unwrap();
    assert!(!app.screen().enabled(offline).unwrap());
    assert!(!app.screen().selected(offline).unwrap());
    assert!(app.screen().selected(NOTES).unwrap());
    app.send_host_event("remote-task", serde_json::json!(true))
        .unwrap();
    let remote = "id:navigation >> role:button[Check build on Studio, In progress]";
    app.wait_for(remote).unwrap();
    assert!(app.screen().enabled(remote).unwrap());
    app.press(remote).unwrap();
    app.wait_for("id:main >> text:Studio conversation").unwrap();
    assert!(app.screen().selected(remote).unwrap());
    assert!(!app.screen().selected(NOTES).unwrap());
    app.press(BACK).unwrap();
    app.wait_for("id:main >> text:Baka inbox").unwrap();
    app.right_click(remote).unwrap();
    app.press("role:menuitem[Archive]").unwrap();
    app.wait_for(
        "text:Record for Check build on Studio This conversation action is no longer current.",
    )
    .unwrap();
    assert!(app.screen().matches(NOTES).unwrap());
    assert!(!app.screen().matches("role:button[Undo]").unwrap());
}

#[test]
fn detaching_a_native_worker_returns_it_to_chats_with_its_parent_intact() {
    let mut app = workbench();
    let chat = "role:button[Open conversation Record for Release notes · Working]";
    let task = "id:board >> role:button[Release notes, In progress]";
    app.wait_for(NOTES).unwrap();
    app.wait_for(CHAT).unwrap();
    assert!(!app.screen().matches(chat).unwrap());
    app.press(BOARD).unwrap();
    app.wait_for(task).unwrap();
    app.right_click(task).unwrap();
    app.wait_for("role:menuitem[Move to Chats]").unwrap();
    assert!(
        !app.screen()
            .matches("role:menuitem[Mute reminder]")
            .unwrap()
    );
    app.press("role:menuitem[Move to Chats]").unwrap();
    app.wait_for_gone(task, Duration::from_secs(2)).unwrap();
    app.wait_for_gone(NOTES, Duration::from_secs(2)).unwrap();
    app.wait_for(chat).unwrap();
    app.press(chat).unwrap();
    app.wait_for("id:main >> text:Record for Release notes")
        .unwrap();
    assert!(!app.screen().matches(BACK).unwrap());
}

#[test]
fn right_clicking_a_running_task_offers_all_actions_without_opening_the_task() {
    let mut app = workbench();
    app.wait_for(NOTES).unwrap();
    app.right_click(NOTES).unwrap();
    app.wait_for("role:menuitem[Move to Chats]").unwrap();
    assert!(app.screen().matches("role:menuitem[Open beside]").unwrap());
    assert!(
        !app.screen()
            .matches("role:menuitem[Mute reminder]")
            .unwrap()
    );
    app.press("role:menuitem[Archive]").unwrap();
    app.wait_for("text:Archived Record for Release notes")
        .unwrap();
    app.wait_for_gone(NOTES, Duration::from_secs(2)).unwrap();
    app.wait_for("role:button[Undo]").unwrap();
    app.press("role:button[Undo]").unwrap();
    app.wait_for("text:Restored Record for Release notes")
        .unwrap();
    app.wait_for(NOTES).unwrap();
    app.wait_for(INBOX).unwrap();
}

#[test]
fn work_rows_only_offer_valid_comparisons_and_reminders() {
    let mut app = workbench();
    let compare = "role:menuitem[Open beside]";
    app.wait_for(NOTES).unwrap();
    app.press(NOTES).unwrap();
    app.wait_for("id:record >> text:Record for Release notes")
        .unwrap();
    app.right_click(NOTES).unwrap();
    app.wait_for("role:menuitem[Move to Chats]").unwrap();
    assert!(!app.screen().matches(compare).unwrap());
    app.press_key("escape").unwrap();
    app.press(WAITING).unwrap();
    app.wait_for("id:record >> text:Record for Deploy staging")
        .unwrap();
    app.right_click(WAITING).unwrap();
    app.wait_for("role:menuitem[Mute reminder]").unwrap();
    app.press(compare).unwrap();
    app.wait_for("id:side >> text:Record for staging setup")
        .unwrap();
    assert!(app.screen().selected(DEPLOY).unwrap());
}

#[test]
fn collapsed_baka_shows_one_reminder_and_no_task_strip() {
    let mut app = workbench();
    let task = WAITING;
    let reminder = "role:button[Needs you]";
    app.wait_for(task).unwrap();
    app.send_host_event("worker-pills-mode", serde_json::json!("off"))
        .unwrap();
    assert!(!app.screen().matches(reminder).unwrap());
    assert!(!app.screen().matches("text:/^Record for/").unwrap());

    app.press("id:sidebar-toggle").unwrap();
    app.wait_for(reminder).unwrap();
    app.wait_for_gone(task, Duration::from_secs(2)).unwrap();
    assert_eq!(app.screen().count(reminder).unwrap(), 1);
    assert!(!app.screen().matches("text:/^Record for/").unwrap());
    app.press(reminder).unwrap();
    app.wait_for(task).unwrap();
    assert!(!app.screen().matches(reminder).unwrap());
}

#[test]
fn baka_choice_card_navigates_and_submits_the_current_decision() {
    let mut app = fixture_app("tests/fixtures/baka-choice-pill.tsx");
    app.wait_for("text:Rollout").unwrap();
    app.wait_for("text:2/3").unwrap();
    app.press("role:button[Previous pending choice]").unwrap();
    app.wait_for("text:Region").unwrap();
    app.press("role:button[Next pending choice]").unwrap();
    app.wait_for("text:Rollout").unwrap();
    app.press("role:button[Next pending choice]").unwrap();
    app.wait_for("text:Budget").unwrap();

    let submit = "role:button[Submit decision]";
    assert!(!app.screen().enabled(submit).unwrap());
    app.press("label:Reject").unwrap();
    app.press(submit).unwrap();
    app.wait_for("text:baka-root/12/D12/reject").unwrap();
    app.wait_for("text:This item is already closed.").unwrap();
}

#[test]
fn baka_choice_card_dismisses_the_current_item() {
    let mut app = fixture_app("tests/fixtures/baka-choice-pill.tsx");
    app.wait_for("text:Rollout").unwrap();
    app.press("role:button[Dismiss item]").unwrap();
    app.wait_for("text:dismiss/baka-root/11/D11").unwrap();
    app.wait_for("text:#D11 · Dismissed").unwrap();
    let submit = "role:button[Submit decision]";
    assert!(!app.screen().matches(submit).unwrap());
}

#[test]
fn baka_choice_strip_jumps_to_offscreen_items_and_hides_when_all_are_visible() {
    let mut app = fixture_app("tests/fixtures/baka-choice-pill.tsx");
    let count = "role:button[3 pending choices]";
    let up = "role:button[Previous pending choice]";
    let down = "role:button[Next pending choice]";
    app.wait_for("role:button[Show viewport]").unwrap();
    app.press("role:button[Show viewport]").unwrap();
    app.wait_for(count).unwrap();
    assert!(app.screen().enabled(up).unwrap());
    assert!(app.screen().enabled(down).unwrap());

    app.press(count).unwrap();
    app.wait_for("text:Current D10 / pending 3").unwrap();
    assert!(!app.screen().enabled(up).unwrap());
    app.press(down).unwrap();
    app.wait_for("text:Current D11 / pending 3").unwrap();
    app.press(down).unwrap();
    app.wait_for("text:Current D12 / pending 3").unwrap();
    assert!(!app.screen().enabled(down).unwrap());
    app.press(up).unwrap();
    app.wait_for("text:Current D11 / pending 3").unwrap();

    app.press("role:button[Show all choices]").unwrap();
    app.wait_for_gone(count, Duration::from_secs(2)).unwrap();
    app.press("role:button[Send prompt /test]").unwrap();
    app.wait_for("text:send:Run tests.").unwrap();
}

#[test]
fn baka_choice_strip_navigation_cancels_dismiss_all_until_confirmed_again() {
    let mut app = fixture_app("tests/fixtures/baka-choice-pill.tsx");
    let dismiss = "role:button[Dismiss all pending choices]";
    let confirm = "role:button[Confirm dismiss all pending choices]";
    app.wait_for("role:button[Show viewport]").unwrap();
    app.press("role:button[Show viewport]").unwrap();
    app.wait_for(dismiss).unwrap();
    app.press(dismiss).unwrap();
    app.wait_for(confirm).unwrap();
    app.press("role:button[Previous pending choice]").unwrap();
    app.wait_for("text:Current D10 / pending 3").unwrap();
    app.wait_for(dismiss).unwrap();
    app.press(dismiss).unwrap();
    app.wait_for(confirm).unwrap();
    app.press(confirm).unwrap();
    app.wait_for("text:Current D10 / pending 0").unwrap();
    let count = "role:button[3 pending choices]";
    let insert = "role:button[Insert prompt Review]";
    assert!(!app.screen().matches(count).unwrap());
    assert!(app.screen().enabled(insert).unwrap());
}

#[test]
fn baka_pinned_templates_activate_without_a_choice_strip_and_respect_editability() {
    let mut app = fixture_app("tests/fixtures/baka-choice-pill.tsx");
    let insert = "role:button[Insert prompt Review]";
    let send = "role:button[Send prompt /test]";
    app.wait_for(insert).unwrap();
    app.press(insert).unwrap();
    app.wait_for("text:insert:Review changes.").unwrap();
    app.press(send).unwrap();
    app.wait_for("text:insert:Review changes.send:Run tests.")
        .unwrap();
    app.press("role:button[Lock composer]").unwrap();
    assert!(!app.screen().enabled(insert).unwrap());
    assert!(!app.screen().enabled(send).unwrap());
}

#[test]
fn baka_pinned_template_shift_enter_inverts_the_action_once() {
    let mut app = fixture_app("tests/fixtures/baka-choice-pill.tsx");
    app.wait_for("role:button[Insert prompt Review]").unwrap();
    app.press_key("tab").unwrap();
    app.press_key("shift+enter").unwrap();
    app.wait_for("text:send:Review changes.").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:send:Review changes.insert:Review changes.")
        .unwrap();
}

#[test]
fn sidebar_actions_share_the_toggle_row_and_stay_anchored_when_unread_clears() {
    let search = "role:button[Search conversations]";
    let computers = "id:computer-filter-trigger";
    let mark = "role:button[Mark all as read]";
    let toggle = "id:sidebar-toggle";
    let bounds = |app: &nsh_testing::Headless, selector| {
        app.screen().layout(selector).unwrap().unwrap().bounds
    };
    for os in [Os::MacOs, Os::Windows, Os::Linux, Os::Web] {
        let mut app = workbench_on(os);
        app.wait_for(BAKA).unwrap();
        let anchor = bounds(&app, search);
        let button = bounds(&app, toggle);
        assert_eq!(anchor.size, Size::new(px(28.0), px(28.0)));
        assert_eq!(anchor.origin.x + anchor.size.width, px(232.0));
        assert_eq!(anchor.center().y, button.center().y);
        assert_eq!(
            bounds(&app, BAKA).origin.y,
            anchor.center().y * 2.0 + px(8.0)
        );
        assert!(!app.screen().matches(computers).unwrap());
        assert!(!app.screen().matches(mark).unwrap());
        app.send_host_event("remote-task", serde_json::json!(true))
            .unwrap();
        app.wait_for(computers).unwrap();
        let filter = bounds(&app, computers);
        app.send_host_event("baka-status", serde_json::json!("unread"))
            .unwrap();
        app.wait_for(mark).unwrap();
        let read = bounds(&app, mark);
        assert!(button.origin.x + button.size.width < read.origin.x);
        assert_eq!(read.origin.x + read.size.width + px(2.0), filter.origin.x);
        assert_eq!(
            filter.origin.x + filter.size.width + px(2.0),
            anchor.origin.x
        );
        assert_eq!(bounds(&app, search), anchor);
        assert_eq!(bounds(&app, computers), filter);
        app.press(mark).unwrap();
        app.wait_for_gone(mark, Duration::from_secs(2)).unwrap();
        assert_eq!(bounds(&app, search), anchor);
        assert_eq!(bounds(&app, computers), filter);
        app.press(toggle).unwrap();
        app.wait_for_gone(search, Duration::from_secs(2)).unwrap();
        assert!(!app.screen().matches(computers).unwrap());
    }
}

#[test]
fn single_computer_capsule_only_names_live_work_or_pending_decisions() {
    let mut app = workbench();
    app.wait_for(WAITING).unwrap();
    app.send_host_event("baka-capsule", serde_json::json!(true))
        .unwrap();
    let capsule = "id:baka-capsule";
    app.wait_for("id:baka-capsule >> text:Waiting on you")
        .unwrap();
    for (state, text) in [("working", Some("Working")), ("idle", None)] {
        app.send_host_event("baka-status", serde_json::json!(state))
            .unwrap();
        app.wait_for_gone(
            "id:baka-capsule >> text:Waiting on you",
            Duration::from_secs(2),
        )
        .unwrap();
        if let Some(status) = text {
            app.wait_for(&format!("id:baka-capsule >> text:{status}"))
                .unwrap();
        } else {
            app.wait_for_gone("id:baka-capsule >> text:Working", Duration::from_secs(2))
                .unwrap();
            assert!(
                !app.screen()
                    .matches("id:baka-capsule >> text:Idle")
                    .unwrap()
            );
        }
        assert_eq!(
            app.screen()
                .layout(capsule)
                .unwrap()
                .unwrap()
                .bounds
                .size
                .height,
            px(64.0)
        );
    }
}

#[test]
fn baka_capsule_hover_styles_glass_body_without_trigger_fill() {
    let mut app = workbench();
    app.wait_for(INBOX).unwrap();
    app.send_host_event("baka-capsule", serde_json::json!(true))
        .unwrap();
    app.wait_for("id:baka-capsule-glass").unwrap();

    let style_of = |app: &nsh_testing::Headless, selector: &str| {
        let style = app.screen().view_style(selector).unwrap().unwrap();
        (style.background_color, style.border_colors)
    };

    let (trigger_rest_bg, _) = style_of(&app, "id:baka-capsule");
    let (glass_rest_bg, glass_rest_border) = style_of(&app, "id:baka-capsule-glass");

    app.hover("id:baka-capsule").unwrap();
    let (trigger_hover_bg, _) = style_of(&app, "id:baka-capsule");
    let (glass_hover_bg, glass_hover_border) = style_of(&app, "id:baka-capsule-glass");
    assert_eq!(
        trigger_hover_bg, trigger_rest_bg,
        "outer capsule trigger must stay bare on hover so the avatar area stays unpainted"
    );
    assert_ne!(glass_hover_bg, glass_rest_bg);
    assert_ne!(glass_hover_border, glass_rest_border);

    app.hover("id:main").unwrap();
    let (glass_after_bg, glass_after_border) = style_of(&app, "id:baka-capsule-glass");
    assert_eq!(glass_after_bg, glass_rest_bg);
    assert_eq!(glass_after_border, glass_rest_border);
}

#[test]
fn sidebar_status_marks_turn_when_visible_stop_when_hidden_or_reduced_and_show_preview_tooltip() {
    use nsh_core::{Keyframes, MountItem, NodeId};
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};

    let mut app = fixture_app_with(
        "tests/fixtures/baka-workbench.tsx",
        Size::new(px(1280.0), px(800.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            reduce_motion: false,
            ..Environment::default()
        },
        true,
    );

    let turning = Arc::new(Mutex::new(HashSet::<NodeId>::new()));
    let turning_obs = turning.clone();
    app.observe(move |_, batch| {
        let mut set = turning_obs.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::ViewStyle { id, style } => {
                    if style
                        .animation
                        .is_some_and(|a| a.keyframes == Keyframes::Spin)
                    {
                        set.insert(*id);
                    } else {
                        set.remove(id);
                    }
                }
                MountItem::Delete { id } => {
                    set.remove(id);
                }
                _ => {}
            }
        }
    });

    app.wait_for("id:navigation >> role:button[Build package, In progress]")
        .unwrap();
    app.send_host_event("status-dot-scenario", serde_json::json!(true))
        .unwrap();
    app.wait_for("id:navigation >> role:button[Fix migration, Needs you]")
        .unwrap();

    let build_mark_id = app.screen().id("id:sidebar-task-status-build").unwrap();
    let deploy_mark_id = app.screen().id("id:sidebar-task-status-deploy").unwrap();
    let failed_mark_id = app.screen().id("id:sidebar-task-status-broken").unwrap();

    let is_turning = |id: NodeId| turning.lock().unwrap().contains(&id);
    assert!(is_turning(build_mark_id));
    assert!(!is_turning(deploy_mark_id));
    assert!(!is_turning(failed_mark_id));

    // Compact sidebar row shows preview in tooltip without inflating row height.
    let build_row = "id:navigation >> role:button[Build package, In progress]";
    let deploy_row = "id:navigation >> role:button[Deploy staging, Needs you]";
    assert_eq!(
        app.screen()
            .layout(build_row)
            .unwrap()
            .unwrap()
            .bounds
            .size
            .height,
        app.screen()
            .layout(deploy_row)
            .unwrap()
            .unwrap()
            .bounds
            .size
            .height,
    );
    app.hover(build_row).unwrap();
    app.run_for(Duration::from_millis(200)).unwrap();
    app.wait_for("text:Running cargo test --workspace").unwrap();

    // A third running task folds them all into one row that carries the motion.
    app.send_host_event("remote-task", serde_json::json!(true))
        .unwrap();
    app.hover("id:main").unwrap();
    app.wait_for_gone(build_row, Duration::from_secs(1))
        .unwrap();
    let folded_mark = app.screen().id("id:sidebar-tasks-running").unwrap();
    assert!(is_turning(folded_mark));

    // Hiding the sidebar or enabling Reduce Motion stops all motion immediately.
    app.send_host_event("sidebar-visible", false.into())
        .unwrap();
    assert!(turning.lock().unwrap().is_empty());
    app.send_host_event("sidebar-visible", true.into()).unwrap();
    assert!(is_turning(folded_mark));
    app.set_environment("reduce motion", |env| env.reduce_motion = true)
        .unwrap();
    assert!(turning.lock().unwrap().is_empty());
    app.set_environment("restore motion", |env| env.reduce_motion = false)
        .unwrap();
    assert!(is_turning(folded_mark));

    // Right task board displays the restrained preview subtitle, skips duplicate title previews, and stops turning when closed.
    app.press(BOARD).unwrap();
    app.wait_for("id:board >> text:Running cargo test --workspace")
        .unwrap();
    assert_eq!(
        app.screen()
            .layout("id:board >> role:button[Release notes, In progress]")
            .unwrap()
            .unwrap()
            .bounds
            .size
            .height,
        px(36.0),
    );
    assert_eq!(
        app.screen()
            .layout("id:board >> role:button[Build package, In progress]")
            .unwrap()
            .unwrap()
            .bounds
            .size
            .height,
        px(44.0),
    );
    let board_build_mark = app.screen().id("id:board-task-status-build").unwrap();
    assert!(is_turning(board_build_mark));
    app.press(BOARD).unwrap();
    app.run_for(Duration::from_millis(400)).unwrap();
    app.wait_for_gone("id:board", Duration::from_secs(1))
        .unwrap();
    assert!(!is_turning(board_build_mark));
}

#[test]
fn sidebar_stays_visible_in_rooms_and_pauses_in_settings() {
    use nsh_core::{Keyframes, MountItem, NodeId};
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};

    let mut app = super::stage_session_isolation::session_app("sidebar-surface-visibility.tsx");
    let turning = Arc::new(Mutex::new(HashSet::<NodeId>::new()));
    let turning_obs = turning.clone();
    app.observe(move |_, batch| {
        let mut set = turning_obs.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::ViewStyle { id, style } => {
                    if style
                        .animation
                        .is_some_and(|a| a.keyframes == Keyframes::Spin)
                    {
                        set.insert(*id);
                    } else {
                        set.remove(id);
                    }
                }
                MountItem::Delete { id } => {
                    set.remove(id);
                }
                _ => {}
            }
        }
    });

    app.wait_for("id:navigation >> text:Active build chat")
        .unwrap();
    app.wait_for("id:baka-sidebar-avatar-canvas").unwrap();
    let working_mark = app
        .screen()
        .id("id:sidebar-session-status-chat-working")
        .unwrap();
    let is_turning = || turning.lock().unwrap().contains(&working_mark);
    assert!(is_turning());

    // Switching to Rooms hides the conversation surface, while the shared sidebar keeps
    // BakaSidebarAvatar mounted and its turning status mark running.
    app.send_host_event("surface", serde_json::json!("rooms"))
        .unwrap();
    app.wait_for("text:surface=rooms settings=false convVisible=false")
        .unwrap();
    assert!(
        app.screen()
            .matches("id:baka-sidebar-avatar-canvas")
            .unwrap()
    );
    assert!(is_turning());

    // Opening Settings hides the shared sidebar, pausing it and unmounting the avatar canvas.
    app.send_host_event("settings", serde_json::json!(true))
        .unwrap();
    app.wait_for("text:surface=rooms settings=true convVisible=false")
        .unwrap();
    assert!(
        !app.screen()
            .matches("id:baka-sidebar-avatar-canvas")
            .unwrap()
    );
    assert!(!is_turning());

    // Closing Settings while still in Rooms restores both the avatar canvas and the turning mark.
    app.send_host_event("settings", serde_json::json!(false))
        .unwrap();
    app.wait_for("text:surface=rooms settings=false convVisible=false")
        .unwrap();
    app.wait_for("id:baka-sidebar-avatar-canvas").unwrap();
    assert!(is_turning());
}

#[test]
fn task_board_button_opens_and_closes_the_board() {
    let mut app = workbench();
    let open_board = "id:navigation >> role:button[Open task board]";
    let close_board = "id:navigation >> role:button[Close task board]";
    let expanded = |app: &nsh_testing::Headless, selector: &str| {
        app.screen().accessibility_state(selector).unwrap().expanded
    };

    app.wait_for(open_board).unwrap();
    assert!(!app.screen().matches("id:board").unwrap());
    assert_eq!(expanded(&app, open_board), Some(false));

    app.press(open_board).unwrap();
    app.wait_for("id:board >> role:button[New task]").unwrap();
    app.wait_for(close_board).unwrap();
    assert!(app.screen().selected(close_board).unwrap());
    assert_eq!(expanded(&app, close_board), Some(true));

    app.press(close_board).unwrap();
    app.wait_for_gone("id:board", Duration::from_secs(2))
        .unwrap();
    app.press(open_board).unwrap();
    app.wait_for("id:board >> role:button[New task]").unwrap();
    app.press("id:baka-panel-details").unwrap();
    app.wait_for("text:Session assets").unwrap();
    assert!(!app.screen().selected(open_board).unwrap());
}

#[test]
fn worker_pills_respect_default_when_sidebar_closed_always_and_off_modes() {
    let mut app = workbench();
    app.wait_for(WAITING).unwrap();

    let reminder = "role:button[Needs you]";

    // Default mode is when_sidebar_closed: hidden while sidebar is open, appears when sidebar closes.
    assert!(!app.screen().matches("id:baka-worker-pills").unwrap());
    app.press("id:sidebar-toggle").unwrap();
    app.wait_for_gone(WAITING, Duration::from_secs(2)).unwrap();
    app.wait_for("id:baka-worker-pills").unwrap();
    app.wait_for("id:baka-worker-pills >> role:button[Deploy staging, Needs you]")
        .unwrap();
    app.wait_for("id:baka-worker-pills >> role:button[Release notes, Working]")
        .unwrap();
    assert!(!app.screen().matches(reminder).unwrap());

    // Switching to off while sidebar stays hidden removes pills and restores the plain reminder.
    app.send_host_event("worker-pills-mode", serde_json::json!("off"))
        .unwrap();
    app.wait_for_gone("id:baka-worker-pills", Duration::from_secs(2))
        .unwrap();
    app.wait_for(reminder).unwrap();

    // Reopen sidebar and switch to when_sidebar_closed: pills stay hidden while sidebar is open.
    app.press("id:sidebar-toggle").unwrap();
    app.wait_for(WAITING).unwrap();
    app.send_host_event(
        "worker-pills-mode",
        serde_json::json!("when_sidebar_closed"),
    )
    .unwrap();
    assert!(!app.screen().matches("id:baka-worker-pills").unwrap());

    // Collapsed state stays a compact single row (strictly <= expanded height), and overflow
    // expansion is height-bounded in a Scroll container when many tasks exist.
    app.send_host_event("worker-pills-mode", serde_json::json!("always"))
        .unwrap();
    app.wait_for("id:baka-worker-pills").unwrap();
    app.send_host_event("many-tasks", serde_json::json!(true))
        .unwrap();
    app.wait_for("id:baka-worker-pills-toggle").unwrap();
    let collapsed_bounds = app
        .screen()
        .layout("id:baka-worker-pills")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        collapsed_bounds.size.height <= px(30.0),
        "collapsed worker pills strip must stay single-row height-bounded, got {:?}",
        collapsed_bounds.size.height
    );
    app.press("id:baka-worker-pills-toggle").unwrap();
    let expanded_bounds = app
        .screen()
        .layout("id:baka-worker-pills")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        expanded_bounds.size.height <= px(102.0),
        "expanded worker pills container must stay height-bounded, got {:?}",
        expanded_bounds.size.height
    );
    assert!(
        collapsed_bounds.size.height <= expanded_bounds.size.height,
        "collapsed height ({:?}) must never exceed expanded height ({:?})",
        collapsed_bounds.size.height,
        expanded_bounds.size.height
    );

    // Clicking an active pill opens its worker via work.openItem().
    app.press("id:baka-worker-pills >> role:button[Release notes, Working]")
        .unwrap();
    app.wait_for("id:record >> text:Record for Release notes")
        .unwrap();
}
