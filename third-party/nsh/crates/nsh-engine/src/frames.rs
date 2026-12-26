//! Where a view's GPU frames go and how the backend gets them: rendered into
//! a texture and read back into a [`Frame`] the backend draws, or, on Apple
//! platforms and Windows, rendered into surfaces the backend shows as they
//! are (`shader_surfaces`). A view keeps one [`FrameTarget`]; whoever renders
//! its frames asks it where the next one goes ([`FrameTarget::surface_format`],
//! [`FrameTarget::destination`]), encodes into [`FrameTarget::view`] and hands
//! the work back ([`FrameTarget::submit`]). Nothing here waits for the GPU:
//! with every destination busy the frame is skipped, and a frame is collected
//! by a later call once it is done ([`FrameTarget::collect`]).

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, Ordering},
};
#[cfg(target_os = "android")]
use std::sync::{Mutex, MutexGuard, PoisonError};

#[cfg(windows)]
use crate::shader_frame::SharedTexture;
use crate::shader_frame::{Frame, PixelFormat};

/// Starts tracking whether `device` was lost (destroyed, or its driver gone):
/// the flag is set by wgpu's device-lost callback, from any thread.
///
/// wgpu hands a lost device's errors to that callback alone (error scopes and
/// the uncaptured-error handler never see them), so whoever must not call into
/// wgpu with a lost device, like a surface that cannot be told apart from an
/// unconfigured one, reads this flag.
pub(crate) fn track_device_loss(device: &wgpu::Device) -> Arc<AtomicBool> {
    let lost = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&lost);
    device.set_device_lost_callback(move |reason, msg| {
        flag.store(true, Ordering::Release);
        log::warn!("GPU device lost ({reason:?}): {msg}");
    });
    lost
}

/// Bytes to write into buffers just before a frame's commands run: a
/// shader's built-ins and uniforms. They go with the frame, so they are
/// written in the order the frames are submitted, on whichever thread
/// submits them, and each frame keeps the bytes it was encoded with.
#[derive(Default)]
pub(crate) struct Writes {
    /// The built-ins, inline: new with every frame.
    pub(crate) builtins: Option<(wgpu::Buffer, [u8; 32])>,
    /// The uniforms, shared with the frames before while they are the same.
    pub(crate) uniforms: Option<(wgpu::Buffer, Arc<[u8]>)>,
}

/// Writes `writes` into their buffers.
pub(crate) fn write(queue: &wgpu::Queue, writes: &Writes) {
    if let Some((buffer, bytes)) = &writes.builtins {
        queue.write_buffer(buffer, 0, bytes);
    }
    if let Some((buffer, bytes)) = &writes.uniforms {
        queue.write_buffer(buffer, 0, bytes);
    }
}

/// A draw or texture transfer, to finish and submit in order.
pub(crate) struct Submission {
    writes: Writes,
    encoder: wgpu::CommandEncoder,
    completion: Completion,
}

enum Completion {
    #[cfg(any(target_vendor = "apple", windows))]
    Transfer,
    Readback(wgpu::Buffer, Arc<AtomicU8>),
    #[cfg(target_vendor = "apple")]
    Surface(crate::shader_surfaces::Submitted),
}

impl Submission {
    #[cfg(any(target_vendor = "apple", windows))]
    pub(crate) fn transfer(encoder: wgpu::CommandEncoder) -> Self {
        Self {
            writes: Writes::default(),
            encoder,
            completion: Completion::Transfer,
        }
    }

    /// Writes its bytes, finishes and submits its commands.
    pub(crate) fn run(self, queue: &wgpu::Queue) {
        write(queue, &self.writes);
        queue.submit([self.encoder.finish()]);
        match self.completion {
            #[cfg(any(target_vendor = "apple", windows))]
            Completion::Transfer => {}
            Completion::Readback(buffer, flag) => {
                buffer
                    .slice(..)
                    .map_async(wgpu::MapMode::Read, move |result| {
                        let state = if result.is_ok() {
                            state::MAPPED
                        } else {
                            state::FAILED
                        };
                        flag.store(state, Ordering::Release);
                    });
            }
            #[cfg(target_vendor = "apple")]
            Completion::Surface(submitted) => submitted.after_submit(queue),
        }
    }
}

/// The texture format of read-back frames in `format`.
pub(crate) fn texture_format(format: PixelFormat) -> wgpu::TextureFormat {
    match format {
        PixelFormat::Rgba => wgpu::TextureFormat::Rgba8Unorm,
        PixelFormat::Bgra => wgpu::TextureFormat::Bgra8Unorm,
    }
}

/// Where a read-back buffer is.
mod state {
    pub(super) const IDLE: u8 = 0;
    pub(super) const MAPPING: u8 = 1;
    pub(super) const MAPPED: u8 = 2;
    pub(super) const FAILED: u8 = 3;
}

struct Readback {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    /// The frame's number.
    serial: u64,
}

/// The texture read-back frames render into, for one size, and its two
/// buffers.
struct Target {
    width: u32,
    height: u32,
    stride: u32,
    view: wgpu::TextureView,
    texture: wgpu::Texture,
    readbacks: [Readback; 2],
}

