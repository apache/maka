//! The graphics devices of the main thread and each window's swap chain.
//!
//! One Direct3D 11 device (hardware, else WARP) and the Direct2D device and
//! device context on it serve every surface of the thread ([`with`]); each
//! window has a flip-model swap chain ([`SwapChain`]) the context draws
//! into in turn. The swap chain is sequential: a back buffer keeps the
//! frame it showed two presents ago, so a frame draws only what changed
//! since then and presents its changed rectangles (`Present1`). A window
//! draws only when its swap chain has room for a frame
//! ([`SwapChain::ready`]): one frame in flight, so no present waits for
//! the vertical blank and several windows share a thread (docs/dev/windows.md
//! "Frame pacing"). When the device is lost (a driver update, a GPU reset),
//! [`lost`] drops it and bumps [`generation`]: caches of device resources
//! (bitmaps, brushes, command lists) compare the generation they were made
//! in and make them again.
//!
//! DirectWrite's shared factory is free-threaded and also used by the
//! engine thread ([`dwrite`]).

use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM, RECT, WAIT_OBJECT_0, WPARAM},
        Graphics::{
            Direct2D::{
                Common::{
                    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
                },
                D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
                D2D1_BITMAP_PROPERTIES1, D2D1_DEBUG_LEVEL_NONE, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
                D2D1_FACTORY_OPTIONS, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1CreateFactory,
                ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1,
            },
            Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP},
            Direct3D11::{
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS,
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
                ID3D11Device,
            },
            DirectWrite::{DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory2},
            Dxgi::{
                Common::{
                    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN,
                    DXGI_SAMPLE_DESC,
                },
                CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_PRESENT,
                DXGI_PRESENT_PARAMETERS, DXGI_SCALING_NONE, DXGI_SWAP_CHAIN_DESC1,
                DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
                DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice,
                IDXGIDevice1, IDXGIDevice3, IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
                IDXGISwapChain2,
            },
            Gdi::InvalidateRect,
        },
        System::Threading::{
            RegisterWaitForSingleObject, UnregisterWait, UnregisterWaitEx, WT_EXECUTEINWAITTHREAD,
            WT_EXECUTEONLYONCE, WaitForSingleObject,
        },
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::{Interface, Result},
};

/// The devices of the main thread.
pub(crate) struct Gfx {
    /// The Direct3D device (swap chains, video frames).
    pub(crate) d3d: ID3D11Device,
    /// The Direct2D factory (geometries, stroke styles).
    pub(crate) factory: ID2D1Factory1,
    /// The Direct2D device.
    pub(crate) device: ID2D1Device,
    /// The one device context every surface draws with.
    pub(crate) dc: ID2D1DeviceContext,
}

thread_local! {
    static GFX: RefCell<Option<std::rc::Rc<Gfx>>> = const { RefCell::new(None) };
    static GENERATION: Cell<u64> = const { Cell::new(1) };
    /// True once [`trim`] ran while no window on this thread is paintable;
    /// cleared on the next graphics use so repeated visibility notifications
    /// while hidden do not re-flush the device.
    static TRIMMED: Cell<bool> = const { Cell::new(false) };
}

#[cfg(test)]
static BUDGET_CLEAR_GATE: std::sync::RwLock<()> = std::sync::RwLock::new(());

