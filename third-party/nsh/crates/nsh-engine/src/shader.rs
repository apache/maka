//! The native backends' shader renderer (feature `shader`): what a shader view
//! ([`nsh_core::shader`]) draws, rendered with wgpu into pixels the backend
//! shows the way it shows a canvas' raster.
//!
//! A backend keeps one [`Renderer`] (the GPU device, the pipelines of the
//! shaders it drew), made the first time a shader is mounted, so an app
//! without shaders opens no device; [`Renderer::new`] is `None` where no
//! adapter is found, and shader views then show nothing of their own.
//! Opening a device takes tens of milliseconds: [`Renderer::open`] opens
//! it on a thread of its own and hands it over, so the main thread does
//! not wait. Pipelines compile on the renderer's worker thread too: a
//! view whose shader has none yet renders nothing and stays due
//! ([`ShaderView::compiling`]), and the backend hears when one is ready
//! ([`Renderer::on_pipeline_ready`]).
//! Each shader view has a [`ShaderView`]: the mounted layer, its uniforms
//! with the animated slots written in, its size and its clock. The backend
//! calls [`ShaderView::render`] on its frame clock while
//! [`ShaderView::wants_frame`]: rendering never waits for the GPU. A frame
//! is drawn into a texture and copied into one of two read-back buffers;
//! a later call finds it mapped, copies it into [`ShaderView::frame`] and
//! says so, and the backend draws those pixels (premultiplied, in the
//! [`PixelFormat`] it asked for). So a frame shows one or two display
//! frames after it is rendered, and a GPU that falls behind skips frames
//! instead of stalling the main thread. On Apple platforms a backend can
//! have a view render into IOSurfaces it shows as they are instead
//! ([`ShaderView::show_on_surfaces`], `shader_surfaces`): no pixels come
//! back to the CPU.
//!
//! Effects, transitions and shaders that read what is behind them get the
//! platform's pictures ([`ShaderView::set_input`], premultiplied, in the
//! renderer's [`PixelFormat`], covering the box and `overflow` points
//! beyond it), bound as the program's `sample_*` inputs; a transition's
//! `nsh.progress` runs on the view's clock ([`ShaderView::start_transition`]).
//! Frames cover the box and `overflow` points beyond each side
//! ([`ShaderView::overflow`]): the backend places them that far outside the
//! view.
//!
//! Limits: a frame is at most [`MAX_SIDE`] pixels a side (the scale drops
//! for larger views); a shader is rendered only when something it reads
//! changed (its size, its uniforms, `nsh.time` for animated ones), never
//! more than once per call. A fill's `frameRate` limits only redraws
//! driven by time alone. A shader that loops forever is stopped by the
//! operating system's GPU watchdog, as a web page's is.

use std::{
    borrow::Cow,
    sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, atomic::Ordering, mpsc},
    time::{Duration, Instant},
};

use nsh_core::{
    animation::AnimationValue,
    geometry::{Percentage, Points, Size},
    shader::{PROGRESS_WORD, Shader, ShaderInput, ShaderLayer, ShaderRole, SlotKind, builtins},
};
use rustc_hash::FxHashMap;

use crate::frames::{FrameTarget, Submission, Writes, texture_format};
#[cfg(target_os = "android")]
use crate::frames::{WindowFrame, write};
#[cfg(windows)]
pub use crate::shader_frame::SharedTexture;
pub use crate::shader_frame::{Frame, MAX_SIDE, PixelFormat};
#[doc(hidden)]
pub use crate::vulkan_guard::{ExitReason, PendingLookup, PreviousExit, VulkanGuard};

/// This build links the renderer: a platform reports
/// `Environment::shaders` from it as it starts (`false` without the
/// feature), and [`Renderer::new`] says whether a GPU answers.
pub const LINKED: bool = true;

/// [`Renderer::new`] found no GPU adapter or device in this process: the
/// machine's answer, the same for every surface, so engines started after
/// it report `Environment::shaders` `false` without asking again.
static NO_GPU: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether [`Renderer::new`] found no GPU in this process.
pub(crate) fn no_gpu() -> bool {
    NO_GPU.load(Ordering::Relaxed)
}

/// A pipeline in the cache: compiling on the worker, or done (`None`: the
/// device refused it, reported once).
enum Compiled {
    Compiling,
    Done(Option<Arc<wgpu::RenderPipeline>>),
}

/// Render pipelines by their shader's hash and the format they render in.
type Pipelines = FxHashMap<(u64, wgpu::TextureFormat), Compiled>;

/// What a lookup of a layer's pipeline found ([`Renderer::pipeline`]).
enum Pipeline {
    Ready(Arc<wgpu::RenderPipeline>),
    /// The device refused it: the view renders nothing.
    Refused,
    /// On the worker: the view renders once it is ready.
    Compiling,
}

/// A backend's callback for a pipeline compiled ([`Renderer::on_pipeline_ready`]).
type ReadyCallback = Arc<dyn Fn() + Send + Sync>;

/// What the renderer shares with its worker thread.
#[derive(Default)]
struct Cache {
    pipelines: Mutex<Pipelines>,
    /// Signalled whenever a pipeline is done ([`Renderer::wait_for_pipelines`]).
    done: Condvar,
    ready: Mutex<Option<ReadyCallback>>,
}

/// A pipeline to compile on the worker.
struct Job {
    shader: Shader,
    format: wgpu::TextureFormat,
    layout: wgpu::PipelineLayout,
}

/// The GPU device shader views render with, and the pipelines of the
/// shaders it has drawn.
pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    format: PixelFormat,
    /// The bind group layouts: the built-ins alone, with the uniforms,
    /// with the pictures, with both (index: uniforms + 2 × pictures).
    layouts: [wgpu::BindGroupLayout; 4],
    pipeline_layouts: [wgpu::PipelineLayout; 4],
    /// What a picture the platform has not given reads: transparent.
    empty: wgpu::TextureView,
    sampler: wgpu::Sampler,
    /// Pipelines by the hash of their shader's source and the format they
    /// render in, shared with the worker that compiles them.
    cache: Arc<Cache>,
    /// The worker thread's queue, started with the first pipeline asked for
    /// (the thread ends when the renderer is dropped).
    worker: OnceLock<Option<mpsc::Sender<Job>>>,
    /// Metal: finishes and submits draws and texture transfers in order, so
    /// a later write cannot overtake a draw that samples the same texture.
    #[cfg(target_vendor = "apple")]
    submitter: OnceLock<Option<mpsc::Sender<Submit>>>,
    /// Android: the instance and adapter the device came from, which make
    /// and configure the surfaces of views shown on `TextureView`s
    /// ([`ShaderView::show_on_window`]).
    #[cfg(target_os = "android")]
    instance: wgpu::Instance,
    #[cfg(target_os = "android")]
    adapter: wgpu::Adapter,
    /// Android: set once the device is lost ([`crate::frames::track_device_loss`]).
    #[cfg(target_os = "android")]
    lost: Arc<std::sync::atomic::AtomicBool>,
    /// Android Vulkan crash guard when the opened device uses Vulkan.
    vulkan_guard: Option<Arc<VulkanGuard>>,
    /// Android: the frames of this tick that go to windows, presented together
    /// ([`Self::present_frames`]).
    #[cfg(target_os = "android")]
    frames: Mutex<Vec<ShaderFrame>>,
    /// Android: the thread that presents them, started with the first ones (it
    /// ends when the renderer is dropped).
    #[cfg(target_os = "android")]
    presenter: OnceLock<Option<mpsc::Sender<Vec<ShaderFrame>>>>,
}

/// Android: all a frame for a window needs, encoded where it is presented.
#[cfg(target_os = "android")]
struct ShaderFrame {
    window: WindowFrame,
    pipeline: Arc<wgpu::RenderPipeline>,
    group: wgpu::BindGroup,
    writes: Writes,
}

/// Renders `frames` in one submission (each has a cost of its own, whatever it
/// carries) and presents them.
#[cfg(target_os = "android")]
fn present(device: &wgpu::Device, queue: &wgpu::Queue, frames: Vec<ShaderFrame>) {
    let mut encoder =
        device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    let mut acquired = Vec::with_capacity(frames.len());
    for frame in &frames {
        let Some(texture) = frame.window.acquire() else {
            continue;
        };
        let view = texture.texture.texture.create_view(&Default::default());
        draw(&mut encoder, &view, &frame.pipeline, &frame.group);
        write(queue, &frame.writes);
        acquired.push(texture);
    }
    if !acquired.is_empty() {
        queue.submit([encoder.finish()]);
    }
    for texture in acquired {
        texture.present(queue);
    }
    let _ = device.poll(wgpu::PollType::Poll);
}

/// Draws a shader's frame into `view`.
fn draw(
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    pipeline: &wgpu::RenderPipeline,
    group: &wgpu::BindGroup,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("nsh shader"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, group, &[]);
    pass.draw(0..3, 0..1);
}

/// Work for the submitting thread ([`Renderer::submitter`]).
#[cfg(target_vendor = "apple")]
enum Submit {
    Commands(Submission),
    #[cfg(test)]
    Pause(mpsc::Receiver<()>),
    /// Once the commands sent before are submitted.
    WhenDone(Box<dyn FnOnce() + Send>),
}

/// The backends to open a device on, in order: the renderer takes the
/// first whose device opens, so no setting chooses one.
///
/// Linux tries OpenGL first: frames come back to the CPU every display
/// frame, and Vulkan drivers there (Mesa's ANV on Intel, among others) offer
/// no host-visible memory both coherent and cached, so wgpu maps its
/// read-back buffers write-combined and reading a frame out costs several
/// milliseconds of the main thread (a 2000×300 frame: 8–17 ms against
/// 0.2 ms through OpenGL). Elsewhere the platform's own API first. Windows
/// asks for Direct3D 12 alone first: offered Vulkan and Direct3D 12 at
/// once, wgpu takes the Vulkan adapter where the driver has one, and its
/// instance alone takes some 200 ms to open (Direct3D 12's: a few). Then
/// every backend at once, as before, for a machine whose only Direct3D 12
/// adapter is the software one ([`takes`]). Android offers OpenGL ES alone
/// second, for a phone whose Vulkan driver the renderer passes over
/// ([`broken_vulkan`]).
pub(crate) fn backend_order() -> Vec<wgpu::Backends> {
    if cfg!(all(target_os = "linux", not(target_os = "android"))) {
        vec![wgpu::Backends::GL, wgpu::Backends::PRIMARY]
    } else if cfg!(windows) {
        vec![
            wgpu::Backends::DX12,
            wgpu::Backends::PRIMARY | wgpu::Backends::GL,
        ]
    } else if cfg!(target_os = "android") {
        vec![
            wgpu::Backends::PRIMARY | wgpu::Backends::GL,
            wgpu::Backends::GL,
        ]
    } else {
        vec![wgpu::Backends::PRIMARY | wgpu::Backends::GL]
    }
}

/// Adapter power preference for an entry of [`backend_order`].
///
/// On Windows Direct3D 12 alone, `PowerPreference::None` preserves DXGI's
/// `EnumAdapters1(0)` order so the D3D12 device opens the same default adapter
/// as the window's Direct3D 11 device and shares textures without read-back.
/// Fallback entries and other platforms keep `fallback` so hardware adapters
/// sort ahead of software ones (WARP).
pub(crate) fn power_preference(
    backends: wgpu::Backends,
    fallback: wgpu::PowerPreference,
) -> wgpu::PowerPreference {
    if cfg!(windows) && backends == wgpu::Backends::DX12 {
        wgpu::PowerPreference::None
    } else {
        fallback
    }
}

/// Whether the renderer tries `adapter`, found by an entry of
/// [`backend_order`]. On Windows a software one (WARP, Direct3D 12's only
/// adapter on Haswell's integrated GPUs and in many virtual machines) only
/// from the last entry, which offers every backend, so that a hardware
/// adapter of another one sorts ahead of it. On Android never one whose
/// Vulkan driver is known to crash ([`broken_vulkan`]) or crashed in a
/// previous launch (`guard`): OpenGL ES is next.
pub(crate) fn takes(
    adapter: &wgpu::AdapterInfo,
    last_entry: bool,
    guard: Option<&VulkanGuard>,
) -> bool {
    if cfg!(target_os = "android") && broken_vulkan(adapter) {
        log::info!(
            "shaders: passing over the Vulkan driver of {}; trying OpenGL ES",
            adapter.name
        );
        return false;
    }
    if let Some(guard) = guard
        && guard.is_blocked(adapter)
    {
        log::info!(
            "shaders: passing over the Vulkan driver of {} (previous driver crash); trying OpenGL ES",
            adapter.name
        );
        return false;
    }
    last_entry || !cfg!(windows) || adapter.device_type != wgpu::DeviceType::Cpu
}

/// Imagination's PCI vendor id.
const IMAGINATION: u32 = 0x1010;

/// The most buffers and textures the live bind groups of a device hold.
///
/// Direct3D 12 allocates a descriptor heap this large when the device opens
/// (default: a million, 32 to 64 MB); the other backends ignore it.
pub(crate) const NON_SAMPLER_BINDINGS: u32 = 65_536;

/// Whether `adapter` is Vulkan on a PowerVR GPU whose driver opens a device
/// fine and then dereferences a null pointer inside `vkQueueSubmit`, taking
/// the app's main thread with it: the low-end Rogue GE8xxx parts (GE8300,
/// GE8320, GE8322: Unisoc SC9863A, MediaTek Helio P22/P35 and their kin;
/// #5057; Unity, Flutter and Godot route around the same parts) and the
/// B-Series BXM-8-256 of MediaTek's MT6855 (Dimensity 930 / 7020 / 7025),
/// which older drivers name `PowerVR BXM-8-256` and newer ones
/// `PowerVR B-Series BXM-8-256`. A crash in the driver leaves nothing to
/// fall back from, so the adapter is passed over before its device opens.
/// Matched by name, not vendor: other Imagination GPUs (the PowerVR D-Series
/// of the Pixel 10) share the vendor id and run Vulkan well, and stay on it
/// until a crash report covers them.
fn broken_vulkan(adapter: &wgpu::AdapterInfo) -> bool {
    adapter.backend == wgpu::Backend::Vulkan
        && adapter.vendor == IMAGINATION
        && (adapter.name.contains("PowerVR Rogue GE8") || adapter.name.contains("BXM-8-256"))
}

impl Renderer {
    /// Opens a GPU device, blocking (tens of milliseconds: off the main
    /// thread, [`Self::open`]); `None` when there is none, which the log
    /// says. The platform then tells its engine
    /// ([`crate::EngineControl::shaders_unavailable`]).
    pub fn new(format: PixelFormat) -> Option<Renderer> {
        Self::new_with_vulkan_guard(format, None)
    }

