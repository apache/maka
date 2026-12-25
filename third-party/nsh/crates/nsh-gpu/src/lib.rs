//! GPU views: a view's box drawn every frame by a renderer the app writes
//! with [`wgpu`], composited by the platform under the view's children.
//!
//! A [`GpuRenderer`] is the app's own Rust code: it builds its pipelines and
//! buffers once ([`GpuRenderer::prepare`]), takes the view's props
//! ([`GpuRenderer::set_prop`], [`GpuRenderer::set_animated_number`]) and
//! encodes a frame whenever the view needs one ([`GpuRenderer::render`]).
//! NSH runs it on a render thread of the surface's, never on the main
//! thread and never in JS: the main thread only asks for frames on the
//! display's clock and shows the ones that are done, so a frame the GPU or
//! the renderer is late with is skipped rather than waited for.
//!
//! An app's crate registers a renderer by name for TSX, from its
//! `#[native_module]` function ([`GpuRegistry::gpu_renderer`]):
//!
//! ```ignore
//! #[native_module("gallery/scenes")]
//! fn scenes(registry: &mut Registry) {
//!     registry.gpu_renderer("gallery/gears", Gears::new);
//! }
//! ```
//!
//! and TSX makes a component of it with `gpuView` of `nsh`:
//!
//! ```tsx
//! const Gears = gpuView<{ exposure: number }>("gallery/gears", { props: ["exposure"] });
//! <Gears exposure={exposure} style={{ height: 320 }} />
//! ```
//!
//! A Rust element gives the view its renderer itself
//! ([`GpuViewExt::renderer`]): `gpu_view().renderer(Gears::new)`.
//!
//! # Frames
//!
//! The renderer draws into [`GpuFrame::target`], `GpuFrame::width` ×
//! `GpuFrame::height` pixels of [`GpuFrame::format`] (8-bit unsigned
//! normalized, RGBA or BGRA by platform; rebuild what depends on it if it
//! changes), clearing it first. Colors are what the view shows: sRGB-encoded
//! with premultiplied alpha, as CSS colors (a renderer lighting in linear
//! space encodes its result to sRGB itself). A frame is rendered when one of
//! the view's props, its size or its scale changed, and on every display
//! frame while [`GpuRenderer::animating`] says so.
//!
//! The device is shared by the views of a surface: a high-performance
//! adapter, with all of its features and limits (read them from
//! [`GpuContext::device`]), except for `max_non_sampler_bindings`, which is
//! 65,536. On Windows (Direct3D 12) that is the room all live bind groups
//! share, empty slots of a texture array included. A bind group that does not
//! fit loses the device, and with it every GPU view of the surface, so keep
//! bind groups and reuse them rather than make new ones for each draw. Where no
//! GPU answers, GPU views draw nothing of their own.
//!
//! A native surface left without GPU views closes its device after a while,
//! which gives its memory back, and the next view opens another. So what is
//! made with a device belongs to the renderer [`GpuRenderer::prepare`] made it
//! for: something shared by several renderers is used only with the device that
//! made it.

use std::{sync::Arc, time::Duration};

use nsh_core::{
    JsonValue, Rgba,
    element::{GpuView, Registry},
    geometry::{Points, Size},
    gpu::GpuSource,
};
pub use wgpu;

#[allow(missing_docs)]
pub mod canvas;
pub use canvas::{
    GPU_CANVAS_RENDERER, GpuCanvasError, GpuCanvasRenderer, GpuCommand, GpuCommandBatch,
    gpu_canvas_source, register_builtin_gpu_canvas,
};
mod media;
pub use media::{MediaFrame, media_renderer};

#[cfg(target_arch = "wasm32")]
mod web;