#[cfg(test)]
thread_local! {
    static FAIL_NEXT_SWAP_CREATE: Cell<Option<windows::core::HRESULT>> = const { Cell::new(None) };
    static FAIL_NEXT_RESIZE: Cell<Option<windows::core::HRESULT>> = const { Cell::new(None) };
    static FAIL_NEXT_TARGET: Cell<Option<windows::core::HRESULT>> = const { Cell::new(None) };
    static FAIL_EVERY_TARGET: Cell<Option<windows::core::HRESULT>> = const { Cell::new(None) };
    static FAIL_NEXT_PRESENT: Cell<Option<windows::core::HRESULT>> = const { Cell::new(None) };
    static FAIL_NEXT_REGISTER_WAIT: Cell<bool> = const { Cell::new(false) };
    static OWNS_BUDGET_CLEAR_GATE: Cell<bool> = const { Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn fail_next_swap_create(hr: windows::core::HRESULT) {
    FAIL_NEXT_SWAP_CREATE.with(|f| f.set(Some(hr)));
}

#[cfg(test)]
pub(crate) fn fail_next_resize(hr: windows::core::HRESULT) {
    FAIL_NEXT_RESIZE.with(|f| f.set(Some(hr)));
}

/// Every `target()` fails with `hr` until called again with `None`.
#[cfg(test)]
pub(crate) fn fail_every_target(hr: Option<windows::core::HRESULT>) {
    FAIL_EVERY_TARGET.with(|f| f.set(hr));
}

#[cfg(test)]
pub(crate) fn fail_next_target(hr: windows::core::HRESULT) {
    FAIL_NEXT_TARGET.with(|f| f.set(Some(hr)));
}

#[cfg(test)]
pub(crate) fn fail_next_present(hr: windows::core::HRESULT) {
    FAIL_NEXT_PRESENT.with(|f| f.set(Some(hr)));
}

#[cfg(test)]
pub(crate) fn fail_next_register_wait() {
    FAIL_NEXT_REGISTER_WAIT.with(|f| f.set(true));
}

/// The thread's devices, made on first use.
pub(crate) fn get() -> Result<std::rc::Rc<Gfx>> {
    TRIMMED.with(|t| t.set(false));
    if let Some(g) = GFX.with(|g| g.borrow().clone()) {
        return Ok(g);
    }
    let g = std::rc::Rc::new(Gfx::new()?);
    GFX.with(|cell| *cell.borrow_mut() = Some(g.clone()));
    Ok(g)
}

/// Releases transient Direct2D/Direct3D caches, cached image GPU bitmaps, and
/// unleased decoded images from the core image budget, trims driver-managed GPU
/// memory, and releases process memory when no window on this thread is visible
/// and unminimized.
pub(crate) fn trim() {
    if TRIMMED.with(|t| t.replace(true)) {
        return;
    }
    crate::render::clear_motion_caches();
    crate::decor::clear_caches();
    crate::canvas::clear_spare_tiles();
    crate::image::clear_bitmaps();
    // Drop unleased decoded CPU images after releasing GPU bitmaps so both
    // driver pools and process heaps can reclaim the freed buffers below.
    #[cfg(test)]
    let _budget_guard = (!OWNS_BUDGET_CLEAR_GATE.with(Cell::get))
        .then(|| BUDGET_CLEAR_GATE.read().unwrap_or_else(|e| e.into_inner()));
    nsh_core::image::budget().clear();
    #[cfg(test)]
    drop(_budget_guard);
    if let Some(gfx) = GFX.with(|g| g.borrow().clone()) {
        // SAFETY: COM calls on the live single-threaded graphics devices; flushing
        // the immediate context drops deferred references to released swap chains
        // and bitmaps before Direct2D/DXGI trim their internal pools.
        unsafe {
            gfx.dc.SetTarget(None);
            if let Ok(ctx) = gfx.d3d.GetImmediateContext() {
                ctx.ClearState();
                ctx.Flush();
            }
            gfx.device.ClearResources(0);
            if let Ok(dxgi3) = gfx.d3d.cast::<IDXGIDevice3>() {
                dxgi3.Trim();
            }
        }
    }
    crate::app::release_process_memory();
}

fn clear_device_caches() {
    crate::canvas::clear_thread_cache();
    crate::decor::clear_thread_cache();
    crate::render::clear_geometry_cache();
    crate::render::clear_motion_caches();
    crate::text::clear_thread_cache();
    crate::image::clear_thread_cache();
    crate::shader::clear_thread_cache();
}

/// The device was lost: drops it (the next [`get`] makes a new one) and
/// invalidates device resources made so far.
pub(crate) fn lost() {
    log::warn!("the graphics device was lost; recreating it");
    clear_device_caches();
    let _ = GFX.try_with(|g| g.borrow_mut().take());
    let _ = GENERATION.try_with(|g| g.set(g.get() + 1));
    let _ = TRIMMED.try_with(|t| t.set(false));
}

/// Drops every COM object this UI thread's caches keep (Direct2D / Direct3D
/// resources, DirectWrite formats and fonts, WebView2 environments, the
/// backdrops' compositor) once its last surface closes, so main-thread callers
/// never release COM objects inside `ExitProcess` TLS destructors or after
/// `OleUninitialize`. A new `thread_local!` that keeps one on the UI thread is
/// cleared here too. The exception is `web::WATCHES`: a running download is
/// kept until it ends.
pub(crate) fn release_thread_resources() {
    clear_device_caches();
    crate::chrome::clear_thread_cache();
    crate::fps::clear_thread_cache();
    crate::text::clear_presentation_fonts();
    crate::text_input::clear_thread_cache();
    crate::native::clear_thread_cache();
    crate::backdrop::clear_thread_cache();
    let _ = GFX.try_with(|g| g.borrow_mut().take());
    let _ = GENERATION.try_with(|g| g.set(g.get() + 1));
    let _ = TRIMMED.try_with(|t| t.set(false));
}

/// Bumped whenever the device is replaced: device resources made in an
/// older generation must be made again.
pub(crate) fn generation() -> u64 {
    GENERATION.with(Cell::get)
}

#[cfg(test)]
pub(crate) fn is_trimmed() -> bool {
    TRIMMED.with(Cell::get)
}

#[cfg(test)]
pub(crate) fn is_cached() -> bool {
    GFX.with(|g| g.borrow().is_some())
}

impl Gfx {
    fn new() -> Result<Gfx> {
        let d3d = create_d3d(D3D_DRIVER_TYPE_HARDWARE).or_else(|err| {
            log::warn!("no hardware Direct3D device ({err}); drawing with WARP");
            create_d3d(D3D_DRIVER_TYPE_WARP)
        })?;
        let options = D2D1_FACTORY_OPTIONS {
            debugLevel: D2D1_DEBUG_LEVEL_NONE,
        };
        // SAFETY: plain factory creation with valid options.
        let factory: ID2D1Factory1 =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, Some(&options))? };
        let dxgi: IDXGIDevice = d3d.cast()?;
        // The device queues three frames in all by default, whatever the
        // swap chains allow each: with several windows a present would wait
        // for the vertical blank of another window's frames. Every swap
        // chain is gated on its own latency waitable object (one frame in
        // flight, `SwapChain::ready`), so the frames queued at once are about
        // the number of windows: this is only a ceiling for that.
        if let Ok(dxgi1) = d3d.cast::<IDXGIDevice1>() {
            // SAFETY: a COM call on a live device.
            let _ = unsafe { dxgi1.SetMaximumFrameLatency(MAX_DEVICE_LATENCY) };
        }
        // SAFETY: COM calls on live objects.
        let device = unsafe { factory.CreateDevice(&dxgi)? };
        // SAFETY: as above.
        let dc = unsafe { device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };
        Ok(Gfx {
            d3d,
            factory,
            device,
            dc,
        })
    }
}