    /// As [`Self::new`], consulting and updating Android's Vulkan crash guard.
    #[doc(hidden)]
    pub fn new_with_vulkan_guard(
        format: PixelFormat,
        vulkan_guard: Option<Arc<VulkanGuard>>,
    ) -> Option<Renderer> {
        // The first backend that gives a device: an adapter found may still
        // refuse its device, and the next backend then gets its turn.
        let mut opened = None;
        let mut last = None;
        let order = backend_order();
        for (i, &backends) in order.iter().enumerate() {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends,
                // None, in debug builds as in release ones (wgpu's `WGPU_*`
                // variables still turn them on). Shader views never draw or
                // dispatch indirectly, and the validation of indirect calls
                // needs compute shaders: an OpenGL context without them
                // (NVIDIA's driver) would refuse the device, wgpu logging its
                // pipeline's failure as an error. The backends' validation
                // layers are for wgpu's own development: OpenGL's debug
                // output logs the driver's performance notes as warnings.
                flags: wgpu::InstanceFlags::empty().with_env(),
                ..wgpu::InstanceDescriptor::new_without_display_handle()
            });
            let adapter =
                match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: power_preference(backends, wgpu::PowerPreference::LowPower),
                    ..Default::default()
                })) {
                    Ok(adapter) => adapter,
                    Err(e) => {
                        last = Some(format!("no GPU adapter ({e})"));
                        continue;
                    }
                };
            let info = adapter.get_info();
            if !takes(&info, i + 1 == order.len(), vulkan_guard.as_deref()) {
                log::debug!(
                    "shaders: passing over the adapter on {backends:?}; trying the next backends"
                );
                continue;
            }
            let trying_vulkan = info.backend == wgpu::Backend::Vulkan;
            if trying_vulkan && let Some(guard) = &vulkan_guard {
                guard.begin_vulkan(&info);
            }
            let required_limits = wgpu::Limits {
                max_non_sampler_bindings: NON_SAMPLER_BINDINGS,
                ..wgpu::Limits::downlevel_webgl2_defaults()
            }
            .using_resolution(adapter.limits());
            match pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("nsh shaders"),
                required_limits,
                // The default (`Performance`) allocates blocks of 128 MB and
                // more, which a few views' textures and buffers never fill.
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                ..Default::default()
            })) {
                Ok((device, queue)) => {
                    opened = Some((instance, adapter, device, queue, trying_vulkan));
                    break;
                }
                Err(e) => {
                    if trying_vulkan && let Some(guard) = &vulkan_guard {
                        guard.cancel_vulkan();
                    }
                    let backend = info.backend;
                    log::debug!(
                        "shaders: no GPU device on {backend} ({e}); trying the next backend"
                    );
                    last = Some(format!("no GPU device on {backend} ({e})"));
                }
            }
        }
        let Some((_instance, adapter, device, queue, using_vulkan)) = opened else {
            let e = last.unwrap_or_default();
            log::warn!("shaders: {e}; shader views draw nothing");
            NO_GPU.store(true, Ordering::Relaxed);
            return None;
        };
        // What validation missed is a warning, never a panic of the app.
        device.on_uncaptured_error(Arc::new(|e: wgpu::Error| {
            log::warn!("shaders: {e}");
        }));
        #[cfg(target_os = "android")]
        let lost = crate::frames::track_device_loss(&device);
        log::debug!("shaders: {:?}", adapter.get_info());
        let entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            // The vertex stage reads `nsh.size` and `nsh.overflow`.
            visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let pictures = || {
            std::iter::once(wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            })
            .chain(ShaderInput::ALL.into_iter().map(|input| {
                wgpu::BindGroupLayoutEntry {
                    binding: 3 + input.index() as u32,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                }
            }))
        };
        let layouts = [
            vec![entry(0)],
            vec![entry(0), entry(1)],
            std::iter::once(entry(0)).chain(pictures()).collect(),
            [entry(0), entry(1)].into_iter().chain(pictures()).collect(),
        ]
        .map(|entries: Vec<_>| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("nsh shader"),
                entries: &entries,
            })
        });
        let empty = device
            .create_texture(&picture_descriptor(texture_format(format), 1, 1))
            .create_view(&Default::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("nsh pictures"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let pipeline_layouts = [0, 1, 2, 3].map(|i| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &[Some(&layouts[i])],
                immediate_size: 0,
            })
        });
        Some(Renderer {
            device,
            queue,
            format,
            layouts,
            pipeline_layouts,
            empty,
            sampler,
            cache: Default::default(),
            worker: OnceLock::new(),
            #[cfg(target_vendor = "apple")]
            submitter: OnceLock::new(),
            #[cfg(target_os = "android")]
            instance: _instance,
            #[cfg(target_os = "android")]
            adapter,
            #[cfg(target_os = "android")]
            lost,
            vulkan_guard: using_vulkan.then_some(vulkan_guard).flatten(),
            #[cfg(target_os = "android")]
            frames: Default::default(),
            #[cfg(target_os = "android")]
            presenter: OnceLock::new(),
        })
    }

    /// Opens a GPU device as [`Self::new`] does, on a thread of its own,
    /// and calls `done` there with it: opening takes tens of milliseconds
    /// (an instance, an adapter, a device), which the main thread does not
    /// wait for. A backend sends the renderer back to its main thread;
    /// `done(None)` as [`Self::new`]'s `None` (also where no thread starts).
    pub fn open(format: PixelFormat, done: impl FnOnce(Option<Renderer>) + Send + 'static) {
        let done = Arc::new(Mutex::new(Some(done)));
        let call = done.clone();
        let spawned = std::thread::Builder::new()
            .name("nsh-shader-device".into())
            .spawn(move || {
                let renderer = Renderer::new(format);
                if let Some(done) = call.lock().unwrap_or_else(PoisonError::into_inner).take() {
                    done(renderer);
                }
            });
        if let Err(e) = spawned {
            log::warn!("shaders: no thread to open a device on ({e})");
            if let Some(done) = done.lock().unwrap_or_else(PoisonError::into_inner).take() {
                done(None);
            }
        }
    }

    /// Calls `f`, on the renderer's worker thread, each time a pipeline it
    /// compiles is done (ready or refused): a backend that renders only
    /// when something is due renders the views whose shader was
    /// [`ShaderView::compiling`] then. One that renders on every display
    /// frame while views [`ShaderView::wants_frame`] needs none. Replaces
    /// the last `f`.
    pub fn on_pipeline_ready(&self, f: impl Fn() + Send + Sync + 'static) {
        *self
            .cache
            .ready
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(f));
    }

    /// Whether a pipeline is compiling.
    pub fn compiling(&self) -> bool {
        self.cache
            .pipelines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .any(|c| matches!(c, Compiled::Compiling))
    }

    /// Blocks until no pipeline is compiling (at most `timeout`): for
    /// tests, which render a frame right after a shader is set. Whether
    /// none is.
    pub fn wait_for_pipelines(&self, timeout: Duration) -> bool {
        let start = Instant::now();
        let mut pipelines = self
            .cache
            .pipelines
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while pipelines.values().any(|c| matches!(c, Compiled::Compiling)) {
            let Some(left) = timeout.checked_sub(start.elapsed()) else {
                return false;
            };
            pipelines = self
                .cache
                .done
                .wait_timeout(pipelines, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }

    /// The format of its frames.
    pub fn format(&self) -> PixelFormat {
        self.format
    }

    #[cfg(all(test, target_vendor = "apple"))]
    pub(crate) fn metal_device_for_test() -> Option<(wgpu::Device, wgpu::Queue)> {
        let renderer = Self::new(PixelFormat::Bgra)?;
        crate::shader_surfaces::is_metal(&renderer.queue)
            .then_some((renderer.device, renderer.queue))
    }

    /// Windows: the adapter of its device when that is Direct3D 12's.
    #[cfg(all(windows, test))]
    fn adapter_luid(&self) -> Option<windows_sys::Win32::Foundation::LUID> {
        crate::shader_surfaces::adapter_luid(&self.device)
    }

    /// Calls `f`, on a thread of the GPU driver's, once the GPU finished
    /// the frames rendered so far ([`ShaderView::render`]): a backend
    /// collects them then instead of polling on every display frame while
    /// they are [`ShaderView::pending`]. `false` (and `f` dropped) where the
    /// device cannot tell: the backend polls.
    pub fn when_done(&self, f: impl FnOnce() + Send + 'static) -> bool {
        // After the frames still on the submitting thread, which asks.
        #[cfg(target_vendor = "apple")]
        if let Some(thread) = self.submitter() {
            return match thread.send(Submit::WhenDone(Box::new(f))) {
                Ok(()) => true,
                Err(mpsc::SendError(Submit::WhenDone(f))) => {
                    crate::shader_surfaces::when_done(&self.queue, f)
                }
                Err(_) => false,
            };
        }
        #[cfg(target_vendor = "apple")]
        return crate::shader_surfaces::when_done(&self.queue, f);
        #[cfg(not(target_vendor = "apple"))]
        {
            drop(f);
            false
        }
    }

    /// `layer`'s pipeline for `format`: one compiled, or one started on
    /// the worker (asked for once: later lookups find it compiling).
    fn pipeline(&self, layer: &ShaderLayer, format: wgpu::TextureFormat) -> Pipeline {
        let shader = &layer.shader;
        let key = (shader.hash(), format);
        {
            let mut pipelines = self
                .cache
                .pipelines
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match pipelines.get(&key) {
                Some(Compiled::Done(Some(p))) => return Pipeline::Ready(p.clone()),
                Some(Compiled::Done(None)) => return Pipeline::Refused,
                Some(Compiled::Compiling) => return Pipeline::Compiling,
                None => {}
            }
            pipelines.insert(key, Compiled::Compiling);
        }
        let job = Job {
            shader: shader.clone(),
            format,
            layout: self.pipeline_layouts[layout_index(layer)].clone(),
        };
        let job = match self.worker() {
            Some(worker) => match worker.send(job) {
                Ok(()) => return Pipeline::Compiling,
                Err(mpsc::SendError(job)) => job,
            },
            None => job,
        };
        // No worker: compiled here, as before there was one.
        compile(&self.device, &self.cache, job);
        self.pipeline(layer, format)
    }

    /// Metal's submitting thread, started with the first submission.
    #[cfg(target_vendor = "apple")]
    fn submitter(&self) -> Option<&mpsc::Sender<Submit>> {
        self.submitter
            .get_or_init(|| {
                if !crate::shader_surfaces::is_metal(&self.queue) {
                    return None;
                }
                let (tx, rx) = mpsc::channel::<Submit>();
                let queue = self.queue.clone();
                let spawned = std::thread::Builder::new()
                    .name("nsh-shader-submit".into())
                    .spawn(move || {
                        // Ends once the renderer (the sender) is dropped.
                        while let Ok(work) = rx.recv() {
                            match work {
                                Submit::Commands(submission) => submission.run(&queue),
                                #[cfg(test)]
                                Submit::Pause(until) => {
                                    let _ = until.recv();
                                }
                                Submit::WhenDone(f) => {
                                    crate::shader_surfaces::when_done(&queue, f);
                                }
                            }
                        }
                    });
                match spawned {
                    Ok(_) => Some(tx),
                    Err(e) => {
                        log::warn!("shaders: no thread to submit frames on ({e})");
                        None
                    }
                }
            })
            .as_ref()
    }

    /// Sends the commands to the submitting thread, or submits them here without
    /// one.
    fn submit(&self, submission: Submission) {
        #[cfg(target_vendor = "apple")]
        if let Some(thread) = self.submitter() {
            if let Err(mpsc::SendError(Submit::Commands(submission))) =
                thread.send(Submit::Commands(submission))
            {
                submission.run(&self.queue);
            }
            return;
        }
        submission.run(&self.queue);
    }

    /// Android: presents the frames rendered for windows since the last call
    /// ([`ShaderView::show_on_window`]), on a thread of their own: a driver
    /// takes milliseconds to submit and present one, which the UI thread does
    /// not wait for. The backend calls it once it rendered a tick's views.
    #[cfg(target_os = "android")]
    pub fn present_frames(&self) {
        let frames =
            std::mem::take(&mut *self.frames.lock().unwrap_or_else(PoisonError::into_inner));
        if frames.is_empty() {
            return;
        }
        let frames = match self.presenter() {
            Some(thread) => match thread.send(frames) {
                Ok(()) => return,
                Err(mpsc::SendError(frames)) => frames,
            },
            None => frames,
        };
        present(&self.device, &self.queue, frames);
    }

    #[cfg(target_os = "android")]
    fn presenter(&self) -> Option<&mpsc::Sender<Vec<ShaderFrame>>> {
        self.presenter
            .get_or_init(|| {
                let (tx, rx) = mpsc::channel::<Vec<ShaderFrame>>();
                let (device, queue) = (self.device.clone(), self.queue.clone());
                let spawned = std::thread::Builder::new()
                    .name("nsh-shader-present".into())
                    .spawn(move || {
                        // Ends once the renderer (the sender) is dropped.
                        while let Ok(frames) = rx.recv() {
                            present(&device, &queue, frames);
                        }
                    });
                match spawned {
                    Ok(_) => Some(tx),
                    Err(e) => {
                        log::warn!("shaders: no thread to present frames on ({e})");
                        None
                    }
                }
            })
            .as_ref()
    }

    fn write_picture(&self, texture: &wgpu::Texture, pixels: &[u8], stride: u32) {
        #[cfg(target_vendor = "apple")]
        if self.submitter().is_some() {
            self.stage_picture(texture, pixels, stride);
            return;
        }
        self.queue.write_texture(
            texture.as_image_copy(),
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: Some(texture.height()),
            },
            texture.size(),
        );
    }

    #[cfg(target_vendor = "apple")]
    fn stage_picture(&self, texture: &wgpu::Texture, pixels: &[u8], stride: u32) {
        let (width, height) = (texture.width(), texture.height());
        let row_bytes = width * 4;
        let pitch = row_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        // Fill GPU staging memory directly: no second CPU copy to move
        // borrowed pixels to the submitter. A valid texture can be larger
        // than a single device buffer.
        let rows_per_buffer =
            (self.device.limits().max_buffer_size / u64::from(pitch)).min(u64::from(height)) as u32;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        for y in (0..height).step_by(rows_per_buffer as usize) {
            let rows = (height - y).min(rows_per_buffer);
            let bytes = u64::from(rows - 1) * u64::from(pitch) + u64::from(row_bytes);
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("nsh shader picture upload"),
                size: bytes,
                usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: true,
            });
            {
                let mut mapped = buffer
                    .slice(..)
                    .get_mapped_range_mut()
                    .expect("a buffer mapped at creation maps its whole range");
                let start = y as usize * stride as usize;
                if stride == pitch {
                    mapped.copy_from_slice(&pixels[start..start + bytes as usize]);
                } else {
                    let row_bytes = row_bytes as usize;
                    for row in 0..rows as usize {
                        let src = start + row * stride as usize;
                        let dst = row * pitch as usize;
                        mapped
                            .slice(dst..dst + row_bytes)
                            .copy_from_slice(&pixels[src..src + row_bytes]);
                    }
                }
            }
            buffer.unmap();
            encoder.copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(pitch),
                        rows_per_image: Some(rows),
                    },
                },
                wgpu::TexelCopyTextureInfo {
                    origin: wgpu::Origin3d { x: 0, y, z: 0 },
                    ..texture.as_image_copy()
                },
                wgpu::Extent3d {
                    width,
                    height: rows,
                    depth_or_array_layers: 1,
                },
            );
        }
        self.submit(Submission::transfer(encoder));
    }

    /// The worker's queue, its thread started the first time.
    fn worker(&self) -> Option<&mpsc::Sender<Job>> {
        self.worker
            .get_or_init(|| {
                let (tx, rx) = mpsc::channel::<Job>();
                let device = self.device.clone();
                let cache = self.cache.clone();
                let spawned = std::thread::Builder::new()
                    .name("nsh-shader-pipelines".into())
                    .spawn(move || {
                        // Ends once the renderer (the sender) is dropped.
                        while let Ok(job) = rx.recv() {
                            compile(&device, &cache, job);
                        }
                    });
                match spawned {
                    Ok(_) => Some(tx),
                    Err(e) => {
                        log::warn!("shaders: no thread to compile pipelines on ({e})");
                        None
                    }
                }
            })
            .as_ref()
    }
}

