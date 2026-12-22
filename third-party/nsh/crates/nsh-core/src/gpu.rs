//! GPU views: views whose box a renderer of the app's own draws with the GPU
//! (`GpuView` of `nsh`, Rust [`crate::element::gpu_view`]), each frame on a
//! thread of its own, composited by the platform under the view's children
//! as a shader's frames are.
//!
//! The renderers themselves (wgpu code) are the `nsh-gpu` crate's
//! `GpuRenderer`s; the core never names them. It carries a view's renderer
//! as a [`GpuSource`], an opaque handle `nsh-gpu` makes and reads back:
//! one a Rust element set, or one a UI set registered under a name
//! ([`crate::element::Registry::gpu_renderer_source`]), which TSX names
//! (`gpuView("gallery/scene", …)`). The view's own props, animated props
//! and events are a native component's ([`crate::Prop::ComponentProp`],
//! [`crate::Prop::ComponentPropBinding`], `onNativeEvent`), sent with
//! [`crate::MountItem::ComponentProps`] and
//! [`crate::MountItem::ComponentPropSlots`]; the renderer arrives with
//! [`crate::MountItem::GpuView`].

use std::{
    any::Any,
    fmt,
    sync::{Arc, OnceLock, RwLock},
};

/// The renderer used by `MediaSurface`.
pub const MEDIA_SURFACE: &str = "nsh/media-surface";

/// Resolves a parent-owned plugin media scope into a renderer for that child.
pub type PluginMediaResolver = Box<dyn Fn(&str) -> GpuSource + Send + Sync>;

/// What makes a GPU view's renderer: opaque to the core, made and read by
/// `nsh-gpu`. Cheap to clone; two sources are equal when they are the
/// same one.
#[derive(Clone)]
pub struct GpuSource(Arc<dyn Any + Send + Sync>);

impl GpuSource {
    /// Wraps `inner` (`nsh-gpu`'s factory).
    pub fn new(inner: impl Any + Send + Sync) -> Self {
        GpuSource(Arc::new(inner))
    }

    /// What [`Self::new`] wrapped, when it is a `T`.
    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        self.0.downcast_ref()
    }
}

impl PartialEq for GpuSource {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for GpuSource {}

impl fmt::Debug for GpuSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GpuSource")
    }
}

static BUILTIN_RENDERERS: OnceLock<RwLock<Vec<(&'static str, GpuSource)>>> = OnceLock::new();

/// Registers a process-wide built-in GPU renderer (such as `nsh/gpu-canvas`).
pub fn register_builtin_renderer(name: &'static str, source: GpuSource) {
    let list = BUILTIN_RENDERERS.get_or_init(|| RwLock::new(Vec::new()));
    let mut guard = list.write().unwrap_or_else(|e| e.into_inner());
    if let Some((_, existing)) = guard.iter_mut().find(|(n, _)| *n == name) {
        *existing = source;
    } else {
        guard.push((name, source));
    }
}

/// Looks up a process-wide built-in GPU renderer registered via
/// [`register_builtin_renderer`].
pub fn builtin_renderer(name: &str) -> Option<GpuSource> {
    let list = BUILTIN_RENDERERS.get()?;
    let guard = list.read().unwrap_or_else(|e| e.into_inner());
    guard
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, src)| src.clone())
}

/// The web backend's GPU views (`wasm32`): no render thread, so they run on
/// the page's main thread through a runtime `nsh-gpu` installs
/// ([`web::install`]) the first time the app makes a renderer source. An app
/// without GPU renderers never installs one, so its module links no wgpu;
/// the web backend then draws nothing of a GPU view's own, as before.
#[cfg(target_arch = "wasm32")]
#[doc(hidden)]
pub mod web {
    use std::{cell::Cell, sync::Arc};

    use super::GpuSource;
    use crate::{JsonValue, NodeId};

    /// Where a GPU view's events go: its `onNativeEvent` listeners.
    pub type EventSink = Box<dyn Fn(NodeId, Arc<str>, JsonValue)>;

    /// The GPU views of the page (runtime internal: `nsh-gpu` implements
    /// it, the web backend feeds it what the core mounts).
    pub trait WebGpuViews {
        /// Drops the stopped app's views before another app reuses their ids.
        fn clear(&self);
        /// View `id`'s renderer (`None`: removed).
        fn set(&self, id: NodeId, source: Option<GpuSource>);
        /// Props set (`None`: removed) before its next frame.
        fn set_props(&self, id: NodeId, props: &[(Arc<str>, Option<JsonValue>)]);
        /// Prop `name`, bound to an animated value, moved to `value`.
        fn set_animated(&self, id: NodeId, name: &str, value: crate::animation::AnimatedPropValue);
        /// The page's canvas of view `id` is `width` × `height` device
        /// pixels at `scale` pixels per point.
        fn set_size(&self, id: NodeId, width: u32, height: u32, scale: f32);
        /// Whether view `id` is out of sight (its frames wait).
        fn set_hidden(&self, id: NodeId, hidden: bool);
        /// Where the views' events go.
        fn set_event_sink(&self, sink: EventSink);
    }

    crate::pooled_thread_local! {
        static RUNTIME: Cell<Option<&'static dyn WebGpuViews>> = const { Cell::new(None) };
    }

    /// Installs the runtime (once; later calls are ignored).
    pub fn install(runtime: &'static dyn WebGpuViews) {
        RUNTIME.with(|r| {
            if r.get().is_none() {
                r.set(Some(runtime));
            }
        });
    }

    /// The runtime, when the app makes GPU renderers.
    pub fn runtime() -> Option<&'static dyn WebGpuViews> {
        RUNTIME.with(Cell::get)
    }
}
