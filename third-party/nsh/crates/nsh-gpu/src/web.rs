//! GPU views on the web (`wasm32`): wgpu's WebGPU backend draws each view
//! into a `<canvas>` the page puts first among the view's children
//! (`nsh.js`, `op_gpu`), which the browser composites itself, with no copy.
//!
//! `wasm32-unknown-unknown` has no threads, so there is no render thread:
//! the device is requested asynchronously once (for the first view), views
//! mounted before it is ready wait for it, and the due views render inline on
//! a `requestAnimationFrame` callback. A [`crate::GpuWaker`] schedules one
//! such frame; [`crate::GpuFrame::on_gpu_done`] maps to
//! `GPUQueue.onSubmittedWorkDone`. The frame's format is the canvas's
//! preferred one, its alpha premultiplied.
//!
//! The runtime is installed into the core ([`nsh_core::gpu::web::install`])
//! the first time the app makes a renderer source, so an app without GPU
//! renderers links none of this. Browsers without WebGPU keep the views'
//! own background and children and say so once.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    sync::Arc,
};

use nsh_core::{
    JsonValue, NodeId,
    animation::AnimatedPropValue,
    gpu::{
        GpuSource,
        web::{EventSink, WebGpuViews},
    },
    time::Instant,
};
use wasm_bindgen::{JsCast, closure::Closure};

use crate::{GpuContext, GpuEvent, GpuFrame, GpuFrameParts, GpuRenderer, GpuWaker, make_renderer};

/// A `requestAnimationFrame` callback.
type OnFrame = Closure<dyn FnMut(f64)>;

/// The page's GPU views.
struct Runtime {
    views: RefCell<HashMap<NodeId, View>>,
    gpu: RefCell<Device>,
    sink: RefCell<Option<EventSink>>,
    /// Views a [`GpuWaker`] woke since the last frame, with the generation
    /// of the renderer that woke them.
    woken: RefCell<Vec<(NodeId, u64)>>,
    /// Whether a `requestAnimationFrame` callback is pending.
    frame_requested: Cell<bool>,
    /// The `requestAnimationFrame` callback, made once.
    on_frame: RefCell<Option<OnFrame>>,
    /// Renderer generations: a waker of a replaced renderer does nothing.
    generation: Cell<u64>,
}

enum Device {
    Unrequested,
    Pending,
    Ready(Arc<Gpu>),
    /// No WebGPU, or no adapter or device: views draw nothing of their own.
    Unavailable,
}

struct Gpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

struct View {
    renderer: Option<Box<dyn GpuRenderer>>,
    generation: u64,
    prepared: bool,
    surface: Option<wgpu::Surface<'static>>,
    format: wgpu::TextureFormat,
    /// The canvas's size in device pixels, and pixels per point.
    size: (u32, u32),
    scale: f32,
    configured: bool,
    hidden: bool,
    dirty: bool,
    made: Instant,
}

impl View {
    fn animating(&self) -> bool {
        self.renderer.as_ref().is_some_and(|r| r.animating())
    }
}

thread_local! {
    static RUNTIME: &'static Runtime = Box::leak(Box::new(Runtime {
        views: RefCell::default(),
        gpu: RefCell::new(Device::Unrequested),
        sink: RefCell::default(),
        woken: RefCell::default(),
        frame_requested: Cell::new(false),
        on_frame: RefCell::default(),
        generation: Cell::new(0),
    }));
}

/// Installs the runtime into the core (once).
pub(crate) fn install() {
    if nsh_core::gpu::web::runtime().is_none() {
        RUNTIME.with(|rt| nsh_core::gpu::web::install(*rt));
    }
}

/// The canvas of view `id` in this player, even when another uses the same id.
fn canvas(id: NodeId) -> Option<web_sys::HtmlCanvasElement> {
    let map = js_sys::Reflect::get(&wasm_bindgen::memory(), &"__nshGpuCanvases".into()).ok()?;
    let map: js_sys::Map = map.dyn_into().ok()?;
    map.get(&(id as f64).into()).dyn_into().ok()
}

