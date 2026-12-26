//! The web backend's text rules, input encoding, event payloads, bound
//! animated values, the app's gated UI sets and the browser bridge's handle
//! tables, off WebAssembly: the crate itself is empty there (`lib.rs`), so
//! this binary builds the modules that depend on nothing of the browser from
//! their sources.

#[path = "../../src/text/css.rs"]
#[allow(dead_code)]
mod css;

#[path = "../../src/text/hit.rs"]
#[allow(dead_code, reason = "the wasm-only layout uses the rest")]
mod hit;

#[path = "../../src/text/joining.rs"]
#[allow(dead_code)]
mod joining;

#[path = "../../src/text/wrap.rs"]
#[allow(dead_code)]
mod wrap;

#[path = "../../src/encode/motion.rs"]
mod motion;

#[path = "../../src/encode/input.rs"]
mod input;

#[path = "../../src/event.rs"]
mod event;

#[path = "../../src/app_sets.rs"]
mod app_sets;

#[path = "../../src/animation.rs"]
#[allow(dead_code, reason = "the wasm-only frame loop uses the rest")]
mod animation;

#[path = "../../src/browser/handles.rs"]
mod handles;

#[path = "../../src/encode/transform.rs"]
mod transform;

/// What `animation.rs` writes through (`src/encode.rs` needs the browser):
/// the `["a", view, prop, value]` items it makes, in order.
mod encode {
    use nsh_core::Color;

    pub(crate) use crate::transform::{css_transform, inline_transform};

    /// The `["a", ...]` items, then the `["w", ...]` hand-offs as the
    /// browser batch would write them.
    #[derive(Default)]
    pub(crate) struct Out(pub(crate) Vec<(u32, String, String)>, Vec<String>);

    impl Out {
        pub(crate) fn new() -> Self {
            Self::default()
        }

        pub(crate) fn animation(&mut self, id: u32, prop: &str, value: &str) {
            self.0.push((id, prop.to_owned(), value.to_owned()));
        }

        pub(crate) fn handoff(&mut self, id: u32, start: f64, ms: f64, keyframes: &str) {
            let kf = if keyframes.is_empty() {
                "null"
            } else {
                keyframes
            };
            self.1
                .push(format!("[\"w\",{id},{},{},{kf}]", num(start), num(ms)));
        }

        pub(crate) fn finish(self) -> String {
            format!("[{}]", self.1.join(","))
        }
    }

    fn num(v: f64) -> String {
        if v.fract() == 0.0 {
            format!("{}", v as i64)
        } else {
            format!("{v}")
        }
    }

    pub(crate) fn push_str(out: &mut String, v: &str) {
        out.push('"');
        for c in v.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                c => out.push(c),
            }
        }
        out.push('"');
    }

    pub(crate) fn css_color(c: Color) -> String {
        format!("#{:08x}", c.0)
    }
}

/// Where `animation.rs` sends a GPU view's animated props (`src/gpu.rs`
/// needs the browser); no test binds one.
mod gpu {
    pub(crate) fn set_animated<V>(_: V, _: usize, _: nsh_core::animation::AnimationValue) {}
}

mod animated;
mod bridge_handles;
mod cursive;
mod events;
mod fonts;
mod gated_sets;
mod hit_testing;
mod lines;
