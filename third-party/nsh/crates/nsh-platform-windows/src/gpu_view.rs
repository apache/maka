//! GPU views: views whose box a renderer of the app's own draws with wgpu
//! ([`nsh_core::gpu`], `MountItem::GpuView`), on the surface's render
//! thread (`nsh_engine::gpu`), drawn as a Direct2D bitmap under the
//! children.
//!
//! The surface keeps one [`GpuViews`] (made with the first GPU view, which
//! starts the render thread and opens its device there: the UI thread never
//! waits for it). Its frames go to textures shared with the window's
//! Direct3D 11 device ([`GpuViews::show_on_surfaces`]) where the render
//! device is Direct3D 12's: each new frame's texture is opened on the
//! window's device and drawn as it is, no pixel leaving the GPU, as a
//! shader's are ([`crate::shader::open`]; the fence is signalled once the
//! frame that drew it is submitted, [`crate::shader::signal_drawn`]). A
//! texture that cannot be opened (another adapter, a driver without shared
//! fences) sends the view back to reading its frames back ([`reveal`]),
//! copied into a bitmap ([`crate::shader::upload`]). Bitmaps are made again
//! after a device loss of the window's device.
//!
//! While any view wants a frame, a client of the surface's frame ticker
//! ([`Surface::on_frame_at`]) asks for the frames due on every frame, at each
//! view's size and the scale of the window it shows in, collects those done and draws their
//! views again. The frame is drawn over the view's background, under its
//! content and children, clipped to its rounded box as a shader's fill is
//! ([`draw`]). A view out of sight (hidden, concealed, detached, its window
//! hidden or minimized) renders nothing until a frame of its window finds it
//! in sight again ([`reveal`]). The render thread wakes the window when it
//! has something for it ([`ready`]); the renderers' events reach the app as
//! the views' `NativeEvent`s.

use std::{
    cell::RefCell,
    rc::{Rc, Weak},
    sync::Arc,
};

use nsh_core::{
    EventKind, EventPayload, JsonValue, NodeId, animation::AnimatedPropValue, gpu::GpuSource,
};
use nsh_engine::{gpu::GpuViews, shader::PixelFormat};
use windows::Win32::Graphics::Direct2D::{ID2D1Bitmap1, ID2D1DeviceContext};

use crate::{
    render::DrawCx,
    shader::{Drawn, Opened},
    surface::{Next, Surface},
    view::{NshView, ViewState},
};

/// What a GPU view shows.
#[derive(Default)]
pub(crate) struct GpuState {
    /// The surface whose views render it.
    surface: Weak<Surface>,
    /// The bitmap of the last frame read back (made while drawing, which
    /// only sees the state).
    drawn: RefCell<Option<Drawn>>,
    /// Its shared textures opened on the window's device, while its frames
    /// go to them.
    opened: RefCell<Option<Opened>>,
}

/// The surface's GPU views, and whether its frame client runs.
#[derive(Default)]
pub(crate) struct SurfaceGpu {
    views: Option<GpuViews>,
    /// The GPU views, to size them and tell those out of sight.
    shown: Vec<NshView>,
    /// The GPU views awaiting their first picture after mounting or replacing
    /// their source: a test's step waits for it ([`picture_due`]).
    #[cfg(any(feature = "dev", test))]
    awaiting_picture: Vec<NodeId>,
    /// Its frame client runs.
    ticking: bool,
    /// Counts the frame clients started: one of an earlier run (the app
    /// stopped meanwhile) stops.
    tick_gen: u64,
}

impl SurfaceGpu {
    fn views(&mut self, surface: &Surface) -> &mut GpuViews {
        self.views.get_or_insert_with(|| {
            // BGRA, as the shaders' frames and Direct2D's bitmaps.
            let views = GpuViews::new(PixelFormat::Bgra);
            // Events (and frames) the render thread finishes after the
            // ticker stopped are collected when the window wakes.
            views.on_ready(surface.gpu_waker());
            views
        })
    }
}

thread_local! {
    /// Surfaces with GPU views out of sight ([`reveal`]).
    static HIDDEN: RefCell<Vec<Weak<Surface>>> = RefCell::default();
    /// GPU views whose shared texture could not be opened: they read their
    /// frames back from the next frame of their window ([`reveal`]).
    static UNSHARED: RefCell<Vec<(Weak<Surface>, NodeId)>> = RefCell::default();
}