impl Runtime {
    /// Requests the device once, for the first view.
    fn request_device(&'static self) {
        {
            let mut gpu = self.gpu.borrow_mut();
            if !matches!(*gpu, Device::Unrequested) {
                return;
            }
            *gpu = Device::Pending;
        }
        wasm_bindgen_futures::spawn_local(async move {
            let ready = open().await;
            *self.gpu.borrow_mut() = match ready {
                Ok(gpu) => Device::Ready(Arc::new(gpu)),
                Err(why) => {
                    log::warn!("GPU views draw nothing on this page: {why}");
                    Device::Unavailable
                }
            };
            let ids: Vec<NodeId> = self.views.borrow().keys().copied().collect();
            for id in ids {
                self.attach(id);
            }
            self.request_frame();
        });
    }

    fn ready(&self) -> Option<Arc<Gpu>> {
        match &*self.gpu.borrow() {
            Device::Ready(gpu) => Some(Arc::clone(gpu)),
            _ => None,
        }
    }

    /// Prepares view `id`'s renderer and makes its surface, once the device
    /// is ready and the page made its canvas.
    fn attach(&'static self, id: NodeId) {
        let Some(gpu) = self.ready() else { return };
        let mut views = self.views.borrow_mut();
        let Some(view) = views.get_mut(&id) else {
            return;
        };
        if !view.prepared
            && let Some(renderer) = view.renderer.as_mut()
        {
            let generation = view.generation;
            let waker = GpuWaker::new(move || wake(id, generation));
            let cx = GpuContext::new(&gpu.device, &gpu.queue)
                .with_origin(&gpu.adapter, &gpu.instance)
                .with_waker(waker);
            renderer.prepare(&cx);
            view.prepared = true;
            view.dirty = true;
        }
        if view.surface.is_none() && view.size.0 > 0 && view.size.1 > 0 {
            let Some(canvas) = canvas(id) else { return };
            match gpu
                .instance
                .create_surface(wgpu::SurfaceTarget::Canvas(canvas))
            {
                Ok(surface) => {
                    view.surface = Some(surface);
                    view.configured = false;
                }
                Err(e) => log::warn!("GPU view {id}: no WebGPU context on its canvas ({e})"),
            }
        }
        if let Some(surface) = &view.surface
            && !view.configured
            && view.size.0 > 0
            && view.size.1 > 0
        {
            let caps = surface.get_capabilities(&gpu.adapter);
            let Some(mut config) =
                surface.get_default_config(&gpu.adapter, view.size.0, view.size.1)
            else {
                return;
            };
            // The canvas's preferred format comes first; the frame is 8-bit
            // RGBA or BGRA, as `GpuFrame::format` promises.
            if let Some(format) = caps.formats.iter().copied().find(|f| {
                matches!(
                    f,
                    wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm
                )
            }) {
                config.format = format;
            }
            if caps
                .alpha_modes
                .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
            {
                config.alpha_mode = wgpu::CompositeAlphaMode::PreMultiplied;
            }
            surface.configure(&gpu.device, &config);
            view.format = config.format;
            view.configured = true;
            view.dirty = true;
        }
    }

    fn request_frame(&'static self) {
        if self.frame_requested.get() {
            return;
        }
        let Some(window) = web_sys::window() else {
            return;
        };
        self.frame_requested.set(true);
        let mut on_frame = self.on_frame.borrow_mut();
        let callback = on_frame
            .get_or_insert_with(|| Closure::<dyn FnMut(f64)>::new(move |_now: f64| self.frame()));
        if window
            .request_animation_frame(callback.as_ref().unchecked_ref())
            .is_err()
        {
            self.frame_requested.set(false);
        }
    }

