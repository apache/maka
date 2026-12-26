//! GPU views' runtime (feature `shader`): the renderers apps write with
//! wgpu (`nsh_gpu::GpuRenderer`) run on a render thread of the surface's,
//! and the platform shows their frames under the views' children as it
//! shows a shader's.
//!
//! A backend keeps one [`GpuViews`] per surface and feeds it what the core
//! mounts: a view's renderer ([`GpuViews::set`], from
//! `MountItem::GpuView`), its props ([`GpuViews::set_props`]), its animated
//! props ([`GpuViews::set_animated`], from the animator's
//! `write_components`) and its size ([`GpuViews::set_size`]). The first view starts the render thread,
//! which opens the device (the default adapter on Windows Direct3D 12 to match
//! the window's Direct3D 11 device, otherwise a high-performance adapter, with
//! all of its features and limits), so a surface without GPU views opens none
//! and the main thread never waits for one. A surface left without views closes
//! it again after a while ([`IDLE_DEVICE`]); the next view opens another.
//!
//! On its frame clock, while [`GpuViews::wants_frame`], the backend calls
//! [`GpuViews::tick`]: it asks the render thread for the frames due (a view
//! whose renderer animates, or that changed) and collects the frames done,
//! naming the views whose frame is new. The render thread draws each due
//! view into its [`FrameTarget`] (a surface on Apple platforms and Windows
//! where the backend shows them, else a texture read back), its lock held
//! only to pick the destination and to submit, never while the renderer
//! encodes; a view with no destination free (the GPU is behind) waits for
//! the next tick. The renderer's events come back with
//! [`GpuViews::take_events`].
//!
//! On Android the frames are presented to an `ANativeWindow` of a
//! `TextureView` the backend gives each view ([`GpuViews::show_on_window`]),
//! never read back: a view renders only while it has one, the render thread
//! presenting straight into the window's buffers, which HWUI composes under
//! the view's children. Android replaces the window as it likes (the app
//! goes to the background and comes back): the backend passes the new one,
//! and the render thread lets go of the old one's surface before it lets go
//! of the window, then renders into the new one at once.
//!
//! A renderer is the app's code and may panic. Every call into it goes through
//! [`Renderer`] or [`caught`], so a panic takes that renderer away from its view
//! and the render thread goes on with the other views. Should the thread itself
//! end, no view wants a frame any more ([`GpuViews::wants_frame`]).

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, TryLockError, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use nsh_core::{
    JsonValue, NodeId, Rgba,
    animation::AnimatedPropValue,
    geometry::{Points, Size},
    gpu::GpuSource,
};
use nsh_gpu::{GpuContext, GpuEvent, GpuFrame, GpuFrameParts, GpuRenderer, GpuWaker};
use rustc_hash::FxHashMap;

#[cfg(windows)]
use crate::shader_frame::SharedTexture;
use crate::{
    frames::FrameTarget,
    shader_frame::{Frame, MAX_SIDE, PixelFormat},
};

/// How long a surface without views keeps its device: going from one page
/// with a view to another does not open it again, and a surface that is done
/// with views gives its memory back.
const IDLE_DEVICE: Duration = Duration::from_secs(30);

/// The device GPU views render with.
struct Device {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// Set by wgpu's device-lost callback so idle completion polling stops
    /// instead of polling a dead device forever.
    lost: Arc<AtomicBool>,
    /// Shared with renderers during preparation and used for Android surfaces.
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    vulkan_guard: Option<Arc<crate::vulkan_guard::VulkanGuard>>,
}

fn open_device(vulkan_guard: Option<Arc<crate::vulkan_guard::VulkanGuard>>) -> Option<Device> {
    let order = crate::shader::backend_order();
    let mut last = None;
    for (i, &backends) in order.iter().enumerate() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            // Release-build flags in every build: keep indirect-call
            // validation (renderers are app code), but never enable backend
            // validation layers; D3D12's debug layer is process-wide and
            // removes the shaders' existing device.
            flags: wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL.with_env(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter =
            match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: crate::shader::power_preference(
                    backends,
                    wgpu::PowerPreference::HighPerformance,
                ),
                ..Default::default()
            })) {
                Ok(adapter) => adapter,
                Err(e) => {
                    last = Some(format!("no GPU adapter ({e})"));
                    continue;
                }
            };
        let info = adapter.get_info();
        if !crate::shader::takes(&info, i + 1 == order.len(), vulkan_guard.as_deref()) {
            continue;
        }
        let trying_vulkan = info.backend == wgpu::Backend::Vulkan;
        if trying_vulkan && let Some(guard) = &vulkan_guard {
            guard.begin_vulkan(&info);
        }
        // Every stable feature: experimental ones need an opt-in wgpu
        // refuses a device without. Exclude `MAPPABLE_PRIMARY_BUFFERS` on
        // discrete GPUs where wgpu warns that it is a performance footgun.
        let mut required_features = adapter.features() - wgpu::Features::all_experimental_mask();
        if info.device_type == wgpu::DeviceType::DiscreteGpu {
            required_features.remove(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS);
        }
        let descriptor = wgpu::DeviceDescriptor {
            label: Some("nsh GPU views"),
            required_features,
            required_limits: device_limits(adapter.limits()),
            // The default (`Performance`) reserves memory in blocks of 64 MB
            // and more; a view's buffers and textures rarely fill one, and
            // drivers that bill a block when it is reserved (Android phones)
            // count all of it against the app.
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        };
        match pollster::block_on(adapter.request_device(&descriptor)) {
            Ok((device, queue)) => {
                device.on_uncaptured_error(Arc::new(|e: wgpu::Error| {
                    log::warn!("GPU views: {e}");
                }));
                let lost = crate::frames::track_device_loss(&device);
                log::debug!("GPU views: {info:?}");
                return Some(Device {
                    device,
                    queue,
                    lost,
                    instance,
                    adapter,
                    vulkan_guard: trying_vulkan.then_some(vulkan_guard).flatten(),
                });
            }
            Err(e) => {
                if trying_vulkan && let Some(guard) = &vulkan_guard {
                    guard.cancel_vulkan();
                }
                let backend = info.backend;
                last = Some(format!("no GPU device on {backend} ({e})"));
            }
        }
    }
    log::warn!("GPU views: {}; they draw nothing", last.unwrap_or_default());
    None
}

/// The limits a GPU views' device opens with: the adapter's, except for the
/// bindings alive at a time ([`crate::shader::NON_SAMPLER_BINDINGS`]).
fn device_limits(adapter: wgpu::Limits) -> wgpu::Limits {
    wgpu::Limits {
        max_non_sampler_bindings: adapter
            .max_non_sampler_bindings
            .min(crate::shader::NON_SAMPLER_BINDINGS),
        ..adapter
    }
}

/// What the main thread and the render thread share of a view.
#[derive(Default)]
struct Shared {
    frames: Mutex<SharedFrames>,
    /// A frame is due: something changed, or its renderer animates.
    due: AtomicBool,
    /// Set by [`GpuWaker::wake`] from an external thread.
    external_dirty: AtomicBool,
    /// Generation of the active [`GpuWaker`]: bumped when a renderer is
    /// replaced, cleared, or removed so stale wakers become no-ops.
    waker_gen: AtomicUsize,
    /// Out of sight ([`GpuViews::set_hidden`]): rendered once it shows.
    hidden: AtomicBool,
    /// Android: its frames have a window to go to
    /// ([`GpuViews::show_on_window`]); set by the render thread once it made
    /// a surface on it, cleared when it let go of it. Without one it renders
    /// nothing.
    #[cfg(target_os = "android")]
    windowed: AtomicBool,
}

impl Shared {
    fn frames(&self) -> MutexGuard<'_, SharedFrames> {
        self.frames.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The frames, for the main thread: `None` while the render thread holds
    /// them (picking a destination, which on Android may wait for the
    /// window's next free buffer, or submitting), so the main thread never
    /// waits for it.
    fn try_frames(&self) -> Option<MutexGuard<'_, SharedFrames>> {
        match self.frames.try_lock() {
            Ok(frames) => Some(frames),
            Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Whether its frames can go anywhere: on Android, to a window.
    #[cfg(target_os = "android")]
    fn shows(&self) -> bool {
        self.windowed.load(Ordering::Acquire)
    }

    /// Whether its frames can go anywhere: read back or to surfaces, always.
    #[cfg(not(target_os = "android"))]
    fn shows(&self) -> bool {
        true
    }
}

#[derive(Default)]
struct SharedFrames {
    target: FrameTarget,
    presentation: Presentation,
}

/// What the platform last received, independent of the render target's
/// current surface pool, which can change before a new frame is collected.
#[derive(Default, PartialEq, Eq)]
enum Presentation {
    #[default]
    Empty,
    Frame,
    /// A displayed frame was retired and the platform has yet to be told.
    ClearPending,
}

/// Apple: shows a view's frames from the render thread
/// ([`GpuViews::present_on_render_thread`]): called with the surface of each
/// new frame once its work is scheduled, `None` to clear. It sets its layer's
/// `contents` in an explicit `CATransaction` of its own.
#[cfg(target_vendor = "apple")]
pub type Presenter = Box<dyn Fn(Option<&objc2_io_surface::IOSurfaceRef>) + Send>;

/// What the main thread asks of the render thread.
enum Command {
    #[cfg(target_vendor = "apple")]
    Presenter(NodeId, Option<Presenter>),
    Set(NodeId, Arc<Shared>, Option<GpuSource>),
    Props(NodeId, Vec<(Arc<str>, Option<JsonValue>)>),
    Number(NodeId, Arc<str>, f64),
    Color(NodeId, Arc<str>, Rgba),
    Size(NodeId, (u32, u32), f32),
    #[cfg(any(target_vendor = "apple", windows))]
    Surfaces(NodeId, bool),
    #[cfg(target_os = "android")]
    Window(NodeId, Option<Window>),
    Remove(NodeId),
    Frame,
}

/// Android: a view's `ANativeWindow` and what keeps it alive
/// ([`GpuViews::show_on_window`]). The render thread keeps it beside the
/// surface it made on it, and drops it only after that surface.
#[cfg(target_os = "android")]
struct Window {
    window: std::ptr::NonNull<std::ffi::c_void>,
    _keep: Box<dyn std::any::Any + Send>,
}

// SAFETY: an `ANativeWindow` is reference counted and may be used and
// released on any thread; what keeps it alive is `Send`.
#[cfg(target_os = "android")]
unsafe impl Send for Window {}

/// What the render thread gives back.
#[derive(Default)]
struct Outbox {
    events: Vec<(NodeId, Arc<str>, JsonValue)>,
}

/// A wake-up of the main thread ([`GpuViews::on_ready`]).
type Wake = Arc<dyn Fn() + Send + Sync>;

/// The render thread's handle.
struct Worker {
    tx: mpsc::Sender<Command>,
    /// Joined when the views go, so the device is gone with them.
    thread: Option<std::thread::JoinHandle<()>>,
    device: Arc<Mutex<Opened>>,
}

/// The render thread's device, as the main thread sees it.
#[derive(Default)]
enum Opened {
    /// Not open yet, or closed while no view needed it.
    #[default]
    Closed,
    /// No GPU: views draw nothing.
    Failed,
    Open(wgpu::Device),
}

impl Worker {
    /// Lets the device report the work it finished; `false` when none is
    /// open. The lock is held meanwhile, so the main thread never has the
    /// last handle of a device being closed, whose drop waits for the GPU.
    fn poll(&self) -> bool {
        let device = match self.device.try_lock() {
            Ok(device) => device,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            // Being opened or closed: a later tick polls.
            Err(TryLockError::WouldBlock) => return false,
        };
        let Opened::Open(device) = &*device else {
            return false;
        };
        let _ = device.poll(wgpu::PollType::Poll);
        true
    }

    /// The render thread panicked or never started: nothing answers commands.
    fn ended(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
}

/// The main thread's side of a view.
#[derive(Default)]
struct View {
    shared: Arc<Shared>,
    /// Its size in pixels and its scale, as last sent.
    pixels: (u32, u32),
    scale: f32,
    /// The names of its props bound to animated values, made once.
    names: Names,
}

impl View {
    fn needs_render(&self) -> bool {
        self.due() && !self.shared.hidden.load(Ordering::Acquire)
    }