/// Mounts `source`'s renderer on `view` (`None`: it draws nothing of its
/// own).
pub(crate) fn set(surface: &Rc<Surface>, view: &NshView, source: Option<GpuSource>) {
    let new = {
        let mut state = view.state_mut();
        let new = state.gpu.is_none();
        let gpu = state.gpu.get_or_insert_with(Default::default);
        gpu.surface = Rc::downgrade(surface);
        if source.is_none() {
            *gpu.drawn.get_mut() = None;
            *gpu.opened.get_mut() = None;
        }
        new
    };
    {
        #[cfg(any(feature = "dev", test))]
        let has_source = source.is_some();
        let mut gpu = surface.gpu.borrow_mut();
        if !gpu.shown.contains(view) {
            gpu.shown.push(view.clone());
        }
        #[cfg(any(feature = "dev", test))]
        if has_source {
            if !gpu.awaiting_picture.contains(&view.id()) {
                gpu.awaiting_picture.push(view.id());
            }
        } else {
            gpu.awaiting_picture.retain(|id| *id != view.id());
        }
        let views = gpu.views(surface);
        views.set(view.id(), source);
        // A view sent back to reading its frames back stays so: its
        // textures would fail to open again.
        if new {
            views.show_on_surfaces(view.id(), true);
        }
    }
    view.redraw();
    start(surface);
}

/// Whether view `id` is a GPU view.
pub(crate) fn has(surface: &Surface, id: NodeId) -> bool {
    surface
        .gpu
        .borrow()
        .views
        .as_ref()
        .is_some_and(|v| v.has(id))
}

/// Props of `view`'s renderer changed; `false` when it is no GPU view.
pub(crate) fn props(
    surface: &Rc<Surface>,
    view: &NshView,
    props: &[(Arc<str>, Option<JsonValue>)],
) -> bool {
    if view.state().gpu.is_none() {
        return false;
    }
    surface
        .gpu
        .borrow_mut()
        .views(surface)
        .set_props(view.id(), props);
    start(surface);
    true
}

/// Takes the bound props that moved for GPU views out of `moved` and
/// hands them to their renderers (the animator's `write_components`).
pub(crate) fn animated(surface: &Surface, moved: &mut Vec<(NodeId, Arc<str>, AnimatedPropValue)>) {
    let any = {
        let mut gpu = surface.gpu.borrow_mut();
        let Some(views) = gpu.views.as_mut() else {
            return;
        };
        let before = moved.len();
        moved.retain(|(id, name, value)| {
            if !views.has(*id) {
                return true;
            }
            views.set_animated(*id, name, *value);
            false
        });
        moved.len() != before
    };
    if any && let Some(surface) = Surface::by_key(surface.key()) {
        start(&surface);
    }
}

/// Its size changed: a frame of the new size is rendered.
pub(crate) fn resized(surface: &Rc<Surface>, view: &NshView) {
    if view.state().gpu.is_some() {
        start(surface);
    }
}

/// A window's display scale changed: GPU views re-sync their window scales and
/// render a fresh frame if their pixel size or scale changed.
pub(crate) fn scale_changed(surface: &Rc<Surface>) {
    start(surface);
}

/// `view` was deleted: its renderer goes.
pub(crate) fn deleted(surface: &Surface, view: &NshView) {
    if view.state().gpu.is_none() {
        return;
    }
    let mut gpu = surface.gpu.borrow_mut();
    gpu.shown.retain(|v| v != view);
    #[cfg(any(feature = "dev", test))]
    gpu.awaiting_picture.retain(|id| *id != view.id());
    if let Some(views) = gpu.views.as_mut() {
        views.remove(view.id());
    }
}

/// The app stopped: its views render no more (the render thread ends with
/// them) and the frame client stops.
pub(crate) fn clear(surface: &Surface) {
    let views = {
        let mut gpu = surface.gpu.borrow_mut();
        gpu.shown.clear();
        #[cfg(any(feature = "dev", test))]
        gpu.awaiting_picture.clear();
        gpu.ticking = false;
        gpu.tick_gen += 1;
        gpu.views.take()
    };
    // Joins the render thread (at most a frame's encoding), no borrow held.
    // Without the `gpu` feature `GpuViews` is a stub with nothing to drop.
    #[allow(clippy::drop_non_drop)]
    drop(views);
}

