//! Shader views on the web: the layer a view shows ([`MountItem::Shader`])
//! as `nsh.js` draws it with WebGL 2, the program translated to GLSL ES
//! 3.00 by the core ([`Shader::glsl_es`]).
//!
//! [`MountItem::Shader`]: nsh_core::MountItem::Shader
//! [`Shader::glsl_es`]: nsh_core::shader::Shader::glsl_es

use nsh_core::shader::ShaderLayer;
#[cfg(feature = "shader")]
use nsh_core::shader::{ShaderRole, SlotKind};
#[cfg(feature = "shader")]
use serde_json::{Value, json};

/// What encodes a shader view's layer ([`encode`]).
#[cfg(feature = "shader")]
type Encode = fn(Option<&ShaderLayer>) -> String;

#[cfg(feature = "shader")]
thread_local! {
    /// [`encode`], once the page asked for shaders (`nsh_feature_shader`):
    /// the GLSL ES translation is naga's, which a runtime linked for an app
    /// without shaders leaves out.
    static ENCODE: std::cell::Cell<Option<Encode>> = const { std::cell::Cell::new(None) };
    /// Whether [`encode_layer`] warned of a layer without [`ENCODE`].
    #[cfg(not(feature = "rust-parts"))]
    static WARNED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Links shaders: the core's compiler of their sources and their
/// translation to GLSL ES. The page calls it, as every gate the module
/// exports.
#[cfg(feature = "shader")]
#[unsafe(no_mangle)]
pub(crate) extern "C" fn nsh_feature_shader() {
    // `black_box`: each slot only ever holds these functions, so without it
    // LTO calls them directly and keeps naga in the main module, defeating
    // the side-module split (#3048).
    nsh_core::shader::set_compile(std::hint::black_box(nsh_core::shader::Shader::compile as _));
    ENCODE.with(|e| e.set(Some(std::hint::black_box(encode as Encode))));
}

/// Reports a fill's WebGL program refusal for the source that was mounted.
#[cfg(feature = "shader")]
#[unsafe(no_mangle)]
pub(crate) extern "C" fn nsh_shader_pipeline_refused(id: u32, source_revision: u64) -> f64 {
    super::send(|app| app.control.shader_pipeline_refused(id, source_revision))
}

/// Reports a fill's or an effect's first frame drawn for the source that
/// was mounted (`onReady`).
#[cfg(feature = "shader")]
#[unsafe(no_mangle)]
pub(crate) extern "C" fn nsh_shader_first_frame(id: u32, source_revision: u64) -> f64 {
    super::send(|app| app.control.shader_first_frame(id, source_revision))
}

/// Whether a shader layer can be sent to the page yet.
pub(crate) fn available() -> bool {
    #[cfg(feature = "shader")]
    {
        ENCODE.with(|e| e.get().is_some())
    }
    #[cfg(not(feature = "shader"))]
    {
        false
    }
}

/// [`encode`] when the runtime has shaders; `null` (no layer) otherwise,
/// with a warning, once, for a layer the page then does not draw.
pub(crate) fn encode_layer(layer: Option<&ShaderLayer>) -> String {
    #[cfg(feature = "shader")]
    {
        match ENCODE.with(|e| e.get()) {
            Some(encode) => encode(layer),
            None => {
                // A Rust app's page loads the gate once it has a layer
                // ([`note`]); any other has it before the code that needs it.
                #[cfg(not(feature = "rust-parts"))]
                if layer.is_some() && !WARNED.with(|w| w.replace(true)) {
                    log::warn!(
                        "shaders draw nothing: this web runtime was linked without them, or its \
                         page did not load them (`nsh_feature_shader`)"
                    );
                }
                "null".into()
            }
        }
    }
    #[cfg(not(feature = "shader"))]
    {
        if layer.is_some() {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                log::warn!(
                    "shaders draw nothing: nsh-platform-web was built without the feature `shader`"
                );
            });
        }
        "null".into()
    }
}