    /// Renders view `id` at once, when it can be: its canvas was just
    /// resized, which clears it, and the next animation frame would come
    /// after the browser painted it blank.
    fn render_now(&'static self, id: NodeId) {
        let Some(gpu) = self.ready() else { return };
        let mut out = Vec::new();
        {
            let mut views = self.views.borrow_mut();
            let Some(view) = views.get_mut(&id) else {
                return;
            };
            if view.hidden || !view.configured || !view.prepared {
                return;
            }
            if render(&gpu, view, &mut out) {
                view.dirty = false;
            } else {
                view.configured = false;
            }
        }
        if !out.is_empty()
            && let Some(sink) = &*self.sink.borrow()
        {
            for event in out {
                sink(id, event.name, event.data);
            }
        }
    }

    /// A display frame: renders the views that are due.
    fn frame(&'static self) {
        self.frame_requested.set(false);
        let Some(gpu) = self.ready() else { return };
        let woken = std::mem::take(&mut *self.woken.borrow_mut());
        let mut events: Vec<(NodeId, GpuEvent)> = Vec::new();
        let mut again = false;
        {
            let mut views = self.views.borrow_mut();
            for (id, generation) in woken {
                if let Some(view) = views.get_mut(&id)
                    && view.generation == generation
                {
                    view.dirty = true;
                }
            }
            for (&id, view) in views.iter_mut() {
                if view.hidden || !view.configured || !view.prepared {
                    continue;
                }
                if !(view.dirty || view.animating()) {
                    continue;
                }
                let mut out = Vec::new();
                if render(&gpu, view, &mut out) {
                    view.dirty = false;
                } else {
                    // The context was not ready: try again next frame.
                    view.configured = false;
                    again = true;
                }
                // Asked again: a renderer may start or stop animating as it
                // renders.
                again |= view.animating();
                events.extend(out.into_iter().map(|e| (id, e)));
            }
        }
        if !events.is_empty()
            && let Some(sink) = &*self.sink.borrow()
        {
            for (id, event) in events {
                sink(id, event.name, event.data);
            }
        }
        if again {
            let ids: Vec<NodeId> = self
                .views
                .borrow()
                .iter()
                .filter(|(_, v)| !v.configured)
                .map(|(id, _)| *id)
                .collect();
            for id in ids {
                self.attach(id);
            }
            self.request_frame();
        }
    }
}

/// Opens the device: a high-performance adapter with all of its features
/// and limits.
async fn open() -> Result<Gpu, String> {
    if !wgpu::util::is_browser_webgpu_supported().await {
        return Err("this browser has no WebGPU (navigator.gpu)".into());
    }
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::BROWSER_WEBGPU,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        })
        .await
        .map_err(|e| format!("no GPU adapter ({e})"))?;
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some("nsh GPU views"),
            required_features: adapter.features(),
            required_limits: adapter.limits(),
            ..Default::default()
        })
        .await
        .map_err(|e| format!("no GPU device ({e})"))?;
    device.on_uncaptured_error(Arc::new(|e: wgpu::Error| {
        log::warn!("GPU views: {e}");
    }));
    Ok(Gpu {
        instance,
        adapter,
        device,
        queue,
    })
}

/// Renders a frame of `view` into its canvas; `false` when the canvas had no
/// texture to give.
fn render(gpu: &Gpu, view: &mut View, events: &mut Vec<GpuEvent>) -> bool {
    let (Some(surface), Some(renderer)) = (view.surface.as_ref(), view.renderer.as_mut()) else {
        return true;
    };
    let texture = match surface.get_current_texture() {
        wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
        _ => return false,
    };
    let target = texture
        .texture
        .create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("nsh GPU view"),
        });
    let mut frame = GpuFrame::new(GpuFrameParts::new(
        &gpu.device,
        &gpu.queue,
        &target,
        view.format,
        view.size,
        view.scale,
        view.made.elapsed(),
        &mut encoder,
        events,
    ));
    renderer.render(&mut frame);
    let on_gpu_done = frame.take_on_gpu_done();
    gpu.queue.submit([encoder.finish()]);
    gpu.queue.present(texture);
    if !on_gpu_done.is_empty() {
        gpu.queue.on_submitted_work_done(move || {
            for done in on_gpu_done {
                done();
            }
        });
    }
    true
}

