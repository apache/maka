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

//! The shared NSH bootstrap and native Host bindings used by each shell.
//! The deployment selects its root UI from ordinary installed packages.

mod attachment_paths;
pub mod bindings;
mod clipboard;
mod composer_input;
pub mod desktop_permissions;
pub mod host;
mod locales;
pub mod reload;

use nsh_engine::{Bundle, Capabilities, EngineConfig, Limits, Policy};
use std::path::{Path, PathBuf};
use tokio::sync::watch;

/// Whether the terminal or window the workbench shows in is in the
/// foreground; the shell puts it in the engine context. Without one the
/// workbench counts as in the background.
#[derive(Clone)]
pub struct Foreground(pub watch::Receiver<bool>);

/// Enables shell-quoted file path recognition on plain-text pastes.
/// Only terminal shells install this in the engine context because terminal
/// emulators deliver dragged files as bracketed-paste text rather than native
/// OS file drops.
#[derive(Clone, Copy, Debug, Default)]
pub struct TerminalPastePaths;

/// Reads and previews interface scale from the shell's pixel renderer.
/// The shell puts it in the engine context.
pub struct UiScale {
    pub preview: Box<dyn Fn(f32) -> Result<(), String> + Send + Sync>,
    pub current: Box<dyn Fn() -> Result<f32, String> + Send + Sync>,
}

pub const MERMAID_CHUNK_ID: &str = "maka-mermaid.js";

fn bundle_source(frame: &[u8]) -> String {
    String::from_utf8(zstd::decode_all(frame).expect("bundled UI frame"))
        .expect("bundled UI source")
}

pub fn mermaid_chunk_source() -> String {
    bundle_source(include_bytes!(concat!(env!("OUT_DIR"), "/mermaid.js.zst")))
}

/// Local user-private cache directory where remote Note media assets are materialized.
pub fn note_asset_cache_dir() -> Option<PathBuf> {
    bindings::note_assets::cache_dir().ok()
}

fn normalize_fs_read_root(path: &Path) -> Option<String> {
    normalize_fs_read_root_str(path.to_str()?)
}

fn normalize_fs_read_root_str(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if rest
            .get(..4)
            .is_some_and(|head| head.eq_ignore_ascii_case(r"UNC\"))
        {
            let plain = format!(r"\\{}", &rest[4..]);
            if plain.len() < 260 {
                return Some(plain);
            }
            return Some(raw.to_owned());
        }
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && &bytes[1..3] == b":\\"
            && rest.len() < 260
        {
            return Some(rest.to_owned());
        }
    }
    Some(raw.to_owned())
}

/// The common loader for trusted UI packages, without a product root or assets.
pub fn bootstrap_bundle() -> Bundle {
    bootstrap_bundle_with_media_roots(std::iter::empty())
}

/// The common loader with explicit `capabilities.fs.read` roots for Maka-managed media playback.
pub fn bootstrap_bundle_with_media_roots(media_roots: impl IntoIterator<Item = PathBuf>) -> Bundle {
    let mut capabilities = Capabilities::all();
    capabilities.host = vec!["*".into()];
    #[cfg(any(target_os = "macos", windows))]
    {
        capabilities
            .windows
            .as_mut()
            .expect("workbench windows")
            .overlay = true;
    }
    for root in media_roots {
        if let Some(normalized) = normalize_fs_read_root(&root)
            && !capabilities.fs.read.contains(&normalized)
        {
            capabilities.fs.read.push(normalized);
        }
    }
    Bundle::source(bundle_source(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/bootstrap.js.zst"
    ))))
    .with_policy(Policy {
        declared: Some(capabilities),
        ..Policy::development()
    })
}

/// The dedicated, trusted system-permission surface; it observes original interactions.
fn system_permission_bundle() -> Bundle {
    let mut capabilities = Capabilities::all();
    capabilities.host = vec![
        "computerPermissions.close".into(),
        "permissionGuide.reveal".into(),
        "appearance.textSize".into(),
        "appearance.fontWeight".into(),
    ];
    Bundle::source(bundle_source(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/computer-permission-setup.js.zst"
    ))))
    .with_policy(Policy {
        declared: Some(capabilities),
        ..Policy::development()
    })
}

/// Runs the UI bootstrap with the admitted Host bindings on `runtime`.
/// The backend sets the viewport and environment it presents in.
pub fn configuration(
    registry: nsh_core::element::Registry,
    runtime: tokio::runtime::Handle,
) -> EngineConfig {
    configuration_with_media_roots(registry, runtime, std::iter::empty())
}

#[nsh_core::element::class]
struct StartupHost;

#[nsh_core::element::class]
impl StartupHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        maka_i18n::system_locale()
    }
}

fn startup_progress_bundle() -> Bundle {
    let mut capabilities = Capabilities::all();
    capabilities.host = vec!["desktop.quit".into(), "startup.ready".into()];
    Bundle::source(bundle_source(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/startup-progress.js.zst"
    ))))
    .with_policy(Policy {
        declared: Some(capabilities),
        ..Policy::development()
    })
}

/// Returns the standard `nsh-base` UI element registry for standalone NSH surfaces (such as the Design System Gallery).
pub fn base_ui_registry() -> nsh_core::element::Registry {
    nsh_base::registry()
}

/// Minimal cross-platform startup view shown when Host boot or database
/// migration takes longer than the fast-start grace period.
pub fn startup_configuration(runtime: tokio::runtime::Handle) -> EngineConfig {
    let mut registry = bindings::ui_registry();
    registry.value("host", || nsh_core::element::Instance::new(StartupHost));
    EngineConfig {
        header_heights: nsh_core::NO_NATIVE_HEADER,
        limits: Limits::standalone(),
        ui_sets: vec![nsh_base::registry(), registry],
        runtime: Some(runtime),
        ..EngineConfig::new(startup_progress_bundle())
    }
}