    /// A frame is due and it could show one, in sight or not.
    fn due(&self) -> bool {
        // `SeqCst` pairs with `external_dirty.swap(true, SeqCst)` and each
        // backend's `ticking.store(false, SeqCst)` / `ticking.load(SeqCst)`
        // Dekker handshake so a wake cannot be missed on weakly-ordered CPUs.
        (self.shared.due.load(Ordering::SeqCst)
            || self.shared.external_dirty.load(Ordering::SeqCst))
            && has_area(self.pixels)
            && self.shared.shows()
    }
}

/// A view's animated prop names: the animator names the prop with each
/// value it moves, on every display frame it changes, and each command to
/// the render thread shares the name made the first time rather than
/// making one. They go with the view.
#[derive(Default)]
struct Names(Vec<Arc<str>>);

impl Names {
    /// A view binds a few props: one that made up more names than this
    /// starts over, so its names stay bounded while it lives.
    const MAX: usize = 64;

    /// The name `name`, made the first time it is asked for.
    fn get(&mut self, name: &str) -> Arc<str> {
        for known in &self.0 {
            if **known == *name {
                return known.clone();
            }
        }
        if self.0.len() == Self::MAX {
            self.0.clear();
        }
        let name: Arc<str> = name.into();
        self.0.push(name.clone());
        name
    }
}

/// The GPU views of a surface: their renderers on a render thread, their
/// frames for the backend to show.
pub struct GpuViews {
    format: PixelFormat,
    views: FxHashMap<NodeId, View>,
    worker: Option<Worker>,
    outbox: Arc<Mutex<Outbox>>,
    wake: Arc<Mutex<Option<Wake>>>,
    vulkan_guard: Option<Arc<crate::vulkan_guard::VulkanGuard>>,
    /// [`IDLE_DEVICE`], shorter in tests.
    idle_device: Duration,
}

impl GpuViews {
    /// No views yet; read-back frames in `format`.
    pub fn new(format: PixelFormat) -> Self {
        Self::new_with_vulkan_guard(format, None)
    }

    /// As [`Self::new`], consulting and updating Android's Vulkan crash guard.
    #[doc(hidden)]
    pub fn new_with_vulkan_guard(
        format: PixelFormat,
        vulkan_guard: Option<Arc<crate::vulkan_guard::VulkanGuard>>,
    ) -> Self {
        nsh_gpu::register_builtin_gpu_canvas();
        Self {
            format,
            views: FxHashMap::default(),
            worker: None,
            outbox: Default::default(),
            wake: Default::default(),
            vulkan_guard,
            idle_device: IDLE_DEVICE,
        }
    }

    /// Calls `f`, on the render thread, when it has something for the main
    /// thread: frames submitted or cleared (reported by a later [`Self::tick`]) or
    /// events ([`Self::take_events`]). A backend that ticks only while
    /// [`Self::wants_frame`] needs none; one that sleeps wakes on it.
    /// Replaces the last `f`.
    pub fn on_ready(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.wake.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(f));
    }

    fn send(&mut self, command: Command) {
        let worker = self.worker.get_or_insert_with(|| {
            start(
                self.format,
                self.outbox.clone(),
                self.wake.clone(),
                self.vulkan_guard.clone(),
                self.idle_device,
            )
        });
        // Fails once the thread ended, which was logged where it did: the
        // command has no renderer to reach, and no view wants a frame.
        let _ = worker.tx.send(command);
    }

    /// The render thread ended: no view draws again.
    fn ended(&self) -> bool {
        self.worker.as_ref().is_some_and(Worker::ended)
    }

    /// View `id`'s renderer (`MountItem::GpuView`): a new one from
    /// `source`, which renders a frame; `None` lets the old one go and the
    /// view draws nothing.
    pub fn set(&mut self, id: NodeId, source: Option<GpuSource>) {
        let shared = self.views.entry(id).or_default().shared.clone();
        shared.due.store(source.is_some(), Ordering::Release);
        self.send(Command::Set(id, shared, source));
    }

    /// Props of view `id` changed (`MountItem::ComponentProps`; `None`
    /// removes one).
    pub fn set_props(&mut self, id: NodeId, props: &[(Arc<str>, Option<JsonValue>)]) {
        if !self.views.contains_key(&id) || props.is_empty() {
            return;
        }
        self.mark_due(id);
        self.send(Command::Props(id, props.to_vec()));
    }

    /// View `id`'s prop `name`, bound to an animated value, moved to
    /// `value` (the animator's `write_components`: on the display frames it
    /// changes, without JS).
    pub fn set_animated(&mut self, id: NodeId, name: &str, value: AnimatedPropValue) {
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        let command = match value {
            AnimatedPropValue::Number(n) => Command::Number(id, view.names.get(name), n),
            AnimatedPropValue::Color(argb) => {
                Command::Color(id, view.names.get(name), argb_color(argb))
            }
            _ => return,
        };
        self.mark_due(id);
        self.send(command);
    }

    /// Whether view `id` is a GPU view ([`Self::set`] made it).
    pub fn has(&self, id: NodeId) -> bool {
        self.views.contains_key(&id)
    }

    /// View `id`'s size in points and the pixels per point it shows at: a
    /// frame of the new size follows. Frames are at most [`MAX_SIDE`]
    /// pixels a side (larger views render at a lower scale).
    pub fn set_size(&mut self, id: NodeId, size: Size<Points>, scale: f32) {
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        let (pixels, scale) = pixels(size, scale);
        if view.pixels == pixels && view.scale == scale {
            return;
        }
        view.pixels = pixels;
        view.scale = scale;
        self.mark_due(id);
        self.send(Command::Size(id, pixels, scale));
    }

    /// Renders view `id`'s frames into surfaces the backend shows as they
    /// are (`true`) rather than reading them back, as
    /// [`crate::shader::ShaderView::show_on_surfaces`] does.
    #[cfg(any(target_vendor = "apple", windows))]
    pub fn show_on_surfaces(&mut self, id: NodeId, on: bool) {
        if !self.views.contains_key(&id) {
            return;
        }
        self.mark_due(id);
        self.send(Command::Surfaces(id, on));
    }

    /// Apple: view `id`'s frames on surfaces are shown by `presenter` on the
    /// render thread, in the same display frame where it can, instead of by
    /// the backend at the next [`Self::tick`] (which then reports only
    /// read-back frames); `None` goes back to that.
    #[cfg(target_vendor = "apple")]
    pub fn present_on_render_thread(&mut self, id: NodeId, presenter: Option<Presenter>) {
        if !self.views.contains_key(&id) {
            return;
        }
        self.mark_due(id);
        self.send(Command::Presenter(id, presenter));
    }

    /// Android: presents view `id`'s frames to `window` (an `ANativeWindow`,
    /// such as a `TextureView`'s `Surface`'s), with no read-back; `None` lets
    /// go of the one before. A view renders only while it has a window: the
    /// render thread makes a surface on the new one and renders a frame into
    /// it at once, so a window Android replaced (the app came back from the
    /// background) shows the view again without waiting for a change. The
    /// second element keeps the window alive: it is dropped, on the render
    /// thread, only after the surface made on the window. Ignored for a view
    /// that is no GPU view.
    ///
    /// # Safety
    ///
    /// The window must stay valid while the value given with it lives.
    #[cfg(target_os = "android")]
    pub unsafe fn show_on_window(
        &mut self,
        id: NodeId,
        window: Option<(
            std::ptr::NonNull<std::ffi::c_void>,
            Box<dyn std::any::Any + Send>,
        )>,
    ) {
        if !self.views.contains_key(&id) {
            return;
        }
        let window = window.map(|(window, keep)| Window {
            window,
            _keep: keep,
        });
        self.send(Command::Window(id, window));
    }

    /// View `id` is deleted: its renderer goes.
    pub fn remove(&mut self, id: NodeId) {
        if let Some(view) = self.views.remove(&id) {
            view.shared.waker_gen.fetch_add(1, Ordering::AcqRel);
            view.shared.external_dirty.store(false, Ordering::Release);
            view.shared.due.store(false, Ordering::Release);
            self.send(Command::Remove(id));
        }
    }

    /// View `id` went out of sight (`true`: scrolled away, under another
    /// page, in a hidden window) or came back: out of sight it renders no
    /// frame, and its frames due wait for it.
    pub fn set_hidden(&mut self, id: NodeId, hidden: bool) {
        if let Some(view) = self.views.get(&id) {
            view.shared.hidden.store(hidden, Ordering::Release);
        }
    }

    fn mark_due(&self, id: NodeId) {
        if let Some(view) = self.views.get(&id) {
            view.shared.due.store(true, Ordering::Release);
        }
    }

    /// Whether a call to [`Self::tick`] has something to do: a frame due,
    /// one on its way back, or a displayed frame being cleared. Nothing once
    /// the render thread ended.
    pub fn wants_frame(&self) -> bool {
        self.views.values().any(|v| {
            v.needs_render()
                || v.shared.try_frames().is_none_or(|frames| {
                    frames.presentation == Presentation::ClearPending
                        || frames.target.pending()
                        || (!has_area(v.pixels) && frames.presentation == Presentation::Frame)
                })
        }) && !self.ended()
    }

    /// Whether a view out of sight ([`Self::set_hidden`]) has a frame due,
    /// which it renders once it shows again. A backend that hears of no view
    /// coming back into sight keeps asking on its frame clock while this
    /// holds (and its window shows), as it asks for shader views.
    pub fn due_out_of_sight(&self) -> bool {
        self.views
            .values()
            .any(|v| v.due() && v.shared.hidden.load(Ordering::Acquire))
            && !self.ended()
    }

