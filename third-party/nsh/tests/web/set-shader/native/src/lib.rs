//! A UI set registered in parts, two of which show a shader from Rust: the
//! TSX entry imports [`Shell`], which shows none and makes [`Named`] only by
//! name; a chunk loaded later imports [`Later`]. On the web, both parts are
//! side modules, and shaders load with them, not with the entry.

use nsh_core::{
    element::{Animation, shader},
    prelude::*,
    shader::Shader,
};

/// The set `App.tsx` and `Later.tsx` import from.
#[native_module("fixture/set-shader")]
fn native(registry: &mut Registry) {
    registry.register::<Shell>();
    registry.register::<Named>();
    registry.register::<Later>();
}

/// What the entry mounts: a button that shows [`Named`], made by name.
#[component]
pub fn Shell() -> impl IntoElement {
    let open = signal(false);
    view()
        .child(
            text("open")
                .test_id("open-named")
                .on_press(move || open.set(true)),
        )
        .child(when(
            move || open.get(),
            move || ComponentElement::<Named>::by_name(()),
        ))
}

/// A fill whose red follows an animated uniform, and whose first frame
/// shows as text. `green` is WGSL for 1.0.
fn fill(id: &'static str, green: &str, blue: f32) -> impl IntoElement {
    let ready = signal(false);
    let amount = animated_value(0.0);
    Animation::timing(&amount, 1.0, Timing::new(1000.0, Easing::Linear))
        .looped(None)
        .start();
    let source = format!(
        "struct Uniforms {{ amount: f32 }}
fn shade(uv: vec2f) -> vec4f {{ return vec4f(uniforms.amount, {green}, {blue:.1}, 1.0); }}"
    );
    view()
        .test_id(id)
        .child(
            shader()
                .source(Shader::compile(&source).expect("the fixture's shader compiles"))
                .uniform("amount", &amount)
                .on_ready(move || ready.set(true))
                .w(px(200.0))
                .h(px(60.0)),
        )
        .child(text(move || if ready.get() { "drawn" } else { "waiting" }))
}

/// Made only by name: no TSX imports it. Its shader does not read `nsh`, and
/// is the first on its page: no other shader's built-ins are bound.
#[component]
pub fn Named() -> impl IntoElement {
    fill("named", "1.0", 0.0)
}

/// Imported by the chunk `Later.tsx` only. Its shader reads `nsh`.
#[component]
pub fn Later() -> impl IntoElement {
    fill("later", "step(0.0, nsh.size.x)", 1.0)
}