fn create_d3d(driver: D3D_DRIVER_TYPE) -> Result<ID3D11Device> {
    let mut device = None;
    // NSH draws with a device from the thread that made it (video decoding,
    // which also uses it, takes Direct3D's multithread lock). The worker
    // threads drivers otherwise start for each device (about 28 on NVIDIA,
    // 15 on AMD) take that submission off the drawing thread, but here they
    // only contend with the UI threads, costing CPU and, with a device per
    // thread, frames (docs/dev/windows.md "Devices"). The flag changes no
    // thread safety: calls stay valid from any thread, the driver just does
    // its work on the calling one.
    let base = D3D11_CREATE_DEVICE_BGRA_SUPPORT
        | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS;
    let flags = base | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
    // SAFETY: out pointer to a local; default feature levels.
    let video = unsafe {
        D3D11CreateDevice(
            None,
            driver,
            Default::default(),
            flags,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    };
    if video.is_err() {
        // Some drivers (and WARP on old systems) lack video support.
        // SAFETY: as above.
        unsafe {
            D3D11CreateDevice(
                None,
                driver,
                Default::default(),
                base,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?
        };
    }
    device.ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))
}

/// DirectWrite's shared factory (free-threaded: any thread may use it).
pub(crate) fn dwrite() -> IDWriteFactory2 {
    static DWRITE: std::sync::OnceLock<IDWriteFactory2> = std::sync::OnceLock::new();
    DWRITE
        .get_or_init(|| {
            // SAFETY: plain factory creation; the shared factory is free-threaded
            // and lives for the process, avoiding COM release inside thread-exit
            // TLS destructors or after `OleUninitialize`.
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
                .expect("DirectWrite is part of every supported Windows")
        })
        .clone()
}

