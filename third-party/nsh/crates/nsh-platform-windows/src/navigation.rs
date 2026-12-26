//! Navigation stacks, screens, modals.
//!
//! A stack's screens are its child views; only the top one shows (and the
//! one below it while a transition runs): the others are
//! [`ViewState::concealed`](crate::view::ViewState::concealed), so they are
//! neither drawn nor hit. Changes of the app's screens are reconciled at
//! the end of each batch, once every item is applied: a new top screen
//! shows at once, or with its `animation`: a `"slide"` comes in from the
//! right over the previous one (which moves left a bit and dims), and a top
//! screen the app removes slides out as the image it last showed. That image is
//! recorded into a Direct2D command list ([`record`]) when the batch first
//! tears something of the screen down ([`removing`]), before its views are
//! detached.
//!
//! NSH draws no header: a screen's `header` (the app's view,
//! [`ScreenConfig::header_view`]) is a child of the screen whose frame the
//! core sets at its top (as wide as the screen, as tall as it lays out),
//! with the content laid out below it; it is kept above the content. The
//! other header items (the native header's slots on iOS and Android) stay
//! concealed. Under the app's content each screen has an opaque backdrop in
//! the window's color, so a screen sliding over another hides it; a page
//! with `contentBackground={false}` has none (its backdrop is laid out empty), and
//! what is under the stack shows through it.
//!
//! Going back (Escape, Alt+Left, the Browser Back key, the mouse's back
//! button; Escape in a focused text field only leaves it, unless it is in
//! the newest modal, which then goes back as below) sends
//! `onBackPress` (`BackRequest`) to the top screen when the app listens,
//! then pops natively unless its `popOnBack` is false, then sends
//! `onDismiss`, which removes the route in JS; until the app removes the
//! screen it is `popped` and ignored. The answer comes from props mounted
//! beforehand, never from JS. The newest modal comes first: a stack inside
//! it pops, else it gets `onRequestClose` (reason `"cancel"`; with
//! `closeOnEscape` it also closes natively, and gets `onDismiss` right
//! after).
//!
//! Modals are children of the surface's root, kept above the app's views,
//! at the size of the surface: transparent layers with no look of their own
//! (the runtime renders the app's popup and backdrop in them; the
//! presentation is ignored). They slide up or fade in, then get `onShow`;
//! when the app removes one it leaves as an image of its last frame, then
//! gets `onDismiss`.
//!
//! Transitions run on the surface's frame clock ([`Surface::on_frame`])
//! and only move views (`shift`, `fade`): nothing is laid out again while
//! they run.

use std::{cell::Cell, rc::Rc, time::Duration};

use nsh_core::{
    Bounds, Color, EdgeInsets, EventKind, EventPayload, ModalAnimation, ModalConfig, NodeId,
    PayloadValue, Points, ROOT_ID, ScreenConfig, Size, ViewKind,
    navigation::{
        Back, Reported, Stack, Tick, Transitions, back_target, dim, innermost, insets_payload,
        modal_in_offset, modal_motion, modal_out_offset, pop_offsets, push_offsets, screen_motion,
        transition_payload,
    },
};
use rustc_hash::FxHashMap;
use windows::Win32::Graphics::{
    Direct2D::{
        Common::{
            D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COMPOSITE_MODE_SOURCE_OVER,
            D2D1_PIXEL_FORMAT,
        },
        D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_INTERPOLATION_MODE_LINEAR,
        D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, ID2D1Bitmap1, ID2D1CommandList,
    },
    Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
};
use windows_numerics::{Matrix3x2, Vector2};

use crate::{
    geom::{Mat4, rect},
    input::{KeyEvent, Modifiers},
    render::{DrawCx, rect_f},
    surface::{Next, Surface},
    view::{Hosted, NshView},
};

/// The node id of the views navigation makes itself (backgrounds, images
/// of leaving screens): never one of the app's (JS ids are even and small,
/// the core's odd and small) and never in the mounter.
const LAYER_ID: NodeId = NodeId::MAX;

const VK_ESCAPE: u16 = 0x1B;
const VK_LEFT: u16 = 0x25;
const VK_BROWSER_BACK: u16 = 0xA6;

/// Windows 11's window color, under a screen's content, so a screen
/// moving over another hides it: the system's, as the other desktops draw
/// theirs there, rather than the color the app's window clears to
/// ([`crate::system::window_background`], the default theme's).
fn window_color(dark: bool) -> Color {
    if dark {
        Color::rgba(32, 32, 32, 255)
    } else {
        Color::rgba(255, 255, 255, 255)
    }
}

/// `color` with its alpha scaled by `f`.
fn with_alpha(color: Color, f: f32) -> Color {
    let (r, g, b, a) = color.to_f64();
    let c = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color::rgba(c(r), c(g), c(b), c(a * f64::from(f)))
}

/// A view navigation makes itself (see [`LAYER_ID`]).
fn layer_view() -> NshView {
    NshView::new(LAYER_ID, ViewKind::View)
}

fn set_frame(view: &NshView, frame: Bounds<Points>) {
    let changed = std::mem::replace(&mut view.state_mut().frame, frame) != frame;
    if changed {
        view.moved();
    }
}

/// Tells the page a [`Motion::Push`] or [`Motion::Pop`] moves that its
/// transition started or ended (`kind`), when it listens.
fn page_event(surface: &Surface, motion: &Motion, kind: EventKind) {
    let (page, closing) = match motion {
        Motion::Push { entering, .. } => (entering, false),
        Motion::Pop {
            leaving: Leaving::View(v),
            ..
        } => (v, true),
        _ => return,
    };
    if page.state().events.contains(kind) {
        surface.event(page.id(), kind, transition_payload(closing));
    }
}

/// A page that came or went at once: its transition starts and ends
/// together.
fn page_events_at_once(surface: &Surface, page: &NshView, closing: bool) {
    for kind in [EventKind::TransitionStart, EventKind::TransitionEnd] {
        if page.state().events.contains(kind) {
            surface.event(page.id(), kind, transition_payload(closing));
        }
    }
}

fn set_shift(view: &NshView, shift: (f32, f32)) {
    let changed = std::mem::replace(&mut view.state_mut().shift, shift) != shift;
    if changed {
        view.moved();
    }
}

fn set_fade(view: &NshView, fade: f32) {
    let changed = std::mem::replace(&mut view.state_mut().fade, fade) != fade;
    if changed {
        view.changed();
    }
}

/// True when `ancestor` is `view` or one of its ancestors.
fn is_ancestor(ancestor: &NshView, view: &NshView) -> bool {
    let mut v = Some(view.clone());
    while let Some(current) = v {
        if &current == ancestor {
            return true;
        }
        v = current.parent_view();
    }
    false
}

/// True when `view` is drawn: in a surface, and neither it nor an
/// ancestor is concealed or hidden.
fn is_shown(view: &NshView) -> bool {
    let mut v = view.clone();
    loop {
        {
            let s = v.state();
            if s.concealed || s.style.hidden {
                return false;
            }
        }
        match v.parent_view() {
            Some(p) => v = p,
            None => return v.attached(),
        }
    }
}

/// Takes the keyboard focus away from a field (or a custom view, which
/// reports its blur) inside `view` before it is concealed or removed:
/// typing must not go to a view nobody sees.
fn drop_focus(surface: &Surface, view: &NshView) {
    if let Some(field) = crate::text_input::focused(surface)
        && is_ancestor(view, &field)
    {
        crate::text_input::blur(&field);
    }
    crate::keyboard::blur_within(surface, view);
}

/// Conceals `view` (or shows it again).
fn set_concealed(surface: &Surface, view: &NshView, concealed: bool) {
    if view.state().concealed == concealed {
        return;
    }
    if concealed {
        drop_focus(surface, view);
    }
    view.state_mut().concealed = concealed;
    view.changed();
}

/// Moves `tail` to the end of `parent`'s children (drawn last), unless it
/// is there already.
fn keep_last(parent: &NshView, tail: &[NshView]) {
    let in_place =
        parent.with_children(|c| c.len() >= tail.len() && c[c.len() - tail.len()..] == *tail);
    if !in_place {
        for v in tail {
            v.insert_before(parent, None);
        }
    }
}

fn reduce_motion(surface: &Surface) -> bool {
    surface.environment.get().reduce_motion
}

/// The surface's safe-area insets.
fn safe_area(surface: &Surface) -> EdgeInsets {
    let safe = surface.environment.get().safe_area;
    EdgeInsets {
        top: safe.top,
        right: safe.right,
        bottom: safe.bottom,
        left: safe.left,
    }
}

/// Reports root `id`'s size and insets when they changed.
fn report(
    surface: &Surface,
    id: NodeId,
    last: &mut Reported,
    size: Size<Points>,
    insets: EdgeInsets,
) {
    let Some(insets_changed) = last.update(size, insets) else {
        return;
    };
    surface.control(|c| c.set_root_size(id, size, insets));
    if insets_changed {
        surface.event(id, EventKind::Insets, insets_payload(insets));
    }
}

/// Escape, Alt+Left and the Browser Back key go back (no other modifier
/// held).
fn is_back_key(vk: u16, m: Modifiers) -> bool {
    let others = m.shift || m.ctrl || m.meta;
    match vk {
        VK_ESCAPE | VK_BROWSER_BACK => !others && !m.alt,
        VK_LEFT => m.alt && !others,
        _ => false,
    }
}

/// Draws `view`'s subtree, as it shows now at its origin, into a command
/// list: the image a screen or modal leaves as once the app tore its views
/// down. Also rasterizes it into a bitmap at the window's scale, which is
/// what [`Picture`] draws: replaying a command list's glyph runs is not
/// always the live text (at 125%, 14pt glyphs came back thinner and up to
/// 2 px shorter, #6138). `rasterize: false` keeps only the command list
/// (for a shader, which reads it).
fn record(surface: &Surface, view: &NshView, rasterize: bool) -> Option<Picture> {
    let gfx = crate::gfx::get().ok()?;
    let (hwnd, scale) = crate::app_window::window_showing(surface, view);
    let dark = crate::system::dark(surface);
    let params = crate::text::rendering_params(hwnd, scale);
    let dc = &gfx.dc;
    // Draws the subtree on `dc`'s current target, under `transform`.
    let draw = |transform: &Matrix3x2, clear: bool| -> bool {
        // SAFETY: COM calls on the live context, between `BeginDraw` and
        // `EndDraw` (below).
        unsafe {
            dc.SetDpi(96.0 * scale, 96.0 * scale);
            dc.SetTextRenderingParams(params.as_ref());
            dc.BeginDraw();
            if clear {
                dc.Clear(None);
            }
            dc.SetTransform(transform);
        }
        let drawn = match DrawCx::new(&gfx, scale, dark, surface.now()) {
            Ok(mut cx) => {
                cx.offscreen = true;
                // As it shows when settled: a transition's fade is not
                // part of it.
                let fade = std::mem::replace(&mut view.state_mut().fade, 1.0);
                crate::render::draw_view(&mut cx, view, Mat4::new(), Mat4::new());
                view.state_mut().fade = fade;
                true
            }
            Err(_) => false,
        };
        // SAFETY: closes the `BeginDraw` above.
        let ended = unsafe { dc.EndDraw(None, None) };
        drawn && ended.is_ok()
    };
    // SAFETY: COM calls on the live context, outside any other drawing (a
    // batch is applied between frames); the previous target is restored.
    unsafe {
        let list: ID2D1CommandList = dc.CreateCommandList().ok()?;
        let previous = dc.GetTarget().ok();
        dc.SetTarget(&list);
        let drawn = draw(&Matrix3x2::identity(), false);
        dc.SetTarget(None);
        let closed = drawn && list.Close().is_ok();
        let raster = if closed && rasterize {
            raster(&gfx, &list, scale, &draw)
        } else {
            None
        };
        dc.SetTarget(previous.as_ref());
        closed.then(|| Picture {
            list,
            raster,
            generation: crate::gfx::generation(),
        })
    }
}

/// The largest raster of a recorded subtree, in bytes (larger ones draw
/// the command list).
const RASTER_BUDGET: u64 = 64 << 20;

/// Draws the subtree `list` recorded straight into a bitmap covering its
/// bounds in whole device pixels, and returns it with its origin (in
/// points) and recording scale. `None` when it is empty or over
/// [`RASTER_BUDGET`].
///
/// # Safety
///
/// Called outside any other drawing on the live context; leaves its target
/// set to the bitmap.
unsafe fn raster(
    gfx: &crate::gfx::Gfx,
    list: &ID2D1CommandList,
    scale: f32,
    draw: &dyn Fn(&Matrix3x2, bool) -> bool,
) -> Option<Raster> {
    let dc = &gfx.dc;
    // SAFETY: as the caller's; a closed command list of this device.
    unsafe {
        dc.SetDpi(96.0 * scale, 96.0 * scale);
        dc.SetTransform(&Matrix3x2::identity());
        let bounds = dc.GetImageLocalBounds(list).ok()?;
        let x0 = (bounds.left * scale).floor();
        let y0 = (bounds.top * scale).floor();
        let x1 = (bounds.right * scale).ceil();
        let y1 = (bounds.bottom * scale).ceil();
        if !(x1 > x0 && y1 > y0) || !(x0.is_finite() && y0.is_finite()) {
            return None;
        }
        let (w, h) = ((x1 - x0) as u32, (y1 - y0) as u32);
        if u64::from(w) * u64::from(h) * 4 > RASTER_BUDGET {
            return None;
        }
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0 * scale,
            dpiY: 96.0 * scale,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let bitmap = dc
            .CreateBitmap(
                D2D_SIZE_U {
                    width: w,
                    height: h,
                },
                None,
                0,
                &props,
            )
            .ok()?;
        dc.SetTarget(&bitmap);
        let origin = Vector2 {
            X: x0 / scale,
            Y: y0 / scale,
        };
        let shift = Matrix3x2::translation(-origin.X, -origin.Y);
        draw(&shift, true).then_some(Raster {
            bitmap,
            origin,
            scale,
        })
    }
}