#[cfg(all(feature = "rust-parts", feature = "shader"))]
thread_local! {
    /// A Rust app's shader layers that came before the page loaded the
    /// shader gate, by view: the latest item of each, encoded again once
    /// the gate ran ([`gate_ran`]). Keyed by whether it is a page's
    /// transition too: a view may have both.
    static WAITING: std::cell::RefCell<rustc_hash::FxHashMap<(nsh_core::NodeId, bool), nsh_core::MountItem>> =
        std::cell::RefCell::default();
    /// Whether the page was asked for the gate and has not answered yet.
    static REQUESTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Notes a shader view's layer (`MountItem::Shader`) or a page's
/// transition (`MountItem::NavShader`) that this runtime cannot encode yet:
/// a Rust app's runtime splits the shader gate into a side module
/// (`nsh_feature_shader`), which the page loads the first time the app
/// shows a shader. The item shows nothing until then ([`gate_ran`]
/// encodes it again); an item without a layer drops what waited.
#[cfg(all(feature = "rust-parts", feature = "shader"))]
pub(crate) fn note(item: &nsh_core::MountItem) {
    use nsh_core::MountItem;
    if available() {
        return;
    }
    let (key, has_layer) = match item {
        MountItem::Shader { id, layer } => ((*id, false), layer.is_some()),
        MountItem::NavShader { id, shader } => ((*id, true), shader.is_some()),
        _ => return,
    };
    WAITING.with(|w| {
        let mut waiting = w.borrow_mut();
        if has_layer {
            waiting.insert(key, item.clone());
        } else {
            waiting.remove(&key);
        }
    });
    if has_layer && !REQUESTED.with(|r| r.replace(true)) {
        crate::ffi::load_data("feature:shader");
    }
}

#[cfg(all(feature = "rust-parts", not(feature = "shader")))]
pub(crate) fn note(_item: &nsh_core::MountItem) {}

/// The page answered the request for the shader gate ([`note`]): the
/// items that waited for it, if it ran (none if it did not load, and the
/// next shader asks again).
#[cfg(all(feature = "rust-parts", feature = "shader"))]
pub(crate) fn gate_ran() -> Vec<nsh_core::MountItem> {
    REQUESTED.with(|r| r.set(false));
    if !available() {
        return Vec::new();
    }
    WAITING.with(|w| w.borrow_mut().drain().map(|(_, item)| item).collect())
}

/// The layer as `nsh.js`'s `op_sh` (and `op_shn`) takes it: `null`, or the
/// program (its key, its two shaders, the names of its uniform blocks and
/// of the samplers of the pictures it reads, `[name, input]` with input 0
/// content, 1 backdrop, 2 from, 3 to), its uniform words, its animated
/// slots (`[word, kind]`, kind 0 `f32`, 1 `i32`, 2 `u32`, 3 RGB, 4 RGBA; the
/// one at `progressSlot` moves `nsh.progress`), whether it reads the time
/// and whether it is paused, its role (0 a fill, 1 an effect, 2 a
/// transition, 3 a screen effect, 4 a screen transition), its overflow in
/// points and its progress.
#[cfg(feature = "shader")]
fn encode(layer: Option<&ShaderLayer>) -> String {
    let Some(layer) = layer else {
        return "null".into();
    };
    let shader = &layer.shader;
    let program = match shader.glsl_es() {
        Ok(p) => p,
        Err(e) => {
            log::warn!(target: "js", "a shader WebGL 2 cannot run: {e}");
            return "null".into();
        }
    };
    let slots: Vec<Value> = layer
        .slots
        .iter()
        .map(|s| {
            let kind = match s.kind {
                SlotKind::F32 => 0,
                SlotKind::I32 => 1,
                SlotKind::U32 => 2,
                SlotKind::Rgb => 3,
                SlotKind::Rgba => 4,
            };
            json!([s.word, kind])
        })
        .collect();
    let mut encoded = json!({
        "key": format!("{:016x}", shader.hash()),
        "vs": program.vertex,
        "fs": program.fragment,
        "nsh": program.builtins_block,
        "u": program.uniforms_block,
        "words": &layer.uniforms[..],
        "slots": slots,
        "pictures": program
            .pictures
            .iter()
            .map(|(name, input)| json!([name, input.index()]))
            .collect::<Vec<_>>(),
        "animated": shader.animated(),
        "paused": layer.paused,
        "role": match layer.role {
            ShaderRole::Fill => 0,
            ShaderRole::Effect => 1,
            ShaderRole::Transition => 2,
            ShaderRole::Screen => 3,
            ShaderRole::ScreenTransition => 4,
            // A role this runtime does not know draws as a fill, under the
            // children, as on a platform that draws no effects.
            _ => 0,
        },
        "overflow": layer.overflow.0,
        "renderScale": layer.render_scale,
        "progress": layer.progress,
        "progressSlot": layer.progress_slot(),
    });
    if matches!(layer.role, ShaderRole::Fill | ShaderRole::Effect) && layer.source_revision != 0 {
        encoded["sourceRevision"] = layer.source_revision.to_string().into();
    }
    if let Some(hz) = layer.frame_rate {
        encoded["frameRate"] = hz.into();
    }
    encoded.to_string()
}

#[cfg(all(test, feature = "shader"))]
mod tests {
    use nsh_core::{
        ApproxTextEngine, Core, MountItem, Op, Prop, ROOT_ID, Size, Tag,
        shader::{Shader, ShaderError, TransitionShader},
    };

    /// This thread as before the shader gate ran: no compiler, however many
    /// tests ran it before.
    fn without_the_gate() {
        nsh_core::shader::set_compile(|_| Err(ShaderError::default()));
    }

    /// A Rust app's page asks for the shader gate only once it has a layer
    /// ([`super::note`]), so its layers cannot wait for the gate's compiler.
    #[test]
    fn a_dialog_s_transition_shader_has_a_layer_before_the_gate_ran() {
        without_the_gate();
        let source = "fn shade(uv: vec2f) -> vec4f { return sample_from(uv); }";
        let wipe = TransitionShader::new(Shader::compile(source).unwrap());
        let mut core = Core::new(ApproxTextEngine, Size::default());
        for op in [
            Op::Create {
                id: 2,
                tag: Tag::Modal,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::TransitionShader(Some(wipe.into())),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ] {
            core.apply(op).unwrap();
        }
        let batch = core.commit().expect("a batch");
        assert!(
            batch.items.iter().any(|item| matches!(
                item,
                MountItem::NavShader {
                    id: 2,
                    shader: Some(_)
                }
            )),
            "{:?}",
            batch.items
        );
    }

    #[test]
    fn the_default_cross_fade_compiles_before_the_gate_ran() {
        without_the_gate();
        let _ = nsh_core::element::shader_transition();
        assert!(nsh_core::shader::crossfade().is_some());
    }

    #[cfg(not(feature = "rust-parts"))]
    #[test]
    fn a_layer_without_the_shader_gate_warns_once() {
        use super::{ENCODE, WARNED, encode_layer};
        use crate::test_log::warnings_of;

        let shader =
            Shader::compile("fn shade(uv: vec2f) -> vec4f { return vec4f(1.0); }").unwrap();
        let layer = nsh_core::shader::ShaderLayer::new(shader, &[], &mut Vec::new());
        // Another test may have run the gate on this thread.
        let gate = ENCODE.with(|e| e.replace(None));
        WARNED.with(|w| w.set(false));

        assert_eq!(
            warnings_of(|| assert_eq!(encode_layer(None), "null")),
            [""; 0]
        );
        let warnings = warnings_of(|| {
            assert_eq!(encode_layer(Some(&layer)), "null");
            assert_eq!(encode_layer(Some(&layer)), "null");
        });
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("nsh_feature_shader"), "{warnings:?}");

        WARNED.with(|w| w.set(false));
        super::nsh_feature_shader();
        let warnings = warnings_of(|| assert_ne!(encode_layer(Some(&layer)), "null"));
        assert_eq!(warnings, [""; 0]);
        ENCODE.with(|e| e.set(gate));
    }
}
