//! GPU views on the web: what the core mounts goes to the runtime `nsh-gpu`
//! installs (`nsh_core::gpu::web`) when the app makes GPU renderers; the
//! page puts a `<canvas>` first among the view's children (`nsh.js`,
//! `op_gpu`) and reports its size and visibility here. Without a runtime
//! (an app with no GPU renderers) a GPU view shows its own style and
//! children, as before, and the module links none of wgpu.

use std::{cell::Cell, sync::Arc};

use nsh_core::{
    EventKind, EventPayload, JsonValue, NodeId, animation::AnimatedPropValue, gpu::GpuSource,
};

thread_local! {
    /// The names of the GPU views' animated props, by view and slot
    /// (`MountItem::ComponentPropSlots`).
    static SLOTS: std::cell::RefCell<rustc_hash::FxHashMap<NodeId, Vec<Arc<str>>>> =
        std::cell::RefCell::default();
    /// Whether the runtime has the event sink.
    static SINK_SET: Cell<bool> = const { Cell::new(false) };
    /// Whether a view without a runtime was already reported.
    static WARNED: Cell<bool> = const { Cell::new(false) };
}

/// View `id`'s renderer (`MountItem::GpuView`); whether the page should give
/// it a canvas (a runtime runs it).
pub(crate) fn set(id: NodeId, source: Option<&GpuSource>) -> bool {
    let Some(runtime) = nsh_core::gpu::web::runtime() else {
        if source.is_some() && !WARNED.with(|w| w.replace(true)) {
            log::warn!(
                "GPU view {id}: this app makes no GPU renderer on the web; it draws nothing of its own"
            );
        }
        return false;
    };
    if !SINK_SET.with(|s| s.replace(true)) {
        runtime.set_event_sink(Box::new(|id, name: Arc<str>, data: JsonValue| {
            super::send(|app| {
                app.control.dispatch_event(
                    id,
                    EventKind::NativeEvent,
                    EventPayload::Native { name, data },
                );
            });
        }));
    }
    runtime.set(id, source.cloned());
    source.is_some()
}

/// A stopped app sends no per-view deletions.
pub(crate) fn clear() {
    if let Some(runtime) = nsh_core::gpu::web::runtime() {
        SLOTS.with(|s| s.borrow_mut().clear());
        runtime.clear();
    }
}

/// View `id` was deleted: its renderer, surface and animated props go.
pub(crate) fn forget(id: NodeId) {
    if let Some(runtime) = nsh_core::gpu::web::runtime() {
        SLOTS.with(|s| s.borrow_mut().remove(&id));
        runtime.set(id, None);
    }
}

/// Props of view `id`, when it is a GPU view the runtime runs.
pub(crate) fn set_props(id: NodeId, props: &[(Arc<str>, Option<JsonValue>)]) {
    if let Some(runtime) = nsh_core::gpu::web::runtime() {
        runtime.set_props(id, props);
    }
}

/// The names of view `id`'s animated props (`MountItem::ComponentPropSlots`),
/// when a runtime runs GPU views.
pub(crate) fn set_slots(id: NodeId, names: &[Arc<str>]) {
    if nsh_core::gpu::web::runtime().is_some() {
        SLOTS.with(|s| {
            let mut slots = s.borrow_mut();
            if names.is_empty() {
                slots.remove(&id);
            } else {
                slots.insert(id, names.to_vec());
            }
        });
    }
}

/// Animated prop slot `slot` of view `id` moved to `value` (a number, or a
/// color `0xRRGGBBAA`).
pub(crate) fn set_animated(id: NodeId, slot: usize, value: nsh_core::animation::AnimationValue) {
    let Some(runtime) = nsh_core::gpu::web::runtime() else {
        return;
    };
    let Some(name) = SLOTS.with(|s| s.borrow().get(&id).and_then(|n| n.get(slot).cloned())) else {
        return;
    };
    let value = match value {
        nsh_core::animation::AnimationValue::Color(rgba) => {
            AnimatedPropValue::Color(rgba.rotate_right(8))
        }
        other => AnimatedPropValue::Number(f64::from(other.number())),
    };
    runtime.set_animated(id, &name, value);
}

/// The canvas of GPU view `id` is `width` × `height` device pixels at
/// `scale` pixels per point (its `ResizeObserver`).
#[unsafe(no_mangle)]
pub(crate) extern "C" fn nsh_gpu_size(id: u32, width: u32, height: u32, scale: f32) {
    if let Some(runtime) = nsh_core::gpu::web::runtime() {
        runtime.set_size(id, width, height, scale);
    }
}

/// GPU view `id` came into sight or went out of it (its
/// `IntersectionObserver`): its frames wait while it is out.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn nsh_gpu_visible(id: u32, visible: u32) {
    if let Some(runtime) = nsh_core::gpu::web::runtime() {
        runtime.set_hidden(id, visible == 0);
    }
}