impl Target {
    fn newest_mapped(&self) -> Option<usize> {
        let mut newest: Option<usize> = None;
        for (i, r) in self.readbacks.iter().enumerate() {
            match r.state.load(Ordering::Acquire) {
                state::MAPPED if newest.is_none_or(|n| self.readbacks[n].serial < r.serial) => {
                    newest = Some(i)
                }
                state::FAILED => r.state.store(state::IDLE, Ordering::Release),
                _ => {}
            }
        }
        newest
    }

    fn collect_mapped(&self, newest: usize, frame: &mut Frame) -> bool {
        let selected = &self.readbacks[newest];
        let chosen_serial = selected.serial;
        let changed = chosen_serial > frame.serial;
        if changed {
            let data = selected
                .buffer
                .slice(..)
                .get_mapped_range()
                .expect("a mapped readback buffer maps its whole range");
            frame.pixels.clear();
            frame.pixels.extend_from_slice(&data);
            frame.width = self.width;
            frame.height = self.height;
            frame.stride = self.stride;
            frame.serial = chosen_serial;
        }
        // A newer readback can finish while the chosen pixels are copied.
        for r in &self.readbacks {
            if r.serial <= chosen_serial && r.state.load(Ordering::Acquire) == state::MAPPED {
                r.buffer.unmap();
                r.state.store(state::IDLE, Ordering::Release);
            }
        }
        changed
    }
}

/// Where a frame is drawn ([`FrameTarget::destination`]).
#[derive(Clone, Copy)]
pub(crate) enum Destination {
    /// The target's texture, then read-back buffer `.0`.
    Readback(usize),
    /// Surface `.0`.
    #[cfg(any(target_vendor = "apple", windows))]
    Surface(usize),
    /// Android: the texture acquired from the view's window, presented once
    /// submitted ([`FrameTarget::show_on_window`]).
    #[cfg(target_os = "android")]
    Window,
}

/// Android: a `TextureView`'s window that a view's frames are presented to,
/// with no read-back: wgpu renders into the `SurfaceTexture`'s buffers and
/// HWUI composes the newest one under the view's children.
#[cfg(target_os = "android")]
struct Window {
    /// The surface on it, shared with the frame another thread presents;
    /// `None` once the window goes.
    surface: Arc<Mutex<Option<wgpu::Surface<'static>>>>,
    /// How far the frame another thread presents is.
    turn: Arc<AtomicU8>,
    /// The device that renders to it was lost ([`track_device_loss`]).
    lost: Arc<AtomicBool>,
    /// Its configuration, once made for the current size (`None`: to make,
    /// or none could be: [`FrameTarget::configure_window`]).
    config: Option<wgpu::SurfaceConfiguration>,
    /// The texture acquired for the frame being encoded.
    current: Option<(wgpu::SurfaceTexture, wgpu::TextureView)>,
    /// A frame was presented since the last [`FrameTarget::collect`].
    presented: bool,
}

/// Where the frame a thread presents to a window is ([`WindowFrame`]).
#[cfg(target_os = "android")]
mod turn {
    /// None is on its way.
    pub(super) const IDLE: u8 = 0;
    /// The thread has it: the window's next frame waits for a later tick.
    pub(super) const BUSY: u8 = 1;
    /// It was presented, which [`super::FrameTarget::collect`] has not said
    /// yet.
    pub(super) const PRESENTED: u8 = 2;
    /// The window had no texture free: to render again.
    pub(super) const MISSED: u8 = 3;
    /// The window must be configured again, then rendered.
    pub(super) const OUTDATED: u8 = 4;
}

/// Android: a frame for a window, to present on a thread of its own. While it
/// is on its way its view has no other ([`FrameTarget::window_frame`]), and
/// dropping the window waits for it.
#[cfg(target_os = "android")]
pub(crate) struct WindowFrame {
    surface: Arc<Mutex<Option<wgpu::Surface<'static>>>>,
    turn: Arc<AtomicU8>,
    lost: Arc<AtomicBool>,
}

#[cfg(target_os = "android")]
impl WindowFrame {
    /// The window's next texture, `None` when it has none. The window stays
    /// while the texture does.
    pub(crate) fn acquire(&self) -> Option<AcquiredFrame<'_>> {
        let surface = self.surface.lock().unwrap_or_else(PoisonError::into_inner);
        // A surface whose device is lost must not be asked for a texture
        // ([`FrameTarget::acquire`]).
        let (texture, turn) = match surface.as_ref() {
            Some(s) if !self.lost.load(Ordering::Acquire) => match s.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(t)
                | wgpu::CurrentSurfaceTexture::Suboptimal(t) => (Some(t), turn::BUSY),
                wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                    (None, turn::MISSED)
                }
                _ => (None, turn::OUTDATED),
            },
            _ => (None, turn::OUTDATED),
        };
        self.turn.store(turn, Ordering::Release);
        Some(AcquiredFrame {
            texture: texture?,
            turn: &self.turn,
            _surface: surface,
        })
    }
}