/// Bitmap properties of a target of the device context at `scale`.
pub(crate) fn target_properties(scale: f32, premultiplied: bool) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: if premultiplied {
                D2D1_ALPHA_MODE_PREMULTIPLIED
            } else {
                D2D1_ALPHA_MODE_IGNORE
            },
        },
        dpiX: 96.0 * scale,
        dpiY: 96.0 * scale,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        colorContext: std::mem::ManuallyDrop::new(None),
    }
}

/// The most frames the device queues (the maximum DXGI takes).
const MAX_DEVICE_LATENCY: u32 = 16;

/// The longest a resized window waits for its swap chain's frame in flight
/// ([`SwapChain::wait_ready`]): a few vertical blanks at the slowest rates.
const RESIZE_FRAME_WAIT: std::time::Duration = std::time::Duration::from_millis(50);

/// Whether DWM shows window `hwnd`: visible, its top-level window neither
/// minimized nor cloaked.
fn composed(hwnd: HWND) -> bool {
    use windows::Win32::{
        Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
        UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, IsIconic, IsWindowVisible},
    };
    // SAFETY: plain calls on a window handle (an invalid one answers no);
    // the attribute is written into a local of its size.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        if IsIconic(root).as_bool() {
            return false;
        }
        let mut cloaked = 0u32;
        let read = DwmGetWindowAttribute(
            root,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            std::mem::size_of::<u32>() as u32,
        );
        read.is_err() || cloaked == 0
    }
}

/// The flags every swap chain is made (and resized) with: frames are paced
/// on its latency waitable object ([`SwapChain::ready`]).
pub(crate) const SWAP_CHAIN_FLAGS: DXGI_SWAP_CHAIN_FLAG =
    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;

/// A window's swap chain and the bitmap of its back buffer.
pub(crate) struct SwapChain {
    swap: IDXGISwapChain1,
    target: Option<ID2D1Bitmap1>,
    /// Size in pixels.
    pub(crate) size: (u32, u32),
    /// The generation of the device it was made on.
    generation: u64,
    /// What the last frame presented changed (pixels); `None`: all of it
    /// (or the buffers' content is unknown: new, resized).
    last: Option<Vec<RECT>>,
    /// A frame was presented since the buffers were made or resized.
    shown: bool,
    /// A composition swap chain uses premultiplied alpha even for opaque content.
    premultiplied: bool,
    /// Frame pacing: one frame in flight per swap chain.
    latency: Latency,
}

/// What a callback of the thread pool shares with the window's thread.
struct Wake {
    /// A frame latency token is held: the next present has room in the
    /// queue and does not wait for the vertical blank.
    holding: AtomicBool,
    /// A wait is registered and has not fired.
    armed: AtomicBool,
    /// The window to post `WM_NSH_PAINT` to.
    hwnd: isize,
}

/// The frame latency waitable object of one swap chain. A window whose
/// queue is full does not draw (and does not block its thread in
/// `Present`): it is asked to paint again when the compositor frees a
/// frame, so every window of a thread gets its own vblank.
struct Latency {
    handle: HANDLE,
    wake: Arc<Wake>,
    /// The registered wait, if any (`armed`).
    wait: Cell<HANDLE>,
}

/// The thread pool's callback once a swap chain has room for a frame.
unsafe extern "system" fn latency_signaled(context: *mut std::ffi::c_void, _timeout: bool) {
    // SAFETY: `context` is an `Arc<Wake>` leaked by `Latency::defer`, taken
    // back here exactly once (the wait fires once).
    let wake = unsafe { Arc::from_raw(context as *const Wake) };
    wake.holding.store(true, Ordering::Release);
    wake.armed.store(false, Ordering::Release);
    let hwnd = HWND(wake.hwnd as *mut _);
    // SAFETY: posting to a window of another thread is allowed; a destroyed
    // window just fails. A posted message comes before `WM_PAINT`, which waits
    // for every other message of the thread (and, with several windows
    // drawing, for their paints in turn). If posting fails (e.g. queue
    // exhaustion), fall back to thread-safe `InvalidateRect` so the window
    // still wakes.
    if unsafe {
        PostMessageW(
            Some(hwnd),
            crate::window::WM_NSH_PAINT,
            WPARAM(0),
            LPARAM(0),
        )
    }
    .is_err()
    {
        // SAFETY: `InvalidateRect` is safe from any thread; invalid HWND fails.
        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
    }
}