    /// Asks the render thread for the frames due, and collects the frames
    /// done: the views whose displayed frame changed, which the backend
    /// draws again (`f(id)`).
    pub fn tick(&mut self, mut f: impl FnMut(NodeId)) {
        // Collect first: a collected frame frees its read-back buffer, so the
        // frame asked for below has one to render into instead of being
        // skipped while the GPU is only one frame ahead.
        if self.worker.as_ref().is_some_and(Worker::poll) {
            for (&id, view) in &self.views {
                let changed = {
                    // Held by the render thread: collected on a later tick.
                    let Some(mut frames) = view.shared.try_frames() else {
                        continue;
                    };
                    if has_area(view.pixels) && frames.target.collect() {
                        frames.presentation = Presentation::Frame;
                        true
                    } else if frames.presentation == Presentation::ClearPending {
                        frames.presentation = Presentation::Empty;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    f(id);
                }
            }
        }
        if self.views.values().any(View::needs_render) {
            self.send(Command::Frame);
        }
    }

    /// The events the renderers emitted since the last call: the view,
    /// the event's name and its data, which the backend reports as the
    /// view's `NativeEvent`.
    pub fn take_events(&mut self) -> Vec<(NodeId, Arc<str>, JsonValue)> {
        std::mem::take(
            &mut self
                .outbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .events,
        )
    }

    /// Calls `f` with view `id`'s last frame read back (empty until one
    /// is, and while its frames go to surfaces).
    pub fn with_frame<T>(&self, id: NodeId, f: impl FnOnce(&Frame) -> T) -> Option<T> {
        let view = self.views.get(&id)?;
        Some(f(view.shared.frames().target.frame()))
    }

    /// Windows: the texture of view `id`'s last frame, while its frames go
    /// to textures. Each call is a draw: the backend signals the value
    /// returned once its frame is submitted.
    #[cfg(windows)]
    pub fn surface(&self, id: NodeId) -> Option<SharedTexture> {
        self.views.get(&id)?.shared.frames().target.surface()
    }

    /// Apple: calls `f` with the surface of view `id`'s last frame, while
    /// its frames go to surfaces.
    #[cfg(target_vendor = "apple")]
    pub fn with_surface<T>(
        &self,
        id: NodeId,
        f: impl FnOnce(&objc2_io_surface::IOSurfaceRef) -> T,
    ) -> Option<T> {
        let view = self.views.get(&id)?;
        let frames = view.shared.frames();
        frames.target.surface().map(f)
    }
}

impl Drop for GpuViews {
    fn drop(&mut self) {
        for view in self.views.values() {
            view.shared.waker_gen.fetch_add(1, Ordering::AcqRel);
        }
        *self.wake.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// A color of the animator's (`0xAARRGGBB`).
fn argb_color(argb: u32) -> Rgba {
    nsh_core::color::rgba(argb.rotate_left(8))
}

/// A frame's size in pixels for a view of `size` points at `scale`, and the
/// scale it renders at: at most [`MAX_SIDE`] pixels a side.
fn pixels(size: Size<Points>, scale: f32) -> ((u32, u32), f32) {
    let (w, h) = (size.width.0, size.height.0);
    if w <= 0.0 || h <= 0.0 {
        return ((0, 0), scale);
    }
    let mut scale = scale.max(0.0);
    let side = w.max(h) * scale;
    if side > MAX_SIDE as f32 {
        scale *= MAX_SIDE as f32 / side;
    }
    (
        ((w * scale).round() as u32, (h * scale).round() as u32),
        scale,
    )
}

fn has_area((width, height): (u32, u32)) -> bool {
    width != 0 && height != 0
}

/// Runs an app's code, catching a panic as its message.
fn caught<R>(f: impl FnOnce() -> R) -> Result<R, String> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|payload| {
        match (
            payload.downcast_ref::<String>(),
            payload.downcast_ref::<&str>(),
        ) {
            (Some(message), _) => message.clone(),
            (_, Some(message)) => (*message).to_owned(),
            _ => "a panic".to_owned(),
        }
    })
}

/// A view's renderer. The app's code runs in its drop too, wherever that is.
struct Renderer {
    view: NodeId,
    /// There until the drop.
    renderer: Option<Box<dyn GpuRenderer>>,
}

impl Renderer {
    /// View `view`'s renderer, made by `source`; `None` (logged) when it makes
    /// none.
    fn new(view: NodeId, source: &GpuSource) -> Option<Self> {
        match caught(|| nsh_gpu::make_renderer(source)) {
            Ok(Some(renderer)) => Some(Self {
                view,
                renderer: Some(renderer),
            }),
            Ok(None) => {
                log::warn!("GPU views: view {view}'s renderer is no GPU renderer");
                None
            }
            Err(message) => {
                log::error!("GPU views: making view {view}'s renderer panicked: {message}");
                None
            }
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        let renderer = self.renderer.take();
        if let Err(message) = caught(|| drop(renderer)) {
            let view = self.view;
            log::error!("GPU views: dropping view {view}'s renderer panicked: {message}");
        }
    }
}

/// A view on the render thread.
struct RenderView {
    shared: Arc<Shared>,
    /// `None` too once it panicked ([`Self::call`]).
    renderer: Option<Renderer>,
    made: Instant,
    pixels: (u32, u32),
    scale: f32,
    /// Something changed since its last frame.
    dirty: bool,
    /// Shows its frames on surfaces from this thread.
    #[cfg(target_vendor = "apple")]
    presenter: Option<Presenter>,
    /// Android: the window its frames are presented to, kept alive while
    /// the surface made on it lives ([`Drop`]).
    #[cfg(target_os = "android")]
    window: Option<Window>,
}

#[cfg(target_os = "android")]
impl Drop for RenderView {
    /// The surface made on its window goes before the window: `shared`
    /// may outlive this view (the main thread's side holds it too).
    fn drop(&mut self) {
        if let Some(window) = self.window.take() {
            self.shared.frames().target.drop_window();
            drop(window);
        }
    }
}

impl RenderView {
    /// Calls its renderer's `method` through `f`; `None` without a renderer.
    /// One that panics is in an unknown state, so it goes: the view keeps its
    /// last frame and draws no other until it gets a new renderer.
    fn call<R>(&mut self, method: &str, f: impl FnOnce(&mut dyn GpuRenderer) -> R) -> Option<R> {
        let Renderer { view, renderer } = self.renderer.as_mut()?;
        let renderer = renderer.as_mut()?;
        match caught(|| f(renderer.as_mut())) {
            Ok(result) => Some(result),
            Err(message) => {
                log::error!(
                    "GPU views: view {view}'s renderer panicked in `{method}` and draws no more: {message}"
                );
                self.renderer = None;
                // `dirty` stays: a collapsed view's frame is still to clear.
                self.shared.waker_gen.fetch_add(1, Ordering::AcqRel);
                self.shared.external_dirty.store(false, Ordering::Release);
                self.shared.due.store(false, Ordering::Release);
                None
            }
        }
    }

    fn animating(&mut self) -> bool {
        self.call("animating", |r| r.animating()).unwrap_or(false)
    }