/// What a GPU view draws: the app's own wgpu code, run on the surface's
/// render thread.
///
/// On native platforms a panic in one of its methods is logged and drops the
/// renderer: its view usually keeps the last frame and draws no other until it
/// is given a new renderer. The surface's other GPU views go on.
pub trait GpuRenderer: Send + 'static {
    /// Called once the device is open, before the first frame: build the
    /// pipelines, buffers and textures here.
    fn prepare(&mut self, cx: &GpuContext<'_>) {
        let _ = cx;
    }

    /// Prop `name` set to `value` (any JSON value; `None`: removed), before
    /// the next frame. A frame follows.
    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        let _ = (name, value);
    }

    /// Prop `name`, bound to an animated value, moved to `value` (on the
    /// display frames it changes, without JS). By default, [`Self::set_prop`]
    /// with a JSON number. A frame follows.
    fn set_animated_number(&mut self, name: &str, value: f64) {
        let json = serde_json::Number::from_f64(value).map_or(JsonValue::Null, JsonValue::Number);
        self.set_prop(name, Some(&json));
    }

    /// Prop `name`, bound to an animated color, moved to `color`. By
    /// default, [`Self::set_prop`] with the color as `#rrggbbaa`. A frame
    /// follows.
    fn set_animated_color(&mut self, name: &str, color: Rgba) {
        let channel = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
        let hex = format!(
            "#{:02x}{:02x}{:02x}{:02x}",
            channel(color.r),
            channel(color.g),
            channel(color.b),
            channel(color.a)
        );
        self.set_prop(name, Some(&JsonValue::from(hex)));
    }

    /// Whether its frames change with time alone (an animation, a
    /// simulation): it is then rendered on every display frame. By default,
    /// only when something changed.
    fn animating(&self) -> bool {
        false
    }

    /// Encodes a frame into [`GpuFrame::target`].
    fn render(&mut self, frame: &mut GpuFrame<'_>);
}

/// Handle for requesting a frame from outside the render thread (for example,
/// when a media clock advances or an off-screen producer finishes a frame).
/// Calling [`Self::wake`] marks the view dirty and wakes the host's frame
/// clock without keeping [`GpuRenderer::animating`] continuously enabled.
///
/// If the view is currently out of sight, rendering is deferred until it is
/// shown again. Once the renderer is replaced or the view is removed, calls to
/// [`Self::wake`] become no-ops.
#[derive(Clone)]
pub struct GpuWaker(Arc<dyn Fn() + Send + Sync>);

impl std::fmt::Debug for GpuWaker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuWaker").finish_non_exhaustive()
    }
}

impl GpuWaker {
    /// Creates a waker backed by `wake` (runtime internal).
    #[doc(hidden)]
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self(Arc::new(wake))
    }

    fn noop() -> Self {
        Self(Arc::new(|| {}))
    }

    /// Marks the view dirty and notifies the host so a frame is rendered when
    /// the view is visible. Calling this after the renderer is replaced or the
    /// view is removed is a no-op.
    pub fn wake(&self) {
        (self.0)();
    }
}

/// The device a renderer prepares with ([`GpuRenderer::prepare`]).
#[non_exhaustive]
pub struct GpuContext<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    origin: Option<(&'a wgpu::Adapter, &'a wgpu::Instance)>,
    waker: GpuWaker,
}

impl<'a> GpuContext<'a> {
    /// The context of `device` and its `queue` (made by the runtime that
    /// runs renderers: NSH's engine, a test).
    pub fn new(device: &'a wgpu::Device, queue: &'a wgpu::Queue) -> Self {
        Self {
            device,
            queue,
            origin: None,
            waker: GpuWaker::noop(),
        }
    }

    /// Attaches the adapter and instance that supplied this device (runtime internal).
    #[doc(hidden)]
    pub fn with_origin(mut self, adapter: &'a wgpu::Adapter, instance: &'a wgpu::Instance) -> Self {
        self.origin = Some((adapter, instance));
        self
    }

    /// Attaches a [`GpuWaker`] that wakes this view's frame clock on demand
    /// (runtime internal).
    #[doc(hidden)]
    pub fn with_waker(mut self, waker: GpuWaker) -> Self {
        self.waker = waker;
        self
    }

    /// The device, shared by the GPU views of the surface.
    pub fn device(&self) -> &wgpu::Device {
        self.device
    }

    /// The device's queue.
    pub fn queue(&self) -> &wgpu::Queue {
        self.queue
    }

    /// The adapter that created [`Self::device`], or `None` if the runtime
    /// did not supply it (as with [`Self::new`] alone).
    pub fn adapter(&self) -> Option<&wgpu::Adapter> {
        self.origin.map(|(adapter, _)| adapter)
    }

    /// The instance that supplied [`Self::adapter`], or `None` if the runtime
    /// did not supply it (as with [`Self::new`] alone).
    pub fn instance(&self) -> Option<&wgpu::Instance> {
        self.origin.map(|(_, instance)| instance)
    }