/// The render thread has something for the window ([`GpuViews::on_ready`]):
/// the events it emitted reach the app, and the frame client runs if a
/// frame is to be collected.
pub(crate) fn ready(surface: &Rc<Surface>) {
    let events = match surface.gpu.try_borrow_mut() {
        Ok(mut gpu) => gpu.views.as_mut().map(GpuViews::take_events),
        // Re-schedule instead of dropping a wake when `surface.gpu` is
        // transiently borrowed (e.g. during painting or a nested message loop).
        Err(_) => {
            schedule_ready_retry(surface);
            return;
        }
    };
    send_events(surface, events.unwrap_or_default());
    start(surface);
}

fn schedule_ready_retry(surface: &Rc<Surface>) {
    if surface.gpu_ready_retry.replace(true) {
        return;
    }
    let key = surface.key();
    if !crate::input::after_ms(0, move || {
        if let Some(surface) = Surface::by_key(key) {
            surface.gpu_ready_retry.set(false);
            ready(&surface);
        }
    }) {
        surface.gpu_ready_retry.set(false);
    }
}

fn send_events(surface: &Surface, events: Vec<(NodeId, Arc<str>, JsonValue)>) {
    for (id, name, data) in events {
        surface.event(
            id,
            EventKind::NativeEvent,
            EventPayload::Native { name, data },
        );
    }
}

/// Sizes the views and, with `sight`, tells those out of sight (found
/// again by [`reveal`]); `true` when one wants a frame. Sight is decided on
/// the ticker's frames, as shaders do: while a batch mounts, a view not yet
/// inserted would look out of sight.
fn sync(surface: &Rc<Surface>, sight: bool) -> bool {
    let mut hidden = false;
    let wants = {
        let mut gpu = surface.gpu.borrow_mut();
        let SurfaceGpu { views, shown, .. } = &mut *gpu;
        let Some(views) = views.as_mut() else {
            return false;
        };
        for view in shown.iter() {
            // A nested message loop (the render thread's wake) can run while
            // an outer call holds a view's state: it is sized next time.
            let Some((id, size)) = view.try_state().map(|s| (s.id, s.frame.size)) else {
                continue;
            };
            let Some(scale) = crate::app_window::try_scale_showing(surface, view) else {
                continue;
            };
            views.set_size(id, size, scale);
            if sight {
                let out = !crate::shader::in_sight_on(surface, view);
                views.set_hidden(id, out);
                hidden |= out;
            }
        }
        views.wants_frame()
    };
    if hidden {
        HIDDEN.with(|h| {
            let mut h = h.borrow_mut();
            let weak = Rc::downgrade(surface);
            if !h.iter().any(|w| w.ptr_eq(&weak)) {
                h.push(weak);
            }
        });
    }
    wants
}

/// Starts the frame client while a view wants a frame.
fn start(surface: &Rc<Surface>) {
    if surface.gpu.borrow().ticking || !sync(surface, false) {
        return;
    }
    let tick_gen = {
        let mut gpu = surface.gpu.borrow_mut();
        gpu.ticking = true;
        gpu.tick_gen
    };
    // Drawing only: no deadline keeps it running while no frames are drawn.
    surface.on_frame_at(None, move |surface, _| {
        if surface.gpu.borrow().tick_gen != tick_gen {
            return Next::Done;
        }
        if frame(surface) {
            Next::Frame
        } else {
            surface.gpu.borrow_mut().ticking = false;
            Next::Done
        }
    });
}

/// Whether a GPU view in sight waits for its first picture.
#[cfg(any(feature = "dev", test))]
pub(crate) fn picture_due(surface: &Surface) -> bool {
    let gpu = surface.gpu.borrow();
    gpu.views.as_ref().is_some_and(GpuViews::wants_frame)
        && gpu.shown.iter().any(|v| {
            let size = v.state().frame.size;
            size.width.0 > 0.0
                && size.height.0 > 0.0
                && gpu.awaiting_picture.contains(&v.id())
                && crate::shader::in_sight_on(surface, v)
        })
}

/// One frame of the clock: asks for the frames due, draws again the views
/// whose frame is new, reports the events; whether to tick again.
fn frame(surface: &Rc<Surface>) -> bool {
    sync(surface, true);
    let mut new = Vec::new();
    let (redrawn, events) = {
        let mut gpu = surface.gpu.borrow_mut();
        let SurfaceGpu {
            views,
            shown,
            #[cfg(any(feature = "dev", test))]
            awaiting_picture,
            ..
        } = &mut *gpu;
        let Some(views) = views.as_mut() else {
            return false;
        };
        views.tick(|id| new.push(id));
        #[cfg(any(feature = "dev", test))]
        awaiting_picture.retain(|id| !new.contains(id));
        let drawn: Vec<NshView> = (shown.iter())
            .filter(|v| new.contains(&v.id()))
            .cloned()
            .collect();
        (drawn, views.take_events())
    };
    // Its own frame: no change of its children (a shader picturing views
    // around it takes them again).
    for view in redrawn {
        view.redraw();
    }
    send_events(surface, events);
    surface
        .gpu
        .borrow()
        .views
        .as_ref()
        .is_some_and(GpuViews::wants_frame)
}