/// A recorded subtree rasterized at the window's scale, and where its
/// pixels sit in the item's coordinates.
struct Raster {
    bitmap: ID2D1Bitmap1,
    origin: Vector2,
    scale: f32,
}

/// A recorded image of a view's subtree, drawn at the item's origin.
struct Picture {
    list: ID2D1CommandList,
    /// The subtree rasterized at the window's scale and its origin, drawn
    /// in place of `list` when the context draws it on whole pixels at that
    /// scale.
    raster: Option<Raster>,
    /// The device generation it was recorded in (its resources die with
    /// the device).
    generation: u64,
}

impl Hosted for Picture {
    fn draw(&self, cx: &mut DrawCx<'_>, _size: (f32, f32)) {
        if self.generation != crate::gfx::generation() {
            return;
        }
        // SAFETY: COM calls between BeginDraw and EndDraw, with a closed
        // command list and a bitmap of the same device; the transform is
        // restored.
        unsafe {
            let mut t = Matrix3x2::default();
            cx.dc.GetTransform(&mut t);
            // Only a translation at the recorded scale keeps the raster's
            // pixels on the target's (the translation snapped to whole
            // pixels); anything else replays the drawing.
            let plain = (t.M11 - 1.0).abs() < 1e-4
                && (t.M22 - 1.0).abs() < 1e-4
                && t.M12.abs() < 1e-4
                && t.M21.abs() < 1e-4;
            match &self.raster {
                Some(raster) if plain && (raster.scale - cx.scale).abs() < 1e-4 => {
                    let s = cx.scale;
                    let snapped = Matrix3x2 {
                        M31: ((t.M31 + raster.origin.X) * s).round() / s,
                        M32: ((t.M32 + raster.origin.Y) * s).round() / s,
                        ..t
                    };
                    cx.dc.SetTransform(&snapped);
                    cx.dc.DrawImage(
                        &raster.bitmap,
                        None,
                        None,
                        D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                        D2D1_COMPOSITE_MODE_SOURCE_OVER,
                    );
                    cx.dc.SetTransform(&t);
                }
                _ => cx.dc.DrawImage(
                    &self.list,
                    None,
                    None,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    D2D1_COMPOSITE_MODE_SOURCE_OVER,
                ),
            }
        }
    }

    fn hit(&self, _x: f32, _y: f32, _size: (f32, f32)) -> bool {
        false
    }
}

/// The dimming of the screen under a pushed one: a plain fill.
struct Fill {
    color: Cell<Color>,
}

impl Fill {
    fn set_color(&self, color: Color, owner: &NshView) {
        if self.color.replace(color) != color {
            owner.changed();
        }
    }
}

impl Hosted for Fill {
    fn draw(&self, cx: &mut DrawCx<'_>, size: (f32, f32)) {
        let color = self.color.get();
        if color.is_transparent() {
            return;
        }
        // SAFETY: a COM call between BeginDraw and EndDraw.
        unsafe {
            cx.dc
                .FillRectangle(&rect_f(0.0, 0.0, size.0, size.1), cx.solid(color))
        };
    }

    fn hit(&self, _x: f32, _y: f32, _size: (f32, f32)) -> bool {
        false
    }
}

/// A screen's backdrop: the window's color in the appearance drawn.
struct Backdrop;

impl Hosted for Backdrop {
    fn draw(&self, cx: &mut DrawCx<'_>, size: (f32, f32)) {
        let color = window_color(cx.dark);
        // SAFETY: a COM call between BeginDraw and EndDraw.
        unsafe {
            cx.dc
                .FillRectangle(&rect_f(0.0, 0.0, size.0, size.1), cx.solid(color))
        };
    }

    // The pointer goes on to the screen, as over a plain view.
    fn hit(&self, _x: f32, _y: f32, _size: (f32, f32)) -> bool {
        false
    }
}

/// One screen.
struct ScreenNav {
    view: NshView,
    config: ScreenConfig,
    /// Its opaque background, under the app's content (its first child),
    /// hosting a [`Backdrop`].
    backdrop: NshView,
    backdrop_item: Rc<dyn Hosted>,
    /// The header items the app inserted (only the `header` one shows).
    items: Vec<NshView>,
    /// The size and insets last reported.
    reported: Reported,
}

impl ScreenNav {
    fn new(view: &NshView) -> Self {
        let backdrop = layer_view();
        let first = view.with_children(|c| c.first().cloned());
        backdrop.insert_before(view, first.as_ref());
        ScreenNav {
            view: view.clone(),
            config: ScreenConfig::default(),
            backdrop,
            backdrop_item: Rc::new(Backdrop),
            items: Vec::new(),
            reported: Reported::default(),
        }
    }

    /// Reports the screen's size (its stack's) and insets: the window's
    /// safe area, but the top's when its `header` covers it.
    fn report(&mut self, surface: &Surface, stack: &NshView) {
        let f = stack.state().frame;
        let mut insets = safe_area(surface);
        if self.config.header_view.is_some() {
            insets.top = Points::ZERO;
        }
        let id = self.view.id();
        let size = f.size;
        report(surface, id, &mut self.reported, size, insets);
    }

    /// Places the background, and shows the `header` item (where the core
    /// put it) and only that one.
    fn layout(&mut self, surface: &Surface) {
        let ((w, h), opaque) = {
            let st = self.view.state();
            (
                (st.frame.size.width.0, st.frame.size.height.0),
                st.background().0 & 0xff == 0xff,
            )
        };
        // `contentBackground={false}`: none, so what is under the stack shows through.
        // An opaque background on the screen itself hides screens below it without
        // covering the screen's own background or borders.
        let (w, h) = if self.config.content_background && !opaque {
            (w, h)
        } else {
            (0.0, 0.0)
        };
        let frame = rect(0.0, 0.0, w, h);
        // Hosted once, then again only when the size changes (hosting
        // redraws).
        let hosted = !self.backdrop.state().natives.is_empty();
        if !hosted || self.backdrop.state().frame != frame {
            set_frame(&self.backdrop, frame);
            self.backdrop.set_native(&self.backdrop_item, frame);
        }
        for item in &self.items {
            let shown = Some(item.id()) == self.config.header_view;
            set_concealed(surface, item, !shown);
        }
    }

    /// Keeps the `header` over the app's content (which the app may insert
    /// after it), and the background under it.
    fn raise_header(&self) {
        let first = self.view.with_children(|c| c.first().cloned());
        if first.as_ref() != Some(&self.backdrop) {
            self.backdrop.insert_before(&self.view, first.as_ref());
        }
        let header = self
            .items
            .iter()
            .find(|v| Some(v.id()) == self.config.header_view);
        if let Some(header) = header {
            keep_last(&self.view, std::slice::from_ref(header));
        }
    }
}

/// One stack.
struct StackNav {
    view: NshView,
    /// Its screens as shown, and those the user popped.
    screens: Stack,
}

/// One modal (kept while its node lives: the app may show it again).
#[derive(Default)]
struct ModalNav {
    config: ModalConfig,
    /// Its view while it is presented.
    view: Option<NshView>,
    /// The user closed it natively (`closeOnEscape`) and it was reported:
    /// the app's removal only forgets it.
    closed: bool,
    reported: Reported,
    /// The field that had the keyboard focus when it was presented: it
    /// gets it back when the modal closes, as a desktop dialog gives it
    /// back.
    restore: Option<NshView>,
    /// A custom view of the window with the keyboard focus when it was
    /// presented: it gets it back when the modal closes, if it is still a
    /// shown, enabled stop of that window.
    restore_focus: Option<NshView>,
    /// The root view of the window of the app's own it is presented in
    /// (`ModalConfig::window`); `None`: the main window's.
    host: Option<NshView>,
}

/// The root view modal `config` is presented in: the window of the app's
/// own it names, else the main window's.
fn modal_host(surface: &Surface, config: &ModalConfig) -> Option<NshView> {
    (config.window != ROOT_ID)
        .then(|| crate::app_window::root_view(surface, config.window))
        .flatten()
}

/// The screen under the moving one darkening (a fill it hosts while the
/// transition runs).
struct Dim {
    view: NshView,
    fill: Rc<Fill>,
    item: Rc<dyn Hosted>,
}

impl Dim {
    fn new(view: &NshView) -> Dim {
        let fill = Rc::new(Fill {
            color: Cell::new(Color::TRANSPARENT),
        });
        let item: Rc<dyn Hosted> = fill.clone();
        let f = view.state().frame;
        view.set_native(&item, rect(0.0, 0.0, f.size.width.0, f.size.height.0));
        Dim {
            view: view.clone(),
            fill,
            item,
        }
    }

    /// Dims at `amount` (0 to 1).
    fn set(&self, amount: f32) {
        self.fill
            .set_color(with_alpha(Color::BLACK, dim(amount)), &self.view);
    }

    fn remove(&self) {
        self.view.remove_native(&self.item);
    }
}

/// What leaves the screen during a pop.
enum Leaving {
    /// The screen itself (popped by the user).
    View(NshView),
    /// A layer view (on top of the stack) with the image of a screen the
    /// app removed.
    Image(NshView),
}

enum Motion {
    Push {
        stack: NshView,
        entering: NshView,
        below: Option<NshView>,
        dim: Option<Dim>,
        fade: bool,
        shader: Option<NavRun>,
    },
    Pop {
        stack: NshView,
        leaving: Leaving,
        below: Option<NshView>,
        dim: Option<Dim>,
        fade: bool,
        /// The screen the user popped: concealed and reported at the end.
        popped: Option<NodeId>,
        shader: Option<NavRun>,
    },
    ModalIn {
        view: NshView,
        fade: bool,
        shader: Option<NavRun>,
    },
    ModalOut {
        /// The modal to report `onDismiss` for at the end (`None`: it was
        /// reported when the user closed it).
        dismiss: Option<NodeId>,
        /// A layer view on top of the root with the modal's last image, at
        /// the modal's frame.
        layer: NshView,
        fade: bool,
        shader: Option<NavRun>,
    },
}

/// A page's or a dialog's transition through a shader that runs: a layer
/// view over the stack (the root for a dialog) hosting a
/// [`crate::shader::NavItem`], whose shader runs on its own clock while
/// the views stand where they end under it.
struct NavRun {
    layer: NshView,
    duration: Duration,
}

impl NavRun {
    /// The item draws its next frame (its shader runs on its own clock).
    fn tick(&self) {
        self.layer.redraw();
    }
}

impl Drop for NavRun {
    fn drop(&mut self) {
        self.layer.unparent();
    }
}

impl Motion {
    /// A dialog's coming or going drawn through its shader.
    fn modal_through_shader(&self) -> bool {
        matches!(self, Motion::ModalIn { .. } | Motion::ModalOut { .. }) && self.overlay().is_some()
    }

    fn overlay(&self) -> Option<&NavRun> {
        match self {
            Motion::Push { shader, .. }
            | Motion::Pop { shader, .. }
            | Motion::ModalIn { shader, .. }
            | Motion::ModalOut { shader, .. } => shader.as_ref(),
        }
    }

    /// Draws the transition through `shader` over the view it happens in:
    /// recordings of its lower side (the upper view concealed) and of its
    /// upper side, the views at rest.
    fn add_overlay(&mut self, surface: &Surface, shader: &nsh_core::NavShader) {
        // Without a GPU device it keeps its own motion.
        let Some(renderer) = surface.shader_renderer() else {
            return;
        };
        let rest = |v: &NshView| {
            set_shift(v, (0.0, 0.0));
            set_fade(v, 1.0);
        };
        let (host, upper, reverse) = match self {
            Motion::Push {
                stack,
                entering,
                below,
                ..
            } => {
                rest(entering);
                below.iter().for_each(rest);
                (stack.clone(), entering.clone(), false)
            }
            Motion::Pop {
                stack,
                leaving,
                below,
                ..
            } => {
                let v = match leaving {
                    Leaving::View(v) | Leaving::Image(v) => v.clone(),
                };
                rest(&v);
                below.iter().for_each(rest);
                (stack.clone(), v, true)
            }
            Motion::ModalIn { view, .. } => {
                rest(view);
                let host = view.parent_view().unwrap_or_else(|| surface.root.clone());
                (host, view.clone(), false)
            }
            Motion::ModalOut { layer, .. } => {
                rest(layer);
                let host = layer.parent_view().unwrap_or_else(|| surface.root.clone());
                (host, layer.clone(), true)
            }
        };
        let concealed = upper.state().concealed;
        set_concealed(surface, &upper, true);
        let lower = record(surface, &host, false);
        set_concealed(surface, &upper, concealed);
        let (Some(lower), Some(top)) = (lower, record(surface, &host, false)) else {
            return;
        };
        use windows::core::Interface;
        let (Ok(lower), Ok(top)) = (
            lower
                .list
                .cast::<windows::Win32::Graphics::Direct2D::ID2D1Image>(),
            top.list
                .cast::<windows::Win32::Graphics::Direct2D::ID2D1Image>(),
        ) else {
            return;
        };
        let item = Rc::new(crate::shader::NavItem::new(
            renderer,
            &shader.layer,
            (lower, top),
            shader.duration,
            reverse,
        ));
        let frame = host.state().frame;
        let layer = layer_view();
        set_frame(
            &layer,
            rect(0.0, 0.0, frame.size.width.0, frame.size.height.0),
        );
        let hosted: Rc<dyn Hosted> = item.clone();
        layer.set_native(
            &hosted,
            rect(0.0, 0.0, frame.size.width.0, frame.size.height.0),
        );
        layer.insert_before(&host, None);
        let run = NavRun {
            layer,
            duration: shader.duration,
        };
        match self {
            Motion::Push { shader, .. }
            | Motion::Pop { shader, .. }
            | Motion::ModalIn { shader, .. }
            | Motion::ModalOut { shader, .. } => *shader = Some(run),
        }
    }