    /// A cloneable handle that schedules a frame for this view from any thread.
    pub fn waker(&self) -> GpuWaker {
        self.waker.clone()
    }
}

/// An event a renderer emitted ([`GpuFrame::emit`]): its view's
/// `on<Name>` handler gets `data`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct GpuEvent {
    /// Its name (`pick` reaches `onPick`).
    pub name: Arc<str>,
    /// What it carries.
    pub data: JsonValue,
}

impl GpuEvent {
    /// Constructs a GPU view event.
    pub fn new(name: impl Into<Arc<str>>, data: JsonValue) -> Self {
        Self {
            name: name.into(),
            data,
        }
    }
}

/// One frame of a GPU view, as its renderer encodes it.
#[non_exhaustive]
pub struct GpuFrame<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    target: &'a wgpu::TextureView,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
    scale: f32,
    time: Duration,
    encoder: &'a mut wgpu::CommandEncoder,
    events: &'a mut Vec<GpuEvent>,
    on_gpu_done: Vec<Box<dyn FnOnce() + Send + 'static>>,
}

/// What a frame is made of ([`GpuFrame::new`]).
#[non_exhaustive]
pub struct GpuFrameParts<'a> {
    /// The device.
    pub device: &'a wgpu::Device,
    /// Its queue.
    pub queue: &'a wgpu::Queue,
    /// Where the frame is drawn.
    pub target: &'a wgpu::TextureView,
    /// The target's format.
    pub format: wgpu::TextureFormat,
    /// The target's width in pixels.
    pub width: u32,
    /// The target's height in pixels.
    pub height: u32,
    /// Pixels per point.
    pub scale: f32,
    /// Since the renderer was made.
    pub time: Duration,
    /// What the frame is encoded with.
    pub encoder: &'a mut wgpu::CommandEncoder,
    /// Where its events go.
    pub events: &'a mut Vec<GpuEvent>,
}

impl<'a> GpuFrameParts<'a> {
    /// The parts of a frame of `width` × `height` pixels at `scale`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        target: &'a wgpu::TextureView,
        format: wgpu::TextureFormat,
        (width, height): (u32, u32),
        scale: f32,
        time: Duration,
        encoder: &'a mut wgpu::CommandEncoder,
        events: &'a mut Vec<GpuEvent>,
    ) -> Self {
        Self {
            device,
            queue,
            target,
            format,
            width,
            height,
            scale,
            time,
            encoder,
            events,
        }
    }
}

impl<'a> GpuFrame<'a> {
    /// A frame of `parts` (made by the runtime that runs renderers).
    pub fn new(parts: GpuFrameParts<'a>) -> Self {
        let GpuFrameParts {
            device,
            queue,
            target,
            format,
            width,
            height,
            scale,
            time,
            encoder,
            events,
        } = parts;
        Self {
            device,
            queue,
            target,
            format,
            width,
            height,
            scale,
            time,
            encoder,
            events,
            on_gpu_done: Vec::new(),
        }
    }

    /// Registers a callback to run once the GPU finishes executing the command
    /// buffer submitted for this frame (for example, to keep external GPU
    /// texture handles alive until sampling completes).
    ///
    /// The callback may run on either the render thread or the main thread
    /// (whichever polls the device next), so keep it lightweight and
    /// non-blocking. If the frame is aborted before submission (for example,
    /// due to a panic in [`GpuRenderer::render`]) or the frame is constructed
    /// outside NSH's runtime without calling [`Self::take_on_gpu_done`], the
    /// callback is dropped without being invoked; moving owned RAII handles
    /// into the closure ensures they are still released cleanly in both cases.
    pub fn on_gpu_done(&mut self, f: impl FnOnce() + Send + 'static) {
        self.on_gpu_done.push(Box::new(f));
    }