/// A window's texture, to render and [`Self::present`].
#[cfg(target_os = "android")]
pub(crate) struct AcquiredFrame<'a> {
    pub(crate) texture: wgpu::SurfaceTexture,
    turn: &'a AtomicU8,
    _surface: MutexGuard<'a, Option<wgpu::Surface<'static>>>,
}

#[cfg(target_os = "android")]
impl AcquiredFrame<'_> {
    /// Presents it, its commands submitted.
    pub(crate) fn present(self, queue: &wgpu::Queue) {
        queue.present(self.texture);
        self.turn.store(turn::PRESENTED, Ordering::Release);
    }
}

#[cfg(target_os = "android")]
impl Drop for Window {
    /// The `ANativeWindow` may go once this returns: a frame on its way is
    /// presented first, the next finds none.
    fn drop(&mut self) {
        self.current = None;
        *self.surface.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// The configuration of a window of `width` × `height` pixels from what its
/// surface offers (`caps`): an 8-bit non-sRGB format (the shaders write
/// the same values they write for read-back), presenting without a
/// queue the UI thread could block on (`Mailbox` where offered; else `Fifo`
/// with one frame in flight) and premultiplied alpha where offered. `None`
/// when it offers no format.
#[cfg(any(target_os = "android", test))]
pub(crate) fn window_config(
    caps: &wgpu::SurfaceCapabilities,
    width: u32,
    height: u32,
) -> Option<wgpu::SurfaceConfiguration> {
    let format = [
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Bgra8Unorm,
    ]
    .into_iter()
    .find(|f| caps.formats.contains(f))
    .or_else(|| caps.formats.iter().copied().find(|f| !f.is_srgb()))
    .or_else(|| caps.formats.first().copied())?;
    let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
        wgpu::PresentMode::Mailbox
    } else {
        wgpu::PresentMode::Fifo
    };
    let alpha_mode = [
        wgpu::CompositeAlphaMode::PreMultiplied,
        wgpu::CompositeAlphaMode::Inherit,
    ]
    .into_iter()
    .find(|m| caps.alpha_modes.contains(m))
    .or_else(|| caps.alpha_modes.first().copied())
    .unwrap_or(wgpu::CompositeAlphaMode::Auto);
    Some(wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        color_space: wgpu::SurfaceColorSpace::Auto,
        width,
        height,
        present_mode,
        desired_maximum_frame_latency: 1,
        alpha_mode,
        view_formats: Vec::new(),
    })
}

/// A view's frames: where they are rendered and the last one collected.
#[derive(Default)]
pub(crate) struct FrameTarget {
    target: Option<Target>,
    serial: u64,
    frame: Frame,
    /// Its frames go to surfaces ([`Self::show_on_surfaces`]).
    #[cfg(any(target_vendor = "apple", windows))]
    on_surfaces: bool,
    /// The surfaces, once a frame was rendered into one.
    #[cfg(any(target_vendor = "apple", windows))]
    surfaces: Option<crate::shader_surfaces::Surfaces>,
    /// The surfaces of the size before the last resize, while the new size
    /// has no frame to show: their frame shows until one does, as a
    /// read-back frame stays shown until the next comes back.
    #[cfg(any(target_vendor = "apple", windows))]
    previous: Option<crate::shader_surfaces::Surfaces>,
    /// Android: the window its frames are presented to, instead of read
    /// back ([`Self::show_on_window`]).
    #[cfg(target_os = "android")]
    window: Option<Window>,
}

