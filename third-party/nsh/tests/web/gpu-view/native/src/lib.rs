//! `fixture.fill`: clears its view's box to its `color` prop (`#rrggbb`) and
//! emits `drawn` with the color of each frame it renders. `fixture.settle`
//! does too, and takes a few more frames after each change, which it only
//! asks for while rendering.

use nsh_core::{JsonValue, prelude::*};
use nsh_gpu::{GpuFrame, GpuRegistry, GpuRenderer, wgpu};

#[native_module("fixture/native")]
fn native(registry: &mut Registry) {
    registry.gpu_renderer("fixture.fill", Fill::default);
    registry.gpu_renderer("fixture.settle", Settle::default);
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
        clear(frame, &self.color);
        let color = self.color.clone();
        frame.emit("drawn", serde_json::json!({ "color": color }));
    }
}

/// Frames [`Settle`] renders for each change.
const SETTLE_FRAMES: u32 = 4;

/// Starts to animate while it renders a change, not when the prop is set.
#[derive(Default)]
struct Settle {
    color: String,
    changed: bool,
    remaining: u32,
}

impl GpuRenderer for Settle {
    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        if name == "color" {
            self.color = value
                .and_then(JsonValue::as_str)
                .unwrap_or("#000000")
                .to_owned();
            self.changed = true;
        }
    }

    fn animating(&self) -> bool {
        self.remaining > 0
    }

    fn render(&mut self, frame: &mut GpuFrame<'_>) {
        if std::mem::take(&mut self.changed) {
            self.remaining = SETTLE_FRAMES;
        }
        self.remaining = self.remaining.saturating_sub(1);
        clear(frame, &self.color);
        frame.emit(
            "drawn",
            serde_json::json!({ "color": self.color, "remaining": self.remaining }),
        );
    }
}

/// Clears the frame to `color` (`#rrggbb`).
fn clear(frame: &mut GpuFrame<'_>, color: &str) {
    let channel = |i: usize| {
        color
            .get(1 + 2 * i..3 + 2 * i)
            .and_then(|h| u8::from_str_radix(h, 16).ok())
            .map_or(0.0, |c| f64::from(c) / 255.0)
    };
    let (r, g, b) = (channel(0), channel(1), channel(2));
    let target = frame.target().clone();
    frame
        .encoder()
        .begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("clear"),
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
}
