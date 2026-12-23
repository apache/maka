//! `fixture.fill`: clears its view's box to its `color` prop (`#rrggbb`) and
//! emits `drawn` with the color of each frame it renders.

use nsh_core::{JsonValue, prelude::*};
use nsh_gpu::{GpuFrame, GpuRegistry, GpuRenderer, wgpu};

#[native_module("fixture/native")]
fn native(registry: &mut Registry) {
    registry.gpu_renderer("fixture.fill", Fill::default);
}

/// The renderer: its color.
struct Fill {
    color: String,
}

impl Default for Fill {
    fn default() -> Self {
        Self {
            color: "#000000".into(),
        }
    }
}

impl GpuRenderer for Fill {
    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        if name == "color" {
            self.color = value
                .and_then(JsonValue::as_str)
                .unwrap_or("#000000")
                .to_owned();
        }
    }

    fn render(&mut self, frame: &mut GpuFrame<'_>) {
        let channel = |i: usize| {
            self.color
                .get(1 + 2 * i..3 + 2 * i)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .map_or(0.0, |c| f64::from(c) / 255.0)
        };
        let (r, g, b) = (channel(0), channel(1), channel(2));
        let target = frame.target().clone();
        frame
            .encoder()
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("fill"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        let color = self.color.clone();
        frame.emit("drawn", serde_json::json!({ "color": color }));
    }
}