#[cfg(target_os = "android")]
impl FrameTarget {
    /// Presents its frames to `window` (an `ANativeWindow`) from the next
    /// one; `false` when wgpu cannot make a surface on it (frames are read
    /// back as before).
    ///
    /// # Safety
    ///
    /// `window` must stay valid until [`Self::drop_window`] or the target is
    /// dropped.
    pub(crate) unsafe fn show_on_window(
        &mut self,
        instance: &wgpu::Instance,
        lost: Arc<AtomicBool>,
        window: std::ptr::NonNull<std::ffi::c_void>,
    ) -> bool {
        use wgpu::rwh::{
            AndroidDisplayHandle, AndroidNdkWindowHandle, RawDisplayHandle, RawWindowHandle,
        };
        self.window = None;
        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(RawDisplayHandle::Android(AndroidDisplayHandle::new())),
            raw_window_handle: RawWindowHandle::AndroidNdk(AndroidNdkWindowHandle::new(window)),
        };
        // SAFETY: the window outlives the surface, as the caller promises.
        match unsafe { instance.create_surface_unsafe(target) } {
            Ok(surface) => {
                self.window = Some(Window {
                    surface: Arc::new(Mutex::new(Some(surface))),
                    turn: Arc::default(),
                    lost,
                    config: None,
                    current: None,
                    presented: false,
                });
                // The read-back frames and their buffers go.
                self.target = None;
                self.frame = Frame::default();
                true
            }
            Err(e) => {
                log::debug!("shaders: no surface on the view's window ({e}); reading frames back");
                false
            }
        }
    }

    /// Stops presenting to its window (it is going): frames are read back.
    pub(crate) fn drop_window(&mut self) {
        self.window = None;
    }

    /// Whether its frames are presented to a window.
    pub(crate) fn on_window(&self) -> bool {
        self.window.is_some()
    }

    /// Configures its window for frames of `width` × `height` pixels when
    /// it is not yet; a window the adapter offers nothing for is dropped
    /// (frames are read back).
    pub(crate) fn configure_window(
        &mut self,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) {
        let Some(window) = &mut self.window else {
            return;
        };
        if window.lost.load(Ordering::Acquire) {
            log::debug!("shaders: the device was lost; reading frames back");
            self.window = None;
            return;
        }
        if window.turn.load(Ordering::Acquire) == turn::BUSY {
            // The thread has its texture: configured once that is presented.
            return;
        }
        if window
            .config
            .as_ref()
            .is_some_and(|c| (c.width, c.height) == (width, height))
        {
            return;
        }
        window.current = None;
        let shared = Arc::clone(&window.surface);
        let guard = shared.lock().unwrap_or_else(PoisonError::into_inner);
        let surface = guard.as_ref().expect("the window's surface");
        let caps = surface.get_capabilities(adapter);
        let Some(config) = window_config(&caps, width, height) else {
            log::debug!("shaders: the view's window offers no format; reading frames back");
            drop(guard);
            self.window = None;
            return;
        };
        log::debug!(
            "shaders: window {width}x{height} {:?} {:?} {:?}",
            config.format,
            config.present_mode,
            config.alpha_mode
        );
        // A window Android abandoned (its `SurfaceTexture` released while
        // the frames were on their way) refuses its configuration. That is
        // no app error, and a surface that was never configured must not be
        // asked for a texture (wgpu panics then): the window goes, and frames
        // wait for the next one. A lost device refuses it too, but wgpu
        // reports that to the device-lost callback only, so no scope sees it
        // (and the surface stays unconfigured): the flag is read as well.
        let scopes = [
            wgpu::ErrorFilter::OutOfMemory,
            wgpu::ErrorFilter::Internal,
            wgpu::ErrorFilter::Validation,
        ]
        .map(|filter| device.push_error_scope(filter));
        surface.configure(device, &config);
        drop(guard);
        let mut refused = None;
        for scope in scopes.into_iter().rev() {
            refused = refused.or(pollster::block_on(scope.pop()));
        }
        if let Some(e) = refused {
            log::debug!("shaders: the view's window refused its configuration ({e})");
            self.window = None;
            return;
        }
        if window.lost.load(Ordering::Acquire) {
            log::debug!("shaders: the device was lost configuring the view's window");
            self.window = None;
            return;
        }
        window.config = Some(config);
    }

    /// Its window's next frame, `width` × `height` pixels, for another thread
    /// to present; `None` while one is on its way or the window is not
    /// configured for it (skipped).
    pub(crate) fn window_frame(&mut self, width: u32, height: u32) -> Option<WindowFrame> {
        let window = self.window.as_mut()?;
        let config = window.config.as_ref()?;
        if (config.width, config.height) != (width, height)
            || window.turn.load(Ordering::Acquire) == turn::BUSY
        {
            return None;
        }
        window.turn.store(turn::BUSY, Ordering::Release);
        self.serial += 1;
        self.frame.serial = self.serial;
        Some(WindowFrame {
            surface: Arc::clone(&window.surface),
            turn: Arc::clone(&window.turn),
            lost: Arc::clone(&window.lost),
        })
    }

    /// Whether the last frame another thread was to present found no texture,
    /// or an outdated window: it is to render again. Said once.
    pub(crate) fn take_missed(&mut self) -> bool {
        let Some(window) = &mut self.window else {
            return false;
        };
        match window.turn.load(Ordering::Acquire) {
            turn::MISSED => {}
            turn::OUTDATED => window.config = None,
            _ => return false,
        }
        window.turn.store(turn::IDLE, Ordering::Release);
        true
    }

    /// The texture of its window's next frame; `None` when none is free
    /// (skipped) or the window must be configured again. A device lost since
    /// the window was configured drops it: wgpu panics, instead of returning
    /// an error, when a texture is asked of a surface its lost device left
    /// unconfigured.
    ///
    /// Only GPU views come here, on their own render thread: a shader's
    /// frame goes to its window as a [`WindowFrame`].
    fn acquire(&mut self) -> Option<Destination> {
        let window = self.window.as_mut()?;
        if window.lost.load(Ordering::Acquire) {
            log::debug!("shaders: the device was lost; reading frames back");
            self.window = None;
            return None;
        }
        window.config.as_ref()?;
        let texture = window
            .surface
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()?
            .get_current_texture();
        let texture = match texture {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return None;
            }
            _ => {
                // Outdated or lost: configured again before the next one.
                window.config = None;
                return None;
            }
        };
        let view = texture.texture.create_view(&Default::default());
        window.current = Some((texture, view));
        Some(Destination::Window)
    }
}

impl FrameTarget {
    /// Renders frames into surfaces (`on`) or reads them back; `true` when
    /// it stopped using surfaces, which drops them (the next frame is read
    /// back, so the caller renders one).
    #[cfg(any(target_vendor = "apple", windows))]
    pub(crate) fn show_on_surfaces(&mut self, on: bool) -> bool {
        if self.on_surfaces == on {
            return false;
        }
        self.on_surfaces = on;
        if on {
            return false;
        }
        self.surfaces = None;
        self.previous = None;
        true
    }