    fn stack(&self) -> Option<&NshView> {
        match self {
            Motion::Push { stack, .. } | Motion::Pop { stack, .. } => Some(stack),
            _ => None,
        }
    }
}

/// The navigation state of a surface.
#[derive(Default)]
pub(crate) struct Nav {
    stacks: FxHashMap<NodeId, StackNav>,
    screens: FxHashMap<NodeId, ScreenNav>,
    modals: FxHashMap<NodeId, ModalNav>,
    /// Presented modals, oldest first.
    order: Vec<NodeId>,
    /// Stacks whose screens changed in this batch.
    dirty: Vec<NodeId>,
    /// Modals presented in this batch.
    presenting: Vec<NodeId>,
    transitions: Transitions<Motion>,
    ticking: bool,
    /// The images of top screens and modals recorded in this batch, before
    /// their views were torn down.
    images: Vec<(NodeId, Picture)>,
    /// How pages and dialogs come and go through a shader, by node.
    shaders: FxHashMap<NodeId, nsh_core::NavShader>,
    /// Pages and dialogs deleted in this batch: their shaders go at its
    /// end, once a page that left has started leaving through its own.
    deleted: Vec<NodeId>,
}

impl Nav {
    /// Forgets the app's views (it stopped; the surface drops its frame
    /// callbacks too).
    pub(crate) fn reset(&mut self) {
        *self = Nav::default();
    }

    fn screen(&mut self, view: &NshView) -> &mut ScreenNav {
        self.screens
            .entry(view.id())
            .or_insert_with(|| ScreenNav::new(view))
    }

    fn take_image(&mut self, id: NodeId) -> Option<Picture> {
        let i = self.images.iter().position(|(i, _)| *i == id)?;
        Some(self.images.swap_remove(i).1)
    }

    /// Ends the transitions `which` selects at once.
    fn finish(&mut self, surface: &Surface, which: impl Fn(&Motion) -> bool) {
        for motion in self.transitions.take(which) {
            self.end(surface, motion);
        }
    }

    /// Puts the views of `motion` where they are at eased progress `e`;
    /// under a shader's overlay, where they end.
    fn apply(surface: &Surface, motion: &Motion, e: f32) {
        Self::place(
            surface,
            motion,
            if motion.overlay().is_some() { 1.0 } else { e },
        );
    }

    /// A frame of `motion` at eased progress `e`.
    fn frame(surface: &Surface, motion: &Motion, e: f32) {
        match motion.overlay() {
            Some(run) => run.tick(),
            None => Self::place(surface, motion, e),
        }
    }

    /// Puts the views of `motion` where they are at eased progress `e`.
    fn place(surface: &Surface, motion: &Motion, e: f32) {
        match motion {
            Motion::Push {
                stack,
                entering,
                below,
                dim,
                fade,
                ..
            } => {
                let (x, below_x) = push_offsets(stack.state().frame.size.width, e);
                if *fade {
                    set_fade(entering, e);
                } else {
                    set_shift(entering, (x.0, 0.0));
                    if let Some(below) = below {
                        set_shift(below, (below_x.0, 0.0));
                    }
                }
                if let Some(dim) = dim {
                    dim.set(e);
                }
            }
            Motion::Pop {
                stack,
                leaving,
                below,
                dim,
                fade,
                ..
            } => {
                let (x, below_x) = pop_offsets(stack.state().frame.size.width, e);
                let v = match leaving {
                    Leaving::View(v) | Leaving::Image(v) => v,
                };
                if *fade {
                    set_fade(v, 1.0 - e);
                } else {
                    set_shift(v, (x.0, 0.0));
                    if let Some(below) = below {
                        set_shift(below, (below_x.0, 0.0));
                    }
                }
                if let Some(dim) = dim {
                    dim.set(1.0 - e);
                }
            }
            Motion::ModalIn { view, fade, .. } => {
                if *fade {
                    set_fade(view, e);
                } else {
                    // From below the window's bottom edge.
                    let host = view.parent_view().unwrap_or_else(|| surface.root.clone());
                    let h = host.state().frame.size.height.0;
                    let y = view.state().frame.origin.y.0;
                    set_shift(view, (0.0, modal_in_offset(Points(h - y), e).0));
                }
            }
            Motion::ModalOut { layer, fade, .. } => {
                if *fade {
                    set_fade(layer, 1.0 - e);
                } else {
                    let host = layer.parent_view().unwrap_or_else(|| surface.root.clone());
                    let h = host.state().frame.size.height.0;
                    let y = layer.state().frame.origin.y.0;
                    set_shift(layer, (0.0, modal_out_offset(Points(h - y), e).0));
                }
            }
        }
    }

    fn end(&mut self, surface: &Surface, motion: Motion) {
        Self::apply(surface, &motion, 1.0);
        page_event(surface, &motion, EventKind::TransitionEnd);
        match motion {
            Motion::Push { stack, dim, .. } => {
                if let Some(dim) = dim {
                    dim.remove();
                }
                self.settle(surface, stack.id());
            }
            Motion::Pop {
                stack,
                leaving,
                dim,
                popped,
                ..
            } => {
                if let Some(dim) = dim {
                    dim.remove();
                }
                match leaving {
                    Leaving::View(v) => {
                        set_concealed(surface, &v, true);
                        set_shift(&v, (0.0, 0.0));
                        set_fade(&v, 1.0);
                    }
                    Leaving::Image(layer) => layer.unparent(),
                }
                self.settle(surface, stack.id());
                if let Some(id) = popped {
                    surface.event(id, EventKind::Dismiss, EventPayload::None);
                }
            }
            Motion::ModalIn { view, .. } => {
                set_shift(&view, (0.0, 0.0));
                set_fade(&view, 1.0);
                surface.event(view.id(), EventKind::Show, EventPayload::None);
            }
            Motion::ModalOut { dismiss, layer, .. } => {
                layer.unparent();
                if let Some(id) = dismiss {
                    surface.event(id, EventKind::Dismiss, EventPayload::None);
                }
            }
        }
    }

    /// The `transitionShader` page or dialog `id` comes and goes through:
    /// none when the user asks for less motion (it then comes and goes with
    /// its own reduced `animation`).
    fn shader(&self, surface: &Surface, id: NodeId) -> Option<nsh_core::NavShader> {
        if reduce_motion(surface) {
            return None;
        }
        self.shaders.get(&id).cloned()
    }

    /// Shows only the top screen of `stack`, where it belongs.
    fn settle(&mut self, surface: &Surface, stack: NodeId) {
        let Some(st) = self.stacks.get(&stack) else {
            return;
        };
        let top = st.screens.top();
        for view in st.view.child_views() {
            if view.kind() != ViewKind::Screen {
                continue;
            }
            set_concealed(surface, &view, Some(view.id()) != top);
            set_shift(&view, (0.0, 0.0));
            set_fade(&view, 1.0);
        }
    }

    /// Starts `motion` through `shader` for the shader's duration; where
    /// there is none or it cannot be drawn, as the page's or the dialog's
    /// own motion for `own` (`None`: its `animation` is `"none"`, so it
    /// ends at once).
    fn start(
        &mut self,
        surface: &Rc<Surface>,
        own: Option<Duration>,
        mut motion: Motion,
        shader: Option<&nsh_core::NavShader>,
    ) {
        page_event(surface, &motion, EventKind::TransitionStart);
        Self::apply(surface, &motion, 0.0);
        if let Some(shader) = shader {
            motion.add_overlay(surface, shader);
        }
        let duration = match (motion.overlay(), own) {
            (Some(run), _) => run.duration,
            (None, Some(own)) => own,
            (None, None) => {
                self.end(surface, motion);
                return;
            }
        };
        Self::apply(surface, &motion, 0.0);
        self.transitions.push(duration, motion);
        if self.ticking {
            return;
        }
        self.ticking = true;
        surface.on_frame(|surface, now| {
            let Ok(mut nav) = surface.nav.try_borrow_mut() else {
                return Next::At(now);
            };
            nav.tick(surface, now);
            match nav.transitions.deadline(now) {
                Some(at) => Next::At(at),
                None => {
                    nav.ticking = false;
                    Next::Done
                }
            }
        });
    }

    fn tick(&mut self, surface: &Surface, now: f64) {
        for tick in self.transitions.tick(now) {
            match tick {
                Tick::Ended(motion) => self.end(surface, motion),
                Tick::At(i, e) => Self::frame(surface, &self.transitions[i], e),
            }
        }
    }

    /// Shows the app's screens of `stack` after a batch changed them.
    fn reconcile(&mut self, surface: &Rc<Surface>, stack_id: NodeId) {
        self.finish(surface, |m| m.stack().is_some_and(|s| s.id() == stack_id));
        let Some(st) = self.stacks.get_mut(&stack_id) else {
            return;
        };
        let stack = st.view.clone();
        let children: Vec<NshView> = stack
            .child_views()
            .into_iter()
            .filter(|v| v.kind() == ViewKind::Screen)
            .collect();
        let find = |id: NodeId| children.iter().find(|c| c.id() == id).cloned();
        let ids: Vec<NodeId> = children.iter().map(NshView::id).collect();
        let prev = st.screens.reconcile(&ids);
        let desired = st.screens.shown().to_vec();
        let (old, new) = (prev.last().copied(), desired.last().copied());
        let frame = stack.state().frame;
        // The image the top screen showed when the app removed it.
        let image = match old {
            Some(old) if Some(old) != new && find(old).is_none() => self.take_image(old),
            _ => None,
        };
        let leaving_animation = old.and_then(|id| {
            let s = self.screens.get(&id)?;
            Some((s.config.animation, self.shader(surface, id)))
        });
        for id in &prev {
            if find(*id).is_none() {
                self.screens.remove(id);
            }
        }
        for &id in &desired {
            let Some(view) = find(id) else { continue };
            let s = self.screen(&view);
            // Every time (it only reports changes): the stack may have been
            // sized before its screens were known to it.
            s.report(surface, &stack);
        }
        if children.is_empty() && stack.parent_view().is_none() {
            // The stack is gone.
            self.stacks.remove(&stack_id);
            return;
        }
        self.settle(surface, stack_id);
        let (Some(old), Some(new)) = (old, new) else {
            return;
        };
        if old == new || frame.size.width.0 <= 0.0 {
            return;
        }
        let pushing = !prev.contains(&new);
        let animation = if pushing {
            self.screens
                .get(&new)
                .map(|s| (s.config.animation, self.shader(surface, new)))
        } else {
            leaving_animation
        };
        let (animation, shader) = animation.unwrap_or_default();
        // The shader replaces the page's own motion, which runs where it
        // does not (`"none"`: at once).
        let own = screen_motion(animation, reduce_motion(surface));
        if own.is_none() && shader.is_none() {
            // At once: the page still hears it came or went.
            let page = if pushing { find(new) } else { find(old) };
            if let Some(page) = page {
                page_events_at_once(surface, &page, !pushing);
            }
            return;
        }
        let fade = own.is_some_and(|(_, fade)| fade);
        let own = own.map(|(duration, _)| duration);
        let below = if pushing { find(old) } else { find(new) };
        if let Some(b) = &below {
            set_concealed(surface, b, false);
        }
        let dim = below.as_ref().filter(|_| !fade).map(Dim::new);
        if pushing {
            let Some(entering) = find(new) else { return };
            let motion = Motion::Push {
                stack,
                entering,
                below,
                dim,
                fade,
                shader: None,
            };
            self.start(surface, own, motion, shader.as_ref());
        } else {
            let leaving = match find(old) {
                Some(v) => {
                    set_concealed(surface, &v, false);
                    Leaving::View(v)
                }
                None => {
                    let Some(picture) = image else {
                        if let Some(dim) = dim {
                            dim.remove();
                        }
                        self.settle(surface, stack_id);
                        return;
                    };
                    let layer = layer_view();
                    set_frame(
                        &layer,
                        rect(0.0, 0.0, frame.size.width.0, frame.size.height.0),
                    );
                    let item: Rc<dyn Hosted> = Rc::new(picture);
                    layer.set_native(
                        &item,
                        rect(0.0, 0.0, frame.size.width.0, frame.size.height.0),
                    );
                    layer.insert_before(&stack, None);
                    Leaving::Image(layer)
                }
            };
            let motion = Motion::Pop {
                stack,
                leaving,
                below,
                dim,
                fade,
                popped: None,
                shader: None,
            };
            self.start(surface, own, motion, shader.as_ref());
        }
    }

    /// The user goes back in `stack`: tells the top screen when the app
    /// listens (`onBackPress`), then pops it natively unless it prevents it
    /// (`popOnBack` false), and tells the app once it is gone.
    fn back(&mut self, surface: &Rc<Surface>, stack_id: NodeId) {
        self.finish(surface, |m| m.stack().is_some_and(|s| s.id() == stack_id));
        let Some(st) = self.stacks.get_mut(&stack_id) else {
            return;
        };
        let Some(top) = st.screens.top() else { return };
        if let Some(s) = self.screens.get(&top) {
            if s.view.state().events.contains(EventKind::BackRequest) {
                surface.event(top, EventKind::BackRequest, EventPayload::None);
            }
            if s.config.prevent_back {
                return;
            }
        }
        if st.screens.pop().is_none() {
            return;
        }
        let stack = st.view.clone();
        let children = stack.child_views();
        let find = |id: NodeId| children.iter().find(|c| c.id() == id).cloned();
        let below = st.screens.top().and_then(find);
        let (animation, shader) = self
            .screens
            .get(&top)
            .map(|s| (s.config.animation, self.shader(surface, top)))
            .unwrap_or_default();
        let own = screen_motion(animation, reduce_motion(surface));
        match (own.is_some() || shader.is_some(), find(top)) {
            (true, Some(leaving)) => {
                let fade = own.is_some_and(|(_, fade)| fade);
                if let Some(b) = &below {
                    set_concealed(surface, b, false);
                }
                let dim = below.as_ref().filter(|_| !fade).map(Dim::new);
                let motion = Motion::Pop {
                    stack,
                    leaving: Leaving::View(leaving),
                    below,
                    dim,
                    fade,
                    popped: Some(top),
                    shader: None,
                };
                self.start(surface, own.map(|(d, _)| d), motion, shader.as_ref());
            }
            (_, leaving) => {
                // At once: the page still hears it went.
                if let Some(leaving) = &leaving {
                    page_events_at_once(surface, leaving, true);
                }
                self.settle(surface, stack_id);
                surface.event(top, EventKind::Dismiss, EventPayload::None);
            }
        }
    }