    fn update_due(&mut self) {
        let due = self.renderer.is_some()
            && (self.dirty
                || self.shared.external_dirty.load(Ordering::Acquire)
                || self.animating());
        self.shared.due.store(due, Ordering::Release);
    }
}

fn make_waker(shared: &Arc<Shared>, wake: &Arc<Mutex<Option<Wake>>>) -> GpuWaker {
    let generation = shared.waker_gen.fetch_add(1, Ordering::AcqRel) + 1;
    // Hold weak references so an external thread keeping a `GpuWaker` after the
    // view or `GpuViews` is dropped never retains GPU frame pools or surfaces.
    let shared: Weak<Shared> = Arc::downgrade(shared);
    let wake: Weak<Mutex<Option<Wake>>> = Arc::downgrade(wake);
    GpuWaker::new(move || {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        if shared.waker_gen.load(Ordering::Acquire) != generation {
            return;
        }
        // Coalesce multiple external wakes before the next render into one host
        // wake-up. `SeqCst` pairs with the backend's `ticking` Dekker check in
        // `on_ready` and `View::due`. Note: the generation check and this swap
        // are not atomic together; if the renderer is replaced concurrently,
        // `render()` either draws one extra frame or clears `external_dirty`
        // when `renderer` is `None`.
        let was_dirty = shared.external_dirty.swap(true, Ordering::SeqCst);
        shared.due.store(true, Ordering::SeqCst);
        if !was_dirty && let Some(wake) = wake.upgrade() {
            let cb = wake.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if let Some(cb) = cb {
                cb();
            }
        }
    })
}

/// Starts the render thread of a surface's views.
fn start(
    format: PixelFormat,
    outbox: Arc<Mutex<Outbox>>,
    wake: Arc<Mutex<Option<Wake>>>,
    vulkan_guard: Option<Arc<crate::vulkan_guard::VulkanGuard>>,
    idle_device: Duration,
) -> Worker {
    let (tx, rx) = mpsc::channel();
    let device: Arc<Mutex<Opened>> = Arc::default();
    let opened = device.clone();
    let spawned = std::thread::Builder::new()
        .name("nsh-gpu-views".into())
        .spawn(move || {
            let ran = caught(|| {
                let open = || open_device(vulkan_guard.clone());
                run(open, &opened, idle_device, format, &rx, &outbox, &wake);
            });
            if let Err(message) = ran {
                log::error!("GPU views: the render thread panicked, they draw no more: {message}");
            }
        });
    let thread = match spawned {
        Ok(thread) => Some(thread),
        Err(e) => {
            log::warn!("GPU views: no render thread ({e}); they draw nothing");
            publish(&device, Opened::Failed);
            None
        }
    };
    Worker { tx, thread, device }
}

/// Shows the main thread the device's new state. The state before is dropped
/// with the lock released.
fn publish(shown: &Mutex<Opened>, state: Opened) {
    let before = std::mem::replace(
        &mut *shown.lock().unwrap_or_else(PoisonError::into_inner),
        state,
    );
    drop(before);
}

impl Drop for Worker {
    /// Ends the render thread: its renderers and the device go before the
    /// surface does (at most a frame's encoding is waited for).
    fn drop(&mut self) {
        let (tx, _) = mpsc::channel();
        drop(std::mem::replace(&mut self.tx, tx));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Waits for the next render-thread command. While `on_gpu_done` callbacks are
/// pending on a live device, polls with bounded exponential backoff
/// (`2 -> 4 -> 8 -> 16 -> max_backoff_ms`) until every pending callback has run
/// or the device is lost, so long GPU submissions never lose callbacks even
/// after the display clock stops. With none pending, `idle` bounds the wait:
/// `Err(Timeout)` when no command came for that long. `Err(Disconnected)` once
/// the main thread's side is gone.
fn recv_next_command(
    rx: &mpsc::Receiver<Command>,
    pending_gpu_done: &AtomicUsize,
    device_lost: Option<&AtomicBool>,
    poll_backoff_ms: &mut u64,
    max_backoff_ms: u64,
    idle: Option<Duration>,
    mut poll_device: impl FnMut(),
) -> Result<Command, mpsc::RecvTimeoutError> {
    loop {
        let should_poll = device_lost.is_some_and(|lost| !lost.load(Ordering::Acquire))
            && pending_gpu_done.load(Ordering::Acquire) > 0;
        if should_poll {
            let before = pending_gpu_done.load(Ordering::Acquire);
            match rx.recv_timeout(Duration::from_millis(*poll_backoff_ms)) {
                Ok(cmd) => {
                    *poll_backoff_ms = 2;
                    return Ok(cmd);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    poll_device();
                    let after = pending_gpu_done.load(Ordering::Acquire);
                    if after < before {
                        *poll_backoff_ms = 2;
                    } else {
                        *poll_backoff_ms = (*poll_backoff_ms * 2).min(max_backoff_ms);
                    }
                }
                Err(e) => return Err(e),
            }
        } else {
            *poll_backoff_ms = 2;
            return match idle {
                Some(idle) => rx.recv_timeout(idle),
                None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            };
        }
    }
}

/// The render thread: takes the main thread's commands, renders the views
/// due when asked, until the [`GpuViews`] goes. The first view opens the
/// device, and it closes once there has been no view for `idle_device`.
fn run(
    open: impl Fn() -> Option<Device>,
    shown: &Mutex<Opened>,
    idle_device: Duration,
    format: PixelFormat,
    rx: &mpsc::Receiver<Command>,
    outbox: &Mutex<Outbox>,
    wake: &Arc<Mutex<Option<Wake>>>,
) {
    let mut views: FxHashMap<NodeId, RenderView> = FxHashMap::default();
    // `None`: closed; `Some(None)`: there is no GPU.
    let mut opened: Option<Option<Device>> = None;
    let mut pending_gpu_done = Arc::new(AtomicUsize::new(0));
    let mut poll_backoff_ms: u64 = 2;
    loop {
        let device = opened.as_ref().and_then(Option::as_ref);
        let first = match recv_next_command(
            rx,
            &pending_gpu_done,
            device.map(|d| d.lost.as_ref()),
            &mut poll_backoff_ms,
            32,
            (views.is_empty() && opened.is_some()).then_some(idle_device),
            || {
                if let Some(device) = device {
                    let _ = device.device.poll(wgpu::PollType::Poll);
                }
            },
        ) {
            Ok(command) => command,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                publish(shown, Opened::Closed);
                opened = None;
                // A lost device may never run its callbacks: they are not the
                // next device's to wait for.
                pending_gpu_done = Arc::default();
                log::debug!("GPU views: no view left, device closed");
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        // Everything queued meanwhile, then one round of frames.
        let mut frame = false;
        for command in std::iter::once(first).chain(rx.try_iter()) {
            if opened.is_none() && matches!(command, Command::Set(..)) {
                let device = open();
                publish(
                    shown,
                    match &device {
                        Some(device) => Opened::Open(device.device.clone()),
                        None => Opened::Failed,
                    },
                );
                opened = Some(device);
            }
            let device = opened.as_ref().and_then(Option::as_ref);
            frame |= apply(&mut views, device, command, wake);
        }
        let Some(device) = opened.as_ref().and_then(Option::as_ref) else {
            for view in views.values() {
                view.shared.due.store(false, Ordering::Release);
            }
            continue;
        };
        if !frame {
            continue;
        }
        let mut events = Vec::new();
        let mut ready = false;
        for (&id, view) in &mut views {
            ready |= render(device, format, view, &pending_gpu_done, |e| {
                events.push((id, e.name, e.data))
            });
        }
        if ready {
            let _ = device.device.poll(wgpu::PollType::Poll);
        }
        if !events.is_empty() {
            outbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .events
                .extend(events);
            ready = true;
        }
        if ready {
            let cb = wake.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if let Some(cb) = cb {
                cb();
            }
        }
    }
}

/// Applies `command`; `true` when it asks for frames.
fn apply(
    views: &mut FxHashMap<NodeId, RenderView>,
    device: Option<&Device>,
    command: Command,
    wake: &Arc<Mutex<Option<Wake>>>,
) -> bool {
    match command {
        Command::Set(id, shared, source) => {
            let renderer = source.as_ref().and_then(|s| Renderer::new(id, s));
            let view = views.entry(id).or_insert_with(|| RenderView {
                shared,
                renderer: None,
                made: Instant::now(),
                pixels: (0, 0),
                scale: 1.0,
                dirty: true,
                #[cfg(target_vendor = "apple")]
                presenter: None,
                #[cfg(target_os = "android")]
                window: None,
            });
            view.renderer = renderer;
            // No renderer: a frame shown from here is cleared from here, after
            // any shown before (the backend clears its layer too).
            #[cfg(target_vendor = "apple")]
            if view.renderer.is_none()
                && let Some(presenter) = &view.presenter
            {
                let mut frames = view.shared.frames();
                frames.target.clear_frame();
                frames.presentation = Presentation::Empty;
                drop(frames);
                presenter(None);
            }
            view.made = Instant::now();
            view.dirty = true;
            view.shared.external_dirty.store(false, Ordering::Release);
            if let Some(device) = device
                && view.renderer.is_some()
            {
                let waker = make_waker(&view.shared, wake);
                let cx = GpuContext::new(&device.device, &device.queue)
                    .with_origin(&device.adapter, &device.instance)
                    .with_waker(waker);
                view.call("prepare", |r| r.prepare(&cx));
            } else {
                // Invalidate any waker owned by a previous renderer on this view.
                view.shared.waker_gen.fetch_add(1, Ordering::AcqRel);
            }
            view.update_due();
        }
        Command::Props(id, props) => {
            if let Some(view) = views.get_mut(&id) {
                view.call("set_prop", |r| {
                    for (name, value) in &props {
                        r.set_prop(name, value.as_ref());
                    }
                });
                view.dirty = true;
                view.update_due();
            }
        }
        Command::Number(id, name, value) => {
            if let Some(view) = views.get_mut(&id) {
                view.call("set_animated_number", |r| {
                    r.set_animated_number(&name, value)
                });
                view.dirty = true;
                view.update_due();
            }
        }
        Command::Color(id, name, value) => {
            if let Some(view) = views.get_mut(&id) {
                view.call("set_animated_color", |r| r.set_animated_color(&name, value));
                view.dirty = true;
                view.update_due();
            }
        }
        Command::Size(id, pixels, scale) => {
            if let Some(view) = views.get_mut(&id) {
                view.pixels = pixels;
                view.scale = scale;
                view.dirty = true;
                view.update_due();
                // Retire collapsed frames even if no visible view requests a render.
                return !has_area(pixels);
            }
        }
        #[cfg(any(target_vendor = "apple", windows))]
        Command::Surfaces(id, on) => {
            if let Some(view) = views.get_mut(&id) {
                view.shared.frames().target.show_on_surfaces(on);
                view.dirty = true;
                view.update_due();
            }
        }
        #[cfg(target_os = "android")]
        Command::Window(id, window) => {
            // Not a view (any more), or no device: the window is let go of.
            if let Some(view) = views.get_mut(&id) {
                return show_on_window(view, device, window);
            }
        }
        #[cfg(target_vendor = "apple")]
        Command::Presenter(id, presenter) => {
            if let Some(view) = views.get_mut(&id) {
                view.presenter = presenter;
                view.dirty = true;
                view.update_due();
            }
        }
        Command::Remove(id) => {
            if let Some(view) = views.remove(&id) {
                view.shared.waker_gen.fetch_add(1, Ordering::AcqRel);
            }
        }
        Command::Frame => return true,
    }
    false
}

/// Android: presents `view`'s frames to `window` from now on (`None`: to
/// none). The surface made on the window before goes first, then that
/// window. `true` when it has a window: a frame is rendered into it at once,
/// so a window Android replaced shows the view again without a tick asking.
#[cfg(target_os = "android")]
fn show_on_window(view: &mut RenderView, device: Option<&Device>, window: Option<Window>) -> bool {
    let on = {
        let mut frames = view.shared.frames();
        frames.target.drop_window();
        view.window = None;
        match (window, device) {
            (Some(window), Some(device)) => {
                // SAFETY: `window` keeps the window alive; it is kept in the
                // view until the surface made on it is dropped (above, in
                // `render`, and when the view goes).
                if unsafe {
                    frames.target.show_on_window(
                        &device.instance,
                        Arc::clone(&device.lost),
                        window.window,
                    )
                } {
                    view.window = Some(window);
                    true
                } else {
                    log::warn!("GPU views: no surface on the view's window; it draws nothing");
                    false
                }
            }
            _ => false,
        }
    };
    view.shared.windowed.store(on, Ordering::Release);
    view.dirty = true;
    view.update_due();
    on
}

/// Renders `view`'s frame if one is due and a destination is free, or
/// clears it when collapsed. Returns whether there is a change to report.
fn render(
    device: &Device,
    format: PixelFormat,
    view: &mut RenderView,
    pending_gpu_done: &Arc<AtomicUsize>,
    mut emit: impl FnMut(GpuEvent),
) -> bool {
    if !has_area(view.pixels) {
        if !view.dirty {
            return false;
        }
        let mut frames = view.shared.frames();
        frames.target.clear_frame();
        let cleared = frames.presentation == Presentation::Frame;
        view.dirty = false;
        // Cleared from here, in the order of its frames (a clear the main
        // thread has not shown yet included).
        #[cfg(target_vendor = "apple")]
        if let Some(presenter) = &view.presenter {
            let pending = frames.presentation == Presentation::ClearPending;
            frames.presentation = Presentation::Empty;
            drop(frames);
            if cleared || pending {
                presenter(None);
            }
            return false;
        }
        if cleared {
            frames.presentation = Presentation::ClearPending;
        }
        return cleared;
    }
    if view.renderer.is_none() {
        // Clear any stale `external_dirty` left by a race between an old
        // `GpuWaker` and `Command::Set(id, _, None)` so the host clock stops.
        view.shared.external_dirty.store(false, Ordering::Release);
        view.update_due();
        return false;
    }
    if view.shared.hidden.load(Ordering::Acquire) {
        return false;
    }
    if view.shared.external_dirty.swap(false, Ordering::AcqRel) {
        view.dirty = true;
    }
    if !view.dirty && !view.animating() {
        return false;
    }
    let (width, height) = view.pixels;
    // Android: only into its window, configured for this size; a window the
    // device cannot present to (any more) is let go of, and the view waits
    // for the next one.
    #[cfg(target_os = "android")]
    {
        let mut shared = view.shared.frames();
        if shared.target.on_window() {
            shared
                .target
                .configure_window(&device.adapter, &device.device, width, height);
        }
        if !shared.target.on_window() {
            drop(shared);
            view.window = None;
            view.shared.windowed.store(false, Ordering::Release);
            return false;
        }
    }
    // A destination, the lock let go while the renderer encodes: the main
    // thread only collects frames done and shows them meanwhile.
    let (destination, target, target_format) = {
        let mut shared = view.shared.frames();
        let frames = &mut shared.target;
        let Some(target_format) = frames.surface_format(&device.device, format, width, height)
        else {
            return false;
        };
        let Some(destination) = frames.destination(&device.device, format, width, height) else {
            return false;
        };
        (destination, frames.view(destination).clone(), target_format)
    };
    let mut encoder = device
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("nsh GPU view"),
        });
    let mut events = Vec::new();
    let mut gpu_frame = GpuFrame::new(GpuFrameParts::new(
        &device.device,
        &device.queue,
        &target,
        target_format,
        (width, height),
        view.scale,
        view.made.elapsed(),
        &mut encoder,
        &mut events,
    ));
    let rendered = view.call("render", |r| r.render(&mut gpu_frame));
    let on_gpu_done = gpu_frame.take_on_gpu_done();
    if rendered.is_none() {
        // A half-encoded frame is not submitted: its events are not sent and
        // its callbacks do not run ([`GpuFrame::on_gpu_done`]).
        drop((encoder, target));
        view.shared.frames().target.abandon();
        if let Err(message) = caught(|| drop(on_gpu_done)) {
            log::error!("GPU views: dropping an `on_gpu_done` callback panicked: {message}");
        }
        return false;
    }
    let submit_scope = device
        .device
        .push_error_scope(wgpu::ErrorFilter::Validation);
    view.shared
        .frames()
        .target
        .submit(&device.queue, destination, encoder);
    if let Some(err) = pollster::block_on(submit_scope.pop()) {
        events.push(nsh_gpu::GpuEvent::new(
            "error",
            serde_json::json!({
                "command": "submitFrame",
                "message": err.to_string(),
            }),
        ));
    }
    // Shown from here once scheduled, not at the main thread's next tick.
    #[cfg(target_vendor = "apple")]
    let presented = view.presenter.as_ref().is_some_and(|presenter| {
        if !matches!(destination, crate::frames::Destination::Surface(_))
            || !crate::shader_surfaces::wait_until_scheduled(&device.queue)
        {
            return false;
        }
        let surface = {
            let mut frames = view.shared.frames();
            let surface = frames.target.present(destination);
            if surface.is_some() {
                frames.presentation = Presentation::Frame;
            }
            surface
        };
        let Some(surface) = surface else {
            return false;
        };
        presenter(Some(&surface));
        true
    });
    #[cfg(not(target_vendor = "apple"))]
    let presented = false;
    if let Some(guard) = &device.vulkan_guard {
        guard.note_frame_succeeded();
    }
    if !on_gpu_done.is_empty() {
        pending_gpu_done.fetch_add(1, Ordering::AcqRel);
        let pending = Arc::clone(pending_gpu_done);
        device.queue.on_submitted_work_done(move || {
            for cb in on_gpu_done {
                if let Err(message) = caught(cb) {
                    log::error!("GPU views: an `on_gpu_done` callback panicked: {message}");
                }
            }
            pending.fetch_sub(1, Ordering::AcqRel);
        });
    }
    for e in events {
        emit(e);
    }
    view.dirty = false;
    view.update_due();
    // Nothing for the main thread to show.
    !presented
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use nsh_core::geometry::{px, size};

    use super::*;

    /// Clears its frame to a color its prop `red` sets; counts its frames.
    struct Fill {
        red: f64,
        frames: Arc<std::sync::atomic::AtomicU32>,
    }

    impl GpuRenderer for Fill {
        fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
            if name == "red" {
                self.red = value.and_then(JsonValue::as_f64).unwrap_or(0.0);
            }
        }

        fn set_animated_number(&mut self, name: &str, value: f64) {
            if name == "red" {
                self.red = value;
            }
        }

        fn render(&mut self, frame: &mut GpuFrame<'_>) {
            self.frames.fetch_add(1, Ordering::Relaxed);
            let target = frame.target().clone();
            let red = self.red;
            {
                let _pass = frame
                    .encoder()
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: None,
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &target,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color {
                                    r: red,
                                    g: 0.0,
                                    b: 0.0,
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
            frame.emit("drawn", JsonValue::from(red));
        }
    }

    fn fill() -> (GpuSource, Arc<std::sync::atomic::AtomicU32>) {
        let frames = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = frames.clone();
        let source = nsh_gpu::renderer_source(move || Fill {
            red: 0.0,
            frames: counted.clone(),
        });
        (source, frames)
    }

    /// Ticks until a frame of view 1 comes back, or `false` when there is no GPU.
    fn wait_for_frame(views: &mut GpuViews) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            let mut new = false;
            views.tick(|id| new |= id == 1);
            if new {
                return true;
            }
            if views
                .worker
                .as_ref()
                .is_some_and(|w| matches!(*w.device.lock().unwrap(), Opened::Failed))
            {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("no GPU view frame within five seconds");
    }

    /// Apple: what [`GpuViews::present_on_render_thread`] buys. A layer (no
    /// window) shows the view's frames from the render thread in its own
    /// `CATransaction`. Per change: the main thread's tick right after it,
    /// and how long after the change the render thread's commit is done
    /// (to compare with the display link's lead on its `targetTimestamp`):
    /// `cargo test -p nsh-engine --features shader --lib bench_render_thread_present -- --ignored --nocapture`.
    #[cfg(target_vendor = "apple")]
    #[test]
    #[ignore = "measurement"]
    fn bench_render_thread_present() {
        use objc2_quartz_core::{CALayer, CATransaction};

        struct Layer(objc2::rc::Retained<CALayer>);
        // SAFETY: a layer's properties may be set from any thread inside an
        // explicit transaction; only the render thread uses it here.
        unsafe impl Send for Layer {}
        unsafe impl Sync for Layer {}

        let mut views = GpuViews::new(PixelFormat::Rgba);
        let (source, _) = fill();
        views.set(1, Some(source));
        views.show_on_surfaces(1, true);
        views.set_size(1, size(px(400.0), px(300.0)), 2.0);
        if !wait_for_frame(&mut views) {
            eprintln!("no GPU: skipped");
            return;
        }
        let layer = Arc::new(Layer(CALayer::new()));
        // When each commit was done, and how long it took.
        let commits: Arc<Mutex<Vec<(Instant, Duration)>>> = Arc::default();
        let present = {
            let layer = layer.clone();
            let commits = commits.clone();
            move |surface: Option<&objc2_io_surface::IOSurfaceRef>| {
                let start = Instant::now();
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                let contents = surface.map(|s| {
                    let ptr = s as *const objc2_io_surface::IOSurfaceRef
                        as *mut objc2::runtime::AnyObject;
                    // SAFETY: an IOSurfaceRef is an object (toll-free bridged).
                    unsafe { objc2::rc::Retained::retain(ptr) }.expect("surface")
                });
                // SAFETY: an IOSurface is a valid `contents` object.
                unsafe { layer.0.setContents(contents.as_deref()) };
                CATransaction::commit();
                let done = Instant::now();
                commits.lock().unwrap().push((done, done - start));
            }
        };
        views.present_on_render_thread(1, Some(Box::new(present)));
        views.tick(|_| {});
        std::thread::sleep(Duration::from_millis(50));
        views.tick(|_| {});
        let spin = |d: Duration| {
            let start = Instant::now();
            while start.elapsed() < d {
                std::hint::spin_loop();
            }
        };
        for kind in ["resize", "animated"] {
            let (mut ticks, mut latencies, mut commit_costs, mut reported) =
                (Vec::new(), Vec::new(), Vec::new(), 0);
            for i in 0..400 {
                commits.lock().unwrap().clear();
                let changed = Instant::now();
                if kind == "resize" {
                    let side = 400.0 + (i % 50) as f32;
                    views.set_size(1, size(px(side), px(300.0)), 2.0);
                } else {
                    views.set_animated(1, "red", AnimatedPropValue::Number(f64::from(i % 2)));
                }
                let start = Instant::now();
                let mut new = false;
                views.tick(|id| new |= id == 1);
                ticks.push(start.elapsed());
                // The rest of a 120 Hz display frame (busy: the main
                // thread's other work), then the next tick.
                spin(Duration::from_micros(500));
                std::thread::sleep(Duration::from_millis(7));
                views.tick(|id| new |= id == 1);
                reported += usize::from(new);
                if let Some(&(done, cost)) = commits.lock().unwrap().first() {
                    latencies.push(done - changed);
                    commit_costs.push(cost);
                }
            }
            ticks.sort();
            latencies.sort();
            commit_costs.sort();
            let n = latencies.len();
            if n == 0 {
                eprintln!("no frame presented from the render thread: skipped");
                return;
            }
            let pct = |v: &Vec<Duration>, p: usize| v[(v.len() * p / 100).min(v.len() - 1)];
            let within = |ms: f64| {
                latencies
                    .iter()
                    .filter(|l| l.as_secs_f64() * 1e3 <= ms)
                    .count()
            };
            eprintln!(
                "BENCH present {kind}: tick p50 {:?} p95 {:?} max {:?}; presented {n}/400, reported to main {reported}; change->commit p50 {:?} p95 {:?} max {:?}; commit p50 {:?} p95 {:?}; within 1/2/4/8 ms {}/{}/{}/{}",
                pct(&ticks, 50),
                pct(&ticks, 95),
                ticks[399],
                pct(&latencies, 50),
                pct(&latencies, 95),
                latencies[n - 1],
                pct(&commit_costs, 50),
                pct(&commit_costs, 95),
                within(1.0),
                within(2.0),
                within(4.0),
                within(8.0),
            );
        }
        // Clearing goes through the render thread too.
        commits.lock().unwrap().clear();
        views.set_size(1, size(px(0.0), px(0.0)), 2.0);
        views.tick(|_| {});
        std::thread::sleep(Duration::from_millis(50));
        let mut new = false;
        views.tick(|id| new |= id == 1);
        assert!(!new, "a cleared frame is not reported to the main thread");
        assert_eq!(
            commits.lock().unwrap().len(),
            1,
            "cleared from the render thread"
        );
        // SAFETY: read only.
        assert!(unsafe { layer.0.contents() }.is_none());
    }

    #[test]
    fn media_surface_fits_mirrors_and_clears_when_the_track_changes() {
        const RED: [u8; 4] = [255, 0, 0, 255];
        const BLUE: [u8; 4] = [0, 0, 255, 255];
        let source = nsh_gpu::renderer_source(|| {
            nsh_gpu::media_renderer(|track, _| {
                let row = match track {
                    "left" => [RED, RED, BLUE, BLUE],
                    "right" => [BLUE, BLUE, RED, RED],
                    _ => unreachable!(),
                };
                move || {
                    Some(nsh_gpu::MediaFrame::new(
                        4,
                        2,
                        1,
                        row.as_flattened().repeat(2),
                    ))
                }
            })
        });
        let mut views = GpuViews::new(PixelFormat::Rgba);
        views.set(1, Some(source));
        views.set_props(1, &[("trackId".into(), Some("left".into()))]);
        views.set_size(1, size(px(4.0), px(4.0)), 1.0);
        if !wait_for_frame(&mut views) {
            return;
        }
        let pixel = |views: &GpuViews, x: usize, y: usize| {
            views
                .with_frame(1, |f| {
                    let offset = y * f.stride as usize + x * 4;
                    <[u8; 4]>::try_from(&f.pixels[offset..offset + 4]).unwrap()
                })
                .unwrap()
        };
        assert_eq!(pixel(&views, 0, 0), [0; 4]);
        assert_eq!(pixel(&views, 0, 1), RED);
        assert_eq!(pixel(&views, 3, 1), BLUE);
        views.set_props(
            1,
            &[
                ("fit".into(), Some("cover".into())),
                ("mirror".into(), Some(true.into())),
            ],
        );
        assert!(wait_for_frame(&mut views));
        assert_eq!(pixel(&views, 0, 0), BLUE);
        assert_eq!(pixel(&views, 3, 3), RED);
        views.set_props(1, &[("trackId".into(), Some("right".into()))]);
        assert!(wait_for_frame(&mut views));
        assert_eq!(pixel(&views, 0, 0), RED);
        views.set_props(1, &[("trackId".into(), None)]);
        assert!(wait_for_frame(&mut views));
        assert_eq!(pixel(&views, 0, 0), [0; 4]);
    }

    #[test]
    fn views_prepare_with_the_original_adapter_and_instance() {
        struct Probe(Arc<Device>, Arc<AtomicUsize>);

        impl GpuRenderer for Probe {
            fn prepare(&mut self, cx: &GpuContext<'_>) {
                assert!(std::ptr::eq(cx.device(), &self.0.device));
                assert!(std::ptr::eq(cx.queue(), &self.0.queue));
                assert!(std::ptr::eq(cx.adapter().unwrap(), &self.0.adapter));
                assert!(std::ptr::eq(cx.instance().unwrap(), &self.0.instance));
                self.1.fetch_add(1, Ordering::Relaxed);
            }

            fn render(&mut self, _: &mut GpuFrame<'_>) {}
        }

        let Some(device) = open_device(None).map(Arc::new) else {
            eprintln!("Skipping GPU handle checks: no GPU available");
            return;
        };
        let bare = GpuContext::new(&device.device, &device.queue);
        assert!(bare.adapter().is_none());
        assert!(bare.instance().is_none());

        let prepared = Arc::new(AtomicUsize::new(0));
        let source = nsh_gpu::renderer_source({
            let device = device.clone();
            let prepared = prepared.clone();
            move || Probe(device.clone(), prepared.clone())
        });
        let mut views = FxHashMap::default();
        let wake = Default::default();
        for id in [1, 2] {
            let command = Command::Set(id, View::default().shared, Some(source.clone()));
            apply(&mut views, Some(&device), command, &wake);
        }
        assert_eq!(prepared.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_view_renders_its_props_on_the_render_thread() {
        let mut views = GpuViews::new(PixelFormat::Rgba);
        let (source, frames) = fill();
        views.set(1, Some(source));
        views.set_props(1, &[("red".into(), Some(JsonValue::from(1.0)))]);
        views.set_size(1, size(px(2.0), px(2.0)), 1.0);
        if !wait_for_frame(&mut views) {
            return; // No GPU here.
        }
        let pixels = |views: &GpuViews| {
            views
                .with_frame(1, |f| f.rows().flatten().copied().collect::<Vec<_>>())
                .unwrap()
        };
        let first = pixels(&views);
        assert_eq!(&first[..4], &[255, 0, 0, 255]);
        assert_eq!(first.len(), 2 * 2 * 4);
        let events = views.take_events();
        assert!(
            events
                .iter()
                .any(|(id, name, _)| *id == 1 && &**name == "drawn")
        );
        // Nothing changed: no frame is due, and none is rendered.
        while views.wants_frame() {
            views.tick(|_| {});
            std::thread::sleep(Duration::from_millis(2));
        }
        let drawn = frames.load(Ordering::Relaxed);
        views.tick(|_| {});
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(frames.load(Ordering::Relaxed), drawn);
        // An animated prop renders again.
        views.set_animated(1, "red", AnimatedPropValue::Number(0.0));
        assert!(views.wants_frame());
        assert!(wait_for_frame(&mut views), "a frame");
        assert_eq!(&pixels(&views)[..4], &[0, 0, 0, 255]);
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_zero_sized_gpu_view_retires_its_surface() {
        let mut views = GpuViews::new(PixelFormat::Rgba);
        let (source, _) = fill();
        views.set(1, Some(source));
        views.show_on_surfaces(1, true);
        for hidden in [false, true] {
            views.set_size(1, size(px(2.0), px(2.0)), 1.0);
            if !wait_for_frame(&mut views) {
                eprintln!("no GPU: skipped");
                return;
            }
            assert_eq!(
                views.with_surface(1, |s| (s.width(), s.height())),
                Some((2, 2))
            );

            views.set_hidden(1, hidden);
            views.set_size(1, size(px(0.0), px(0.0)), 1.0);
            assert!(views.wants_frame(), "the platform must tick to clear");
            assert!(wait_for_frame(&mut views), "the platform must be notified");
            assert!(views.with_surface(1, |_| ()).is_none());
            assert!(!views.wants_frame(), "the clear was delivered");
        }
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_gpu_view_collapsing_during_resize_clears_the_displayed_frame() {
        let mut views = GpuViews::new(PixelFormat::Rgba);
        let (source, _) = fill();
        views.set(1, Some(source));
        views.show_on_surfaces(1, true);
        views.set_size(1, size(px(2.0), px(2.0)), 1.0);
        if !wait_for_frame(&mut views) {
            eprintln!("no GPU: skipped");
            return;
        }
        assert_eq!(views.with_surface(1, |s| s.width()), Some(2));

        views.set_size(1, size(px(4.0), px(4.0)), 1.0);
        views.tick(|_| {});
        let start = Instant::now();
        while !views.views[&1].shared.frames().target.pending() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "a resized frame was not submitted"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            views.with_surface(1, |s| (s.width(), s.height())),
            Some((2, 2)),
            "the previous size's surface stays shown while the resized frame is pending"
        );

        views.set_size(1, size(px(0.0), px(0.0)), 1.0);
        assert!(
            views.wants_frame(),
            "the platform must tick to clear the old frame"
        );
        assert!(wait_for_frame(&mut views), "the platform must be notified");
        assert!(views.with_surface(1, |_| ()).is_none());
        assert!(!views.wants_frame(), "the clear was delivered");
    }

    /// A view out of sight with a frame due asks no frame of its own, but
    /// says it waits for sight, so a backend that hears of no view coming
    /// back keeps asking; one in sight wants its frame. No render thread
    /// runs: the views' state alone decides.
    #[test]
    fn a_view_out_of_sight_waits_for_sight() {
        let mut views = GpuViews::new(PixelFormat::Rgba);
        let view = View {
            pixels: (2, 2),
            scale: 1.0,
            ..View::default()
        };
        view.shared.due.store(true, Ordering::Release);
        #[cfg(target_os = "android")]
        view.shared.windowed.store(true, Ordering::Release);
        views.views.insert(1, view);
        assert!(views.wants_frame() && !views.due_out_of_sight());
        views.set_hidden(1, true);
        assert!(!views.wants_frame(), "out of sight: no frame");
        assert!(views.due_out_of_sight(), "it renders once it shows");
        views.set_hidden(1, false);
        assert!(views.wants_frame() && !views.due_out_of_sight());
        // Nothing due: it waits for nothing.
        views.views[&1].shared.due.store(false, Ordering::Release);
        views.set_hidden(1, true);
        assert!(!views.wants_frame() && !views.due_out_of_sight());
    }

    /// The main thread never waits for the render thread: while that holds a
    /// view's frames (on Android, waiting for the window's next buffer), the
    /// view still wants frames, without its frames being read.
    #[test]
    fn the_main_thread_does_not_wait_for_frames_held_by_the_render_thread() {
        let mut views = GpuViews::new(PixelFormat::Rgba);
        let view = View {
            pixels: (2, 2),
            scale: 1.0,
            ..View::default()
        };
        let shared = view.shared.clone();
        views.views.insert(1, view);
        let held = shared.frames();
        assert!(views.wants_frame(), "a frame may be on its way");
        drop(held);
        assert!(!views.wants_frame(), "nothing due once let go");
    }

    /// Where a [`Faulty`] renderer panics.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Fault {
        Make,
        Prepare,
        SetProp,
        AnimatedNumber,
        AnimatedColor,
        Animating,
        Render,
        Drop,
        GpuDone,
    }

    /// Draws as [`Fill`] until its callback `fault` panics.
    struct Faulty {
        fault: Fault,
        fill: Fill,
        waker: Arc<Mutex<Option<GpuWaker>>>,
    }

    impl Faulty {
        fn reach(&self, at: Fault) {
            assert!(self.fault != at, "a renderer's fault in {at:?}");
        }
    }

    impl GpuRenderer for Faulty {
        fn prepare(&mut self, cx: &GpuContext<'_>) {
            *self.waker.lock().unwrap() = Some(cx.waker());
            self.reach(Fault::Prepare);
        }

        fn set_prop(&mut self, _: &str, _: Option<&JsonValue>) {
            self.reach(Fault::SetProp);
        }

        fn set_animated_number(&mut self, _: &str, _: f64) {
            self.reach(Fault::AnimatedNumber);
        }

        fn set_animated_color(&mut self, _: &str, _: Rgba) {
            self.reach(Fault::AnimatedColor);
        }

        fn animating(&self) -> bool {
            self.reach(Fault::Animating);
            false
        }

        fn render(&mut self, frame: &mut GpuFrame<'_>) {
            if self.fault == Fault::GpuDone {
                frame.on_gpu_done(|| panic!("a renderer's fault in on_gpu_done"));
            }
            self.fill.render(frame);
            self.reach(Fault::Render);
        }
    }

    impl Drop for Faulty {
        fn drop(&mut self) {
            if !std::thread::panicking() {
                self.reach(Fault::Drop);
            }
        }
    }

    /// Ticks until no view wants a frame, as a backend's frame clock does.
    fn settle(views: &mut GpuViews, what: impl std::fmt::Debug) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while views.wants_frame() {
            assert!(Instant::now() < deadline, "{what:?}: the clock never stops");
            views.tick(|_| {});
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_panicking_renderer_stops_alone() {
        for fault in [
            Fault::Make,
            Fault::Prepare,
            Fault::SetProp,
            Fault::AnimatedNumber,
            Fault::AnimatedColor,
            Fault::Animating,
            Fault::Render,
            Fault::Drop,
            Fault::GpuDone,
        ] {
            let mut views = GpuViews::new(PixelFormat::Rgba);
            // View 1 draws beside the faulty view 2.
            let (source, _) = fill();
            views.set(1, Some(source));
            views.set_size(1, size(px(2.0), px(2.0)), 1.0);
            if !wait_for_frame(&mut views) {
                eprintln!("no GPU: skipped");
                return;
            }
            let waker = Arc::new(Mutex::new(None));
            let frames = Arc::new(std::sync::atomic::AtomicU32::new(0));
            let source = nsh_gpu::renderer_source({
                let (waker, frames) = (waker.clone(), frames.clone());
                move || {
                    assert!(fault != Fault::Make, "a renderer's fault in its factory");
                    Faulty {
                        fault,
                        fill: Fill {
                            red: 0.0,
                            frames: frames.clone(),
                        },
                        waker: waker.clone(),
                    }
                }
            });
            let red = [("red".into(), Some(JsonValue::from(1.0)))];
            views.set(2, Some(source));
            views.set_size(2, size(px(2.0), px(2.0)), 1.0);
            views.set_props(2, &red);
            views.set_animated(2, "red", AnimatedPropValue::Number(1.0));
            views.set_animated(2, "red", AnimatedPropValue::Color(0xffff0000));
            settle(&mut views, fault);

            // It is not called again, whatever changes or wakes it.
            let drawn = frames.load(Ordering::Relaxed);
            let alive = matches!(fault, Fault::Drop | Fault::GpuDone);
            assert_eq!(
                drawn > 0,
                alive || matches!(fault, Fault::Render | Fault::Animating),
                "{fault:?}"
            );
            if !alive {
                if let Some(waker) = waker.lock().unwrap().clone() {
                    waker.wake();
                }
                assert!(!views.wants_frame(), "{fault:?}: its waker still wakes");
                views.set_props(2, &red);
                settle(&mut views, fault);
                assert_eq!(frames.load(Ordering::Relaxed), drawn, "{fault:?}");
            }

            // The other view still draws.
            views.set_props(1, &red);
            assert!(wait_for_frame(&mut views));
            views
                .with_frame(1, |f| assert_eq!(f.pixels[..4], [255, 0, 0, 255]))
                .unwrap();

            // So does the view itself with another renderer, and without area
            // it lets its last frame go.
            let (source, frames) = fill();
            views.set(2, Some(source));
            settle(&mut views, fault);
            assert!(frames.load(Ordering::Relaxed) > 0, "{fault:?}");
            views.set_size(2, size(px(0.0), px(0.0)), 1.0);
            settle(&mut views, fault);
            views.remove(2);
            settle(&mut views, fault);
        }
    }

    /// A view collapsed in the same batch as its renderer's panic is still
    /// cleared, which the frame clock waits for.
    #[test]
    fn a_view_collapsing_as_its_renderer_panics_is_cleared() {
        let mut views = GpuViews::new(PixelFormat::Rgba);
        let source = nsh_gpu::renderer_source(|| Faulty {
            fault: Fault::SetProp,
            fill: Fill {
                red: 0.0,
                frames: Arc::default(),
            },
            waker: Arc::default(),
        });
        views.set(1, Some(source));
        views.set_size(1, size(px(2.0), px(2.0)), 1.0);
        if !wait_for_frame(&mut views) {
            eprintln!("no GPU: skipped");
            return;
        }
        views.set_size(1, size(px(0.0), px(0.0)), 1.0);
        views.set_props(1, &[("red".into(), None)]);
        settle(&mut views, "collapsed");
        assert_eq!(views.with_frame(1, |f| f.width), Some(0));
    }

    /// Without its render thread (it panicked, or never started) no view can
    /// draw: the frame clocks stop asking.
    #[test]
    fn views_without_a_render_thread_want_no_frame() {
        let ended = std::thread::spawn(|| {});
        while !ended.is_finished() {
            std::thread::yield_now();
        }
        for thread in [Some(ended), None] {
            let mut views = GpuViews::new(PixelFormat::Rgba);
            views.worker = Some(Worker {
                tx: mpsc::channel().0,
                thread,
                device: Arc::default(),
            });
            let (source, _) = fill();
            views.set(1, Some(source));
            views.set_size(1, size(px(2.0), px(2.0)), 1.0);
            #[cfg(target_os = "android")]
            views.views[&1]
                .shared
                .windowed
                .store(true, Ordering::Release);
            assert!(!views.wants_frame());
            views.set_hidden(1, true);
            assert!(!views.due_out_of_sight());
        }
    }

    #[test]
    fn animated_colors_are_argb() {
        let c = argb_color(0x80ff0000);
        assert_eq!((c.r, c.g, c.b), (1.0, 0.0, 0.0));
        assert!((c.a - 128.0 / 255.0).abs() < 1e-6);
    }

    #[test]
    fn animated_prop_names_are_made_once() {
        let mut names = Names::default();
        let red = names.get("red");
        assert!(
            Arc::ptr_eq(&red, &names.get("red")),
            "the same name is shared"
        );
        let green = names.get("green");
        assert_eq!(&*green, "green");
        assert!(!Arc::ptr_eq(&red, &green));
        assert_eq!(names.0.len(), 2);
        // Made-up names do not pile up: a full table starts over.
        for i in 0..Names::MAX {
            names.get(&format!("p{i}"));
        }
        assert!(names.0.len() <= Names::MAX);
        assert!(
            !names.0.iter().any(|n| Arc::ptr_eq(n, &red)),
            "red was let go"
        );
        assert_eq!(&*names.get("red"), "red");
    }

    #[test]
    fn a_view_shares_its_animated_prop_names() {
        let mut views = GpuViews::new(PixelFormat::Rgba);
        views.set(1, None);
        views.set_animated(1, "red", AnimatedPropValue::Number(0.5));
        views.set_animated(1, "red", AnimatedPropValue::Number(0.6));
        views.set_animated(1, "green", AnimatedPropValue::Color(0xff00ff00));
        assert_eq!(views.views[&1].names.0.len(), 2);
        let red = views.views[&1].names.0[0].clone();
        views.set_animated(1, "red", AnimatedPropValue::Number(0.7));
        assert!(Arc::ptr_eq(&red, &views.views[&1].names.0[0]));
        // A view that is not there makes no name.
        views.set_animated(2, "red", AnimatedPropValue::Number(0.5));
        assert!(!views.has(2));
        views.remove(1);
        assert!(!views.has(1));
    }

    /// An animated prop's name per change, made each time (before) and
    /// made once per view (after): `cargo test --release -p nsh-engine
    /// --features shader --lib bench_animated_prop_names -- --ignored
    /// --nocapture`.
    #[test]
    #[ignore = "benchmark"]
    fn bench_animated_prop_names() {
        use std::hint::black_box;
        const CHANGES: usize = 1_000_000;
        let props = ["progress", "hue", "zoom"];
        let start = Instant::now();
        for i in 0..CHANGES {
            let name: Arc<str> = black_box(props[i % props.len()]).into();
            black_box(name);
        }
        let before = start.elapsed();
        let mut names = Names::default();
        let start = Instant::now();
        for i in 0..CHANGES {
            black_box(names.get(black_box(props[i % props.len()])));
        }
        let after = start.elapsed();
        let each = |d: Duration| d.as_secs_f64() * 1e9 / CHANGES as f64;
        eprintln!(
            "animated prop names, {CHANGES} changes: before {:.1} ns, after {:.1} ns a change",
            each(before),
            each(after)
        );
    }

    #[test]
    fn frames_are_at_most_max_side_pixels() {
        let ((w, h), scale) = pixels(size(px(8192.0), px(100.0)), 2.0);
        assert_eq!((w, h), (MAX_SIDE, 50));
        assert!((scale - 0.5).abs() < 1e-6);
        assert_eq!(pixels(size(px(0.0), px(10.0)), 2.0).0, (0, 0));
    }

    /// Renderer with `animating() == false` that hands out its [`GpuWaker`]
    /// and records both render counts and [`GpuFrame::on_gpu_done`] calls.
    struct Wakeable {
        waker_slot: Arc<Mutex<Option<GpuWaker>>>,
        frames: Arc<std::sync::atomic::AtomicU32>,
        gpu_done: Arc<std::sync::atomic::AtomicU32>,
    }

    impl GpuRenderer for Wakeable {
        fn prepare(&mut self, cx: &GpuContext<'_>) {
            *self
                .waker_slot
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(cx.waker());
        }

        fn render(&mut self, frame: &mut GpuFrame<'_>) {
            self.frames.fetch_add(1, Ordering::Relaxed);
            let gpu_done = Arc::clone(&self.gpu_done);
            frame.on_gpu_done(move || {
                gpu_done.fetch_add(1, Ordering::Release);
            });
            let target = frame.target().clone();
            let _pass = frame
                .encoder()
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLUE),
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

    struct WakeableHandles {
        source: GpuSource,
        waker: Arc<Mutex<Option<GpuWaker>>>,
        frames: Arc<std::sync::atomic::AtomicU32>,
        gpu_done: Arc<std::sync::atomic::AtomicU32>,
    }

    fn wakeable() -> WakeableHandles {
        let waker = Arc::new(Mutex::new(None));
        let frames = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let gpu_done = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let ws = Arc::clone(&waker);
        let fr = Arc::clone(&frames);
        let done = Arc::clone(&gpu_done);
        let source = nsh_gpu::renderer_source(move || Wakeable {
            waker_slot: Arc::clone(&ws),
            frames: Arc::clone(&fr),
            gpu_done: Arc::clone(&done),
        });
        WakeableHandles {
            source,
            waker,
            frames,
            gpu_done,
        }
    }

    #[test]
    fn waker_renders_one_frame_and_runs_on_gpu_done_without_main_poll() {
        let mut views = GpuViews::new(PixelFormat::Rgba);
        let wakes = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let w_cb = Arc::clone(&wakes);
        views.on_ready(move || {
            w_cb.fetch_add(1, Ordering::Relaxed);
        });
        let WakeableHandles {
            source,
            waker: waker_slot,
            frames,
            gpu_done,
        } = wakeable();
        views.set(1, Some(source));
        views.set_size(1, size(px(2.0), px(2.0)), 1.0);
        if !wait_for_frame(&mut views) {
            return; // No GPU here.
        }
        // Drain until idle.
        while views.wants_frame() {
            views.tick(|_| {});
            std::thread::sleep(Duration::from_millis(2));
        }
        let waker = waker_slot
            .lock()
            .unwrap()
            .clone()
            .expect("prepare received a GpuWaker");

        let frames_before = frames.load(Ordering::Relaxed);
        let wakes_before = wakes.load(Ordering::Relaxed);
        assert!(!views.wants_frame());

        // Multiple external wakes before a render coalesce into one host wake-up.
        let external = waker.clone();
        std::thread::spawn(move || {
            external.wake();
            external.wake();
            external.wake();
        })
        .join()
        .unwrap();
        assert_eq!(wakes.load(Ordering::Relaxed), wakes_before + 1);
        assert!(views.wants_frame());
        assert!(wait_for_frame(&mut views), "woken frame rendered");
        while views.wants_frame() {
            views.tick(|_| {});
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(frames.load(Ordering::Relaxed), frames_before + 1);

        // Even with NO further main-thread tick(), the render thread polls
        // until `on_gpu_done` fires.
        let start = Instant::now();
        while gpu_done.load(Ordering::Acquire) < frames_before + 1 {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "on_gpu_done callback did not fire while main thread was idle"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(gpu_done.load(Ordering::Acquire), frames_before + 1);

        // Waking while hidden notifies the host (needed by backends like
        // Android that poll while `due_out_of_sight()`) and defers rendering
        // until the view is shown again.
        views.set_hidden(1, true);
        let wakes_hidden = wakes.load(Ordering::Relaxed);
        waker.wake();
        assert_eq!(wakes.load(Ordering::Relaxed), wakes_hidden + 1);
        assert!(!views.wants_frame());
        assert!(views.due_out_of_sight());
        views.tick(|_| {});
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(frames.load(Ordering::Relaxed), frames_before + 1);

        views.set_hidden(1, false);
        assert!(views.wants_frame());
        assert!(
            wait_for_frame(&mut views),
            "deferred frame renders once shown"
        );
        while views.wants_frame() {
            views.tick(|_| {});
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(frames.load(Ordering::Relaxed), frames_before + 2);

        // Replacing the renderer invalidates the old waker immediately.
        let WakeableHandles {
            source: source2,
            waker: waker_slot2,
            ..
        } = wakeable();
        views.set(1, Some(source2));
        assert!(wait_for_frame(&mut views), "replacement renderer drew");
        while views.wants_frame() {
            views.tick(|_| {});
            std::thread::sleep(Duration::from_millis(2));
        }
        let wakes_after_replace = wakes.load(Ordering::Relaxed);
        waker.wake();
        assert_eq!(wakes.load(Ordering::Relaxed), wakes_after_replace);
        assert!(!views.wants_frame());

        // Removing the view invalidates the active waker too.
        let waker2 = waker_slot2
            .lock()
            .unwrap()
            .clone()
            .expect("replacement renderer received a GpuWaker");
        let wakes_after_remove = wakes.load(Ordering::Relaxed);
        views.remove(1);
        waker2.wake();
        assert_eq!(wakes.load(Ordering::Relaxed), wakes_after_remove);
        assert!(!views.wants_frame());
    }

    #[test]
    fn concurrent_external_wakes_never_lose_a_frame() {
        let mut views = GpuViews::new(PixelFormat::Rgba);
        let WakeableHandles {
            source,
            waker: waker_slot,
            frames,
            ..
        } = wakeable();
        views.set(1, Some(source));
        views.set_size(1, size(px(2.0), px(2.0)), 1.0);
        if !wait_for_frame(&mut views) {
            return; // No GPU here.
        }
        while views.wants_frame() {
            views.tick(|_| {});
            std::thread::sleep(Duration::from_millis(1));
        }
        let waker = waker_slot
            .lock()
            .unwrap()
            .clone()
            .expect("prepare received a GpuWaker");

        // Hammer `waker.wake()` concurrently with ticks, then verify that a
        // final wake after the producer settles is never lost (M1 race).
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let w_bg = waker.clone();
        let handle = std::thread::spawn(move || {
            for _ in 0..200 {
                if stop_bg.load(Ordering::Relaxed) {
                    break;
                }
                w_bg.wake();
                std::thread::sleep(Duration::from_micros(200));
            }
        });
        let t0 = Instant::now();
        while !handle.is_finished() && t0.elapsed() < Duration::from_secs(3) {
            if views.wants_frame() {
                views.tick(|_| {});
            }
            std::thread::sleep(Duration::from_micros(300));
        }
        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();

        while views.wants_frame() {
            views.tick(|_| {});
            std::thread::sleep(Duration::from_millis(1));
        }
        let settled = frames.load(Ordering::Relaxed);
        waker.wake();
        assert!(views.wants_frame(), "final wake must not be lost");
        assert!(wait_for_frame(&mut views));
        assert!(frames.load(Ordering::Relaxed) > settled);
    }

    #[test]
    fn ticking_gated_dekker_handshake_never_drops_concurrent_wakes() {
        let mut views = GpuViews::new(PixelFormat::Rgba);
        let ticking = Arc::new(AtomicBool::new(false));
        let woken = Arc::new(AtomicBool::new(false));
        let t_cb = Arc::clone(&ticking);
        let w_cb = Arc::clone(&woken);
        views.on_ready(move || {
            if !t_cb.load(Ordering::SeqCst) {
                w_cb.store(true, Ordering::SeqCst);
            }
        });
        let WakeableHandles {
            source,
            waker: waker_slot,
            frames,
            ..
        } = wakeable();
        views.set(1, Some(source));
        views.set_size(1, size(px(2.0), px(2.0)), 1.0);
        if !wait_for_frame(&mut views) {
            return; // No GPU here.
        }
        while views.wants_frame() {
            views.tick(|_| {});
            std::thread::sleep(Duration::from_millis(1));
        }
        let waker = waker_slot
            .lock()
            .unwrap()
            .clone()
            .expect("prepare received a GpuWaker");

        // Simulate a host whose display link gates `on_ready` via `ticking`
        // and uses the Dekker trailing re-check when stopping, while a
        // producer thread fires bursts of wakes across start/stop boundaries.
        let target_bursts = 30u32;
        let last_seq = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let producer_seq = Arc::clone(&last_seq);
        let w_prod = waker.clone();
        let producer = std::thread::spawn(move || {
            for seq in 1..=target_bursts {
                producer_seq.store(seq, Ordering::SeqCst);
                w_prod.wake();
                std::thread::sleep(Duration::from_millis(2));
            }
        });

        let mut observed_after_done = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if woken.swap(false, Ordering::SeqCst) {
                ticking.store(true, Ordering::SeqCst);
                loop {
                    views.tick(|_| {});
                    if !views.wants_frame() {
                        ticking.store(false, Ordering::SeqCst);
                        if views.wants_frame() {
                            ticking.store(true, Ordering::SeqCst);
                            continue;
                        }
                        break;
                    }
                    std::thread::sleep(Duration::from_micros(500));
                }
            }
            if producer.is_finished()
                && last_seq.load(Ordering::SeqCst) == target_bursts
                && !views.wants_frame()
                && !woken.load(Ordering::SeqCst)
            {
                observed_after_done = true;
                break;
            }
            std::thread::sleep(Duration::from_micros(300));
        }
        producer.join().unwrap();
        assert!(
            observed_after_done,
            "a wake was lost across the ticking gate"
        );
        assert!(frames.load(Ordering::Relaxed) >= 2);

        // Clearing the renderer (`Set(id, None)`) must settle to idle even if
        // `external_dirty` was set concurrently (B3 regression check).
        views.set(1, None);
        waker.wake();
        let settle = Instant::now() + Duration::from_secs(2);
        while views.wants_frame() && Instant::now() < settle {
            views.tick(|_| {});
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            !views.wants_frame(),
            "cleared renderer must not spin display link"
        );
    }

    #[test]
    fn on_gpu_done_keeps_polling_past_long_submissions_until_done_or_device_lost() {
        // 1. Long submission completing after 120 poll timeouts (well past the
        // old 64-poll / ~2 s cutoff): must keep polling until `pending` hits 0,
        // then block cleanly on `rx.recv()` until the next command arrives.
        let (tx, rx) = mpsc::channel();
        let pending = Arc::new(AtomicUsize::new(1));
        let lost = Arc::new(AtomicBool::new(false));
        let polls = Arc::new(AtomicUsize::new(0));

        let p_bg = Arc::clone(&pending);
        let l_bg = Arc::clone(&lost);
        let polls_bg = Arc::clone(&polls);
        let worker = std::thread::spawn(move || {
            let mut backoff = 1;
            recv_next_command(&rx, &p_bg, Some(&l_bg), &mut backoff, 1, None, || {
                let n = polls_bg.fetch_add(1, Ordering::AcqRel) + 1;
                if n == 120 {
                    p_bg.fetch_sub(1, Ordering::AcqRel);
                }
            })
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        while pending.load(Ordering::Acquire) > 0 {
            assert!(
                Instant::now() < deadline,
                "polling stopped prematurely before 120th poll"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(polls.load(Ordering::Acquire), 120);
        // Once drained, no further polls should happen while idle.
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(polls.load(Ordering::Acquire), 120);
        tx.send(Command::Frame).unwrap();
        assert!(matches!(worker.join().unwrap(), Ok(Command::Frame)));

        // 2. Device lost while a callback is still pending: polling stops
        // immediately instead of spinning forever.
        let (tx2, rx2) = mpsc::channel();
        let pending2 = Arc::new(AtomicUsize::new(1));
        let lost2 = Arc::new(AtomicBool::new(false));
        let polls2 = Arc::new(AtomicUsize::new(0));
        let p2 = Arc::clone(&pending2);
        let l2 = Arc::clone(&lost2);
        let polls2_bg = Arc::clone(&polls2);
        let worker2 = std::thread::spawn(move || {
            let mut backoff = 1;
            recv_next_command(&rx2, &p2, Some(&l2), &mut backoff, 1, None, || {
                let n = polls2_bg.fetch_add(1, Ordering::AcqRel) + 1;
                if n == 5 {
                    l2.store(true, Ordering::Release);
                }
            })
        });
        let deadline2 = Instant::now() + Duration::from_secs(5);
        while !lost2.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline2);
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(polls2.load(Ordering::Acquire), 5);
        drop(tx2);
        assert!(matches!(
            worker2.join().unwrap(),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    /// Has the device it is prepared with keep a value, which goes once every
    /// handle of that device did.
    struct Marked(Option<Arc<()>>, Fill);

    impl GpuRenderer for Marked {
        fn prepare(&mut self, cx: &GpuContext<'_>) {
            if let Some(mark) = self.0.take() {
                cx.device().on_uncaptured_error(Arc::new(move |e| {
                    let _ = &mark;
                    panic!("{e}");
                }));
            }
        }

        fn render(&mut self, frame: &mut GpuFrame<'_>) {
            self.1.render(frame);
        }
    }

    /// Mounts view 1 and waits for its frame: what is left of its device's
    /// mark, or `None` when there is no GPU.
    fn mount_marked(views: &mut GpuViews) -> Option<Weak<()>> {
        let mark = Arc::new(());
        let marked = Arc::downgrade(&mark);
        let mark = Mutex::new(Some(mark));
        let source = nsh_gpu::renderer_source(move || {
            let fill = Fill {
                red: 0.0,
                frames: Arc::default(),
            };
            Marked(mark.lock().unwrap().take(), fill)
        });
        views.set(1, Some(source));
        views.set_size(1, size(px(8.0), px(8.0)), 1.0);
        wait_for_frame(views).then_some(marked)
    }

    #[test]
    fn the_device_closes_without_views_and_opens_for_the_next() {
        let mut views = GpuViews::new(PixelFormat::Rgba);
        views.idle_device = Duration::from_millis(50);
        let Some(first) = mount_marked(&mut views) else {
            eprintln!("no GPU: skipped");
            return;
        };
        // A view with nothing new to show still needs its device.
        std::thread::sleep(Duration::from_millis(200));
        assert!(first.strong_count() > 0, "closed under a mounted view");

        views.remove(1);
        let deadline = Instant::now() + Duration::from_secs(5);
        while first.strong_count() > 0 {
            assert!(Instant::now() < deadline, "the idle device stays open");
            views.tick(|_| panic!("no view to report"));
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!views.wants_frame());

        let second = mount_marked(&mut views).expect("the device opens again");
        assert!(second.strong_count() > 0);
        let shown = views.with_frame(1, |f| (f.width, f.height, f.pixels[3]));
        assert_eq!(shown, Some((8, 8, 255)), "the next view shows its frame");
    }

    #[test]
    fn the_device_keeps_the_adapters_limits_but_the_live_bindings() {
        struct Limits(Arc<Mutex<Option<[wgpu::Limits; 2]>>>, Fill);

        impl GpuRenderer for Limits {
            fn prepare(&mut self, cx: &GpuContext<'_>) {
                *self.0.lock().unwrap() =
                    Some([cx.device().limits(), cx.adapter().unwrap().limits()]);
            }

            fn render(&mut self, frame: &mut GpuFrame<'_>) {
                self.1.render(frame);
            }
        }

        let limits = Arc::new(Mutex::new(None));
        let source = nsh_gpu::renderer_source({
            let limits = limits.clone();
            move || {
                let fill = Fill {
                    red: 0.0,
                    frames: Arc::default(),
                };
                Limits(limits.clone(), fill)
            }
        });
        let mut views = GpuViews::new(PixelFormat::Rgba);
        views.set(1, Some(source));
        views.set_size(1, size(px(8.0), px(8.0)), 1.0);
        if !wait_for_frame(&mut views) {
            eprintln!("no GPU: skipped");
            return;
        }
        let [device, adapter] = limits.lock().unwrap().take().unwrap();
        assert_eq!(device.max_non_sampler_bindings, 65_536);
        let device = wgpu::Limits {
            max_non_sampler_bindings: adapter.max_non_sampler_bindings,
            ..device
        };
        assert_eq!(device, adapter);
    }

    /// A view whose renderer panicked holds the device only while it is
    /// mounted, and the next view draws with a new one.
    #[test]
    fn the_device_closes_after_a_view_whose_renderer_panicked() {
        struct Broken(Marked);

        impl GpuRenderer for Broken {
            fn prepare(&mut self, cx: &GpuContext<'_>) {
                self.0.prepare(cx);
            }

            fn render(&mut self, _: &mut GpuFrame<'_>) {
                panic!("a renderer's fault in render");
            }
        }

        let mut views = GpuViews::new(PixelFormat::Rgba);
        views.idle_device = Duration::from_millis(50);
        // Opens the device, or finds that there is no GPU.
        let Some(first) = mount_marked(&mut views) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let source = nsh_gpu::renderer_source(|| {
            let fill = Fill {
                red: 0.0,
                frames: Arc::default(),
            };
            Broken(Marked(None, fill))
        });
        views.set(1, Some(source));
        settle(&mut views, "broken");
        std::thread::sleep(Duration::from_millis(200));
        assert!(first.strong_count() > 0, "closed under a mounted view");

        views.remove(1);
        let deadline = Instant::now() + Duration::from_secs(5);
        while first.strong_count() > 0 {
            assert!(Instant::now() < deadline, "the idle device stays open");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!views.wants_frame());

        let second = mount_marked(&mut views).expect("the device opens again");
        assert!(second.strong_count() > 0);
        let shown = views.with_frame(1, |f| (f.width, f.height, f.pixels[3]));
        assert_eq!(shown, Some((8, 8, 255)), "the next view shows its frame");
    }

    #[test]
    fn a_view_soon_after_the_last_keeps_the_device() {
        let mut views = GpuViews::new(PixelFormat::Rgba);
        let Some(first) = mount_marked(&mut views) else {
            eprintln!("no GPU: skipped");
            return;
        };
        views.remove(1);
        std::thread::sleep(Duration::from_millis(100));
        let (source, _) = fill();
        views.set(1, Some(source));
        views.set_size(1, size(px(8.0), px(8.0)), 1.0);
        assert!(wait_for_frame(&mut views));
        assert!(first.strong_count() > 0, "opened another device");
    }

    /// Release benchmark for `GpuViews` hot path (`wants_frame` + `tick`),
    /// frame time with vs without `on_gpu_done`, and idle CPU (`animating()==true`
    /// vs 30 Hz `GpuWaker` vs paused idle):
    /// `cargo test --release -p nsh-engine --features shader --lib bench_gpu_views_waker_and_on_gpu_done -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn bench_gpu_views_waker_and_on_gpu_done() {
        use std::hint::black_box;

        #[cfg(unix)]
        fn thread_and_proc_cpu_ms() -> f64 {
            let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
            unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
            let u = ru.ru_utime.tv_sec as f64 * 1e3 + ru.ru_utime.tv_usec as f64 / 1e3;
            let s = ru.ru_stime.tv_sec as f64 * 1e3 + ru.ru_stime.tv_usec as f64 / 1e3;
            u + s
        }
        #[cfg(not(unix))]
        fn thread_and_proc_cpu_ms() -> f64 {
            0.0
        }

        struct BenchRenderer {
            animating: bool,
            with_done: bool,
            frames: Arc<std::sync::atomic::AtomicU32>,
            done_count: Arc<std::sync::atomic::AtomicU32>,
            waker_slot: Arc<Mutex<Option<GpuWaker>>>,
        }
        impl GpuRenderer for BenchRenderer {
            fn prepare(&mut self, cx: &GpuContext<'_>) {
                *self.waker_slot.lock().unwrap() = Some(cx.waker());
            }
            fn animating(&self) -> bool {
                self.animating
            }
            fn render(&mut self, frame: &mut GpuFrame<'_>) {
                self.frames.fetch_add(1, Ordering::Relaxed);
                if self.with_done {
                    let c = Arc::clone(&self.done_count);
                    frame.on_gpu_done(move || {
                        c.fetch_add(1, Ordering::Release);
                    });
                }
                let target = frame.target().clone();
                let _pass = frame
                    .encoder()
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: None,
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &target,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::GREEN),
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

        fn measure_frames(with_done: bool, count: u32) {
            let mut views = GpuViews::new(PixelFormat::Rgba);
            let frames = Arc::new(std::sync::atomic::AtomicU32::new(0));
            let done_count = Arc::new(std::sync::atomic::AtomicU32::new(0));
            let waker_slot = Arc::new(Mutex::new(None));
            let fr = Arc::clone(&frames);
            let dc = Arc::clone(&done_count);
            let ws = Arc::clone(&waker_slot);
            views.set(
                1,
                Some(nsh_gpu::renderer_source(move || BenchRenderer {
                    animating: false,
                    with_done,
                    frames: Arc::clone(&fr),
                    done_count: Arc::clone(&dc),
                    waker_slot: Arc::clone(&ws),
                })),
            );
            views.set_size(1, size(px(640.0), px(360.0)), 1.0);
            if !wait_for_frame(&mut views) {
                return;
            }
            while views.wants_frame() {
                views.tick(|_| {});
            }
            let waker = waker_slot.lock().unwrap().clone().unwrap();

            // 1. Frame time (120 rendered frames at 640x360).
            let t0 = Instant::now();
            for _ in 0..count {
                waker.wake();
                assert!(wait_for_frame(&mut views));
            }
            let elapsed = t0.elapsed();
            if with_done {
                let d0 = Instant::now();
                while done_count.load(Ordering::Acquire) < count + 1 {
                    assert!(d0.elapsed() < Duration::from_secs(5));
                    std::thread::sleep(Duration::from_micros(500));
                }
            }
            while views.wants_frame() {
                views.tick(|_| {});
            }

            // 2. Idle hot-path `wants_frame()` cost (100k calls).
            let wf_start = Instant::now();
            for _ in 0..100_000 {
                black_box(views.wants_frame());
            }
            let wf_ns = wf_start.elapsed().as_secs_f64() * 1e9 / 100_000.0;

            // 3. Paused idle CPU over 500 ms wall time (after any callbacks drained).
            let cpu0 = thread_and_proc_cpu_ms();
            std::thread::sleep(Duration::from_millis(500));
            let idle_cpu_ms = thread_and_proc_cpu_ms() - cpu0;

            eprintln!(
                "[frame_bench] with_on_gpu_done={with_done}: {count} frames (640x360) in {:.2} ms ({:.3} ms/frame) | wants_frame={:.1} ns | idle_cpu_500ms={:.2} ms ({:.2}% CPU) | callbacks={}",
                elapsed.as_secs_f64() * 1e3,
                elapsed.as_secs_f64() * 1e3 / f64::from(count),
                wf_ns,
                idle_cpu_ms,
                (idle_cpu_ms / 500.0) * 100.0,
                done_count.load(Ordering::Acquire),
            );
        }

        // 4. Compare 1 s of simulated 120 Hz `animating()==true` (before) vs 30 Hz `GpuWaker` (after).
        fn measure_cadence(animating: bool, with_done: bool, label: &str) {
            let mut views = GpuViews::new(PixelFormat::Rgba);
            let frames = Arc::new(std::sync::atomic::AtomicU32::new(0));
            let done_count = Arc::new(std::sync::atomic::AtomicU32::new(0));
            let waker_slot = Arc::new(Mutex::new(None));
            let fr = Arc::clone(&frames);
            let dc = Arc::clone(&done_count);
            let ws = Arc::clone(&waker_slot);
            views.set(
                1,
                Some(nsh_gpu::renderer_source(move || BenchRenderer {
                    animating,
                    with_done,
                    frames: Arc::clone(&fr),
                    done_count: Arc::clone(&dc),
                    waker_slot: Arc::clone(&ws),
                })),
            );
            views.set_size(1, size(px(640.0), px(360.0)), 1.0);
            if !wait_for_frame(&mut views) {
                return;
            }
            let waker = waker_slot.lock().unwrap().clone().unwrap();
            let start_frames = frames.load(Ordering::Relaxed);
            let cpu0 = thread_and_proc_cpu_ms();
            let wall0 = Instant::now();
            // Simulate 120 display ticks (1.0 s at 120 Hz); external producer wakes every 4th tick (30 Hz).
            for tick in 0..120u32 {
                if !animating && tick % 4 == 0 {
                    waker.wake();
                }
                if views.wants_frame() {
                    views.tick(|_| {});
                }
                let next = wall0 + Duration::from_micros(u64::from(tick + 1) * 8_333);
                let now = Instant::now();
                if next > now {
                    std::thread::sleep(next - now);
                }
            }
            let wall_ms = wall0.elapsed().as_secs_f64() * 1e3;
            let cpu_ms = thread_and_proc_cpu_ms() - cpu0;
            let rendered = frames.load(Ordering::Relaxed) - start_frames;
            eprintln!(
                "[cadence] {label}: rendered={rendered} frames in {wall_ms:.1} ms | cpu={cpu_ms:.2} ms ({:.2}% of 1 core)",
                (cpu_ms / wall_ms) * 100.0,
            );
        }

        measure_frames(false, 120);
        measure_frames(true, 120);
        measure_cadence(true, false, "before: animating=true @ 120Hz");
        measure_cadence(false, false, "after: GpuWaker @ 30Hz (no on_gpu_done)");
        measure_cadence(false, true, "after: GpuWaker @ 30Hz (with on_gpu_done)");
    }
}
