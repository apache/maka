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

use std::{
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};

use nsh_core::{
    ApproxTextEngine, Command, EventKind, EventPayload, MountBatch, MountItem, PayloadValue,
    ROOT_ID, Size,
    desktop::{DesktopCommand, MenuItem, MenuRole},
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct DesktopMenuHost;

#[nsh_core::element::class]
impl DesktopMenuHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }
}

fn ui_sets() -> Vec<nsh_core::element::Registry> {
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(DesktopMenuHost));
    vec![nsh_base::registry(), registry]
}
use nsh_engine::{Bundle, Capabilities, Engine, EngineConfig, MountSink, Policy};
use serde_json::{Map, Value as JsonValue};

struct ChannelSink(Mutex<mpsc::Sender<MountBatch>>);

impl MountSink for ChannelSink {
    fn submit(&self, batch: MountBatch) {
        let _ = self.0.lock().unwrap().send(batch);
    }
}

fn bundled_residency_code() -> &'static str {
    static CODE: OnceLock<String> = OnceLock::new();
    CODE.get_or_init(|| {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let sets = ui_sets();
        nsh_bundler::bundle(&nsh_bundler::BundleOptions {
            entry: manifest_dir
                .join("tests/fixtures/desktop-residency.tsx")
                .canonicalize()
                .expect("canonicalize desktop-residency fixture"),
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
        .expect("bundle desktop-residency fixture")
        .code
    })
}

#[derive(Default)]
struct CapturedMenus {
    app_menu: Option<Arc<[MenuItem]>>,
    dock_menu: Option<Option<Arc<[MenuItem]>>>,
    tray_menu: Option<Arc<[MenuItem]>>,
}

impl CapturedMenus {
    fn ingest(&mut self, batch: &MountBatch) {
        for item in &batch.items {
            if let MountItem::Command {
                id: ROOT_ID,
                command: Command::Desktop(command),
            } = item
            {
                match &**command {
                    DesktopCommand::SetMenu(items) => {
                        self.app_menu = items.clone();
                    }
                    DesktopCommand::SetDockMenu(items) => {
                        self.dock_menu = Some(items.clone());
                    }
                    DesktopCommand::SetTray(tray) => {
                        self.tray_menu = tray.as_ref().map(|t| t.menu.clone());
                    }
                    _ => {}
                }
            }
        }
    }
}

fn drain_until(
    rx: &Receiver<MountBatch>,
    menus: &mut CapturedMenus,
    mut pred: impl FnMut(&CapturedMenus) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !pred(menus) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for desktop menus");
        let batch = rx
            .recv_timeout(remaining)
            .expect("engine stopped before emitting expected desktop menus");
        menus.ingest(&batch);
    }
}

fn start_fixture(
    os: Os,
    can_restart: bool,
) -> (
    Engine,
    Receiver<MountBatch>,
    nsh_engine::HostChannel,
    Arc<AtomicUsize>,
) {
    let sets = ui_sets();
    let config = EngineConfig {
        viewport: Size::new(px(960.0), px(640.0)),
        environment: Environment {
            os,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..EngineConfig::new({
            let mut capabilities = Capabilities::all();
            capabilities.host = vec!["*".into()];
            Bundle::source(bundled_residency_code().to_owned()).with_policy(Policy {
                declared: Some(capabilities),
                ..Policy::development()
            })
        })
    };
    if can_restart {
        let mut params = Map::new();
        params.insert("canRestart".into(), JsonValue::Bool(true));
        config.host.set_params(params);
    }
    let restarts = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&restarts);
    config.host.handle("desktop.restart", move |call| {
        counter.fetch_add(1, Ordering::SeqCst);
        call.resolve(JsonValue::Null);
    });
    let host = config.host.clone();
    let (tx, rx) = mpsc::channel();
    let engine = Engine::start(config, || ApproxTextEngine, ChannelSink(Mutex::new(tx)))
        .expect("start desktop-residency engine");
    (engine, rx, host, restarts)
}