impl Latency {
    /// The latency waitable object of `swap`, one frame in flight, waking
    /// `hwnd`.
    fn new(swap: &IDXGISwapChain1, hwnd: HWND) -> Result<Latency> {
        let swap: IDXGISwapChain2 = swap.cast()?;
        // SAFETY: COM calls on a live swap chain made with the waitable flag.
        let handle = unsafe {
            swap.SetMaximumFrameLatency(1)?;
            swap.GetFrameLatencyWaitableObject()
        };
        Ok(Latency {
            handle,
            wake: Arc::new(Wake {
                holding: AtomicBool::new(false),
                armed: AtomicBool::new(false),
                hwnd: hwnd.0 as isize,
            }),
            wait: Cell::new(HANDLE::default()),
        })
    }

    /// Whether a frame may be drawn and presented now (takes a token).
    fn ready(&self) -> bool {
        if self.wake.holding.load(Ordering::Acquire) {
            return true;
        }
        // SAFETY: a poll of a live semaphore.
        if unsafe { WaitForSingleObject(self.handle, 0) } == WAIT_OBJECT_0 {
            self.wake.holding.store(true, Ordering::Release);
            return true;
        }
        false
    }

    /// Waits until a frame may be drawn (takes a token), at most `timeout`.
    /// A wait [`Latency::defer`] registered is cancelled first: it would take
    /// the token in this one's place and hand it over only through
    /// `holding`, which a blocking wait does not see until it times out.
    fn wait(&self, timeout: std::time::Duration) -> bool {
        self.cancel();
        if self.wake.holding.load(Ordering::Acquire) {
            return true;
        }
        let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
        // SAFETY: a wait on a live semaphore.
        if unsafe { WaitForSingleObject(self.handle, ms) } == WAIT_OBJECT_0 {
            self.wake.holding.store(true, Ordering::Release);
            return true;
        }
        false
    }

    /// Unregisters the wait [`Latency::defer`] registered, if any, once its
    /// callback (if it runs) has ended.
    fn cancel(&self) {
        let wait = self.wait.replace(HANDLE::default());
        if wait.is_invalid() {
            return;
        }
        // SAFETY: waits for a running callback to end.
        let _ = unsafe { UnregisterWaitEx(wait, Some(HANDLE(-1isize as *mut _))) };
        if self.wake.armed.swap(false, Ordering::AcqRel) {
            // The callback never ran: take its leaked clone back.
            // SAFETY: `defer` leaked exactly one clone, still unclaimed.
            drop(unsafe { Arc::from_raw(Arc::as_ptr(&self.wake)) });
        }
    }

    /// Asks for `WM_NSH_PAINT` when a token is free (once). Returns `false` if
    /// wait registration failed and the caller should fall back to drawing now.
    fn defer(&self) -> bool {
        if self.wake.armed.swap(true, Ordering::AcqRel) {
            return true;
        }
        let prev = self.wait.replace(HANDLE::default());
        if !prev.is_invalid() {
            // SAFETY: a wait that fired; non-blocking release.
            let _ = unsafe { UnregisterWait(prev) };
        }
        let context = Arc::into_raw(self.wake.clone());
        let mut wait = HANDLE::default();
        #[cfg(test)]
        let force_fail = FAIL_NEXT_REGISTER_WAIT.with(|f| f.replace(false));
        #[cfg(not(test))]
        let force_fail = false;
        let registered = if force_fail {
            Err(windows::core::Error::from_hresult(
                windows::Win32::Foundation::E_OUTOFMEMORY,
            ))
        } else {
            // SAFETY: the callback only touches the `Arc<Wake>` leaked here;
            // the handle lives until `Drop`, which unregisters first.
            unsafe {
                RegisterWaitForSingleObject(
                    &mut wait,
                    self.handle,
                    Some(latency_signaled),
                    Some(context as *const _),
                    u32::MAX,
                    WT_EXECUTEONLYONCE | WT_EXECUTEINWAITTHREAD,
                )
            }
        };
        if registered.is_ok() {
            self.wait.set(wait);
            true
        } else {
            // SAFETY: not registered: the leaked clone is ours again.
            drop(unsafe { Arc::from_raw(context) });
            self.wake.armed.store(false, Ordering::Release);
            // Fall back to drawing: the queue is then bounded by the device.
            self.wake.holding.store(true, Ordering::Release);
            false
        }
    }
}