fn queue_unshared(surface: &Weak<Surface>, id: NodeId) {
    UNSHARED.with(|u| {
        let mut u = u.borrow_mut();
        if !u.iter().any(|(existing_surface, existing_id)| {
            *existing_id == id && existing_surface.ptr_eq(surface)
        }) {
            u.push((surface.clone(), id));
        }
    });
}

/// Before every frame of a window: sends the views whose shared texture
/// could not be opened back to reading their frames back, and starts the
/// views that came into sight.
pub(crate) fn reveal() {
    for (surface, id) in UNSHARED.with(|u| std::mem::take(&mut *u.borrow_mut())) {
        let Some(surface) = surface.upgrade() else {
            continue;
        };
        let Ok(mut gpu) = surface.gpu.try_borrow_mut() else {
            queue_unshared(&Rc::downgrade(&surface), id);
            continue;
        };
        if let Some(views) = gpu.views.as_mut() {
            views.show_on_surfaces(id, false);
        }
        drop(gpu);
        if let Some(view) = surface.view(id)
            && let Some(mut state) = view.try_state_mut()
            && let Some(gpu) = state.gpu.as_mut()
        {
            *gpu.opened.get_mut() = None;
        }
        start(&surface);
    }
    if HIDDEN.with(|h| h.borrow().is_empty()) {
        return;
    }
    for surface in HIDDEN.with(|h| std::mem::take(&mut *h.borrow_mut())) {
        let Some(surface) = surface.upgrade() else {
            continue;
        };
        if surface.gpu.try_borrow_mut().is_err() {
            HIDDEN.with(|h| h.borrow_mut().push(Rc::downgrade(&surface)));
            continue;
        }
        // Lists the surface again while a view is still out of sight.
        sync(&surface, true);
        start(&surface);
    }
}

impl GpuState {
    /// The bitmap of view `id`'s last frame on `dc`'s device. A shared
    /// texture that cannot be opened sends the view back to reading its
    /// frames back.
    fn bitmap(&self, dc: &ID2D1DeviceContext, id: NodeId) -> Option<ID2D1Bitmap1> {
        let surface = self.surface.upgrade()?;
        let gpu = surface.gpu.try_borrow().ok()?;
        let views = gpu.views.as_ref()?;
        // Each call is a draw: the fence value it takes is signalled once
        // this frame is submitted.
        if let Some(shared) = views.surface(id) {
            match crate::shader::open(dc, &mut self.opened.borrow_mut(), &shared) {
                Ok(bitmap) => return Some(bitmap),
                Err(e) => {
                    log::debug!("GPU view: cannot open a shared frame ({e}); reading frames back");
                    queue_unshared(&self.surface, id);
                    // The switch happens before the next frame: ask for it.
                    surface.invalidate();
                    return None;
                }
            }
        }
        // Read back: the textures opened go.
        *self.opened.borrow_mut() = None;
        views
            .with_frame(id, |f| {
                crate::shader::upload(
                    dc,
                    &mut self.drawn.borrow_mut(),
                    &f.pixels,
                    (f.width, f.height),
                    f.stride,
                    f.serial,
                )
            })
            .flatten()
    }
}