    /// The format the next frame of `width` × `height` pixels is rendered
    /// in: a surface's where its frames go to surfaces, else `format`'s;
    /// `None` when every surface is busy (the frame is skipped). A device
    /// that cannot share surfaces sends the view back to reading frames
    /// back.
    pub(crate) fn surface_format(
        &mut self,
        device: &wgpu::Device,
        format: PixelFormat,
        width: u32,
        height: u32,
    ) -> Option<wgpu::TextureFormat> {
        #[cfg(any(target_vendor = "apple", windows))]
        if self.on_surfaces {
            if self
                .surfaces
                .as_ref()
                .is_none_or(|s| (s.width, s.height) != (width, height))
            {
                // The old size's frame shows until the new size has one.
                if let Some(old) = self.surfaces.take().filter(|s| s.shown_texture().is_some()) {
                    self.previous = Some(old);
                }
                self.surfaces = Some(crate::shader_surfaces::Surfaces::new(width, height));
            }
            match self.surfaces.as_mut().expect("surfaces").free(device) {
                Ok(Some(_)) => return Some(crate::shader_surfaces::FORMAT),
                Ok(None) => return None,
                Err(_) => {
                    log::debug!("shaders: no shared frames on this device; reading frames back");
                    self.on_surfaces = false;
                    self.surfaces = None;
                    self.previous = None;
                }
            }
        }
        #[cfg(target_os = "android")]
        if let Some(config) = self.window.as_ref().and_then(|w| w.config.as_ref()) {
            return Some(config.format);
        }
        #[cfg(not(any(target_vendor = "apple", windows)))]
        let _ = (device, width, height);
        Some(texture_format(format))
    }

    /// Where the next frame of `width` × `height` pixels goes, after
    /// [`Self::surface_format`] gave its format: a free surface, or the
    /// read-back texture and a free buffer; `None` when all are busy (the
    /// GPU is behind: the frame is skipped).
    pub(crate) fn destination(
        &mut self,
        device: &wgpu::Device,
        format: PixelFormat,
        width: u32,
        height: u32,
    ) -> Option<Destination> {
        #[cfg(any(target_vendor = "apple", windows))]
        if self.on_surfaces {
            let surfaces = self.surfaces.as_mut()?;
            return surfaces
                .free(device)
                .ok()
                .flatten()
                .map(Destination::Surface);
        }
        #[cfg(target_os = "android")]
        if self.window.is_some() {
            return self.acquire();
        }
        if self
            .target
            .as_ref()
            .is_none_or(|t| (t.width, t.height) != (width, height))
        {
            self.target = Some(target(device, format, width, height));
        }
        let target = self.target.as_ref().expect("target");
        target
            .readbacks
            .iter()
            .position(|r| r.state.load(Ordering::Acquire) == state::IDLE)
            .map(Destination::Readback)
    }

    /// The texture view a frame for `destination` renders into.
    pub(crate) fn view(&self, destination: Destination) -> &wgpu::TextureView {
        match destination {
            Destination::Readback(_) => &self.target.as_ref().expect("target").view,
            #[cfg(any(target_vendor = "apple", windows))]
            Destination::Surface(i) => self.surfaces.as_ref().expect("surfaces").view(i),
            #[cfg(target_os = "android")]
            Destination::Window => {
                let window = self.window.as_ref().expect("window");
                &window.current.as_ref().expect("an acquired texture").1
            }
        }
    }

    /// Submits `encoder`, which rendered a frame into `destination`'s view:
    /// a surface's frame is ready once the GPU did the work, a read-back
    /// frame is copied into the buffer and mapped. The frame shows from the
    /// [`Self::collect`] after it is done.
    pub(crate) fn submit(
        &mut self,
        queue: &wgpu::Queue,
        destination: Destination,
        encoder: wgpu::CommandEncoder,
    ) {
        self.submit_on(queue, None, destination, encoder, Writes::default());
    }

