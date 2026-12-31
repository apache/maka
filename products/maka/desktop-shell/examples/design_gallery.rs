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

//! Standalone Native UI Gallery for the Maka Design System (`@maka-agent/ui`).
//!
//! Runs directly on the real NSH native rendering stack (AppKit on macOS,
//! Direct2D on Windows, GTK4 on Linux — no browser simulation).
//!
//! Launch interactively:
//!   `just gallery`
//!   `cargo run --locked -p maka-desktop-shell --example design_gallery`
//!
//! Capture deterministic 2x Retina native AppKit PNG screenshots (macOS):
//!   `cargo run --locked -p maka-desktop-shell --example design_gallery -- \
//!     --capture-dir /tmp/maka-ds-pr4-screenshots`

use nsh_engine::{Bundle, Capabilities, EngineConfig, JsonValue, Limits, Policy};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

struct CliOptions {
    section: String,
    look: String,
    scheme: String,
    high_contrast: bool,
    sidebar: String,
    density: String,
    width: f64,
    height: f64,
    capture_dir: Option<PathBuf>,
}

impl Default for CliOptions {
    fn default() -> Self {
        Self {
            section: "overview".into(),
            look: "paper".into(),
            scheme: "light".into(),
            high_contrast: false,
            sidebar: "matched".into(),
            density: "default".into(),
            width: 1280.0,
            height: 860.0,
            capture_dir: None,
        }
    }
}

fn print_usage() {
    eprintln!(
        "Maka Design System — Standalone Native UI Gallery\n\n\
USAGE:\n  cargo run --locked -p maka-desktop-shell --example design_gallery -- [OPTIONS]\n\n\
OPTIONS:\n  --section <overview|foundations|recipes|components|patterns|antipatterns>\n  --look <default|mono|paper|morandi|terminal|blueprint|bauhaus|brutalist|contrast>\n  --scheme <light|dark>\n  --high-contrast\n  --sidebar <matched|charcoal|obsidian>\n  --density <compact|default|comfortable>\n  --width <points>      Window width in logical points (default: 1280)\n  --height <points>     Window height in logical points (default: 860)\n  --capture-dir <dir>   (macOS) Capture 2x Retina native AppKit PNG suite and exit\n  -h, --help            Print this help message"
    );
}

fn parse_args() -> Result<Option<CliOptions>, String> {
    let mut opts = CliOptions::default();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                return Ok(None);
            }
            "--section" => {
                opts.section = args
                    .next()
                    .ok_or_else(|| "--section requires a value".to_string())?;
            }
            "--look" => {
                opts.look = args
                    .next()
                    .ok_or_else(|| "--look requires a value".to_string())?;
            }
            "--scheme" => {
                opts.scheme = args
                    .next()
                    .ok_or_else(|| "--scheme requires a value".to_string())?;
            }
            "--high-contrast" => opts.high_contrast = true,
            "--sidebar" => {
                opts.sidebar = args
                    .next()
                    .ok_or_else(|| "--sidebar requires a value".to_string())?;
            }
            "--density" => {
                opts.density = args
                    .next()
                    .ok_or_else(|| "--density requires a value".to_string())?;
            }
            "--width" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--width requires a number".to_string())?;
                opts.width = raw
                    .parse::<f64>()
                    .map_err(|_| format!("invalid --width value: {raw}"))?;
            }
            "--height" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--height requires a number".to_string())?;
                opts.height = raw
                    .parse::<f64>()
                    .map_err(|_| format!("invalid --height value: {raw}"))?;
            }
            "--capture-dir" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--capture-dir requires a path".to_string())?;
                opts.capture_dir = Some(PathBuf::from(raw));
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Some(opts))
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .expect("resolve repository root")
}