fn find_submenu<'a>(items: &'a [MenuItem], label: &str) -> Option<&'a [MenuItem]> {
    items.iter().find_map(|item| match item {
        MenuItem::Submenu {
            label: title,
            items,
            ..
        } if title == label => Some(items.as_slice()),
        _ => None,
    })
}

fn action_id_with_label(items: &[MenuItem], label: &str) -> Option<u32> {
    items.iter().find_map(|item| match item {
        MenuItem::Action(action) if action.label == label => Some(action.id),
        _ => None,
    })
}

fn wait_for_count(counter: &AtomicUsize, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while counter.load(Ordering::SeqCst) < expected {
        assert!(
            Instant::now() < deadline,
            "expected desktop.restart count {expected}, got {}",
            counter.load(Ordering::SeqCst)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn macos_mounts_restart_in_app_dock_and_tray_menus_and_relocalizes() {
    let (engine, rx, host, restarts) = start_fixture(Os::MacOs, true);
    let mut menus = CapturedMenus::default();

    // Activate the tray icon so nativeDesktop populates Tray.set alongside Menu.setDockMenu.
    let _ = host.send("icon", JsonValue::String("line".into()));
    drain_until(&rx, &mut menus, |m| {
        m.app_menu.is_some()
            && m.dock_menu.as_ref().is_some_and(Option::is_some)
            && m.tray_menu.is_some()
    });

    // 1. Application menu: Maka -> Restart Maka immediately above Quit role
    let app_menu = menus.app_menu.as_ref().unwrap();
    let maka_submenu = find_submenu(app_menu, "Maka").expect("Maka app submenu");
    let quit_idx = maka_submenu
        .iter()
        .position(|item| matches!(item, MenuItem::Action(a) if a.role == Some(MenuRole::Quit)))
        .expect("Quit item in Maka submenu");
    let app_restart_id = match &maka_submenu[quit_idx - 1] {
        MenuItem::Action(action) => {
            assert_eq!(action.label, "Restart Maka");
            assert!(action.enabled);
            action.id
        }
        other => panic!("expected Restart Maka above Quit, got {other:?}"),
    };

    // 2. Dock menu: Restart Maka
    let dock_items = menus.dock_menu.as_ref().unwrap().as_ref().unwrap();
    let dock_restart_id =
        action_id_with_label(dock_items, "Restart Maka").expect("Restart Maka in Dock menu");

    // 3. Tray menu: Restart Maka immediately above Quit Maka
    let tray_items = menus.tray_menu.as_ref().unwrap();
    let tray_quit_idx = tray_items
        .iter()
        .position(|item| matches!(item, MenuItem::Action(a) if a.label == "Quit Maka"))
        .expect("Quit Maka in tray menu");
    let tray_restart_id = match &tray_items[tray_quit_idx - 1] {
        MenuItem::Action(action) => {
            assert_eq!(action.label, "Restart Maka");
            assert!(action.enabled);
            action.id
        }
        other => panic!("expected Restart Maka above Quit Maka in tray, got {other:?}"),
    };

    // 4. Selecting Restart Maka from all three menus dispatches desktop.restart
    let control = engine.control();
    for (step, id) in [app_restart_id, dock_restart_id, tray_restart_id]
        .into_iter()
        .enumerate()
    {
        control.dispatch_event(
            ROOT_ID,
            EventKind::Menu,
            EventPayload::Map(vec![("id", PayloadValue::Number(id as f64))]),
        );
        wait_for_count(&restarts, step + 1);
    }

    // 5. Switching locale updates all three menus to zh-CN
    let _ = host.send("locale", JsonValue::String("zh-CN".into()));
    drain_until(&rx, &mut menus, |m| {
        let app_zh = m
            .app_menu
            .as_deref()
            .and_then(|items| find_submenu(items, "Maka"))
            .and_then(|sub| action_id_with_label(sub, "重启 Maka"))
            .is_some();
        let dock_zh = m
            .dock_menu
            .as_ref()
            .and_then(Option::as_deref)
            .and_then(|items| action_id_with_label(items, "重启 Maka"))
            .is_some();
        let tray_zh = m
            .tray_menu
            .as_deref()
            .and_then(|items| action_id_with_label(items, "重启 Maka"))
            .is_some();
        app_zh && dock_zh && tray_zh
    });
}

#[test]
fn windows_mounts_restart_in_file_and_tray_menus_without_dock_menu() {
    let (engine, rx, host, restarts) = start_fixture(Os::Windows, true);
    let mut menus = CapturedMenus::default();

    let _ = host.send("icon", JsonValue::String("line".into()));
    drain_until(&rx, &mut menus, |m| {
        m.app_menu.is_some() && m.tray_menu.is_some()
    });

    assert!(
        menus.dock_menu.is_none(),
        "Windows should not set a Dock menu"
    );

    let app_menu = menus.app_menu.as_ref().unwrap();
    assert!(find_submenu(app_menu, "Maka").is_none());
    let file_submenu = find_submenu(app_menu, "File").expect("File submenu on Windows");
    let quit_idx = file_submenu
        .iter()
        .position(|item| matches!(item, MenuItem::Action(a) if a.label == "Quit Maka"))
        .expect("Quit Maka in File submenu");
    let app_restart_id = match &file_submenu[quit_idx - 1] {
        MenuItem::Action(action) => {
            assert_eq!(action.label, "Restart Maka");
            action.id
        }
        other => panic!("expected Restart Maka above Quit Maka in File menu, got {other:?}"),
    };

    let tray_items = menus.tray_menu.as_ref().unwrap();
    let tray_restart_id = action_id_with_label(tray_items, "Restart Maka")
        .expect("Restart Maka in Windows tray menu");

    let control = engine.control();
    for (step, id) in [app_restart_id, tray_restart_id].into_iter().enumerate() {
        control.dispatch_event(
            ROOT_ID,
            EventKind::Menu,
            EventPayload::Map(vec![("id", PayloadValue::Number(id as f64))]),
        );
        wait_for_count(&restarts, step + 1);
    }
}

#[test]
fn restart_is_omitted_from_all_menus_when_host_cannot_restart() {
    let (_engine, rx, host, _restarts) = start_fixture(Os::MacOs, false);
    let mut menus = CapturedMenus::default();

    let _ = host.send("icon", JsonValue::String("line".into()));
    drain_until(&rx, &mut menus, |m| {
        m.app_menu.is_some() && m.dock_menu.is_some() && m.tray_menu.is_some()
    });

    let maka_submenu = find_submenu(menus.app_menu.as_ref().unwrap(), "Maka").unwrap();
    assert!(action_id_with_label(maka_submenu, "Restart Maka").is_none());
    assert!(menus.dock_menu.as_ref().unwrap().is_none());
    assert!(action_id_with_label(menus.tray_menu.as_ref().unwrap(), "Restart Maka").is_none());
}

#[test]
fn tray_menu_toggles_and_auto_wakes_floating_baka_capsule() {
    let (engine, rx, host, _restarts) = start_fixture(Os::MacOs, true);
    let mut menus = CapturedMenus::default();
    let control = engine.control();

    let _ = host.send("icon", JsonValue::String("line".into()));
    let _ = host.send(
        "capsule",
        serde_json::json!({ "hasRequest": false, "dictating": false, "voice": "ready" }),
    );
    drain_until(&rx, &mut menus, |m| {
        m.tray_menu
            .as_deref()
            .and_then(|items| action_id_with_label(items, "Hide floating Baka"))
            .is_some()
    });

    // 1. Clicking Hide floating Baka in the tray switches the label to Show floating Baka.
    let hide_id = action_id_with_label(menus.tray_menu.as_ref().unwrap(), "Hide floating Baka")
        .expect("Hide floating Baka in tray");
    control.dispatch_event(
        ROOT_ID,
        EventKind::Menu,
        EventPayload::Map(vec![("id", PayloadValue::Number(hide_id as f64))]),
    );
    drain_until(&rx, &mut menus, |m| {
        m.tray_menu
            .as_deref()
            .and_then(|items| action_id_with_label(items, "Show floating Baka"))
            .is_some()
    });

    // 2. Switching locale updates the hidden toggle label in real time.
    let _ = host.send("locale", JsonValue::String("zh-CN".into()));
    drain_until(&rx, &mut menus, |m| {
        m.tray_menu
            .as_deref()
            .and_then(|items| action_id_with_label(items, "显示悬浮 Baka"))
            .is_some()
    });

    // 3. A new ShowOnDesktop request auto-wakes the capsule and clears temporary hide.
    let _ = host.send(
        "capsule",
        serde_json::json!({ "hasRequest": true, "dictating": false, "voice": "ready" }),
    );
    drain_until(&rx, &mut menus, |m| {
        m.tray_menu.as_deref().is_some_and(|items| {
            action_id_with_label(items, "显示悬浮 Baka").is_none()
                && action_id_with_label(items, "隐藏悬浮 Baka").is_none()
        })
    });
    let _ = host.send(
        "capsule",
        serde_json::json!({ "hasRequest": false, "dictating": false, "voice": "ready" }),
    );
    drain_until(&rx, &mut menus, |m| {
        m.tray_menu
            .as_deref()
            .and_then(|items| action_id_with_label(items, "隐藏悬浮 Baka"))
            .is_some()
    });

    // 4. Hide again, start a live call (auto-wake), hang up -> stays visible ("隐藏悬浮 Baka").
    let hide_zh_id = action_id_with_label(menus.tray_menu.as_ref().unwrap(), "隐藏悬浮 Baka")
        .expect("隐藏悬浮 Baka in tray");
    control.dispatch_event(
        ROOT_ID,
        EventKind::Menu,
        EventPayload::Map(vec![("id", PayloadValue::Number(hide_zh_id as f64))]),
    );
    drain_until(&rx, &mut menus, |m| {
        m.tray_menu
            .as_deref()
            .and_then(|items| action_id_with_label(items, "显示悬浮 Baka"))
            .is_some()
    });
    let _ = host.send(
        "capsule",
        serde_json::json!({ "hasRequest": false, "dictating": false, "voice": "call" }),
    );
    drain_until(&rx, &mut menus, |m| {
        m.tray_menu.as_deref().is_some_and(|items| {
            action_id_with_label(items, "显示悬浮 Baka").is_none()
                && action_id_with_label(items, "隐藏悬浮 Baka").is_none()
        })
    });
    let _ = host.send(
        "capsule",
        serde_json::json!({ "hasRequest": false, "dictating": false, "voice": "ready" }),
    );
    drain_until(&rx, &mut menus, |m| {
        m.tray_menu
            .as_deref()
            .and_then(|items| action_id_with_label(items, "隐藏悬浮 Baka"))
            .is_some()
    });

    // 5. Hide and toggle back to visible from the tray menu.
    let hide_again_id = action_id_with_label(menus.tray_menu.as_ref().unwrap(), "隐藏悬浮 Baka")
        .expect("隐藏悬浮 Baka in tray");
    control.dispatch_event(
        ROOT_ID,
        EventKind::Menu,
        EventPayload::Map(vec![("id", PayloadValue::Number(hide_again_id as f64))]),
    );
    drain_until(&rx, &mut menus, |m| {
        m.tray_menu
            .as_deref()
            .and_then(|items| action_id_with_label(items, "显示悬浮 Baka"))
            .is_some()
    });
    let show_zh_id = action_id_with_label(menus.tray_menu.as_ref().unwrap(), "显示悬浮 Baka")
        .expect("显示悬浮 Baka in tray");
    control.dispatch_event(
        ROOT_ID,
        EventKind::Menu,
        EventPayload::Map(vec![("id", PayloadValue::Number(show_zh_id as f64))]),
    );
    drain_until(&rx, &mut menus, |m| {
        m.tray_menu
            .as_deref()
            .and_then(|items| action_id_with_label(items, "隐藏悬浮 Baka"))
            .is_some()
    });
}
