//! `Shader` end to end: the layer the core compiles from the app's WGSL and
//! uniforms, the bindings of its animated uniforms, and a program that does
//! not compile.

use std::{sync::Arc, time::Duration};

use nsh_core::{
    MountBatch, MountItem,
    animation::AnimationProp,
    shader::{PROGRESS_WORD, ShaderInput, ShaderLayer, ShaderRole, SlotKind},
};

use crate::canvas::start;

const APP: &str = r##"import { mount, signal, createAnimatedValue, Shader } from "nsh";

const SOURCE = `
struct Uniforms { level: f32, tint: vec4f, center: vec2f, glow: f32 }
fn shade(uv: vec2f) -> vec4f {
  return vec4f(uniforms.tint.rgb * uniforms.level + uniforms.glow, 1.0) + vec4f(uniforms.center, 0.0, 0.0);
}`;

const level = signal(0.5);
const glow = createAnimatedValue(0.25);
setTimeout(() => level.set(0.75), 50);

mount(() => (
  <Shader
    source={SOURCE}
    uniforms={{ level: level(), tint: "#ff0000", center: [0.25, 0.5], glow }}
    style={{ width: 100, height: 50 }}
  />
));
"##;

/// The shader layers and animation bindings of what the app sends, until
/// `count` layers came.
fn layers(
    rx: &crossbeam_channel::Receiver<MountBatch>,
    count: usize,
) -> (Vec<Option<Arc<ShaderLayer>>>, Vec<Vec<AnimationProp>>) {
    let (mut layers, mut bindings) = (Vec::new(), Vec::new());
    while layers.len() < count
        && let Ok(batch) = rx.recv_timeout(Duration::from_secs(2))
    {
        for item in batch.items {
            match item {
                MountItem::Shader { layer, .. } => layers.push(layer),
                MountItem::AnimationBindings { bindings: b, .. } => {
                    bindings.push(b.into_iter().map(|(prop, _)| prop).collect())
                }
                _ => {}
            }
        }
    }
    (layers, bindings)
}

#[test]
fn uniforms_are_packed_and_animated_ones_bound() {
    let (_engine, rx) = start(APP);
    let (layers, bindings) = layers(&rx, 2);
    let first = layers[0].as_ref().expect("a layer");
    let f = |w: u32| f32::from_bits(w);
    let words = &first.uniforms;
    // `level` at 0, `tint` at 16 bytes, `center` at 32, `glow` at 40.
    assert_eq!(words.len(), 12);
    assert_eq!(f(words[0]), 0.5);
    assert_eq!(
        [f(words[4]), f(words[5]), f(words[6]), f(words[7])],
        [1.0, 0.0, 0.0, 1.0]
    );
    assert_eq!([f(words[8]), f(words[9])], [0.25, 0.5]);
    assert_eq!(first.slots.len(), 1);
    assert_eq!(first.slots[0].word, 10);
    assert_eq!(first.slots[0].kind, SlotKind::F32);
    assert!(!first.shader.animated(), "it never reads nsh.time");
    assert!(
        bindings
            .iter()
            .any(|b| b.contains(&AnimationProp::CanvasArg(0))),
        "{bindings:?}"
    );
    // A new value of a uniform: the same program, new words.
    let second = layers[1].as_ref().expect("a layer");
    assert_eq!(f(second.uniforms[0]), 0.75);
    assert_eq!(second.shader.hash(), first.shader.hash());
    assert_eq!(second.source_revision, first.source_revision);
}