impl Drop for Latency {
    fn drop(&mut self) {
        self.cancel();
        // SAFETY: the handle was obtained from the swap chain and is ours.
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

impl SwapChain {
    /// A swap chain for `hwnd` of `size` pixels. A composed window uses a
    /// premultiplied one shown by its `composition`.
    pub(crate) fn new(
        gfx: &Gfx,
        hwnd: HWND,
        size: (u32, u32),
        composition: Option<&crate::compose::Composition>,
    ) -> Result<SwapChain> {
        #[cfg(test)]
        if let Some(hr) = FAIL_NEXT_SWAP_CREATE.with(|f| f.take()) {
            return Err(windows::core::Error::from_hresult(hr));
        }
        if let Some(composition) = composition {
            let size = (size.0.max(1), size.1.max(1));
            let swap = crate::compose::composition_swap_chain(gfx, size, SWAP_CHAIN_FLAGS)?;
            composition.set_base(&swap)?;
            return SwapChain::made(swap, hwnd, size, true);
        }
        // SAFETY: plain factory creation.
        let factory: IDXGIFactory2 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))? };
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.0.max(1),
            Height: size.1.max(1),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            // While a resize is drawn DWM already shows the window at its new
            // size: the last frame stays as it was, where stretching it would
            // move everything in the window by part of a pixel, every frame.
            // Past it DWM shows the redirection surface, which `WM_SIZE` fills
            // with the window's background.
            Scaling: DXGI_SCALING_NONE,
            // Back buffers keep their pixels: frames draw only what changed.
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            Flags: SWAP_CHAIN_FLAGS.0 as u32,
        };
        // SAFETY: `hwnd` is a live window of this thread; `desc` is valid.
        let swap = unsafe { factory.CreateSwapChainForHwnd(&gfx.d3d, hwnd, &desc, None, None)? };
        SwapChain::made(swap, hwnd, size, false)
    }

    fn made(
        swap: IDXGISwapChain1,
        hwnd: HWND,
        size: (u32, u32),
        premultiplied: bool,
    ) -> Result<SwapChain> {
        // One frame in flight, as a window always had, so input is drawn by
        // the next vblank. Set on this swap chain, not the device, and waited
        // for without blocking ([`SwapChain::ready`]): with the waitable
        // flag `Present` no longer waits for the queue to drain, so a chain
        // not gated would queue frames up to the device's limit.
        let latency = Latency::new(&swap, hwnd)?;
        Ok(SwapChain {
            swap,
            target: None,
            size: (size.0.max(1), size.1.max(1)),
            generation: generation(),
            last: None,
            shown: false,
            premultiplied,
            latency,
        })
    }

    /// Whether this swap chain uses premultiplied alpha for composition.
    pub(crate) fn premultiplied(&self) -> bool {
        self.premultiplied
    }

    /// The window shows a frame of these buffers, which stays until the next.
    pub(crate) fn shows_a_frame(&self) -> bool {
        self.shown
    }

    /// Underlying swap-chain COM pointer identity, for tests verifying that a
    /// pre-painted swap chain is preserved across first show. It tells only
    /// swap chains alive at the same time apart: a new one can get the address
    /// of one released before it.
    #[cfg(test)]
    pub(crate) fn raw_ptr(&self) -> usize {
        self.swap.as_raw() as usize
    }

    #[cfg(test)]
    pub(crate) fn alpha_mode(&self) -> windows::Win32::Graphics::Dxgi::Common::DXGI_ALPHA_MODE {
        // SAFETY: the swap chain is live for the duration of the query.
        unsafe { self.swap.GetDesc1() }.unwrap().AlphaMode
    }

    /// The generation of the device it was made on: tests tell a swap chain
    /// made again after a device loss by it.
    #[cfg(test)]
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// True when it was made on a device that is gone.
    pub(crate) fn stale(&self) -> bool {
        self.generation != generation()
    }

    /// Resizes the buffers to `size` pixels.
    pub(crate) fn resize(&mut self, gfx: &Gfx, size: (u32, u32)) -> Result<()> {
        #[cfg(test)]
        if let Some(hr) = FAIL_NEXT_RESIZE.with(|f| f.take()) {
            return Err(windows::core::Error::from_hresult(hr));
        }
        let size = (size.0.max(1), size.1.max(1));
        if size == self.size {
            return Ok(());
        }
        self.target = None;
        // SAFETY: the back buffer is not referenced anymore (the target
        // bitmap is dropped and unset).
        unsafe {
            gfx.dc.SetTarget(None);
            self.swap
                .ResizeBuffers(0, size.0, size.1, DXGI_FORMAT_UNKNOWN, SWAP_CHAIN_FLAGS)?;
        }
        self.size = size;
        self.last = None;
        self.shown = false;
        Ok(())
    }

    /// The bitmap of the back buffer, for the device context to draw into.
    pub(crate) fn target(&mut self, gfx: &Gfx, scale: f32) -> Result<ID2D1Bitmap1> {
        #[cfg(test)]
        if let Some(hr) = FAIL_NEXT_TARGET
            .with(|f| f.take())
            .or_else(|| FAIL_EVERY_TARGET.with(|f| f.get()))
        {
            return Err(windows::core::Error::from_hresult(hr));
        }
        if let Some(t) = &self.target {
            return Ok(t.clone());
        }
        // SAFETY: COM calls on live objects; buffer 0 exists.
        let bitmap = unsafe {
            let surface: IDXGISurface = self.swap.GetBuffer(0)?;
            gfx.dc.CreateBitmapFromDxgiSurface(
                &surface,
                Some(&target_properties(scale, self.premultiplied)),
            )?
        };
        self.target = Some(bitmap.clone());
        Ok(bitmap)
    }

    /// Drops the target (a new scale: the bitmap carries its DPI).
    pub(crate) fn drop_target(&mut self) {
        self.target = None;
    }

    /// What a frame that changes `changed` (pixels; `None`: everything)
    /// draws: the back buffer holds the frame of two presents ago, so the
    /// last frame's changes too. `None`: the whole buffer.
    pub(crate) fn to_draw(&self, changed: Option<&[RECT]>) -> Option<Vec<RECT>> {
        let (changed, last) = (changed?, self.last.as_deref()?);
        Some(changed.iter().chain(last).copied().collect())
    }

    /// Whether a frame can be presented without waiting for the vertical
    /// blank. When not, `WM_NSH_PAINT` comes as soon as it can.
    pub(crate) fn ready(&self) -> bool {
        if self.latency.ready() {
            true
        } else {
            !self.latency.defer()
        }
    }

    /// Whether a resized window's frame can be presented: waits for the
    /// frame in flight to be shown, at most [`RESIZE_FRAME_WAIT`], since a
    /// frame queued past it would show every later one that much late. A
    /// window DWM does not compose (hidden, minimized, cloaked) may not get
    /// its token back for a while, so it only polls. When not,
    /// `WM_NSH_PAINT` comes as soon as it can, as from [`SwapChain::ready`].
    pub(crate) fn wait_ready(&self) -> bool {
        let hwnd = HWND(self.latency.wake.hwnd as *mut _);
        if composed(hwnd) {
            if self.latency.wait(RESIZE_FRAME_WAIT) {
                return true;
            }
            log::debug!("a resized window's frame in flight was not shown in time");
        }
        self.ready()
    }

    /// Queues the frame drawn for the next vertical blank; `changed`:
    /// the rectangles that differ from the last frame (`None`: all).
    pub(crate) fn present(&mut self, changed: Option<Vec<RECT>>) -> Result<()> {
        #[cfg(test)]
        if let Some(hr) = FAIL_NEXT_PRESENT.with(|f| f.take()) {
            self.shown = false;
            self.last = None;
            return Err(windows::core::Error::from_hresult(hr));
        }
        let result = match &changed {
            Some(rects) if !rects.is_empty() => {
                let mut rects = rects.clone();
                let params = DXGI_PRESENT_PARAMETERS {
                    DirtyRectsCount: rects.len() as u32,
                    pDirtyRects: rects.as_mut_ptr(),
                    pScrollRect: std::ptr::null_mut(),
                    pScrollOffset: std::ptr::null_mut(),
                };
                // SAFETY: a COM call on a live swap chain; the rectangles
                // outlive it and lie in the buffer.
                unsafe { self.swap.Present1(1, DXGI_PRESENT(0), &params).ok() }
            }
            // SAFETY: a COM call on a live swap chain.
            _ => unsafe { self.swap.Present(1, DXGI_PRESENT(0)).ok() },
        };
        if result.is_ok() {
            // The token went with the presented frame.
            self.latency.wake.holding.store(false, Ordering::Release);
        }
        self.shown = result.is_ok();
        self.last = if result.is_ok() { changed } else { None };
        result
    }
}

