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
    EventKind, EventPayload, Size, ViewKind,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::{DevicePixels, px},
};

#[nsh_core::element::class]
struct Pr8MigrationTestHost;

#[nsh_core::element::class]
impl Pr8MigrationTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

fn start_pr8_migration_fixture(idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(Pr8MigrationTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/maka-ui-pr8-migration.tsx")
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
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(1360.0), px(860.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    nsh_testing::Headless::start(config).unwrap()
}

#[test]
fn pr8_wave4_migrated_viewers_find_bars_sidebar_and_leaf_components_work_end_to_end_in_quickjs() {
    let mut app = start_pr8_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr8-migration-root").unwrap();

    // 1. Live theme switching across Light -> Dark -> Paper Dark Sidebar -> High Contrast -> Light
    app.wait_for("text:theme:light|dark:0|hc:0|term:0").unwrap();
    app.press("id:theme-dark").unwrap();
    app.wait_for("text:theme:dark|dark:1|hc:0|term:0").unwrap();
    app.press("id:theme-paper-mixed").unwrap();
    app.wait_for("text:theme:paper-mixed|dark:0|hc:0|term:0")
        .unwrap();
    app.press("id:theme-high-contrast").unwrap();
    app.wait_for("text:theme:high-contrast|dark:0|hc:1|term:0")
        .unwrap();
    app.press("id:theme-light").unwrap();
    app.wait_for("text:theme:light|dark:0|hc:0|term:0").unwrap();

    // 2. SidebarFoldRow on canvas toggles open/closed
    app.wait_for("text:fold:1|conv:1|convClosed:0|termClosed:0|refresh:0|local:0|guard:1")
        .unwrap();
    app.press("label:Toggle Maka Design System folder").unwrap();
    app.wait_for("text:fold:0|conv:1|convClosed:0|termClosed:0|refresh:0|local:0|guard:1")
        .unwrap();

    // 3. TokenCount toggles compact (124.6k) <-> exact (124,560)
    app.wait_for("text:124.6k").unwrap();
    app.press("label:Context tokens: 124.6k · Show exact token count")
        .unwrap();
    app.wait_for("text:124,560").unwrap();

    // 4. ConversationFindBar next/close & TerminalFindBar close
    app.wait_for("text:2/5").unwrap();
    app.press("id:conversation-find-next").unwrap();
    app.wait_for("text:3/5").unwrap();
    app.press("id:conversation-find-close").unwrap();
    app.press("id:terminal-find-close").unwrap();
    app.wait_for("text:fold:0|conv:2|convClosed:1|termClosed:1|refresh:0|local:0|guard:1")
        .unwrap();

    // 5. DocxDocumentView refresh button + SelectionQuestionGuard discard button
    app.wait_for("text:Wave 4 Migration Architecture Notes")
        .unwrap();
    app.press("label:Refresh current file").unwrap();
    app.wait_for("text:fold:0|conv:2|convClosed:1|termClosed:1|refresh:1|local:0|guard:1")
        .unwrap();
    app.press("label:Discard").unwrap();
    app.wait_for("text:fold:0|conv:2|convClosed:1|termClosed:1|refresh:1|local:0|guard:0")
        .unwrap();

    // 6. MediaViewer fallback & MirrorBrowser offline state
    app.wait_for("text:architecture-walkthrough.mp4").unwrap();
    app.wait_for("text:Mac Studio (Remote)").unwrap();
    app.press("label:This computer").unwrap();
    app.wait_for("text:fold:0|conv:2|convClosed:1|termClosed:1|refresh:1|local:1|guard:0")
        .unwrap();
}

#[test]
fn pr8_wave4_migrated_surfaces_render_cleanly_in_terminal_idiom() {
    let mut app = start_pr8_migration_fixture(Idiom::Terminal);
    app.wait_for("id:pr8-migration-root").unwrap();
    app.wait_for("text:theme:light|dark:1|hc:0|term:1").unwrap();
    app.wait_for("text:Wave 4 Migration Architecture Notes")
        .unwrap();
    app.wait_for("text:architecture-walkthrough.mp4").unwrap();
    app.wait_for("text:Mac Studio (Remote)").unwrap();

    // Terminal mode: PreviewTable selectionFill is opaque solid raised color and RelayBar Action radius is 0.
    app.press("id:pr8-tab-r1").unwrap();
    app.wait_for("id:pr8-r1-root").unwrap();
    app.wait_for("label:Cancel").unwrap();
    let cancel_style = app.screen().view_style("label:Cancel").unwrap().unwrap();
    assert_eq!(
        cancel_style.corner_radii,
        [px(0.0); 4],
        "RelayBar Action button must use 0 borderRadius in terminal idiom"
    );
    let fill_probe = app
        .screen()
        .match_texts("id:pr8-table-fill-probe")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let hex = fill_probe.strip_prefix("tableFill:").unwrap();
    assert!(
        hex.len() == 7 || hex.ends_with("ff"),
        "Terminal PreviewTable selectionFill should be opaque solid fill, got {hex}"
    );
}

#[test]
fn pr8_wave4_r1_real_layout_and_surface_invariants_hold_in_desktop() {
    let mut app = start_pr8_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr8-migration-root").unwrap();

    // 1. TokenCount compact quiet button stays left-aligned and never stretches across the 248px sidebar
    let token_btn = app
        .screen()
        .layout("label:Context tokens: 124.6k · Show exact token count")
        .unwrap()
        .unwrap();
    assert!(
        token_btn.bounds.size.width < px(120.0),
        "TokenCount button must stay compact, got {:?}",
        token_btn.bounds
    );

    // 2. Switch to Table & Media R1 real components view
    app.press("id:pr8-tab-r1").unwrap();
    app.wait_for("id:pr8-r1-root").unwrap();

    // 3. PreviewTable desktop selectionFill must be translucent (8-digit hex with alpha < 0xff)
    //    so multi-cell range highlight never paints an opaque cover over non-active cell text.
    let fill_probe = app
        .screen()
        .match_texts("id:pr8-table-fill-probe")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let hex = fill_probe.strip_prefix("tableFill:").unwrap();
    assert_eq!(
        hex.len(),
        9,
        "Desktop PreviewTable selectionFill must carry an alpha channel (#rrggbbaa), got {hex}"
    );
    let alpha = u8::from_str_radix(&hex[7..9], 16).unwrap();
    assert!(
        alpha > 0 && alpha < 0xff,
        "Desktop PreviewTable selectionFill must be translucent (0 < alpha < 255), got {hex} (alpha={alpha})"
    );

    // 4. Load both ImageThumbnail (!small) and MarkdownImageView (flow="block") real images
    app.wait_until("both R1 images mounted", Duration::from_secs(3), |screen| {
        screen
            .layout_nodes()
            .iter()
            .filter(|n| n.kind == ViewKind::Image)
            .count()
            >= 2
    })
    .unwrap();
    let image_ids: Vec<_> = app
        .screen()
        .layout_nodes()
        .iter()
        .filter(|n| n.kind == ViewKind::Image)
        .map(|n| n.id)
        .collect();
    let control = app.engine().control();
    for id in image_ids {
        control.dispatch_event(
            id,
            EventKind::Load,
            EventPayload::Image(Size::new(DevicePixels(180), DevicePixels(90))),
        );
    }
    app.wait_for("text:Open image · 180 × 90").unwrap();

    // 5. ImageThumbnail (!small): caption stacks VERTICALLY above the image (not side-by-side)
    let caption = app
        .screen()
        .layout("text:Open image · 180 × 90")
        .unwrap()
        .unwrap();
    let thumb_box = app
        .screen()
        .layout("id:r1-image-thumb-box")
        .unwrap()
        .unwrap();
    let thumb_img = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| {
            n.kind == ViewKind::Image
                && n.bounds.origin.x >= thumb_box.bounds.origin.x - px(1.0)
                && n.bounds.origin.x
                    < thumb_box.bounds.origin.x + thumb_box.bounds.size.width + px(1.0)
        })
        .expect("ImageThumbnail image node");
    assert!(
        caption.bounds.origin.y + caption.bounds.size.height <= thumb_img.bounds.origin.y + px(2.0),
        "ImageThumbnail (!small) caption {:?} must stack vertically above image {:?}",
        caption.bounds,
        thumb_img.bounds
    );

    // 6. MarkdownImageView (flow="block"): stays flush-left inside wide container (not centered)
    let md_box = app
        .screen()
        .layout("id:r1-markdown-image-box")
        .unwrap()
        .unwrap();
    let md_img = app
        .screen()
        .layout("role:image[Wave 4 block image]")
        .unwrap()
        .unwrap();
    assert!(
        md_box.bounds.size.width > px(300.0),
        "MarkdownImage container should be wide, got {:?}",
        md_box.bounds
    );
    assert!(
        (md_img.bounds.origin.x.0 - md_box.bounds.origin.x.0).abs() <= 4.0,
        "MarkdownImageView block image {:?} must align flush-left to container {:?}",
        md_img.bounds,
        md_box.bounds
    );

    // 7. RelayBar: Quick reply label stays flush-left inside flex-1 bare button, and Action keeps Desktop radius > 0
    app.wait_for("label:Quick reply").unwrap();
    let relay_btn = app.screen().layout("label:Quick reply").unwrap().unwrap();
    let relay_text = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| {
            n.kind == ViewKind::Text
                && n.bounds.origin.x >= relay_btn.bounds.origin.x - px(1.0)
                && n.bounds.origin.x < relay_btn.bounds.origin.x + relay_btn.bounds.size.width
                && n.bounds.origin.y >= relay_btn.bounds.origin.y - px(1.0)
                && n.bounds.origin.y < relay_btn.bounds.origin.y + relay_btn.bounds.size.height
        })
        .expect("RelayBar Quick reply inner text node");
    assert!(
        relay_btn.bounds.size.width > px(250.0),
        "RelayBar Quick reply button should span bar width, got {:?}",
        relay_btn.bounds
    );
    assert!(
        relay_text.bounds.origin.x.0 - relay_btn.bounds.origin.x.0 <= 16.0,
        "RelayBar Quick reply text {:?} must stay flush-left inside button {:?}",
        relay_text.bounds,
        relay_btn.bounds
    );
    let cancel_style = app.screen().view_style("label:Cancel").unwrap().unwrap();
    assert!(
        cancel_style.corner_radii[0] > px(0.0),
        "RelayBar Action button should keep rounded radius on Desktop, got {:?}",
        cancel_style.corner_radii
    );
}