/// A [`GpuWaker`] of view `id`'s renderer `generation`: a frame for it.
fn wake(id: NodeId, generation: u64) {
    RUNTIME.with(|rt| {
        rt.woken.borrow_mut().push((id, generation));
        rt.request_frame();
    });
}

impl WebGpuViews for Runtime {
    fn clear(&self) {
        // Keep the device and the generation counter: old wakers must
        // never target a new renderer with the same node id.
        self.views.take();
        self.woken.borrow_mut().clear();
    }

    fn set(&self, id: NodeId, source: Option<GpuSource>) {
        // SAFETY of `'static`: the runtime is leaked once per thread.
        let this: &'static Runtime = RUNTIME.with(|rt| *rt);
        let Some(source) = source else {
            this.views.borrow_mut().remove(&id);
            return;
        };
        let generation = this.generation.get() + 1;
        this.generation.set(generation);
        let renderer = make_renderer(&source);
        {
            let mut views = this.views.borrow_mut();
            let view = views.entry(id).or_insert_with(|| View {
                renderer: None,
                generation,
                prepared: false,
                surface: None,
                format: wgpu::TextureFormat::Bgra8Unorm,
                size: (0, 0),
                scale: 1.0,
                configured: false,
                hidden: false,
                dirty: true,
                made: Instant::now(),
            });
            view.renderer = renderer;
            view.generation = generation;
            view.prepared = false;
            view.made = Instant::now();
            view.dirty = true;
        }
        this.request_device();
        this.attach(id);
        this.request_frame();
    }

    fn set_props(&self, id: NodeId, props: &[(Arc<str>, Option<JsonValue>)]) {
        let this: &'static Runtime = RUNTIME.with(|rt| *rt);
        if let Some(view) = this.views.borrow_mut().get_mut(&id) {
            if let Some(renderer) = view.renderer.as_mut() {
                for (name, value) in props {
                    renderer.set_prop(name, value.as_ref());
                }
            }
            view.dirty = true;
        } else {
            return;
        }
        this.request_frame();
    }

    fn set_animated(&self, id: NodeId, name: &str, value: AnimatedPropValue) {
        let this: &'static Runtime = RUNTIME.with(|rt| *rt);
        if let Some(view) = this.views.borrow_mut().get_mut(&id) {
            if let Some(renderer) = view.renderer.as_mut() {
                match value {
                    AnimatedPropValue::Number(n) => renderer.set_animated_number(name, n),
                    // `0xAARRGGBB`, as the core's `rgba` takes `0xRRGGBBAA`.
                    AnimatedPropValue::Color(argb) => renderer
                        .set_animated_color(name, nsh_core::color::rgba(argb.rotate_left(8))),
                    #[allow(unreachable_patterns)]
                    _ => return,
                }
            }
            view.dirty = true;
        } else {
            return;
        }
        this.request_frame();
    }

    fn set_size(&self, id: NodeId, width: u32, height: u32, scale: f32) {
        let this: &'static Runtime = RUNTIME.with(|rt| *rt);
        if let Some(view) = this.views.borrow_mut().get_mut(&id) {
            if view.size != (width, height) {
                view.configured = false;
            }
            view.size = (width, height);
            view.scale = scale;
            view.dirty = true;
        } else {
            return;
        }
        this.attach(id);
        this.render_now(id);
        this.request_frame();
    }

    fn set_hidden(&self, id: NodeId, hidden: bool) {
        let this: &'static Runtime = RUNTIME.with(|rt| *rt);
        if let Some(view) = this.views.borrow_mut().get_mut(&id) {
            view.hidden = hidden;
        }
        if !hidden {
            this.request_frame();
        }
    }

    fn set_event_sink(&self, sink: EventSink) {
        *self.sink.borrow_mut() = Some(sink);
    }
}