/// Runs the UI bootstrap with explicit `capabilities.fs.read` roots for Maka-managed media files.
pub fn configuration_with_media_roots(
    registry: nsh_core::element::Registry,
    runtime: tokio::runtime::Handle,
    media_roots: impl IntoIterator<Item = PathBuf>,
) -> EngineConfig {
    EngineConfig {
        header_heights: nsh_core::NO_NATIVE_HEADER,
        limits: Limits::standalone(),
        ui_sets: vec![nsh_base::registry(), registry],
        network: Some(nsh_engine::net::network()),
        runtime: Some(runtime),
        ..EngineConfig::new(bootstrap_bundle_with_media_roots(media_roots))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ui_bundles_exclude_authoring_contracts_catalog() {
        for (name, bytes) in [
            (
                "bootstrap",
                include_bytes!(concat!(env!("OUT_DIR"), "/bootstrap.js.zst")).as_slice(),
            ),
            (
                "computer-permission-setup",
                include_bytes!(concat!(
                    env!("OUT_DIR"),
                    "/computer-permission-setup.js.zst"
                ))
                .as_slice(),
            ),
            (
                "startup-progress",
                include_bytes!(concat!(env!("OUT_DIR"), "/startup-progress.js.zst")).as_slice(),
            ),
        ] {
            let source = bundle_source(bytes);
            assert!(
                !source.contains("maka.agent.ToolProvider"),
                "{name} UI bundle unexpectedly pulled in the authoring-only plugin-sdk contracts catalog ({} bytes)",
                source.len()
            );
        }
    }

    use super::*;
    use nsh_core::access::{MediaFiles, TrustedPaths};

    #[test]
    fn normalize_fs_read_root_strips_windows_verbatim_prefixes() {
        assert_eq!(
            normalize_fs_read_root_str(r"\\?\C:\Users\m4n5t\.maka\application\host\plugin-data"),
            Some(r"C:\Users\m4n5t\.maka\application\host\plugin-data".to_owned())
        );
        assert_eq!(
            normalize_fs_read_root_str(r"\\?\UNC\fileserver\share\maka\plugin-data"),
            Some(r"\\fileserver\share\maka\plugin-data".to_owned())
        );
        assert_eq!(
            normalize_fs_read_root_str("/Users/m4n5ter/.maka/application/host/plugin-data"),
            Some("/Users/m4n5ter/.maka/application/host/plugin-data".to_owned())
        );
    }

    #[test]
    fn media_read_roots_grant_managed_assets_and_refuse_outside_files() {
        let base = std::env::temp_dir().join(format!(
            "maka-media-roots-test-{}",
            uuid::Uuid::now_v7().simple()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let plugin_data = base.join("plugin-data");
        let cache_dir = base.join("note-assets");
        let outside = base.join("outside.mp4");
        std::fs::write(&outside, b"outside").unwrap();

        // Build MediaFiles before plugin-data and note-assets exist (cold-start behavior).
        let bundle = bootstrap_bundle_with_media_roots([plugin_data.clone(), cache_dir.clone()]);
        let access = bundle.policy.access();
        let files = MediaFiles::new(&access, None, &TrustedPaths::default(), true);

        let local_video = plugin_data.join("abc").join("assets").join("clip.mp4");
        std::fs::create_dir_all(local_video.parent().unwrap()).unwrap();
        std::fs::write(&local_video, b"local").unwrap();

        let cached_video = cache_dir.join("cached.mp4");
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::write(&cached_video, b"cached").unwrap();

        let local_url = url::Url::from_file_path(&local_video).unwrap().to_string();
        let cached_url = url::Url::from_file_path(&cached_video).unwrap().to_string();
        let outside_url = url::Url::from_file_path(&outside).unwrap().to_string();
        let traversal_url = format!(
            "{}/../outside.mp4",
            url::Url::from_file_path(&plugin_data).unwrap()
        );

        assert!(
            access.media_url(&local_url, None, Some(&files)).is_some(),
            "local managed plugin-data video should be granted"
        );
        assert!(
            access.media_url(&cached_url, None, Some(&files)).is_some(),
            "cached remote note-assets video should be granted"
        );
        assert!(
            access.media_url(&outside_url, None, Some(&files)).is_none(),
            "arbitrary files outside managed roots must stay refused"
        );
        assert!(
            access
                .media_url(&traversal_url, None, Some(&files))
                .is_none(),
            "parent traversal out of managed roots must stay refused"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[nsh_core::element::class]
    struct ExportTestHost;

    #[nsh_core::element::class]
    impl ExportTestHost {
        #[getter]
        pub fn system_locale(&self) -> String {
            "en".into()
        }

        #[getter]
        pub fn root_id(&self) -> String {
            "local".into()
        }
    }

    fn start_export_fixture(
        fixture: &str,
        viewport: (f32, f32),
        clock: Option<nsh_engine::Clock>,
        environment: nsh_core::platform::Environment,
    ) -> nsh_testing::Headless {
        use nsh_core::{Size, element::Instance, prelude::px};
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut registry = crate::bindings::ui_registry();
        registry.value("host", || Instance::new(ExportTestHost));
        let sets = vec![nsh_base::registry(), registry];
        let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
            entry: manifest_dir
                .join("tests/fixtures")
                .join(fixture)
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
        let mut config = nsh_engine::EngineConfig {
            viewport: Size::new(px(viewport.0), px(viewport.1)),
            environment,
            ui_sets: sets,
            ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
        };
        if let Some(clock) = clock {
            config.clock = clock;
        }
        nsh_testing::Headless::start(config).unwrap()
    }

    #[test]
    fn dictation_sends_only_if_the_draft_quotes_are_unchanged() {
        use nsh_core::platform::{Environment, Idiom, Os};
        for add_quote in [true, false] {
            let mut app = start_export_fixture(
                "inline-dictation.tsx",
                (800.0, 640.0),
                None,
                Environment {
                    os: Os::MacOs,
                    idiom: Idiom::Desktop,
                    ..Environment::default()
                },
            );
            app.wait_for("role:button[Microphone]").unwrap();
            app.press("role:button[Microphone]").unwrap();
            app.wait_for("role:button[Transcribe and send]").unwrap();
            app.press("role:button[Transcribe and send]").unwrap();
            app.wait_for("text:Transcribing…").unwrap();
            if add_quote {
                app.press("role:button[Add forwarded quote]").unwrap();
            }
            app.press("role:button[Complete transcription]").unwrap();
            app.wait_for("role:button[Microphone]").unwrap();
            app.wait_for("text:周五下午开会").unwrap();
            app.wait_for(if add_quote {
                "text:Unsent"
            } else {
                "text:Sent: 周五下午开会"
            })
            .unwrap();
        }
    }

    fn start_selection_context_fixture(idiom: nsh_core::platform::Idiom) -> nsh_testing::Headless {
        use nsh_core::platform::{Environment, Os};
        use std::time::{Duration, SystemTime};
        let dec_12_1200z = SystemTime::UNIX_EPOCH + Duration::from_secs(1_797_076_800);
        start_export_fixture(
            "selection-context-copy.tsx",
            (800.0, 1080.0),
            Some(nsh_engine::Clock::manual(dec_12_1200z)),
            Environment {
                os: Os::MacOs,
                idiom,
                ..Environment::default()
            },
        )
    }

    fn select_export_action(app: &mut nsh_testing::Headless, action: &str) {
        app.wait_for("role:menuitem[Export]").unwrap();
        app.press("role:menuitem[Export]").unwrap();
        let item = format!("role:menuitem[{action}]");
        app.wait_for(&item).unwrap();
        app.press(&item).unwrap();
        app.wait_for_gone("role:menuitem", std::time::Duration::from_secs(3))
            .unwrap();
    }

    #[test]
    fn context_menu_export_submenu_completes_after_popup_unmount_across_chat_room_and_baka() {
        let mut app = start_selection_context_fixture(nsh_core::platform::Idiom::Desktop);
        app.wait_for("text:/Alpha beta gamma/").unwrap();
        app.wait_for("text:/Room one two three/").unwrap();
        app.wait_for("text:/Baka apple banana/").unwrap();
        app.wait_for("text:export-state:idle|toast:none").unwrap();

        // Standard MessageRow: right-click submenu triggers async readOriginal + exportMessageText
        // even after ContextMenu immediately unmounts on MenuItem select.
        app.right_click("text:/Alpha beta gamma/").unwrap();
        select_export_action(&mut app, "Export as Markdown");
        app.wait_for(
            "text:export-state:text:md:assistant|toast:info:Exported Markdown to /tmp/out.md",
        )
        .unwrap();

        // RoomMessageRow (context-menu only entrypoint): copy as image completes after popup closes.
        app.right_click("text:/Room one two three/").unwrap();
        select_export_action(&mut app, "Copy as image");
        app.wait_for(
            "text:export-state:image:copy:room:truncated=false|toast:info:Copied message as image.",
        )
        .unwrap();

        // BakaReply: truncated copy & save image exports both surface warning toasts.
        app.right_click("text:/Baka apple banana/").unwrap();
        select_export_action(&mut app, "Copy as image");
        app.wait_for(
            "text:export-state:image:copy:baka:truncated=true|toast:warning:Copied image, but content was truncated because the message is too long. Export as Markdown for the full content.",
        )
        .unwrap();

        app.right_click("text:/Baka apple banana/").unwrap();
        select_export_action(&mut app, "Save as image");
        app.wait_for(
            "text:export-state:image:save:baka:truncated=true|toast:warning:Saved image to /tmp/out.png, but content was truncated because the message is too long. Export as Markdown for the full content.",
        )
        .unwrap();
    }

    #[test]
    fn terminal_idiom_hides_all_message_export_entrypoints() {
        let mut app = start_selection_context_fixture(nsh_core::platform::Idiom::Terminal);
        app.wait_for("text:/Alpha beta gamma/").unwrap();
        app.wait_for("text:/Room one two three/").unwrap();
        app.wait_for("text:/Baka apple banana/").unwrap();

        assert!(
            !app.screen().matches("role:button[Export]").unwrap(),
            "terminal UI must not render message export buttons"
        );
        assert!(
            !app.screen().matches("role:menuitem[Export]").unwrap(),
            "terminal UI must not expose message export menu items"
        );

        // Even if text is selected and a context menu opens on Room or Baka messages in terminal mode,
        // Export and Quick Q&A must stay absent.
        app.drag(
            "text:/Room one two three/",
            nsh_core::Point::new(nsh_core::prelude::px(120.0), nsh_core::prelude::px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.right_click("text:/Room one two three/").unwrap();
        assert!(
            !app.screen().matches("role:menuitem[Export]").unwrap(),
            "terminal Room context menu must not expose Export"
        );
        assert!(
            !app.screen().matches("role:menuitem[Quick Q&A]").unwrap(),
            "terminal Room context menu must not expose Quick Q&A even with text selected"
        );
        app.press_key("escape").unwrap();

        app.drag(
            "text:/Baka apple banana/",
            nsh_core::Point::new(nsh_core::prelude::px(120.0), nsh_core::prelude::px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.right_click("text:/Baka apple banana/").unwrap();
        assert!(
            !app.screen().matches("role:menuitem[Export]").unwrap(),
            "terminal Baka context menu must not expose Export"
        );
        assert!(
            !app.screen().matches("role:menuitem[Quick Q&A]").unwrap(),
            "terminal Baka context menu must not expose Quick Q&A even with text selected"
        );
        assert!(
            !app.screen()
                .matches("role:menuitem[Select messages]")
                .unwrap(),
            "terminal UI must not expose Select messages"
        );
        assert!(
            !app.screen().matches("role:button[Select message]").unwrap(),
            "terminal UI must not expose message selection checkboxes"
        );
    }

    #[test]
    fn selection_context_menu_opens_quick_qa_panel_and_hides_when_disabled() {
        use nsh_core::prelude::px;
        let mut app = start_selection_context_fixture(nsh_core::platform::Idiom::Desktop);
        app.wait_for("text:/Alpha beta gamma/").unwrap();
        app.wait_for("text:/Room one two three/").unwrap();
        app.wait_for("text:/Baka apple banana/").unwrap();
        app.wait_for(
            "text:quick-qa:enabled=true|open=false|closes=0|staleCancelled=false|samples=0|reloads=0|system=none|lang=none|history=none|prompt=none",
        )
        .unwrap();

        // Without a text selection, Quick Q&A must not appear in context menus.
        app.right_click("text:/Alpha beta gamma/").unwrap();
        app.wait_for("role:menuitem[Copy message]").unwrap();
        assert!(
            !app.screen().matches("role:menuitem[Quick Q&A]").unwrap(),
            "Quick Q&A must stay hidden when no text is selected"
        );
        app.press_key("escape").unwrap();

        // Drag-selecting text in MessageRow exposes Quick Q&A and auto-submits the selection directly.
        app.drag(
            "text:/Alpha beta gamma/",
            nsh_core::Point::new(px(120.0), px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.right_click("text:/Alpha beta gamma/").unwrap();
        app.wait_for("role:menuitem[Copy selection]").unwrap();
        app.wait_for("role:menuitem[Quick Q&A]").unwrap();
        app.press("role:menuitem[Quick Q&A]").unwrap();

        app.wait_for("text:/Quick answer:/").unwrap();
        app.wait_for("text:Ask a follow-up").unwrap();
        app.wait_for("text:/quick-qa:enabled=true\\|open=true\\|closes=0\\|staleCancelled=false\\|samples=1\\|reloads=0\\|system=selection\\|lang=en/")
            .unwrap();

        // Hot-reloading the plugin (fresh activate() instance remounting with preserved panel.params)
        // must never re-submit the already-consumed selection request.
        app.press("role:button[Hot reload Quick Q&A]").unwrap();
        app.wait_for("text:/samples=1\\|reloads=1/").unwrap();
        assert!(
            app.screen()
                .matches("text:/samples=1\\|reloads=1/")
                .unwrap(),
            "hot-reloading with preserved panel.params must not trigger a duplicate sample"
        );
        assert!(
            !app.screen().matches("role:button[Remove quote]").unwrap(),
            "selection Quick Q&A must auto-submit instead of staging a pending quote banner"
        );
        assert!(
            !app.screen().matches("text:/prompt=> /").unwrap(),
            "selection auto-submit must send the selected text cleanly without blockquote/template prefix"
        );

        // From-selection panel menu must offer Close (not Back).
        app.press("role:button[Launcher actions]").unwrap();
        app.wait_for("role:menuitem[Close]").unwrap();
        assert!(
            !app.screen().matches("role:menuitem[Back]").unwrap(),
            "fromSelection panel menu must label its exit action Close instead of Back"
        );
        app.press_key("escape").unwrap();

        // Escape in fromSelection mode invokes input.close() directly once streaming finishes.
        app.press_key("escape").unwrap();
        app.wait_for("text:/quick-qa:enabled=true\\|open=false\\|closes=1/")
            .unwrap();

        // Selecting text in RoomMessageRow auto-submits with the selection system prompt,
        // and the follow-up input remains usable with the default system prompt.
        app.drag(
            "text:/Room one two three/",
            nsh_core::Point::new(px(120.0), px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.right_click("text:/Room one two three/").unwrap();
        app.wait_for("role:menuitem[Quick Q&A]").unwrap();
        app.press("role:menuitem[Quick Q&A]").unwrap();
        app.wait_for("text:/samples=2\\|reloads=1\\|system=selection/")
            .unwrap();

        app.type_text("text:Ask a follow-up", "What is this?")
            .unwrap();
        app.press_key("enter").unwrap();
        app.wait_for("text:What is this?").unwrap();
        app.wait_for("text:/samples=3\\|reloads=1\\|system=default.*\\|prompt=What is this\\?/")
            .unwrap();

        // Switching to QuickQaTool's history scope must surface the saved selection turn.
        app.press("role:button[Show QA history]").unwrap();
        app.wait_for("text:/history=[^|]+::/").unwrap();

        // Switching runtime UI locale via currentLocale.set('zh-CN') updates the emitted
        // selection system prompt language instruction dynamically.
        app.press("role:button[Switch locale zh-CN]").unwrap();
        app.drag(
            "text:/Baka apple banana/",
            nsh_core::Point::new(px(120.0), px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.right_click("text:/Baka apple banana/").unwrap();
        app.wait_for("role:menuitem[快问快答]").unwrap();
        app.press("role:menuitem[快问快答]").unwrap();
        app.wait_for("text:/samples=4\\|reloads=1\\|system=selection\\|lang=zh-CN/")
            .unwrap();
        app.press("role:button[Switch locale en]").unwrap();
        app.press("role:button[Launcher actions]").unwrap();
        app.wait_for("role:menuitem[Close]").unwrap();
        app.press("role:menuitem[Close]").unwrap();
        app.wait_for("text:/quick-qa:enabled=true\\|open=false\\|closes=2/")
            .unwrap();

        // Disabling quick-qa hides the Quick Q&A menu item even when text is selected.
        app.press("role:button[Toggle Quick Q&A]").unwrap();
        app.wait_for("text:/quick-qa:enabled=false/").unwrap();
        app.drag(
            "text:/Alpha beta gamma/",
            nsh_core::Point::new(px(120.0), px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.right_click("text:/Alpha beta gamma/").unwrap();
        app.wait_for("role:menuitem[Copy selection]").unwrap();
        assert!(
            !app.screen().matches("role:menuitem[Quick Q&A]").unwrap(),
            "Quick Q&A must hide when the quick-qa tool is disabled"
        );
    }

    #[test]
    fn selection_quick_qa_handles_consecutive_quote_replacement_and_mid_stream_retrigger() {
        use nsh_core::prelude::px;
        let mut app = start_selection_context_fixture(nsh_core::platform::Idiom::Desktop);
        app.wait_for("text:/Alpha beta gamma/").unwrap();
        app.wait_for("text:/Room one two three/").unwrap();
        app.wait_for("text:/Baka apple banana/").unwrap();
        app.wait_for("text:/quick-qa:enabled=true\\|open=false\\|closes=0/")
            .unwrap();

        // 1. Start a slow selection auto-submit stream and type an unsent follow-up draft.
        app.press("role:button[Arm slow stream]").unwrap();
        app.hover("text:/Room one two three/").unwrap();
        app.drag(
            "text:/Room one two three/",
            nsh_core::Point::new(px(120.0), px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.right_click("text:/Room one two three/").unwrap();
        app.wait_for("role:menuitem[Quick Q&A]").unwrap();
        app.press("role:menuitem[Quick Q&A]").unwrap();
        app.wait_for("text:/Stale streaming partial/").unwrap();
        app.type_text("text:Ask a follow-up", "unsent draft")
            .unwrap();
        app.wait_for("text:unsent draft").unwrap();

        // 2. Retriggering Quick Q&A mid-stream:
        //    a) If openPanel is rejected (e.g. launcher conversation refuses to close), active stream is NOT reset.
        app.press("role:button[Toggle reject open]").unwrap();
        app.drag(
            "text:/Baka apple banana/",
            nsh_core::Point::new(px(120.0), px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.right_click("text:/Baka apple banana/").unwrap();
        app.wait_for("role:menuitem[Quick Q&A]").unwrap();
        app.press("role:menuitem[Quick Q&A]").unwrap();
        assert!(
            app.screen().matches("text:/staleCancelled=false/").unwrap(),
            "rejected openPanel must not prematurely reset or cancel the active quick-qa stream"
        );
        assert!(
            app.screen()
                .matches("text:/Stale streaming partial/")
                .unwrap(),
            "active quick-qa transcript must remain intact when openPanel is rejected"
        );

        //    b) Once openPanel commits, mounting QuickQaPanelView aborts the stale run, clears unsent draft,
        //       auto-submits the fresh selection cleanly, and drops any late chunks from the superseded stream.
        app.press("role:button[Toggle reject open]").unwrap();
        app.drag(
            "text:/Baka apple banana/",
            nsh_core::Point::new(px(120.0), px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.right_click("text:/Baka apple banana/").unwrap();
        app.wait_for("role:menuitem[Quick Q&A]").unwrap();
        app.press("role:menuitem[Quick Q&A]").unwrap();
        app.wait_for("text:/staleCancelled=true/").unwrap();
        app.wait_for("text:/Quick answer:/").unwrap();
        app.wait_for("text:/samples=1\\|reloads=0\\|system=selection/")
            .unwrap();
        assert!(
            !app.screen().matches("text:unsent draft").unwrap(),
            "re-opening Quick Q&A with a new selection must reset unsent follow-up draft"
        );

        // Force the superseded stream to emit late progress + finished events: it must not resurrect.
        app.press("role:button[Release stale stream]").unwrap();
        assert!(
            !app.screen().matches("text:/STALE_RESURRECTED/").unwrap(),
            "late events from a cancelled quick-qa run must never overwrite the new thread"
        );
        assert!(
            !app.screen()
                .matches("text:/Stale streaming partial/")
                .unwrap(),
            "cancelled quick-qa turn must not remain in the fresh thread"
        );
        assert!(
            app.screen().matches("text:/samples=1/").unwrap(),
            "fresh selection must complete cleanly as a single new sample"
        );
    }

    #[test]
    fn multi_select_forward_preserves_selection_on_cancel_and_appends_a_whole_batch() {
        let mut app = start_selection_context_fixture(nsh_core::platform::Idiom::Desktop);
        app.wait_for("text:/User first second/").unwrap();
        app.right_click("text:/User first second/").unwrap();
        select_export_action(&mut app, "Select messages");
        app.press("role:button[Select message] >> nth=0").unwrap();
        app.press("role:button[Forward to conversation]").unwrap();
        app.wait_for("role:button[Preview 2 messages]").unwrap();
        assert!(
            !app.screen()
                .matches("role:dialog[Forward to conversation] >> text:/Alpha beta gamma/")
                .unwrap()
        );
        app.press("role:button[Preview 2 messages]").unwrap();
        app.wait_for("role:dialog[Fixture Thread] >> text:/Alpha beta gamma/")
            .unwrap();
        app.wait_for("role:dialog[Fixture Thread] >> text:/User first second/")
            .unwrap();
        app.press_key("escape").unwrap();
        app.wait_for("role:button[Preview 2 messages]").unwrap();
        app.wait_for("text:export-state:idle|toast:none").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for("text:2 messages selected").unwrap();
        app.wait_for("text:export-state:idle|toast:none").unwrap();

        app.press("role:button[Forward to conversation]").unwrap();
        app.press("role:button[Add to draft · Almost full]")
            .unwrap();
        app.wait_for("text:You can attach up to 16 quotes.")
            .unwrap();
        app.press("role:button[Add to draft · Implementation]")
            .unwrap();
        app.wait_for("text:export-state:Implementation:prior,s1/a1,s1/u1|toast:none")
            .unwrap();
        app.press("role:button[Expand 2 messages]").unwrap();
        app.wait_for("role:dialog[Fixture Thread] >> text:/Alpha beta gamma/")
            .unwrap();
        app.wait_for("role:dialog[Fixture Thread] >> text:/User first second/")
            .unwrap();
        assert!(
            !app.screen()
                .matches("role:dialog[Fixture Thread] >> role:button[Show message source]")
                .unwrap()
        );
        app.press("role:dialog[Fixture Thread] >> role:button[Close]")
            .unwrap();
        app.wait_for("role:button[Expand 2 messages]").unwrap();
        assert!(
            !app.screen()
                .matches("role:button[Forward to conversation]")
                .unwrap()
        );
    }

    #[test]
    fn retry_forward_to_new_conversation_saves_to_the_already_created_draft() {
        let mut app = start_selection_context_fixture(nsh_core::platform::Idiom::Desktop);
        app.wait_for("text:/User first second/").unwrap();
        app.right_click("text:/User first second/").unwrap();
        select_export_action(&mut app, "Select messages");
        app.press("role:button[Forward to conversation]").unwrap();
        app.press("role:button[New conversation]").unwrap();
        app.press("text:Current workspace").unwrap();
        app.press("role:button[New conversation in Current workspace]")
            .unwrap();
        app.wait_for("text:Could not save the draft.").unwrap();
        app.press("role:button[Retry]").unwrap();
        app.wait_for("text:export-state:Created 1:s1/u1|toast:none")
            .unwrap();
        app.wait_for("role:button[Expand 1 message]").unwrap();
    }

    #[test]
    fn multi_select_forward_keeps_selection_when_saving_the_draft_fails() {
        let mut app = start_selection_context_fixture(nsh_core::platform::Idiom::Desktop);
        app.wait_for("text:/User first second/").unwrap();
        app.right_click("text:/User first second/").unwrap();
        select_export_action(&mut app, "Select messages");
        app.press("role:button[Forward to conversation]").unwrap();
        app.press("role:button[Add to draft · Offline]").unwrap();
        app.wait_for("text:Could not save the draft.").unwrap();
        app.wait_for("role:button[Preview 1 message]").unwrap();
        app.press("role:button[Close]").unwrap();
        app.wait_for("text:1 message selected").unwrap();
        app.press("role:button[Forward to conversation]").unwrap();
        app.press("role:button[Add to draft · Offline]").unwrap();
        app.wait_for("text:Could not save the draft.").unwrap();
        app.press("role:button[Add to draft · Implementation]")
            .unwrap();
        app.wait_for("text:export-state:Implementation:prior,s1/u1|toast:none")
            .unwrap();
        app.wait_for("role:button[Expand 1 message]").unwrap();
    }

    #[test]
    fn multi_select_batch_export_orders_chronologically_handles_cancel_and_escape() {
        let mut app = start_selection_context_fixture(nsh_core::platform::Idiom::Desktop);
        app.wait_for("text:/Alpha beta gamma/").unwrap();
        app.wait_for("text:/User first second/").unwrap();
        app.wait_for("text:/Room one two three/").unwrap();
        app.wait_for("text:/Baka apple banana/").unwrap();

        // Enter multi-select from the 2nd message (userRow), then check the 1st (assistantRow).
        app.right_click("text:/User first second/").unwrap();
        select_export_action(&mut app, "Select messages");

        app.wait_for("text:1 message selected").unwrap();
        app.wait_for("role:button[Export as Markdown]").unwrap();

        // Fixture has 5 exportable rows (1 pre-selected + 4 unselected) and 1 deleted room row
        // which must not render a checkbox.
        assert!(
            app.screen()
                .matches("role:button[Select message] >> nth=3")
                .unwrap(),
            "all 4 remaining exportable messages must show checkboxes"
        );
        assert!(
            !app.screen()
                .matches("role:button[Select message] >> nth=4")
                .unwrap(),
            "deleted room message must not render a selection checkbox"
        );

        // Check the first unselected message (assistantRow) to verify reverse-order clicks
        // still export strictly chronologically (assistant before user).
        app.press("role:button[Select message] >> nth=0").unwrap();
        app.wait_for("text:2 messages selected").unwrap();
        app.press("role:button[Export as Markdown]").unwrap();

        app.wait_for(
            "text:export-state:batch:md:assistant,user|toast:info:Exported Markdown to /tmp/out.md",
        )
        .unwrap();
        assert!(
            !app.screen()
                .matches("role:button[Export as Markdown]")
                .unwrap(),
            "successful batch export must exit multi-select mode"
        );

        // Enter multi-select from Room agent message and trigger a cancelled save dialog:
        // selection mode and selection count must stay preserved.
        app.right_click("text:/mercury venus earth/").unwrap();
        select_export_action(&mut app, "Select messages");
        app.wait_for("text:1 message selected").unwrap();

        app.press("role:button[Export as plain text]").unwrap();
        app.wait_for("text:/export-state:batch:cancelled/").unwrap();
        assert!(
            app.screen().matches("text:1 message selected").unwrap(),
            "cancelled save dialog must preserve current selection"
        );

        // Pressing Escape exits multi-select mode and removes selection controls.
        app.press_key("escape").unwrap();
        assert!(
            !app.screen().matches("text:1 message selected").unwrap(),
            "Escape must exit multi-select mode"
        );
        assert!(
            !app.screen().matches("role:button[Select message]").unwrap(),
            "exiting multi-select must unmount checkboxes"
        );

        // BakaReply entrypoint enters multi-select and Cancel exits cleanly.
        app.right_click("text:/Baka apple banana/").unwrap();
        select_export_action(&mut app, "Select messages");
        app.wait_for("text:1 message selected").unwrap();
        app.press("role:button[Cancel]").unwrap();
        assert!(
            !app.screen().matches("text:1 message selected").unwrap(),
            "Cancel button must exit multi-select mode"
        );
    }

    #[test]
    fn multi_select_covers_button_entry_clear_zero_state_batch_images_and_session_switch() {
        let mut app = start_selection_context_fixture(nsh_core::platform::Idiom::Desktop);
        app.wait_for("text:/Alpha beta gamma/").unwrap();
        app.wait_for("text:/Baka apple banana/").unwrap();
        app.wait_for("text:export-state:idle|toast:none").unwrap();

        // Enter multi-select via the message action bar Export button menu (not context menu).
        app.press("role:button[Export] >> nth=0").unwrap();
        app.wait_for("role:menuitem[Select messages]").unwrap();
        app.press("role:menuitem[Select messages]").unwrap();
        app.wait_for("text:1 message selected").unwrap();

        // Clear selection transitions cleanly to 0-selected state and disables all 4 export actions.
        app.press("role:button[Clear selection]").unwrap();
        app.wait_for("text:No messages selected").unwrap();
        assert!(
            !app.screen()
                .matches("role:button[Clear selection]")
                .unwrap(),
            "Clear selection must hide when 0 messages are selected"
        );
        for action in [
            "role:button[Export as Markdown]",
            "role:button[Export as plain text]",
            "role:button[Copy as image]",
            "role:button[Save as image]",
        ] {
            assert!(
                app.press(action).is_err(),
                "{action} must be disabled when 0 messages are selected"
            );
        }
        assert!(
            app.screen()
                .matches("text:export-state:idle|toast:none")
                .unwrap(),
            "disabled export buttons must not trigger export"
        );

        // Select assistantRow (nth=0) and BakaReply (nth=3 of remaining 4) and run batch Copy image.
        app.press("role:button[Select message] >> nth=0").unwrap();
        app.wait_for("text:1 message selected").unwrap();
        app.press("role:button[Select message] >> nth=3").unwrap();
        app.wait_for("text:2 messages selected").unwrap();
        app.press("role:button[Copy as image]").unwrap();
        app.wait_for(
            "text:export-state:batch:image:copy:assistant,baka:truncated=true|toast:warning:Copied image, but content was truncated because the message is too long. Export as Markdown for the full content.",
        )
        .unwrap();
        assert!(
            !app.screen().matches("role:button[Copy as image]").unwrap(),
            "successful batch Copy image must exit multi-select mode"
        );

        // Enter via assistant More -> Export submenu and run batch Save image with truncated warning toast.
        app.press("role:button[More] >> nth=0").unwrap();
        select_export_action(&mut app, "Select messages");
        app.wait_for("text:1 message selected").unwrap();
        app.press("role:button[Select message] >> nth=3").unwrap();
        app.wait_for("text:2 messages selected").unwrap();
        app.press("role:button[Save as image]").unwrap();
        app.wait_for(
            "text:export-state:batch:image:save:assistant,baka:truncated=true|toast:warning:Saved image to /tmp/out.png, but content was truncated because the message is too long. Export as Markdown for the full content.",
        )
        .unwrap();
        assert!(
            !app.screen().matches("role:button[Save as image]").unwrap(),
            "successful batch Save image must exit multi-select mode"
        );

        // Switching sessions automatically exits and clears multi-select mode.
        app.press("role:button[Export] >> nth=0").unwrap();
        app.wait_for("role:menuitem[Select messages]").unwrap();
        app.press("role:menuitem[Select messages]").unwrap();
        app.wait_for("text:1 message selected").unwrap();
        app.press("role:button[Switch session]").unwrap();
        assert!(
            !app.screen().matches("text:1 message selected").unwrap(),
            "switching sessions must exit multi-select mode"
        );
        assert!(
            !app.screen().matches("role:button[Select message]").unwrap(),
            "switching sessions must unmount checkboxes"
        );

        // Switching reading view (e.g. chat -> trajectory) also exits multi-select mode.
        app.press("role:button[Export] >> nth=0").unwrap();
        app.wait_for("role:menuitem[Select messages]").unwrap();
        app.press("role:menuitem[Select messages]").unwrap();
        app.wait_for("text:1 message selected").unwrap();
        app.press("role:button[Switch view]").unwrap();
        assert!(
            !app.screen().matches("text:1 message selected").unwrap(),
            "switching view mode must exit multi-select mode"
        );
    }

    #[test]
    fn multi_select_escape_respects_pane_focus_and_text_editing_and_hides_hover_export() {
        let mut app = start_selection_context_fixture(nsh_core::platform::Idiom::Desktop);
        app.wait_for("text:/Alpha beta gamma/").unwrap();
        app.wait_for("text:sibling-escape:0").unwrap();
        assert!(
            app.screen().matches("role:button[Export]").unwrap(),
            "single-message hover Export buttons must be present before entering multi-select"
        );

        // Start with focus in the sibling pane, then enter multi-select via the Export button menu.
        // Entering multi-select must hide single-message Export buttons and move focus into the
        // primary pane so an immediate Escape exits multi-select cleanly.
        app.press("role:button[Focus sibling pane]").unwrap();
        app.press("role:button[Export] >> nth=0").unwrap();
        app.wait_for("role:menuitem[Select messages]").unwrap();
        app.press("role:menuitem[Select messages]").unwrap();
        app.wait_for("text:1 message selected").unwrap();
        assert!(
            !app.screen().matches("role:button[Export]").unwrap(),
            "single-message hover Export buttons must hide while multi-select is active"
        );

        // Moving focus to the sibling pane must prevent the primary pane from hijacking Escape.
        app.press("role:button[Focus sibling pane]").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for("text:sibling-escape:1").unwrap();
        assert!(
            app.screen().matches("text:1 message selected").unwrap(),
            "Escape pressed in a focused sibling pane must not exit another pane's multi-select"
        );

        // Moving focus into a text input inside the primary pane must not hijack Escape either.
        app.press("role:button[Focus primary draft]").unwrap();
        app.press_key("escape").unwrap();
        assert!(
            app.screen().matches("text:1 message selected").unwrap(),
            "Escape pressed while editing a text input must not exit multi-select"
        );
        assert!(
            app.screen().matches("text:sibling-escape:1").unwrap(),
            "sibling pane must not receive Escape when primary pane holds focus"
        );

        // Pressing Clear selection unmounts the Clear button; focus stays on Cancel so Escape
        // still exits multi-select cleanly.
        app.press("role:button[Clear selection]").unwrap();
        app.wait_for("text:No messages selected").unwrap();
        app.press_key("escape").unwrap();
        assert!(
            !app.screen().matches("text:No messages selected").unwrap(),
            "Escape after Clear selection must exit multi-select"
        );
        assert!(
            app.screen().matches("role:button[Export]").unwrap(),
            "exiting multi-select must restore single-message hover Export buttons"
        );

        // Re-entering via ContextMenu from an unfocused pane also restores focus to the primary
        // pane so pressing Escape immediately exits multi-select and restores hover Export buttons.
        app.press("role:button[Focus sibling pane]").unwrap();
        app.right_click("text:/User first second/").unwrap();
        select_export_action(&mut app, "Select messages");
        app.wait_for("text:1 message selected").unwrap();

        app.press_key("escape").unwrap();
        assert!(
            !app.screen().matches("text:1 message selected").unwrap(),
            "Escape immediately after entering via ContextMenu must exit multi-select"
        );
        assert!(
            app.screen().matches("text:sibling-escape:1").unwrap(),
            "focus must have moved off the sibling pane on enter()"
        );
    }

    #[test]
    fn link_context_menu_copies_and_opens_links_across_chat_room_baka_and_sources() {
        use nsh_core::{
            platform::{Environment, Idiom, Os},
            prelude::px,
        };
        let mut app = start_export_fixture(
            "link-context-copy.tsx",
            (800.0, 900.0),
            None,
            Environment {
                os: Os::Windows,
                idiom: Idiom::Desktop,
                ..Environment::default()
            },
        );

        let menu_labels = |app: &nsh_testing::Headless| -> Vec<String> {
            app.menu()
                .unwrap_or_default()
                .into_iter()
                .map(|entry| entry.label)
                .collect()
        };

        app.wait_for("Apache Maka").unwrap();
        app.wait_for("Room Guide").unwrap();
        app.wait_for("Baka Docs").unwrap();
        app.wait_for("Apache Source Link").unwrap();

        // 1. Ordinary link in Chat MessageRow: Copy link copies exact URL + toast; Open link triggers openLink.
        app.right_click("Apache Maka").unwrap();
        assert_eq!(menu_labels(&app), ["Open link", "Copy link"]);
        app.choose_menu_item("Copy link").unwrap();
        app.wait_for("text:opened:none|toast:info:Link copied")
            .unwrap();
        assert_eq!(
            app.screen().clipboard(),
            Some("https://github.com/apache/maka")
        );
        app.right_click("Apache Maka").unwrap();
        app.choose_menu_item("Open link").unwrap();
        app.wait_for("text:opened:https://github.com/apache/maka|toast:info:Link copied")
            .unwrap();

        // 2. Link containing nested strong + code elements copies its exact URL.
        app.right_click("bold and code docs").unwrap();
        assert_eq!(menu_labels(&app), ["Open link", "Copy link"]);
        app.choose_menu_item("Copy link").unwrap();
        assert_eq!(
            app.screen().clipboard(),
            Some("https://example.com/nested?a=1&b=2")
        );

        // 2b. With active text selection in MessageRow, right-clicking a link offers Copy selection
        //     alongside Open link & Copy link, and both actions copy their respective targets.
        app.drag(
            "text:/Plain chat intro/",
            nsh_core::Point::new(px(90.0), px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.right_click("Apache Maka").unwrap();
        assert_eq!(
            menu_labels(&app),
            ["Copy selection", "Open link", "Copy link"]
        );
        app.choose_menu_item("Copy selection").unwrap();
        let copied_sel = app.screen().clipboard().unwrap_or_default().to_owned();
        assert!(
            !copied_sel.is_empty() && copied_sel != "https://github.com/apache/maka",
            "Copy selection must copy selected text, got: {copied_sel:?}"
        );
        app.right_click("Apache Maka").unwrap();
        app.choose_menu_item("Copy link").unwrap();
        assert_eq!(
            app.screen().clipboard(),
            Some("https://github.com/apache/maka")
        );

        // 3. Blank href link in TextView does not open the link copy menu.
        app.right_click("blank link").unwrap();
        assert!(
            app.menu().is_none(),
            "blank href links must not open the link context menu"
        );
        // Dismiss any outer message ContextMenu that caught the fallback right click.
        app.press_key("escape").unwrap();

        // 4. Plain non-link text in MessageRow keeps the message ContextMenu without Copy link.
        app.right_click("text:/Plain chat intro/").unwrap();
        app.wait_for("role:menuitem[Copy message]").unwrap();
        assert!(
            !app.screen().matches("role:menuitem[Copy link]").unwrap(),
            "non-link message text must not show Copy link"
        );
        app.press_key("escape").unwrap();

        // 5. RoomMessageRow and BakaReply links both offer localized Copy link.
        app.right_click("Room Guide").unwrap();
        assert_eq!(menu_labels(&app), ["Open link", "Copy link"]);
        app.choose_menu_item("Copy link").unwrap();
        assert_eq!(
            app.screen().clipboard(),
            Some("https://example.com/room-guide")
        );

        app.right_click("Baka Docs").unwrap();
        assert_eq!(menu_labels(&app), ["Open link", "Copy link"]);
        app.choose_menu_item("Copy link").unwrap();
        assert_eq!(
            app.screen().clipboard(),
            Some("https://example.com/baka-docs")
        );

        // 6. Non-TextView AnswerSourceList link opens Maka ContextMenu with Copy link & Open link,
        //    and whitespace-only source link disables its context menu.
        app.right_click("role:link[Apache Source Link]").unwrap();
        app.wait_for("role:menuitem[Open link]").unwrap();
        app.wait_for("role:menuitem[Copy link]").unwrap();
        app.press("role:menuitem[Copy link]").unwrap();
        assert_eq!(
            app.screen().clipboard(),
            Some("https://apache.org/licenses/LICENSE-2.0")
        );

        app.wait_for_gone(
            "role:menuitem[Copy link]",
            std::time::Duration::from_secs(3),
        )
        .unwrap();
        app.right_click("role:link[Blank Source Link]").unwrap();
        assert!(
            !app.screen().matches("role:menuitem[Copy link]").unwrap(),
            "whitespace-only source links must not open Copy link context menu"
        );
    }

    #[test]
    fn baka_reply_selection_toolbar_context_menu_footer_marks_and_active_turn_guard() {
        use nsh_core::prelude::px;
        let mut app = start_selection_context_fixture(nsh_core::platform::Idiom::Desktop);
        app.wait_for("text:/Baka apple banana/").unwrap();
        app.wait_for("text:baka-side:idle|opened=none|active=false")
            .unwrap();

        // 1. SideNotes under BakaReply: unmatched & unread side questions show; idle matched mark
        //    is underlined in TextView and omitted from SideNotes.
        app.press("role:button[Toggle baka side notes]").unwrap();
        app.wait_for("role:button[Side question: Whole Baka side]")
            .unwrap();
        app.wait_for("role:button[Side question: Unread Baka side]")
            .unwrap();
        assert!(
            !app.screen()
                .matches("role:button[Side question: Matched Baka side]")
                .unwrap(),
            "idle side question whose quote matched in TextView should be underlined rather than duplicated in SideNotes"
        );
        app.press("role:button[Side question: Whole Baka side]")
            .unwrap();
        app.wait_for("text:baka-side:idle|opened=side-unmatched|active=false")
            .unwrap();

        // 2. Selecting text in BakaReply reveals floating SelectionToolbar (Quote / Comment / Ask beside)
        //    and scrollTick dismisses the floating overlay.
        app.drag(
            "text:/Baka apple banana/",
            nsh_core::Point::new(px(120.0), px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.wait_for("role:button[Quote]").unwrap();
        app.wait_for("role:button[Comment]").unwrap();
        assert!(
            app.screen().matches("role:button[Ask beside]").unwrap(),
            "SelectionToolbar must show Ask beside for finished Baka turns"
        );
        app.press("role:button[Bump baka scroll tick]").unwrap();
        assert!(
            !app.screen().matches("role:button[Comment]").unwrap(),
            "scrollTick must dismiss floating SelectionToolbar on BakaReply"
        );

        // 3. SelectionToolbar actions: Comment and Ask beside.
        app.drag(
            "text:/Baka apple banana/",
            nsh_core::Point::new(px(120.0), px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.wait_for("role:button[Comment]").unwrap();
        app.press("role:button[Comment]").unwrap();
        app.wait_for(r"text:/baka-side:comment:[^|]+\|opened=side-unmatched/")
            .unwrap();

        app.drag(
            "text:/Baka apple banana/",
            nsh_core::Point::new(px(120.0), px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.wait_for("role:button[Ask beside] >> nth=0").unwrap();
        // Verify context menu coexistence with Quick Q&A, Comment on selection…, and Ask about the selection beside.
        app.right_click("text:/Baka apple banana/").unwrap();
        app.wait_for("role:menuitem[Copy selection]").unwrap();
        app.wait_for("role:menuitem[Quick Q&A]").unwrap();
        app.wait_for("role:menuitem[Quote selection]").unwrap();
        app.wait_for("role:menuitem[Comment on selection…]")
            .unwrap();
        app.wait_for("role:menuitem[Ask about the selection beside]")
            .unwrap();
        app.press("role:menuitem[Ask about the selection beside]")
            .unwrap();
        app.wait_for(r"text:/baka-side:ask:[A-Za-z][^|]*\|opened=side-unmatched/")
            .unwrap();
        assert!(
            !app.screen()
                .matches("text:baka-side:ask:whole|opened=side-unmatched|active=false")
                .unwrap(),
            "context menu Ask about the selection beside must pass the selected passage, not whole"
        );

        // 4. Right-click without selection offers Quote message & Ask beside (no Comment on selection…).
        app.right_click("text:/Baka apple banana/").unwrap();
        app.wait_for("role:menuitem[Quote message]").unwrap();
        app.wait_for("role:menuitem[Ask beside]").unwrap();
        assert!(
            !app.screen()
                .matches("role:menuitem[Comment on selection…]")
                .unwrap(),
            "Comment on selection… must only appear when text is selected"
        );
        app.press("role:menuitem[Ask beside]").unwrap();
        app.wait_for("text:baka-side:ask:whole|opened=side-unmatched|active=false")
            .unwrap();

        // 5. Bottom hover bar buttons: Quote message and Ask beside (plus bindPress preserving selection).
        app.press("role:button[Ask beside]").unwrap();
        app.wait_for("text:baka-side:ask:whole|opened=side-unmatched|active=false")
            .unwrap();

        app.drag(
            "text:/Baka apple banana/",
            nsh_core::Point::new(px(120.0), px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.wait_for("role:button[Ask about the selection beside]")
            .unwrap();
        app.press("role:button[Ask about the selection beside]")
            .unwrap();
        app.wait_for(r"text:/baka-side:ask:[A-Za-z][^|]*\|opened=side-unmatched/")
            .unwrap();
        assert!(
            !app.screen()
                .matches("text:baka-side:ask:whole|opened=side-unmatched|active=false")
                .unwrap(),
            "bottom Ask about the selection beside button must preserve selected passage via bindPress"
        );

        // 6. Active Turn guard: while active, Ask beside disappears from footer, context menu, and toolbar.
        app.press("role:button[Toggle baka active turn]").unwrap();
        app.wait_for("text:/active=true/").unwrap();
        assert!(
            !app.screen().matches("role:button[Ask beside]").unwrap(),
            "bottom Ask beside button must be hidden during an active Baka turn"
        );
        app.right_click("text:/Baka apple banana/").unwrap();
        app.wait_for("role:menuitem[Quote message]").unwrap();
        assert!(
            !app.screen().matches("role:menuitem[Ask beside]").unwrap(),
            "context menu Ask beside must be hidden during an active Baka turn"
        );
        app.press_key("escape").unwrap();

        app.drag(
            "text:/Baka apple banana/",
            nsh_core::Point::new(px(120.0), px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.wait_for("role:button[Quote]").unwrap();
        app.wait_for("role:button[Comment]").unwrap();
        assert!(
            !app.screen().matches("role:button[Ask beside]").unwrap(),
            "SelectionToolbar must omit Ask beside during an active Baka turn"
        );

        app.press("role:button[Quote]").unwrap();
        app.wait_for("role:button[Remove quote]").unwrap();
        assert!(
            !app.screen().matches("role:button[Ask beside]").unwrap(),
            "Ask beside must stay hidden while quoting from an active Baka turn"
        );

        app.press("role:button[Toggle baka active turn]").unwrap();
        app.wait_for("text:/active=false/").unwrap();
        app.wait_for("role:button[Ask beside] >> nth=0").unwrap();
        assert!(
            !app.screen()
                .matches("role:button[Ask beside] >> nth=1")
                .unwrap(),
            "DraftQuotes must not render an Ask beside button"
        );
        app.press("role:button[Remove quote]").unwrap();
        assert!(
            !app.screen().matches("role:button[Remove quote]").unwrap(),
            "Remove quote in DraftQuotes must still clear the draft quote"
        );
    }

    #[test]
    fn final_actions_and_message_row_respect_running_draft_quote_and_keep_selection_on_reject() {
        use nsh_core::prelude::px;
        let mut app = start_selection_context_fixture(nsh_core::platform::Idiom::Desktop);
        app.wait_for("text:/Alpha beta gamma/").unwrap();
        app.wait_for("text:/Baka apple banana/").unwrap();

        // Enable side questions on assistantRow (FinalActions + MessageRow SelectionToolbar).
        app.press("role:button[Toggle assistant side]").unwrap();
        app.press("role:button[Toggle reject assistant ask]")
            .unwrap();

        // 1. Selecting text in assistantRow and triggering FinalActions Ask when side.ask returns
        //    false (e.g. Too many quotes) must preserve the user's text selection.
        app.drag(
            "text:/Alpha beta gamma/",
            nsh_core::Point::new(px(120.0), px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.wait_for("role:button[Ask about the selection beside]")
            .unwrap();
        app.press("role:button[Ask about the selection beside]")
            .unwrap();
        app.right_click("text:/Alpha beta gamma/").unwrap();
        app.wait_for("role:menuitem[Copy selection]").unwrap();
        app.wait_for("role:menuitem[Ask about the selection beside]")
            .unwrap();
        app.press_key("escape").unwrap();

        app.press("role:button[Toggle baka active turn]").unwrap();
        app.wait_for("text:/active=true/").unwrap();
        app.drag(
            "text:/Baka apple banana/",
            nsh_core::Point::new(px(120.0), px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.wait_for("role:button[Quote]").unwrap();
        app.press("role:button[Quote]").unwrap();
        app.wait_for("role:button[Remove quote]").unwrap();

        assert!(
            !app.screen().matches("role:button[Ask beside]").unwrap(),
            "running draft quote must hide Ask beside across FinalActions and BakaReply"
        );
        app.right_click("text:/Alpha beta gamma/").unwrap();
        assert!(
            !app.screen().matches("role:menuitem[Ask beside]").unwrap(),
            "running draft quote must hide Ask beside in FinalActions context menu"
        );
        app.press_key("escape").unwrap();

        app.drag(
            "text:/Alpha beta gamma/",
            nsh_core::Point::new(px(120.0), px(0.0)),
            nsh_testing::DragOptions::default(),
        )
        .unwrap();
        app.wait_for("role:button[Quote]").unwrap();
        assert!(
            !app.screen().matches("role:button[Ask beside]").unwrap(),
            "running draft quote must hide Ask beside in MessageRow SelectionToolbar"
        );

        app.press("role:button[Toggle baka active turn]").unwrap();
        app.wait_for("text:/active=false/").unwrap();
        app.wait_for("role:button[Ask beside] >> nth=1").unwrap();
        assert!(
            !app.screen()
                .matches("role:button[Ask beside] >> nth=2")
                .unwrap(),
            "DraftQuotes must not render an Ask beside button"
        );
        app.press("role:button[Remove quote]").unwrap();
        assert!(
            !app.screen().matches("role:button[Remove quote]").unwrap(),
            "Remove quote in DraftQuotes must remain functional"
        );
    }

    #[test]
    fn startup_progress_view_renders_starting_upgrading_and_error_states() {
        use nsh_core::{
            Size,
            element::Instance,
            platform::{Environment, Idiom, Os},
            prelude::px,
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let mut registry = crate::bindings::ui_registry();
        registry.value("host", || Instance::new(ExportTestHost));
        let config = EngineConfig {
            header_heights: nsh_core::NO_NATIVE_HEADER,
            viewport: Size::new(px(900.0), px(640.0)),
            environment: Environment {
                os: Os::MacOs,
                idiom: Idiom::Desktop,
                ..Environment::default()
            },
            limits: Limits::standalone(),
            ui_sets: vec![nsh_base::registry(), registry],
            runtime: Some(runtime.handle().clone()),
            ..EngineConfig::new(startup_progress_bundle())
        };
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        config.host.handle("startup.ready", move |_| {
            let _ = ready_tx.send(());
        });
        let (quit_tx, quit_rx) = std::sync::mpsc::channel();
        config.host.handle("desktop.quit", move |_| {
            let _ = quit_tx.send(());
        });
        let host = config.host.clone();
        let mut app = nsh_testing::Headless::start(config).unwrap();
        app.wait_for("role:progressbar[Loading…]").unwrap();
        assert!(
            !app.screen().matches("text:Starting Maka").unwrap(),
            "normal startup view must not render text"
        );
        ready_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("StartupProgressEntry must emit startup.ready once mounted");

        host.send(
            "startup.progress",
            serde_json::json!({
                "upgrading": true,
                "completed": 1,
                "total": 5,
                "version": 89,
                "elapsedSeconds": 12,
                "error": null
            }),
        )
        .unwrap();
        app.wait_for("text:Upgrading database").unwrap();
        app.wait_for("text:Step 2 of 5 · 00:12").unwrap();

        host.send(
            "startup.progress",
            serde_json::json!({
                "upgrading": false,
                "completed": 0,
                "total": 0,
                "version": null,
                "elapsedSeconds": 15,
                "error": "disk full"
            }),
        )
        .unwrap();
        app.wait_for("text:Failed to start Maka").unwrap();
        app.wait_for("text:disk full").unwrap();
        app.wait_for("role:button[Close]").unwrap();
        app.press_window_close("main").unwrap();
        quit_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("closing the startup window must emit desktop.quit");
    }

    #[test]
    fn local_day_clock_tracks_locale_midnight_wake_and_background() {
        use nsh_core::platform::{
            Environment, HourCycle, Idiom, Lifecycle, LocaleSettings, Os, TimeZone,
        };
        use std::time::{Duration, SystemTime};

        let dec_12_0200z = SystemTime::UNIX_EPOCH + Duration::from_secs(1_797_040_800);
        let mut locale_settings = LocaleSettings::default();
        locale_settings.time_zone = TimeZone::parse("-05:00").unwrap();
        locale_settings.hour_cycle = HourCycle::H23;
        let mut app = start_export_fixture(
            "local-day-clock.tsx",
            (400.0, 200.0),
            Some(nsh_engine::Clock::manual(dec_12_0200z)),
            Environment {
                os: Os::MacOs,
                idiom: Idiom::Desktop,
                locale_settings,
                ..Environment::default()
            },
        );

        app.wait_for("text:19:30").unwrap();
        app.set_environment("utc h12", |e| {
            e.locale_settings.time_zone = TimeZone::UTC;
            e.locale_settings.hour_cycle = HourCycle::H12;
        })
        .unwrap();
        app.wait_for("text:12:30 AM").unwrap();

        app.set_environment("inactive h23", |e| {
            e.locale_settings.hour_cycle = HourCycle::H23;
            e.lifecycle = Lifecycle::Inactive;
        })
        .unwrap();
        app.fast_forward(Duration::from_secs(22 * 3600 - 1))
            .unwrap();
        app.wait_for("text:00:30").unwrap();
        app.fast_forward(Duration::from_secs(2)).unwrap();
        app.wait_for("text:/^Dec 12[^0-9]*00:30$/").unwrap();

        app.set_system_time(dec_12_0200z).unwrap();
        app.set_environment("wake same day", |e| {
            e.wake_count = e.wake_count.wrapping_add(1);
        })
        .unwrap();
        app.wait_for("text:00:30").unwrap();

        app.set_environment("background", |e| e.lifecycle = Lifecycle::Background)
            .unwrap();
        app.fast_forward(Duration::from_secs(22 * 3600 + 5))
            .unwrap();
        app.wait_for("text:00:30").unwrap();
        app.set_environment("resume active", |e| e.lifecycle = Lifecycle::Active)
            .unwrap();
        app.wait_for("text:/^Dec 12[^0-9]*00:30$/").unwrap();
    }

    #[test]
    fn reply_footer_timestamps_render_for_assistant_and_baka_without_duplicates() {
        use nsh_core::platform::{Environment, HourCycle, Idiom, LocaleSettings, Os, TimeZone};
        use std::time::{Duration, SystemTime};

        let dec_12_2000z = SystemTime::UNIX_EPOCH + Duration::from_secs(1_797_105_600);
        let mut locale_settings = LocaleSettings::default();
        locale_settings.time_zone = TimeZone::UTC;
        locale_settings.hour_cycle = HourCycle::H23;
        // Tall viewport keeps all fixture rows unclipped so scoped assertions inspect every branch.
        let mut app = start_export_fixture(
            "reply-footer-timestamp.tsx",
            (800.0, 1800.0),
            Some(nsh_engine::Clock::manual(dec_12_2000z)),
            Environment {
                os: Os::MacOs,
                idiom: Idiom::Desktop,
                locale_settings,
                ..Environment::default()
            },
        );

        app.wait_for("id:msg-desktop >> text:19:30").unwrap();
        assert!(
            !app.screen()
                .matches("id:msg-desktop >> text:19:30 >> nth=1")
                .unwrap(),
            "desktop assistant timestamp should appear once"
        );

        app.wait_for("id:msg-quick >> text:19:31 · quick-model · 1.2s")
            .unwrap();

        app.wait_for("id:msg-compact >> text:19:32").unwrap();
        assert!(
            !app.screen()
                .matches("id:msg-compact >> text:19:32 >> nth=1")
                .unwrap(),
            "compact assistant reply must not render duplicate timestamps"
        );

        // Streaming live row has actionRow open via hasSources, yet must withhold timestamp until finalOutput.
        app.wait_for("id:msg-streaming >> text:Streaming assistant answer")
            .unwrap();
        assert!(
            !app.screen()
                .matches("id:msg-streaming >> text:19:33")
                .unwrap(),
            "streaming assistant row must not display a footer timestamp before completion"
        );

        app.wait_for("id:msg-invalid-ts >> text:only-model · 0.8s")
            .unwrap();

        app.wait_for("id:msg-local-quick >> text:19:39 · 0.4s · local-model")
            .unwrap();
        assert!(
            !app.screen()
                .matches("id:msg-local-quick >> text:/19:39/ >> nth=1")
                .unwrap(),
            "localQuickReply must not render duplicate timestamps"
        );

        app.wait_for("id:baka-text >> text:19:34").unwrap();
        app.wait_for("id:baka-text >> role:button[Copy message]")
            .unwrap();
        app.wait_for("id:baka-text >> role:button[Quote message]")
            .unwrap();
        app.wait_for("id:baka-text >> role:button[Ask beside]")
            .unwrap();

        app.wait_for("id:baka-attachment >> text:19:35").unwrap();
        for action in ["Copy message", "Quote message", "Ask beside"] {
            assert!(
                !app.screen()
                    .matches(&format!("id:baka-attachment >> role:button[{action}]"))
                    .unwrap(),
                "attachment-only BakaReply must not expose {action}"
            );
        }

        app.wait_for("id:baka-choice >> text:19:36").unwrap();
        app.wait_for("id:baka-choice >> role:button[Copy message]")
            .unwrap();
        app.wait_for("id:baka-choice >> role:button[Quote message]")
            .unwrap();
        app.wait_for("id:baka-choice >> role:button[Ask beside]")
            .unwrap();

        app.wait_for("id:baka-discovery >> text:Proactive discovery")
            .unwrap();
        app.wait_for("id:baka-discovery >> text:19:40").unwrap();
        for action in ["Copy message", "Quote message", "Ask beside"] {
            assert!(
                !app.screen()
                    .matches(&format!("id:baka-discovery >> role:button[{action}]"))
                    .unwrap(),
                "discovery-only BakaReply must not expose {action}"
            );
        }

        assert!(
            !app.screen().matches("id:baka-empty >> text:19:37").unwrap(),
            "empty BakaReply must not render a footer timestamp"
        );
        for action in ["Copy message", "Quote message", "Ask beside"] {
            assert!(
                !app.screen()
                    .matches(&format!("id:baka-empty >> role:button[{action}]"))
                    .unwrap(),
                "empty BakaReply must not expose {action}"
            );
        }

        app.wait_for("id:baka-invalid-ts >> text:Baka invalid timestamp reply")
            .unwrap();
        app.wait_for("id:baka-invalid-ts >> role:button[Copy message]")
            .unwrap();
        app.wait_for("id:baka-invalid-ts >> role:button[Quote message]")
            .unwrap();
        app.wait_for("id:baka-invalid-ts >> role:button[Ask beside]")
            .unwrap();
        assert!(
            !app.screen()
                .matches("id:baka-invalid-ts >> text:/NaN|Invalid Date/")
                .unwrap(),
            "invalid BakaReply timestamp must not render NaN or Invalid Date"
        );

        app.wait_for("id:baka-compact >> text:19:38 · 0.5s · baka-model")
            .unwrap();
        assert!(
            !app.screen()
                .matches("id:baka-compact >> text:/19:38/ >> nth=1")
                .unwrap(),
            "compact BakaReply must not render duplicate timestamps"
        );
    }
}