/// Compiles `job`'s pipeline into `cache` (on the renderer's worker) and
/// tells the backend ([`Renderer::on_pipeline_ready`]). The error scope is
/// this thread's: what it catches is this pipeline's alone.
fn compile(device: &wgpu::Device, cache: &Cache, job: Job) {
    let Job {
        shader,
        format,
        layout,
    } = job;
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("nsh shader"),
        source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(shader.wgsl())),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("nsh shader"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("nsh_vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("nsh_fragment"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let pipeline = match pollster::block_on(scope.pop()) {
        Some(e) => {
            log::warn!(target: "js", "a shader the GPU refused: {e}");
            None
        }
        None => Some(Arc::new(pipeline)),
    };
    cache
        .pipelines
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert((shader.hash(), format), Compiled::Done(pipeline));
    cache.done.notify_all();
    let ready = cache
        .ready
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if let Some(ready) = ready {
        ready();
    }
}

/// Which bind group layout a layer's program takes.
fn layout_index(layer: &ShaderLayer) -> usize {
    usize::from(layer.shader.uniform_size() > 0)
        + 2 * usize::from(!layer.shader.inputs().is_empty())
}

fn picture_descriptor(
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: Some("nsh shader picture"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    }
}

/// Why a picture of `len` bytes cannot be uploaded as `height` rows of
/// `width` pixels `stride` bytes apart: a wrong size would be a GPU
/// validation error outside any error scope.
fn picture_fits(
    renderer: &Renderer,
    len: usize,
    width: u32,
    height: u32,
    stride: u32,
) -> Result<(), String> {
    let max = renderer.device.limits().max_texture_dimension_2d;
    if width > max || height > max {
        return Err(format!("larger than the device's {max} pixels a side"));
    }
    let row = u64::from(width) * 4;
    if u64::from(stride) < row {
        return Err(format!("{stride} bytes a row hold no {width} pixels"));
    }
    let needed = u64::from(stride) * u64::from(height - 1) + row;
    if (len as u64) < needed {
        return Err(format!("{len} bytes hold no {needed}"));
    }
    Ok(())
}

/// A picture the platform gave, on the GPU.
struct Picture {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
}

/// The buffers of a view's uniforms and the bind group naming them.
struct Bindings {
    builtins: wgpu::Buffer,
    uniforms: Option<wgpu::Buffer>,
    group: wgpu::BindGroup,
    /// The layout it was made for.
    layout: usize,
    /// The uniforms' size it was made for.
    size: u32,
}

/// The clock of `nsh.time`: seconds while it runs, kept while it is paused.
#[derive(Debug, Default, Clone, Copy)]
struct Clock {
    /// Since when it runs (`None`: paused or not started).
    since: Option<Instant>,
    /// The time it showed when it last stopped.
    kept: Duration,
    /// Next time-driven frame in seconds on this clock, for a capped fill.
    next: f64,
}

impl Clock {
    fn elapsed(&self, now: Instant) -> Duration {
        let running = self
            .since
            .map_or(Duration::ZERO, |s| now.saturating_duration_since(s));
        self.kept + running
    }

    fn due(&self, now: Instant) -> bool {
        // Display timestamps round fractional periods to whole nanoseconds.
        self.elapsed(now).as_secs_f64() + 1e-9 >= self.next
    }

    fn submitted(&mut self, now: Instant, hz: f32, changed: bool) {
        // Advance from the deadline so 60 Hz on a 144 Hz display alternates
        // two and three ticks. Rebase after a change or a missed interval:
        // never submit a burst of frames to catch up.
        let time = self.elapsed(now).as_secs_f64();
        let step = f64::from(hz).recip();
        if changed || time >= self.next + step {
            self.next = time;
        }
        self.next += step;
    }
}

/// How a call to [`ShaderView::update_size`] changed the view's geometry.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeChange {
    /// Same size and scale as before.
    Unchanged,
    /// New non-zero size or scale.
    Resized,
    /// Collapsed to zero pixels: frames and active transitions were retired.
    Collapsed,
}

/// A shader view's state on the main thread: what it shows, at what size,
/// and its frames.
#[derive(Default)]
pub struct ShaderView {
    layer: Option<Arc<ShaderLayer>>,
    /// The uniforms with the animated slots written in.
    words: Vec<u32>,
    /// The uniforms' bytes the last frame was written with
    /// ([`frame_uniform_bytes`]).
    uniform_bytes: Option<Arc<[u8]>>,
    /// `None` until the platform first supplies its geometry.
    layout: Option<(Size<Points>, f32)>,
    clock: Clock,
    /// Something it reads changed since the last frame rendered.
    dirty: bool,
    /// The last [`Self::render`] found its pipeline compiling.
    compiling: bool,
    /// Last fill source installation whose refusal the backend was told of.
    refused_revision: u64,
    /// Last source installation whose first frame was submitted.
    drawn_revision: u64,
    /// Android: the source installation of the last frame sent to the
    /// presenting thread.
    #[cfg(target_os = "android")]
    sent_revision: u64,
    /// A first frame the backend was not told of yet ([`Self::take_first_frame`]).
    first_frame: Option<u64>,
    bindings: Option<Bindings>,
    /// Where its frames go, and the last one read back.
    frames: FrameTarget,
    /// The pictures the platform gave, by [`ShaderInput::index`].
    pictures: [Option<Picture>; 4],
    /// The pictures changed since the bind group was made.
    pictures_changed: bool,
    /// `nsh.progress` as an animated value moved it.
    progress: Option<f32>,
    /// The transition running: since when and for how long.
    transition: Option<(Instant, Duration)>,
    /// It runs backwards: `nsh.progress` goes from 1 to 0.
    backwards: bool,
    /// The run was turned around ([`Self::reverse_transition`]): its `to`
    /// picture stays as it was, whatever the platform gives.
    to_held: bool,
}

impl ShaderView {
    /// Shows `layer` (`None`: nothing). The animated slots keep the values
    /// written into them while the program and bindings stay.
    pub fn set_layer(&mut self, layer: Option<Arc<ShaderLayer>>) {
        let same_program = match (&self.layer, &layer) {
            (Some(a), Some(b)) => a.shader == b.shader && a.slots == b.slots && a.nodes == b.nodes,
            _ => false,
        };
        match &layer {
            Some(l) if same_program => {
                // Constant words from the new layer, animated ones kept.
                let mut words = l.uniforms.to_vec();
                for slot in &l.slots {
                    let n = slot_len(slot.kind);
                    let at = slot.word as usize;
                    if let (Some(dst), Some(src)) =
                        (words.get_mut(at..at + n), self.words.get(at..at + n))
                    {
                        dst.copy_from_slice(src);
                    }
                }
                self.words = words;
            }
            Some(l) => self.words = l.uniforms.to_vec(),
            None => {
                self.words.clear();
                self.uniform_bytes = None;
                self.frames.clear_frame();
                self.compiling = false;
            }
        }
        let paused = layer.as_ref().is_none_or(|l| l.paused);
        let now = Instant::now();
        match (paused, self.clock.since) {
            (true, Some(since)) => {
                self.clock.kept += now.saturating_duration_since(since);
                self.clock.since = None;
            }
            (false, None) => self.clock.since = Some(now),
            _ => {}
        }
        if !same_program {
            self.bindings = None;
            self.progress = None;
        }
        if layer.is_none() {
            self.pictures = Default::default();
            self.transition = None;
        }
        self.layer = layer;
        if self.collapsed() {
            self.frames.clear_frame();
            self.finish_transition();
            self.compiling = false;
            self.dirty = false;
        } else {
            self.dirty = self.active();
        }
    }

    /// Takes the picture of `input` the platform made: `height` rows of
    /// `width` premultiplied pixels in the renderer's format, `stride`
    /// bytes apart, covering the box and [`Self::overflow`] points beyond
    /// each side. `None` lets it go (it reads transparent), and so does a
    /// picture whose bytes do not hold its rows or that is larger than the
    /// device's textures (with a warning).
    pub fn set_input(
        &mut self,
        renderer: &Renderer,
        input: ShaderInput,
        picture: Option<(&[u8], u32, u32, u32)>,
    ) {
        let picture =
            picture
                .filter(|p| p.1 > 0 && p.2 > 0)
                .filter(|&(pixels, width, height, stride)| {
                    match picture_fits(renderer, pixels.len(), width, height, stride) {
                        Ok(()) => true,
                        Err(why) => {
                            log::warn!(
                                "a shader's {} picture, {width} × {height}: {why}",
                                input.function()
                            );
                            false
                        }
                    }
                });
        if self.to_held && input == ShaderInput::To && self.transition.is_some() {
            return;
        }
        let slot = &mut self.pictures[input.index()];
        let Some((pixels, width, height, stride)) = picture else {
            if slot.take().is_some() {
                self.pictures_changed = true;
                self.dirty = true;
            }
            return;
        };
        let format = texture_format(renderer.format);
        if picture_slot(renderer, slot, width, height, format) {
            self.pictures_changed = true;
        }
        let picture = slot.as_ref().expect("a picture");
        renderer.write_picture(&picture.texture, pixels, stride);
        self.dirty = true;
    }

    /// Takes the frame it shows as the picture of `input` (a transition
    /// that starts over a running one starts from where it is); `false`
    /// when it shows none. On the GPU when the frame is on a surface.
    pub fn set_input_from_frame(&mut self, renderer: &Renderer, input: ShaderInput) -> bool {
        if self.to_held && input == ShaderInput::To && self.transition.is_some() {
            return true;
        }
        #[cfg(any(target_vendor = "apple", windows))]
        if let Some(texture) = self.frames.shown_texture() {
            let (width, height) = (texture.width(), texture.height());
            let slot = &mut self.pictures[input.index()];
            if picture_slot(renderer, slot, width, height, texture.format()) {
                self.pictures_changed = true;
            }
            let picture = slot.as_ref().expect("a picture");
            let mut encoder = renderer
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            encoder.copy_texture_to_texture(
                texture.as_image_copy(),
                picture.texture.as_image_copy(),
                texture.size(),
            );
            renderer.submit(Submission::transfer(encoder));
            self.dirty = true;
            return true;
        }
        if self.frames.frame().width == 0 {
            return false;
        }
        let frame = self.frames.take_frame();
        let (width, height) = (frame.width, frame.height);
        self.set_input(
            renderer,
            input,
            Some((&frame.tight(), width, height, width * 4)),
        );
        self.frames.restore_frame(frame);
        true
    }

    /// Whether it has the picture of `input`.
    pub fn has_input(&self, input: ShaderInput) -> bool {
        self.pictures[input.index()].is_some()
    }

    /// Starts a transition: `nsh.progress` goes from 0 to 1 over
    /// `duration` from `now` (the platform gives the `from` picture first).
    pub fn start_transition(&mut self, duration: Duration, now: Instant) {
        if self.collapsed() {
            self.finish_transition();
            return;
        }
        self.transition = Some((now, duration));
        self.backwards = false;
        self.to_held = false;
        self.dirty = true;
    }

    /// Turns the running transition around from where it is: `nsh.progress`
    /// goes back the way it came at the same pace, the `from` picture stays,
    /// and the `to` picture is held as it is while the run goes back toward
    /// `from` (the children have gone back already). Turning it around again
    /// lets `to` follow the children once more. `false`: none runs at `now`
    /// (or it has no `to` picture yet), and nothing changed.
    pub fn reverse_transition(&mut self, now: Instant) -> bool {
        let Some((since, duration)) = self.transition else {
            return false;
        };
        let elapsed = now.saturating_duration_since(since);
        if elapsed >= duration || self.collapsed() || !self.has_input(ShaderInput::To) {
            return false;
        }
        // A clock may not reach back past the computer's start (Windows): a
        // longer run starts over.
        let since = now.checked_sub(duration - elapsed).unwrap_or(now);
        self.transition = Some((since, duration));
        self.backwards = !self.backwards;
        self.to_held = !self.to_held;
        self.dirty = true;
        true
    }

    /// Starts a transition that runs backwards, `nsh.progress` from 1 to 0
    /// (a page that leaves, a dialog that closes: the same shader as their
    /// coming, the other way).
    pub fn start_transition_backwards(&mut self, duration: Duration, now: Instant) {
        self.start_transition(duration, now);
        if self.transition.is_some() {
            self.backwards = true;
        }
    }

    /// Whether a transition has been started and not yet finished.
    #[doc(hidden)]
    pub fn has_transition(&self) -> bool {
        self.transition.is_some()
    }

    /// Whether a transition is running at `now` without mutating state.
    #[doc(hidden)]
    pub fn is_transitioning(&self, now: Instant) -> bool {
        self.transition
            .is_some_and(|(since, duration)| now.saturating_duration_since(since) < duration)
    }

    /// When the running transition ends, if one is active.
    #[doc(hidden)]
    pub fn transition_end(&self) -> Option<Instant> {
        self.transition.map(|(since, duration)| since + duration)
    }

    /// Whether a transition runs at `now`; one that ended lets its `from`
    /// picture go (the children then show as they are).
    pub fn transitioning(&mut self, now: Instant) -> bool {
        match self.transition {
            Some((since, duration)) if now.saturating_duration_since(since) < duration => true,
            Some(_) => {
                self.finish_transition();
                false
            }
            None => false,
        }
    }

    /// Ends a running transition and releases the picture it replaced. Returns
    /// whether a transition was active.
    #[doc(hidden)]
    pub fn finish_transition(&mut self) -> bool {
        if self.transition.take().is_none() {
            return false;
        }
        self.to_held = false;
        self.pictures[ShaderInput::From.index()] = None;
        self.pictures_changed = true;
        true
    }

    /// Whether the platform shows the frames instead of the children: an
    /// effect and a screen effect always, a transition while one runs.
    pub fn replaces_children(&mut self, now: Instant) -> bool {
        match self.layer.as_ref().map(|l| l.role) {
            Some(ShaderRole::Effect | ShaderRole::Screen) => true,
            Some(ShaderRole::Transition | ShaderRole::ScreenTransition) => self.transitioning(now),
            _ => false,
        }
    }

    /// How far beyond the box its frames reach, in points.
    pub fn overflow(&self) -> Points {
        self.layer.as_ref().map_or(Points::ZERO, |l| l.overflow)
    }

    fn progress_at(&self, now: Instant) -> f32 {
        if let Some((since, duration)) = self.transition {
            let t = now.saturating_duration_since(since).as_secs_f32();
            let p = (t / duration.as_secs_f32().max(f32::MIN_POSITIVE)).clamp(0.0, 1.0);
            return if self.backwards { 1.0 - p } else { p };
        }
        self.progress
            .or_else(|| self.layer.as_ref().map(|l| l.progress.0))
            .unwrap_or(0.0)
    }

    /// The layer it shows.
    pub fn layer(&self) -> Option<&Arc<ShaderLayer>> {
        self.layer.as_ref()
    }

    /// Writes animated slot `slot`'s value ([`ShaderLayer::write_slot`]).
    pub fn set_slot(&mut self, slot: u16, value: AnimationValue) {
        let Some(layer) = &self.layer else { return };
        let Some(s) = layer.slots.get(slot as usize) else {
            return;
        };
        if s.word == PROGRESS_WORD {
            let progress = value.number();
            if self.progress != Some(progress) {
                self.progress = Some(progress);
                self.dirty = true;
            }
            return;
        }
        // Only the words the slot writes can change (at most 4, an `Rgba`):
        // those are compared, rather than all the uniforms copied, on every
        // frame its value moves.
        let len = self.words.len();
        let at = (s.word as usize).min(len);
        let end = (s.word as usize).saturating_add(slot_len(s.kind)).min(len);
        let mut saved = [0; 4];
        let saved = &mut saved[..end - at];
        saved.copy_from_slice(&self.words[at..end]);
        layer.write_slot(&mut self.words, slot, value);
        if self.words[at..end] != *saved {
            self.dirty = true;
        }
    }