    /// As [`Self::submit`], after writing `writes`. When using `send`, the
    /// destination is busy as soon as the frame is queued, before the
    /// submitting thread finishes the encoder and sends it to the GPU.
    pub(crate) fn submit_on(
        &mut self,
        queue: &wgpu::Queue,
        send: Option<&dyn Fn(Submission)>,
        destination: Destination,
        mut encoder: wgpu::CommandEncoder,
        writes: Writes,
    ) {
        self.serial += 1;
        let completion = match destination {
            #[cfg(target_vendor = "apple")]
            Destination::Surface(i) => Completion::Surface(
                self.surfaces
                    .as_mut()
                    .expect("surfaces")
                    .submitting(i, self.serial),
            ),
            #[cfg(windows)]
            Destination::Surface(i) => {
                write(queue, &writes);
                queue.submit([encoder.finish()]);
                self.surfaces
                    .as_mut()
                    .expect("surfaces")
                    .submitted(i, self.serial, queue);
                return;
            }
            // A GPU view's frame (see [`Self::acquire`]), presented once
            // submitted, on this thread: the next frame's texture is
            // acquired only after.
            #[cfg(target_os = "android")]
            Destination::Window => {
                let _ = send;
                let window = self.window.as_mut().expect("window");
                let (texture, view) = window.current.take().expect("an acquired texture");
                drop(view);
                write(queue, &writes);
                queue.submit([encoder.finish()]);
                queue.present(texture);
                window.presented = true;
                self.frame.serial = self.serial;
                return;
            }
            Destination::Readback(i) => {
                let target = self.target.as_mut().expect("target");
                let (width, height, stride) = (target.width, target.height, target.stride);
                let readback = &mut target.readbacks[i];
                encoder.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture: &target.texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyBufferInfo {
                        buffer: &readback.buffer,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(stride),
                            rows_per_image: Some(height),
                        },
                    },
                    wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                );
                readback.serial = self.serial;
                readback.state.store(state::MAPPING, Ordering::Release);
                Completion::Readback(readback.buffer.clone(), readback.state.clone())
            }
        };
        let submission = Submission {
            writes,
            encoder,
            completion,
        };
        match send {
            Some(send) => send(submission),
            None => submission.run(queue),
        }
    }

    /// The frame for the last [`Self::destination`] is not coming. Android's
    /// window is configured again before its next one: dropping the texture
    /// acquired from it does not give it back on Vulkan, only a new swapchain
    /// does. The other destinations are free until submitted to.
    pub(crate) fn abandon(&mut self) {
        #[cfg(target_os = "android")]
        if let Some(window) = &mut self.window {
            window.current = None;
            window.config = None;
        }
    }

    /// Whether a frame is on its way back from the GPU.
    pub(crate) fn pending(&self) -> bool {
        #[cfg(any(target_vendor = "apple", windows))]
        if self.surfaces.as_ref().is_some_and(|s| s.pending()) {
            return true;
        }
        // Readbacks from before the view had a window do not count: `collect`
        // no longer takes them.
        #[cfg(target_os = "android")]
        if let Some(window) = &self.window {
            return window.turn.load(Ordering::Acquire) != turn::IDLE;
        }
        self.target.as_ref().is_some_and(|t| {
            t.readbacks
                .iter()
                .any(|r| r.state.load(Ordering::Acquire) != state::IDLE)
        })
    }

    /// The last frame collected (empty until one is, and while its frames
    /// go to surfaces; on Windows its serial still counts the frames shown
    /// on shared textures).
    pub(crate) fn frame(&self) -> &Frame {
        &self.frame
    }

    /// Takes the last frame collected, leaving an empty one; give it back
    /// with [`Self::restore_frame`].
    pub(crate) fn take_frame(&mut self) -> Frame {
        std::mem::take(&mut self.frame)
    }

    /// Puts back a frame [`Self::take_frame`] took.
    pub(crate) fn restore_frame(&mut self, frame: Frame) {
        self.frame = frame;
    }

    /// Retires the displayed and in-flight frames; `true` when one was shown.
    pub(crate) fn clear_frame(&mut self) -> bool {
        let had = self.frame.width != 0;
        #[cfg(any(target_vendor = "apple", windows))]
        let had = had || self.shown_texture().is_some();
        self.frame = Frame::default();
        self.target = None;
        #[cfg(any(target_vendor = "apple", windows))]
        {
            self.surfaces = None;
            self.previous = None;
        }
        #[cfg(target_os = "android")]
        if let Some(window) = &mut self.window {
            window.current = None;
            window.presented = false;
        }
        had
    }

    /// Windows: the texture of the last frame collected, while its frames go
    /// to textures ([`Self::show_on_surfaces`]). Each call is a draw: the
    /// backend signals the value returned once its frame is submitted.
    #[cfg(windows)]
    pub(crate) fn surface(&self) -> Option<SharedTexture> {
        (self.surfaces.as_ref().and_then(|s| s.shown()))
            .or_else(|| self.previous.as_ref().and_then(|s| s.shown()))
    }

    /// The surface of the last frame collected, while its frames go to
    /// surfaces ([`Self::show_on_surfaces`]).
    #[cfg(target_vendor = "apple")]
    pub(crate) fn surface(&self) -> Option<&objc2_io_surface::IOSurfaceRef> {
        (self.surfaces.as_ref().and_then(|s| s.shown()))
            .or_else(|| self.previous.as_ref().and_then(|s| s.shown()))
    }

    /// Shows the frame just submitted into `destination` at once (the
    /// render thread shows it itself): `Some` with its surface when it went
    /// to one; a read-back frame is collected as before.
    #[cfg(target_vendor = "apple")]
    pub(crate) fn present(
        &mut self,
        destination: Destination,
    ) -> Option<objc2_core_foundation::CFRetained<objc2_io_surface::IOSurfaceRef>> {
        let Destination::Surface(i) = destination else {
            return None;
        };
        let surface = self.surfaces.as_mut()?.present(i);
        self.previous = None;
        Some(surface)
    }

    /// The texture of the frame shown on a surface (or the one of the size
    /// before, while the new size has none).
    #[cfg(any(target_vendor = "apple", windows))]
    pub(crate) fn shown_texture(&self) -> Option<&wgpu::Texture> {
        (self.surfaces.as_ref().and_then(|s| s.shown_texture()))
            .or_else(|| self.previous.as_ref().and_then(|s| s.shown_texture()))
    }

    /// Shows the newest frame done: on its surface, or copied into
    /// [`Self::frame`] from the newest mapped buffer; `true` when the frame
    /// shown is new. The caller polls the device first.
    pub(crate) fn collect(&mut self) -> bool {
        #[cfg(any(target_vendor = "apple", windows))]
        if let Some(surfaces) = &mut self.surfaces
            && surfaces.collect()
        {
            #[cfg(windows)]
            {
                self.frame.serial = surfaces.shown_serial();
            }
            self.previous = None;
            return true;
        }
        #[cfg(target_os = "android")]
        if let Some(window) = &mut self.window {
            let presented = window
                .turn
                .compare_exchange(
                    turn::PRESENTED,
                    turn::IDLE,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok();
            return std::mem::take(&mut window.presented) || presented;
        }
        self.target.as_ref().is_some_and(|target| {
            target
                .newest_mapped()
                .is_some_and(|newest| target.collect_mapped(newest, &mut self.frame))
        })
    }

    /// Signals the surfaces' fence from the CPU, as the backend's device
    /// does once a frame is submitted.
    #[cfg(all(windows, test))]
    pub(crate) fn signal_surfaces(&self, value: u64) {
        if let Some(surfaces) = &self.surfaces {
            surfaces.signal(value);
        }
    }

    /// Remaps the first read-back buffer without polling, so tests can
    /// verify clearing retires an in-flight read-back before it collects.
    #[cfg(test)]
    pub(crate) fn remap_readback_for_test(&mut self) -> Arc<AtomicU8> {
        self.serial += 1;
        let readback = &mut self.target.as_mut().expect("target").readbacks[0];
        readback.serial = self.serial;
        readback.state.store(state::MAPPING, Ordering::Release);
        let completion = readback.state.clone();
        let flag = completion.clone();
        readback
            .buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                flag.store(
                    if result.is_ok() {
                        state::MAPPED
                    } else {
                        state::FAILED
                    },
                    Ordering::Release,
                );
            });
        completion
    }

    #[cfg(test)]
    pub(crate) fn is_readback_mapping(flag: &AtomicU8) -> bool {
        flag.load(Ordering::Acquire) == state::MAPPING
    }
}

