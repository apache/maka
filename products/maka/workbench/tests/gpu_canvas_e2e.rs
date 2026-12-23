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
    collections::HashSet,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

const COMPILED_SDK_GPU_JS: &str = include_str!(concat!(env!("OUT_DIR"), "/sdk-gpu.js"));

use nsh_core::{
    ApproxTextEngine, JsonValue, MountBatch, MountItem, NodeId, PluginSurfaceProps, Size,
    geometry::Points, gpu::GpuSource, platform::Environment, space_bridge::SpaceBridgeSink,
};
use nsh_engine::{
    Engine, MountSink, gpu::GpuViews, plugin_surface::prepare_plugin_surface, shader::PixelFormat,
};

struct NoopSpaceBridge;

impl SpaceBridgeSink for NoopSpaceBridge {
    fn post_message(&self, _data: JsonValue) {}
    fn post_binary(&self, _bytes: Vec<u8>) {}
}

struct BatchCollector(mpsc::Sender<MountBatch>);

impl MountSink for BatchCollector {
    fn submit(&self, batch: MountBatch) {
        let _ = self.0.send(batch);
    }
}

#[test]
fn plugin_surface_renders_sdk_gpu_scene_through_real_nsh_gpu_canvas() {
    // Strip top-level ESM export statements from the build.rs-compiled gpu.ts bundle
    // so the test never depends on gitignored packages/plugin-sdk/dist artifacts.
    let inlined_sdk = COMPILED_SDK_GPU_JS
        .lines()
        .filter(|line| !line.trim_start().starts_with("export {"))
        .collect::<Vec<_>>()
        .join("\n")
        .replace("\nexport ", "\n")
        .replace("export const ", "const ")
        .replace("export function ", "function ")
        .replace("export class ", "class ");

    let plugin_source = format!(
        r#"
import {{ GpuCanvas, mount }} from 'nsh';
{inlined_sdk}

const scene = new GpuScene()
  .setClearColor([0.05, 0.08, 0.12, 1])
  .setCamera({{
    kind: 'perspective',
    position: [0, 1.6, 4.0],
    target: [0, 0, 0],
    fovYRad: Math.PI / 3,
    aspect: 1,
    near: 0.1,
    far: 50,
  }})
  .setDirectionalLight({{
    direction: [-0.5, -1, -0.4],
    color: [1, 0.95, 0.9],
    intensity: 1.0,
  }})
  .setAmbientLight({{ color: [0.25, 0.3, 0.35], intensity: 0.4 }});

scene.registerMesh('box', createBoxMesh(1.4, 1.4, 1.4, [0.9, 0.25, 0.2]));
scene.registerMesh('sphere', createSphereMesh(0.75, 12, 10, [0.2, 0.75, 0.95]));
scene.addMeshInstance('box', {{ position: [-0.75, 0, 0], rotation: [0.3, 0.6, 0] }});
scene.addMeshInstance('sphere', {{ position: [0.85, 0.1, 0.3] }});
scene.drawSprite({{ x: 0, y: -0.75, width: 0.85, height: 0.14, color: [0.2, 0.95, 0.4, 1] }});

const batch = scene.render();
mount(() => GpuCanvas({{ commands: batch, style: {{ width: 128, height: 128 }} }}));
"#
    );

    let props = PluginSurfaceProps {
        source: Some(plugin_source),
        ..PluginSurfaceProps::default()
    };
    let config = prepare_plugin_surface(
        &props,
        Size::new(Points(128.0), Points(128.0)),
        Environment::default(),
        Vec::new(),
        Arc::new(NoopSpaceBridge),
        None,
    )
    .expect("prepare_plugin_surface succeeds");

    let (tx, rx) = mpsc::channel();
    let _engine = Engine::start(config, || ApproxTextEngine, BatchCollector(tx))
        .expect("sandboxed PluginSurface engine starts");

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut gpu_node: Option<(NodeId, GpuSource)> = None;
    let mut gpu_props: Vec<(Arc<str>, Option<JsonValue>)> = Vec::new();

    while Instant::now() < deadline {
        if gpu_node.is_some() && !gpu_props.is_empty() {
            break;
        }
        let Ok(batch) = rx.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        for item in batch.items {
            match item {
                MountItem::GpuView {
                    id,
                    source: Some(source),
                } => {
                    gpu_node = Some((id, source));
                }
                MountItem::ComponentProps { id, props } => {
                    if gpu_node.as_ref().is_some_and(|(nid, _)| *nid == id) || gpu_node.is_none() {
                        if props.iter().any(|(k, _)| k.as_ref() == "commands") {
                            gpu_props = props;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let (node_id, source) =
        gpu_node.expect("PluginSurface must mount <GpuCanvas> as MountItem::GpuView");
    assert!(
        gpu_props
            .iter()
            .any(|(k, v)| k.as_ref() == "commands" && v.is_some()),
        "GpuCanvas must forward GpuScene command batch prop"
    );

    // Drive the real nsh-engine GpuViews backend linked into maka-workbench.
    // If shader feature were off (gpu_off.rs), tick() never produces a frame.
    let mut gpu = GpuViews::new(PixelFormat::Rgba);
    let ready_flag = Arc::new(Mutex::new(false));
    let ready_clone = ready_flag.clone();
    gpu.on_ready(move || {
        *ready_clone.lock().unwrap() = true;
    });
    gpu.set(node_id, Some(source));
    gpu.set_size(node_id, Size::new(Points(128.0), Points(128.0)), 1.0);
    gpu.set_props(node_id, &gpu_props);

    let render_deadline = Instant::now() + Duration::from_secs(10);
    let mut rendered_pixels: Option<(u32, u32, Vec<u8>)> = None;
    let mut errors = Vec::new();
    while Instant::now() < render_deadline {
        let mut updated = false;
        gpu.tick(|id| {
            if id == node_id {
                updated = true;
            }
        });
        for (_id, event, payload) in gpu.take_events() {
            if event.as_ref() == "error" {
                errors.push(payload);
            }
        }
        if updated
            && let Some(frame_data) =
                gpu.with_frame(node_id, |f| (f.width, f.height, f.pixels.clone()))
        {
            rendered_pixels = Some(frame_data);
            break;
        }
        std::thread::sleep(Duration::from_millis(16));
    }

    assert!(
        errors.is_empty(),
        "GpuScene render must not emit GPU errors: {errors:?}"
    );
    let (w, h, pixels) = rendered_pixels
        .expect("real nsh-gpu backend must render a 128x128 frame (not gpu_off.rs stub)");
    assert_eq!((w, h), (128, 128));
    assert_eq!(pixels.len(), (w * h * 4) as usize);

    // Background clearColor [0.05, 0.08, 0.12, 1] maps to dark blue-grey (~13, 20, 31 in linear or ~63, 79, 96 in sRGB).
    let bg = (pixels[0], pixels[1], pixels[2]);
    let mut non_bg_pixels = 0usize;
    let mut red_box_pixels = 0usize;
    let mut cyan_sphere_pixels = 0usize;
    let mut green_sprite_pixels = 0usize;
    let mut distinct_lit_colors = HashSet::new();

    for px in pixels.chunks_exact(4) {
        let rgb = (px[0], px[1], px[2]);
        let diff =
            rgb.0.abs_diff(bg.0) as u32 + rgb.1.abs_diff(bg.1) as u32 + rgb.2.abs_diff(bg.2) as u32;
        if diff > 18 {
            non_bg_pixels += 1;
            distinct_lit_colors.insert((rgb.0 / 4, rgb.1 / 4, rgb.2 / 4));
            if rgb.0 > rgb.1.saturating_add(30) && rgb.0 > rgb.2.saturating_add(30) {
                red_box_pixels += 1;
            }
            if rgb.2 > rgb.0.saturating_add(30) && rgb.1 > rgb.0.saturating_add(20) {
                cyan_sphere_pixels += 1;
            }
            if rgb.1 > rgb.0.saturating_add(40) && rgb.1 > rgb.2.saturating_add(25) {
                green_sprite_pixels += 1;
            }
        }
    }

    assert!(
        non_bg_pixels > 500,
        "expected substantial 3D/2D geometry pixels, got {non_bg_pixels} (bg={bg:?})"
    );
    assert!(
        distinct_lit_colors.len() > 15,
        "expected directional lighting gradient across 3D meshes, got {} distinct buckets",
        distinct_lit_colors.len()
    );
    assert!(
        red_box_pixels > 100,
        "expected lit red 3D box pixels, got {red_box_pixels}"
    );
    assert!(
        cyan_sphere_pixels > 100,
        "expected lit cyan 3D sphere pixels (outward winding!), got {cyan_sphere_pixels}"
    );
    assert!(
        green_sprite_pixels > 100,
        "expected 2D green sprite pixels, got {green_sprite_pixels}"
    );
}
