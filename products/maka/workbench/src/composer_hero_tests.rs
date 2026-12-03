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

use nsh_core::{
    Bounds, MountItem, NodeId, PointerEvents, Points, Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};
use nsh_testing::Headless;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

#[nsh_core::element::class]
struct HeroHost;
#[nsh_core::element::class]
impl HeroHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    pub fn dictation_microphone_status(&self) -> String {
        "notDetermined".into()
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

fn start(idiom: Idiom) -> Headless {
    let mut registry = crate::bindings::ui_registry();
    registry.value("host", || Instance::new(HeroHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: std::path::Path::new("tests/fixtures/composer-hero.tsx")
            .canonicalize()
            .unwrap(),
        minify: false,
        split: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")),
        ..Default::default()
    })
    .unwrap();
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(900.0), px(700.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom,
            native_focus_scopes: true,
            fallback_key_bindings: true,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    Headless::start(config).unwrap()
}

fn bounds(app: &Headless, selector: &str) -> Bounds<Points> {
    let screen = app.screen();
    let id = screen.id(selector).unwrap();
    screen
        .layout_nodes()
        .into_iter()
        .find(|n| n.id == id)
        .unwrap()
        .bounds
}

fn assert_horizontally_centered(name: &str, item: Bounds<Points>, container: Bounds<Points>) {
    let delta = (f32::from(item.center().x) - f32::from(container.center().x)).abs();
    assert!(
        delta <= 1.0,
        "{name} should be horizontally centered inside composer hero (item={item:?}, container={container:?}, delta={delta})"
    );
}

#[test]
fn desktop_composer_hero_centers_mark_greeting_and_connection_prompt() {
    let mut app = start(Idiom::Desktop);
    let pointer_events = Arc::new(Mutex::new(HashMap::<NodeId, PointerEvents>::new()));
    let tracked = Arc::clone(&pointer_events);
    app.observe(move |_step, batch| {
        let mut map = tracked.lock().unwrap();
        for item in &batch.items {
            if let MountItem::ViewProps { id, props } = item {
                map.insert(*id, props.pointer_events);
            }
        }
    });
    app.wait_for("text:Make something remarkable").unwrap();

    let hero = bounds(&app, "id:composer-hero");
    let mark = bounds(&app, "id:composer-hero-mark");
    let greeting = bounds(&app, "text:Make something remarkable");

    assert!(
        hero.size.width > greeting.size.width + 100.0.into(),
        "hero should span the composer column width (hero={hero:?}, greeting={greeting:?})"
    );
    assert_horizontally_centered("HeroMark", mark, hero);
    assert_horizontally_centered("greeting", greeting, hero);
    let mark_greeting_gap = f32::from(greeting.top() - mark.bottom());
    assert!(
        mark_greeting_gap > 0.0 && mark_greeting_gap <= 8.0,
        "HeroMark should sit tightly above the greeting on desktop (gap={mark_greeting_gap}, mark={mark:?}, greeting={greeting:?})"
    );
    assert!(
        !app.screen()
            .matches("label:Add a model connection")
            .unwrap()
    );

    // Toggle missing-connection state and verify the prompt layout and CTA interaction.
    app.press_key("f2").unwrap();
    app.wait_for("label:Add a model connection").unwrap();

    let hero = bounds(&app, "id:composer-hero");
    let mark = bounds(&app, "id:composer-hero-mark");
    let greeting = bounds(&app, "text:Make something remarkable");
    let hint = bounds(
        &app,
        "text:Conversations need a model. Add a connection with your API key or account first.",
    );
    let cta = bounds(&app, "label:Add a model connection");

    assert_horizontally_centered("HeroMark (no connections)", mark, hero);
    assert_horizontally_centered("greeting (no connections)", greeting, hero);
    assert_horizontally_centered("connection hint", hint, hero);
    assert_horizontally_centered("Add a model connection button", cta, hero);
    assert!(
        mark.bottom() < greeting.top()
            && greeting.bottom() < hint.top()
            && hint.bottom() < cta.top(),
        "desktop no-connection hero should stack mark -> greeting -> hint -> CTA (mark={mark:?}, greeting={greeting:?}, hint={hint:?}, cta={cta:?})"
    );
    assert!(
        f32::from(hint.size.width) <= 421.0,
        "connection hint should stay constrained to a readable width (hint={hint:?})"
    );

    app.press("label:Add a model connection").unwrap();
    app.wait_for("text:settings:1").unwrap();

    // Open the completion menu: the faded hero disables pointer hit-testing so clicks where the
    // CTA sits cannot trigger settings, and restores hit-testing once the menu closes.
    let hero_id = app.screen().id("id:composer-hero").unwrap();
    app.type_text("id:message", "/").unwrap();
    app.wait_for("text:/help").unwrap();
    assert_eq!(
        app.screen()
            .view_style("id:composer-hero")
            .unwrap()
            .unwrap()
            .opacity,
        0.0
    );
    assert_eq!(
        pointer_events.lock().unwrap().get(&hero_id).copied(),
        Some(PointerEvents::None),
        "faded composer-hero must mount pointerEvents: none while completion is open"
    );

    app.press("label:Add a model connection").unwrap();
    app.wait_for("text:help:1").unwrap();
    app.wait_for_gone("text:/help", Duration::from_secs(2))
        .unwrap();
    assert!(
        app.shows("settings:1"),
        "clicking where the faded CTA sits must not trigger settings while completion is open"
    );
    assert_eq!(
        app.screen()
            .view_style("id:composer-hero")
            .unwrap()
            .unwrap()
            .opacity,
        1.0
    );
    assert_eq!(
        pointer_events.lock().unwrap().get(&hero_id).copied(),
        Some(PointerEvents::Auto),
        "composer-hero must restore pointerEvents: auto after completion closes"
    );

    app.press("label:Add a model connection").unwrap();
    app.wait_for("text:settings:2").unwrap();
}

#[test]
fn terminal_composer_hero_keeps_horizontal_centered_greeting() {
    let mut app = start(Idiom::Terminal);
    app.wait_for("text:Make something remarkable").unwrap();

    let hero = bounds(&app, "id:composer-hero");
    let greeting = bounds(&app, "text:Make something remarkable");
    assert!(
        greeting.origin.x > hero.origin.x + 100.0.into(),
        "terminal hero greeting should stay centered rather than flush left (greeting={greeting:?}, hero={hero:?})"
    );
    assert!(
        !app.screen()
            .matches("label:Add a model connection")
            .unwrap()
    );
    assert!(app.screen().matches("label:Connections & models").unwrap());
}