/// Draws a GPU view's last frame over its box, inside its rounded corners
/// (over its background, under its content and children).
pub(crate) fn draw(cx: &mut DrawCx<'_>, state: &ViewState) {
    let Some(gpu) = state.gpu.as_deref() else {
        return;
    };
    let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let Some(bitmap) = gpu.bitmap(cx.dc, state.id) else {
        return;
    };
    cx.push_clip_rounded_shapes(crate::geom::rect(0.0, 0.0, w, h), state.radii());
    crate::shader::draw_bitmap(cx, &bitmap, state.frame.size, 0.0);
    cx.pop();
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use nsh_core::{MountItem, ROOT_ID, ViewKind};
    use nsh_gpu::{GpuFrame, GpuRenderer, wgpu};

    use super::*;

    /// Clears its frame to opaque red and says so.
    struct Red;

    impl GpuRenderer for Red {
        fn render(&mut self, frame: &mut GpuFrame<'_>) {
            let target = frame.target().clone();
            frame
                .encoder()
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::RED),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
            frame.emit("drawn", JsonValue::from(true));
        }
    }

    fn apply(surface: &Rc<Surface>, items: &[MountItem]) {
        for item in items {
            surface.mounter.borrow_mut().apply(surface, item);
        }
    }

    /// The BGRA pixel at `(x, y)` of the surface drawn offscreen.
    fn pixel(surface: &Rc<Surface>, (x, y): (u32, u32)) -> [u8; 4] {
        let pixels = crate::render::snapshot(surface, 1.0, None).expect("a snapshot");
        let at = ((y * pixels.width + x) * 4) as usize;
        pixels.data[at..at + 4].try_into().expect("a pixel")
    }

    /// A GPU view's frame is drawn in its box (on a shared texture where
    /// the devices share one, else read back), inside its rounded corners;
    /// its renderer's events reach the app. Skipped where no GPU answers.
    #[test]
    fn a_gpu_view_shows_its_renderers_frame() {
        if crate::gfx::get().is_err() {
            // No Direct3D device, not even WARP.
            return;
        }
        let surface = Surface::new(Default::default());
        // The shaders open a device as GPU views do: without one, GPU views
        // draw nothing of their own.
        if !surface.wait_for_shader_renderer() {
            eprintln!("gpu_view: no GPU, skipped");
            return;
        }
        surface.resized((80, 60), 1.0);
        surface.record_events();
        let id: NodeId = 2;
        apply(
            &surface,
            &[
                MountItem::Create {
                    id,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                },
                MountItem::Frame {
                    id,
                    frame: crate::geom::rect(10.0, 10.0, 40.0, 30.0),
                },
                MountItem::GpuView {
                    id,
                    source: Some(nsh_gpu::renderer_source(|| Red)),
                },
            ],
        );
        let view = surface.view(id).expect("the view");
        view.state_mut().style.border_radius = nsh_core::Points(8.0);
        assert!(has(&surface, id));
        let red = [0, 0, 255, 255];
        let drawn = |events: &[(NodeId, EventKind, EventPayload)]| {
            events.iter().any(|(event_id, kind, payload)| {
                *event_id == id
                    && *kind == EventKind::NativeEvent
                    && matches!(payload, EventPayload::Native { name, .. } if &**name == "drawn")
            })
        };
        let start = Instant::now();
        let mut t = 1.0;
        let mut emitted = false;
        let center = loop {
            reveal();
            surface.step_frame_clients_at(t);
            t += 1.0 / 60.0;
            // Its events: those the ticker took, or the render thread's
            // wake's (no message loop runs here).
            ready(&surface);
            emitted |= drawn(&surface.take_events());
            let center = pixel(&surface, (30, 25));
            if (center == red && emitted) || start.elapsed() > Duration::from_secs(10) {
                break center;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(center, red, "the renderer's red frame shows");
        assert!(emitted, "the renderer's event reaches the app");
        assert_ne!(
            pixel(&surface, (10, 10)),
            red,
            "clipped to the view's rounded corners"
        );
        assert_ne!(pixel(&surface, (60, 25)), red, "nothing outside its box");

        apply(&surface, &[MountItem::Delete { id }]);
        assert!(!has(&surface, id));
        clear(&surface);
        assert!(!surface.gpu.borrow().ticking);
    }

    #[test]
    fn gpu_view_in_app_window_uses_its_own_windows_scale() {
        use std::sync::{Arc, Mutex};

        if crate::gfx::get().is_err() {
            return;
        }
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        if !surface.wait_for_shader_renderer() {
            // SAFETY: destroying the test app host window.
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd());
            }
            eprintln!("gpu_view: no GPU, skipped");
            return;
        }
        let host_scale = surface.scale();
        let target_scale = if (host_scale - 2.0).abs() > 0.1 {
            2.0
        } else {
            1.5
        };
        let hwnd7 = crate::app_window::tests::open_test_window(surface, 7, None);
        // SAFETY: show our test window without stealing focus so `in_sight_on` is true.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                hwnd7,
                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE,
            );
        }
        crate::app_window::tests::set_test_scale(surface, 7, target_scale);
        let win7 = crate::app_window::root_view(surface, 7).expect("app window 7");
        win7.state_mut().frame = crate::geom::rect(0.0, 0.0, 200.0, 120.0);

        let seen: Arc<Mutex<Vec<(u32, u32, f32)>>> = Arc::new(Mutex::new(Vec::new()));
        struct Probe(Arc<Mutex<Vec<(u32, u32, f32)>>>);
        impl GpuRenderer for Probe {
            fn render(&mut self, frame: &mut GpuFrame<'_>) {
                self.0
                    .lock()
                    .unwrap()
                    .push((frame.width(), frame.height(), frame.scale()));
            }
        }

        let id: NodeId = 70;
        let view = NshView::new(id, ViewKind::View);
        view.state_mut().frame = crate::geom::rect(0.0, 0.0, 40.0, 30.0);
        view.insert_before(&win7, None);
        let probe_seen = seen.clone();
        set(
            surface,
            &view,
            Some(nsh_gpu::renderer_source(move || Probe(probe_seen.clone()))),
        );

        let start = Instant::now();
        let mut t = 1.0;
        while seen.lock().unwrap().is_empty() && start.elapsed() < Duration::from_secs(10) {
            reveal();
            surface.step_frame_clients_at(t);
            t += 1.0 / 60.0;
            ready(surface);
            std::thread::sleep(Duration::from_millis(5));
        }
        let expected = (
            (40.0 * target_scale).round() as u32,
            (30.0 * target_scale).round() as u32,
            target_scale,
        );
        let observed = seen.lock().unwrap().clone();

        // Moving window 7 to another DPI re-renders the idle GPU view at the new scale.
        let next_scale: f32 = if (target_scale - 1.5).abs() > 0.1 {
            1.5
        } else {
            1.25
        };
        let next_expected = (
            (40.0 * next_scale).round() as u32,
            (30.0 * next_scale).round() as u32,
            next_scale,
        );
        let after_scale = if observed.last().copied() == Some(expected) {
            crate::app_window::tests::set_test_scale(surface, 7, next_scale);
            scale_changed(surface);
            let start = Instant::now();
            while seen.lock().unwrap().last().copied() != Some(next_expected)
                && start.elapsed() < Duration::from_secs(10)
            {
                reveal();
                surface.step_frame_clients_at(t);
                t += 1.0 / 60.0;
                ready(surface);
                std::thread::sleep(Duration::from_millis(5));
            }
            seen.lock().unwrap().last().copied()
        } else {
            None
        };

        clear(surface);
        crate::app_window::close_all(surface);
        // SAFETY: destroying the test app host window.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd());
        }

        assert_eq!(
            observed.last().copied(),
            Some(expected),
            "gpu view in app window 7 must render at its own window's scale ({target_scale}), not host scale ({host_scale}); saw {observed:?}"
        );
        assert_eq!(
            after_scale,
            Some(next_expected),
            "scale_changed must re-render the GPU view at window 7's new scale ({next_scale})"
        );
    }

    #[test]
    fn unshared_gpu_view_in_app_window_switches_to_readback_on_window_frame() {
        if crate::gfx::get().is_err() {
            return;
        }
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        if !surface.wait_for_shader_renderer() {
            // SAFETY: destroying the test app host window.
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd());
            }
            eprintln!("gpu_view: no GPU, skipped");
            return;
        }
        let hwnd8 = crate::app_window::tests::open_test_window(surface, 8, None);
        // SAFETY: show our test window without stealing focus so `in_sight_on` is true.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                hwnd8,
                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE,
            );
        }
        let win8 = crate::app_window::root_view(surface, 8).expect("app window 8");
        win8.state_mut().frame = crate::geom::rect(0.0, 0.0, 120.0, 80.0);

        let id: NodeId = 80;
        apply(
            surface,
            &[
                MountItem::Create {
                    id,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 8,
                    child: id,
                    before: None,
                },
                MountItem::Frame {
                    id,
                    frame: crate::geom::rect(10.0, 10.0, 40.0, 30.0),
                },
                MountItem::GpuView {
                    id,
                    source: Some(nsh_gpu::renderer_source(|| Red)),
                },
            ],
        );

        let started = Instant::now();
        let mut t = 1.0;
        let has_shared = loop {
            surface.step_frame_clients_at(t);
            t += 1.0 / 60.0;
            ready(surface);
            let shared = surface
                .gpu
                .borrow()
                .views
                .as_ref()
                .and_then(|v| v.surface(id))
                .is_some();
            if shared {
                break true;
            }
            if started.elapsed() > Duration::from_secs(5) {
                break false;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        if !has_shared {
            clear(surface);
            crate::app_window::close_all(surface);
            // SAFETY: destroying the test app host window.
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd());
            }
            eprintln!("gpu_view: no shared texture on this adapter, skipped");
            return;
        }

        let weak = Rc::downgrade(surface);
        queue_unshared(&weak, id);
        queue_unshared(&weak, id);
        assert_eq!(
            UNSHARED.with(|u| u.borrow().len()),
            1,
            "repeated unshared failures for the same view must not duplicate UNSHARED entries"
        );
        crate::app_window::tests::paint_test_window(surface, 8, (120, 80));

        let wait = Instant::now();
        let readback_pixel = loop {
            surface.step_frame_clients_at(t);
            t += 1.0 / 60.0;
            ready(surface);
            let px = surface.gpu.borrow().views.as_ref().and_then(|v| {
                v.with_frame(id, |f| {
                    (f.width > 0 && f.height > 0 && f.pixels.len() >= 4).then(|| {
                        let px: [u8; 4] = f.pixels[0..4].try_into().unwrap();
                        px
                    })
                })
                .flatten()
            });
            if px.is_some() || wait.elapsed() > Duration::from_secs(3) {
                break px;
            }
            std::thread::sleep(Duration::from_millis(5));
        };

        UNSHARED.with(|u| u.borrow_mut().clear());
        clear(surface);
        crate::app_window::close_all(surface);
        // SAFETY: destroying the test app host window.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd());
        }

        assert_eq!(
            readback_pixel,
            Some([0, 0, 255, 255]),
            "window_frame must reveal an unshared GPU view into read-back without a resize"
        );
    }

    fn pump_thread_messages() {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
        };
        let mut msg = MSG::default();
        // SAFETY: dispatching messages taken from this thread's queue.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    fn pump_until(timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            pump_thread_messages();
            if done() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn ready_reschedules_when_surface_gpu_is_borrowed_and_clears_after_borrow() {
        let surface = Surface::new(Default::default());
        {
            let _borrow = surface.gpu.borrow();
            ready(&surface);
            ready(&surface);
            assert!(
                surface.gpu_ready_retry.get(),
                "ready() must arm a one-shot retry while surface.gpu is borrowed"
            );
            // Pumping while the borrow is still held must re-arm rather than drop the retry.
            std::thread::sleep(Duration::from_millis(25));
            pump_thread_messages();
            assert!(
                surface.gpu_ready_retry.get(),
                "retry must re-schedule if surface.gpu is still borrowed when the timer fires"
            );
        }
        assert!(
            pump_until(Duration::from_secs(2), || !surface.gpu_ready_retry.get()),
            "scheduled retry must run and clear once surface.gpu is released"
        );
    }

    #[test]
    fn ready_delivers_woken_gpu_view_frame_and_event_after_transient_borrow() {
        use std::sync::{
            Mutex,
            atomic::{AtomicU32, Ordering},
        };

        if crate::gfx::get().is_err() {
            return;
        }
        let surface = Surface::new(Default::default());
        if !surface.wait_for_shader_renderer() {
            eprintln!("gpu_view: no GPU, skipped");
            return;
        }
        surface.resized((80, 60), 1.0);
        surface.record_events();

        let waker_slot: Arc<Mutex<Option<nsh_gpu::GpuWaker>>> = Arc::new(Mutex::new(None));
        let renders = Arc::new(AtomicU32::new(0));
        struct Wakeable {
            waker_slot: Arc<Mutex<Option<nsh_gpu::GpuWaker>>>,
            renders: Arc<AtomicU32>,
        }
        impl GpuRenderer for Wakeable {
            fn prepare(&mut self, cx: &nsh_gpu::GpuContext<'_>) {
                *self.waker_slot.lock().unwrap() = Some(cx.waker().clone());
            }

            fn render(&mut self, frame: &mut GpuFrame<'_>) {
                let n = self.renders.fetch_add(1, Ordering::SeqCst) + 1;
                frame.emit("rendered", JsonValue::from(n));
            }
        }

        let id: NodeId = 91;
        let waker_for_renderer = waker_slot.clone();
        let renders_for_renderer = renders.clone();
        apply(
            &surface,
            &[
                MountItem::Create {
                    id,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                },
                MountItem::Frame {
                    id,
                    frame: crate::geom::rect(10.0, 10.0, 40.0, 30.0),
                },
                MountItem::GpuView {
                    id,
                    source: Some(nsh_gpu::renderer_source(move || Wakeable {
                        waker_slot: waker_for_renderer.clone(),
                        renders: renders_for_renderer.clone(),
                    })),
                },
            ],
        );

        let started = Instant::now();
        let mut t = 1.0;
        let mut first_seen = false;
        while (!first_seen || surface.gpu.borrow().ticking)
            && started.elapsed() < Duration::from_secs(10)
        {
            reveal();
            surface.step_frame_clients_at(t);
            t += 1.0 / 60.0;
            ready(&surface);
            first_seen |= surface.take_events().iter().any(|(eid, kind, payload)| {
                *eid == id
                    && *kind == EventKind::NativeEvent
                    && matches!(payload, EventPayload::Native { name, .. } if &**name == "rendered")
            });
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(first_seen, "initial GPU view render event should arrive");
        assert!(
            !surface.gpu.borrow().ticking,
            "frame client should stop once idle"
        );
        let waker = waker_slot
            .lock()
            .unwrap()
            .clone()
            .expect("prepare() must provide a GpuWaker");
        let _ = surface.take_events();

        // Simulate a wake arriving while `surface.gpu` is transiently borrowed
        // (for example, by `GpuState::bitmap` during painting).
        {
            let _borrow = surface.gpu.borrow();
            waker.wake();
            ready(&surface);
            assert!(surface.gpu_ready_retry.get());
        }

        // Do not call `ready(&surface)` manually: the rescheduled timer must
        // restart the frame client and deliver the woken frame's event.
        assert!(
            pump_until(Duration::from_secs(2), || surface.gpu.borrow().ticking),
            "rescheduled ready() must restart the GPU view frame client"
        );

        let mut second_seen = false;
        let wait = Instant::now();
        while !second_seen && wait.elapsed() < Duration::from_secs(10) {
            pump_thread_messages();
            surface.step_frame_clients_at(t);
            t += 1.0 / 60.0;
            second_seen |= surface.take_events().iter().any(|(eid, kind, payload)| {
                *eid == id
                    && *kind == EventKind::NativeEvent
                    && matches!(payload, EventPayload::Native { name, data } if &**name == "rendered" && data.as_u64().is_some_and(|n| n >= 2))
            });
            std::thread::sleep(Duration::from_millis(5));
        }

        clear(&surface);
        assert!(
            second_seen,
            "woken GPU view must render and deliver its NativeEvent without another manual ready()"
        );
    }

    #[test]
    fn an_animating_gpu_view_does_not_mark_surface_animating() {
        use std::sync::atomic::{AtomicU32, Ordering};

        struct Looping(Arc<AtomicU32>);

        impl GpuRenderer for Looping {
            fn animating(&self) -> bool {
                true
            }

            fn render(&mut self, _frame: &mut GpuFrame<'_>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        if crate::gfx::get().is_err() {
            return;
        }
        let surface = Surface::new(Default::default());
        if !surface.wait_for_shader_renderer() {
            eprintln!("gpu_view: no GPU, skipped");
            return;
        }
        surface.resized((80, 60), 1.0);
        let frames = Arc::new(AtomicU32::new(0));
        let rendered = frames.clone();
        let id: NodeId = 9;
        apply(
            &surface,
            &[
                MountItem::Create {
                    id,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                },
                MountItem::Frame {
                    id,
                    frame: crate::geom::rect(0.0, 0.0, 40.0, 30.0),
                },
                MountItem::GpuView {
                    id,
                    source: Some(nsh_gpu::renderer_source(move || Looping(rendered.clone()))),
                },
            ],
        );
        assert!(surface.gpu.borrow().ticking);
        assert!(
            surface.animating(),
            "a visible GPU view waits for its first picture before settling"
        );

        let start = Instant::now();
        let mut t = 1.0;
        let mut saw_picture = false;
        while (!saw_picture || frames.load(Ordering::Relaxed) < 2)
            && start.elapsed() < Duration::from_secs(10)
        {
            reveal();
            surface.step_frame_clients_at(t);
            t += 1.0 / 60.0;
            ready(&surface);
            if !surface.gpu.borrow().awaiting_picture.contains(&id) {
                saw_picture = true;
                assert!(
                    !surface.animating(),
                    "after its first picture, a continuously animating GPU view must not hold Surface::animating()"
                );
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(saw_picture, "GPU view should record its first picture");
        assert!(
            frames.load(Ordering::Relaxed) >= 2,
            "animating GPU view should keep rendering frames"
        );
        assert!(surface.gpu.borrow().ticking);
        assert!(!surface.animating());

        clear(&surface);
    }
}