    /// The stack going back acts on: the innermost shown one that can pop
    /// or asks first, inside `within` (the newest modal) when given.
    fn back_stack(&self, within: Option<&NshView>) -> Option<NodeId> {
        let wants = |st: &StackNav| {
            within.is_none_or(|w| is_ancestor(w, &st.view))
                && st.screens.takes_back(|top| {
                    self.screens
                        .get(&top)
                        .is_some_and(|s| s.config.prevent_back)
                })
                && is_shown(&st.view)
                && nsh_core::navigation::shown_in_layout(
                    std::iter::successors(Some(st.view.clone()), NshView::parent_view)
                        .filter(|v| v.parent_view().is_some())
                        .map(|v| v.state().frame),
                )
        };
        let candidates: Vec<&StackNav> = self.stacks.values().filter(|s| wants(s)).collect();
        innermost(&candidates, |c, o| is_ancestor(&c.view, &o.view)).map(|c| c.view.id())
    }

    /// Takes modal `id` away natively (it leaves as an image of its last
    /// frame), then reports `onDismiss` unless `reported` already.
    fn close_modal(&mut self, surface: &Rc<Surface>, id: NodeId, reported: bool) {
        // Its own coming, and any dialog's change through a shader, end
        // first.
        self.finish(surface, |m| {
            m.modal_through_shader() || matches!(m, Motion::ModalIn { view, .. } if view.id() == id)
        });
        self.order.retain(|&m| m != id);
        let recorded = self.take_image(id);
        let Some(m) = self.modals.get_mut(&id) else {
            return;
        };
        let Some(view) = m.view.take() else { return };
        let restore = m.restore.take();
        let restore_focus = m.restore_focus.take();
        let host_window = m.host.take();
        let host = host_window.clone().unwrap_or_else(|| surface.root.clone());
        let own = modal_motion(m.config.animation, reduce_motion(surface));
        let shader = self.shader(surface, id);
        let frame = view.state().frame;
        // Recorded when the batch began tearing it down, or now (the user
        // closed it: it is whole).
        let image = match own.is_some() || shader.is_some() {
            true if frame.size.width.0 > 0.0 => recorded.or_else(|| {
                is_shown(&view)
                    .then(|| record(surface, &view, true))
                    .flatten()
            }),
            _ => None,
        };
        drop_focus(surface, &view);
        view.unparent();
        set_shift(&view, (0.0, 0.0));
        set_fade(&view, 1.0);
        let scope = self.focus_scope_in(surface, host_window);
        let mut restored = false;
        // A field hidden meanwhile (`display: none` around it) is not given
        // the focus back, as a custom view that is no stop is not.
        if let Some(field) = restore
            && field.attached()
            && crate::keyboard::seen(&field)
            && crate::text_input::focused(surface).is_none()
            && is_ancestor(&scope, &field)
        {
            // Not while another modal still covers it.
            crate::text_input::focus(&field);
            restored = true;
        }
        // A custom view that had the focus gets it back too, if it is
        // still a shown, enabled stop of a window no modal covers; a
        // removed, disabled, hidden or replaced view restores nothing.
        if !restored
            && let Some(focus) = restore_focus
            && focus.attached()
            && crate::keyboard::is_stop(&focus)
            && crate::text_input::focused_in(surface, crate::app_window::window_of(surface, &focus))
                .is_none()
            && is_ancestor(&scope, &focus)
        {
            crate::keyboard::restore_control(surface, &focus);
        }
        match image {
            Some(picture) => {
                let layer = layer_view();
                set_frame(&layer, frame);
                let item: Rc<dyn Hosted> = Rc::new(picture);
                layer.set_native(
                    &item,
                    rect(0.0, 0.0, frame.size.width.0, frame.size.height.0),
                );
                layer.insert_before(&host, None);
                let motion = Motion::ModalOut {
                    dismiss: (!reported).then_some(id),
                    layer,
                    fade: own.is_some_and(|(_, fade)| fade),
                    shader: None,
                };
                self.start(surface, own.map(|(d, _)| d), motion, shader.as_ref());
            }
            None => {
                if !reported {
                    surface.event(id, EventKind::Dismiss, EventPayload::None);
                }
            }
        }
    }

    /// Animates presented modal `id` in, then reports `onShow`.
    fn show_modal(&mut self, surface: &Rc<Surface>, id: NodeId) {
        let Some(m) = self.modals.get(&id) else {
            return;
        };
        let Some(view) = m.view.clone() else { return };
        let own = modal_motion(m.config.animation, reduce_motion(surface));
        // A dialog's change through a shader that still runs ends first.
        self.finish(surface, Motion::modal_through_shader);
        let shader = self.shader(surface, id);
        let fade = own.is_some_and(|(_, fade)| fade);
        if !fade {
            set_fade(&view, 1.0);
        }
        if own.is_none() && shader.is_none() {
            surface.event(id, EventKind::Show, EventPayload::None);
            return;
        }
        let motion = Motion::ModalIn {
            view,
            fade,
            shader: None,
        };
        self.start(surface, own.map(|(d, _)| d), motion, shader.as_ref());
    }

    /// The user asks modal `id` to close (going back): it hears
    /// `onRequestClose` (reason `"cancel"`). With `closeOnEscape` it also
    /// leaves natively and hears `onDismiss` right after, as on iOS (the
    /// runtime keeps the handler of a modal the app removed in between).
    fn request_close(&mut self, surface: &Rc<Surface>, id: NodeId) {
        let reason = EventPayload::Map(vec![("reason", PayloadValue::Str("cancel".into()))]);
        surface.event(id, EventKind::RequestClose, reason);
        if let Some(m) = self.modals.get_mut(&id)
            && m.config.close_on_escape
            && m.view.is_some()
        {
            m.closed = true;
            surface.event(id, EventKind::Dismiss, EventPayload::None);
            self.close_modal(surface, id, true);
        }
    }

    /// Going back: a stack inside the newest modal pops, else the modal
    /// asks to close; without a modal the app's `onBackPress` hears it
    /// first when it listens (it sends `Command::Back` when no listener
    /// takes it), else the innermost stack pops. Whether something took it.
    fn go_back(&mut self, surface: &Rc<Surface>) -> bool {
        self.go_back_in(
            surface,
            surface.root.state().events.contains(EventKind::BackPress),
            Self::input_window(surface).as_ref(),
        )
    }

    /// Goes back to what [`Nav::back_target_in`] names.
    fn go_back_in(
        &mut self,
        surface: &Rc<Surface>,
        back_press: bool,
        window: Option<&NshView>,
    ) -> bool {
        match self.back_target_in(back_press, window) {
            Some(Back::Stack(stack)) => self.back(surface, stack),
            Some(Back::Modal(id)) => self.request_close(surface, id),
            Some(Back::App) => surface.event(ROOT_ID, EventKind::BackPress, EventPayload::None),
            None => return false,
        }
        true
    }

    /// The newest modal presented in the window whose root view is
    /// `window` (`None`: the main window).
    fn newest(&self, window: Option<NodeId>) -> Option<NodeId> {
        self.order.iter().rev().copied().find(|id| {
            self.modals
                .get(id)
                .is_some_and(|m| m.host.as_ref().map(NshView::id) == window)
        })
    }

    /// The window of the app's own the input being handled is in (its root
    /// view), `None` for the main window.
    fn input_window(surface: &Surface) -> Option<NshView> {
        let root = surface.input_root();
        (root != surface.root).then_some(root)
    }

    /// Where the keyboard focus may go: the newest modal of the window the
    /// input is in, else that whole window.
    fn focus_scope(&self, surface: &Surface) -> NshView {
        self.focus_scope_in(surface, Self::input_window(surface))
    }

    /// The focus scope of `window` (a window of the app's own, by its root;
    /// `None` for the main window).
    fn focus_scope_in(&self, surface: &Surface, window: Option<NshView>) -> NshView {
        self.newest(window.as_ref().map(NshView::id))
            .and_then(|id| self.modals.get(&id))
            .and_then(|m| m.view.clone())
            .or(window)
            .unwrap_or_else(|| surface.root.clone())
    }

    /// What going back acts on in the main window (`back_press`: the app
    /// listens to `onBackPress`, and hears it before the stacks).
    #[cfg(test)]
    fn back_target(&self, back_press: bool) -> Option<Back> {
        self.back_target_in(back_press, None)
    }

    /// What going back acts on in the window whose root view is `window`
    /// (`None`: the main window): its newest modal, else its stacks. Only
    /// the main window's `onBackPress` hears it.
    fn back_target_in(&self, back_press: bool, window: Option<&NshView>) -> Option<Back> {
        let newest = self.newest(window.map(NshView::id));
        back_target(newest, back_press && window.is_none(), |modal| {
            let view = modal
                .and_then(|id| self.modals.get(&id)?.view.clone())
                .or_else(|| window.cloned());
            self.back_stack(view.as_ref())
        })
    }

    /// Keeps the presented modals (and those leaving) over the app's
    /// views.
    fn raise_modals(&self, surface: &Surface) {
        // Each window's over its own views.
        let mut hosts = vec![surface.root.clone()];
        for m in self.modals.values() {
            if let Some(host) = &m.host
                && !hosts.contains(host)
            {
                hosts.push(host.clone());
            }
        }
        for host in &hosts {
            let mut tail: Vec<NshView> = Vec::new();
            for m in self.order.iter().filter_map(|id| self.modals.get(id)) {
                if let Some(view) = &m.view
                    && m.host.as_ref().unwrap_or(&surface.root) == host
                {
                    tail.push(view.clone());
                }
            }
            for motion in self.transitions.iter() {
                if let Motion::ModalOut { layer, .. } = motion
                    && layer.parent_view().as_ref() == Some(host)
                {
                    tail.push(layer.clone());
                }
            }
            keep_last(host, &tail);
        }
    }

    /// Sizes modal `id` to the surface and reports it (with the surface's
    /// safe area).
    fn size_modal(&mut self, surface: &Surface, id: NodeId) {
        let presenting = self.presenting.contains(&id);
        let Some(m) = self.modals.get_mut(&id) else {
            return;
        };
        let Some(view) = &m.view else { return };
        let f = m.host.as_ref().unwrap_or(&surface.root).state().frame;
        let frame = rect(0.0, 0.0, f.size.width.0, f.size.height.0);
        set_frame(view, frame);
        let size = frame.size;
        // Reported once its batch is applied ([`end_batch`]): a window
        // of the app's own (`Window.open`) is presented first and only
        // claimed by the batch's commands, and must not be laid out at the
        // surface's size in between.
        if presenting {
            return;
        }
        report(surface, id, &mut m.reported, size, safe_area(surface));
    }

    /// Records the image of `view` (a top screen or a presented modal) once
    /// per batch, unless it would leave without a transition anyway.
    fn capture(&mut self, surface: &Surface, view: &NshView, animated: bool) {
        let id = view.id();
        if !animated || self.images.iter().any(|(i, _)| *i == id) {
            return;
        }
        if let Some(picture) = record(surface, view, true) {
            self.images.push((id, picture));
        }
    }
}

/// `Command::Back`: goes back as without the app's listeners in window
/// `window` (its root), if it is still open, once the batch being applied
/// is in.
pub(crate) fn default_back(surface: &Rc<Surface>, window: NodeId) {
    let key = surface.key();
    surface.ui_thread().invoke(move || {
        let Some(surface) = Surface::by_key(key) else {
            return;
        };
        let own = (window != ROOT_ID).then(|| crate::app_window::root_view(&surface, window));
        // It closed meanwhile.
        if matches!(own, Some(None)) {
            return;
        }
        if let Ok(mut nav) = surface.nav.try_borrow_mut() {
            nav.go_back_in(&surface, false, own.flatten().as_ref());
        }
    });
}

/// Goes back (the newest modal, the innermost stack or the app's
/// `onBackPress`): whether something took it.
pub(crate) fn go_back(surface: &Rc<Surface>) -> bool {
    match surface.nav.try_borrow_mut() {
        Ok(mut nav) => nav.go_back(surface),
        Err(_) => false,
    }
}

/// A key nothing in the window used: Escape, Alt+Left and the Browser Back
/// key go back. Whether it was taken. Escape in a focused text field only
/// leaves the field (a desktop convention: it never navigates away from
/// what is being typed) unless the field is in the newest dialog, which
/// then goes back; Alt+Left and the Back key still go back. A key held
/// down goes back once.
pub(crate) fn key_pressed(surface: &Rc<Surface>, event: &KeyEvent) -> bool {
    if !event.down || event.repeat || !is_back_key(event.vk, event.modifiers) {
        return false;
    }
    if event.vk == VK_ESCAPE
        && let Some(field) = crate::text_input::focused_in(surface, surface.input_root().id())
    {
        if !crate::text_input::composing(&field) {
            // A field in the newest dialog hands its Escape to the dialog, as
            // native dialogs close on the first Escape; the field keeps the
            // focus until the app removes the dialog.
            if focus_in_modal(surface, &field) && go_back(surface) {
                return true;
            }
            crate::text_input::blur(&field);
        }
        return true;
    }
    go_back(surface)
}