fn build_gallery_config(opts: &CliOptions) -> Result<EngineConfig, String> {
    let root = repo_root();
    let entry = root.join("packages/maka-ui/src/gallery/entry.tsx");
    let out_dir = root.join("target/maka-design-gallery");
    fs::create_dir_all(&out_dir)
        .map_err(|err| format!("failed to create gallery cache dir: {err}"))?;
    let compiler = maka_ui_build::compiler_identity()
        .map_err(|err| format!("failed to compute compiler identity: {err}"))?;
    let compiled = maka_ui_build::compile_cached(&entry, &out_dir, Some(&root), &compiler)
        .map_err(|err| format!("failed to compile gallery TSX bundle: {err}"))?;
    let source = fs::read_to_string(&compiled.module)
        .map_err(|err| format!("failed to read compiled gallery bundle: {err}"))?;

    let mut capabilities = Capabilities::all();
    capabilities.host = vec!["*".into()];
    let bundle = Bundle::source(source).with_policy(Policy {
        declared: Some(capabilities),
        ..Policy::development()
    });

    let config = EngineConfig {
        header_heights: nsh_core::NO_NATIVE_HEADER,
        limits: Limits::standalone(),
        ui_sets: vec![maka_workbench::base_ui_registry()],
        ..EngineConfig::new(bundle)
    };
    let mut params = serde_json::Map::new();
    params.insert("section".into(), JsonValue::String(opts.section.clone()));
    params.insert("look".into(), JsonValue::String(opts.look.clone()));
    params.insert("scheme".into(), JsonValue::String(opts.scheme.clone()));
    params.insert("highContrast".into(), JsonValue::Bool(opts.high_contrast));
    params.insert("sidebar".into(), JsonValue::String(opts.sidebar.clone()));
    params.insert("density".into(), JsonValue::String(opts.density.clone()));
    params.insert("windowed".into(), JsonValue::Bool(true));
    params.insert("width".into(), serde_json::json!(opts.width));
    params.insert("height".into(), serde_json::json!(opts.height));
    if opts.capture_dir.is_some() {
        params.insert("reducedMotion".into(), JsonValue::Bool(true));
    }
    config.host.set_params(params);
    Ok(config)
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use nsh_platform_macos::{
        AppOptions,
        objc2::{AnyThread, ClassType, MainThreadMarker, rc::Retained, runtime::NSObjectProtocol},
        objc2_app_kit::{
            NSApplication, NSBitmapFormat, NSBitmapImageFileType, NSBitmapImageRep, NSColorSpace,
            NSDeviceRGBColorSpace, NSNormalWindowLevel, NSPanel, NSScreen, NSWindow,
        },
        objc2_foundation::{NSDictionary, NSSize},
        quit_app, run_app_with_config, with_running_view,
    };

    fn visible_gallery_window(host_window: Option<&NSWindow>) -> Option<Retained<NSWindow>> {
        let mtm = MainThreadMarker::new()?;
        let windows = NSApplication::sharedApplication(mtm).windows();
        let mut fallback = None;
        for window in windows {
            if host_window.is_some_and(|host| std::ptr::eq(&*window, host))
                || !window.isVisible()
                || window.isKindOfClass(NSPanel::class())
                || window.level() != NSNormalWindowLevel
                || !window.canBecomeMainWindow()
            {
                continue;
            }
            if window.isKeyWindow() || window.isMainWindow() {
                return Some(window);
            }
            fallback.get_or_insert(window);
        }
        fallback
    }
    use std::{
        sync::{Arc, Mutex, mpsc},
        thread,
        time::Duration,
    };

    struct CapturePreset {
        filename: &'static str,
        section: &'static str,
        look: &'static str,
        scheme: &'static str,
        high_contrast: bool,
        sidebar: &'static str,
    }

    const CAPTURE_PRESETS: &[CapturePreset] = &[
        CapturePreset {
            filename: "01-overview-paper-light.png",
            section: "overview",
            look: "paper",
            scheme: "light",
            high_contrast: false,
            sidebar: "matched",
        },
        CapturePreset {
            filename: "02-overview-obsidian-dark.png",
            section: "overview",
            look: "default",
            scheme: "dark",
            high_contrast: false,
            sidebar: "obsidian",
        },
        CapturePreset {
            filename: "03-foundations-morandi-light.png",
            section: "foundations",
            look: "morandi",
            scheme: "light",
            high_contrast: false,
            sidebar: "matched",
        },
        CapturePreset {
            filename: "04-components-blueprint-light.png",
            section: "components",
            look: "blueprint",
            scheme: "light",
            high_contrast: false,
            sidebar: "matched",
        },
        CapturePreset {
            filename: "05-patterns-interactive-default.png",
            section: "patterns",
            look: "default",
            scheme: "light",
            high_contrast: false,
            sidebar: "matched",
        },
        CapturePreset {
            filename: "06-mixed-sidebar-paper-charcoal.png",
            section: "recipes",
            look: "paper",
            scheme: "light",
            high_contrast: false,
            sidebar: "charcoal",
        },
        CapturePreset {
            filename: "07-high-contrast-antipatterns.png",
            section: "antipatterns",
            look: "contrast",
            scheme: "dark",
            high_contrast: true,
            sidebar: "obsidian",
        },
    ];

    type CreateImageFromArray = unsafe extern "C" fn(
        objc2_core_foundation::CGRect,
        *const objc2_core_foundation::CFArray,
        u32,
    ) -> *mut objc2_core_graphics::CGImage;

    const IMAGE_BEST_RESOLUTION: u32 = 1 << 3;

    fn capture_composited_window(
        window: &NSWindow,
    ) -> Result<nsh_platform_macos::objc2::rc::Retained<NSBitmapImageRep>, String> {
        use objc2_core_foundation::{CFArray, CFRetained, CGPoint, CGRect, CGSize};

        // SAFETY: dlsym with RTLD_DEFAULT and a NUL-terminated symbol name only looks up the address.
        let symbol = unsafe {
            libc::dlsym(
                libc::RTLD_DEFAULT,
                c"CGWindowListCreateImageFromArray".as_ptr(),
            )
        };
        if symbol.is_null() {
            return Err("CGWindowListCreateImageFromArray unavailable".into());
        }
        // SAFETY: CoreGraphics exports CGWindowListCreateImageFromArray with this exact C signature.
        let create: CreateImageFromArray = unsafe { std::mem::transmute(symbol) };

        let view = window
            .contentView()
            .ok_or_else(|| "window has no contentView".to_string())?;
        let mtm = MainThreadMarker::from(window);
        let primary = NSScreen::screens(mtm)
            .firstObject()
            .ok_or_else(|| "no active display found".to_string())?
            .frame();
        let frame = window.convertRectToScreen(view.convertRect_toView(view.bounds(), None));
        let rect = CGRect::new(
            CGPoint::new(
                frame.origin.x,
                primary.size.height - frame.origin.y - frame.size.height,
            ),
            CGSize::new(frame.size.width, frame.size.height),
        );
        let raw_win_num = window.windowNumber();
        if raw_win_num <= 0 {
            return Err(format!(
                "window has no valid WindowServer windowNumber ({raw_win_num})"
            ));
        }
        let win_id = raw_win_num as u32;
        let mut values = [win_id as usize as *const std::ffi::c_void];
        // SAFETY: CFArray stores raw CGWindowID integer values without retain callbacks.
        let array = unsafe { CFArray::new(None, values.as_mut_ptr(), 1, std::ptr::null()) }
            .ok_or_else(|| "failed to build CGWindowID CFArray".to_string())?;
        // SAFETY: Valid rect, single-window CFArray, and kCGWindowImageBestResolution option.
        let raw_img = unsafe { create(rect, &*array, IMAGE_BEST_RESOLUTION) };
        let img_ptr = std::ptr::NonNull::new(raw_img)
            .ok_or_else(|| "WindowServer returned null CGImage".to_string())?;
        // SAFETY: CoreGraphics transfers +1 ownership of the returned CGImage.
        let image = unsafe { CFRetained::from_raw(img_ptr) };
        Ok(NSBitmapImageRep::initWithCGImage(
            NSBitmapImageRep::alloc(),
            &image,
        ))
    }

    fn capture_window_2x_png(window: &NSWindow, dest: &Path) -> Result<(u32, u32), String> {
        let view = window
            .contentView()
            .ok_or_else(|| "window has no contentView".to_string())?;
        window.orderFrontRegardless();
        view.layoutSubtreeIfNeeded();
        window.displayIfNeeded();

        let rep = match capture_composited_window(window) {
            Ok(composited) if composited.pixelsWide() > 0 && composited.pixelsHigh() > 0 => {
                composited
            }
            _ => {
                let bounds = view.bounds();
                let width_pt = bounds.size.width.max(1.0);
                let height_pt = bounds.size.height.max(1.0);
                let px_w = (width_pt * 2.0).round() as isize;
                let px_h = (height_pt * 2.0).round() as isize;
                // SAFETY: Fallback in-process sRGB 2x bitmap owned by AppKit.
                let fallback = unsafe {
                    NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
                        NSBitmapImageRep::alloc(),
                        std::ptr::null_mut(),
                        px_w,
                        px_h,
                        8,
                        4,
                        true,
                        false,
                        NSDeviceRGBColorSpace,
                        NSBitmapFormat::empty(),
                        px_w * 4,
                        32,
                    )
                }
                .ok_or_else(|| "failed to allocate fallback NSBitmapImageRep".to_string())?;
                let fallback = fallback
                    .bitmapImageRepByRetaggingWithColorSpace(&NSColorSpace::sRGBColorSpace())
                    .ok_or_else(|| "failed to tag fallback bitmap as sRGB".to_string())?;
                fallback.setSize(NSSize::new(width_pt, height_pt));
                view.cacheDisplayInRect_toBitmapImageRep(bounds, &fallback);
                fallback
            }
        };

        let px_w = rep.pixelsWide() as u32;
        let px_h = rep.pixelsHigh() as u32;
        let props = NSDictionary::new();
        // SAFETY: PNG encoding accepts an empty NSDictionary of properties.
        let data =
            unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props) }
                .ok_or_else(|| "failed to encode NSBitmapImageRep as PNG".to_string())?;
        let bytes = data.to_vec();
        fs::write(dest, &bytes)
            .map_err(|err| format!("failed to write {}: {err}", dest.display()))?;
        Ok((px_w, px_h))
    }

    pub fn run(config: EngineConfig, opts: CliOptions) -> Result<ExitCode, String> {
        config.host.handle("gallery.quit", |call| {
            call.resolve(JsonValue::Null);
            quit_app();
        });
        let capture_error: Arc<Mutex<Option<String>>> = Arc::default();
        if let Some(capture_dir) = opts.capture_dir.clone() {
            fs::create_dir_all(&capture_dir)
                .map_err(|err| format!("failed to create capture dir: {err}"))?;
            let (ready_tx, ready_rx) = mpsc::channel::<()>();
            let ready_tx = Mutex::new(Some(ready_tx));
            config.host.handle("gallery.ready", move |call| {
                if let Some(tx) = ready_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                call.resolve(JsonValue::Null);
            });

            let (rendered_tx, rendered_rx) = mpsc::channel::<u64>();
            config.host.handle("gallery.rendered", move |call| {
                let seq = call.data()["seq"].as_u64().unwrap_or(0);
                let _ = rendered_tx.send(seq);
                call.resolve(JsonValue::Null);
            });

            let sender = config.host.clone();
            let err_slot = Arc::clone(&capture_error);
            thread::spawn(move || {
                let outcome = (|| -> Result<(), String> {
                    ready_rx
                        .recv_timeout(Duration::from_secs(15))
                        .map_err(|_| "timed out waiting for gallery.ready".to_string())?;
                    thread::sleep(Duration::from_millis(250));

                    for (idx, preset) in CAPTURE_PRESETS.iter().enumerate() {
                        let seq = (idx as u64) + 1;
                        sender.send(
                            "gallery.setState",
                            serde_json::json!({
                                "seq": seq,
                                "section": preset.section,
                                "lookId": preset.look,
                                "scheme": preset.scheme,
                                "highContrast": preset.high_contrast,
                                "sidebarPolarity": preset.sidebar,
                                "density": "default",
                                "reducedMotion": true,
                            }),
                        )?;

                        let deadline = std::time::Instant::now() + Duration::from_secs(10);
                        loop {
                            let rem = deadline.saturating_duration_since(std::time::Instant::now());
                            if rem.is_zero() {
                                return Err(format!(
                                    "timed out waiting for gallery.rendered seq={seq} ({})",
                                    preset.filename
                                ));
                            }
                            let got = rendered_rx
                                .recv_timeout(rem)
                                .map_err(|_| format!("channel closed waiting for seq={seq}"))?;
                            if got == seq {
                                break;
                            }
                        }

                        // Let CoreAnimation / CoreText commit the final frame on the main thread.
                        thread::sleep(Duration::from_millis(220));

                        let dest = capture_dir.join(preset.filename);
                        let (done_tx, done_rx) = mpsc::channel::<Result<(u32, u32), String>>();
                        with_running_view(move |view| {
                            let host_window = view.view().window();
                            let target =
                                visible_gallery_window(host_window.as_deref()).or(host_window);
                            let res = match target {
                                Some(window) => capture_window_2x_png(&window, &dest),
                                None => Err("no visible gallery NSWindow found".into()),
                            };
                            let _ = done_tx.send(res);
                        });
                        let (w, h) =
                            done_rx
                                .recv_timeout(Duration::from_secs(10))
                                .map_err(|_| {
                                    format!("capture callback timed out for {}", preset.filename)
                                })??;
                        println!(
                            "Captured 2x native AppKit PNG: {} ({}x{} px)",
                            capture_dir.join(preset.filename).display(),
                            w,
                            h
                        );
                    }
                    Ok(())
                })();

                if let Err(err) = outcome {
                    *err_slot.lock().unwrap() = Some(err);
                }
                quit_app();
            });
        }

        let options = AppOptions {
            app_id: "org.apache.maka.design-gallery".into(),
            title: "Maka Design System Gallery".into(),
            size: (opts.width as i32, opts.height as i32),
            min_size: Some((960, 640)),
            ..Default::default()
        };
        let code = run_app_with_config(config, options, |_| {});
        if let Some(err) = capture_error.lock().unwrap().take() {
            return Err(err);
        }
        Ok(code)
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use nsh_platform_windows::{AppOptions, quit_app, run_app_with_config};

    pub fn run(config: EngineConfig, opts: CliOptions) -> Result<ExitCode, String> {
        if opts.capture_dir.is_some() {
            return Err("--capture-dir is currently supported on macOS AppKit".into());
        }
        config.host.handle("gallery.quit", |call| {
            call.resolve(JsonValue::Null);
            quit_app();
        });
        let options = AppOptions {
            app_id: "org.apache.maka.design-gallery".into(),
            title: "Maka Design System Gallery".into(),
            size: (opts.width as i32, opts.height as i32),
            min_size: Some((960, 640)),
            ..Default::default()
        };
        Ok(run_app_with_config(config, options, |_| {}))
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use nsh_platform_linux::{AppOptions, AppSource, run_app, set_ui_sets};

    pub fn run(config: EngineConfig, opts: CliOptions) -> Result<ExitCode, String> {
        if opts.capture_dir.is_some() {
            return Err("--capture-dir is currently supported on macOS AppKit".into());
        }
        let bundle = match config.app {
            nsh_engine::App::Js(bundle) => bundle,
            nsh_engine::App::Rust(_) => return Err("expected JS gallery bundle".into()),
        };
        set_ui_sets(config.ui_sets);
        let options = AppOptions {
            app_id: "org.apache.maka.design-gallery".into(),
            title: "Maka Design System Gallery".into(),
            size: (opts.width as i32, opts.height as i32),
            limits: config.limits,
            host: config.host,
            ..Default::default()
        };
        let exit = run_app(AppSource::Bundle(bundle), options);
        Ok(
            if exit == nsh_platform_linux::gtk4::glib::ExitCode::SUCCESS {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            },
        )
    }
}

fn main() -> ExitCode {
    let opts = match parse_args() {
        Ok(Some(opts)) => opts,
        Ok(None) => return ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            print_usage();
            return ExitCode::FAILURE;
        }
    };
    let config = match build_gallery_config(&opts) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    match platform::run(config, opts) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