    /// Takes the callbacks registered via [`Self::on_gpu_done`] (runtime
    /// internal).
    #[doc(hidden)]
    pub fn take_on_gpu_done(&mut self) -> Vec<Box<dyn FnOnce() + Send + 'static>> {
        std::mem::take(&mut self.on_gpu_done)
    }

    /// The device.
    pub fn device(&self) -> &'a wgpu::Device {
        self.device
    }

    /// The device's queue: buffer and texture writes made here land before
    /// the frame's commands.
    pub fn queue(&self) -> &'a wgpu::Queue {
        self.queue
    }

    /// Where the frame is drawn: clear it first.
    pub fn target(&self) -> &'a wgpu::TextureView {
        self.target
    }

    /// The target's format: 8-bit unsigned normalized, RGBA or BGRA.
    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// The target's width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// The target's height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Pixels per point.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// The view's size in points.
    pub fn size(&self) -> Size<Points> {
        let scale = self.scale.max(f32::MIN_POSITIVE);
        Size {
            width: Points(self.width as f32 / scale),
            height: Points(self.height as f32 / scale),
        }
    }

    /// Since the renderer was made: what an animation reads.
    pub fn time(&self) -> Duration {
        self.time
    }

    /// The encoder the frame's commands go to; NSH submits it.
    pub fn encoder(&mut self) -> &mut wgpu::CommandEncoder {
        self.encoder
    }

    /// Emits event `name` with `data`: the view's `on<Name>` handler (Rust:
    /// `on_native_event`) gets it.
    pub fn emit(&mut self, name: &str, data: JsonValue) {
        self.events.push(GpuEvent {
            name: name.into(),
            data,
        });
    }
}

/// A renderer's factory, as [`GpuSource`]s carry it.
type Make = Arc<dyn Fn() -> Box<dyn GpuRenderer> + Send + Sync>;

/// The source of renderers `make` makes: a view mounted with it makes one.
pub fn renderer_source<R: GpuRenderer>(make: impl Fn() -> R + Send + Sync + 'static) -> GpuSource {
    // The web runs renderers on the page's main thread, through a runtime
    // only apps that make renderers link.
    #[cfg(target_arch = "wasm32")]
    web::install();
    let make: Make = Arc::new(move || Box::new(make()));
    GpuSource::new(make)
}

/// A renderer of `source` ([`renderer_source`]); `None` for a source of
/// something else.
pub fn make_renderer(source: &GpuSource) -> Option<Box<dyn GpuRenderer>> {
    source.downcast_ref::<Make>().map(|make| make())
}

/// GPU renderers on a UI set's registry: what an app's crate calls from
/// its `#[native_module]` function.
pub trait GpuRegistry {
    /// Registers the renderers `make` makes as `name`, which TSX's
    /// `gpuView(name, …)` and Rust's `gpu_view().renderer_named(name)` draw
    /// with.
    fn gpu_renderer<R: GpuRenderer>(
        &mut self,
        name: &'static str,
        make: impl Fn() -> R + Send + Sync + 'static,
    ) -> &mut Self;
}

impl GpuRegistry for Registry {
    fn gpu_renderer<R: GpuRenderer>(
        &mut self,
        name: &'static str,
        make: impl Fn() -> R + Send + Sync + 'static,
    ) -> &mut Self {
        self.gpu_renderer_source(name, renderer_source(make))
    }
}

/// A GPU view's renderer, given by a Rust element.
pub trait GpuViewExt {
    /// Draws the view with the renderers `make` makes (one each time the
    /// view is mounted).
    fn renderer<R: GpuRenderer>(self, make: impl Fn() -> R + Send + Sync + 'static) -> Self;
}

impl GpuViewExt for GpuView {
    fn renderer<R: GpuRenderer>(self, make: impl Fn() -> R + Send + Sync + 'static) -> Self {
        self.source(renderer_source(make))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Clear;

    impl GpuRenderer for Clear {
        fn render(&mut self, _: &mut GpuFrame<'_>) {}
    }

    #[test]
    fn a_source_makes_renderers_and_others_make_none() {
        let source = renderer_source(|| Clear);
        assert!(make_renderer(&source).is_some());
        assert!(make_renderer(&GpuSource::new(7_u32)).is_none());
    }

    #[test]
    fn a_registered_renderer_is_found_by_name() {
        let mut registry = Registry::new();
        registry.gpu_renderer("test/clear", || Clear);
        let source = registry
            .registered_gpu_renderer("test/clear")
            .expect("registered");
        assert!(make_renderer(source).is_some());
        assert!(registry.registered_gpu_renderer("test/other").is_none());
    }

    #[test]
    fn gpu_waker_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<GpuWaker>();
    }
}