#[test]
fn a_fill_reports_only_the_current_source_even_when_replaced_in_the_same_turn() {
    use nsh_core::{ApproxTextEngine, EventKind, EventPayload};
    use nsh_engine::LocalEngine;

    let app = r#"import { mount, Shader, Text, signal } from "nsh";
const step = signal(0), errors = signal("");
const a = "fn shade(uv: vec2f) -> vec4f { return vec4f(uv, 0.0, 1.0); }";
const b = "fn shade(uv: vec2f) -> vec4f { return vec4f(uv, 1.0, 1.0); }";
mount(() => <Shader source={step() % 2 === 0 ? a : b}
  onPress={() => step.update(n => n + 1)}
  onMouseMove={() => step.update(n => n + 1)}
  onError={e => errors.update(s => s + JSON.stringify(e))}>
  <Text>{step() + ":" + errors()}</Text>
</Shader>);"#;
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = crate::components::app_config(app, Default::default(), None, None);
    let mut engine = LocalEngine::start(config, ApproxTextEngine, crate::ChannelSink(tx)).unwrap();
    let control = engine.control();
    let pump = |engine: &mut LocalEngine<ApproxTextEngine>| {
        engine.pump();
        rx.try_iter().flat_map(|b| b.items).collect::<Vec<_>>()
    };
    let fill = |items: &[MountItem]| {
        items
            .iter()
            .find_map(|item| match item {
                MountItem::Shader {
                    id,
                    layer: Some(layer),
                } => Some((*id, layer.clone())),
                _ => None,
            })
            .unwrap()
    };
    let texts = |items: &[MountItem]| {
        items
            .iter()
            .filter_map(|item| match item {
                MountItem::Text { text, .. } => Some(text.text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let (id, first) = fill(&pump(&mut engine));
    let a = first.source_revision;
    control.dispatch_event(
        id,
        EventKind::MouseMove,
        EventPayload::Mouse(Default::default()),
    );
    control.shader_pipeline_refused(id, a);
    let replacement = pump(&mut engine);
    let (_, second) = fill(&replacement);
    let b = second.source_revision;
    assert_ne!(first, second);
    assert_eq!(texts(&replacement), ["1:"]);

    control.dispatch_event(id, EventKind::Press, EventPayload::None);
    let same_source_again = pump(&mut engine);
    let (_, again) = fill(&same_source_again);
    let current = again.source_revision;
    assert_eq!(first, again);
    assert_ne!(a, current);
    control.shader_pipeline_refused(id, a);
    control.shader_pipeline_refused(id, b);
    assert!(texts(&pump(&mut engine)).is_empty());
    control.shader_pipeline_refused(id, current);
    control.shader_pipeline_refused(id, current);
    assert_eq!(
        texts(&pump(&mut engine)),
        [r#"2:{"message":"Shader pipeline refused"}"#]
    );
}

#[test]
fn a_retained_shader_receives_its_refusal_once_when_its_ancestor_returns() {
    use nsh_core::{ApproxTextEngine, EventKind, EventPayload};
    use nsh_engine::LocalEngine;

    let app = r#"import { mount, Shader, Text, View, signal } from "nsh";
mount(() => {
  const visible = signal(true), errors = signal(0);
  const kept = <View><Shader source="fn shade(uv: vec2f) -> vec4f { return vec4f(uv, 0.0, 1.0); }"
    onError={() => errors.update(n => n + 1)} /></View>;
  return <View onPress={() => visible.update(v => !v)}>
    {visible() ? kept : null}<Text>{(visible() ? "in:" : "out:") + errors()}</Text>
  </View>;
});"#;
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = crate::components::app_config(app, Default::default(), None, None);
    let mut engine = LocalEngine::start(config, ApproxTextEngine, crate::ChannelSink(tx)).unwrap();
    let control = engine.control();
    engine.pump();
    let first: Vec<_> = rx.try_iter().flat_map(|batch| batch.items).collect();
    let toggle = first
        .iter()
        .find_map(|item| match item {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .unwrap();
    let (id, revision) = first
        .iter()
        .find_map(|item| match item {
            MountItem::Shader {
                id,
                layer: Some(layer),
            } => Some((*id, layer.source_revision)),
            _ => None,
        })
        .unwrap();
    let press = || control.dispatch_event(toggle, EventKind::Press, EventPayload::None);
    let texts = |engine: &mut LocalEngine<ApproxTextEngine>| {
        engine.pump();
        rx.try_iter()
            .flat_map(|batch| batch.items)
            .filter_map(|item| match item {
                MountItem::Text { text, .. } => Some(text.text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    press();
    control.shader_pipeline_refused(id, revision);
    control.shader_pipeline_refused(id, revision);
    assert_eq!(texts(&mut engine), ["out:0"]);
    press();
    assert_eq!(texts(&mut engine), ["in:0", "in:1"]);
    press();
    control.shader_pipeline_refused(id, revision);
    assert_eq!(texts(&mut engine), ["out:1"]);
    press();
    assert_eq!(texts(&mut engine), ["in:1"]);
}

#[test]
fn a_program_that_does_not_compile_draws_nothing() {
    let (_engine, rx) = start(
        r##"import { mount, Shader } from "nsh";
mount(() => <Shader source="fn shade(uv: vec2f) -> vec4f { return 1.0; }" style={{ width: 10, height: 10 }} />);
"##,
    );
    let (layers, _) = layers(&rx, 1);
    assert!(layers.is_empty() || layers[0].is_none(), "{layers:?}");
}

/// Everything the app sends, until `until` says it has what it needs (or
/// two seconds pass).
fn items_until(
    rx: &crossbeam_channel::Receiver<MountBatch>,
    until: impl Fn(&[Vec<MountItem>]) -> bool,
) -> Vec<Vec<MountItem>> {
    let mut batches = Vec::new();
    while !until(&batches)
        && let Ok(batch) = rx.recv_timeout(Duration::from_secs(2))
    {
        batches.push(batch.items);
    }
    batches
}

#[test]
fn effects_get_their_role_progress_and_pictures() {
    let (_engine, rx) = start(
        r##"import { mount, signal, createAnimatedValue, ShaderEffect, Text } from "nsh";
const progress = createAnimatedValue(0.5);
const label = signal("one");
setTimeout(() => label.set("two"), 50);
mount(() => (
  <ShaderEffect
    source="fn shade(uv: vec2f) -> vec4f { return sample_content(uv) * nsh.progress; }"
    progress={progress}
    maxSampleOffset={8}
    style={{ width: 100, height: 50 }}
  >
    <Text>{label()}</Text>
  </ShaderEffect>
));
"##,
    );
    let batches = items_until(&rx, |b| {
        b.iter()
            .flatten()
            .any(|i| matches!(i, MountItem::ShaderInput { .. }))
            && b.len() >= 2
    });
    let layer = batches
        .iter()
        .flatten()
        .find_map(|i| match i {
            MountItem::Shader { layer: Some(l), .. } => Some(l.clone()),
            _ => None,
        })
        .expect("a layer");
    assert_eq!(layer.role, ShaderRole::Effect);
    assert_eq!(layer.overflow.0, 8.0);
    assert!(layer.shader.inputs().contains(ShaderInput::Content));
    assert_eq!(layer.progress_slot(), Some(0));
    assert_eq!(layer.slots[0].word, PROGRESS_WORD);
    // The text in it changed: the effect takes its picture again.
    let later = &batches[1..];
    assert!(
        later
            .iter()
            .flatten()
            .any(|i| matches!(i, MountItem::ShaderInput { .. })),
        "{later:?}"
    );
}

#[test]
fn transitions_start_when_their_value_changes() {
    let (_engine, rx) = start(
        r##"import { mount, signal, ShaderTransition, Text } from "nsh";
const page = signal(1);
setTimeout(() => page.set(2), 50);
mount(() => (
  <ShaderTransition value={page()} duration={250} style={{ width: 100, height: 50 }}>
    <Text>{`page ${page()}`}</Text>
  </ShaderTransition>
));
"##,
    );
    let batches = items_until(&rx, |b| {
        b.iter()
            .flatten()
            .any(|i| matches!(i, MountItem::ShaderTransition { .. }))
    });
    // The first value starts nothing; the fallback cross-fades.
    let first = &batches[0];
    assert!(
        !first
            .iter()
            .any(|i| matches!(i, MountItem::ShaderTransition { .. }))
    );
    let layer = first
        .iter()
        .find_map(|i| match i {
            MountItem::Shader { layer: Some(l), .. } => Some(l.clone()),
            _ => None,
        })
        .expect("the cross-fade");
    assert_eq!(layer.role, ShaderRole::Transition);
    assert_eq!(Some(layer.shader.clone()), nsh_core::shader::crossfade());
    // The change: the start comes first in its batch, before the new text.
    let change = batches.last().expect("a batch");
    assert!(
        matches!(change[0], MountItem::ShaderTransition { duration, .. } if duration == Duration::from_millis(250)),
        "{change:?}"
    );
}

#[test]
fn a_toggle_back_turns_the_running_transition_around() {
    // 1 → 2, back to 1 while it runs (a toggle), then 3 (not the value the
    // run left): only the toggle reverses (#6856).
    let (_engine, rx) = start(
        r##"import { mount, signal, ShaderTransition, Text } from "nsh";
const page = signal(1);
setTimeout(() => page.set(2), 30);
setTimeout(() => page.set(1), 90);
setTimeout(() => page.set(3), 150);
mount(() => (
  <ShaderTransition value={page()} duration={10000} style={{ width: 100, height: 50 }}>
    <Text>{`page ${page()}`}</Text>
  </ShaderTransition>
));
"##,
    );
    let starts = |batches: &[Vec<MountItem>]| -> Vec<bool> {
        batches
            .iter()
            .flatten()
            .filter_map(|i| match i {
                MountItem::ShaderTransition { reverse, .. } => Some(*reverse),
                _ => None,
            })
            .collect()
    };
    let batches = items_until(&rx, |b| starts(b).len() >= 3);
    assert_eq!(starts(&batches), vec![false, true, false]);
}

#[test]
fn pages_and_dialogs_take_a_transition_shader() {
    let (_engine, rx) = start(
        r##"import { mount, Text, View } from "nsh";
import { Dialog, NavPage, NavStack, createNavStack } from "nsh/base";
const nav = createNavStack<{ name: string }>([{ name: "home" }]);
const wipe = { source: "fn shade(uv: vec2f) -> vec4f { return select(sample_from(uv), sample_to(uv), uv.x < nsh.progress); }", duration: 400 };
mount(() => (
  <View style={{ flex: 1 }}>
    <NavStack state={nav} style={{ flex: 1 }}>
      {(route) => (
        <NavPage title={route.name} transitionShader={wipe}>
          <Text>{route.name}</Text>
        </NavPage>
      )}
    </NavStack>
    <Dialog open transitionShader={wipe}>
      <Text>in dialog</Text>
    </Dialog>
  </View>
));
"##,
    );
    let batches = items_until(&rx, |b| {
        b.iter()
            .flatten()
            .filter(|i| {
                matches!(
                    i,
                    MountItem::NavShader {
                        shader: Some(_),
                        ..
                    }
                )
            })
            .count()
            >= 2
    });
    let shaders: Vec<_> = batches
        .iter()
        .flatten()
        .filter_map(|i| match i {
            MountItem::NavShader {
                shader: Some(s), ..
            } => Some(s.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(shaders.len(), 2, "the page and the dialog");
    for shader in shaders {
        assert_eq!(shader.duration, Duration::from_millis(400));
        assert_eq!(shader.layer.role, ShaderRole::Transition);
        let inputs = shader.layer.shader.inputs();
        assert!(inputs.contains(ShaderInput::From) && inputs.contains(ShaderInput::To));
    }
}

#[test]
fn render_scale_is_a_fills_and_changes_with_its_signal() {
    let (_engine, rx) = start(
        r##"import { mount, signal, Shader, ShaderEffect, Text } from "nsh";
const scale = signal(0.5);
setTimeout(() => scale.set(0.25), 50);
mount(() => (
  <>
    <Shader
      source="fn shade(uv: vec2f) -> vec4f { return vec4f(uv, 0.0, 1.0); }"
      renderScale={scale()}
      style={{ width: 100, height: 50 }}
    >
      <Text>21°</Text>
    </Shader>
    <ShaderEffect
      source="fn shade(uv: vec2f) -> vec4f { return sample_content(uv); }"
      {...({ renderScale: 0.5 } as {})}
      style={{ width: 100, height: 50 }}
    />
  </>
));
"##,
    );
    let (layers, _) = layers(&rx, 3);
    let scales: Vec<(ShaderRole, f32)> = layers
        .iter()
        .flatten()
        .map(|l| (l.role, l.render_scale))
        .collect();
    assert!(scales.contains(&(ShaderRole::Fill, 0.5)), "{scales:?}");
    assert!(scales.contains(&(ShaderRole::Fill, 0.25)), "{scales:?}");
    // An effect pictures its children at full resolution.
    assert!(scales.contains(&(ShaderRole::Effect, 1.0)), "{scales:?}");
}

#[test]
fn frame_rate_is_reactive_and_only_applies_to_fills() {
    let (_engine, rx) = start(
        r##"import { mount, signal, Shader, ShaderEffect } from "nsh";
const hz = signal(30);
const source = "fn shade(uv: vec2f) -> vec4f { return vec4f(uv, fract(nsh.time), 1.0); }";
setTimeout(() => hz.set(0), 50);
mount(() => (
  <>
    <Shader source={source} frameRate={hz()} style={{ width: 100, height: 50 }} />
    <ShaderEffect source={source} {...({ frameRate: 30 } as {})} />
  </>
));
"##,
    );
    let (layers, _) = layers(&rx, 3);
    let fills: Vec<_> = layers
        .iter()
        .flatten()
        .filter(|layer| layer.role == ShaderRole::Fill)
        .collect();
    assert_eq!(fills.len(), 2);
    assert_eq!(fills[0].frame_rate, Some(30.0));
    assert_eq!(fills[1].frame_rate, None);
    assert_eq!(fills[0].source_revision, fills[1].source_revision);
    assert!(
        layers
            .iter()
            .flatten()
            .any(|layer| layer.role == ShaderRole::Effect && layer.frame_rate.is_none())
    );
}
