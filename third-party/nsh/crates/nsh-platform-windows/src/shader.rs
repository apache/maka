//! Shader views: the layer [`MountItem::Shader`](nsh_core::MountItem)
//! mounts on a view, rendered by `nsh_engine::shader` and drawn as a bitmap.
//!
//! The surface opens the GPU device off the UI thread the first time a shader is mounted
//! ([`Surface::shader_renderer`]). Each shader view renders on the
//! surface's frame ticker ([`Surface::on_draw_frame`]) while it has a frame
//! to render or collect ([`ShaderView::wants_frame`]: its uniforms, size or
//! pictures changed, it reads `nsh.time`, or a transition runs), at the
//! window's scale; a frame that comes back is copied into the view's
//! Direct2D bitmap when the view is drawn (made again after a device loss)
//! and the view draws again. Where the GPU device is Direct3D 12's, on the
//! adapter of the window's Direct3D 11 device, frames are rendered into
//! textures the two devices share instead
//! ([`ShaderView::show_on_surfaces`]) and drawn as they are, no pixel
//! leaving the GPU ([`Opened`]); a texture that cannot be opened (another
//! adapter after a device loss, a driver without shared fences) sends the
//! view back to reading its frames back. A view out of sight (hidden, on a
//! concealed screen, detached) stops rendering until a frame of its window
//! finds it in sight again ([`reveal`]).
//!
//! What the layer draws decides where its frames show
//! ([`ShaderRole`]):
//!
//! - A fill draws under the view's content and children, clipped to its
//!   rounded box as a background is ([`draw`]).
//! - An effect draws instead of its children ([`draw_effect`]): as the
//!   window draws it, its children are drawn into a bitmap of the box and
//!   its overflow by a context of their own, and read back once a view in
//!   them or the whole window changed since they last were (its own frames
//!   do not count); when the pixels changed, they are the shader's
//!   `sample_content`. Web views in them are hidden: their pages are not
//!   in the picture.
//! - A transition draws as an effect while one runs ([`start_transition`],
//!   before the rest of its batch): its children drawn then are its
//!   `sample_from`, its children as they are drawn its `sample_to`.
//! - A screen effect or transition is the root's: the root draws through
//!   it, its children (pages, dialogs, overlays) its content.
//!
//! What is behind a view (`sample_backdrop`) is read back from the window's
//! target before the view draws ([`take_backdrop`]); a partial frame that
//! meets such a view draws all of its box and overflow
//! ([`backdrop_areas`]), so it never reads its own earlier output.
//!
//! Pages and dialogs that come and go through a shader draw recordings of
//! their two sides through a [`NavItem`] hosted over the stack (the root
//! for a dialog), `crate::navigation`'s.
//!
//! While the device opens, or without one, a view
//! shows its background and children: an effect draws its children as
//! they are, a transition starts no run, and a page or a dialog comes with
//! its own motion.
//!
//! Animated uniforms are written while the animation graph is borrowed
//! ([`set_args`]), so the views they start are queued and started once it
//! is not ([`start_pending`]).

use std::{
    cell::RefCell,
    hash::{Hash, Hasher},
    rc::{Rc, Weak},
    sync::Arc,
    time::{Duration, Instant},
};

use nsh_core::{
    NodeId, Points,
    animation::AnimationValue,
    geometry::{Size, size},
    shader::{ShaderInput, ShaderLayer, ShaderRole},
};
use nsh_engine::shader::{Renderer, ShaderView, SharedTexture};
use windows::{
    Win32::{
        Foundation::{E_POINTER, HANDLE},
        Graphics::{
            Direct2D::{
                Common::{
                    D2D_POINT_2U, D2D_RECT_F, D2D_RECT_U, D2D_SIZE_U,
                    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COMPOSITE_MODE_SOURCE_OVER,
                    D2D1_PIXEL_FORMAT,
                },
                D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1, D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, ID2D1Bitmap1, ID2D1DeviceContext,
                ID2D1Image,
            },
            Direct3D11::{
                ID3D11Device1, ID3D11Device5, ID3D11DeviceContext4, ID3D11Fence, ID3D11Texture2D,
            },
            Dxgi::{Common::DXGI_FORMAT_B8G8R8A8_UNORM, IDXGISurface},
        },
    },
    core::Interface,
};
use windows_numerics::Matrix3x2;

use crate::{
    geom::Mat4,
    gfx::Gfx,
    render::{DrawCx, Pixels, Readback, rect_f},
    surface::Surface,
    view::{NshView, ViewState},
};

/// What a shader view shows.
#[derive(Default)]
pub(crate) struct ShaderState {
    /// The surface whose ticker renders it.
    surface: Weak<Surface>,
    renderer: Option<Rc<Renderer>>,
    view: ShaderView,
    /// Its frame client runs.
    ticking: bool,
    /// Generation counter for active frame-client registrations so starting a
    /// finite transition replaces any drawing-only client with a deadline-aware
    /// registration.
    tick_gen: u64,
    /// Out of sight with a frame to render ([`reveal`]).
    hidden: bool,
    /// The bitmap of the last frame (made while drawing, which only sees
    /// the state).
    drawn: RefCell<Option<Drawn>>,
    /// Its shared textures opened on the window's device, while its frames
    /// go to them.
    opened: RefCell<Option<Opened>>,
    /// The view that mounted the layer the root draws (a screen effect's or
    /// transition's).
    owner: Option<NodeId>,
    /// It mounts a screen effect or transition: its layer is the root's.
    screen: bool,
    /// What a transition started from, shown until its first frame (with
    /// the serial of the frame shown when it started).
    start: Option<(u64, Pixels)>,
    /// The hashes of the pictures it was last given, by input.
    given: [Option<u64>; 4],
    /// The change stamp its children's picture holds every change up to
    /// ([`crate::view::change_stamp`]; `None`: it is to be taken): read
    /// back again only once a view in it changed since.
    pictured: Option<u64>,
    /// Where its children are drawn and read back, kept for the next.
    readback: Readback,
    /// Where what is behind it is read back, kept for the next, and the
    /// picture of its box made of it.
    backdrop: BackdropState,
}

/// Reusable state for [`take_backdrop`]: readback targets/pixels and an
/// optional GPU-drawable copy of the window target sub-rectangle used when
/// resampling transformed views (`target` carries `D2D1_BITMAP_OPTIONS_CANNOT_DRAW`).
#[derive(Default)]
struct BackdropState {
    readback: Readback,
    picture: Pixels,
    copy: Option<BackdropCopy>,
}

struct BackdropCopy {
    size: (u32, u32),
    scale: u32,
    format: u32,
    alpha: u32,
    generation: u64,
    bitmap: ID2D1Bitmap1,
}

/// A frame as a Direct2D bitmap (a shader's, or a GPU view's:
/// [`crate::gpu_view`]).
pub(crate) struct Drawn {
    bitmap: ID2D1Bitmap1,
    /// Its size in pixels.
    size: (u32, u32),
    /// The frame it holds ([`nsh_engine::shader::Frame::serial`];
    /// [`u64::MAX`]: a picture of its own).
    serial: u64,
    /// The device generation it was made in.
    generation: u64,
}

/// A view's textures shared with the shader's device
/// ([`ShaderView::surface`]), opened on the window's Direct3D 11
/// device as Direct2D bitmaps, and the fence that tells the shader's device
/// when a frame that drew them was submitted (a GPU view's too:
/// [`crate::gpu_view`]).
pub(crate) struct Opened {
    /// The textures of this size ([`SharedTexture::set`]).
    set: u64,
    /// The device generation they were opened in.
    generation: u64,
    fence: ID3D11Fence,
    /// The bitmaps by texture handle.
    bitmaps: Vec<(usize, ID2D1Bitmap1)>,
}

/// `shared`'s texture as a bitmap on `dc`'s device: opened into `opened`
/// on first use, for a new size and after a device loss. The fence value
/// is signalled after the frame that draws it ([`signal_drawn`]).
pub(crate) fn open(
    dc: &ID2D1DeviceContext,
    opened: &mut Option<Opened>,
    shared: &SharedTexture,
) -> windows::core::Result<ID2D1Bitmap1> {
    let generation = crate::gfx::generation();
    let d3d = crate::gfx::get()?.d3d.clone();
    let current = match opened.take() {
        Some(o) if o.set == shared.set && o.generation == generation => o,
        _ => {
            let device: ID3D11Device5 = d3d.cast()?;
            let mut fence: Option<ID3D11Fence> = None;
            // SAFETY: the view's live fence, by the handle it shared, written
            // to a local.
            unsafe { device.OpenSharedFence(HANDLE(shared.fence), &mut fence) }?;
            let fence = fence.ok_or_else(|| windows::core::Error::from(E_POINTER))?;
            Opened {
                set: shared.set,
                generation,
                fence,
                bitmaps: Vec::new(),
            }
        }
    };
    let opened = opened.insert(current);
    let key = shared.texture as usize;
    let bitmap = match opened.bitmaps.iter().find(|(k, _)| *k == key) {
        Some((_, bitmap)) => bitmap.clone(),
        None => {
            let device: ID3D11Device1 = d3d.cast()?;
            // SAFETY: the view's live texture, by the handle it shared.
            let texture: ID3D11Texture2D =
                unsafe { device.OpenSharedResource1(HANDLE(shared.texture)) }?;
            let surface: IDXGISurface = texture.cast()?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            // SAFETY: a surface of `dc`'s device, with valid properties.
            let bitmap = unsafe { dc.CreateBitmapFromDxgiSurface(&surface, Some(&props)) }?;
            opened.bitmaps.push((key, bitmap.clone()));
            bitmap
        }
    };
    SIGNALS.with(|s| {
        s.borrow_mut()
            .push((opened.fence.clone(), shared.value, generation))
    });
    Ok(bitmap)
}

/// Signals the fences of the shared textures drawn since the last call, on
/// `gfx`'s device once `EndDraw` submitted what drew them: the shader's
/// device renders into them again only after.
pub(crate) fn signal_drawn(gfx: &Gfx) {
    let signals = SIGNALS.with(|s| std::mem::take(&mut *s.borrow_mut()));
    if signals.is_empty() {
        return;
    }
    // SAFETY: a COM call on the live device.
    let context =
        unsafe { gfx.d3d.GetImmediateContext() }.and_then(|c| c.cast::<ID3D11DeviceContext4>());
    let context = match context {
        Ok(context) => context,
        Err(e) => {
            log::debug!("shader: cannot signal the shared textures' fences: {e}");
            return;
        }
    };
    let generation = crate::gfx::generation();
    // One of an older device is dropped: a later value, signalled once its
    // texture is opened again on this one, releases its textures.
    for (fence, value, _) in signals.into_iter().filter(|s| s.2 == generation) {
        // SAFETY: a fence opened on this device.
        if let Err(e) = unsafe { context.Signal(&fence, value) } {
            log::debug!("shader: cannot signal a shared texture's fence: {e}");
        }
    }
}

/// `pixels` (`height` rows `stride` bytes apart) as a bitmap on `dc`'s
/// device: copied into `drawn`'s when `serial` is new, into a new one on
/// first use, for a new size and after a device loss.
pub(crate) fn upload(
    dc: &ID2D1DeviceContext,
    drawn: &mut Option<Drawn>,
    pixels: &[u8],
    (width, height): (u32, u32),
    stride: u32,
    serial: u64,
) -> Option<ID2D1Bitmap1> {
    if width == 0 || height == 0 {
        return None;
    }
    let generation = crate::gfx::generation();
    if let Some(d) = drawn.as_mut()
        && d.generation == generation
        && d.size == (width, height)
    {
        if d.serial == serial {
            return Some(d.bitmap.clone());
        }
        // SAFETY: `pixels` holds `height` rows `stride` bytes apart, the
        // bitmap's size.
        let copied = unsafe {
            d.bitmap
                .CopyFromMemory(None, pixels.as_ptr().cast(), stride)
        };
        match copied {
            Ok(()) => {
                d.serial = serial;
                return Some(d.bitmap.clone());
            }
            Err(e) => log::warn!("shader: cannot update the bitmap: {e}"),
        }
    }
    *drawn = None;
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        colorContext: std::mem::ManuallyDrop::new(None),
    };
    // SAFETY: `pixels` holds `height` rows `stride` bytes apart.
    let made = unsafe {
        dc.CreateBitmap(
            D2D_SIZE_U { width, height },
            Some(pixels.as_ptr().cast()),
            stride,
            &props,
        )
    };
    match made {
        Ok(bitmap) => {
            *drawn = Some(Drawn {
                bitmap: bitmap.clone(),
                size: (width, height),
                serial,
                generation,
            });
            Some(bitmap)
        }
        Err(e) => {
            log::warn!("shader: cannot create a {width}x{height} bitmap: {e}");
            None
        }
    }
}

impl ShaderState {
    /// The bitmap of the last frame on `dc`'s device (what a transition
    /// started from, until its first frame). A shared texture that cannot
    /// be opened sends view `id` back to reading its frames back.
    fn bitmap(&self, dc: &ID2D1DeviceContext, id: NodeId) -> Option<ID2D1Bitmap1> {
        let frame = self.view.frame();
        let mut starting = self.starting();
        if !starting {
            // Each call is a draw: the fence value it takes is signalled
            // once this frame is submitted.
            if let Some(shared) = self.view.surface() {
                match open(dc, &mut self.opened.borrow_mut(), &shared) {
                    Ok(bitmap) => return Some(bitmap),
                    Err(e) => {
                        log::debug!(
                            "shader: cannot open a shared frame ({e}); reading frames back"
                        );
                        queue_unshared(&self.surface, id);
                        // The switch happens before the next frame: ask for it.
                        if let Some(surface) = self.surface.upgrade() {
                            surface.invalidate();
                        }
                        // A transition keeps showing what it started from
                        // until its first frame read back (`reveal`).
                        self.start.as_ref()?;
                        starting = true;
                    }
                }
            } else {
                // Read back (the engine may have gone back on its own): the
                // textures opened go.
                *self.opened.borrow_mut() = None;
            }
        }
        let mut drawn = self.drawn.borrow_mut();
        match &self.start {
            Some((_, from)) if starting => upload(
                dc,
                &mut drawn,
                &from.data,
                (from.width, from.height),
                from.width * 4,
                u64::MAX,
            ),
            _ => upload(
                dc,
                &mut drawn,
                &frame.pixels,
                (frame.width, frame.height),
                frame.stride,
                frame.serial,
            ),
        }
    }

    /// Takes `from` as what a transition starts from. The bitmap kept goes:
    /// it may hold an earlier start picture, which is uploaded under the
    /// same serial (`u64::MAX`) and, on shared textures, is never replaced
    /// by a frame read back.
    fn set_start(&mut self, from: Pixels) {
        self.start = Some((self.view.frame().serial, from));
        *self.drawn.get_mut() = None;
    }

    /// Whether a transition shows what it started from: no frame came
    /// since it started.
    fn starting(&self) -> bool {
        (self.start.as_ref()).is_some_and(|(serial, _)| *serial == self.view.frame().serial)
    }

    fn role(&self) -> Option<ShaderRole> {
        self.view.layer().map(|l| l.role)
    }

    fn reads(&self, input: ShaderInput) -> bool {
        self.view
            .layer()
            .is_some_and(|l| l.shader.inputs().contains(input))
    }

    /// Whether it draws instead of its children now (never without a GPU
    /// device: no frame would come).
    fn replaces(&self) -> bool {
        if self.renderer.is_none() {
            return false;
        }
        match self.role() {
            Some(ShaderRole::Effect | ShaderRole::Screen) => true,
            Some(ShaderRole::Transition | ShaderRole::ScreenTransition) => {
                self.view.is_transitioning(Instant::now())
            }
            _ => false,
        }
    }

    /// The picture its children are: an effect's content, a transition's
    /// `sample_to`.
    fn children_input(&self) -> ShaderInput {
        match self.role() {
            Some(ShaderRole::Transition | ShaderRole::ScreenTransition) => ShaderInput::To,
            _ => ShaderInput::Content,
        }
    }

    /// Whether its children are read back again as the window draws it:
    /// never read yet, or a view in it (`changes`, [`NshView::changes`],
    /// which a `ShaderInput` item stamps too) or the whole window
    /// ([`Surface::whole_change`]) changed since. Its own frames change
    /// neither: a shader reading `nsh.time` over still children reads
    /// them once.
    fn picture_due(&self, changes: u64) -> bool {
        let whole = self.surface.upgrade().map_or(0, |s| s.whole_change());
        self.pictured.is_none_or(|at| changes > at || whole > at)
    }
}