/// Whether `field` is inside the newest modal presented in the window the
/// input is in (not in a popup over it).
pub(crate) fn focus_in_modal(surface: &Surface, field: &NshView) -> bool {
    let window = Nav::input_window(surface).map(|w| w.id());
    surface.nav.try_borrow().is_ok_and(|nav| {
        nav.newest(window)
            .and_then(|id| nav.modals.get(&id)?.view.as_ref())
            .is_some_and(|modal| is_ancestor(modal, field))
    })
}

/// A view is about to be removed or deleted: when it is (or is inside) the
/// top screen of a stack or a presented modal, that screen's or modal's
/// image is recorded first, to leave as once its views are torn down
/// (later in the batch, in whatever order the app releases them).
pub(crate) fn removing(surface: &Rc<Surface>, view: &NshView) {
    let Ok(mut nav) = surface.nav.try_borrow_mut() else {
        return;
    };
    if nav.stacks.is_empty() && nav.order.is_empty() {
        return;
    }
    let reduce = reduce_motion(surface);
    let mut child = view.clone();
    loop {
        let parent = child.parent_view();
        let id = child.id();
        match child.kind() {
            ViewKind::Screen => {
                let on_top = parent.as_ref().is_some_and(|p| {
                    nav.stacks
                        .get(&p.id())
                        .is_some_and(|st| st.screens.top() == Some(id))
                });
                if on_top {
                    let animated = nav.shader(surface, id).is_some()
                        || nav
                            .screens
                            .get(&id)
                            .is_none_or(|s| screen_motion(s.config.animation, reduce).is_some());
                    nav.capture(surface, &child, animated);
                }
            }
            ViewKind::Modal => {
                let presented = nav
                    .modals
                    .get(&id)
                    .and_then(|m| m.view.as_ref().map(|v| (v == &child, m.config.animation)));
                if let Some((true, animation)) = presented {
                    let animated = modal_motion(animation, reduce).is_some()
                        || nav.shader(surface, id).is_some();
                    nav.capture(surface, &child, animated);
                }
            }
            _ => {}
        }
        match parent {
            Some(p) => child = p,
            None => break,
        }
    }
}

/// A screen was pushed (`added`) or popped in `stack`.
pub(crate) fn stack_changed(surface: &Rc<Surface>, stack: &NshView, added: Option<&NshView>) {
    let mut nav = surface.nav.borrow_mut();
    let id = stack.id();
    nav.stacks.entry(id).or_insert_with(|| StackNav {
        view: stack.clone(),
        screens: Stack::default(),
    });
    if let Some(screen) = added.filter(|v| v.kind() == ViewKind::Screen) {
        nav.screen(screen);
        // Until the end of the batch decides which screen shows: a screen
        // pushed under the top one must not flash.
        if nav.stacks[&id]
            .screens
            .top()
            .is_some_and(|top| top != screen.id())
        {
            set_concealed(surface, screen, true);
        }
    }
    if !nav.dirty.contains(&id) {
        nav.dirty.push(id);
    }
}

/// A stack's frame changed.
pub(crate) fn stack_resized(surface: &Rc<Surface>, stack: &NshView) {
    let mut nav = surface.nav.borrow_mut();
    let nav = &mut *nav;
    let Some(st) = nav.stacks.get(&stack.id()) else {
        return;
    };
    for id in st.screens.shown() {
        if let Some(s) = nav.screens.get_mut(id) {
            s.report(surface, stack);
        }
    }
}

/// `ScreenConfig`.
pub(crate) fn screen_config(surface: &Rc<Surface>, view: &NshView, config: &ScreenConfig) {
    let mut nav = surface.nav.borrow_mut();
    let s = nav.screen(view);
    s.config = config.clone();
    s.layout(surface);
    if let Some(stack) = view.parent_view().filter(|p| p.kind() == ViewKind::Stack) {
        s.report(surface, &stack);
    }
}

/// `ModalConfig`.
pub(crate) fn modal_config(surface: &Rc<Surface>, view: &NshView, config: &ModalConfig) {
    if crate::app_window::is_window(surface, view.id()) {
        return;
    }
    let mut nav = surface.nav.borrow_mut();
    let id = view.id();
    nav.modals.entry(id).or_default().config = config.clone();
    nav.size_modal(surface, id);
}

/// The graphics device was lost: the changes drawn through a shader end at
/// once (their recordings and frames were the lost device's), settled and
/// reported.
pub(crate) fn device_lost(surface: &Rc<Surface>) {
    let Ok(mut nav) = surface.nav.try_borrow_mut() else {
        return;
    };
    nav.finish(surface, |m| m.overlay().is_some());
}

/// `NavShader`: how page or dialog `id` comes and goes through a shader.
pub(crate) fn nav_shader(surface: &Rc<Surface>, id: NodeId, shader: Option<nsh_core::NavShader>) {
    if shader.is_some() {
        let _ = surface.shader_renderer();
    }
    let mut nav = surface.nav.borrow_mut();
    // A new page or dialog may take a deleted one's id: its shader stays.
    nav.deleted.retain(|&d| d != id);
    match shader {
        Some(shader) => nav.shaders.insert(id, shader),
        None => nav.shaders.remove(&id),
    };
}

/// `view` was deleted: the shader it comes and goes through goes at the
/// end of the batch ([`end_batch`]), once a page that left has started
/// leaving through it.
pub(crate) fn deleted(surface: &Rc<Surface>, view: &NshView) {
    let mut nav = surface.nav.borrow_mut();
    let id = view.id();
    if nav.shaders.contains_key(&id) && !nav.deleted.contains(&id) {
        nav.deleted.push(id);
    }
}

/// A modal was inserted: present it.
pub(crate) fn present(surface: &Rc<Surface>, view: &NshView) {
    if crate::app_window::is_window(surface, view.id()) {
        return;
    }
    let mut nav = surface.nav.borrow_mut();
    let id = view.id();
    let m = nav.modals.entry(id).or_default();
    if m.view.is_some() {
        return;
    }
    let window = m.config.window;
    // The field being typed in under the modal leaves it (until the modal
    // closes); one of the modal's own, or of another window, keeps it.
    let field = crate::text_input::focused_in(surface, window).filter(|f| !is_ancestor(view, f));
    if let Some(field) = &field {
        crate::text_input::blur(field);
    }
    // A custom view behind the modal would hear keys nobody sees it get
    // (the modal's own stops take the focus as Tab reaches them). It gets
    // the focus back when the modal closes, as the field does; another
    // window keeps its own focus throughout.
    let focus = crate::keyboard::focused_in(surface, window);
    crate::keyboard::blur_window(surface, window);
    m.restore = field;
    m.restore_focus = focus;
    m.view = Some(view.clone());
    m.closed = false;
    m.reported = Reported::default();
    // Escape asks the modal to close: the keyboard is the window's.
    crate::native::take_keyboard(surface, window);
    let host = modal_host(surface, &nav.modals[&id].config);
    view.insert_before(host.as_ref().unwrap_or(&surface.root), None);
    if let Some(m) = nav.modals.get_mut(&id) {
        m.host = host;
    }
    nav.order.push(id);
    nav.presenting.push(id);
    nav.size_modal(surface, id);
    // Animated in at the end of the batch, with the options it brings
    // (until then it does not show).
    if nav.modals[&id].config.animation != ModalAnimation::None {
        set_fade(view, 0.0);
    }
}

/// Where the keyboard focus may go (Tab): the newest modal, else the whole
/// surface.
pub(crate) fn focus_scope(surface: &Surface) -> NshView {
    surface.nav.borrow().focus_scope(surface)
}

/// The newest modal presented in window `window` (`ROOT_ID`: the main
/// one): what the window's accessibility tree is limited to while it is
/// open, as its keyboard focus is.
pub(crate) fn modal_of(surface: &Surface, window: NodeId) -> Option<NshView> {
    let host = if window == ROOT_ID {
        None
    } else {
        Some(crate::app_window::root_view(surface, window)?.id())
    };
    let nav = surface.nav.try_borrow().ok()?;
    let id = nav.newest(host)?;
    nav.modals.get(&id)?.view.clone()
}

/// Whether `view` is within the active modal scope of the window it is in
/// (or no modal is active). Focus also comes from outside an event in that
/// window (`focus()`, `autoFocus`), where the input root is the main window.
pub(crate) fn in_focus_scope(surface: &Surface, view: &NshView) -> bool {
    let window = crate::app_window::window_of(surface, view);
    let window = crate::app_window::root_view(surface, window);
    surface.nav.try_borrow().map_or(true, |nav| {
        is_ancestor(&nav.focus_scope_in(surface, window), view)
    })
}

/// Whether `view` is attached, belongs to the window receiving input, and is
/// within that window's active modal focus scope.
pub(crate) fn in_input_scope(surface: &Surface, view: &NshView) -> bool {
    view.attached()
        && crate::app_window::window_of(surface, view) == surface.input_root().id()
        && in_focus_scope(surface, view)
}

/// Window `window` of the app's own opened: the modals presented for it
/// earlier in the batch (a dialog open from the first render is inserted
/// before the window that holds it) were hosted by the surface's root,
/// where its input never reaches them; they move into the window's root.
pub(crate) fn window_opened(surface: &Rc<Surface>, window: NodeId) {
    let Some(root) = crate::app_window::root_view(surface, window) else {
        return;
    };
    let mut nav = surface.nav.borrow_mut();
    let waiting: Vec<NodeId> = nav
        .order
        .iter()
        .copied()
        .filter(|id| {
            nav.modals
                .get(id)
                .is_some_and(|m| m.config.window == window && m.host.is_none() && m.view.is_some())
        })
        .collect();
    for id in waiting {
        let Some(m) = nav.modals.get_mut(&id) else {
            continue;
        };
        if let Some(view) = &m.view {
            view.insert_before(&root, None);
        }
        m.host = Some(root.clone());
        nav.size_modal(surface, id);
    }
}

/// Modal `view` is shown in a window of its own (`Window.open`) instead:
/// it leaves the surface's modals at once, without events, and the field
/// it took the keyboard from gets it back.
pub(crate) fn release(surface: &Rc<Surface>, view: &NshView) {
    let mut nav = surface.nav.borrow_mut();
    let id = view.id();
    nav.order.retain(|&m| m != id);
    nav.presenting.retain(|&m| m != id);
    let (restore, restore_focus) = nav
        .modals
        .remove(&id)
        .map_or((None, None), |m| (m.restore, m.restore_focus));
    drop(nav);
    view.unparent();
    set_fade(view, 1.0);
    if let Some(field) = restore
        && field.attached()
        && crate::keyboard::seen(&field)
        && crate::text_input::focused(surface).is_none()
    {
        crate::text_input::focus(&field);
    }
    // As the field: a custom view of the window gets the keyboard focus
    // back when the modal leaves for its own window.
    if let Some(focus) = restore_focus
        && focus.attached()
        && crate::keyboard::is_stop(&focus)
        && crate::text_input::focused_in(surface, crate::app_window::window_of(surface, &focus))
            .is_none()
    {
        crate::keyboard::restore_control(surface, &focus);
    }
}

/// A modal was removed: dismiss it.
pub(crate) fn dismiss(surface: &Rc<Surface>, view: &NshView) {
    if crate::app_window::removed(surface, view) {
        return;
    }
    let mut nav = surface.nav.borrow_mut();
    let id = view.id();
    match nav.modals.get_mut(&id) {
        // The user closed it already, and it was reported.
        Some(m) if m.closed => m.closed = false,
        Some(_) => nav.close_modal(surface, id, false),
        None => {
            drop_focus(surface, view);
            view.unparent();
        }
    }
}

/// A header item was inserted into `parent` (a screen).
pub(crate) fn header_item(surface: &Rc<Surface>, parent: &NshView, child: &NshView) {
    let mut nav = surface.nav.borrow_mut();
    if child.parent_view().as_ref() != Some(parent) {
        child.insert_before(parent, None);
    }
    let s = nav.screen(parent);
    if !s.items.contains(child) {
        s.items.push(child.clone());
    }
    // Shown by the screen's layout at the end of the batch when it is the
    // `header` (the core places it).
    set_concealed(surface, child, true);
}

/// A header item was removed.
pub(crate) fn header_item_removed(surface: &Rc<Surface>, view: &NshView) {
    let mut nav = surface.nav.borrow_mut();
    if let Some(screen) = view.parent_view()
        && let Some(s) = nav.screens.get_mut(&screen.id())
    {
        s.items.retain(|v| v != view);
    }
    view.unparent();
    set_shift(view, (0.0, 0.0));
}

/// The surface was resized (modals follow).
pub(crate) fn surface_resized(surface: &Surface, _width: f32, _height: f32) {
    let Ok(mut nav) = surface.nav.try_borrow_mut() else {
        return;
    };
    for id in nav.order.clone() {
        nav.size_modal(surface, id);
    }
}