    /// The view's size in points and the pixels per point it shows at.
    ///
    /// When either pixel dimension collapses to zero, any displayed or
    /// in-flight frame and any running transition are retired synchronously.
    /// Use [`Self::update_size`] when the caller needs to observe [`SizeChange`].
    pub fn set_size(&mut self, size: Size<Points>, scale: f32) {
        let _ = self.update_size(size, scale);
    }

    /// Updates the view's size in points and display scale, returning how its
    /// geometry changed.
    ///
    /// When either pixel dimension collapses to zero, any displayed or
    /// in-flight frame and any running transition are retired synchronously.
    #[doc(hidden)]
    pub fn update_size(&mut self, size: Size<Points>, scale: f32) -> SizeChange {
        let layout = Some((size, scale));
        if self.layout == layout {
            return SizeChange::Unchanged;
        }
        self.layout = layout;
        if self.collapsed() {
            self.frames.clear_frame();
            self.finish_transition();
            self.dirty = false;
            self.compiling = false;
            return SizeChange::Collapsed;
        }
        if self.active() {
            self.dirty = true;
        }
        SizeChange::Resized
    }

    /// Whether this view renders frames now: a fill, effect, or screen effect
    /// whenever mounted; a transition only while one runs.
    fn active(&self) -> bool {
        match self.layer.as_ref().map(|l| l.role) {
            Some(ShaderRole::Transition | ShaderRole::ScreenTransition) => {
                self.transition.is_some()
            }
            Some(_) => true,
            None => false,
        }
    }

    /// Whether a known size has zero area in pixels.
    #[doc(hidden)]
    pub fn is_collapsed(&self) -> bool {
        self.collapsed()
    }

    /// Whether a known size has zero area in pixels.
    fn collapsed(&self) -> bool {
        self.layout.is_some_and(|(size, scale)| {
            let (width, height) = self.pixels_for(size, scale);
            width == 0 || height == 0
        })
    }

    /// Whether a call to [`Self::render`] has something to do: a frame to
    /// render (something changed, or its time runs) or one to collect.
    pub fn wants_frame(&self) -> bool {
        self.due() || (self.layer.is_some() && !self.collapsed() && self.pending())
    }

    /// Whether [`Self::render`] needs display ticks: something changed, or
    /// its time runs ([`Self::animates`]). One that is only
    /// [`Self::pending`] waits for the GPU ([`Renderer::when_done`]); one
    /// whose pipeline compiles stays due ([`Self::compiling`]).
    pub fn due(&self) -> bool {
        self.active() && !self.collapsed() && (self.dirty || self.time_runs())
    }

    /// Whether its frames change with time alone: it reads `nsh.time` and
    /// is not paused, or a transition runs. Keep the display clock running
    /// even between frames of a fill with a frame rate limit.
    pub fn animates(&self) -> bool {
        self.active() && !self.collapsed() && self.time_runs()
    }

    fn time_runs(&self) -> bool {
        let Some(layer) = &self.layer else {
            return false;
        };
        (layer.shader.animated() && !layer.paused) || self.transition.is_some()
    }

    /// Whether it waits for its shader's pipeline, which the renderer's
    /// worker compiles: it stays [`Self::due`], and renders nothing until
    /// the pipeline is ready ([`Renderer::on_pipeline_ready`]).
    pub fn compiling(&self) -> bool {
        self.active() && !self.collapsed() && self.compiling
    }

    /// Whether a frame is on its way back from the GPU.
    pub fn pending(&self) -> bool {
        self.frames.pending()
    }

    /// The last frame collected (empty until one is, and while its frames
    /// go to surfaces; on Windows its serial still counts the frames shown
    /// on shared textures).
    pub fn frame(&self) -> &Frame {
        self.frames.frame()
    }

    /// Renders its frames into IOSurfaces the backend shows as they are
    /// (`surface`) rather than reading them back into [`Self::frame`]: the
    /// window server matches their colours on the GPU, and no pixels come
    /// back to the CPU. Where the device is not Metal's, frames are read
    /// back as before. `false` reads them back again; the next
    /// [`Self::render`] renders a frame.
    ///
    /// Windows: into textures shared with the backend's Direct3D 11 device
    /// (`surface`). Where the device is not Direct3D 12's, frames are read
    /// back as before; a backend that cannot open a shared texture (another
    /// adapter, no shared fences) passes `false`.
    #[cfg(any(target_vendor = "apple", windows))]
    pub fn show_on_surfaces(&mut self, on: bool) {
        if self.frames.show_on_surfaces(on) {
            self.dirty = true;
        }
    }

    /// Android: renders its frames into `window` (an `ANativeWindow` of a
    /// `TextureView`'s `SurfaceTexture`, which the caller keeps alive while
    /// it is set) and presents them there, with no read-back; `None` reads
    /// them back again. `false` when no surface could be made on it, which
    /// leaves it reading frames back. The next [`Self::render`] renders.
    ///
    /// # Safety
    ///
    /// `window` must stay valid until it is replaced or the view dropped.
    #[cfg(target_os = "android")]
    pub unsafe fn show_on_window(
        &mut self,
        renderer: &Renderer,
        window: Option<std::ptr::NonNull<std::ffi::c_void>>,
    ) -> bool {
        self.dirty = true;
        match window {
            // SAFETY: as the caller promises.
            Some(window) => unsafe {
                self.frames
                    .show_on_window(&renderer.instance, Arc::clone(&renderer.lost), window)
            },
            None => {
                self.frames.drop_window();
                true
            }
        }
    }

    /// Android: whether its frames go to a window ([`Self::show_on_window`]).
    #[cfg(target_os = "android")]
    pub fn on_window(&self) -> bool {
        self.frames.on_window()
    }

    /// Windows: the texture of the last frame collected, while its frames go
    /// to textures ([`Self::show_on_surfaces`]): premultiplied BGRA pixels,
    /// the size of the box and its overflow. A new one each time
    /// [`Self::render`] says the frame is new. Each call is a draw: the
    /// backend signals the value returned once its frame is submitted.
    #[cfg(windows)]
    pub fn surface(&self) -> Option<SharedTexture> {
        self.frames.surface()
    }

    /// The surface of the last frame collected, while its frames go to
    /// surfaces ([`Self::show_on_surfaces`]): premultiplied `'BGRA'`
    /// pixels in sRGB, the size of the box and its overflow. A new one
    /// each time [`Self::render`] says the frame is new.
    #[cfg(target_vendor = "apple")]
    pub fn surface(&self) -> Option<&objc2_io_surface::IOSurfaceRef> {
        self.frames.surface()
    }

    /// Collects a frame that came back without rendering another; `true`
    /// when [`Self::frame`] is new or cleared. A page's or a dialog's overlay
    /// whose transition ended shows the frames still on their way this way.
    pub fn collect_frame(&mut self, renderer: &Renderer) -> bool {
        if self.collapsed() {
            return self.frames.clear_frame();
        }
        // The thread that presents to windows polls for them: here it could
        // wait for a submission there.
        #[cfg(target_os = "android")]
        let poll = !self.on_window();
        #[cfg(not(target_os = "android"))]
        let poll = true;
        if poll {
            let _ = renderer.device.poll(wgpu::PollType::Poll);
        }
        let collected = self.frames.collect();
        #[cfg(target_os = "android")]
        if collected && self.on_window() {
            self.drew(self.sent_revision);
        }
        if collected && let Some(guard) = &renderer.vulkan_guard {
            guard.note_frame_succeeded();
        }
        collected
    }

    /// Renders a frame if one is due and collects one that came back;
    /// `true` when [`Self::frame`] is new or cleared. `now` is the frame
    /// clock's time.
    pub fn render(&mut self, renderer: &Renderer, now: Instant) -> bool {
        self.render_with_refusal(renderer, now, &mut |_| {})
    }

    /// Renders as [`Self::render`] does. The first time the device refuses a
    /// mounted fill's pipeline, reports that source installation to the backend.
    pub fn render_with_refusal(
        &mut self,
        renderer: &Renderer,
        now: Instant,
        refused: &mut dyn FnMut(u64),
    ) -> bool {
        let Some(layer) = self.layer.clone() else {
            return false;
        };
        let Some((box_size, box_scale)) = self.layout else {
            return false;
        };
        #[cfg(target_os = "android")]
        if self.frames.take_missed() {
            self.dirty = true;
        }
        let running = self.transitioning(now);
        let (width, height) = self.pixels_for(box_size, box_scale);
        if width == 0 || height == 0 {
            self.dirty = false;
            self.compiling = false;
            return self.frames.clear_frame();
        }
        // A pending readback can be ready before the next time-driven
        // frame. Keep collecting it even on ticks that submit nothing.
        if !self.dirty && !running && layer.frame_rate.is_some() && !self.clock.due(now) {
            return self.pending() && self.collect_frame(renderer);
        }
        let collected = self.collect_frame(renderer);
        if !self.active() {
            self.dirty = false;
            self.compiling = false;
            return collected;
        }
        let due = self.dirty || (layer.shader.animated() && !layer.paused) || running;
        let progress = self.progress_at(now);
        if !due {
            return collected;
        }
        // On surfaces where asked and possible (else read back); none free:
        // the frame is skipped.
        #[cfg(target_os = "android")]
        self.frames
            .configure_window(&renderer.adapter, &renderer.device, width, height);
        let Some(format) =
            self.frames
                .surface_format(&renderer.device, renderer.format, width, height)
        else {
            return collected;
        };
        let Some(pipeline) = self.ready_pipeline(renderer.pipeline(&layer, format), refused) else {
            return collected;
        };
        #[cfg(target_os = "android")]
        let window = self.frames.window_frame(width, height);
        #[cfg(target_os = "android")]
        if window.is_none() && self.on_window() {
            // Its last frame is on its way: skip this one.
            return collected;
        }
        #[cfg(target_os = "android")]
        let to_window = window.is_some();
        #[cfg(not(target_os = "android"))]
        let to_window = false;
        // None free: the GPU is behind, skip this frame.
        let destination = if to_window {
            None
        } else {
            let destination =
                self.frames
                    .destination(&renderer.device, renderer.format, width, height);
            if destination.is_none() {
                return collected;
            }
            destination
        };
        let size = layer.shader.uniform_size();
        let layout = layout_index(&layer);
        if std::mem::take(&mut self.pictures_changed)
            || self
                .bindings
                .as_ref()
                .is_none_or(|b| b.size != size || b.layout != layout)
        {
            self.bindings = Some(bindings(renderer, size, layout, &self.pictures));
        }
        let bindings = self.bindings.as_ref().expect("bindings");
        let overflow = layer.overflow;
        let scale = width as f32 / (box_size.width.0 + 2.0 * overflow.0).max(f32::MIN_POSITIVE);
        let time = self.clock.elapsed(now).as_secs_f32();
        // Written with the frame, wherever it is submitted.
        let writes = Writes {
            builtins: Some((
                bindings.builtins.clone(),
                builtin_bytes(builtins(
                    box_size,
                    time,
                    scale,
                    Percentage(progress),
                    overflow,
                )),
            )),
            uniforms: bindings.uniforms.as_ref().map(|buffer| {
                let bytes = frame_uniform_bytes(&mut self.uniform_bytes, &self.words);
                (buffer.clone(), bytes)
            }),
        };
        if let Some(destination) = destination {
            let mut encoder = renderer
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            let view = self.frames.view(destination);
            draw(&mut encoder, view, &pipeline, &bindings.group);
            self.frames.submit_on(
                &renderer.queue,
                Some(&|frame| renderer.submit(frame)),
                destination,
                encoder,
                writes,
            );
        } else {
            #[cfg(target_os = "android")]
            if let Some(window) = window {
                let frame = ShaderFrame {
                    window,
                    pipeline,
                    group: bindings.group.clone(),
                    writes,
                };
                (renderer.frames.lock())
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(frame);
            }
        }
        if let Some(hz) = layer.frame_rate {
            self.clock.submitted(now, hz, self.dirty);
        }
        self.dirty = false;
        let revision = layer.source_revision;
        #[cfg(target_os = "android")]
        if to_window {
            // Drawn once the thread presented it, which a later tick collects.
            self.sent_revision = revision;
            return collected;
        }
        self.drew(revision);
        let _ = renderer.device.poll(wgpu::PollType::Poll);
        let after_submit = self.frames.collect();
        if after_submit && let Some(guard) = &renderer.vulkan_guard {
            guard.note_frame_succeeded();
        }
        after_submit || collected
    }

    /// A frame of source installation `revision` was drawn.
    fn drew(&mut self, revision: u64) {
        if revision != 0 && self.drawn_revision != revision {
            self.drawn_revision = revision;
            self.first_frame = Some(revision);
        }
    }

    /// The source revision whose first frame [`Self::render`] drew since the
    /// last call, once: the backend reports it with
    /// [`EngineControl::shader_first_frame`](crate::EngineControl::shader_first_frame)
    /// (`onReady`). It shows within a display frame or two.
    pub fn take_first_frame(&mut self) -> Option<u64> {
        self.first_frame.take()
    }

    fn ready_pipeline(
        &mut self,
        pipeline: Pipeline,
        refused: &mut dyn FnMut(u64),
    ) -> Option<Arc<wgpu::RenderPipeline>> {
        self.compiling = matches!(pipeline, Pipeline::Compiling);
        match pipeline {
            Pipeline::Ready(pipeline) => Some(pipeline),
            Pipeline::Compiling => None,
            Pipeline::Refused => {
                self.dirty = false;
                if let Some(layer) = &self.layer
                    && layer.role == ShaderRole::Fill
                    && layer.source_revision != 0
                    && self.refused_revision != layer.source_revision
                {
                    self.refused_revision = layer.source_revision;
                    refused(layer.source_revision);
                }
                None
            }
        }
    }

    /// The frame's size in pixels: the box and the overflow around it, at
    /// the layer's `render_scale` of the view's scale (at least a pixel a
    /// side).
    #[cfg(test)]
    fn pixels(&self) -> (u32, u32) {
        self.layout
            .map_or((0, 0), |(size, scale)| self.pixels_for(size, scale))
    }

    fn pixels_for(&self, size: Size<Points>, scale: f32) -> (u32, u32) {
        if size.width.0 <= 0.0 || size.height.0 <= 0.0 {
            return (0, 0);
        }
        let grow = 2.0 * self.overflow().0;
        let (w, h) = (size.width.0 + grow, size.height.0 + grow);
        let render_scale = self.layer.as_ref().map_or(1.0, |l| l.render_scale);
        let mut scale = scale.max(0.0) * render_scale;
        let side = w.max(h) * scale;
        if side > MAX_SIDE as f32 {
            scale *= MAX_SIDE as f32 / side;
        }
        let side = |n: f32| {
            let pixels = (n * scale).round() as u32;
            if render_scale < 1.0 && scale > 0.0 {
                pixels.max(1)
            } else {
                pixels
            }
        };
        (side(w), side(h))
    }
}

/// Makes `slot` a picture of `width` × `height` pixels in `format` unless
/// it is one; `true` when it made one (the bind group is stale).
fn picture_slot(
    renderer: &Renderer,
    slot: &mut Option<Picture>,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
) -> bool {
    if slot
        .as_ref()
        .is_some_and(|p| (p.width, p.height, p.format) == (width, height, format))
    {
        return false;
    }
    let texture = renderer
        .device
        .create_texture(&picture_descriptor(format, width, height));
    let view = texture.create_view(&Default::default());
    *slot = Some(Picture {
        texture,
        view,
        width,
        height,
        format,
    });
    true
}