#[cfg(test)]
mod tests {
    use std::sync::RwLockWriteGuard;

    use nsh_core::image::{MemoryCache, budget};

    use super::*;

    struct BudgetClearGuard(Option<RwLockWriteGuard<'static, ()>>);

    impl Drop for BudgetClearGuard {
        fn drop(&mut self) {
            OWNS_BUDGET_CLEAR_GATE.with(|owns| owns.set(false));
            drop(self.0.take());
        }
    }

    fn lock_budget_clear() -> BudgetClearGuard {
        let guard = BUDGET_CLEAR_GATE.write().unwrap_or_else(|e| e.into_inner());
        OWNS_BUDGET_CLEAR_GATE.with(|owns| owns.set(true));
        BudgetClearGuard(Some(guard))
    }

    #[test]
    fn trim_clears_unleased_image_budget_entries_and_preserves_leased_ones() {
        std::thread::spawn(|| {
            let _guard = lock_budget_clear();
            let cache = MemoryCache::new(budget());

            // 1. Before `GFX` is initialized (`GFX` is `None`).
            assert!(!is_cached());
            assert!(!is_trimmed());

            let leased = cache.insert("win-gfx-trim-leased", 1_u8, 4096);
            drop(cache.insert("win-gfx-trim-unleased-no-gfx", 2_u8, 4096));
            assert!(cache.contains(&"win-gfx-trim-leased"));
            assert!(cache.contains(&"win-gfx-trim-unleased-no-gfx"));

            trim();
            assert!(is_trimmed());
            assert!(
                cache.contains(&"win-gfx-trim-leased"),
                "gfx::trim() without initialized Gfx must keep leased decoded images"
            );
            assert!(
                !cache.contains(&"win-gfx-trim-unleased-no-gfx"),
                "gfx::trim() without initialized Gfx must evict unleased decoded images"
            );

            // 2. After `GFX` is initialized (`get()` also clears `TRIMMED`).
            let gfx = get().expect("initialize thread gfx");
            assert!(is_cached());
            assert!(!is_trimmed());
            drop(gfx);

            drop(cache.insert("win-gfx-trim-unleased-with-gfx", 3_u8, 4096));
            assert!(cache.contains(&"win-gfx-trim-unleased-with-gfx"));

            trim();
            assert!(is_trimmed());
            assert!(
                cache.contains(&"win-gfx-trim-leased"),
                "gfx::trim() with initialized Gfx must keep leased decoded images"
            );
            assert!(
                !cache.contains(&"win-gfx-trim-unleased-with-gfx"),
                "gfx::trim() with initialized Gfx must evict unleased decoded images"
            );

            drop(leased);
            cache.clear();
            release_thread_resources();
        })
        .join()
        .expect("isolated gfx trim budget test thread panicked");
    }

    #[test]
    fn consecutive_trim_is_noop_until_get_resets_trimmed() {
        std::thread::spawn(|| {
            let _guard = lock_budget_clear();
            let cache = MemoryCache::new(budget());

            drop(cache.insert("win-gfx-trim-first", 1_u8, 4096));
            trim();
            assert!(is_trimmed());
            assert!(!cache.contains(&"win-gfx-trim-first"));

            // A second consecutive trim while already trimmed must be a no-op
            // and leave entries inserted while trimmed untouched.
            drop(cache.insert("win-gfx-trim-while-trimmed", 2_u8, 4096));
            assert!(cache.contains(&"win-gfx-trim-while-trimmed"));
            trim();
            assert!(is_trimmed());
            assert!(
                cache.contains(&"win-gfx-trim-while-trimmed"),
                "consecutive gfx::trim() while already trimmed must not re-clear the image budget"
            );

            // Re-acquiring Gfx resets `TRIMMED`, so the next trim evicts it.
            let gfx = get().expect("initialize thread gfx");
            assert!(!is_trimmed());
            drop(gfx);

            trim();
            assert!(is_trimmed());
            assert!(
                !cache.contains(&"win-gfx-trim-while-trimmed"),
                "gfx::trim() after gfx::get() must clear the image budget again"
            );

            cache.clear();
            release_thread_resources();
        })
        .join()
        .expect("isolated consecutive gfx trim test thread panicked");
    }
}
