//! A GPU renderer (`nsh-gpu`): `rust-exports.pulse` clears its view's box to
//! a blue that pulses once every `period` seconds, rendered on the
//! surface's render thread at the display's rate, and emits `cycle` with
//! the count each time a pulse ends. `App.tsx` draws it with
//! `gpuView("rust-exports.pulse", …)`.

use std::time::Duration;

use nsh_core::JsonValue;
use nsh_gpu::{GpuFrame, GpuRenderer, wgpu};

/// The pulse: its period and the pulses it has told of.
pub(crate) struct Pulse {
    period: f64,
    cycles: u64,
}

impl Default for Pulse {
    fn default() -> Self {
        Self {
            period: 2.0,
            cycles: 0,
        }
    }
}

impl GpuRenderer for Pulse {
    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        if name == "period" {
            self.period = value
                .and_then(JsonValue::as_f64)
                .filter(|p| *p > 0.0)
                .unwrap_or(2.0);
        }
    }

    /// A frame on every display frame: the pulse moves with time.
    fn animating(&self) -> bool {
        true
    }

    fn render(&mut self, frame: &mut GpuFrame<'_>) {
        let time = frame.time();
        let cycles = (time.as_secs_f64() / self.period) as u64;
        if cycles > self.cycles {
            self.cycles = cycles;
            frame.emit("cycle", serde_json::json!({ "count": cycles }));
        }
        let level = brightness(time, self.period);
        let target = frame.target().clone();
        // Opaque, so premultiplied and straight are the same.
        frame
            .encoder()
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pulse"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.15 * level,
                            g: 0.39 * level,
                            b: 0.92 * level,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
    }
}

/// From 0.4 to 1 and back over `period` seconds.
fn brightness(time: Duration, period: f64) -> f64 {
    let phase = (time.as_secs_f64() / period).fract();
    0.7 - 0.3 * (phase * std::f64::consts::TAU).cos()
}