fn bindings(
    renderer: &Renderer,
    size: u32,
    layout: usize,
    pictures: &[Option<Picture>; 4],
) -> Bindings {
    let buffer = |size: u32| {
        renderer.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("nsh shader uniforms"),
            size: u64::from(size),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    let builtins = buffer(32);
    let uniforms = (size > 0).then(|| buffer(size));
    let mut entries = vec![wgpu::BindGroupEntry {
        binding: 0,
        resource: builtins.as_entire_binding(),
    }];
    if let Some(u) = &uniforms {
        entries.push(wgpu::BindGroupEntry {
            binding: 1,
            resource: u.as_entire_binding(),
        });
    }
    if layout >= 2 {
        entries.push(wgpu::BindGroupEntry {
            binding: 2,
            resource: wgpu::BindingResource::Sampler(&renderer.sampler),
        });
        for input in ShaderInput::ALL {
            let view = pictures[input.index()]
                .as_ref()
                .map_or(&renderer.empty, |p| &p.view);
            entries.push(wgpu::BindGroupEntry {
                binding: 3 + input.index() as u32,
                resource: wgpu::BindingResource::TextureView(view),
            });
        }
    }
    let group = renderer
        .device
        .create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &renderer.layouts[layout],
            entries: &entries,
        });
    Bindings {
        builtins,
        uniforms,
        group,
        layout,
        size,
    }
}

fn words_bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_ne_bytes()).collect()
}

/// Writes `words` into `bytes`, four bytes each.
fn write_words(bytes: &mut [u8], words: &[u32]) {
    for (to, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *to = word.to_ne_bytes();
    }
}

/// The built-ins' bytes, inline: they are new with every frame.
fn builtin_bytes(words: [u32; 8]) -> [u8; 32] {
    let mut bytes = [0; 32];
    write_words(&mut bytes, &words);
    bytes
}

/// The bytes of a frame's uniforms `words`, kept in `last` for the next
/// frame: the last frame's bytes written again in place once no frame on
/// its way holds them (Apple's submitting thread lets go of a frame's once
/// it wrote them), shared while they stay the same, else new ones. A frame
/// on its way keeps the values it was encoded with.
fn frame_uniform_bytes(last: &mut Option<Arc<[u8]>>, words: &[u32]) -> Arc<[u8]> {
    if let Some(bytes) = last
        && bytes.len() == std::mem::size_of_val(words)
    {
        if let Some(unique) = Arc::get_mut(bytes) {
            write_words(unique, words);
            return bytes.clone();
        }
        if bytes
            .as_chunks::<4>()
            .0
            .iter()
            .zip(words)
            .all(|(b, w)| *b == w.to_ne_bytes())
        {
            return bytes.clone();
        }
    }
    last.insert(Arc::from(words_bytes(words))).clone()
}

