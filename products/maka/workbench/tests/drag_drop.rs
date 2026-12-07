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

use std::path::Path;

use nsh_core::prelude::{Instance, class};
use nsh_core::{
    geometry::{Points, point},
    platform::{Idiom, Os},
};
use nsh_testing::{DragOptions, Headless};

#[class]
#[derive(Default)]
struct DragTestHost {}

#[class]
impl DragTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn read_line(app: &Headless, prefix: &str) -> String {
    app.screen()
        .texts()
        .into_iter()
        .find(|t| t.starts_with(prefix))
        .unwrap_or_else(|| panic!("missing text line with prefix {prefix:?}"))
        .trim_start_matches(prefix)
        .to_string()
}

#[test]
fn view_responder_drag_reorders_and_drops_without_firing_inner_button_press() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut bundle_host = maka_workbench::bindings::ui_registry();
    bundle_host.native_values(&["host"]);
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir.join("tests/fixtures/drag-drop-components.tsx"),
        minify: false,
        split: false,
        ui_sets: nsh_base::registry()
            .sets()
            .into_iter()
            .map(Into::into)
            .chain(std::iter::once(bundle_host.into()))
            .collect(),
        asset_root_from: Some(manifest_dir.join("../../..")),
        ..Default::default()
    })
    .expect("bundle drag-drop-components fixture");

    let mut runtime_host = maka_workbench::bindings::ui_registry();
    runtime_host.value("host", || Instance::new(DragTestHost {}));

    let mut config = nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code));
    config.ui_sets = vec![nsh_base::registry(), runtime_host];
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("start headless workbench");
    app.first_render().expect("initial render");

    assert_eq!(read_line(&app, "TABS:"), "a,b,c");
    assert_eq!(read_line(&app, "TAB_CLICKS:"), "");
    assert_eq!(read_line(&app, "DROPS:"), "");

    // Plain click fires Button onPress without reordering.
    app.press("id:tab-b").expect("press tab-b");
    app.settle();
    assert_eq!(read_line(&app, "TABS:"), "a,b,c");
    assert_eq!(read_line(&app, "TAB_CLICKS:"), "b");

    // Dragging tab-b left past tab-a claims the outer View responder, reorders tabs,
    // and cancels the inner Button press.
    app.drag(
        "id:tab-b",
        point(Points(-120.0), Points(0.0)),
        DragOptions::default(),
    )
    .expect("drag tab-b before tab-a");
    app.settle();
    assert_eq!(read_line(&app, "TABS:"), "b,a,c");
    assert_eq!(read_line(&app, "TAB_CLICKS:"), "b");

    // Dragging a root note onto folder:specs drops cleanly without firing Button onPress.
    app.drag(
        "id:note-root",
        point(Points(0.0), Points(36.0)),
        DragOptions::default(),
    )
    .expect("drag root-note onto folder:specs");
    app.settle();
    assert_eq!(read_line(&app, "DROPS:"), "root-note->folder:specs");
    assert_eq!(read_line(&app, "NOTE_CLICKS:"), "");

    // Dragging a note already inside specs onto folder:specs (which sits inside root:area)
    // must stay a no-op and never fall through to root:area.
    app.drag(
        "id:note-specs",
        point(Points(0.0), Points(-36.0)),
        DragOptions::default(),
    )
    .expect("drag specs/child onto own folder:specs");
    app.settle();
    assert_eq!(read_line(&app, "DROPS:"), "root-note->folder:specs");
    assert_eq!(read_line(&app, "NOTE_CLICKS:"), "");
}