fn target(device: &wgpu::Device, format: PixelFormat, width: u32, height: u32) -> Target {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("nsh frame"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: texture_format(format),
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let stride = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let readback = || Readback {
        buffer: device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("nsh frame read-back"),
            size: u64::from(stride) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        }),
        state: Arc::new(AtomicU8::new(state::IDLE)),
        serial: 0,
    };
    Target {
        width,
        height,
        stride,
        view: texture.create_view(&Default::default()),
        texture,
        readbacks: [readback(), readback()],
    }
}

#[cfg(all(test, target_vendor = "apple"))]
pub(crate) mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::shader::Renderer;

    pub(crate) fn clear(
        device: &wgpu::Device,
        view: &wgpu::TextureView,
        color: wgpu::Color,
    ) -> wgpu::CommandEncoder {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(color),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        encoder
    }

    #[test]
    fn a_destroyed_device_is_tracked_as_lost() {
        let Some((device, _queue)) = Renderer::metal_device_for_test() else {
            eprintln!("no Metal GPU: skipped");
            return;
        };
        let lost = track_device_loss(&device);
        assert!(!lost.load(Ordering::Acquire));
        device.destroy();
        let start = std::time::Instant::now();
        while !lost.load(Ordering::Acquire) {
            let _ = device.poll(wgpu::PollType::Poll);
            assert!(
                start.elapsed() < std::time::Duration::from_secs(10),
                "the device-lost callback never ran"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn a_readback_completed_after_selection_stays_pending() {
        let Some((device, queue)) = Renderer::metal_device_for_test() else {
            eprintln!("no Metal GPU: skipped");
            return;
        };
        let mut frames = FrameTarget::default();
        let mut draw = |color| {
            let destination = frames
                .destination(&device, PixelFormat::Bgra, 1, 1)
                .unwrap();
            let encoder = clear(&device, frames.view(destination), color);
            let queued = Cell::new(None);
            frames.submit_on(
                &queue,
                Some(&|submission| queued.set(Some(submission))),
                destination,
                encoder,
                Writes::default(),
            );
            queued.into_inner().unwrap()
        };
        let first = draw(wgpu::Color::RED);
        let second = draw(wgpu::Color::GREEN);
        first.run(&queue);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let target = frames.target.as_ref().unwrap();
        let chosen = target.newest_mapped().unwrap();

        second.run(&queue);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert!(target.collect_mapped(chosen, &mut frames.frame));
        assert_eq!(frames.frame().pixels[..4], [0, 0, 255, 255]);
        assert!(
            frames.pending(),
            "newer readback must keep the view scheduled"
        );
        assert!(frames.collect());
        assert_eq!(frames.frame().pixels[..4], [0, 255, 0, 255]);
        assert!(!frames.pending());
    }

    #[test]
    fn an_apple_surface_keeps_its_previous_frame_across_resizes_until_the_new_size_collects() {
        let Some((device, queue)) = Renderer::metal_device_for_test() else {
            eprintln!("no Metal GPU: skipped");
            return;
        };
        let mut frames = FrameTarget::default();
        frames.show_on_surfaces(true);

        let submit_size =
            |frames: &mut FrameTarget, width: u32, height: u32, color: wgpu::Color| {
                let _ = frames
                    .surface_format(&device, PixelFormat::Rgba, width, height)
                    .expect("a surface format");
                let destination = frames
                    .destination(&device, PixelFormat::Rgba, width, height)
                    .expect("a free surface");
                let encoder = clear(&device, frames.view(destination), color);
                let queued = Cell::new(None);
                frames.submit_on(
                    &queue,
                    Some(&|submission| queued.set(Some(submission))),
                    destination,
                    encoder,
                    Writes::default(),
                );
                queued.into_inner().expect("a submission")
            };

        // 1. Collect an initial 4x2 frame.
        submit_size(&mut frames, 4, 2, wgpu::Color::RED).run(&queue);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert!(frames.collect());
        let first = frames.surface().expect("initial surface");
        assert_eq!((first.width(), first.height()), (4, 2));
        assert_eq!(
            frames.shown_texture().map(|t| (t.width(), t.height())),
            Some((4, 2))
        );

        // 2. Resize to 8x4 without letting the new frame complete yet: the 4x2
        //    surface stays visible instead of clearing to None.
        let _pending_8x4 = submit_size(&mut frames, 8, 4, wgpu::Color::GREEN);
        let kept = frames.surface().expect("previous surface stays shown");
        assert_eq!((kept.width(), kept.height()), (4, 2));
        assert_eq!(
            frames.shown_texture().map(|t| (t.width(), t.height())),
            Some((4, 2))
        );

        // 3. Resize again to 12x6 before 8x4 ever collects: consecutive resizes
        //    keep the last shown 4x2 surface rather than overwriting previous
        //    with the empty 8x4 pool.
        let pending_12x6 = submit_size(&mut frames, 12, 6, wgpu::Color::BLUE);
        let kept_again = frames
            .surface()
            .expect("previous surface survives back-to-back resizes");
        assert_eq!((kept_again.width(), kept_again.height()), (4, 2));

        // 4. Once 12x6 completes and collects, the new surface replaces it and
        //    previous is released.
        pending_12x6.run(&queue);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert!(frames.collect());
        let resized = frames.surface().expect("resized surface");
        assert_eq!((resized.width(), resized.height()), (12, 6));
        assert!(
            frames.previous.is_none(),
            "previous pool is dropped once the new size collects"
        );

        // 5. Collapsing while only previous has a shown frame reports that a
        //    frame was shown and retires both pools.
        let _pending_16x8 = submit_size(&mut frames, 16, 8, wgpu::Color::RED);
        assert!(frames.previous.is_some());
        assert!(
            frames.clear_frame(),
            "clear_frame sees the retained previous frame"
        );
        assert!(frames.surface().is_none());
        assert!(frames.previous.is_none());
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;

    fn caps(
        formats: &[wgpu::TextureFormat],
        modes: &[wgpu::PresentMode],
        alpha: &[wgpu::CompositeAlphaMode],
    ) -> wgpu::SurfaceCapabilities {
        wgpu::SurfaceCapabilities {
            formats: formats.to_vec(),
            present_modes: modes.to_vec(),
            alpha_modes: alpha.to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn a_window_presents_without_a_queue_the_ui_thread_waits_on() {
        use wgpu::{CompositeAlphaMode as A, PresentMode as P, TextureFormat as F};
        let config = window_config(
            &caps(
                &[F::Rgba8UnormSrgb, F::Rgba8Unorm],
                &[P::Fifo, P::Mailbox],
                &[A::Opaque, A::PreMultiplied, A::Inherit],
            ),
            1080,
            2400,
        )
        .expect("a config");
        assert_eq!(
            config.format,
            F::Rgba8Unorm,
            "the values read-back frames have"
        );
        assert_eq!(config.present_mode, P::Mailbox);
        assert_eq!(config.alpha_mode, A::PreMultiplied);
        assert_eq!((config.width, config.height), (1080, 2400));
        assert_eq!(config.desired_maximum_frame_latency, 1);

        // Fifo alone: one frame in flight; an sRGB format only when it is all.
        let config = window_config(
            &caps(&[F::Rgba8UnormSrgb], &[P::Fifo], &[A::Opaque, A::Inherit]),
            4,
            4,
        )
        .expect("a config");
        assert_eq!(config.format, F::Rgba8UnormSrgb);
        assert_eq!(config.present_mode, P::Fifo);
        assert_eq!(config.alpha_mode, A::Inherit);

        assert!(window_config(&caps(&[], &[P::Fifo], &[A::Opaque]), 4, 4).is_none());
    }
}