/// How many words a slot of `kind` writes ([`ShaderLayer::write_slot`]).
fn slot_len(kind: SlotKind) -> usize {
    match kind {
        SlotKind::F32 | SlotKind::I32 | SlotKind::U32 => 1,
        SlotKind::Rgb => 3,
        SlotKind::Rgba => 4,
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::{
        Color,
        geometry::{px, size},
        shader::{Shader, UniformValue},
    };

    use super::*;

    fn layer(source: &str, uniforms: &[(&str, UniformValue)]) -> Arc<ShaderLayer> {
        let values: Vec<_> = uniforms
            .iter()
            .map(|(n, v)| ((*n).into(), v.clone()))
            .collect();
        let mut warnings = Vec::new();
        let layer = ShaderLayer::new(Shader::compile(source).unwrap(), &values, &mut warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        Arc::new(layer)
    }

    #[test]
    fn a_refused_pipeline_reports_once_per_mounted_fill_source() {
        fn lookup(view: &mut ShaderView, pipeline: Pipeline) -> Option<u64> {
            let mut revision = None;
            assert!(
                view.ready_pipeline(pipeline, &mut |r| revision = Some(r))
                    .is_none()
            );
            revision
        }

        let source = "struct Uniforms { x: f32 }\nfn shade(uv: vec2f) -> vec4f { return vec4f(uniforms.x); }";
        let fill = |revision, x| {
            let mut layer = layer(source, &[("x", UniformValue::Number(x))]);
            Arc::make_mut(&mut layer).source_revision = revision;
            Some(layer)
        };
        let mut view = ShaderView::default();
        view.set_layer(fill(1, 0.0));
        assert_eq!(lookup(&mut view, Pipeline::Compiling), None);
        assert_eq!(lookup(&mut view, Pipeline::Refused), Some(1));
        view.set_layer(fill(1, 1.0));
        assert_eq!(lookup(&mut view, Pipeline::Refused), None);

        let mut other = ShaderView::default();
        other.set_layer(fill(2, 0.0));
        assert_eq!(lookup(&mut other, Pipeline::Refused), Some(2));
        view.set_layer(None);
        view.set_layer(fill(3, 0.0));
        assert_eq!(lookup(&mut view, Pipeline::Refused), Some(3));

        let mut effect = layer(source, &[]);
        Arc::make_mut(&mut effect).role = ShaderRole::Effect;
        Arc::make_mut(&mut effect).source_revision = 4;
        view.set_layer(Some(effect));
        assert_eq!(lookup(&mut view, Pipeline::Refused), None);
    }

    #[test]
    fn a_frame_keeps_its_uniform_bytes_while_it_is_on_its_way() {
        let mut last = None;
        let first = frame_uniform_bytes(&mut last, &[1, 2]);
        assert_eq!(*first, *words_bytes(&[1, 2]));
        // A frame on its way keeps its bytes: new ones for new words...
        let second = frame_uniform_bytes(&mut last, &[3, 4]);
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(*first, *words_bytes(&[1, 2]));
        assert_eq!(*second, *words_bytes(&[3, 4]));
        // ...and the same ones while the words stay the same.
        let same = frame_uniform_bytes(&mut last, &[3, 4]);
        assert!(Arc::ptr_eq(&second, &same));
        // Once no frame holds them, they are written again in place.
        drop((first, second, same));
        let kept = last.as_ref().map(Arc::as_ptr);
        let third = frame_uniform_bytes(&mut last, &[5, 6]);
        assert_eq!(Some(Arc::as_ptr(&third)), kept);
        assert_eq!(*third, *words_bytes(&[5, 6]));
        // Another size: new bytes.
        drop(third);
        let fourth = frame_uniform_bytes(&mut last, &[7, 8, 9]);
        assert_eq!(*fourth, *words_bytes(&[7, 8, 9]));
    }

    #[test]
    fn shader_uniform_updates_keep_only_unchanged_bindings() {
        use UniformValue::{Animated, List, Number};
        let source = "struct Uniforms { level: f32, center: vec2f }\n\
            fn shade(uv: vec2f) -> vec4f { return vec4f(uniforms.center, uniforms.level, 1.0); }";
        let fill = |level: f32, x, y| {
            Some(layer(
                source,
                &[("level", Number(level)), ("center", List(vec![x, y]))],
            ))
        };
        let mut view = ShaderView::default();
        view.set_layer(fill(0.25, Animated(7), Number(0.5)));
        view.set_slot(0, AnimationValue::Number(0.75));
        view.set_layer(fill(1.0, Animated(7), Number(-0.0)));
        assert_eq!(
            view.words,
            [1.0f32.to_bits(), 0, 0.75f32.to_bits(), (-0.0f32).to_bits()]
        );
        // A different binding must not inherit its predecessor's value.
        view.set_layer(fill(1.0, Animated(8), Number(0.0)));
        assert_eq!(view.words[2], 0);
        view.set_slot(0, AnimationValue::Number(0.125));
        view.set_layer(fill(1.0, Number(0.25), Animated(8)));
        assert_eq!(view.words[2..], [0.25f32.to_bits(), 0]);
        view.set_slot(0, AnimationValue::Number(0.5));
        view.set_layer(fill(1.0, Number(0.25), Number(0.75)));
        assert_eq!(view.words[3], 0.75f32.to_bits());
        view.set_layer(Some(layer(
            "fn shade(uv: vec2f) -> vec4f { return vec4f(1.0); }",
            &[],
        )));
        assert!(view.words.is_empty());
    }

    #[test]
    fn an_animated_slot_dirties_the_view_only_when_its_words_change() {
        let mut view = ShaderView::default();
        view.set_layer(Some(layer(
            "struct Uniforms { x: f32, color: vec4f }\n\
             fn shade(uv: vec2f) -> vec4f { return uniforms.color * uniforms.x; }",
            &[
                ("x", UniformValue::Animated(3)),
                ("color", UniformValue::Animated(4)),
            ],
        )));
        let slots = view.layer().unwrap().slots.clone();
        let slot = |kind: SlotKind| slots.iter().position(|s| s.kind == kind).unwrap() as u16;
        let (x, color) = (slot(SlotKind::F32), slot(SlotKind::Rgba));
        view.dirty = false;
        view.set_slot(color, AnimationValue::Color(0x00ff00ff));
        assert!(view.dirty, "a new color");
        view.dirty = false;
        view.set_slot(color, AnimationValue::Color(0x00ff00ff));
        assert!(!view.dirty, "the same color");
        view.set_slot(color, AnimationValue::Color(0x00ff0080));
        assert!(view.dirty, "its alpha, the slot's last word");
        view.dirty = false;
        view.set_slot(x, AnimationValue::Number(0.5));
        assert!(view.dirty, "a new number");
        view.dirty = false;
        view.set_slot(x, AnimationValue::Number(0.5));
        assert!(!view.dirty, "the same number");
        view.set_slot(9, AnimationValue::Number(1.0));
        assert!(!view.dirty, "a slot it does not have");
    }

    /// An animated frame's main-thread work on its uniforms: a slot moved
    /// and the frame's writes, before (the uniforms copied to compare, a
    /// list of two writes with bytes of their own) and after (the slot's
    /// words compared, the built-ins inline, the uniform bytes reused):
    /// `cargo test --release -p nsh-engine --features shader --lib
    /// bench_animated_frame_writes -- --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark"]
    fn bench_animated_frame_writes() {
        use std::hint::black_box;
        const FRAMES: u32 = 1_000_000;
        let mut view = ShaderView::default();
        view.set_layer(Some(layer(
            "struct Uniforms { x: f32, color: vec4f }\n\
             fn shade(uv: vec2f) -> vec4f { return uniforms.color * uniforms.x; }",
            &[
                ("x", UniformValue::Number(0.5)),
                ("color", UniformValue::Animated(4)),
            ],
        )));
        let layer = view.layer().unwrap().clone();
        let color = layer
            .slots
            .iter()
            .position(|s| s.kind == SlotKind::Rgba)
            .unwrap() as u16;
        let nsh = |i: u32| {
            builtins(
                size(px(64.0), px(14.0)),
                i as f32 / 120.0,
                2.0,
                Percentage(0.0),
                Points::ZERO,
            )
        };
        let start = Instant::now();
        for i in 0..FRAMES {
            let before = view.words.clone();
            layer.write_slot(&mut view.words, color, AnimationValue::Color(i));
            let changed = before != view.words;
            let mut writes = vec![((), words_bytes(&nsh(i)))];
            writes.push(((), words_bytes(&view.words)));
            black_box((changed, writes));
        }
        let before = start.elapsed();
        let start = Instant::now();
        for i in 0..FRAMES {
            view.set_slot(color, AnimationValue::Color(i));
            let builtins = builtin_bytes(nsh(i));
            let uniforms = frame_uniform_bytes(&mut view.uniform_bytes, &view.words);
            black_box((builtins, uniforms));
        }
        let after = start.elapsed();
        let each = |d: Duration| d.as_secs_f64() * 1e9 / f64::from(FRAMES);
        eprintln!(
            "animated frame writes, {FRAMES} frames: before {:.1} ns, after {:.1} ns a frame",
            each(before),
            each(after)
        );
    }

    /// Renders until a frame comes back (the GPU answers within a second).
    fn frame(view: &mut ShaderView, renderer: &Renderer) -> Frame {
        frame_at(view, renderer, Instant::now())
    }

    fn frame_at(view: &mut ShaderView, renderer: &Renderer, now: Instant) -> Frame {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if view.render(renderer, now) {
                return view.frame().clone();
            }
            let _ = renderer.device.poll(wgpu::PollType::wait_indefinitely());
        }
        panic!("no frame");
    }

    /// Asks for the view's pipeline and waits for the worker to compile
    /// it: the next [`ShaderView::render`] draws.
    fn prepare(view: &mut ShaderView, renderer: &Renderer) {
        let _ = view.render(renderer, Instant::now());
        assert!(
            renderer.wait_for_pipelines(Duration::from_secs(5)),
            "compiled"
        );
    }

    fn pixel(frame: &Frame, x: u32, y: u32) -> [u8; 4] {
        let at = (y * frame.stride + x * 4) as usize;
        frame.pixels[at..at + 4].try_into().unwrap()
    }

    #[test]
    fn renders_uniforms_and_premultiplies() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.set_size(size(px(4.0), px(2.0)), 2.0);
        view.set_layer(Some(layer(
            "struct Uniforms { color: vec4f, split: f32 }\n\
             fn shade(uv: vec2f) -> vec4f {\n\
               if (uv.x < uniforms.split) { return uniforms.color; }\n\
               return vec4f(0.0, 0.0, 1.0, 0.5);\n\
             }",
            &[
                ("color", UniformValue::Color(Color(0xff0000ff))),
                ("split", UniformValue::Number(0.5)),
            ],
        )));
        let f = frame(&mut view, &renderer);
        assert_eq!((f.width, f.height), (8, 4));
        assert_eq!(pixel(&f, 0, 0), [255, 0, 0, 255]);
        // Straight blue at half alpha, premultiplied.
        let right = pixel(&f, 7, 3);
        assert_eq!([right[0], right[1]], [0, 0], "{right:?}");
        assert!((127..=128).contains(&right[2]) && (127..=128).contains(&right[3]));
        assert!(!view.wants_frame(), "a still shader renders once");
        // An animated slot draws again with its new value.
        let animated = layer(
            "struct Uniforms { color: vec4f }\nfn shade(uv: vec2f) -> vec4f { return uniforms.color; }",
            &[("color", UniformValue::Animated(3))],
        );
        view.set_layer(Some(animated));
        view.set_slot(0, AnimationValue::Color(0x00ff00ff));
        let f = frame(&mut view, &renderer);
        assert_eq!(pixel(&f, 3, 1), [0, 255, 0, 255]);
    }

    #[test]
    fn clearing_retires_pending_readback_before_rebinding() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.set_size(size(px(2.0), px(2.0)), 1.0);
        let source = "struct Uniforms { color: vec4f }\nfn shade(uv: vec2f) -> vec4f { return uniforms.color; }";
        view.set_layer(Some(layer(
            source,
            &[("color", UniformValue::Color(Color(0xff0000ff)))],
        )));
        let first = frame(&mut view, &renderer);
        assert_eq!(pixel(&first, 0, 0), [255, 0, 0, 255]);

        // Remap the real rendered pixels without polling, so clearing always
        // precedes collection regardless of how quickly the GPU renders.
        let completion = view.frames.remap_readback_for_test();
        assert!(view.pending());
        view.set_layer(None);
        let _ = renderer.device.poll(wgpu::PollType::wait_indefinitely());
        assert!(!FrameTarget::is_readback_mapping(&completion));
        assert!(!view.render(&renderer, Instant::now()));
        assert!(view.frame().pixels.is_empty());
        assert_eq!((view.frame().width, view.frame().height), (0, 0));
        assert!(!view.wants_frame());

        view.set_layer(Some(layer(
            source,
            &[("color", UniformValue::Color(Color(0x00ff00ff)))],
        )));
        let rebound = frame(&mut view, &renderer);
        assert_eq!(pixel(&rebound, 0, 0), [0, 255, 0, 255]);
        assert!(rebound.serial > first.serial);
        assert!(!view.wants_frame());
    }

    #[test]
    fn a_capped_shader_keeps_its_rate_across_fractional_display_ticks() {
        let start = Instant::now();
        for (display, hz) in [(144, 60), (120, 30), (60, 24), (60, 120)] {
            let mut clock = Clock {
                since: Some(start),
                ..Default::default()
            };
            let mut frames = 0;
            for tick in 0..display {
                let now = start + Duration::from_secs_f64(f64::from(tick) / f64::from(display));
                if clock.due(now) {
                    clock.submitted(now, hz as f32, false);
                    frames += 1;
                }
            }
            assert_eq!(frames, hz.min(display));
            let late = start + Duration::from_millis(2002);
            assert!(clock.due(late));
            clock.submitted(late, hz as f32, false);
            assert!(!clock.due(late + Duration::from_millis(5)), "no catch-up");
        }
    }

    #[test]
    fn a_capped_shader_draws_size_and_uniform_changes_between_ticks() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.set_size(size(px(1.0), px(1.0)), 1.0);
        let source = "struct Uniforms { x: f32 }
            fn shade(uv: vec2f) -> vec4f { return vec4f(uniforms.x, fract(nsh.time), 0.0, 1.0); }";
        let fill = layer(source, &[("x", UniformValue::Animated(3))]);
        let fill = (*fill).clone().with_frame_rate(10.0);
        view.set_layer(Some(Arc::new(fill)));
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        // Collecting the first frame must work even before the next is due.
        let first = frame_at(&mut view, &renderer, start);
        assert!(view.wants_frame());
        assert!(!view.render(&renderer, at(5)));
        assert!(!view.pending());
        view.set_slot(0, AnimationValue::Number(1.0));
        let moved = frame_at(&mut view, &renderer, at(10));
        assert!(moved.serial > first.serial);
        assert_eq!(pixel(&moved, 0, 0)[0], 255);
        view.set_size(size(px(2.0), px(1.0)), 1.0);
        let resized = frame_at(&mut view, &renderer, at(20));
        assert_eq!(resized.width, 2);
        assert!(!view.render(&renderer, at(119)));
        assert!(!view.pending());
        let next = frame_at(&mut view, &renderer, at(120));
        assert!(next.serial > resized.serial);
    }

    #[test]
    fn time_runs_and_pauses() {
        let Some(renderer) = Renderer::new(PixelFormat::Bgra) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.set_size(size(px(1.0), px(1.0)), 1.0);
        let source = "fn shade(uv: vec2f) -> vec4f { return vec4f(min(nsh.time / 1000.0, 1.0), 0.0, 0.0, 1.0); }";
        view.set_layer(Some(layer(source, &[])));
        assert!(view.wants_frame());
        let late = Instant::now() + Duration::from_secs(500);
        let f = frame_at(&mut view, &renderer, late);
        // Bgra: red is the third byte; about half a second in a thousand.
        let red = pixel(&f, 0, 0)[2];
        assert!((120..=135).contains(&red), "{red}");
        let mut paused = (*layer(source, &[])).clone();
        paused.paused = true;
        view.set_layer(Some(Arc::new(paused)));
        frame(&mut view, &renderer);
        // The last frame can still be queued on the Metal submitter.
        let start = Instant::now();
        while view.wants_frame() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "paused shader did not settle"
            );
            let _ = renderer.device.poll(wgpu::PollType::wait_indefinitely());
            view.render(&renderer, Instant::now());
            std::thread::yield_now();
        }
    }

    /// Renders until a frame shows on a surface; its pixels as RGBA rows.
    #[cfg(target_vendor = "apple")]
    fn surface_frame(view: &mut ShaderView, renderer: &Renderer) -> Vec<Vec<[u8; 4]>> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if view.render(renderer, Instant::now()) {
                return surface_pixels(view);
            }
            let _ = renderer.device.poll(wgpu::PollType::wait_indefinitely());
        }
        panic!("no frame");
    }

    #[cfg(target_vendor = "apple")]
    fn surface_pixels(view: &ShaderView) -> Vec<Vec<[u8; 4]>> {
        use objc2_io_surface::IOSurfaceLockOptions;

        let surface = view.surface().expect("a surface");
        assert_eq!(view.frame().width, 0, "nothing is read back");
        // SAFETY: the surface is locked while its rows are read.
        unsafe {
            surface.lock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
            let base = surface.base_address().as_ptr().cast::<u8>();
            let stride = surface.bytes_per_row();
            let rows = (0..surface.height())
                .map(|y| {
                    (0..surface.width())
                        .map(|x| {
                            let p = base.add(y * stride + x * 4);
                            // 'BGRA' in memory.
                            [*p.add(2), *p.add(1), *p, *p.add(3)]
                        })
                        .collect()
                })
                .collect();
            surface.unlock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut());
            rows
        }
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_queued_metal_frame_samples_the_input_it_was_rendered_with() {
        let Some(renderer) = Renderer::new(PixelFormat::Bgra)
            .filter(|renderer| crate::shader_surfaces::is_metal(&renderer.queue))
        else {
            eprintln!("no Metal GPU: skipped");
            return;
        };
        let effect = layer(
            "fn shade(uv: vec2f) -> vec4f { return sample_content(uv); }",
            &[],
        );
        let _ = renderer.pipeline(&effect, wgpu::TextureFormat::Bgra8Unorm);
        assert!(renderer.wait_for_pipelines(Duration::from_secs(5)));
        // Two one-pixel rows with padding between them, but not after the last.
        let red = [0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 255, 255];
        let green = [0, 255, 0, 255, 0, 0, 0, 0, 0, 255, 0, 255];
        for on_surfaces in [true, false] {
            let mut view = ShaderView::default();
            view.show_on_surfaces(on_surfaces);
            view.set_size(size(px(1.0), px(2.0)), 1.0);
            view.set_layer(Some(effect.clone()));
            view.set_input(&renderer, ShaderInput::Content, Some((&red, 1, 2, 8)));
            let pause = pause_submitter(&renderer);
            let collected = view.render(&renderer, Instant::now());
            view.set_input(&renderer, ShaderInput::Content, Some((&green, 1, 2, 8)));
            drop(pause);
            collect_submitted_frame(&mut view, &renderer, collected);
            if on_surfaces {
                assert_eq!(surface_pixels(&view), [[[255, 0, 0, 255]]; 2]);
            } else {
                for y in 0..2 {
                    assert_eq!(pixel(view.frame(), 0, y), [0, 0, 255, 255]);
                }
            }
        }
    }

    // Keep a draw encoded but not submitted while the next input is set.
    #[cfg(target_vendor = "apple")]
    fn pause_submitter(renderer: &Renderer) -> mpsc::Sender<()> {
        let (resume, until) = mpsc::channel();
        assert!(
            renderer
                .submitter()
                .unwrap()
                .send(Submit::Pause(until))
                .is_ok()
        );
        resume
    }

    #[cfg(target_vendor = "apple")]
    fn collect_submitted_frame(view: &mut ShaderView, renderer: &Renderer, collected: bool) {
        if !collected {
            let start = Instant::now();
            while !view.collect_frame(renderer) {
                assert!(start.elapsed() < Duration::from_secs(5), "no frame");
                std::thread::yield_now();
            }
        }
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn copying_the_shown_surface_does_not_overtake_a_queued_draw() {
        let Some(renderer) = Renderer::new(PixelFormat::Bgra)
            .filter(|renderer| crate::shader_surfaces::is_metal(&renderer.queue))
        else {
            eprintln!("no Metal GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.show_on_surfaces(true);
        view.set_size(size(px(1.0), px(1.0)), 1.0);
        view.set_layer(Some(layer(
            "fn shade(uv: vec2f) -> vec4f { return vec4f(0.0, 1.0, 0.0, 1.0); }",
            &[],
        )));
        assert_eq!(surface_frame(&mut view, &renderer)[0][0], [0, 255, 0, 255]);

        view.set_layer(Some(layer(
            "fn shade(uv: vec2f) -> vec4f { return sample_content(uv); }",
            &[],
        )));
        prepare(&mut view, &renderer);
        view.set_input(
            &renderer,
            ShaderInput::Content,
            Some((&[0, 0, 255, 255], 1, 1, 4)),
        );
        let pause = pause_submitter(&renderer);
        let collected = view.render(&renderer, Instant::now());
        assert!(view.set_input_from_frame(&renderer, ShaderInput::Content));
        drop(pause);
        collect_submitted_frame(&mut view, &renderer, collected);
        assert_eq!(surface_pixels(&view)[0][0], [255, 0, 0, 255]);
        assert_eq!(surface_frame(&mut view, &renderer)[0][0], [0, 255, 0, 255]);
    }

    /// The main thread's cost of rendering an animated shader on surfaces,
    /// as the display link does each frame (`cargo test -p nsh-engine --lib
    /// main_thread_cost -- --ignored --nocapture`).
    #[cfg(target_vendor = "apple")]
    #[test]
    #[ignore = "a measurement"]
    fn main_thread_cost_of_an_animated_frame_on_surfaces() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut views: Vec<ShaderView> = (0..3)
            .map(|_| {
                let mut view = ShaderView::default();
                view.show_on_surfaces(true);
                view.set_size(size(px(64.0), px(14.0)), 2.0);
                view.set_layer(Some(layer(
                    "struct Uniforms { color: vec4f }\n\
                     fn shade(uv: vec2f) -> vec4f { return uniforms.color * fract(nsh.time + uv.x); }",
                    &[("color", UniformValue::Color(Color(0xff0000ff)))],
                )));
                prepare(&mut view, &renderer);
                view
            })
            .collect();
        let start = Instant::now();
        let mut spent = Vec::new();
        let mut shown = 0;
        for i in 0..400u32 {
            let now = start + Duration::from_millis(u64::from(i) * 8);
            let t = Instant::now();
            for view in &mut views {
                shown += usize::from(view.render(&renderer, now));
            }
            spent.push(t.elapsed().as_secs_f64() * 1000.0);
            std::thread::sleep(Duration::from_millis(8));
        }
        spent.sort_by(f64::total_cmp);
        let at = |q: f64| spent[((spent.len() - 1) as f64 * q) as usize];
        eprintln!(
            "3 views, ms per display frame: p50 {:.3} p95 {:.3} max {:.3}; {shown} frames shown",
            at(0.5),
            at(0.95),
            at(1.0)
        );
        // Frames are not skipped for want of a free surface.
        assert!(shown > 3 * 350, "{shown} frames shown");
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn frames_on_surfaces_have_the_pixels_read_back_ones_have() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.show_on_surfaces(true);
        view.set_size(size(px(4.0), px(2.0)), 2.0);
        let split = |color: u32| {
            layer(
                "struct Uniforms { color: vec4f }\n\
                 fn shade(uv: vec2f) -> vec4f {\n\
                   if (uv.x < 0.5) { return uniforms.color; }\n\
                   return vec4f(0.0, 0.0, 1.0, 0.5);\n\
                 }",
                &[("color", UniformValue::Color(Color(color)))],
            )
        };
        view.set_layer(Some(split(0xff0000ff)));
        let rows = surface_frame(&mut view, &renderer);
        assert_eq!((rows[0].len(), rows.len()), (8, 4));
        assert_eq!(rows[0][0], [255, 0, 0, 255]);
        // Straight blue at half alpha, premultiplied.
        let right = rows[3][7];
        assert_eq!([right[0], right[1]], [0, 0], "{right:?}");
        assert!((127..=128).contains(&right[2]) && (127..=128).contains(&right[3]));
        assert!(!view.wants_frame(), "a still shader renders once");
        // The next frame is on another surface: the one shown stays as it is
        // while the window server may read it.
        let first = view.surface().map(|s| s as *const _);
        view.set_layer(Some(split(0x00ff00ff)));
        let rows = surface_frame(&mut view, &renderer);
        assert_eq!(rows[1][0], [0, 255, 0, 255]);
        assert_ne!(view.surface().map(|s| s as *const _), first);

        view.set_layer(None);
        assert!(view.surface().is_none(), "the cleared layer has no surface");
        assert!(!view.collect_frame(&renderer), "no stale frame can show");
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_frame_on_a_surface_becomes_a_picture_on_the_gpu() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.show_on_surfaces(true);
        view.set_size(size(px(2.0), px(1.0)), 1.0);
        assert!(
            !view.set_input_from_frame(&renderer, ShaderInput::Content),
            "no frame yet"
        );
        view.set_layer(Some(layer(
            "fn shade(uv: vec2f) -> vec4f { return vec4f(1.0, 0.0, 0.0, 1.0); }",
            &[],
        )));
        surface_frame(&mut view, &renderer);
        assert!(view.set_input_from_frame(&renderer, ShaderInput::Content));
        // The shader swaps red and blue of what it was given: the red frame.
        let effect = (*layer(
            "fn shade(uv: vec2f) -> vec4f { let c = sample_content(uv); return vec4f(c.b, c.g, c.r, c.a); }",
            &[],
        ))
        .clone()
        .with_role(ShaderRole::Effect);
        view.set_layer(Some(Arc::new(effect)));
        let rows = surface_frame(&mut view, &renderer);
        assert_eq!(rows[0][0], [0, 0, 255, 255]);
        assert_eq!(rows[0][1], [0, 0, 255, 255]);

        assert_eq!(
            view.update_size(size(px(0.0), px(0.0)), 1.0),
            SizeChange::Collapsed,
            "collapsing synchronously retires the shown frame"
        );
        assert!(
            view.surface().is_none(),
            "a zero-sized shader has no surface"
        );
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_resized_view_keeps_its_previous_surface_until_the_new_size_has_one() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba)
            .filter(|renderer| crate::shader_surfaces::is_metal(&renderer.queue))
        else {
            eprintln!("no Metal GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.show_on_surfaces(true);
        view.set_size(size(px(4.0), px(2.0)), 1.0);
        let solid = |r: f32| {
            layer(
                "struct Uniforms { r: f32 }\n\
                 fn shade(uv: vec2f) -> vec4f { return vec4f(uniforms.r, 0.0, 0.0, 1.0); }",
                &[("r", UniformValue::Number(r))],
            )
        };
        view.set_layer(Some(solid(0.5)));
        surface_frame(&mut view, &renderer);
        let shown = view.surface().expect("initial surface");
        assert_eq!((shown.width(), shown.height()), (4, 2));

        // Submit another 4x2 frame and let it finish on Metal without
        // collecting it yet, then resize to 8x4 while pausing the submitter so
        // the 8x4 frame stays in flight. render() collects the completed 4x2
        // frame (returning true) and immediately swaps the pool to 8x4 in the
        // same call. Without keeping the previous pool, view.surface() became
        // None while render() returned true, causing Apple backends'
        // display_frame to clear layer contents.
        view.set_layer(Some(solid(1.0)));
        let _ = view.render(&renderer, Instant::now());
        let (done_tx, done_rx) = mpsc::channel();
        assert!(renderer.when_done(move || {
            let _ = done_tx.send(());
        }));
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("second 4x2 frame finished on Metal");
        renderer
            .device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();

        let pause = pause_submitter(&renderer);
        view.set_size(size(px(8.0), px(4.0)), 1.0);
        let showed = view.render(&renderer, Instant::now());
        assert!(
            showed,
            "the finished 4x2 frame was collected on the resize tick"
        );
        let during_resize = view
            .surface()
            .expect("the previous surface must stay available when render() returns true");
        assert_eq!((during_resize.width(), during_resize.height()), (4, 2));
        assert!(
            view.set_input_from_frame(&renderer, ShaderInput::Content),
            "mid-resize transitions still capture the shown surface"
        );
        drop(pause);

        let rows = surface_frame(&mut view, &renderer);
        assert_eq!((rows[0].len(), rows.len()), (8, 4));
        let resized = view.surface().expect("the new size's surface shows");
        assert_eq!((resized.width(), resized.height()), (8, 4));
    }

    #[test]
    fn a_read_back_frame_becomes_a_picture() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.set_size(size(px(2.0), px(1.0)), 1.0);
        view.set_layer(Some(layer(
            "fn shade(uv: vec2f) -> vec4f { return vec4f(1.0, 0.0, 0.0, 1.0); }",
            &[],
        )));
        frame(&mut view, &renderer);
        assert!(view.set_input_from_frame(&renderer, ShaderInput::Content));
        let effect = (*layer(
            "fn shade(uv: vec2f) -> vec4f { let c = sample_content(uv); return vec4f(c.b, c.g, c.r, c.a); }",
            &[],
        ))
        .clone()
        .with_role(ShaderRole::Effect);
        view.set_layer(Some(Arc::new(effect)));
        let f = frame(&mut view, &renderer);
        assert_eq!(pixel(&f, 0, 0), [0, 0, 255, 255]);
    }

    #[test]
    fn effects_read_their_pictures() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.set_size(size(px(2.0), px(1.0)), 1.0);
        let effect = (*layer(
            "fn shade(uv: vec2f) -> vec4f { let c = sample_content(uv); return vec4f(c.b, c.g, c.r, c.a); }",
            &[],
        ))
        .clone()
        .with_role(ShaderRole::Effect);
        assert!(effect.shader.inputs().contains(ShaderInput::Content));
        view.set_layer(Some(Arc::new(effect)));
        assert!(view.replaces_children(Instant::now()));
        // Without a picture, the content is transparent.
        let f = frame(&mut view, &renderer);
        assert_eq!(pixel(&f, 0, 0), [0, 0, 0, 0]);
        // Red, then green: the shader swaps red and blue.
        let picture = [255, 0, 0, 255, 0, 255, 0, 255];
        view.set_input(&renderer, ShaderInput::Content, Some((&picture, 2, 1, 8)));
        let f = frame(&mut view, &renderer);
        assert_eq!(pixel(&f, 0, 0), [0, 0, 255, 255]);
        assert_eq!(pixel(&f, 1, 0), [0, 255, 0, 255]);
    }

    #[test]
    fn a_picture_its_bytes_do_not_hold_is_let_go() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.set_input(&renderer, ShaderInput::Content, Some((&[0; 8], 2, 1, 8)));
        assert!(view.has_input(ShaderInput::Content));
        // Two rows of two pixels in one row's bytes, a row narrower than its
        // pixels, a picture wider than the device's textures.
        view.set_input(&renderer, ShaderInput::Content, Some((&[0; 8], 2, 2, 8)));
        assert!(!view.has_input(ShaderInput::Content));
        view.set_input(&renderer, ShaderInput::From, Some((&[0; 16], 2, 2, 4)));
        assert!(!view.has_input(ShaderInput::From));
        let max = renderer.device.limits().max_texture_dimension_2d;
        view.set_input(
            &renderer,
            ShaderInput::To,
            Some((&[0; 4], max + 1, 1, 4 * (max + 1))),
        );
        assert!(!view.has_input(ShaderInput::To));
    }

    #[test]
    fn transitions_run_their_progress() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.set_size(size(px(1.0), px(1.0)), 1.0);
        let Some(crossfade) = nsh_core::shader::crossfade() else {
            eprintln!("no cross-fade: skipped");
            return;
        };
        let fade =
            ShaderLayer::new(crossfade, &[], &mut Vec::new()).with_role(ShaderRole::Transition);
        view.set_layer(Some(Arc::new(fade)));
        let start = Instant::now();
        assert!(!view.replaces_children(start), "no transition runs yet");
        view.set_input(
            &renderer,
            ShaderInput::From,
            Some((&[255, 0, 0, 255], 1, 1, 4)),
        );
        view.set_input(
            &renderer,
            ShaderInput::To,
            Some((&[0, 0, 255, 255], 1, 1, 4)),
        );
        view.start_transition(Duration::from_millis(1000), start);
        assert!(view.replaces_children(start));
        let f = frame_at(&mut view, &renderer, start + Duration::from_millis(500));
        let p = pixel(&f, 0, 0);
        assert!(
            (120..=135).contains(&p[0]) && (120..=135).contains(&p[2]),
            "{p:?}"
        );
        let end = start + Duration::from_millis(1500);
        assert!(!view.replaces_children(end), "it ended");
        assert!(!view.has_input(ShaderInput::From));
    }

    #[test]
    fn crossfade_to_transparent_stays_premultiplied() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.set_size(size(px(1.0), px(1.0)), 1.0);
        let Some(crossfade) = nsh_core::shader::crossfade() else {
            eprintln!("no cross-fade: skipped");
            return;
        };
        let fade =
            ShaderLayer::new(crossfade, &[], &mut Vec::new()).with_role(ShaderRole::Transition);
        view.set_layer(Some(Arc::new(fade)));
        let start = Instant::now();
        view.set_input(
            &renderer,
            ShaderInput::From,
            Some((&[255, 255, 255, 255], 1, 1, 4)),
        );
        view.set_input(&renderer, ShaderInput::To, Some((&[0, 0, 0, 0], 1, 1, 4)));
        view.start_transition(Duration::from_millis(1000), start);
        let f = frame_at(&mut view, &renderer, start + Duration::from_millis(500));
        let p = pixel(&f, 0, 0);
        assert!(
            p.iter().all(|c| (120..=135).contains(c)),
            "expected premultiplied halfway fade near [128, 128, 128, 128], got {p:?}"
        );
    }

    #[test]
    fn a_reversed_transition_goes_back_from_where_it_is() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.set_size(size(px(1.0), px(1.0)), 1.0);
        let Some(crossfade) = nsh_core::shader::crossfade() else {
            eprintln!("no cross-fade: skipped");
            return;
        };
        let fade =
            ShaderLayer::new(crossfade, &[], &mut Vec::new()).with_role(ShaderRole::Transition);
        view.set_layer(Some(Arc::new(fade)));
        let start = Instant::now();
        assert!(
            !view.reverse_transition(start),
            "nothing runs to turn around"
        );
        view.set_input(
            &renderer,
            ShaderInput::From,
            Some((&[255, 0, 0, 255], 1, 1, 4)),
        );
        view.set_input(
            &renderer,
            ShaderInput::To,
            Some((&[0, 0, 255, 255], 1, 1, 4)),
        );
        view.start_transition(Duration::from_millis(1000), start);
        // Turned around at 0.8: back to 0 over 800 ms, `to` held (the
        // children show `from`'s side again).
        let at = start + Duration::from_millis(800);
        assert!(view.reverse_transition(at));
        view.set_input(
            &renderer,
            ShaderInput::To,
            Some((&[255, 0, 0, 255], 1, 1, 4)),
        );
        assert!((view.progress_at(at) - 0.8).abs() < 1e-3);
        let f = frame_at(&mut view, &renderer, at + Duration::from_millis(400));
        let p = pixel(&f, 0, 0);
        assert!(
            (145..=160).contains(&p[0]) && (95..=110).contains(&p[2]),
            "at 0.4 on the way back, the held `to` still blue: {p:?}"
        );
        assert!(view.replaces_children(at + Duration::from_millis(790)));
        assert!(
            !view.replaces_children(at + Duration::from_millis(810)),
            "it ended"
        );
    }

    #[test]
    fn collapsing_retires_frames_and_idles_until_expanded() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        assert_eq!(
            view.update_size(size(px(4.0), px(4.0)), 1.0),
            SizeChange::Resized
        );
        view.set_layer(Some(layer(
            "fn shade(uv: vec2f) -> vec4f { return vec4f(1.0, 0.0, 0.0, 1.0); }",
            &[],
        )));
        let f = frame(&mut view, &renderer);
        assert_eq!((f.width, f.height), (4, 4));
        assert!(!view.wants_frame());

        assert_eq!(
            view.update_size(size(px(0.0), px(4.0)), 1.0),
            SizeChange::Collapsed
        );
        assert_eq!(
            view.frame().width,
            0,
            "collapsed view retires its frame immediately"
        );
        assert!(!view.due() && !view.wants_frame() && !view.animates() && !view.compiling());
        assert_eq!(
            view.update_size(size(px(0.0), px(4.0)), 1.0),
            SizeChange::Unchanged
        );

        assert_eq!(
            view.update_size(size(px(4.0), px(4.0)), 1.0),
            SizeChange::Resized
        );
        assert!(view.due(), "expanding a static shader marks it due again");
        let f = frame(&mut view, &renderer);
        assert_eq!((f.width, f.height), (4, 4));

        // Animated shaders stay idle while collapsed and resume when expanded.
        let mut animated = ShaderView::default();
        animated.set_layer(Some(layer(
            "fn shade(uv: vec2f) -> vec4f { return vec4f(fract(nsh.time), 0.0, 0.0, 1.0); }",
            &[],
        )));
        assert_eq!(
            animated.update_size(size(px(0.0), px(0.0)), 1.0),
            SizeChange::Collapsed
        );
        assert!(!animated.animates() && !animated.due() && !animated.wants_frame());
        assert_eq!(
            animated.update_size(size(px(4.0), px(4.0)), 1.0),
            SizeChange::Resized
        );
        assert!(animated.animates() && animated.due());
    }

    #[test]
    fn collapsed_and_idle_transitions_do_not_resurrect_or_render() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let Some(crossfade) = nsh_core::shader::crossfade() else {
            eprintln!("no cross-fade: skipped");
            return;
        };
        let now = Instant::now();
        for role in [ShaderRole::Transition, ShaderRole::ScreenTransition] {
            let mut view = ShaderView::default();
            let fade = ShaderLayer::new(crossfade.clone(), &[], &mut Vec::new()).with_role(role);
            view.set_layer(Some(Arc::new(fade)));
            assert_eq!(
                view.update_size(size(px(4.0), px(4.0)), 1.0),
                SizeChange::Resized
            );
            assert!(
                !view.due() && !view.wants_frame() && !view.replaces_children(now),
                "{role:?}: idle transition renders nothing"
            );
            assert_eq!(
                view.update_size(size(px(8.0), px(8.0)), 1.0),
                SizeChange::Resized
            );
            assert!(
                !view.due() && !view.wants_frame(),
                "{role:?}: resizing an idle transition does not schedule a GPU draw"
            );

            view.set_input(
                &renderer,
                ShaderInput::From,
                Some((&[255, 0, 0, 255], 1, 1, 4)),
            );
            view.set_input(
                &renderer,
                ShaderInput::To,
                Some((&[0, 0, 255, 255], 1, 1, 4)),
            );
            view.start_transition(Duration::from_secs(5), now);
            assert!(
                view.has_transition()
                    && view.is_transitioning(now)
                    && view.transition_end().is_some()
                    && view.due()
            );
            let _ = frame_at(&mut view, &renderer, now + Duration::from_millis(50));

            assert_eq!(
                view.update_size(size(px(0.0), px(8.0)), 1.0),
                SizeChange::Collapsed
            );
            assert!(
                !view.has_transition()
                    && !view.is_transitioning(now)
                    && view.transition_end().is_none()
                    && !view.replaces_children(now)
                    && !view.has_input(ShaderInput::From)
                    && view.frame().width == 0
                    && !view.wants_frame(),
                "{role:?}: collapsing synchronously ends transition and retires frames"
            );

            assert_eq!(
                view.update_size(size(px(8.0), px(8.0)), 1.0),
                SizeChange::Resized
            );
            assert!(
                !view.has_transition() && !view.due() && !view.wants_frame(),
                "{role:?}: expanding after collapse does not resurrect the transition"
            );
        }
    }

    #[test]
    fn overflow_grows_the_frame_and_animated_progress_moves() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.set_size(size(px(2.0), px(2.0)), 1.0);
        let glow = ShaderLayer::new(
            Shader::compile(
                "fn shade(uv: vec2f) -> vec4f { if (uv.x < 0.0) { return vec4f(nsh.progress, 0.0, 0.0, 1.0); } return vec4f(0.0, 0.0, 1.0, 1.0); }",
            )
            .unwrap(),
            &[],
            &mut Vec::new(),
        )
        .with_role(ShaderRole::Effect)
        .with_overflow(px(1.0))
        .with_progress(Percentage(0.0), Some(9));
        view.set_layer(Some(Arc::new(glow)));
        view.set_slot(0, AnimationValue::Number(1.0));
        let f = frame(&mut view, &renderer);
        assert_eq!((f.width, f.height), (4, 4), "the box and a point around it");
        assert_eq!(
            pixel(&f, 0, 1),
            [255, 0, 0, 255],
            "left of the box: progress 1"
        );
        assert_eq!(pixel(&f, 2, 2), [0, 0, 255, 255]);
    }

    #[test]
    fn render_scale_renders_fewer_pixels_at_any_size() {
        let mut view = ShaderView::default();
        view.set_size(size(px(100.0), px(50.0)), 3.0);
        let fill = |scale: f32| {
            Arc::new(
                ShaderLayer::new(
                    Shader::compile("fn shade(uv: vec2f) -> vec4f { return vec4f(1.0); }").unwrap(),
                    &[],
                    &mut Vec::new(),
                )
                .with_render_scale(scale),
            )
        };
        view.set_layer(Some(fill(1.0)));
        assert_eq!(view.pixels(), (300, 150));
        view.set_layer(Some(fill(0.5)));
        assert_eq!(view.pixels(), (150, 75), "half the pixels a side");
        view.set_layer(Some(fill(0.0)));
        assert_eq!(view.pixels(), (1, 1), "never below a pixel");
        view.set_layer(Some(fill(2.0)));
        assert_eq!(view.pixels(), (300, 150), "no more than the screen's");
        // The 4096 limit still holds, on the scaled size.
        view.set_size(size(px(4000.0), px(100.0)), 3.0);
        view.set_layer(Some(fill(0.5)));
        assert_eq!(view.pixels(), (4096, 102));
    }

    #[test]
    fn a_lower_render_scale_reports_its_own_nsh_scale() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.set_size(size(px(8.0), px(4.0)), 2.0);
        let half = ShaderLayer::new(
            Shader::compile(
                "fn shade(uv: vec2f) -> vec4f { return vec4f(nsh.scale * 0.5, nsh.size.x / 16.0, 0.0, 1.0); }",
            )
            .unwrap(),
            &[],
            &mut Vec::new(),
        )
        .with_render_scale(0.5);
        view.set_layer(Some(Arc::new(half)));
        let f = frame(&mut view, &renderer);
        assert_eq!((f.width, f.height), (8, 4), "1 pixel per point");
        let p = pixel(&f, 3, 2);
        assert!(
            (126..=129).contains(&p[0]) && (126..=129).contains(&p[1]),
            "nsh.scale 1, nsh.size still 8 points: {p:?}"
        );
    }

    #[test]
    fn a_changed_view_renders_once_and_the_gpu_says_when_it_is_done() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.set_size(size(px(2.0), px(2.0)), 1.0);
        view.set_layer(Some(layer(
            "struct Uniforms { a: f32 }\n\
             fn shade(uv: vec2f) -> vec4f { return vec4f(uniforms.a, 0.0, 0.0, 1.0); }",
            &[("a", UniformValue::Number(1.0))],
        )));
        assert!(view.due() && !view.animates(), "a new layer: one frame");
        prepare(&mut view, &renderer);
        assert!(view.due(), "nothing rendered while it compiled");
        let _ = view.render(&renderer, Instant::now());
        assert!(!view.due(), "rendered: nothing new until something changes");
        let (tx, rx) = std::sync::mpsc::channel();
        if !renderer.when_done(move || {
            let _ = tx.send(());
        }) {
            eprintln!("the device does not say when it is done: skipped");
            return;
        }
        rx.recv_timeout(Duration::from_secs(5))
            .expect("told without polling");
        assert!(view.collect_frame(&renderer), "the frame is back");
        assert!(!view.wants_frame(), "nothing left to render or collect");
        assert_eq!(pixel(view.frame(), 0, 0), [255, 0, 0, 255]);
    }

    #[test]
    fn a_pipeline_compiles_off_the_calling_thread_once() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        renderer.on_pipeline_ready(move || {
            let _ = tx.lock().unwrap().send(std::thread::current().id());
        });
        let mut view = ShaderView::default();
        view.set_size(size(px(2.0), px(2.0)), 1.0);
        view.set_layer(Some(layer(
            "fn shade(uv: vec2f) -> vec4f { return vec4f(0.0, 1.0, 0.0, 1.0); }",
            &[],
        )));
        assert!(!view.render(&renderer, Instant::now()), "nothing yet");
        assert!(view.compiling() && view.due(), "it waits for its pipeline");
        assert!(!view.pending(), "no frame was rendered");
        // Asked again while it compiles: the worker compiles it once.
        assert!(!view.render(&renderer, Instant::now()));
        let thread = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("told once it is ready");
        assert_ne!(thread, std::thread::current().id(), "on the worker");
        assert!(!renderer.compiling());
        let f = frame(&mut view, &renderer);
        assert!(!view.compiling());
        assert_eq!(pixel(&f, 0, 0), [0, 255, 0, 255]);
        assert!(
            rx.recv_timeout(Duration::from_millis(200)).is_err(),
            "compiled once"
        );
    }

    #[test]
    fn a_device_opens_off_the_calling_thread() {
        let (tx, rx) = std::sync::mpsc::channel();
        Renderer::open(PixelFormat::Rgba, move |renderer| {
            let _ = tx.send((renderer.is_some(), std::thread::current().id()));
        });
        let (_, thread) = rx
            .recv_timeout(Duration::from_secs(30))
            .expect("opened or not");
        assert_ne!(thread, std::thread::current().id());
    }

    #[test]
    fn collecting_a_frame_renders_none() {
        let Some(renderer) = Renderer::new(PixelFormat::Rgba) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut view = ShaderView::default();
        view.set_size(size(px(2.0), px(2.0)), 1.0);
        // Reads `nsh.time`: `render` draws again on every call.
        view.set_layer(Some(layer(
            "fn shade(uv: vec2f) -> vec4f { return vec4f(fract(nsh.time), 0.0, 0.0, 1.0); }",
            &[],
        )));
        prepare(&mut view, &renderer);
        assert!(!view.pending(), "nothing rendered while it compiled");
        // Direct3D 12 can hand a frame this small back within `render`.
        if !view.render(&renderer, Instant::now()) {
            let start = Instant::now();
            while !view.collect_frame(&renderer) {
                assert!(start.elapsed() < Duration::from_secs(5), "no frame");
                let _ = renderer.device.poll(wgpu::PollType::wait_indefinitely());
            }
        }
        assert_eq!((view.frame().width, view.frame().height), (2, 2));
        assert!(!view.collect_frame(&renderer));
        assert!(!view.pending(), "no other frame was rendered");
        assert!(view.wants_frame(), "its time still runs");
    }

    #[test]
    fn a_software_adapter_is_tried_only_from_the_last_backends() {
        let cpu = adapter_info(wgpu::Backend::Vulkan, 0x10de, "", wgpu::DeviceType::Cpu);
        assert_eq!(takes(&cpu, false, None), !cfg!(windows));
        assert!(takes(&cpu, true, None));
        for hardware in [
            wgpu::DeviceType::DiscreteGpu,
            wgpu::DeviceType::IntegratedGpu,
            wgpu::DeviceType::VirtualGpu,
            wgpu::DeviceType::Other,
        ] {
            let info = adapter_info(wgpu::Backend::Vulkan, 0x10de, "", hardware);
            assert!(takes(&info, false, None), "{hardware:?}");
        }
        if cfg!(windows) {
            assert_eq!(
                backend_order().last(),
                Some(&(wgpu::Backends::PRIMARY | wgpu::Backends::GL)),
                "the last entry offers every backend"
            );
        }
    }

    #[test]
    fn windows_dx12_entry_uses_default_adapter_preference() {
        for fallback in [
            wgpu::PowerPreference::LowPower,
            wgpu::PowerPreference::HighPerformance,
        ] {
            let dx12 = power_preference(wgpu::Backends::DX12, fallback);
            if cfg!(windows) {
                assert_eq!(dx12, wgpu::PowerPreference::None);
            } else {
                assert_eq!(dx12, fallback);
            }
            assert_eq!(
                power_preference(wgpu::Backends::PRIMARY | wgpu::Backends::GL, fallback),
                fallback
            );
        }
    }

    fn adapter_info(
        backend: wgpu::Backend,
        vendor: u32,
        name: &str,
        device_type: wgpu::DeviceType,
    ) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            name: name.into(),
            vendor,
            device: 0,
            device_type,
            device_pci_bus_id: String::new(),
            driver: String::new(),
            driver_info: String::new(),
            backend,
            subgroup_min_size: wgpu::MINIMUM_SUBGROUP_MIN_SIZE,
            subgroup_max_size: wgpu::MAXIMUM_SUBGROUP_MAX_SIZE,
            transient_saves_memory: Some(false),
            limit_bucket: None,
        }
    }

    #[test]
    fn only_the_vulkan_driver_of_crashing_powervr_parts_is_passed_over() {
        let integrated = wgpu::DeviceType::IntegratedGpu;
        let info = |backend, vendor, name| adapter_info(backend, vendor, name, integrated);
        use wgpu::Backend::{Gl, Vulkan};
        for name in [
            "PowerVR Rogue GE8320",
            "PowerVR Rogue GE8322",
            "PowerVR Rogue GE8300",
            "PowerVR BXM-8-256",
            "PowerVR B-Series BXM-8-256",
        ] {
            assert!(broken_vulkan(&info(Vulkan, IMAGINATION, name)), "{name}");
            assert!(
                !broken_vulkan(&info(Gl, IMAGINATION, name)),
                "{name} on GLES"
            );
        }
        for name in [
            // The Pixel 10's: same vendor, a working driver.
            "PowerVR D-Series DXT-48-1536",
            "PowerVR B-Series BXM-4-64 MC1",
            "PowerVR Rogue GM9446",
        ] {
            assert!(!broken_vulkan(&info(Vulkan, IMAGINATION, name)), "{name}");
        }
        assert!(!broken_vulkan(&info(Vulkan, 0x13b5, "Mali-G57")));
        assert_eq!(
            takes(
                &info(Vulkan, IMAGINATION, "PowerVR Rogue GE8320"),
                true,
                None
            ),
            !cfg!(target_os = "android")
        );
        if cfg!(target_os = "android") {
            assert_eq!(
                backend_order().last(),
                Some(&wgpu::Backends::GL),
                "OpenGL ES alone comes after a passed-over Vulkan adapter"
            );
        }
    }

    #[test]
    fn vulkan_guard_passes_over_blocked_vulkan_adapter_and_keeps_gles() {
        let dir =
            std::env::temp_dir().join(format!("nsh-shader-takes-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let vk = adapter_info(
            wgpu::Backend::Vulkan,
            IMAGINATION,
            "PowerVR B-Series BXM-8-256",
            wgpu::DeviceType::IntegratedGpu,
        );
        let gl = adapter_info(
            wgpu::Backend::Gl,
            IMAGINATION,
            "PowerVR B-Series BXM-8-256",
            wgpu::DeviceType::IntegratedGpu,
        );

        let (g1, _) = VulkanGuard::open(dir.clone(), "fp/1".into(), 101, 29);
        assert!(takes(&vk, false, Some(&g1)));
        g1.begin_vulkan(&vk);
        drop(g1);

        let (g2, _) = VulkanGuard::open(dir.clone(), "fp/1".into(), 102, 29);
        assert!(!takes(&vk, true, Some(&g2)));
        assert!(takes(&gl, true, Some(&g2)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Windows: renders until a frame shows on a shared texture; its pixels
    /// as RGBA rows, copied out of the texture.
    #[cfg(windows)]
    fn texture_frame(view: &mut ShaderView, renderer: &Renderer) -> Vec<Vec<[u8; 4]>> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if view.render(renderer, Instant::now()) {
                assert_eq!(view.frame().width, 0, "nothing is read back");
                let texture = view.frames.shown_texture().expect("a texture");
                let (width, height) = (texture.width(), texture.height());
                let stride = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
                let buffer = renderer.device.create_buffer(&wgpu::BufferDescriptor {
                    label: None,
                    size: u64::from(stride * height),
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                });
                let mut encoder = renderer
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
                encoder.copy_texture_to_buffer(
                    texture.as_image_copy(),
                    wgpu::TexelCopyBufferInfo {
                        buffer: &buffer,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(stride),
                            rows_per_image: Some(height),
                        },
                    },
                    texture.size(),
                );
                renderer.queue.submit([encoder.finish()]);
                buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
                let _ = renderer.device.poll(wgpu::PollType::wait_indefinitely());
                let data = buffer
                    .slice(..)
                    .get_mapped_range()
                    .expect("mapped readback");
                return (0..height as usize)
                    .map(|y| {
                        (0..width as usize)
                            .map(|x| {
                                let p = y * stride as usize + x * 4;
                                // BGRA in memory.
                                [data[p + 2], data[p + 1], data[p], data[p + 3]]
                            })
                            .collect()
                    })
                    .collect();
            }
            let _ = renderer.device.poll(wgpu::PollType::wait_indefinitely());
        }
        panic!("no frame");
    }

    /// Windows: a renderer on Direct3D 12, whose views can share textures.
    #[cfg(windows)]
    fn d3d12_renderer() -> Option<Renderer> {
        let renderer = Renderer::new(PixelFormat::Bgra)?;
        if renderer.adapter_luid().is_none() {
            eprintln!("not on Direct3D 12: skipped");
            return None;
        }
        Some(renderer)
    }

    #[cfg(windows)]
    #[test]
    fn frames_on_shared_textures_have_the_pixels_read_back_ones_have() {
        let Some(renderer) = d3d12_renderer() else {
            return;
        };
        let mut view = ShaderView::default();
        view.show_on_surfaces(true);
        view.set_size(size(px(4.0), px(2.0)), 2.0);
        let split = |color: u32| {
            layer(
                "struct Uniforms { color: vec4f }\n\
                 fn shade(uv: vec2f) -> vec4f {\n\
                   if (uv.x < 0.5) { return uniforms.color; }\n\
                   return vec4f(0.0, 0.0, 1.0, 0.5);\n\
                 }",
                &[("color", UniformValue::Color(Color(color)))],
            )
        };
        view.set_layer(Some(split(0xff0000ff)));
        let rows = texture_frame(&mut view, &renderer);
        assert_eq!((rows[0].len(), rows.len()), (8, 4));
        assert_eq!(rows[0][0], [255, 0, 0, 255]);
        // Straight blue at half alpha, premultiplied.
        let right = rows[3][7];
        assert_eq!([right[0], right[1]], [0, 0], "{right:?}");
        assert!((127..=128).contains(&right[2]) && (127..=128).contains(&right[3]));
        assert!(!view.wants_frame(), "a still shader renders once");
        let first = view.surface().expect("a shared texture");
        assert_eq!((first.width, first.height), (8, 4));
        // The next frame is on another texture: the one shown stays as it is
        // while the backend's device may read it.
        view.set_layer(Some(split(0x00ff00ff)));
        let rows = texture_frame(&mut view, &renderer);
        assert_eq!(rows[1][0], [0, 255, 0, 255]);
        assert_ne!(view.surface().map(|t| t.texture), Some(first.texture));
    }

    /// Windows: a frame shown on a shared texture moves the frame's serial,
    /// as a read-back one does: the backend shows a transition's start
    /// picture until it moves.
    #[cfg(windows)]
    #[test]
    fn frames_on_shared_textures_count_in_the_frame_serial() {
        let Some(renderer) = d3d12_renderer() else {
            return;
        };
        let mut view = ShaderView::default();
        view.show_on_surfaces(true);
        view.set_size(size(px(2.0), px(2.0)), 1.0);
        let red = |r: f32| {
            layer(
                "struct Uniforms { r: f32 }\n\
                 fn shade(uv: vec2f) -> vec4f { return vec4f(uniforms.r, 0.0, 0.0, 1.0); }",
                &[("r", UniformValue::Number(r))],
            )
        };
        assert_eq!(view.frame().serial, 0);
        view.set_layer(Some(red(0.5)));
        texture_frame(&mut view, &renderer);
        assert_eq!(view.frame().serial, 1);
        view.set_layer(Some(red(1.0)));
        texture_frame(&mut view, &renderer);
        assert_eq!(view.frame().serial, 2);
        assert_eq!(view.frame().width, 0, "nothing is read back");
    }

    #[cfg(windows)]
    #[test]
    fn a_shared_texture_is_rendered_into_again_only_once_the_backend_signals() {
        let Some(renderer) = d3d12_renderer() else {
            return;
        };
        let mut view = ShaderView::default();
        view.show_on_surfaces(true);
        view.set_size(size(px(2.0), px(2.0)), 1.0);
        let red = |r: f32| {
            layer(
                "struct Uniforms { r: f32 }\n\
                 fn shade(uv: vec2f) -> vec4f { return vec4f(uniforms.r, 0.0, 0.0, 1.0); }",
                &[("r", UniformValue::Number(r))],
            )
        };
        // Three frames, each drawn by the backend, which never signals: the
        // texture shown and the two it drew before are all busy.
        let mut drawn = Vec::new();
        for r in [0.25, 0.5, 0.75] {
            view.set_layer(Some(red(r)));
            texture_frame(&mut view, &renderer);
            drawn.push(view.surface().expect("a shared texture"));
        }
        view.set_layer(Some(red(1.0)));
        assert!(!view.render(&renderer, Instant::now()), "skipped");
        assert!(!view.pending(), "no texture was free");
        let last = drawn.last().expect("drawn").value;
        view.frames.signal_surfaces(last);
        assert_eq!(texture_frame(&mut view, &renderer)[0][0], [255, 0, 0, 255]);
    }

    /// Windows: a view whose size changed shows its last frame until a
    /// frame of the new size is done, as a read-back view does; drawing
    /// nothing in between makes a growing view blink.
    #[cfg(windows)]
    #[test]
    fn a_resized_view_shows_its_last_frame_until_the_new_size_has_one() {
        let Some(renderer) = d3d12_renderer() else {
            return;
        };
        let mut view = ShaderView::default();
        view.show_on_surfaces(true);
        view.set_size(size(px(4.0), px(2.0)), 1.0);
        view.set_layer(Some(layer(
            "fn shade(uv: vec2f) -> vec4f { return vec4f(1.0, 0.0, 0.0, 1.0); }",
            &[],
        )));
        texture_frame(&mut view, &renderer);
        // The GPU holds the new size's frame until the stall ends.
        let stall =
            crate::shader_surfaces::Stall::new(&renderer.device, &renderer.queue).expect("a stall");
        view.set_size(size(px(8.0), px(4.0)), 1.0);
        assert!(!view.render(&renderer, Instant::now()), "on its way");
        assert!(view.pending());
        let shown = view.surface().expect("the last frame still shows");
        assert_eq!((shown.width, shown.height), (4, 2));
        drop(stall);
        texture_frame(&mut view, &renderer);
        let shown = view.surface().expect("the new frame shows");
        assert_eq!((shown.width, shown.height), (8, 4));
    }
}