/// A batch was applied.
pub(crate) fn end_batch(surface: &Rc<Surface>) {
    let mut nav = surface.nav.borrow_mut();
    for stack in std::mem::take(&mut nav.dirty) {
        nav.reconcile(surface, stack);
    }
    for id in std::mem::take(&mut nav.presenting) {
        nav.size_modal(surface, id);
        nav.show_modal(surface, id);
    }
    // Screen sizes change with the app's layout.
    for s in nav.screens.values_mut() {
        s.layout(surface);
        s.raise_header();
    }
    if !nav.order.is_empty() || !nav.transitions.is_empty() {
        nav.raise_modals(surface);
    }
    // Images of screens and modals that stayed are of no use.
    nav.images.clear();
    for id in std::mem::take(&mut nav.deleted) {
        nav.shaders.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modal_without_animation_is_visible_when_config_arrives_after_insertion() {
        let surface = Surface::new(Default::default());
        let modal = NshView::new(2, ViewKind::Modal);
        present(&surface, &modal);
        let config = ModalConfig {
            animation: ModalAnimation::None,
            ..Default::default()
        };
        modal_config(&surface, &modal, &config);
        end_batch(&surface);
        assert_eq!(modal.state().fade, 1.0);
    }

    #[test]
    fn back_keys() {
        let none = Modifiers::default();
        let alt = Modifiers { alt: true, ..none };
        let ctrl = Modifiers { ctrl: true, ..none };
        assert!(is_back_key(VK_ESCAPE, none));
        assert!(is_back_key(VK_BROWSER_BACK, none));
        assert!(is_back_key(VK_LEFT, alt));
        assert!(!is_back_key(VK_LEFT, none));
        assert!(!is_back_key(VK_ESCAPE, ctrl));
        assert!(!is_back_key(VK_LEFT, Modifiers { ctrl: true, ..alt }));
        assert!(!is_back_key(0x41, none));
    }

    /// A root that counts as attached to a surface, and views under it.
    fn root() -> NshView {
        let root = NshView::new(ROOT_ID, ViewKind::View);
        root.set_invalidate(Rc::new(|_| {}));
        root
    }

    fn child(parent: &NshView, id: NodeId, kind: ViewKind) -> NshView {
        let v = NshView::new(id, kind);
        v.insert_before(parent, None);
        // Laid out at a size, as the core lays out what shows.
        v.state_mut().frame = nsh_core::Bounds::new(
            Default::default(),
            nsh_core::Size::new(nsh_core::Points(390.0), nsh_core::Points(844.0)),
        );
        v
    }

    /// A stack under `parent` with screens `ids` (the last on top).
    fn stack(nav: &mut Nav, parent: &NshView, id: NodeId, ids: &[NodeId]) -> NshView {
        let stack = child(parent, id, ViewKind::Stack);
        for &s in ids {
            let screen = child(&stack, s, ViewKind::Screen);
            nav.screen(&screen);
            if s != *ids.last().unwrap() {
                screen.state_mut().concealed = true;
            }
        }
        let mut screens = Stack::default();
        screens.reconcile(ids);
        nav.stacks.insert(
            id,
            StackNav {
                view: stack.clone(),
                screens,
            },
        );
        stack
    }

    #[test]
    fn going_back_pops_the_innermost_stack() {
        let root = root();
        let mut nav = Nav::default();
        // Nothing to pop: the app's onBackPress, if it listens.
        assert_eq!(nav.back_target(false), None);
        assert_eq!(nav.back_target(true), Some(Back::App));
        let outer = stack(&mut nav, &root, 2, &[4, 6]);
        assert_eq!(nav.back_target(false), Some(Back::Stack(2)));
        // The app's listeners hear it before the stack pops.
        assert_eq!(nav.back_target(true), Some(Back::App));
        // A stack inside the top screen, with a screen to pop: it goes
        // first.
        let top = outer.child_views().last().cloned().unwrap();
        let inner = stack(&mut nav, &top, 8, &[10, 12]);
        assert_eq!(nav.back_target(false), Some(Back::Stack(8)));
        // A stack in a tab that is not selected (`display: none`, laid out
        // at no size) does not count, even laid out at a size of its own.
        let page = inner.child_views().last().cloned().unwrap();
        let tab = child(&page, 24, ViewKind::View);
        tab.state_mut().frame = nsh_core::Bounds::default();
        stack(&mut nav, &tab, 26, &[28, 30]);
        assert_eq!(nav.back_target(false), Some(Back::Stack(8)));
        nav.stacks.remove(&26);
        // A stack in a concealed screen does not count.
        let below = outer.child_views()[0].clone();
        stack(&mut nav, &below, 14, &[16, 18]);
        assert_eq!(nav.back_target(false), Some(Back::Stack(8)));
        // A single screen that prevents going back still hears it.
        let lone = stack(&mut nav, &root, 20, &[22]);
        nav.stacks.remove(&2);
        nav.stacks.remove(&8);
        nav.screens.get_mut(&22).unwrap().config.prevent_back = true;
        assert_eq!(nav.back_target(false), Some(Back::Stack(20)));
        drop(lone);
    }

    #[test]
    fn going_back_asks_the_newest_modal_first() {
        let root = root();
        let mut nav = Nav::default();
        stack(&mut nav, &root, 2, &[4, 6]);
        let modal = child(&root, 30, ViewKind::Modal);
        nav.modals.insert(
            30,
            ModalNav {
                view: Some(modal.clone()),
                ..ModalNav::default()
            },
        );
        nav.order.push(30);
        // The stack outside the modal does not pop.
        assert_eq!(nav.back_target(true), Some(Back::Modal(30)));
        // A stack inside it does.
        stack(&mut nav, &modal, 32, &[34, 36]);
        assert_eq!(nav.back_target(true), Some(Back::Stack(32)));
        // Popped down to one screen: the modal is asked to close.
        nav.stacks.get_mut(&32).unwrap().screens.pop();
        assert_eq!(nav.back_target(true), Some(Back::Modal(30)));
    }

    #[test]
    fn header_views_stay_above_the_content() {
        let screen = NshView::new(4, ViewKind::Screen);
        let mut s = ScreenNav::new(&screen);
        let header = child(&screen, 5, ViewKind::HeaderItem);
        s.items.push(header.clone());
        s.config.header_view = Some(5);
        let content = child(&screen, 6, ViewKind::View);
        s.raise_header();
        assert_eq!(
            screen.child_views(),
            vec![s.backdrop.clone(), content.clone(), header.clone()]
        );
        // Content inserted later goes under the header again.
        let more = child(&screen, 8, ViewKind::View);
        s.raise_header();
        assert_eq!(
            screen.child_views(),
            vec![s.backdrop.clone(), content, more, header]
        );
    }

    /// A surface without a GPU device (the tests open none), a stack on it
    /// with screens 4 and 6 (on top), and the shader of screen 6.
    fn shader_stack() -> (Rc<Surface>, NshView, nsh_core::NavShader) {
        let surface = Surface::new(Default::default());
        surface.without_shader_renderer();
        let stack = stack(&mut surface.nav.borrow_mut(), &surface.root, 2, &[4, 6]);
        let shader = nsh_core::shader::Shader::compile(
            "fn shade(uv: vec2f) -> vec4f { return mix(sample_from(uv), sample_to(uv), nsh.progress); }",
        )
        .expect("a shader");
        let layer = nsh_core::shader::ShaderLayer::new(shader, &[], &mut Vec::new());
        let shader =
            nsh_core::NavShader::new(std::sync::Arc::new(layer), Duration::from_millis(500));
        (surface, stack, shader)
    }

    fn push(stack: &NshView) -> Motion {
        let screens = stack.child_views();
        Motion::Push {
            stack: stack.clone(),
            entering: screens[1].clone(),
            below: Some(screens[0].clone()),
            dim: None,
            fade: false,
            shader: None,
        }
    }

    #[test]
    fn a_page_shader_without_a_device_keeps_the_pages_own_motion() {
        let (surface, stack, shader) = shader_stack();
        let mut nav = surface.nav.borrow_mut();
        nav.start(
            &surface,
            Some(nsh_core::navigation::SLIDE),
            push(&stack),
            Some(&shader),
        );
        let running = nav.transitions.take(|_| true);
        assert_eq!(running.len(), 1, "the page slides");
        assert!(running[0].overlay().is_none());
        // `animation: "none"`: at once, the page on top settled.
        nav.start(&surface, None, push(&stack), Some(&shader));
        assert!(nav.transitions.is_empty());
        let screens = stack.child_views();
        assert!(screens[0].state().concealed && !screens[1].state().concealed);
    }

    #[test]
    fn less_motion_leaves_the_shader_out() {
        let (surface, _stack, shader) = shader_stack();
        let mut nav = surface.nav.borrow_mut();
        nav.shaders.insert(6, shader);
        assert!(nav.shader(&surface, 6).is_some());
        let mut env = surface.environment.get();
        env.reduce_motion = true;
        surface.environment.set(env);
        assert!(nav.shader(&surface, 6).is_none());
    }

    #[test]
    fn a_deleted_page_or_dialog_lets_go_of_its_shader() {
        let (surface, stack, shader) = shader_stack();
        let page = stack.child_views()[1].clone();
        let dialog = child(&surface.root, 30, ViewKind::Modal);
        nav_shader(&surface, page.id(), Some(shader.clone()));
        nav_shader(&surface, 30, Some(shader.clone()));
        deleted(&surface, &page);
        deleted(&surface, &dialog);
        // Kept while the batch lasts: a page that left goes through it at
        // its end.
        assert_eq!(surface.nav.borrow().shaders.len(), 2);
        end_batch(&surface);
        assert!(surface.nav.borrow().shaders.is_empty());
        // A dialog that takes a deleted one's id in the batch keeps its own.
        nav_shader(&surface, 30, Some(shader.clone()));
        deleted(&surface, &dialog);
        nav_shader(&surface, 30, Some(shader));
        end_batch(&surface);
        assert!(surface.nav.borrow().shaders.contains_key(&30));
    }

    #[test]
    fn a_change_that_ends_early_takes_its_overlay_with_it() {
        let (surface, stack, _shader) = shader_stack();
        let layer = layer_view();
        layer.insert_before(&stack, None);
        let mut motion = push(&stack);
        if let Motion::Push { shader, .. } = &mut motion {
            *shader = Some(NavRun {
                layer: layer.clone(),
                duration: Duration::from_millis(500),
            });
        }
        surface
            .nav
            .borrow_mut()
            .transitions
            .push(Duration::from_millis(500), motion);
        // Another change of the stack, or the device lost, ends it at once.
        device_lost(&surface);
        assert!(surface.nav.borrow().transitions.is_empty());
        assert!(layer.parent_view().is_none(), "its overlay is gone");
        let screens = stack.child_views();
        assert!(screens[0].state().concealed && !screens[1].state().concealed);
    }

    #[test]
    fn non_fading_modal_is_visible_after_late_config() {
        let surface = Surface::new(Default::default());
        surface.without_shader_renderer();
        // Present before ModalConfig arrives: default animation is Slide (non-None),
        // so present() hides the view at fade = 0.0 until end_batch().
        let modal = NshView::new(40, ViewKind::Modal);
        present(&surface, &modal);
        assert_eq!(modal.state().fade, 0.0);
        // Late config switches to animation: None -> show_modal must restore fade = 1.0.
        modal_config(
            &surface,
            &modal,
            &ModalConfig {
                animation: ModalAnimation::None,
                ..ModalConfig::default()
            },
        );
        end_batch(&surface);
        assert_eq!(
            modal.state().fade,
            1.0,
            "non-animated modal must not stay invisible after late ModalConfig"
        );

        // Slide animation (fade == false) must also start visible instead of at fade = 0.0.
        let sliding = NshView::new(41, ViewKind::Modal);
        present(&surface, &sliding);
        assert_eq!(sliding.state().fade, 0.0);
        modal_config(
            &surface,
            &sliding,
            &ModalConfig {
                animation: ModalAnimation::Slide,
                ..ModalConfig::default()
            },
        );
        end_batch(&surface);
        assert_eq!(
            sliding.state().fade,
            1.0,
            "sliding modal must not stay invisible after late ModalConfig"
        );
    }

    #[test]
    fn record_closes_the_command_list_without_rasterizing() {
        let Ok(gfx) = crate::gfx::get() else {
            return;
        };
        let surface = Surface::new(Default::default());
        let view = child(&surface.root, 50, ViewKind::View);
        view.state_mut().frame = rect(0.0, 0.0, 24.0, 16.0);
        view.state_mut().style.background_color = Color::rgba(200, 40, 40, 255);

        let picture = record(&surface, &view, false).expect("recorded picture");
        assert!(picture.raster.is_none());

        // An unclosed `ID2D1CommandList` rejects `GetImageLocalBounds` and
        // `DrawImage` with `D2DERR_WRONG_STATE` (as `shader::NavItem` reads it).
        // SAFETY: `gfx.dc` is live on this thread; `picture.list` belongs to
        // the same device.
        let bounds = unsafe {
            gfx.dc.SetDpi(96.0, 96.0);
            gfx.dc.SetTransform(&Matrix3x2::identity());
            gfx.dc.GetImageLocalBounds(&picture.list)
        }
        .expect("closed command list reports its bounds");
        assert_eq!(
            (bounds.left, bounds.top, bounds.right, bounds.bottom),
            (0.0, 0.0, 24.0, 16.0)
        );

        let target = crate::render::target_bitmap(&gfx.dc, (24, 16), 1.0).unwrap();
        // SAFETY: offscreen replay on this thread's live context; previous
        // target is restored before returning.
        let replayed = unsafe {
            let previous = gfx.dc.GetTarget().ok();
            gfx.dc.SetTarget(&target);
            gfx.dc.SetDpi(96.0, 96.0);
            gfx.dc.BeginDraw();
            gfx.dc.SetTransform(&Matrix3x2::identity());
            gfx.dc.Clear(None);
            gfx.dc.DrawImage(
                &picture.list,
                None,
                None,
                D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1_COMPOSITE_MODE_SOURCE_OVER,
            );
            let ended = gfx.dc.EndDraw(None, None);
            gfx.dc.SetTarget(previous.as_ref());
            ended
        };
        replayed.expect("closed command list replays onto a target bitmap");

        let pixels = crate::render::read_back(
            &gfx.dc,
            &target,
            windows::Win32::Graphics::Direct2D::Common::D2D_RECT_U {
                left: 0,
                top: 0,
                right: 24,
                bottom: 16,
            },
        )
        .unwrap();
        let center = (8 * 24 + 12) * 4;
        assert_eq!(&pixels.data[center..center + 4], &[40, 40, 200, 255]);

        let rasterized = record(&surface, &view, true).expect("rasterized picture");
        assert!(rasterized.raster.is_some());
    }

    #[test]
    fn record_uses_the_owning_app_windows_scale() {
        let Ok(_gfx) = crate::gfx::get() else {
            return;
        };
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let _ = crate::app_window::tests::open_test_window(surface, 7, None);
        let host_scale = surface.scale();
        let window_scale = if (host_scale - 1.25).abs() > 0.01 {
            1.25
        } else {
            2.0
        };
        crate::app_window::tests::set_test_scale(surface, 7, window_scale);

        let window_root = crate::app_window::root_view(surface, 7).unwrap();
        let modal = child(&window_root, 51, ViewKind::Modal);
        modal.state_mut().frame = rect(0.0, 0.0, 24.0, 16.0);
        modal.state_mut().style.background_color = Color::rgba(200, 40, 40, 255);

        let main_view = child(&surface.root, 52, ViewKind::Modal);
        main_view.state_mut().frame = rect(0.0, 0.0, 24.0, 16.0);
        main_view.state_mut().style.background_color = Color::rgba(40, 200, 40, 255);

        let app_pic = record(surface, &modal, true).expect("app window picture");
        let main_pic = record(surface, &main_view, true).expect("main window picture");

        crate::app_window::close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };

        let app_raster = app_pic.raster.expect("app window raster");
        assert_eq!(app_raster.scale, window_scale);
        // SAFETY: COM queries on a live bitmap of this thread's device.
        let (app_px, app_dpi) = unsafe {
            let mut dx = 0.0;
            let mut dy = 0.0;
            app_raster.bitmap.GetDpi(&mut dx, &mut dy);
            (app_raster.bitmap.GetPixelSize(), (dx, dy))
        };
        assert_eq!(
            (app_px.width, app_px.height),
            (
                (24.0 * window_scale).ceil() as u32,
                (16.0 * window_scale).ceil() as u32
            )
        );
        assert_eq!(app_dpi, (96.0 * window_scale, 96.0 * window_scale));

        let main_raster = main_pic.raster.expect("main window raster");
        assert_eq!(main_raster.scale, host_scale);
        // SAFETY: COM queries on a live bitmap of this thread's device.
        let main_px = unsafe { main_raster.bitmap.GetPixelSize() };
        assert_eq!(
            (main_px.width, main_px.height),
            (
                (24.0 * host_scale).ceil() as u32,
                (16.0 * host_scale).ceil() as u32
            )
        );
    }

    #[test]
    fn picture_replays_command_list_when_target_scale_differs() {
        let Ok(gfx) = crate::gfx::get() else {
            return;
        };
        let surface = Surface::new(Default::default());

        let red = child(&surface.root, 60, ViewKind::View);
        red.state_mut().frame = rect(0.0, 0.0, 24.0, 16.0);
        red.state_mut().style.background_color = Color::rgba(200, 40, 40, 255);
        let red_pic = record(&surface, &red, false).expect("red command list");

        let blue = child(&surface.root, 61, ViewKind::View);
        blue.state_mut().frame = rect(0.0, 0.0, 24.0, 16.0);
        blue.state_mut().style.background_color = Color::rgba(40, 40, 200, 255);
        let blue_pic = record(&surface, &blue, true).expect("blue raster");

        // Combine a 1.0x blue raster with a red command list so we can observe
        // which source `Picture::draw` picks at 1.0x vs 1.5x.
        let pic = Picture {
            list: red_pic.list,
            raster: blue_pic.raster,
            generation: crate::gfx::generation(),
        };

        let draw_at = |scale: f32| -> [u8; 4] {
            let w = (24.0 * scale).round() as u32;
            let h = (16.0 * scale).round() as u32;
            let target = crate::render::target_bitmap(&gfx.dc, (w, h), scale).unwrap();
            // SAFETY: offscreen draw on this thread's live context; previous
            // target is restored before returning.
            unsafe {
                let previous = gfx.dc.GetTarget().ok();
                gfx.dc.SetTarget(&target);
                gfx.dc.SetDpi(96.0 * scale, 96.0 * scale);
                gfx.dc.BeginDraw();
                gfx.dc.SetTransform(&Matrix3x2::identity());
                gfx.dc.Clear(None);
                let mut cx = DrawCx::new(&gfx, scale, false, surface.now()).unwrap();
                pic.draw(&mut cx, (24.0, 16.0));
                let ended = gfx.dc.EndDraw(None, None);
                gfx.dc.SetTarget(previous.as_ref());
                ended.unwrap();
            }
            let pixels = crate::render::read_back(
                &gfx.dc,
                &target,
                windows::Win32::Graphics::Direct2D::Common::D2D_RECT_U {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                },
            )
            .unwrap();
            let center = ((h / 2) * w + (w / 2)) as usize * 4;
            pixels.data[center..center + 4].try_into().unwrap()
        };

        // Matching scale (1.0x): blits the blue raster.
        assert_eq!(draw_at(1.0), [200, 40, 40, 255]);
        // Different scale (1.5x): skips nearest-neighbor blit and replays the red command list.
        assert_eq!(draw_at(1.5), [40, 40, 200, 255]);
    }

    #[test]
    fn closing_a_modal_in_an_app_window_restores_that_windows_focus() {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let _ = crate::app_window::tests::open_test_window(surface, 7, None);
        let _ = crate::app_window::tests::open_test_window(surface, 8, None);
        let win7 = crate::app_window::root_view(surface, 7).unwrap();

        let make_button = |parent: &NshView, id: NodeId| {
            let v = child(parent, id, ViewKind::View);
            v.state_mut().frame = rect(0.0, 0.0, 80.0, 32.0);
            v.state_mut().props.focusable = Some(true);
            v
        };
        let make_modal = |id: NodeId, window: NodeId| {
            let v = NshView::new(id, ViewKind::Modal);
            v.state_mut().frame = rect(0.0, 0.0, 400.0, 300.0);
            modal_config(
                surface,
                &v,
                &ModalConfig {
                    window,
                    animation: ModalAnimation::None,
                    ..Default::default()
                },
            );
            v
        };

        // 1. Custom focusable view in app window 7 restores when its modal
        //    dismisses during a batch (`surface.input_root()` is `surface.root`).
        assert_eq!(surface.input_root(), surface.root);
        let button = make_button(&win7, 70);
        assert!(crate::keyboard::focus_control(surface, &button));
        let modal1 = make_modal(71, 7);
        present(surface, &modal1);
        assert!(crate::keyboard::focused_in(surface, 7).is_none());
        dismiss(surface, &modal1);
        assert_eq!(
            crate::keyboard::focused_in(surface, 7),
            Some(button.clone()),
            "custom focus in app window should restore after its modal closes"
        );

        // 2. Nested modals in app window 7: closing the upper modal restores
        //    focus inside the lower modal; closing the lower modal while an
        //    upper modal still covers window 7 must not restore behind it.
        let lower = make_modal(72, 7);
        let lower_btn = make_button(&lower, 73);
        present(surface, &lower);
        assert!(crate::keyboard::focus_control(surface, &lower_btn));
        let upper = make_modal(74, 7);
        present(surface, &upper);
        assert!(crate::keyboard::focused_in(surface, 7).is_none());
        dismiss(surface, &upper);
        assert_eq!(
            crate::keyboard::focused_in(surface, 7),
            Some(lower_btn),
            "closing upper modal should restore focus inside lower modal"
        );
        let covering = make_modal(75, 7);
        present(surface, &covering);
        dismiss(surface, &lower);
        assert!(
            crate::keyboard::focused_in(surface, 7).is_none(),
            "closing covered lower modal must not restore focus behind covering modal"
        );
        dismiss(surface, &covering);

        // 3. Text input in app window 7: another window's modal leaves it alone;
        //    window 7's own modal blurs it and restores it on dismiss.
        let field = child(&win7, 76, ViewKind::Input);
        field.state_mut().frame = rect(0.0, 0.0, 120.0, 32.0);
        crate::text_input::create(surface, &field);
        crate::text_input::config(surface, &field, &nsh_core::InputConfig::default());
        crate::text_input::focus(&field);
        assert_eq!(crate::text_input::focused(surface), Some(field.clone()));

        let other_modal = make_modal(77, 8);
        present(surface, &other_modal);
        assert_eq!(
            crate::text_input::focused(surface),
            Some(field.clone()),
            "a modal in another window must not blur window 7's focused field"
        );
        dismiss(surface, &other_modal);

        let win7_modal = make_modal(78, 7);
        present(surface, &win7_modal);
        assert!(crate::text_input::focused(surface).is_none());
        dismiss(surface, &win7_modal);
        assert_eq!(
            crate::text_input::focused(surface),
            Some(field),
            "field in app window should restore focus after its modal closes"
        );

        crate::text_input::stopped(surface);
        crate::app_window::close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn escape_and_custom_focus_restore_ignore_another_windows_text_field() {
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.record_events();
        let _ = crate::app_window::tests::open_test_window(surface, 7, None);
        let _ = crate::app_window::tests::open_test_window(surface, 8, None);
        let win7 = crate::app_window::root_view(surface, 7).unwrap();
        let win8 = crate::app_window::root_view(surface, 8).unwrap();

        let make_button = |parent: &NshView, id: NodeId| {
            let v = child(parent, id, ViewKind::View);
            v.state_mut().frame = rect(0.0, 0.0, 80.0, 32.0);
            v.state_mut().props.focusable = Some(true);
            v
        };
        let make_field = |parent: &NshView, id: NodeId| {
            let v = child(parent, id, ViewKind::Input);
            v.state_mut().frame = rect(0.0, 0.0, 120.0, 32.0);
            crate::text_input::create(surface, &v);
            crate::text_input::config(surface, &v, &nsh_core::InputConfig::default());
            v
        };
        let make_modal = |id: NodeId, window: NodeId, close_on_escape: bool| {
            let v = NshView::new(id, ViewKind::Modal);
            v.state_mut().frame = rect(0.0, 0.0, 400.0, 300.0);
            modal_config(
                surface,
                &v,
                &ModalConfig {
                    window,
                    close_on_escape,
                    animation: ModalAnimation::None,
                    ..Default::default()
                },
            );
            v
        };

        // 1. Escape in window 8 closes window 8's modal without blurring
        //    window 7's focused text field.
        let field7 = make_field(&win7, 70);
        crate::text_input::focus(&field7);
        assert_eq!(
            crate::text_input::focused_in(surface, 7),
            Some(field7.clone())
        );

        let modal8 = make_modal(81, 8, true);
        present(surface, &modal8);
        let _ = surface.take_events();

        let escape = KeyEvent {
            vk: VK_ESCAPE,
            scan: 0,
            extended: false,
            down: true,
            repeat: false,
            sys: false,
            modifiers: Default::default(),
            translated: false,
            time: None,
        };
        {
            let _guard = crate::app_window::enter(surface, 8).unwrap();
            assert!(key_pressed(surface, &escape));
        }
        assert_eq!(
            crate::text_input::focused_in(surface, 7),
            Some(field7.clone()),
            "Escape in window 8 must not blur window 7's focused text field"
        );
        let events = surface.take_events();
        assert!(
            events
                .iter()
                .any(|(id, kind, _)| *id == 81 && *kind == EventKind::Dismiss),
            "Escape in window 8 should dismiss window 8's modal, got {events:?}"
        );

        // Escape in window 7 itself still blurs window 7's text field.
        {
            let _guard = crate::app_window::enter(surface, 7).unwrap();
            assert!(key_pressed(surface, &escape));
        }
        assert!(crate::text_input::focused_in(surface, 7).is_none());

        // 2. Closing window 7's modal while window 8 is active with a focused
        //    text field records window 7's custom control focus without
        //    activating window 7 (or focusing its hosted child), and leaves
        //    window 8's text field active.
        #[derive(Default)]
        struct FocusProbe(std::cell::Cell<usize>);
        impl Hosted for FocusProbe {
            fn draw(&self, _: &mut crate::render::DrawCx<'_>, _: (f32, f32)) {}
            fn focus(&self, _: nsh_core::FocusDirection) -> bool {
                self.0.set(self.0.get() + 1);
                true
            }
        }
        let btn7 = make_button(&win7, 72);
        let probe = Rc::new(FocusProbe::default());
        let item: Rc<dyn Hosted> = probe.clone();
        btn7.set_native(&item, rect(0.0, 0.0, 80.0, 32.0));
        assert!(crate::keyboard::focus_control(surface, &btn7));
        assert_eq!(probe.0.get(), 1);
        probe.0.set(0);

        let modal7 = make_modal(73, 7, false);
        present(surface, &modal7);
        assert!(crate::keyboard::focused_in(surface, 7).is_none());

        let field8 = make_field(&win8, 82);
        crate::text_input::focus(&field8);
        {
            let _guard = crate::app_window::enter(surface, 8).unwrap();
            crate::text_input::window_focus(surface, true);
        }
        assert!(crate::text_input::window_active_in(surface, 8));
        assert!(!crate::text_input::window_active_in(surface, 7));
        assert_eq!(
            crate::text_input::focused_in(surface, 8),
            Some(field8.clone())
        );

        dismiss(surface, &modal7);
        assert_eq!(
            crate::keyboard::focused_in(surface, 7),
            Some(btn7.clone()),
            "window 7's custom control should restore focus despite window 8's text field"
        );
        assert_eq!(
            crate::text_input::focused_in(surface, 8),
            Some(field8.clone()),
            "restoring window 7's custom control must leave window 8's text field focused"
        );
        assert!(
            crate::text_input::window_active_in(surface, 8),
            "restoring window 7's custom control must not steal active-window state from window 8"
        );
        assert_eq!(
            probe.0.get(),
            0,
            "restoring focus in an inactive window must not invoke native/hosted focus"
        );

        // When window 7 itself is active, dismissing its modal restores native/hosted focus.
        {
            let _guard = crate::app_window::enter(surface, 7).unwrap();
            crate::text_input::window_focus(surface, true);
        }
        let modal7a = make_modal(75, 7, false);
        present(surface, &modal7a);
        dismiss(surface, &modal7a);
        assert_eq!(crate::keyboard::focused_in(surface, 7), Some(btn7));
        assert_eq!(probe.0.get(), 1);

        // 3. Closing window 7's modal must NOT steal surface-wide text input
        //    focus from window 8's active text field to restore window 7's old field.
        crate::text_input::blur(&field8);
        crate::text_input::focus(&field7);
        let modal7b = make_modal(74, 7, false);
        present(surface, &modal7b);
        crate::text_input::focus(&field8);
        dismiss(surface, &modal7b);
        assert_eq!(
            crate::text_input::focused(surface),
            Some(field8),
            "restoring a background window's text field must not steal another window's active field"
        );

        crate::text_input::destroyed(surface);
        crate::app_window::close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn background_restored_hosted_control_refocuses_once_on_wm_setfocus() {
        use nsh_core::{AlertDialogRequest, DialogButton, DialogButtonStyle};
        use windows::{
            Win32::{
                Foundation::{LPARAM, WPARAM},
                UI::WindowsAndMessaging::{
                    CreateWindowExW, DestroyWindow, SendMessageW, WINDOW_EX_STYLE, WM_SETFOCUS,
                    WS_CHILD,
                },
            },
            core::w,
        };

        #[derive(Default)]
        struct FocusProbe(std::cell::Cell<usize>);
        impl Hosted for FocusProbe {
            fn draw(&self, _: &mut crate::render::DrawCx<'_>, _: (f32, f32)) {}
            fn focus(&self, _: nsh_core::FocusDirection) -> bool {
                self.0.set(self.0.get() + 1);
                true
            }
        }

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let hwnd7 = crate::app_window::tests::open_test_window(surface, 7, None);
        let _hwnd8 = crate::app_window::tests::open_test_window(surface, 8, None);
        let win7 = crate::app_window::root_view(surface, 7).unwrap();

        let btn7 = child(&win7, 72, ViewKind::View);
        btn7.state_mut().frame = rect(0.0, 0.0, 80.0, 32.0);
        btn7.state_mut().props.focusable = Some(true);
        let probe = Rc::new(FocusProbe::default());
        let item: Rc<dyn Hosted> = probe.clone();
        btn7.set_native(&item, rect(0.0, 0.0, 80.0, 32.0));

        let make_modal = |id: NodeId| {
            let v = NshView::new(id, ViewKind::Modal);
            v.state_mut().frame = rect(0.0, 0.0, 400.0, 300.0);
            modal_config(
                surface,
                &v,
                &ModalConfig {
                    window: 7,
                    animation: ModalAnimation::None,
                    ..Default::default()
                },
            );
            v
        };

        // 1. Focus hosted control in window 7, open a modal, switch active
        //    window to 8, and dismiss window 7's modal in the background.
        assert!(crate::keyboard::focus_control(surface, &btn7));
        probe.0.set(0);
        let modal7 = make_modal(73);
        present(surface, &modal7);
        {
            let _guard = crate::app_window::enter(surface, 8).unwrap();
            crate::text_input::window_focus(surface, true);
        }
        dismiss(surface, &modal7);
        assert_eq!(crate::keyboard::focused_in(surface, 7), Some(btn7.clone()));
        assert_eq!(probe.0.get(), 0);

        // Activating window 7 via WM_SETFOCUS refocuses the hosted control once.
        // SAFETY: sending WM_SETFOCUS to the test's own window on this thread.
        unsafe {
            let _ = SendMessageW(hwnd7, WM_SETFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert_eq!(
            probe.0.get(),
            1,
            "WM_SETFOCUS on window 7 should refocus its background-restored hosted control"
        );
        // A second WM_SETFOCUS must not bounce focus back into the hosted child.
        // SAFETY: sending WM_SETFOCUS to the test's own window on this thread.
        unsafe {
            let _ = SendMessageW(hwnd7, WM_SETFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert_eq!(probe.0.get(), 1);

        // 2. If the control is blurred before WM_SETFOCUS arrives, nothing refocuses.
        let modal7b = make_modal(74);
        present(surface, &modal7b);
        {
            let _guard = crate::app_window::enter(surface, 8).unwrap();
            crate::text_input::window_focus(surface, true);
        }
        dismiss(surface, &modal7b);
        assert_eq!(probe.0.get(), 1);
        crate::keyboard::blur(surface, &btn7);
        // SAFETY: sending WM_SETFOCUS to the test's own window on this thread.
        unsafe {
            let _ = SendMessageW(hwnd7, WM_SETFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert_eq!(probe.0.get(), 1);

        // 3. Explicit focus_control on a background-restored control focuses
        //    the hosted child immediately and consumes the pending flag.
        assert!(crate::keyboard::focus_control(surface, &btn7));
        probe.0.set(0);
        let modal7c = make_modal(75);
        present(surface, &modal7c);
        {
            let _guard = crate::app_window::enter(surface, 8).unwrap();
            crate::text_input::window_focus(surface, true);
        }
        dismiss(surface, &modal7c);
        assert_eq!(probe.0.get(), 0);
        assert!(crate::keyboard::focus_control(surface, &btn7));
        assert_eq!(probe.0.get(), 1);
        // SAFETY: sending WM_SETFOCUS to the test's own window on this thread.
        unsafe {
            let _ = SendMessageW(hwnd7, WM_SETFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert_eq!(probe.0.get(), 1);

        // 4. WM_SETFOCUS returning from one of window 7's own child windows
        //    clears the pending flag without bouncing focus back into the child.
        // SAFETY: creating a temporary child window owned by the test's hwnd7.
        let child_hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!(""),
                WS_CHILD,
                0,
                0,
                10,
                10,
                Some(hwnd7),
                None,
                None,
                None,
            )
            .unwrap()
        };
        probe.0.set(0);
        let modal7d = make_modal(76);
        present(surface, &modal7d);
        {
            let _guard = crate::app_window::enter(surface, 8).unwrap();
            crate::text_input::window_focus(surface, true);
        }
        dismiss(surface, &modal7d);
        assert_eq!(probe.0.get(), 0);
        // SAFETY: sending WM_SETFOCUS with a child HWND of hwnd7.
        unsafe {
            let _ = SendMessageW(
                hwnd7,
                WM_SETFOCUS,
                Some(WPARAM(child_hwnd.0 as usize)),
                Some(LPARAM(0)),
            );
        }
        assert_eq!(probe.0.get(), 0);
        // Even a subsequent external WM_SETFOCUS does not bounce focus back.
        // SAFETY: sending WM_SETFOCUS to the test's own window on this thread.
        unsafe {
            let _ = SendMessageW(hwnd7, WM_SETFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert_eq!(probe.0.get(), 0);

        // 5. While an alert dialog covers window 7, WM_SETFOCUS leaves keyboard
        //    focus on the window so the dialog handles Enter/Escape, and closing
        //    the dialog completes the deferred refocus on the active window.
        let modal7e = make_modal(77);
        present(surface, &modal7e);
        {
            let _guard = crate::app_window::enter(surface, 8).unwrap();
            crate::text_input::window_focus(surface, true);
        }
        dismiss(surface, &modal7e);
        assert_eq!(probe.0.get(), 0);
        crate::system::show_dialog(
            surface,
            7,
            &AlertDialogRequest {
                id: 1,
                title: Some("Confirm".into()),
                message: None,
                buttons: vec![DialogButton {
                    text: "OK".into(),
                    style: DialogButtonStyle::Default,
                }],
                cancelable: true,
                sheet: false,
                input: None,
            },
        );
        // SAFETY: sending WM_SETFOCUS while the dialog covers window 7.
        unsafe {
            let _ = SendMessageW(hwnd7, WM_SETFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert_eq!(probe.0.get(), 0);
        crate::system::command(surface, ROOT_ID, &nsh_core::Command::CloseDialog(1));
        assert_eq!(
            probe.0.get(),
            1,
            "closing the covering dialog on an active window should complete the deferred refocus"
        );
        crate::system::clear(surface);

        // SAFETY: test child window owned by hwnd7.
        let _ = unsafe { DestroyWindow(child_hwnd) };
        crate::text_input::destroyed(surface);
        crate::app_window::close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    /// Escape in a field of the newest dialog goes to the dialog, as native
    /// dialogs close on the first Escape: the field keeps the focus while the
    /// app hears `onRequestClose`, and a `closeOnEscape` dialog closes. A field
    /// outside a dialog only leaves.
    #[test]
    fn escape_in_a_dialogs_field_goes_to_the_dialog() {
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        let escape = KeyEvent {
            vk: VK_ESCAPE,
            scan: 0,
            extended: false,
            down: true,
            repeat: false,
            sys: false,
            modifiers: Default::default(),
            translated: false,
            time: None,
        };
        let make_field = |surface: &Rc<Surface>, parent: &NshView, id: NodeId| {
            let v = child(parent, id, ViewKind::Input);
            v.state_mut().frame = rect(0.0, 0.0, 120.0, 32.0);
            crate::text_input::create(surface, &v);
            crate::text_input::config(surface, &v, &nsh_core::InputConfig::default());
            v
        };

        for close_on_escape in [false, true] {
            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();
            surface.record_events();
            let modal = NshView::new(20, ViewKind::Modal);
            modal.state_mut().frame = rect(0.0, 0.0, 400.0, 300.0);
            modal_config(
                surface,
                &modal,
                &ModalConfig {
                    close_on_escape,
                    animation: ModalAnimation::None,
                    ..Default::default()
                },
            );
            let field = make_field(surface, &modal, 21);
            present(surface, &modal);
            crate::text_input::focus(&field);
            assert_eq!(
                crate::text_input::focused_in(surface, ROOT_ID),
                Some(field.clone())
            );
            let _ = surface.take_events();

            assert!(key_pressed(surface, &escape));
            let events = surface.take_events();
            assert!(
                events
                    .iter()
                    .any(|(id, kind, _)| *id == 20 && *kind == EventKind::RequestClose),
                "close_on_escape={close_on_escape}: dialog should hear RequestClose, got {events:?}"
            );
            assert_eq!(
                events
                    .iter()
                    .any(|(id, kind, _)| *id == 20 && *kind == EventKind::Dismiss),
                close_on_escape,
                "close_on_escape={close_on_escape}: Dismiss should match close_on_escape, got {events:?}"
            );
            if close_on_escape {
                assert!(
                    crate::text_input::focused_in(surface, ROOT_ID).is_none(),
                    "close_on_escape=true: closing the modal natively releases the field's focus"
                );
            } else {
                assert_eq!(
                    crate::text_input::focused_in(surface, ROOT_ID),
                    Some(field.clone()),
                    "close_on_escape=false: the field keeps focus until the app removes the dialog"
                );
            }

            crate::text_input::destroyed(surface);
            // SAFETY: test app host window.
            let _ = unsafe { DestroyWindow(app.hwnd()) };
        }

        // Outside any dialog, Escape still only leaves the focused field.
        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.record_events();
        let outside = make_field(surface, &surface.root, 30);
        crate::text_input::focus(&outside);
        assert_eq!(
            crate::text_input::focused_in(surface, ROOT_ID),
            Some(outside)
        );
        let _ = surface.take_events();
        assert!(key_pressed(surface, &escape));
        assert!(
            crate::text_input::focused_in(surface, ROOT_ID).is_none(),
            "outside a dialog the field only leaves"
        );
        assert!(
            !surface
                .take_events()
                .iter()
                .any(|(_, kind, _)| *kind == EventKind::RequestClose),
            "outside a dialog Escape must not send RequestClose"
        );

        // Inside a secondary app window's modal, first Escape closes that
        // window's modal without dismissing another window's modal.
        let _ = crate::app_window::tests::open_test_window(surface, 7, None);
        let _ = crate::app_window::tests::open_test_window(surface, 8, None);

        let modal8 = NshView::new(81, ViewKind::Modal);
        modal8.state_mut().frame = rect(0.0, 0.0, 400.0, 300.0);
        modal_config(
            surface,
            &modal8,
            &ModalConfig {
                window: 8,
                close_on_escape: true,
                animation: ModalAnimation::None,
                ..Default::default()
            },
        );
        present(surface, &modal8);

        let modal7 = NshView::new(71, ViewKind::Modal);
        modal7.state_mut().frame = rect(0.0, 0.0, 400.0, 300.0);
        modal_config(
            surface,
            &modal7,
            &ModalConfig {
                window: 7,
                close_on_escape: true,
                animation: ModalAnimation::None,
                ..Default::default()
            },
        );
        let field7 = make_field(surface, &modal7, 72);
        present(surface, &modal7);
        crate::text_input::focus(&field7);
        let _ = surface.take_events();
        {
            let _guard = crate::app_window::enter(surface, 7).unwrap();
            assert!(key_pressed(surface, &escape));
        }
        let events = surface.take_events();
        assert!(
            events
                .iter()
                .any(|(id, kind, _)| *id == 71 && *kind == EventKind::Dismiss),
            "first Escape in window 7's modal field should dismiss window 7's modal, got {events:?}"
        );
        assert!(
            !events.iter().any(|(id, _, _)| *id == 81),
            "window 8's modal must remain untouched, got {events:?}"
        );

        crate::text_input::destroyed(surface);
        crate::app_window::close_all(surface);
        // SAFETY: test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }
}