thread_local! {
    /// Shader views out of sight with a frame to render.
    static HIDDEN: RefCell<Vec<(Weak<Surface>, NodeId)>> = RefCell::default();
    /// Shader views whose shared texture could not be opened: they read
    /// their frames back from the next frame of their window ([`reveal`]).
    static UNSHARED: RefCell<Vec<(Weak<Surface>, NodeId)>> = RefCell::default();
    /// The fences of shared textures drawn, and the values to signal once
    /// the frame that drew them is submitted ([`signal_drawn`]).
    static SIGNALS: RefCell<Vec<(ID3D11Fence, u64, u64)>> = RefCell::default();
    /// Shader views whose animated uniforms changed while they were not
    /// rendering ([`set_args`]).
    static PENDING: RefCell<Vec<NshView>> = RefCell::default();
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

pub(crate) fn clear_thread_cache() {
    let _ = SIGNALS.try_with(|s| s.borrow_mut().clear());
}

fn is_screen(role: Option<ShaderRole>) -> bool {
    matches!(
        role,
        Some(ShaderRole::Screen | ShaderRole::ScreenTransition)
    )
}

/// The view a layer mounted on `view` draws on: `view`, or the root for a
/// screen effect's or transition's view while the root draws its layer
/// (`None` once another screen effect's took its place).
fn target(view: &NshView) -> Option<NshView> {
    if !view.state().shader.as_ref().is_some_and(|s| s.screen) {
        return Some(view.clone());
    }
    let mut root = view.clone();
    while let Some(parent) = root.parent_view() {
        root = parent;
    }
    let owns = root
        .state()
        .shader
        .as_ref()
        .is_some_and(|s| s.owner == Some(view.id()));
    owns.then_some(root)
}

/// `view` was deleted: the layer of a screen effect or transition it
/// mounted leaves the root, unless another one's took its place.
pub(crate) fn deleted(surface: &Rc<Surface>, view: &NshView) {
    if view.state().shader.as_ref().is_some_and(|s| s.screen) {
        set(surface, view, None);
    }
}

/// Mounts `layer` on `view` (`None`: it shows nothing of its own). A
/// fill that pictures nothing keeps showing its last frame until the next
/// comes back, which draws it ([`frame`]): a layer that keeps it such a
/// fill with the same overflow (new uniforms) asks the window for nothing
/// before then, so the change presents once.
pub(crate) fn set(surface: &Rc<Surface>, view: &NshView, layer: Option<Arc<ShaderLayer>>) {
    if is_screen(layer.as_ref().map(|l| l.role)) {
        view.state_mut()
            .shader
            .get_or_insert_with(Default::default)
            .screen = true;
    }
    let screen = view.state().shader.as_ref().is_some_and(|s| s.screen);
    let target = if screen {
        // One screen effect draws at a time, the latest; the root lets go
        // of a layer only for the view that gave it.
        let owner = surface.root.state().shader.as_ref().and_then(|s| s.owner);
        if layer.is_none() && owner != Some(view.id()) {
            return;
        }
        surface.root.clone()
    } else {
        view.clone()
    };
    let (backdrop, unseen) = {
        let mut state = target.state_mut();
        if layer.is_none() && state.shader.is_none() {
            return;
        }
        let shader = state.shader.get_or_insert_with(Default::default);
        shader.surface = Rc::downgrade(surface);
        if layer.is_some() && shader.renderer.is_none() {
            shader.renderer = surface.shader_renderer();
            // A texture on another adapter fails to open and sends the view
            // back to reading its frames back (`reveal`).
            shader.view.show_on_surfaces(true);
        }
        if layer.is_none() {
            *shader.drawn.get_mut() = None;
            *shader.opened.get_mut() = None;
            shader.start = None;
        }
        shader.owner = (screen && layer.is_some()).then(|| view.id());
        shader.given = [None; 4];
        shader.pictured = None;
        let plain = |l: &ShaderLayer| l.role == ShaderRole::Fill && l.shader.inputs().is_empty();
        let unseen = (layer.as_deref())
            .zip(shader.view.layer().map(Arc::as_ref))
            .is_some_and(|(new, old)| plain(new) && plain(old) && new.overflow == old.overflow);
        shader.view.set_layer(layer);
        let reads = shader.reads(ShaderInput::Backdrop);
        (reads, unseen)
    };
    if backdrop {
        track_reader(&mut surface.backdrop_readers.borrow_mut(), &target);
    }
    if !unseen {
        target.changed();
    }
    tick(&target);
}

/// Uses the current layer, including any uniforms or pictures changed while
/// opening. A removed layer and a transition skipped at mount stay that way.
pub(crate) fn renderer_opened(surface: &Surface, view: &NshView, renderer: &Rc<Renderer>) {
    let (backdrop, effect) = {
        let mut state = view.state_mut();
        let Some(shader) = state.shader.as_mut().filter(|s| s.view.layer().is_some()) else {
            return;
        };
        shader.renderer = Some(renderer.clone());
        (shader.reads(ShaderInput::Backdrop), shader.replaces())
    };
    if backdrop {
        track_reader(&mut surface.backdrop_readers.borrow_mut(), view);
    }
    if backdrop || effect {
        view.changed();
    }
    tick(view);
}

fn track_reader(readers: &mut Vec<crate::view::WeakView>, view: &NshView) {
    readers.retain(crate::view::WeakView::is_alive);
    if !readers.iter().any(|r| r.ptr_eq(view)) {
        readers.push(view.downgrade());
    }
}

/// The values of the layer's animated slots. Called while the animation
/// graph is borrowed: a view that starts rendering is queued
/// ([`start_pending`]).
pub(crate) fn set_args(view: &NshView, values: &[(u16, AnimationValue)]) {
    let Some(view) = target(view) else {
        return;
    };
    let mut state = view.state_mut();
    let Some(shader) = state.shader.as_mut() else {
        return;
    };
    for &(slot, value) in values {
        shader.view.set_slot(slot, value);
    }
    if shader.renderer.is_some() && !shader.ticking && !shader.hidden && shader.view.wants_frame() {
        drop(state);
        PENDING.with(|p| p.borrow_mut().push(view.clone()));
    }
}

/// Starts the views [`set_args`] queued (once the animation graph is
/// written).
pub(crate) fn start_pending() {
    let pending = PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
    for view in pending {
        tick(&view);
    }
}

/// Display scale of the window `view` shows in.
fn scale_of(surface: &Surface, view: &NshView) -> f32 {
    crate::app_window::window_showing(surface, view).1
}

/// Its size changed: a frame of the new size is rendered, or retired
/// synchronously when collapsed to zero area.
pub(crate) fn resized(view: &NshView) {
    let surface = {
        let state = view.state();
        let Some(shader) = state.shader.as_ref() else {
            return;
        };
        shader.surface.upgrade()
    };
    let scale = surface.as_deref().map_or(1.0, |s| scale_of(s, view));
    let redraw = {
        let mut state = view.state_mut();
        let size = state.frame.size;
        let Some(shader) = state.shader.as_mut() else {
            return;
        };
        match shader.view.update_size(size, scale) {
            nsh_engine::shader::SizeChange::Collapsed => {
                *shader.drawn.get_mut() = None;
                *shader.opened.get_mut() = None;
                shader.start = None;
                shader.pictured = None;
                true
            }
            nsh_engine::shader::SizeChange::Resized => {
                // Re-capture children on the next paint so effects and
                // transitions match the new pixel size or DPI scale.
                shader.pictured = None;
                false
            }
            nsh_engine::shader::SizeChange::Unchanged => false,
        }
    };
    if redraw {
        view.redraw();
    } else {
        tick(view);
    }
}

/// The display scale of the window showing `root` changed: every shader in its
/// subtree updates its pixel size and renders a fresh frame at the new scale
/// even when its DIP frame stayed the same.
pub(crate) fn scale_changed(root: &NshView) {
    resized(root);
    let children = root.with_children(|children| children.to_vec());
    for child in children {
        scale_changed(&child);
    }
}

/// How far beyond its box a view's shader draws, in points.
pub(crate) fn overflow(state: &ViewState) -> f32 {
    state.shader.as_ref().map_or(0.0, |s| s.view.overflow().0)
}

/// The size in pixels of a picture of `frame` and `o` points around it.
fn pixels_of(frame: Size<Points>, o: f32, scale: f32) -> Option<(u32, u32)> {
    let (w, h) = (frame.width.0 + 2.0 * o, frame.height.0 + 2.0 * o);
    (w > 0.0 && h > 0.0).then(|| {
        (
            (w * scale).round().max(1.0) as u32,
            (h * scale).round().max(1.0) as u32,
        )
    })
}

fn whole((right, bottom): (u32, u32)) -> D2D_RECT_U {
    D2D_RECT_U {
        left: 0,
        top: 0,
        right,
        bottom,
    }
}

/// A shader transition starts ([`nsh_core::MountItem::ShaderTransition`],
/// before the rest of its batch): what shows now becomes its `sample_from`,
/// and `nsh.progress` goes from 0 to 1 over `duration`.
pub(crate) fn start_transition(
    surface: &Rc<Surface>,
    view: &NshView,
    duration: Duration,
    reverse: bool,
) {
    let Some(view) = target(view) else {
        return;
    };
    // Back to the value the run left: it turns around from where it is.
    if reverse
        && view
            .state_mut()
            .shader
            .as_mut()
            .is_some_and(|s| s.view.reverse_transition(Instant::now()))
    {
        view.changed();
        tick(&view);
        return;
    }
    let scale = scale_of(surface, &view);
    let mut collapsed_redraw = false;
    let Some((running, o, frame)) = ({
        let mut s = view.state_mut();
        let frame_size = s.frame.size;
        let Some(shader) = s.shader.as_mut() else {
            return;
        };
        // Without a GPU device no run starts: the children change at once.
        if shader.renderer.is_none()
            || !matches!(
                shader.role(),
                Some(ShaderRole::Transition | ShaderRole::ScreenTransition)
            )
        {
            return;
        }
        if matches!(
            shader.view.update_size(
                size(Points(frame_size.width.0), Points(frame_size.height.0)),
                scale,
            ),
            nsh_engine::shader::SizeChange::Collapsed
        ) {
            *shader.drawn.get_mut() = None;
            *shader.opened.get_mut() = None;
            shader.start = None;
            shader.pictured = None;
            collapsed_redraw = true;
        }
        if frame_size.width.0 <= 0.0 || frame_size.height.0 <= 0.0 || shader.view.is_collapsed() {
            None
        } else {
            Some((shader.replaces(), shader.view.overflow().0, frame_size))
        }
    }) else {
        if collapsed_redraw {
            view.redraw();
        }
        return;
    };
    // A running transition goes on from what it shows (its last frame,
    // copied on the GPU where it is on a shared texture); otherwise it
    // starts from the children as they are.
    let from = if running {
        None
    } else {
        offscreen_children(surface, &view, o, frame, scale)
    };
    {
        let mut s = view.state_mut();
        let Some(shader) = s.shader.as_mut() else {
            return;
        };
        let Some(renderer) = shader.renderer.clone() else {
            return;
        };
        if running {
            shader
                .view
                .set_input_from_frame(&renderer, ShaderInput::From);
        }
        let now = Instant::now();
        shader.view.start_transition(duration, now);
        if !shader.view.has_transition() {
            shader.start = None;
            return;
        }
        if let Some(from) = from {
            shader.view.set_input(
                &renderer,
                ShaderInput::From,
                Some((&from.data, from.width, from.height, from.width * 4)),
            );
            shader.set_start(from);
        }
        shader.hidden = false;
        // Register a fresh frame client carrying `Next::At(deadline)` so the
        // finite deadline is kept even if the shader was already ticking as
        // drawing-only while all windows are hidden.
        shader.tick_gen = shader.tick_gen.wrapping_add(1);
        shader.ticking = false;
        shader.given[ShaderInput::To.index()] = None;
        shader.pictured = None;
    }
    view.changed();
    tick(&view);
}

/// `view`'s children drawn outside the window's pass over its box and `o`
/// points around it, read back.
fn offscreen_children(
    surface: &Rc<Surface>,
    view: &NshView,
    o: f32,
    frame: Size<Points>,
    scale: f32,
) -> Option<Pixels> {
    let px = pixels_of(frame, o, scale)?;
    let gfx = crate::gfx::get().ok()?;
    let target = crate::render::target_bitmap(&gfx.dc, px, scale).ok()?;
    let image: ID2D1Image = target.cast().ok()?;
    let base = Mat4::new().translate(o, o);
    let owner = crate::app_window::hwnd_showing(surface, view);
    let drawn = crate::render::draw_offscreen(surface, owner, &image, scale, |cx| {
        draw_children(cx, view, base);
    });
    if !drawn {
        return None;
    }
    crate::render::read_back(&gfx.dc, &target, whole(px))
        .map_err(|e| log::debug!("shader: no picture of the children: {e}"))
        .ok()
}

/// Draws `view`'s children at `base` (its coordinates in the target's).
fn draw_children(cx: &mut DrawCx<'_>, view: &NshView, base: Mat4) {
    view.with_children(|children| {
        for child in children {
            let place = {
                let s = child.state();
                view.state().child_place(s.frame, s.shift)
            };
            crate::render::draw_view(cx, child, base, place);
        }
    });
}

/// Starts rendering the view on its surface's frame ticker if it has a
/// frame to render or a finite transition deadline to keep.
fn tick(view: &NshView) {
    let (surface, initial_deadline, tick_gen) = {
        let mut state = view.state_mut();
        let Some(shader) = state.shader.as_mut() else {
            return;
        };
        let deadline = shader.view.transition_end();
        let has_deadline = deadline.is_some();
        if shader.ticking
            || (shader.hidden && !has_deadline)
            || shader.renderer.is_none()
            || (!shader.view.wants_frame() && !has_deadline)
        {
            return;
        }
        let Some(surface) = shader.surface.upgrade() else {
            return;
        };
        if has_deadline {
            shader.hidden = false;
        }
        shader.ticking = true;
        let tick_gen = shader.tick_gen;
        let initial_deadline = deadline.map(|u| surface.clock_at(u));
        (surface, initial_deadline, tick_gen)
    };
    let id = view.id();
    surface.on_frame_at(initial_deadline, move |surface, _now| {
        let Some(view) = surface.view(id) else {
            return crate::surface::Next::Done;
        };
        let stale = view
            .state()
            .shader
            .as_ref()
            .is_none_or(|s| s.tick_gen != tick_gen);
        if stale {
            return crate::surface::Next::Done;
        }
        let next = frame(surface, &view);
        if next == crate::surface::Next::Done
            && let Some(shader) = view.state_mut().shader.as_mut()
            && shader.tick_gen == tick_gen
        {
            shader.ticking = false;
        }
        next
    });
}

/// One frame of the ticker: renders, collects; returns [`Next::At`] while a
/// finite shader deadline is active, [`Next::Frame`] for drawing-only work, or
/// [`Next::Done`] when stopped or paused into `HIDDEN`.
fn frame(surface: &Rc<Surface>, view: &NshView) -> crate::surface::Next {
    use crate::surface::Next;

    if !in_sight_on(surface, view) {
        let ended = {
            let mut state = view.state_mut();
            let Some(shader) = state.shader.as_mut() else {
                return Next::Done;
            };
            let now = Instant::now();
            match shader.view.transition_end() {
                Some(until) if now < until => {
                    // Preserve the finite deadline with the scheduler without
                    // burning GPU frames while hidden.
                    return Next::At(surface.clock_at(until));
                }
                Some(_) => {
                    // Finite transition expired while hidden: release the
                    // transition and retained start picture on schedule.
                    shader.view.finish_transition();
                    shader.start = None;
                    if shader.view.wants_frame() && !shader.hidden {
                        shader.hidden = true;
                        let id = state.id;
                        HIDDEN.with(|h| h.borrow_mut().push((Rc::downgrade(surface), id)));
                    }
                    true
                }
                None => {
                    if !shader.hidden {
                        shader.hidden = true;
                        let id = state.id;
                        HIDDEN.with(|h| h.borrow_mut().push((Rc::downgrade(surface), id)));
                    }
                    return Next::Done;
                }
            }
        };
        if ended {
            view.redraw();
        }
        return Next::Done;
    }
    let scale = scale_of(surface, view);
    let draw = {
        let mut state = view.state_mut();
        let id = state.id;
        let frame_size = state.frame.size;
        let Some(shader) = state.shader.as_mut() else {
            return Next::Done;
        };
        let Some(renderer) = shader.renderer.clone() else {
            return Next::Done;
        };
        let had_transition = shader.view.has_transition();
        let collapsed = matches!(
            shader.view.update_size(
                size(Points(frame_size.width.0), Points(frame_size.height.0)),
                scale,
            ),
            nsh_engine::shader::SizeChange::Collapsed
        );
        let now = Instant::now();
        let new = shader
            .view
            .render_with_refusal(&renderer, now, &mut |revision| {
                surface.control(|control| control.shader_pipeline_refused(id, revision));
            });
        if let Some(revision) = shader.view.take_first_frame() {
            surface.control(|control| control.shader_first_frame(id, revision));
        }
        let ended = had_transition && !shader.view.has_transition();
        if collapsed {
            *shader.drawn.get_mut() = None;
            *shader.opened.get_mut() = None;
            shader.start = None;
            shader.pictured = None;
        } else if ended {
            shader.start = None;
        }
        collapsed || new || ended
    };
    // Its own frame: no change of the children it pictures.
    if draw {
        view.redraw();
    }
    let state = view.state();
    let Some(shader) = state.shader.as_ref() else {
        return Next::Done;
    };
    if let Some(until) = shader.view.transition_end() {
        Next::At(surface.clock_at(until))
    } else if shader.view.wants_frame() {
        Next::Frame
    } else {
        Next::Done
    }
}

/// Whether a shader in sight in `view` waits for a picture that ends its
/// drawing: it does not animate, or its pipeline still compiles.
#[cfg(any(feature = "dev", test))]
pub(crate) fn picture_due(surface: &Surface, view: &NshView) -> bool {
    let waits = view
        .state()
        .shader
        .as_ref()
        .is_some_and(|s| s.view.wants_frame() && (!s.view.animates() || s.view.compiling()));
    (waits && in_sight_on(surface, view))
        || view.with_children(|children| children.iter().any(|c| picture_due(surface, c)))
}

/// Whether `view` may show: attached to its surface, with neither it nor
/// an ancestor hidden or concealed (screens below the top one).
fn in_sight(view: &NshView) -> bool {
    if !view.attached() {
        return false;
    }
    let mut at = Some(view.clone());
    while let Some(v) = at {
        {
            let s = v.state();
            if s.style.hidden || s.concealed {
                return false;
            }
        }
        at = v.parent_view();
    }
    true
}

/// Whether `view` may show in `surface`: attached with visible ancestors, and
/// its owning native window (if any) is currently visible, unminimized,
/// uncloaked, and on a seen display.
pub(crate) fn in_sight_on(surface: &Surface, view: &NshView) -> bool {
    if !in_sight(view) {
        return false;
    }
    if surface.testing() {
        return true;
    }
    let hwnd = crate::app_window::hwnd_showing(surface, view);
    hwnd.is_invalid() || (crate::system::window_shown(hwnd) && crate::presence::screen_seen())
}

/// Starts the shader views that came into sight (before every frame of a
/// window is drawn), and sends those whose shared texture could not be
/// opened back to reading their frames back.
pub(crate) fn reveal() {
    for (surface, id) in UNSHARED.with(|u| std::mem::take(&mut *u.borrow_mut())) {
        let Some(view) = surface.upgrade().and_then(|s| s.view(id)) else {
            continue;
        };
        if let Some(shader) = view.state_mut().shader.as_mut() {
            shader.view.show_on_surfaces(false);
            *shader.opened.get_mut() = None;
            // The frame on the texture never showed: what a transition
            // started from stays until the first frame read back.
            let shown = shader.view.frame().serial;
            if let Some((serial, _)) = shader.start.as_mut() {
                *serial = shown;
            }
        }
        tick(&view);
    }
    if HIDDEN.with(|h| h.borrow().is_empty()) {
        return;
    }
    let shown: Vec<NshView> = HIDDEN.with(|h| {
        let mut shown = Vec::new();
        h.borrow_mut().retain(|(surface, id)| {
            let Some(surface) = surface.upgrade() else {
                return false;
            };
            let Some(view) = surface.view(*id) else {
                return false;
            };
            let Some(state) = view.try_state() else {
                return true;
            };
            if !state.shader.as_ref().is_some_and(|s| s.hidden) {
                return false;
            }
            drop(state);
            if !in_sight_on(&surface, &view) {
                return true;
            }
            shown.push(view);
            false
        });
        shown
    });
    for view in shown {
        if let Some(s) = view.state_mut().shader.as_mut() {
            s.hidden = false;
        }
        tick(&view);
    }
}

/// True when `t` is a pure 2D translation (no scale, rotation, flip, or skew).
fn is_pure_translation(t: &Matrix3x2) -> bool {
    (t.M11 - 1.0).abs() < 1e-4
        && t.M12.abs() < 1e-4
        && t.M21.abs() < 1e-4
        && (t.M22 - 1.0).abs() < 1e-4
}

/// The destination rect of a `px` bitmap in window DIPs, with its left and
/// top on whole device pixels, when the view draws under a pure translation
/// at the bitmap's own device-pixel size (`None` otherwise).
fn snapped_bitmap_rect(
    t: Matrix3x2,
    frame: Size<Points>,
    o: f32,
    scale: f32,
    px: (u32, u32),
) -> Option<D2D_RECT_F> {
    if !is_pure_translation(&t) || scale <= 0.0 || pixels_of(frame, o, scale) != Some(px) {
        return None;
    }
    let left = ((t.M31 - o) * scale).round() / scale;
    let top = ((t.M32 - o) * scale).round() / scale;
    Some(rect_f(left, top, px.0 as f32 / scale, px.1 as f32 / scale))
}

/// Draws `bitmap` over the box of `frame` and `o` points around it.
///
/// A bitmap of exactly the destination's device pixels, drawn under a pure
/// translation, is placed on whole device pixels with
/// `NEAREST_NEIGHBOR`, so captured glyphs and crisp edges are not resampled
/// by the bilinear filter at fractional positions.
pub(crate) fn draw_bitmap(cx: &DrawCx<'_>, bitmap: &ID2D1Bitmap1, frame: Size<Points>, o: f32) {
    let t = cx.transform.to_3x2();
    // SAFETY: a COM query on the live bitmap.
    let px = unsafe { bitmap.GetPixelSize() };
    if let Some(dst) = snapped_bitmap_rect(t, frame, o, cx.scale, (px.width, px.height)) {
        // SAFETY: COM calls on the live context and bitmap; the transform
        // is put back.
        unsafe {
            cx.dc.SetTransform(&Matrix3x2::identity());
            cx.dc.DrawBitmap(
                bitmap,
                Some(&dst),
                1.0,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
                None,
            );
            cx.dc.SetTransform(&t);
        }
        return;
    }
    let (w, h) = (frame.width.0 + 2.0 * o, frame.height.0 + 2.0 * o);
    // SAFETY: a COM call on the live context with a bitmap of its device.
    unsafe {
        cx.dc.DrawBitmap(
            bitmap,
            Some(&rect_f(-o, -o, w, h)),
            1.0,
            D2D1_INTERPOLATION_MODE_LINEAR,
            None,
            None,
        )
    };
}

/// Draws a fill's last frame over the view's box, inside its rounded
/// corners (under its content and children; an effect draws with its
/// children, [`draw_effect`]).
pub(crate) fn draw(cx: &mut DrawCx<'_>, state: &ViewState) {
    let Some(shader) = state.shader.as_ref() else {
        return;
    };
    if shader.role() != Some(ShaderRole::Fill) {
        return;
    }
    let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let Some(bitmap) = shader.bitmap(cx.dc, state.id) else {
        return;
    };
    cx.push_clip_rounded_shapes(crate::geom::rect(0.0, 0.0, w, h), state.radii());
    draw_bitmap(cx, &bitmap, state.frame.size, shader.view.overflow().0);
    cx.pop();
}

/// Whether `state` draws its children through its shader now
/// ([`draw_effect`]).
pub(crate) fn effect(state: &ViewState) -> bool {
    state.shader.as_ref().is_some_and(ShaderState::replaces)
}

/// Draws an effect at `world` (set on the context): `view`'s children into
/// its picture, then the shader's last frame over its box and overflow.
/// False when it has no frame yet: the children are then drawn as they
/// are.
pub(crate) fn draw_effect(cx: &mut DrawCx<'_>, view: &NshView, world: Mat4) -> bool {
    let (input, reads, o, frame) = {
        let s = view.state();
        if s.frame.size.width.0 <= 0.0 || s.frame.size.height.0 <= 0.0 {
            return false;
        }
        let Some(shader) = s.shader.as_ref() else {
            return false;
        };
        let input = shader.children_input();
        (
            input,
            shader.reads(input),
            shader.view.overflow().0,
            s.frame.size,
        )
    };
    if reads && let Some(px) = pixels_of(frame, o, cx.scale) {
        // The children are drawn every time (their hosted items take their
        // places), read back only after a view in it changed.
        let stamp = crate::view::change_stamp();
        let (due, mut readback) = {
            let mut s = view.state_mut();
            match s.shader.as_mut() {
                Some(shader) => (
                    shader.picture_due(view.changes()),
                    std::mem::take(&mut shader.readback),
                ),
                None => (false, Readback::default()),
            }
        };
        if let Some(target) = children(cx, view, o, px, &mut readback)
            && due
        {
            match readback.read(cx.dc, &target, whole(px)) {
                Ok(pixels) => {
                    give(view, input, pixels);
                    if let Some(shader) = view.state_mut().shader.as_mut() {
                        shader.pictured = Some(stamp);
                    }
                }
                Err(e) => log::debug!("shader: no picture of the children: {e}"),
            }
        }
        if let Some(shader) = view.state_mut().shader.as_mut() {
            shader.readback = readback;
        }
    }
    cx.set_transform(world);
    let state = view.state();
    let Some(bitmap) = state
        .shader
        .as_ref()
        .and_then(|s| s.bitmap(cx.dc, view.id()))
    else {
        return false;
    };
    draw_bitmap(cx, &bitmap, frame, o);
    true
}

/// `view`'s children drawn by another context (what is pushed on `cx`
/// stays as it is) into `readback`'s target bitmap of `px` pixels, `o`
/// points beyond its box.
fn children(
    cx: &mut DrawCx<'_>,
    view: &NshView,
    o: f32,
    px: (u32, u32),
    readback: &mut Readback,
) -> Option<ID2D1Bitmap1> {
    let scale = cx.scale;
    let target = readback.target(cx.dc, px, scale).ok()?;
    let image: ID2D1Image = target.cast().ok()?;
    let base = Mat4::new().translate(o, o);
    // Web views in it are hidden: WebView2 draws a page into a visual of
    // its own, never into the picture.
    let drawn = cx.uncomposed(|cx| {
        crate::decor::layer::draw_into(cx, &image, scale, true, |inner| {
            draw_children(inner, view, base);
        })
    });
    drawn.then_some(target)
}

#[cfg(test)]
thread_local! {
    /// Whether a test observes the backdrop pixels a shader is given.
    static CAPTURING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The backdrop pixels it saw.
    static CAPTURE: std::cell::RefCell<Vec<Vec<u8>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Starts observing (tests only) the backdrop pixels [`give`] hands to a
/// shader, without changing what the shader does with them.
#[cfg(test)]
pub(crate) fn set_capture() {
    CAPTURE.with(|captured| captured.borrow_mut().clear());
    CAPTURING.with(|on| on.set(true));
}

/// Stops observing and returns the backdrop pixel buffers seen (tests
/// only).
#[cfg(test)]
pub(crate) fn take_capture() -> Vec<Vec<u8>> {
    CAPTURING.with(|on| on.set(false));
    CAPTURE.with(|captured| std::mem::take(&mut *captured.borrow_mut()))
}

/// Gives `pixels` to `view`'s shader as `input` when they changed.
fn give(view: &NshView, input: ShaderInput, pixels: &Pixels) {
    #[cfg(test)]
    if input == ShaderInput::Backdrop && CAPTURING.with(std::cell::Cell::get) {
        CAPTURE.with(|captured| captured.borrow_mut().push(pixels.data.clone()));
    }
    let mut hasher = rustc_hash::FxHasher::default();
    (pixels.width, pixels.height).hash(&mut hasher);
    pixels.data.hash(&mut hasher);
    let hash = hasher.finish();
    {
        let mut s = view.state_mut();
        let Some(shader) = s.shader.as_mut() else {
            return;
        };
        if shader.given[input.index()] == Some(hash) {
            return;
        }
        let Some(renderer) = shader.renderer.clone() else {
            return;
        };
        shader.given[input.index()] = Some(hash);
        shader.view.set_input(
            &renderer,
            input,
            Some((&pixels.data, pixels.width, pixels.height, pixels.width * 4)),
        );
    }
    tick(view);
}

/// Re-registers shader backdrop readers in `view`'s subtree when `view` is
/// inserted into an attached tree so a scan run while detached cannot
/// permanently drop a live shader-only reader.
pub(crate) fn attached(view: &NshView) {
    let surface = view.try_state().and_then(|s| {
        s.shader
            .as_ref()
            .filter(|shader| shader.reads(ShaderInput::Backdrop))
            .and_then(|shader| shader.surface.upgrade())
    });
    if let Some(surface) = surface
        && let Ok(mut readers) = surface.backdrop_readers.try_borrow_mut()
    {
        track_reader(&mut readers, view);
    }
    view.with_children(|children| {
        for child in children {
            attached(child);
        }
    });
}

/// Where the views in `surface`'s main window whose shader or `backdropFilter`
/// reads what is behind them draw, in DIPs. A partial frame that meets one
/// draws all of it ([`crate::render::frame`]): what it reads is then this
/// frame's, never its own output of an earlier frame that the rest of the back
/// buffer still holds. Views that no longer read it leave the surface's list.
#[cfg(test)]
pub(crate) fn backdrop_areas(surface: &Surface) -> Vec<D2D_RECT_F> {
    backdrop_areas_in(surface, &surface.root)
}

/// Where every view under `root` whose shader or `backdropFilter` reads what is
/// behind it draws, in DIPs. Views that are detached or no longer read it leave
/// the surface's list. Foreign-window readers are retained without borrowing
/// their state.
pub(crate) fn backdrop_areas_in(surface: &Surface, root: &NshView) -> Vec<D2D_RECT_F> {
    let mut areas = Vec::new();
    surface.backdrop_readers.borrow_mut().retain(|weak| {
        let Some(view) = weak.upgrade() else {
            return false;
        };
        if !crate::input::holds(root, &view) {
            // Retain live readers belonging to other roots without borrowing
            // their `ViewState` (avoiding cross-root borrow panics during
            // re-entrant partial paints); drop once truly detached.
            return view.attached() || view.parent_view().is_some();
        }
        let Some(s) = view.try_state() else {
            return true;
        };
        let shader = s
            .shader
            .as_ref()
            .is_some_and(|s| s.renderer.is_some() && s.reads(ShaderInput::Backdrop));
        let shader_overflow = shader.then(|| overflow(&s));
        // A `backdropFilter` reads what is behind the view and the
        // blur's reach around it: drawn again only in part, it would
        // read its own earlier output there and draw over it twice.
        let filter = s.style.effects.as_deref().and_then(|e| {
            crate::decor::layer::filters_visible(&e.backdrop_filters)
                .then(|| crate::decor::layer::filters_outset(&e.backdrop_filters))
        });
        let (w, h) = (s.frame.size.width.0, s.frame.size.height.0);
        drop(s);
        let reads = shader_overflow.is_some() || filter.is_some();
        if reads && let Some(area) = backdrop_area_for(&view, (w, h), shader_overflow, filter) {
            areas.push(area);
        }
        reads
    });
    areas
}

/// Where `view` reads what is behind it in the window's DIPs, a point out for
/// the pixels the read rounds to. `None` when it reads nothing (out of sight,
/// or drawn offscreen under a projective transform).
fn backdrop_area_for(
    view: &NshView,
    (w, h): (f32, f32),
    shader_overflow: Option<f32>,
    filter_outset: Option<f32>,
) -> Option<D2D_RECT_F> {
    if !in_sight(view) {
        return None;
    }
    let world = view.to_window()?;
    if !world.is_affine() {
        return None;
    }
    let mut area: Option<D2D_RECT_F> = None;
    if let Some(o) = shader_overflow {
        let t = world.to_3x2();
        let pad = o + 1.0;
        let drawn =
            crate::compose::map_bounds(&t, &rect_f(-pad, -pad, w + 2.0 * pad, h + 2.0 * pad));
        // `take_backdrop` reads the transformed `(-o, -o, w + 2*o, h + 2*o)`
        // region padded by 1 device pixel for rounding and bilinear filtering;
        // pad by 1 DIP in window space so scaled-down views still expand damage
        // over every pixel they sample.
        let mapped = crate::compose::map_bounds(&t, &rect_f(-o, -o, w + 2.0 * o, h + 2.0 * o));
        let read = D2D_RECT_F {
            left: mapped.left - 1.0,
            top: mapped.top - 1.0,
            right: mapped.right + 1.0,
            bottom: mapped.bottom + 1.0,
        };
        area = Some(crate::view::union(&drawn, &read));
    }
    if let Some(outset) = filter_outset
        && let Some((rx, ry, rw, rh)) = crate::decor::backdrop_filter_bounds(&world, w, h, outset)
    {
        let rect = rect_f(rx - 1.0, ry - 1.0, rw + 2.0, rh + 2.0);
        area = Some(match area {
            Some(prev) => crate::view::union(&prev, &rect),
            None => rect,
        });
    }
    area
}

#[cfg(test)]
fn backdrop_area(view: &NshView, reach: f32) -> Option<D2D_RECT_F> {
    let s = view.state();
    let (w, h) = (s.frame.size.width.0, s.frame.size.height.0);
    let shader_overflow = Some(overflow(&s));
    let filter_outset = (reach > 0.0).then_some(reach);
    drop(s);
    backdrop_area_for(view, (w, h), shader_overflow, filter_outset)
}

/// Window-space pixel region and resampling transform for capturing a shader's
/// backdrop under an affine world transform `t`.
///
/// `source` is the sub-rectangle of the window target (in physical pixels,
/// clamped to `window`) covering the transformed shader box plus a 1-pixel pad
/// for bilinear filtering; `None` when the transformed box lies outside
/// `window`.
///
/// `to_local` maps window DIPs `(wx, wy)` into the offscreen backdrop target's
/// DIPs `[0, px.0 / scale] × [0, px.1 / scale]`, aligning local `(-o, -o)` with
/// `(0, 0)` and `(frame.width + o, frame.height + o)` with
/// `(px.0 / scale, px.1 / scale)` so `sample_backdrop(uv)` reads what is
/// visually behind `uv` once `draw_bitmap` applies `t`.
#[derive(Debug, Clone, Copy)]
struct BackdropCapture {
    source: Option<D2D_RECT_U>,
    to_local: Matrix3x2,
}

fn backdrop_capture(
    t: Matrix3x2,
    frame: Size<Points>,
    o: f32,
    scale: f32,
    px: (u32, u32),
    window: (u32, u32),
) -> Option<BackdropCapture> {
    let (lw, lh) = (frame.width.0 + 2.0 * o, frame.height.0 + 2.0 * o);
    if lw <= 0.0 || lh <= 0.0 || scale <= 0.0 || px.0 == 0 || px.1 == 0 {
        return None;
    }
    let det = t.M11 * t.M22 - t.M12 * t.M21;
    if !det.is_finite() || det.abs() <= 1e-9 {
        return None;
    }
    let inv_det = 1.0 / det;
    let i11 = t.M22 * inv_det;
    let i12 = -t.M12 * inv_det;
    let i21 = -t.M21 * inv_det;
    let i22 = t.M11 * inv_det;
    let i31 = -(t.M31 * i11 + t.M32 * i21);
    let i32 = -(t.M31 * i12 + t.M32 * i22);

    let sx = px.0 as f32 / (scale * lw);
    let sy = px.1 as f32 / (scale * lh);
    let to_local = Matrix3x2 {
        M11: i11 * sx,
        M12: i12 * sy,
        M21: i21 * sx,
        M22: i22 * sy,
        M31: (i31 + o) * sx,
        M32: (i32 + o) * sy,
    };
    if ![
        to_local.M11,
        to_local.M12,
        to_local.M21,
        to_local.M22,
        to_local.M31,
        to_local.M32,
    ]
    .iter()
    .all(|v| v.is_finite())
    {
        return None;
    }

    let bounds = crate::compose::map_bounds(&t, &rect_f(-o, -o, lw, lh));
    if !bounds.left.is_finite()
        || !bounds.top.is_finite()
        || !bounds.right.is_finite()
        || !bounds.bottom.is_finite()
    {
        return None;
    }
    let (ww, wh) = (window.0 as i64, window.1 as i64);
    let left = ((bounds.left * scale).floor() as i64)
        .saturating_sub(1)
        .clamp(0, ww) as u32;
    let top = ((bounds.top * scale).floor() as i64)
        .saturating_sub(1)
        .clamp(0, wh) as u32;
    let right = ((bounds.right * scale).ceil() as i64)
        .saturating_add(1)
        .clamp(0, ww) as u32;
    let bottom = ((bounds.bottom * scale).ceil() as i64)
        .saturating_add(1)
        .clamp(0, wh) as u32;
    let source = (right > left && bottom > top).then_some(D2D_RECT_U {
        left,
        top,
        right,
        bottom,
    });
    Some(BackdropCapture { source, to_local })
}

/// Returns a reusable GPU-drawable bitmap of `size` pixels at `scale` matching
/// `pixel_format` for copying out of the window target.
fn backdrop_copy(
    dc: &ID2D1DeviceContext,
    slot: &mut Option<BackdropCopy>,
    size: (u32, u32),
    scale: f32,
    pixel_format: D2D1_PIXEL_FORMAT,
) -> windows::core::Result<ID2D1Bitmap1> {
    let generation = crate::gfx::generation();
    let scale_bits = scale.to_bits();
    let format = pixel_format.format.0 as u32;
    let alpha = pixel_format.alphaMode.0 as u32;
    if let Some(cached) = slot.as_ref()
        && cached.size == size
        && cached.scale == scale_bits
        && cached.format == format
        && cached.alpha == alpha
        && cached.generation == generation
    {
        return Ok(cached.bitmap.clone());
    }
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: pixel_format,
        dpiX: 96.0 * scale,
        dpiY: 96.0 * scale,
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        colorContext: std::mem::ManuallyDrop::new(None),
    };
    // SAFETY: a COM call on the live context with valid bitmap properties.
    let bitmap = unsafe {
        dc.CreateBitmap(
            D2D_SIZE_U {
                width: size.0,
                height: size.1,
            },
            None,
            0,
            &props,
        )
    }?;
    *slot = Some(BackdropCopy {
        size,
        scale: scale_bits,
        format,
        alpha,
        generation,
        bitmap: bitmap.clone(),
    });
    Ok(bitmap)
}

/// Reads what the pass drew so far under `view`'s box and overflow (what is
/// behind it) back for its shader when it reads it, before the view draws
/// anything: its own background is not behind it. Transparent where the
/// target has nothing (beyond the window).
pub(crate) fn take_backdrop(cx: &mut DrawCx<'_>, view: &NshView) {
    let (o, frame) = {
        let s = view.state();
        let Some(shader) = s
            .shader
            .as_ref()
            .filter(|s| s.renderer.is_some() && s.reads(ShaderInput::Backdrop))
        else {
            return;
        };
        (shader.view.overflow().0, s.frame.size)
    };
    // A pass drawn offscreen holds nothing behind it: the last picture
    // stays.
    if !cx.backdrop || !cx.transform.is_affine() {
        return;
    }
    let scale = cx.scale;
    let Some(px) = pixels_of(frame, o, scale) else {
        return;
    };
    let t = cx.transform.to_3x2();
    if ![t.M11, t.M12, t.M21, t.M22, t.M31, t.M32]
        .iter()
        .all(|v| v.is_finite())
    {
        return;
    }
    let gfx = cx.gfx;
    // Kept from the last read: no bitmap made and nothing allocated again.
    let Some(mut backdrop) = view
        .state_mut()
        .shader
        .as_mut()
        .map(|s| std::mem::take(&mut s.backdrop))
    else {
        return;
    };
    if is_pure_translation(&t) {
        backdrop.copy = None;
        let (x, y) = (t.M31 - o, t.M32 - o);
        // Layers pushed reach the target when they pop: it is read while they
        // are closed.
        let read = cx.flatten(|dc| {
            // SAFETY: COM calls on the live context and its target; the
            // pending drawing is flushed first.
            let target = unsafe {
                dc.Flush(None, None).ok()?;
                dc.GetTarget().ok()?.cast::<ID2D1Bitmap1>().ok()?
            };
            // SAFETY: a COM call on a live bitmap.
            let window = unsafe { target.GetPixelSize() };
            let (x, y) = ((x * scale).round() as i64, (y * scale).round() as i64);
            let left = x.clamp(0, window.width as i64);
            let top = y.clamp(0, window.height as i64);
            let right = x.saturating_add(px.0 as i64).clamp(0, window.width as i64);
            let bottom = y.saturating_add(px.1 as i64).clamp(0, window.height as i64);
            // Transparent beyond the window.
            backdrop.picture.width = px.0;
            backdrop.picture.height = px.1;
            backdrop.picture.data.clear();
            backdrop.picture.data.resize((px.0 * px.1 * 4) as usize, 0);
            if right > left && bottom > top {
                let read = backdrop
                    .readback
                    .read(
                        dc,
                        &target,
                        D2D_RECT_U {
                            left: left as u32,
                            top: top as u32,
                            right: right as u32,
                            bottom: bottom as u32,
                        },
                    )
                    .map_err(|e| log::debug!("shader: backdrop not read: {e}"))
                    .ok()?;
                let row = read.width as usize * 4;
                let (dx, dy) = ((left - x) as usize, (top - y) as usize);
                for (i, line) in read.data.chunks(row).enumerate() {
                    let at = ((dy + i) * px.0 as usize + dx) * 4;
                    backdrop.picture.data[at..at + row].copy_from_slice(line);
                }
            }
            Some(())
        });
        if read.is_some() {
            give(view, ShaderInput::Backdrop, &backdrop.picture);
        }
    } else {
        // Under scale, rotation, flip, or skew, copy the transformed window
        // region out of `target` (`CANNOT_DRAW`) and resample it through the
        // inverse world transform into the view's local picture so
        // `sample_backdrop(uv)` matches what lies visually behind `uv`.
        let copied = cx.flatten(|dc| {
            // SAFETY: COM calls on the live context and its target; the
            // pending drawing is flushed first.
            let target = unsafe {
                dc.Flush(None, None).ok()?;
                dc.GetTarget().ok()?.cast::<ID2D1Bitmap1>().ok()?
            };
            // SAFETY: COM calls on a live bitmap.
            let (window, pixel_format) =
                unsafe { (target.GetPixelSize(), target.GetPixelFormat()) };
            let capture = backdrop_capture(t, frame, o, scale, px, (window.width, window.height))?;
            let Some(src_rect) = capture.source else {
                return Some(None);
            };
            let size = (
                src_rect.right - src_rect.left,
                src_rect.bottom - src_rect.top,
            );
            let copy = backdrop_copy(dc, &mut backdrop.copy, size, scale, pixel_format)
                .map_err(|e| log::debug!("shader: backdrop copy bitmap not created: {e}"))
                .ok()?;
            // SAFETY: COM call copying a clamped sub-rect of `target` into a
            // same-format GPU bitmap of matching dimensions.
            unsafe {
                copy.CopyFromBitmap(Some(&D2D_POINT_2U { x: 0, y: 0 }), &target, Some(&src_rect))
            }
            .map_err(|e| log::debug!("shader: backdrop not copied: {e}"))
            .ok()?;
            Some(Some((copy, src_rect, capture.to_local)))
        });
        match copied {
            Some(None) => {
                // Transformed region lies completely outside the window.
                backdrop.copy = None;
                backdrop.picture.width = px.0;
                backdrop.picture.height = px.1;
                backdrop.picture.data.clear();
                backdrop.picture.data.resize((px.0 * px.1 * 4) as usize, 0);
                give(view, ShaderInput::Backdrop, &backdrop.picture);
            }
            Some(Some((copy, src_rect, to_local))) => {
                match backdrop.readback.target(cx.dc, px, scale) {
                    Ok(dst) => {
                        let copy_rect = rect_f(
                            src_rect.left as f32 / scale,
                            src_rect.top as f32 / scale,
                            (src_rect.right - src_rect.left) as f32 / scale,
                            (src_rect.bottom - src_rect.top) as f32 / scale,
                        );
                        let drawn = crate::decor::layer::with_context(gfx, |off_dc| {
                            // SAFETY: COM calls on a pooled offscreen context
                            // of `gfx`'s device; `EndDraw` follows `BeginDraw`.
                            unsafe {
                                off_dc.SetTarget(&dst);
                                off_dc.SetDpi(96.0 * scale, 96.0 * scale);
                                off_dc.BeginDraw();
                                off_dc.SetTransform(&Matrix3x2::identity());
                                off_dc.Clear(None);
                                off_dc.SetTransform(&to_local);
                                off_dc.DrawBitmap(
                                    &copy,
                                    Some(&copy_rect),
                                    1.0,
                                    D2D1_INTERPOLATION_MODE_LINEAR,
                                    None,
                                    None,
                                );
                                off_dc.EndDraw(None, None).is_ok()
                            }
                        })
                        .unwrap_or(false);
                        if drawn {
                            match backdrop.readback.read(cx.dc, &dst, whole(px)) {
                                Ok(pixels) => give(view, ShaderInput::Backdrop, pixels),
                                Err(e) => log::debug!("shader: backdrop not read: {e}"),
                            }
                        }
                    }
                    Err(e) => log::debug!("shader: backdrop target not created: {e}"),
                }
            }
            None => {}
        }
    }
    if let Some(shader) = view.state_mut().shader.as_mut() {
        shader.backdrop = backdrop;
    }
}

/// A page's or a dialog's transition through a shader
/// ([`nsh_core::NavShader`]): an item hosted by a layer view over the
/// stack (the root for a dialog) that draws recordings of its two sides,
/// the lower one `sample_from` and the upper one `sample_to`, through the
/// shader as its transition runs (`ShaderView::start_transition`,
/// backwards when it goes). Frames come back from the GPU a frame or two
/// after they are asked for; the side it starts from shows before the
/// first.
pub(crate) struct NavItem {
    lower: ID2D1Image,
    upper: ID2D1Image,
    /// The device generation `lower` and `upper` were recorded in
    /// ([`crate::gfx::generation`]).
    generation: u64,
    /// It goes: it starts from its upper side.
    reverse: bool,
    paint: RefCell<NavPaint>,
}

struct NavPaint {
    renderer: Rc<Renderer>,
    view: ShaderView,
    /// Its sides were read back for the shader.
    given: bool,
    drawn: Option<Drawn>,
}

impl NavItem {
    /// `layer` over `lower` and `upper` (recordings in the host's points)
    /// for `duration` from now, `nsh.progress` from 1 to 0 when it goes
    /// (`reverse`).
    pub(crate) fn new(
        renderer: Rc<Renderer>,
        layer: &ShaderLayer,
        (lower, upper): (ID2D1Image, ID2D1Image),
        duration: Duration,
        reverse: bool,
    ) -> Self {
        // The pictures cover the host's box.
        let layer = layer.clone().with_overflow(Points::ZERO);
        let mut view = ShaderView::default();
        view.set_layer(Some(Arc::new(layer)));
        let now = Instant::now();
        if reverse {
            view.start_transition_backwards(duration, now);
        } else {
            view.start_transition(duration, now);
        }
        Self {
            lower,
            upper,
            generation: crate::gfx::generation(),
            reverse,
            paint: RefCell::new(NavPaint {
                renderer,
                view,
                given: false,
                drawn: None,
            }),
        }
    }
}

/// `image` (a recording in points) drawn into a bitmap of `size` points and
/// read back.
fn read_image(cx: &DrawCx<'_>, image: &ID2D1Image, (w, h): (f32, f32)) -> Option<Pixels> {
    let scale = cx.scale;
    let px = (
        (w * scale).round().max(1.0) as u32,
        (h * scale).round().max(1.0) as u32,
    );
    let target = crate::render::target_bitmap(cx.dc, px, scale).ok()?;
    let drawn = crate::decor::layer::with_context(cx.gfx, |dc| {
        // SAFETY: COM calls on a context nobody else draws with; `EndDraw`
        // follows `BeginDraw`.
        unsafe {
            dc.SetTarget(&target);
            dc.SetDpi(96.0 * scale, 96.0 * scale);
            dc.BeginDraw();
            dc.SetTransform(&Matrix3x2::identity());
            dc.Clear(None);
            dc.DrawImage(
                image,
                None,
                None,
                D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1_COMPOSITE_MODE_SOURCE_OVER,
            );
            dc.EndDraw(None, None).is_ok()
        }
    })?;
    if !drawn {
        return None;
    }
    crate::render::read_back(cx.dc, &target, whole(px))
        .map_err(|e| log::debug!("shader: no picture of a side: {e}"))
        .ok()
}

impl crate::view::Hosted for NavItem {
    fn draw(&self, cx: &mut DrawCx<'_>, (w, h): (f32, f32)) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let mut paint = self.paint.borrow_mut();
        let paint = &mut *paint;
        let renderer = paint.renderer.clone();
        // Recordings of a lost device fail the frame that draws them. The
        // window that finds the device lost ends its own changes; one of
        // another window still runs and shows only the shader's frames,
        // made of the sides read while the device lived, if they were.
        let recorded = self.generation == crate::gfx::generation();
        if !paint.given && recorded {
            paint.given = true;
            for (input, image) in [
                (ShaderInput::From, &self.lower),
                (ShaderInput::To, &self.upper),
            ] {
                let pixels = read_image(cx, image, (w, h));
                paint.view.set_input(
                    &renderer,
                    input,
                    pixels
                        .as_ref()
                        .map(|p| (&p.data[..], p.width, p.height, p.width * 4)),
                );
            }
        }
        paint.view.set_size(size(Points(w), Points(h)), cx.scale);
        paint.view.render(&renderer, Instant::now());
        let f = paint.view.frame();
        let bitmap = upload(
            cx.dc,
            &mut paint.drawn,
            &f.pixels,
            (f.width, f.height),
            f.stride,
            f.serial,
        );
        match bitmap {
            Some(bitmap) => draw_bitmap(cx, &bitmap, size(Points(w), Points(h)), 0.0),
            // No frame yet: the side it starts from.
            None if recorded => {
                let image = if self.reverse {
                    &self.upper
                } else {
                    &self.lower
                };
                // SAFETY: a COM call on the live context with an image of
                // its device.
                unsafe {
                    cx.dc.DrawImage(
                        image,
                        None,
                        None,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        D2D1_COMPOSITE_MODE_SOURCE_OVER,
                    )
                };
            }
            None => {}
        }
    }

    fn hit(&self, _x: f32, _y: f32, _size: (f32, f32)) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::{
        MountItem, ROOT_ID, ViewKind,
        shader::{Shader, UniformValue},
    };

    use super::*;

    /// A surface without a GPU device: the tests open none.
    fn surface() -> Rc<Surface> {
        let surface = Surface::new(Default::default());
        surface.without_shader_renderer();
        surface
    }

    fn layer(role: ShaderRole) -> Arc<ShaderLayer> {
        let shader =
            Shader::compile("fn shade(uv: vec2f) -> vec4f {\n    return vec4f(uv, 0.0, 1.0);\n}\n")
                .expect("a valid shader");
        let mut layer = ShaderLayer::new(shader, &[], &mut Vec::new());
        layer.role = role;
        Arc::new(layer)
    }

    fn apply(surface: &Rc<Surface>, items: &[MountItem]) {
        for item in items {
            surface.mounter.borrow_mut().apply(surface, item);
        }
    }

    /// A view `id` under the root, showing a layer of `role`.
    fn mount(surface: &Rc<Surface>, id: NodeId, role: ShaderRole) -> NshView {
        apply(
            surface,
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
                MountItem::Shader {
                    id,
                    layer: Some(layer(role)),
                },
            ],
        );
        surface.view(id).expect("the view")
    }

    /// The view that gave the layer the root draws, and whether it draws
    /// one.
    fn root_layer(surface: &Surface) -> (Option<NodeId>, bool) {
        let s = surface.root.state();
        let shader = s.shader.as_ref();
        (
            shader.and_then(|s| s.owner),
            shader.is_some_and(|s| s.view.layer().is_some()),
        )
    }

    #[test]
    fn a_deleted_screen_effect_leaves_the_root() {
        let surface = surface();
        for (id, role) in [(2, ShaderRole::Screen), (4, ShaderRole::ScreenTransition)] {
            mount(&surface, id, role);
            assert_eq!(root_layer(&surface), (Some(id), true));
            apply(&surface, &[MountItem::Delete { id }]);
            assert_eq!(root_layer(&surface), (None, false));
        }
    }

    #[test]
    fn collapsing_resize_synchronously_retires_transition_and_start_picture() {
        let surface = surface();
        let view = mount(&surface, 20, ShaderRole::Transition);
        view.state_mut().frame = nsh_core::Bounds::new(
            nsh_core::geometry::point(Points(0.0), Points(0.0)),
            size(Points(80.0), Points(40.0)),
        );
        resized(&view);
        {
            let mut s = view.state_mut();
            let shader = s.shader.as_mut().expect("shader state");
            shader
                .view
                .start_transition(Duration::from_secs(5), Instant::now());
            shader.set_start(Pixels {
                width: 1,
                height: 1,
                data: vec![1, 2, 3, 255],
            });
            assert!(shader.view.has_transition());
            assert!(shader.start.is_some());
        }

        view.state_mut().frame = nsh_core::Bounds::new(
            nsh_core::geometry::point(Points(0.0), Points(0.0)),
            size(Points(0.0), Points(40.0)),
        );
        resized(&view);
        let s = view.state();
        let shader = s.shader.as_ref().expect("shader state");
        assert!(!shader.view.has_transition());
        assert!(!shader.replaces());
        assert!(shader.start.is_none());
        assert!(shader.pictured.is_none());
    }

    #[test]
    fn deleting_a_replaced_screen_effect_keeps_the_new_one() {
        let surface = surface();
        let first = mount(&surface, 2, ShaderRole::Screen);
        let second = mount(&surface, 4, ShaderRole::ScreenTransition);
        assert_eq!(root_layer(&surface), (Some(4), true));
        // The first one's animated uniforms and transitions no longer
        // reach the root.
        assert!(target(&first).is_none());
        assert!(target(&second).is_some_and(|t| t == surface.root));
        apply(&surface, &[MountItem::Delete { id: 2 }]);
        assert_eq!(root_layer(&surface), (Some(4), true));
        apply(&surface, &[MountItem::Delete { id: 4 }]);
        assert_eq!(root_layer(&surface), (None, false));
    }

    #[test]
    fn a_screen_effect_goes_with_the_views() {
        let surface = surface();
        mount(&surface, 2, ShaderRole::Screen);
        surface.mounter.borrow_mut().clear();
        assert_eq!(root_layer(&surface), (None, false));
    }

    /// Without a GPU device an effect and a screen effect draw their
    /// children as they are, and a transition starts no run.
    #[test]
    fn a_shader_that_cannot_draw_shows_the_children() {
        let surface = surface();
        let fx = mount(&surface, 2, ShaderRole::Effect);
        assert!(!effect(&fx.state()));
        let transition = mount(&surface, 4, ShaderRole::Transition);
        apply(
            &surface,
            &[MountItem::ShaderTransition {
                reverse: false,
                id: 4,
                duration: Duration::from_millis(300),
            }],
        );
        assert!(!effect(&transition.state()));
        let s = transition.state();
        assert!(s.shader.as_ref().is_some_and(|s| !s.view.has_transition()));
        drop(s);
        mount(&surface, 6, ShaderRole::Screen);
        assert!(!effect(&surface.root.state()));
    }

    #[test]
    fn opening_starts_only_current_layers_and_does_not_replay_a_transition() {
        let surface = Surface::new(Default::default());
        let deleted = mount(&surface, 2, ShaderRole::Effect);
        apply(&surface, &[MountItem::Delete { id: 2 }]);
        let layer = layer(ShaderRole::Fill);
        for id in 100..200 {
            apply(
                &surface,
                &[
                    MountItem::Create {
                        id,
                        kind: ViewKind::View,
                    },
                    MountItem::Shader {
                        id,
                        layer: Some(layer.clone()),
                    },
                    MountItem::Delete { id },
                ],
            );
        }
        assert!(
            surface
                .mounter
                .borrow()
                .views
                .try_shader_views()
                .unwrap()
                .is_empty()
        );
        let current = mount(&surface, 2, ShaderRole::Fill);
        let removed = mount(&surface, 4, ShaderRole::Effect);
        set(&surface, &removed, None);
        mount(&surface, 6, ShaderRole::Screen);
        let transition = mount(&surface, 8, ShaderRole::Transition);
        start_transition(&surface, &transition, Duration::from_secs(1), false);
        let latest = fill(0.5, 0.0).unwrap();
        set(&surface, &current, Some(latest.clone()));
        let reader = mount(&surface, 10, ShaderRole::Fill);
        let source =
            Shader::compile("fn shade(uv: vec2f) -> vec4f { return sample_backdrop(uv); }")
                .expect("a backdrop reader");
        set(
            &surface,
            &reader,
            Some(Arc::new(ShaderLayer::new(source, &[], &mut Vec::new()))),
        );
        assert!(backdrop_areas(&surface).is_empty());
        assert!(surface.backdrop_readers.borrow().is_empty());
        let ticking = |v: &NshView| v.state().shader.as_ref().unwrap().ticking;
        assert!(!ticking(&current));
        assert!(!effect(&surface.root.state()));
        let _ = surface.take_damage();

        let available = surface.wait_for_shader_renderer();
        assert_eq!(effect(&surface.root.state()), available);
        assert_eq!(ticking(&current), available);
        assert_eq!(
            surface
                .backdrop_readers
                .borrow()
                .iter()
                .any(|r| r.ptr_eq(&reader)),
            available
        );
        assert!(
            !current.is_queued_in(surface.root.id()),
            "no stale fill paint"
        );
        let state = current.state();
        let current_layer = state.shader.as_ref().unwrap().view.layer().unwrap();
        assert!(Arc::ptr_eq(current_layer, &latest));
        for view in [deleted, removed] {
            assert!(view.state().shader.as_ref().unwrap().renderer.is_none());
        }
        assert!(!ticking(&transition));
        assert!(
            !transition
                .state()
                .shader
                .as_ref()
                .unwrap()
                .view
                .has_transition()
        );
    }

    /// A transition whose shared texture could not be opened shows what it
    /// started from, not its children, until its first frame read back.
    #[test]
    fn a_transition_sent_back_to_reading_back_shows_its_start_until_its_next_frame() {
        let surface = surface();
        let view = mount(&surface, 4, ShaderRole::Transition);
        {
            let mut s = view.state_mut();
            let shader = s.shader.as_mut().expect("the view's shader state");
            // A frame on a shared texture came since it started: serials differ.
            let shown = shader.view.frame().serial;
            shader.start = Some((shown + 1, Pixels::default()));
            assert!(!shader.starting());
        }
        UNSHARED.with(|u| u.borrow_mut().push((Rc::downgrade(&surface), 4)));
        reveal();
        let s = view.state();
        assert!(s.shader.as_ref().is_some_and(ShaderState::starting));
    }

    /// A transition that starts again shows its new start picture, not the
    /// one it started from before.
    #[test]
    fn a_new_start_picture_replaces_the_last_one() {
        let Ok(gfx) = crate::gfx::get() else {
            // No Direct3D device, not even WARP.
            return;
        };
        let mut shader = ShaderState::default();
        let mut shown = |bgra: [u8; 4]| {
            shader.set_start(Pixels {
                width: 1,
                height: 1,
                data: bgra.to_vec(),
            });
            let bitmap = shader
                .bitmap(&gfx.dc, 4)
                .expect("the start picture's bitmap");
            let rect = D2D_RECT_U {
                left: 0,
                top: 0,
                right: 1,
                bottom: 1,
            };
            crate::render::read_back(&gfx.dc, &bitmap, rect)
                .expect("the bitmap read back")
                .data
        };
        let morning = [0x2b, 0x89, 0xe8, 0xff];
        let noon = [0xe8, 0x7d, 0x2b, 0xff];
        assert_eq!(shown(morning), morning);
        assert_eq!(shown(noon), noon);
    }

    /// A partial frame that meets a view reading what is behind it draws
    /// all of where it reads: its box and overflow in the window.
    #[test]
    fn a_backdrop_reader_reads_its_box_and_overflow() {
        let surface = surface();
        let shader =
            Shader::compile("fn shade(uv: vec2f) -> vec4f {\n    return sample_backdrop(uv);\n}\n")
                .expect("a valid shader");
        let layer = ShaderLayer::new(shader, &[], &mut Vec::new()).with_overflow(Points(4.0));
        let panel = mount(&surface, 2, ShaderRole::Fill);
        panel.state_mut().frame = crate::geom::rect(10.0, 20.0, 30.0, 40.0);
        set(&surface, &panel, Some(Arc::new(layer)));
        assert!(
            surface
                .backdrop_readers
                .borrow()
                .iter()
                .any(|r| r.ptr_eq(&panel))
        );
        let a = backdrop_area(&panel, 0.0).expect("in sight");
        assert_eq!((a.left, a.top, a.right, a.bottom), (5.0, 15.0, 45.0, 65.0));
        panel.state_mut().style.hidden = true;
        assert!(
            backdrop_area(&panel, 0.0).is_none(),
            "hidden: it reads nothing"
        );
        // Without a GPU device nothing is read: it leaves the list.
        assert!(backdrop_areas(&surface).is_empty());
        assert!(surface.backdrop_readers.borrow().is_empty());
    }

    /// A view with a backdrop filter reads what is behind it and the blur's
    /// reach: a partial frame that meets it draws all of that again, or
    /// the filter reads its own earlier output and draws over it twice.
    #[test]
    fn a_backdrop_filter_reads_its_box_and_the_blur_reach() {
        let surface = surface();
        let panel = mount(&surface, 2, ShaderRole::Fill);
        {
            let mut s = panel.state_mut();
            s.frame = crate::geom::rect(10.0, 20.0, 30.0, 40.0);
            s.style.effects = Some(Arc::new(nsh_core::Effects {
                backdrop_filters: vec![nsh_core::Filter::Blur(Points(2.0))],
                ..Default::default()
            }));
        }
        surface
            .backdrop_readers
            .borrow_mut()
            .push(panel.downgrade());
        let areas = backdrop_areas(&surface);
        // 3 x the blur radius, and a point for rounding.
        let a = areas.first().expect("read");
        assert_eq!((a.left, a.top, a.right, a.bottom), (3.0, 13.0, 47.0, 67.0));
        // Without the filter it reads nothing and leaves the list.
        panel.state_mut().style.effects = None;
        assert!(backdrop_areas(&surface).is_empty());
        assert!(surface.backdrop_readers.borrow().is_empty());
    }

    /// A fill whose uniform `a` is `value`, beyond its box by `overflow`.
    fn fill(value: f32, overflow: f32) -> Option<Arc<ShaderLayer>> {
        let shader = Shader::compile(
            "struct Uniforms { a: f32 }\nfn shade(uv: vec2f) -> vec4f {\n    return vec4f(uv, uniforms.a, 1.0);\n}\n",
        )
        .expect("a valid shader");
        let values = [(Arc::from("a"), UniformValue::Number(value))];
        let layer = ShaderLayer::new(shader, &values, &mut Vec::new());
        Some(Arc::new(layer.with_overflow(Points(overflow))))
    }

    /// New uniforms or a new source change nothing on screen until the
    /// shader's frame of them comes back, which draws the view: they ask for
    /// no paint, so a change presents once, not twice. A layer that changes
    /// what is drawn before then, or reads pictures, is drawn at once.
    #[test]
    fn new_uniforms_draw_only_with_their_frame() {
        let surface = surface();
        let view = mount(&surface, 2, ShaderRole::Fill);
        apply(
            &surface,
            &[MountItem::Shader {
                id: 2,
                layer: fill(0.0, 0.0),
            }],
        );
        let paints = |layer: Option<Arc<ShaderLayer>>| {
            let _ = surface.take_damage();
            apply(&surface, &[MountItem::Shader { id: 2, layer }]);
            view.is_queued_in(surface.root.id())
        };
        assert!(!paints(fill(0.5, 0.0)), "new uniforms");
        let other = Shader::compile(
            "fn shade(uv: vec2f) -> vec4f {\n    return vec4f(uv.y, uv.x, 0.0, 1.0);\n}\n",
        )
        .expect("a valid shader");
        let other = ShaderLayer::new(other, &[], &mut Vec::new());
        assert!(!paints(Some(Arc::new(other))), "a new source");
        assert!(paints(fill(0.5, 4.0)), "a new overflow");
        let reader =
            Shader::compile("fn shade(uv: vec2f) -> vec4f {\n    return sample_backdrop(uv);\n}\n")
                .expect("a valid shader");
        let reader = ShaderLayer::new(reader, &[], &mut Vec::new()).with_overflow(Points(4.0));
        assert!(
            paints(Some(Arc::new(reader))),
            "a fill that samples the backdrop"
        );
        assert!(paints(Some(layer(ShaderRole::Effect))), "an effect");
        assert!(paints(None), "no layer");
    }

    /// What [`draw_effect`] does with an effect's children each time the
    /// window draws it: whether it read them back.
    fn picture(fx: &NshView) -> bool {
        let stamp = crate::view::change_stamp();
        let mut s = fx.state_mut();
        let shader = s.shader.as_mut().expect("its shader");
        let due = shader.picture_due(fx.changes());
        if due {
            shader.pictured = Some(stamp);
        }
        due
    }

    /// An effect whose shader reads `nsh.time` draws a frame of its own
    /// every display frame: its children are read back once, then only
    /// after one of them, its `ShaderInput` or the whole window changed.
    #[test]
    fn an_effect_reads_its_children_back_only_after_a_change() {
        let surface = surface();
        let fx = mount(&surface, 2, ShaderRole::Effect);
        apply(
            &surface,
            &[
                MountItem::Create {
                    id: 4,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: 2,
                    child: 4,
                    before: None,
                },
            ],
        );
        let child = surface.view(4).expect("the child");
        let sibling = mount(&surface, 6, ShaderRole::Fill);
        let mut read = 0;
        for _ in 0..120 {
            // Its own frame, and one of a shader beside it.
            fx.redraw();
            sibling.redraw();
            read += usize::from(picture(&fx));
        }
        assert_eq!(read, 1, "120 frames of its own, one read");
        child.changed();
        assert!(picture(&fx), "a view in it changed");
        assert!(!picture(&fx));
        apply(&surface, &[MountItem::ShaderInput { id: 2 }]);
        assert!(picture(&fx), "the core says its pictures changed");
        assert!(!picture(&fx));
        // The theme, say.
        surface.invalidate();
        assert!(picture(&fx), "the whole window draws again");
        assert!(!picture(&fx));
    }

    /// A finite shader run (`until: Some(deadline)`) registers
    /// `Next::At(deadline)` with the surface scheduler rather than
    /// `Next::Frame`, and releases both `until` and the retained `start`
    /// picture on schedule even when all windows are hidden.
    #[test]
    fn finite_shader_registers_next_at_and_clears_until_and_start_while_hidden() {
        let surface = Surface::new(Default::default());
        let hwnd = crate::window::create(
            &surface,
            "NSH hidden finite shader",
            (160, 120),
            None,
            false,
        )
        .unwrap();
        // Window stays hidden -> `!in_sight_on(&surface, &view)`.
        let view = mount(&surface, 4, ShaderRole::Transition);
        let has_renderer = surface.wait_for_shader_renderer();
        {
            let mut s = view.state_mut();
            let shader = s.shader.as_mut().expect("shader state");
            shader
                .view
                .start_transition(Duration::from_millis(250), Instant::now());
            shader.set_start(Pixels {
                width: 1,
                height: 1,
                data: vec![1, 2, 3, 255],
            });
        }

        // Step while hidden before deadline: must return `Next::At`, NOT `Next::Frame`.
        let next = frame(&surface, &view);
        assert!(
            matches!(next, crate::surface::Next::At(at) if at > 0.0),
            "finite shader run must return Next::At(deadline), got {next:?}"
        );
        // When a GPU shader renderer is available, also verify `tick(&view)`
        // registers a real deadline with the surface scheduler.
        if has_renderer {
            {
                let mut s = view.state_mut();
                let shader = s.shader.as_mut().unwrap();
                shader.ticking = false;
                shader.hidden = false;
            }
            tick(&view);
            assert!(
                surface.has_frame_deadline_for_test(),
                "finite shader must register a non-None deadline with the surface scheduler"
            );
        }

        // Advance past deadline while still hidden: `frame` must clear BOTH
        // the transition and the retained `start` picture and return `Next::Done`.
        {
            let mut s = view.state_mut();
            let shader = s.shader.as_mut().unwrap();
            shader
                .view
                .start_transition(Duration::ZERO, Instant::now() - Duration::from_millis(1));
        }
        assert_eq!(frame(&surface, &view), crate::surface::Next::Done);
        {
            let s = view.state();
            let shader = s.shader.as_ref().unwrap();
            assert!(
                !shader.view.has_transition(),
                "expired finite shader must clear its transition while hidden"
            );
            assert!(
                shader.start.is_none(),
                "expired finite shader must release retained `start` picture while hidden"
            );
        }

        // SAFETY: destroying the test's own window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd) };
    }

    /// When a visible window becomes unseen via session lock (retaining its
    /// swap chain) or resumes via session unlock / committed shell uncloak
    /// without DWM sending `WM_PAINT`, `visibility_changed` must reveal and
    /// resume the paused `HIDDEN` drawing-only shader through the real
    /// `presence::screen_seen()` and `handle_cloak_event` paths.
    #[test]
    fn unseen_and_uncloaked_shader_window_resumes_without_wm_paint() {
        use windows::Win32::UI::WindowsAndMessaging::{
            DestroyWindow, SW_SHOWNOACTIVATE, ShowWindow, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
        };

        struct UnlockOnDrop(Rc<Surface>);
        impl Drop for UnlockOnDrop {
            fn drop(&mut self) {
                crate::presence::session_changed(&self.0, WTS_SESSION_UNLOCK);
            }
        }

        let surface = Surface::new(Default::default());
        let hwnd =
            crate::window::create(&surface, "NSH uncloak shader", (200, 140), None, false).unwrap();
        // SAFETY: show the test's own window without activation.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        surface.paint();

        let time_shader = Shader::compile(
            "fn shade(uv: vec2f) -> vec4f {\n    return vec4f(uv, sin(nsh.time), 1.0);\n}\n",
        )
        .expect("valid time shader");
        let layer = Arc::new(ShaderLayer::new(time_shader, &[], &mut Vec::new()));
        apply(
            &surface,
            &[
                MountItem::Create {
                    id: 12,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 12,
                    before: None,
                },
                MountItem::Shader {
                    id: 12,
                    layer: Some(layer),
                },
            ],
        );
        let view = surface.view(12).expect("shader view");
        let has_renderer = surface.wait_for_shader_renderer();

        // 1. Exercise real `presence::screen_seen()` path: locking the session
        // keeps the window `WS_VISIBLE` with its swap chain intact while
        // `in_sight_on` becomes false and moves the shader into `HIDDEN`.
        let _unlock = UnlockOnDrop(surface.clone());
        crate::presence::session_changed(&surface, WTS_SESSION_LOCK);
        assert_eq!(frame(&surface, &view), crate::surface::Next::Done);
        if let Some(s) = view.state_mut().shader.as_mut() {
            s.ticking = false;
        }
        assert!(
            view.state().shader.as_ref().is_some_and(|s| s.hidden),
            "unseen drawing-only shader must move to HIDDEN"
        );
        if crate::gfx::get().is_ok() {
            assert!(
                surface.swap.borrow().is_some(),
                "visible window on locked screen keeps its swap chain"
            );
        }

        // Unlocking the session sends no `WM_PAINT`: `visibility_changed` must
        // call `shader::reveal()`, clearing `hidden` and resuming ticking.
        crate::presence::session_changed(&surface, WTS_SESSION_UNLOCK);
        assert!(
            !view.state().shader.as_ref().is_some_and(|s| s.hidden),
            "session unlock must reveal paused HIDDEN shader without WM_PAINT"
        );
        if has_renderer {
            assert!(
                view.state().shader.as_ref().is_some_and(|s| s.ticking),
                "revealed drawing-only shader must resume ticking immediately"
            );
        }

        // 2. Exercise `EVENT_OBJECT_UNCLOAKED` -> `handle_cloak_event` ->
        // `lifecycle_changed` -> `visibility_changed` -> `shader::reveal()`
        // without `WM_PAINT` (and without any `cfg!(test)` branch in `cloaked`).
        view.state_mut().style.hidden = true;
        assert_eq!(frame(&surface, &view), crate::surface::Next::Done);
        if let Some(s) = view.state_mut().shader.as_mut() {
            s.ticking = false;
        }
        assert!(view.state().shader.as_ref().is_some_and(|s| s.hidden));
        view.state_mut().style.hidden = false;
        crate::presence::notify_cloak_event_for_test(hwnd);
        assert!(
            !view.state().shader.as_ref().is_some_and(|s| s.hidden),
            "committed shell uncloak notification must reveal paused HIDDEN shader without WM_PAINT"
        );
        if has_renderer {
            assert!(
                view.state().shader.as_ref().is_some_and(|s| s.ticking),
                "uncloak-revealed shader must resume ticking immediately"
            );
        }

        drop(_unlock);
        // SAFETY: destroying the test's own window.
        let _ = unsafe { DestroyWindow(hwnd) };
    }

    #[test]
    fn layout_animation_expanding_collapsed_shader_re_renders() {
        let surface = surface();
        let view = mount(&surface, 22, ShaderRole::Fill);
        let collapsed = crate::geom::rect(0.0, 0.0, 0.0, 40.0);
        let expanded = crate::geom::rect(0.0, 0.0, 80.0, 40.0);
        view.state_mut().frame = expanded;
        resized(&view);
        view.state_mut().frame = collapsed;
        resized(&view);
        if cfg!(feature = "shader") {
            let s = view.state();
            let shader = s.shader.as_ref().expect("shader state");
            assert!(shader.view.is_collapsed());
            assert!(!shader.view.wants_frame());
        }

        let anim = nsh_core::LayoutAnimation {
            update: Some(nsh_core::LayoutTransition::new(
                nsh_core::LayoutCurve::Linear,
                200.0,
            )),
            ..Default::default()
        };
        view.state_mut().frame = expanded;
        crate::transition::frame_changed(&surface, &view, collapsed, Some(&anim));
        crate::transition::step_for_test(&surface, &view, 0.0);
        crate::transition::step_for_test(&surface, &view, 100.0);

        let s = view.state();
        assert!(s.frame.size.width.0 > 0.0);
        if cfg!(feature = "shader") {
            let shader = s.shader.as_ref().expect("shader state");
            assert!(!shader.view.is_collapsed());
            assert!(shader.view.wants_frame());
        }
    }

    /// `backdrop_areas_in` scopes both shader and `backdropFilter` readers to
    /// the root being drawn so a reader in a secondary window never widens a
    /// partial frame in the main window (or vice versa).
    #[test]
    fn backdrop_areas_in_scopes_readers_to_their_own_root() {
        let surface = surface();
        let main_panel = mount(&surface, 2, ShaderRole::Fill);
        let secondary_root = NshView::new(100, ViewKind::Modal);
        secondary_root.set_invalidate(Rc::new(|_| {}));
        apply(
            &surface,
            &[MountItem::Create {
                id: 3,
                kind: ViewKind::View,
            }],
        );
        let secondary_panel = surface.view(3).expect("secondary panel");
        secondary_panel.insert_before(&secondary_root, None);
        {
            let mut s = main_panel.state_mut();
            s.frame = crate::geom::rect(10.0, 20.0, 30.0, 40.0);
            s.style.effects = Some(Arc::new(nsh_core::Effects {
                backdrop_filters: vec![nsh_core::Filter::Blur(Points(2.0))],
                ..Default::default()
            }));
        }
        {
            let mut s = secondary_panel.state_mut();
            s.frame = crate::geom::rect(50.0, 60.0, 40.0, 20.0);
            s.style.effects = Some(Arc::new(nsh_core::Effects {
                backdrop_filters: vec![nsh_core::Filter::Blur(Points(3.0))],
                ..Default::default()
            }));
        }
        {
            let mut readers = surface.backdrop_readers.borrow_mut();
            readers.push(main_panel.downgrade());
            readers.push(secondary_panel.downgrade());
        }

        // Painting main root must NOT borrow secondary_panel's state even when
        // secondary_panel is mutably borrowed (re-entrant partial paint safety).
        {
            let _foreign_borrow = secondary_panel.state_mut();
            let main_areas = backdrop_areas_in(&surface, &surface.root);
            assert_eq!(main_areas.len(), 1);
            assert_eq!(
                (
                    main_areas[0].left,
                    main_areas[0].top,
                    main_areas[0].right,
                    main_areas[0].bottom
                ),
                (3.0, 13.0, 47.0, 67.0)
            );
        }

        let secondary_areas = backdrop_areas_in(&surface, &secondary_root);
        assert_eq!(secondary_areas.len(), 1);
        assert_eq!(
            (
                secondary_areas[0].left,
                secondary_areas[0].top,
                secondary_areas[0].right,
                secondary_areas[0].bottom
            ),
            (40.0, 50.0, 100.0, 90.0)
        );

        // Exiting animated reader removed from `mounter.views` stays tracked
        // via weak view identity until actually unparented from its root.
        surface.mounter.borrow().views.remove(2);
        assert_eq!(backdrop_areas_in(&surface, &surface.root).len(), 1);
        main_panel.unparent();
        assert!(backdrop_areas_in(&surface, &surface.root).is_empty());
    }

    /// Under a non-uniform scale (e.g. `scaleX(0.25)` + `blur(10)`), backdrop
    /// reader tracking expands in window space by `outset * length_scale(lin)`
    /// matching `decor::backdrop_filter_bounds`, rather than scaling the blur
    /// radius down in local space.
    #[test]
    fn backdrop_filter_tracks_window_space_blur_reach_under_non_uniform_scale() {
        let surface = surface();
        let panel = mount(&surface, 2, ShaderRole::Fill);
        {
            let mut s = panel.state_mut();
            s.frame = crate::geom::rect(100.0, 100.0, 40.0, 40.0);
            let mut transform = nsh_core::Transform::IDENTITY;
            transform.push(nsh_core::TransformKind::ScaleX, 0.25);
            s.style.transform = transform;
            s.style.effects = Some(Arc::new(nsh_core::Effects {
                backdrop_filters: vec![nsh_core::Filter::Blur(Points(10.0))],
                ..Default::default()
            }));
        }
        surface
            .backdrop_readers
            .borrow_mut()
            .push(panel.downgrade());
        let world = panel.to_root().expect("world");
        let (rx, ry, rw, rh) =
            crate::decor::backdrop_filter_bounds(&world, 40.0, 40.0, 30.0).expect("bounds");
        let areas = backdrop_areas(&surface);
        assert_eq!(areas.len(), 1);
        let a = areas[0];
        assert!((a.left - (rx - 1.0)).abs() < 1e-3);
        assert!((a.top - (ry - 1.0)).abs() < 1e-3);
        assert!((a.right - (rx + rw + 1.0)).abs() < 1e-3);
        assert!((a.bottom - (ry + rh + 1.0)).abs() < 1e-3);
        // Horizontal expansion must exceed the broken local-space `30 * 0.25 + 1 = 8.5` DIPs.
        let (bx, _, bw, _) = world.bounds(0.0, 0.0, 40.0, 40.0).expect("box");
        assert!(
            (bx - a.left) > 15.0 && (a.right - (bx + bw)) > 15.0,
            "horizontal blur reach must match window-space length_scale"
        );
    }

    #[test]
    fn scaled_and_rotated_shader_backdrop_reader_tracks_transformed_bounds() {
        let surface = surface();
        let panel = mount(&surface, 3, ShaderRole::Fill);
        {
            let mut s = panel.state_mut();
            s.frame = crate::geom::rect(10.0, 20.0, 100.0, 40.0);
            let mut transform = nsh_core::Transform::IDENTITY;
            transform.push(nsh_core::TransformKind::ScaleX, 0.25);
            s.style.transform = transform;
        }
        let world = panel.to_window().expect("world");
        let mapped = crate::compose::map_bounds(&world.to_3x2(), &rect_f(0.0, 0.0, 100.0, 40.0));
        let area = backdrop_area(&panel, 0.0).expect("area");
        // `scaleX(0.25)` renders and reads only the transformed 25pt strip
        // padded by 1 DIP in window space, not the old untransformed 100pt width.
        assert!(
            (area.left - (mapped.left - 1.0)).abs() < 1e-3,
            "{area:?} vs {mapped:?}"
        );
        assert!(
            (area.top - (mapped.top - 1.0)).abs() < 1e-3,
            "{area:?} vs {mapped:?}"
        );
        assert!(
            (area.right - (mapped.right + 1.0)).abs() < 1e-3,
            "{area:?} vs {mapped:?}"
        );
        assert!(
            (area.bottom - (mapped.bottom + 1.0)).abs() < 1e-3,
            "{area:?} vs {mapped:?}"
        );
        assert!(
            area.right < mapped.left + 50.0,
            "scaled-down reader must not expand damage to untransformed width: {area:?}"
        );

        // `scale(2.0)` + `rotate(45deg)` must cover the full rotated, scaled AABB.
        {
            let mut s = panel.state_mut();
            let mut transform = nsh_core::Transform::IDENTITY;
            transform.push(nsh_core::TransformKind::Scale, 2.0);
            transform.push(nsh_core::TransformKind::Rotate, 45.0);
            s.style.transform = transform;
        }
        let world = panel.to_window().expect("world");
        let mapped = crate::compose::map_bounds(&world.to_3x2(), &rect_f(0.0, 0.0, 100.0, 40.0));
        let area = backdrop_area(&panel, 0.0).expect("area");
        assert!(area.left <= mapped.left - 1.0 + 1e-3);
        assert!(area.top <= mapped.top - 1.0 + 1e-3);
        assert!(area.right >= mapped.right + 1.0 - 1e-3);
        assert!(area.bottom >= mapped.bottom + 1.0 - 1e-3);
    }

    #[test]
    fn app_window_shader_uses_its_own_windows_scale() {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.without_shader_renderer();
        let host_scale = surface.scale();
        let target_scale = if (host_scale - 2.0).abs() > 0.1 {
            2.0
        } else {
            1.5
        };
        let _ = crate::app_window::tests::open_test_window(surface, 7, None);
        crate::app_window::tests::set_test_scale(surface, 7, target_scale);
        let win7 = crate::app_window::root_view(surface, 7).expect("app window 7");

        let view = NshView::new(70, ViewKind::View);
        view.state_mut().frame = crate::geom::rect(0.0, 0.0, 80.0, 40.0);
        view.insert_before(&win7, None);
        set(surface, &view, Some(layer(ShaderRole::Fill)));
        resized(&view);

        let change = view
            .state_mut()
            .shader
            .as_mut()
            .expect("shader state")
            .view
            .update_size(size(Points(80.0), Points(40.0)), target_scale);

        // Moving window 7 to a monitor with a different DPI updates the shader
        // even when its DIP frame is unchanged and invalidates cached children.
        view.state_mut().shader.as_mut().unwrap().pictured = Some(42);
        let next_scale = if (target_scale - 1.5).abs() > 0.1 {
            1.5
        } else {
            1.25
        };
        crate::app_window::tests::set_test_scale(surface, 7, next_scale);
        scale_changed(&win7);
        let (pictured_after, change_after) = {
            let mut state = view.state_mut();
            let shader = state.shader.as_mut().expect("shader state");
            (
                shader.pictured,
                shader
                    .view
                    .update_size(size(Points(80.0), Points(40.0)), next_scale),
            )
        };

        crate::app_window::close_all(surface);
        // SAFETY: destroying the test app host window.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd());
        }

        assert_eq!(
            change,
            nsh_engine::shader::SizeChange::Unchanged,
            "shader in app window 7 must size at its own window's scale ({target_scale}), not host scale ({host_scale})"
        );
        assert_eq!(
            pictured_after, None,
            "scale change must invalidate cached child readback"
        );
        assert_eq!(change_after, nsh_engine::shader::SizeChange::Unchanged);
    }

    #[test]
    fn surface_resized_scale_change_updates_nested_shaders() {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.without_shader_renderer();
        let host_scale = surface.scale();
        // Start from a known DIP size so changing scale preserves the exact DIP frame.
        surface.resized(
            (
                (200.0 * host_scale).round() as u32,
                (120.0 * host_scale).round() as u32,
            ),
            host_scale,
        );

        let view = NshView::new(72, ViewKind::View);
        view.state_mut().frame = crate::geom::rect(0.0, 0.0, 80.0, 40.0);
        view.insert_before(&surface.root, None);
        set(surface, &view, Some(layer(ShaderRole::Fill)));
        resized(&view);
        view.state_mut().shader.as_mut().unwrap().pictured = Some(42);

        let new_scale: f32 = if (host_scale - 2.0).abs() > 0.1 {
            2.0
        } else {
            1.5
        };
        surface.resized(
            (
                (200.0 * new_scale).round() as u32,
                (120.0 * new_scale).round() as u32,
            ),
            new_scale,
        );

        let (pictured_after, change_after) = {
            let mut state = view.state_mut();
            let shader = state.shader.as_mut().expect("shader state");
            (
                shader.pictured,
                shader
                    .view
                    .update_size(size(Points(80.0), Points(40.0)), new_scale),
            )
        };

        // SAFETY: destroying the test app host window.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd());
        }

        assert_eq!(
            pictured_after, None,
            "main-window scale change must invalidate cached child readback"
        );
        assert_eq!(
            change_after,
            nsh_engine::shader::SizeChange::Unchanged,
            "Surface::resized scale change must resize nested shaders to {new_scale} even when DIP size is unchanged"
        );
    }

    #[test]
    fn app_window_shader_transition_and_frame_use_its_own_windows_scale() {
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
            eprintln!("shader: no GPU, skipped");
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

        let view = NshView::new(71, ViewKind::View);
        view.state_mut().frame = crate::geom::rect(0.0, 0.0, 80.0, 40.0);
        view.insert_before(&win7, None);
        set(surface, &view, Some(layer(ShaderRole::Transition)));

        start_transition(surface, &view, Duration::from_millis(250), false);
        let expected_w = (80.0 * target_scale).round() as u32;
        let expected_h = (40.0 * target_scale).round() as u32;
        let captured = {
            let state = view.state();
            let shader = state.shader.as_ref().expect("shader state");
            shader.start.as_ref().map(|(_, s)| (s.width, s.height))
        };

        // Stepping `frame()` must keep the shader sized at window 7's scale.
        let _ = frame(surface, &view);
        let frame_change = view
            .state_mut()
            .shader
            .as_mut()
            .expect("shader state")
            .view
            .update_size(size(Points(80.0), Points(40.0)), target_scale);

        crate::app_window::close_all(surface);
        // SAFETY: destroying the test app host window.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd());
        }

        assert_eq!(
            captured,
            Some((expected_w, expected_h)),
            "transition start capture must use window 7's scale ({target_scale}), not host scale ({host_scale})"
        );
        assert_eq!(
            frame_change,
            nsh_engine::shader::SizeChange::Unchanged,
            "shader::frame must keep sizing at window 7's scale ({target_scale})"
        );
    }

    #[test]
    fn unshared_shader_in_app_window_switches_to_readback_on_window_frame() {
        if crate::gfx::get().is_err() {
            return;
        }
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let hwnd9 = crate::app_window::tests::open_test_window(surface, 9, None);
        // SAFETY: show our test window without stealing focus.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                hwnd9,
                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE,
            );
        }
        let id: NodeId = 90;
        {
            let mut m = surface.mounter.borrow_mut();
            for item in [
                nsh_core::MountItem::Create {
                    id,
                    kind: ViewKind::View,
                },
                nsh_core::MountItem::Insert {
                    parent: 9,
                    child: id,
                    before: None,
                },
                nsh_core::MountItem::Frame {
                    id,
                    frame: crate::geom::rect(10.0, 10.0, 40.0, 30.0),
                },
            ] {
                m.apply(surface, &item);
            }
        }
        let view = surface.view(id).expect("mounted shader view");
        set(surface, &view, Some(layer(ShaderRole::Transition)));
        {
            let mut s = view.state_mut();
            let shader = s.shader.as_mut().expect("the view's shader state");
            let shown = shader.view.frame().serial;
            shader.start = Some((shown + 1, Pixels::default()));
            assert!(!shader.starting());
        }

        UNSHARED.with(|u| u.borrow_mut().push((Rc::downgrade(surface), id)));
        crate::app_window::tests::paint_test_window(surface, 9, (120, 80));

        let switched = view
            .state()
            .shader
            .as_ref()
            .is_some_and(ShaderState::starting);
        UNSHARED.with(|u| u.borrow_mut().clear());
        crate::app_window::close_all(surface);
        // SAFETY: destroying the test app host window.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd());
        }

        assert!(
            switched,
            "window_frame must reveal an unshared shader view into read-back without a resize"
        );
    }

    #[test]
    fn snapped_bitmap_rect_aligns_translations_and_skips_scaled_bitmaps() {
        let frame = size(Points(134.37), Points(18.0));
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let px = pixels_of(frame, 0.0, scale).expect("pixels");
            let t = Matrix3x2::translation(41.5, 101.5);
            let dst = snapped_bitmap_rect(t, frame, 0.0, scale, px).expect("snapped");
            for edge in [dst.left * scale, dst.top * scale] {
                assert!(
                    (edge - edge.round()).abs() < 1e-4,
                    "left and top land on whole device pixels at scale {scale}: {dst:?}"
                );
            }
            assert!(
                ((dst.right - dst.left) * scale - px.0 as f32).abs() < 1e-4,
                "width matches the bitmap's pixel width at scale {scale}: {dst:?}"
            );
            assert!(
                ((dst.bottom - dst.top) * scale - px.1 as f32).abs() < 1e-4,
                "height matches the bitmap's pixel height at scale {scale}: {dst:?}"
            );
        }
        // A bitmap of other pixel dimensions and a transformed view stay on
        // the linear path.
        let t = Matrix3x2::translation(10.0, 20.0);
        assert!(snapped_bitmap_rect(t, frame, 0.0, 1.5, (100, 13)).is_none());
        let scaled = Matrix3x2 {
            M11: 1.2,
            M12: 0.0,
            M21: 0.0,
            M22: 1.2,
            M31: 10.0,
            M32: 20.0,
        };
        let px = pixels_of(frame, 0.0, 1.5).expect("pixels");
        assert!(snapped_bitmap_rect(scaled, frame, 0.0, 1.5, px).is_none());
        // A fractional translation is snapped, not moved to the next pixel.
        let fractional = Matrix3x2::translation(10.3, 20.6);
        let dst = snapped_bitmap_rect(
            fractional,
            frame,
            0.0,
            2.0,
            pixels_of(frame, 0.0, 2.0).unwrap(),
        )
        .expect("snapped");
        assert!((dst.left * 2.0 - 21.0).abs() < 1e-3, "{dst:?}");
        assert!((dst.top * 2.0 - 41.0).abs() < 1e-3, "{dst:?}");
    }

    #[test]
    fn backdrop_capture_transforms_scaled_rotated_and_flipped_regions() {
        let map_pt = |m: &Matrix3x2, x: f32, y: f32| {
            (x * m.M11 + y * m.M21 + m.M31, x * m.M12 + y * m.M22 + m.M32)
        };
        let close =
            |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3;

        // Scale 2x around center (50, 30) at (100, 100), with overflow 10 at 1.5x HiDPI.
        let frame = size(Points(100.0), Points(60.0));
        let o = 10.0;
        let scale = 1.5;
        let px = pixels_of(frame, o, scale).expect("pixels");
        let world = Mat4::new()
            .translate(150.0, 130.0)
            .scale(2.0, 2.0)
            .translate(-50.0, -30.0);
        let t = world.to_3x2();
        let cap = backdrop_capture(t, frame, o, scale, px, (600, 400)).expect("capture");
        // Local (-10, -10) -> window (30, 50); local (110, 70) -> window (270, 210).
        let src = cap.source.expect("in window");
        assert_eq!(
            (src.left, src.top, src.right, src.bottom),
            (44, 74, 406, 316),
            "clamped window pixels with 1px filter pad"
        );
        // Corners of `[-o, w + o] × [-o, h + o]` round-trip through `t` then `to_local`.
        let (wx0, wy0) = map_pt(&t, -o, -o);
        let (wx1, wy1) = map_pt(&t, frame.width.0 + o, frame.height.0 + o);
        assert!(close(map_pt(&cap.to_local, wx0, wy0), (0.0, 0.0)));
        assert!(close(
            map_pt(&cap.to_local, wx1, wy1),
            (px.0 as f32 / scale, px.1 as f32 / scale),
        ));

        // Rotate 90 deg CW around center (50, 50) at (100, 100):
        // local (0, 0) lands at window (200, 100), so window (200, 100) maps to dst (0, 0).
        let sq = size(Points(100.0), Points(100.0));
        let sq_px = pixels_of(sq, 0.0, 1.0).expect("pixels");
        let rot = Mat4::new()
            .translate(150.0, 150.0)
            .rotate(90.0)
            .translate(-50.0, -50.0)
            .to_3x2();
        let cap = backdrop_capture(rot, sq, 0.0, 1.0, sq_px, (400, 400)).expect("capture");
        assert!(close(map_pt(&cap.to_local, 200.0, 100.0), (0.0, 0.0)));
        assert!(close(map_pt(&cap.to_local, 200.0, 200.0), (100.0, 0.0)));
        assert!(close(map_pt(&cap.to_local, 100.0, 100.0), (0.0, 100.0)));
        assert!(close(map_pt(&cap.to_local, 100.0, 200.0), (100.0, 100.0)));

        // Horizontal flip (`scaleX(-1)`) maps window right to local left.
        let flip = Mat4::new()
            .translate(50.0, 50.0)
            .scale(-1.0, 1.0)
            .translate(-50.0, -50.0)
            .to_3x2();
        let cap = backdrop_capture(flip, sq, 0.0, 1.0, sq_px, (400, 400)).expect("capture");
        assert!(close(map_pt(&cap.to_local, 100.0, 0.0), (0.0, 0.0)));
        assert!(close(map_pt(&cap.to_local, 0.0, 0.0), (100.0, 0.0)));

        // Completely outside the window returns `source: None` without failing.
        let off = Mat4::new()
            .translate(-500.0, -500.0)
            .scale(2.0, 2.0)
            .to_3x2();
        let cap = backdrop_capture(off, sq, 0.0, 1.0, sq_px, (200, 200)).expect("capture");
        assert!(cap.source.is_none());

        // Huge finite translation saturates cleanly without integer overflow.
        let huge = Mat4::new().translate(1e30, -1e30).scale(2.0, 2.0).to_3x2();
        let cap = backdrop_capture(huge, sq, 0.0, 1.0, sq_px, (200, 200)).expect("capture");
        assert!(cap.source.is_none());

        // Singular transform (`scaleX(0)`) returns `None`.
        let singular = Mat4::new().scale(0.0, 1.0).to_3x2();
        assert!(backdrop_capture(singular, sq, 0.0, 1.0, sq_px, (200, 200)).is_none());
    }

    /// Real Direct2D/WARP verification that `take_backdrop` resamples the
    /// transformed window region into the view's local UV space for scaled,
    /// rotated, flipped, ancestor-transformed, overflow, off-window, and HiDPI
    /// shader views.
    #[test]
    fn take_backdrop_resamples_scaled_rotated_flipped_and_hidpi_views() {
        let Ok(gfx) = crate::gfx::get() else {
            return;
        };
        let surface = Surface::new(Default::default());
        if !surface.wait_for_shader_renderer() {
            return;
        }
        let backdrop_shader =
            Shader::compile("fn shade(uv: vec2f) -> vec4f { return sample_backdrop(uv); }")
                .expect("valid shader");
        let make_layer = |o: f32| {
            let mut l = ShaderLayer::new(backdrop_shader.clone(), &[], &mut Vec::new());
            l.role = ShaderRole::Fill;
            Arc::new(l.with_overflow(Points(o)))
        };

        // Four-quadrant 240×240 DIP background:
        //   TL [0..120, 0..120]   = Red    (BGRA 0, 0, 255, 255)
        //   TR [120..240, 0..120] = Green  (BGRA 0, 255, 0, 255)
        //   BL [0..120, 120..240] = Blue   (BGRA 255, 0, 0, 255)
        //   BR [120..240,120..240]= Yellow (BGRA 0, 255, 255, 255)
        const RED: [u8; 4] = [0, 0, 255, 255];
        const GREEN: [u8; 4] = [0, 255, 0, 255];
        const BLUE: [u8; 4] = [255, 0, 0, 255];
        const YELLOW: [u8; 4] = [0, 255, 255, 255];
        const CLEAR: [u8; 4] = [0, 0, 0, 0];

        let quads = [
            (
                2u32,
                crate::geom::rect(0.0, 0.0, 120.0, 120.0),
                nsh_core::Color(0xff0000ff),
            ),
            (
                3u32,
                crate::geom::rect(120.0, 0.0, 120.0, 120.0),
                nsh_core::Color(0x00ff00ff),
            ),
            (
                4u32,
                crate::geom::rect(0.0, 120.0, 120.0, 120.0),
                nsh_core::Color(0x0000ffff),
            ),
            (
                5u32,
                crate::geom::rect(120.0, 120.0, 120.0, 120.0),
                nsh_core::Color(0xffff00ff),
            ),
        ];
        for (id, frame, color) in quads {
            let v = NshView::new(id, ViewKind::View);
            {
                let mut s = v.state_mut();
                s.frame = frame;
                s.style.background_color = color;
            }
            v.insert_before(&surface.root, None);
        }

        let parent = NshView::new(10, ViewKind::View);
        parent.state_mut().frame = crate::geom::rect(0.0, 0.0, 240.0, 240.0);
        parent.insert_before(&surface.root, None);

        let reader = NshView::new(11, ViewKind::View);
        reader.insert_before(&parent, None);

        let sample = |buf: &[u8], (w, h): (u32, u32), (u, v): (f32, f32)| -> [u8; 4] {
            let x = ((u * w as f32).floor() as u32).min(w - 1);
            let y = ((v * h as f32).floor() as u32).min(h - 1);
            let at = ((y * w + x) * 4) as usize;
            [buf[at], buf[at + 1], buf[at + 2], buf[at + 3]]
        };
        let assert_px = |got: [u8; 4], want: [u8; 4], label: &str| {
            assert!(
                got.iter()
                    .zip(want.iter())
                    .all(|(a, b)| a.abs_diff(*b) <= 2),
                "{label}: got BGRA {got:?}, expected {want:?}"
            );
        };

        for scale in [1.0f32, 1.5] {
            let win_px = (
                (240.0 * scale).round() as u32,
                (240.0 * scale).round() as u32,
            );
            surface.resized(win_px, scale);
            let target = crate::render::target_bitmap(&gfx.dc, win_px, scale).expect("target");

            let capture_case = |parent_t: nsh_core::Transform,
                                frame: nsh_core::Bounds<Points>,
                                reader_t: nsh_core::Transform,
                                o: f32|
             -> (Vec<u8>, (u32, u32)) {
                parent.state_mut().style.transform = parent_t;
                {
                    let mut s = reader.state_mut();
                    s.frame = frame;
                    s.style.transform = reader_t;
                }
                set(&surface, &reader, Some(make_layer(o)));
                set_capture();
                crate::render::draw_into_for_test(&surface, &gfx, &target, scale).expect("draw");
                let mut captured = take_capture();
                assert_eq!(captured.len(), 1, "reader captures once at scale {scale}");
                let px = pixels_of(frame.size, o, scale).expect("pixels");
                (captured.pop().unwrap(), px)
            };

            // 1. Scale up 2x: 60×60 centered at (120, 120) covers [60..180, 60..180].
            // Old code copied [60..120, 60..120] (all RED).
            let mut scale2 = nsh_core::Transform::IDENTITY;
            scale2.push(nsh_core::TransformKind::Scale, 2.0);
            let (buf, px) = capture_case(
                nsh_core::Transform::IDENTITY,
                crate::geom::rect(90.0, 90.0, 60.0, 60.0),
                scale2,
                0.0,
            );
            assert_px(sample(&buf, px, (0.25, 0.25)), RED, "scale(2) TL");
            assert_px(sample(&buf, px, (0.75, 0.25)), GREEN, "scale(2) TR");
            assert_px(sample(&buf, px, (0.25, 0.75)), BLUE, "scale(2) BL");
            assert_px(sample(&buf, px, (0.75, 0.75)), YELLOW, "scale(2) BR");

            // 2. Scale down 0.5x: 120×120 centered at (120, 120) covers [90..150, 90..150].
            let mut scale_half = nsh_core::Transform::IDENTITY;
            scale_half.push(nsh_core::TransformKind::Scale, 0.5);
            let (buf, px) = capture_case(
                nsh_core::Transform::IDENTITY,
                crate::geom::rect(60.0, 60.0, 120.0, 120.0),
                scale_half,
                0.0,
            );
            assert_px(sample(&buf, px, (0.25, 0.25)), RED, "scale(0.5) TL");
            assert_px(sample(&buf, px, (0.75, 0.25)), GREEN, "scale(0.5) TR");
            assert_px(sample(&buf, px, (0.25, 0.75)), BLUE, "scale(0.5) BL");
            assert_px(sample(&buf, px, (0.75, 0.75)), YELLOW, "scale(0.5) BR");

            // 3. Rotate 90 deg CW around (120, 120):
            // local TL -> window TR (GREEN), local TR -> window BR (YELLOW),
            // local BL -> window TL (RED),   local BR -> window BL (BLUE).
            let mut rot90 = nsh_core::Transform::IDENTITY;
            rot90.push(nsh_core::TransformKind::Rotate, 90.0);
            let (buf, px) = capture_case(
                nsh_core::Transform::IDENTITY,
                crate::geom::rect(80.0, 80.0, 80.0, 80.0),
                rot90,
                0.0,
            );
            assert_px(sample(&buf, px, (0.25, 0.25)), GREEN, "rotate(90) TL");
            assert_px(sample(&buf, px, (0.75, 0.25)), YELLOW, "rotate(90) TR");
            assert_px(sample(&buf, px, (0.25, 0.75)), RED, "rotate(90) BL");
            assert_px(sample(&buf, px, (0.75, 0.75)), BLUE, "rotate(90) BR");

            // 4. Rotate 45 deg CW around (120, 120):
            // local (0.35, 0.15) rotates into window TR (GREEN),
            // local (0.15, 0.35) stays in window TL (RED).
            let mut rot45 = nsh_core::Transform::IDENTITY;
            rot45.push(nsh_core::TransformKind::Rotate, 45.0);
            let (buf, px) = capture_case(
                nsh_core::Transform::IDENTITY,
                crate::geom::rect(80.0, 80.0, 80.0, 80.0),
                rot45,
                0.0,
            );
            assert_px(
                sample(&buf, px, (0.35, 0.15)),
                GREEN,
                "rotate(45) (0.35,0.15)",
            );
            assert_px(
                sample(&buf, px, (0.15, 0.35)),
                RED,
                "rotate(45) (0.15,0.35)",
            );
            assert_px(
                sample(&buf, px, (0.85, 0.65)),
                YELLOW,
                "rotate(45) (0.85,0.65)",
            );
            assert_px(
                sample(&buf, px, (0.65, 0.85)),
                BLUE,
                "rotate(45) (0.65,0.85)",
            );

            // 5. Horizontal flip (`scaleX(-1)`): local TL -> window TR (GREEN),
            // local TR -> window TL (RED).
            let mut flip_x = nsh_core::Transform::IDENTITY;
            flip_x.push(nsh_core::TransformKind::ScaleX, -1.0);
            let (buf, px) = capture_case(
                nsh_core::Transform::IDENTITY,
                crate::geom::rect(80.0, 80.0, 80.0, 80.0),
                flip_x,
                0.0,
            );
            assert_px(sample(&buf, px, (0.25, 0.25)), GREEN, "scaleX(-1) TL");
            assert_px(sample(&buf, px, (0.75, 0.25)), RED, "scaleX(-1) TR");
            assert_px(sample(&buf, px, (0.25, 0.75)), YELLOW, "scaleX(-1) BL");
            assert_px(sample(&buf, px, (0.75, 0.75)), BLUE, "scaleX(-1) BR");

            // 6. Non-uniform scale + non-zero overflow (10pt) + transformed ancestor.
            let mut ancestor_t = nsh_core::Transform::IDENTITY;
            ancestor_t.push(nsh_core::TransformKind::Rotate, 90.0);
            let mut non_uniform = nsh_core::Transform::IDENTITY;
            non_uniform.push(nsh_core::TransformKind::ScaleX, 0.5);
            non_uniform.push(nsh_core::TransformKind::ScaleY, 1.5);
            let (buf, px) = capture_case(
                ancestor_t,
                crate::geom::rect(80.0, 80.0, 80.0, 80.0),
                non_uniform,
                10.0,
            );
            // Local (-5, -5) in overflow margin is at picture p = (5/100, 5/100) = (0.05, 0.05),
            // which maps under scale + parent rotate(90) into window TR (GREEN).
            assert_px(
                sample(&buf, px, (0.05, 0.05)),
                GREEN,
                "ancestor+overflow TL",
            );
            assert_px(sample(&buf, px, (0.95, 0.95)), BLUE, "ancestor+overflow BR");

            // 7. Partially out-of-window scaled view: negative coords are transparent,
            // in-window coords capture RED.
            let (buf, px) = capture_case(
                nsh_core::Transform::IDENTITY,
                crate::geom::rect(0.0, 0.0, 60.0, 60.0),
                scale2,
                0.0,
            );
            // Frame (0,0,60,60) with scale(2) around center (30,30) covers [-30..90, -30..90].
            assert_px(
                sample(&buf, px, (0.1, 0.1)),
                CLEAR,
                "partial offscreen outside",
            );
            assert_px(
                sample(&buf, px, (0.8, 0.8)),
                RED,
                "partial offscreen inside",
            );

            // 8. Completely out-of-window scaled view captures all transparent.
            // Give the reader a child and opacity < 1 so `draw_view_inner` does
            // not cull it before `take_backdrop` exercises the empty-source path.
            let off_child = NshView::new(12, ViewKind::View);
            off_child.state_mut().frame = crate::geom::rect(0.0, 0.0, 10.0, 10.0);
            off_child.insert_before(&reader, None);
            reader.state_mut().style.opacity = 0.5;
            let (buf, px) = capture_case(
                nsh_core::Transform::IDENTITY,
                crate::geom::rect(-200.0, -200.0, 60.0, 60.0),
                scale2,
                0.0,
            );
            reader.state_mut().style.opacity = 1.0;
            off_child.unparent();
            assert_eq!(buf.len(), (px.0 * px.1 * 4) as usize);
            assert!(
                buf.iter().all(|&b| b == 0),
                "fully offscreen transformed backdrop must be transparent"
            );
        }
    }

    /// Real Direct2D/WARP verification that `take_backdrop` succeeds on a
    /// default opaque window back buffer (`D2D1_ALPHA_MODE_IGNORE`,
    /// `D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW`) for
    /// untransformed (pure-translation) shader views, transformed views, and
    /// same-size transitions between the two paths that reuse `Readback`.
    #[test]
    fn take_backdrop_reads_untransformed_and_transformed_views_on_opaque_target() {
        let Ok(gfx) = crate::gfx::get() else {
            return;
        };
        let surface = Surface::new(Default::default());
        if !surface.wait_for_shader_renderer() {
            return;
        }
        let backdrop_shader =
            Shader::compile("fn shade(uv: vec2f) -> vec4f { return sample_backdrop(uv); }")
                .expect("valid shader");
        let make_layer = |o: f32| {
            let mut l = ShaderLayer::new(backdrop_shader.clone(), &[], &mut Vec::new());
            l.role = ShaderRole::Fill;
            Arc::new(l.with_overflow(Points(o)))
        };

        const RED: [u8; 4] = [0, 0, 255, 255];
        const GREEN: [u8; 4] = [0, 255, 0, 255];
        const BLUE: [u8; 4] = [255, 0, 0, 255];
        const YELLOW: [u8; 4] = [0, 255, 255, 255];
        const CLEAR: [u8; 4] = [0, 0, 0, 0];

        let quads = [
            (
                2u32,
                crate::geom::rect(0.0, 0.0, 120.0, 120.0),
                nsh_core::Color(0xff0000ff),
            ),
            (
                3u32,
                crate::geom::rect(120.0, 0.0, 120.0, 120.0),
                nsh_core::Color(0x00ff00ff),
            ),
            (
                4u32,
                crate::geom::rect(0.0, 120.0, 120.0, 120.0),
                nsh_core::Color(0x0000ffff),
            ),
            (
                5u32,
                crate::geom::rect(120.0, 120.0, 120.0, 120.0),
                nsh_core::Color(0xffff00ff),
            ),
        ];
        for (id, frame, color) in quads {
            let v = NshView::new(id, ViewKind::View);
            {
                let mut s = v.state_mut();
                s.frame = frame;
                s.style.background_color = color;
            }
            v.insert_before(&surface.root, None);
        }

        let reader = NshView::new(11, ViewKind::View);
        reader.insert_before(&surface.root, None);

        let sample = |buf: &[u8], (w, h): (u32, u32), (u, v): (f32, f32)| -> [u8; 4] {
            let x = ((u * w as f32).floor() as u32).min(w - 1);
            let y = ((v * h as f32).floor() as u32).min(h - 1);
            let at = ((y * w + x) * 4) as usize;
            [buf[at], buf[at + 1], buf[at + 2], buf[at + 3]]
        };
        let assert_px = |got: [u8; 4], want: [u8; 4], label: &str| {
            assert!(
                got.iter()
                    .zip(want.iter())
                    .all(|(a, b)| a.abs_diff(*b) <= 2),
                "{label}: got BGRA {got:?}, expected {want:?}"
            );
        };

        for scale in [1.0f32, 1.5] {
            let win_px = (
                (240.0 * scale).round() as u32,
                (240.0 * scale).round() as u32,
            );
            surface.resized(win_px, scale);
            let props = crate::gfx::target_properties(scale, false);
            // SAFETY: COM call on the live context with valid opaque target properties.
            let target = unsafe {
                gfx.dc.CreateBitmap(
                    D2D_SIZE_U {
                        width: win_px.0,
                        height: win_px.1,
                    },
                    None,
                    0,
                    &props,
                )
            }
            .expect("opaque target");

            let capture_case = |frame: nsh_core::Bounds<Points>,
                                reader_t: nsh_core::Transform,
                                o: f32|
             -> (Vec<u8>, (u32, u32)) {
                {
                    let mut s = reader.state_mut();
                    s.frame = frame;
                    s.style.transform = reader_t;
                }
                set(&surface, &reader, Some(make_layer(o)));
                set_capture();
                crate::render::draw_into_for_test(&surface, &gfx, &target, scale).expect("draw");
                let mut captured = take_capture();
                assert_eq!(
                    captured.len(),
                    1,
                    "opaque target backdrop captures once at scale {scale}"
                );
                let px = pixels_of(frame.size, o, scale).expect("pixels");
                (captured.pop().unwrap(), px)
            };

            // 1. Untransformed (pure translation) reads directly from the opaque
            //    `D2D1_ALPHA_MODE_IGNORE` target and produces opaque BGRA pixels.
            let (buf, px) = capture_case(
                crate::geom::rect(80.0, 80.0, 80.0, 80.0),
                nsh_core::Transform::IDENTITY,
                0.0,
            );
            assert_px(sample(&buf, px, (0.25, 0.25)), RED, "opaque identity TL");
            assert_px(sample(&buf, px, (0.75, 0.25)), GREEN, "opaque identity TR");
            assert_px(sample(&buf, px, (0.25, 0.75)), BLUE, "opaque identity BL");
            assert_px(sample(&buf, px, (0.75, 0.75)), YELLOW, "opaque identity BR");

            // 2. Transformed (rotate 90 deg CW) at the exact same pixel size
            //    switches `backdrop.readback` to its premultiplied resample target.
            let mut rot90 = nsh_core::Transform::IDENTITY;
            rot90.push(nsh_core::TransformKind::Rotate, 90.0);
            let (buf, px) = capture_case(crate::geom::rect(80.0, 80.0, 80.0, 80.0), rot90, 0.0);
            assert_px(sample(&buf, px, (0.25, 0.25)), GREEN, "opaque rot90 TL");
            assert_px(sample(&buf, px, (0.75, 0.25)), YELLOW, "opaque rot90 TR");
            assert_px(sample(&buf, px, (0.25, 0.75)), RED, "opaque rot90 BL");
            assert_px(sample(&buf, px, (0.75, 0.75)), BLUE, "opaque rot90 BR");

            // 3. Returning to untransformed at the exact same pixel size switches
            //    `backdrop.readback` back from premultiplied to `IGNORE`.
            let (buf, px) = capture_case(
                crate::geom::rect(80.0, 80.0, 80.0, 80.0),
                nsh_core::Transform::IDENTITY,
                0.0,
            );
            assert_px(
                sample(&buf, px, (0.25, 0.25)),
                RED,
                "opaque identity reuse TL",
            );
            assert_px(
                sample(&buf, px, (0.75, 0.25)),
                GREEN,
                "opaque identity reuse TR",
            );
            assert_px(
                sample(&buf, px, (0.25, 0.75)),
                BLUE,
                "opaque identity reuse BL",
            );
            assert_px(
                sample(&buf, px, (0.75, 0.75)),
                YELLOW,
                "opaque identity reuse BR",
            );

            // 4. Scaled view on the same opaque target.
            let mut scale2 = nsh_core::Transform::IDENTITY;
            scale2.push(nsh_core::TransformKind::Scale, 2.0);
            let (buf, px) = capture_case(crate::geom::rect(90.0, 90.0, 60.0, 60.0), scale2, 0.0);
            assert_px(sample(&buf, px, (0.25, 0.25)), RED, "opaque scale(2) TL");
            assert_px(sample(&buf, px, (0.75, 0.25)), GREEN, "opaque scale(2) TR");
            assert_px(sample(&buf, px, (0.25, 0.75)), BLUE, "opaque scale(2) BL");
            assert_px(sample(&buf, px, (0.75, 0.75)), YELLOW, "opaque scale(2) BR");

            // 5. Partially off-window untransformed view keeps out-of-window
            //    pixels transparent and in-window pixels opaque.
            let (buf, px) = capture_case(
                crate::geom::rect(-20.0, -20.0, 80.0, 80.0),
                nsh_core::Transform::IDENTITY,
                0.0,
            );
            assert_px(
                sample(&buf, px, (0.1, 0.1)),
                CLEAR,
                "opaque partial offscreen outside",
            );
            assert_px(
                sample(&buf, px, (0.75, 0.75)),
                RED,
                "opaque partial offscreen inside",
            );
        }
    }

    #[test]
    fn picture_due_waits_for_still_and_compiling_shaders_only() {
        let surface = Surface::new(Default::default());
        if !surface.wait_for_shader_renderer() {
            eprintln!("shader: no GPU, skipped");
            return;
        }
        surface.resized((80, 60), 1.0);
        let static_wgsl = "fn shade(uv: vec2f) -> vec4f { return vec4f(uv.x, uv.y, 0.0, 1.0); }";
        let animated_wgsl =
            "fn shade(uv: vec2f) -> vec4f { return vec4f(abs(sin(nsh.time)), uv.y, 0.0, 1.0); }";
        let mount = |id: NodeId, src: &str| {
            let shader = Shader::compile(src).expect("shader compiles");
            let layer = Arc::new(ShaderLayer::new(shader, &[], &mut Vec::new()));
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
                        frame: crate::geom::rect(0.0, 0.0, 40.0, 40.0),
                    },
                    MountItem::Shader {
                        id,
                        layer: Some(layer),
                    },
                ],
            );
        };

        // 1. A non-animating shader waits until its first picture lands.
        mount(2, static_wgsl);
        assert!(
            picture_due(&surface, &surface.root),
            "still shader must mark picture_due before its first frame"
        );
        assert!(surface.animating());
        let start = std::time::Instant::now();
        let mut t = 1.0;
        while picture_due(&surface, &surface.root)
            && start.elapsed() < std::time::Duration::from_secs(10)
        {
            surface.step_frame_clients_at(t);
            t += 1.0 / 60.0;
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            !picture_due(&surface, &surface.root),
            "still shader clears picture_due once rendered"
        );
        assert!(!surface.animating());

        // 2. An animated shader stops marking picture_due once its pipeline is compiled.
        mount(3, animated_wgsl);
        let start = std::time::Instant::now();
        // First step starts pipeline compilation (`compiling` is set by `render`).
        surface.step_frame_clients_at(t);
        t += 1.0 / 60.0;
        while surface
            .view(3)
            .and_then(|v| v.state().shader.as_ref().map(|s| s.view.compiling()))
            .unwrap_or(false)
            && start.elapsed() < std::time::Duration::from_secs(10)
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
            surface.step_frame_clients_at(t);
            t += 1.0 / 60.0;
        }
        let animated = surface.view(3).expect("animated shader view");
        assert!(
            animated
                .state()
                .shader
                .as_ref()
                .is_some_and(|s| s.view.animates() && s.view.wants_frame() && !s.view.compiling()),
            "animated shader should remain live and compiled"
        );
        assert!(
            !picture_due(&surface, &surface.root),
            "compiled endless animated shader must not hold picture_due"
        );
        assert!(!surface.animating());

        surface.stop();
    }
}
